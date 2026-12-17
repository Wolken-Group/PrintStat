//! Abfrage-Engine des PrintStat-Servers.
//! Enthaelt: Geraete (Tabelle stat_geraet_quelle) und SNMP-Profile (Tabelle stat_snmp_profil) aus der Datenbank,
//! die Abfrage eines Geraets per SNMP, das Speichern ueber speichern::save_printer_info
//! und den Import aus geraete.txt und snmp_profile.json.

use std::collections::HashSet;
use std::time::Instant;

use crate::cfg::CFG;
use crate::erreichbar;
use crate::snmp::{self, as_list, fehler, pw, ProfilDaten, SR};
use crate::util::{self, log, Jx};
use crate::{bail, db, einst, json, prm, speichern, Err, Map, R, V};

/// Standardwerte der Abfrage aus den Einstellungen (ein Satz je Durchlauf)
#[derive(Clone, Default)]
pub struct AbfrageStandard {
    pub aktiv: bool,
    pub intervall: i64,
    pub parallel: i64,
    pub zeitlimit: i64,
    pub community: String,
    pub snmp_version: String,
    pub log_ordner: String,
}

/// Ein Geraet fuer den Abfrage-Arbeiter
#[derive(Clone, Default)]
pub struct AbfrageGeraet {
    pub id: i64,
    pub geraet_id: i64,
    pub ziel: String,
    pub profil: String,
    pub community: String,
    pub snmp_version: String,
}

#[derive(Debug)]
pub struct ProfilTest {
    pub name: String,
    pub objekt: V,
}

// ============================================================================
// Hilfen
// ============================================================================

/// Gueltige IP-Adresse oder Hostname (keine Adresse mit Schema, Pfad oder Port)
pub fn test_ziel_name(ziel: &str) -> bool {
    if ziel.is_empty() || ziel.chars().count() > 255 {
        return false;
    }
    util::is_match(ziel, "^[A-Za-z0-9][A-Za-z0-9._-]*$")
}

/// Standardwerte der Abfrage aus den Einstellungen
pub fn standard() -> AbfrageStandard {
    AbfrageStandard {
        aktiv: einst::get("abfrage.aktiv") == "1",
        intervall: einst::get_int("abfrage.intervall_minuten", 5),
        parallel: einst::get_int("abfrage.parallel", 8),
        zeitlimit: einst::get_int("abfrage.zeitlimit_sekunden", 300),
        community: einst::get("abfrage.snmp_community"),
        snmp_version: einst::get("abfrage.snmp_version"),
        log_ordner: CFG.log_ordner(),
    }
}

// ============================================================================
// Abfrage eines Geraets (SNMP)
// ============================================================================

/// Parameter fuer get_drucker_daten
pub struct DruckerParam<'a> {
    pub ziel: &'a str,
    /// Name des Profils, leer oder "auto" = automatisch anhand von sysObjectID und sysDescr bestimmen
    pub profil: &'a str,
    /// Werte fuer dieses Geraet; leer = Wert des Profils, sonst Standard
    pub community: &'a str,
    pub geraete_version: &'a str,
    pub snmp_community: &'a str,
    pub snmp_version: &'a str,
}

fn pw_text(o: &V, name: &str, vorgabe: &str) -> String {
    util::s(&pw(o, name, V::from(vorgabe)))
}

fn pw_int(o: &V, name: &str, vorgabe: i64) -> i64 {
    util::l(&pw(o, name, V::from(vorgabe)))
}

/// Fragt ein Geraet per SNMP ab. Die Profile kommen aus der Datenbank.
/// Ergebnis: Abfragezeitpunkt, BaseUrl, Profil, Geraet, Geraetestatus, Fehlerinformationen, Papier,
/// Verbrauchsmaterial, Zaehler.
/// Ein Fehler mit status "Nicht erreichbar" bedeutet: Das Geraet antwortet nicht.
pub fn get_drucker_daten(a: &DruckerParam, pd: &ProfilDaten) -> SR<V> {
    if pd.profile.is_empty() {
        return Err(fehler(
            "Es sind keine SNMP-Profile vorhanden (Einstellungen > SNMP-Profile).",
        ));
    }

    // 1) Profil bestimmen. Dafuer genuegt eine Sitzung mit den Standardeinstellungen.
    let comm0 = if a.community.is_empty() {
        a.snmp_community
    } else {
        a.community
    };
    let ver0 = if a.geraete_version.is_empty() {
        a.snmp_version
    } else {
        a.geraete_version
    };
    let mut sitzung = snmp::new_session(a.ziel, comm0, ver0, 161, 2000, 1)?;
    let p = snmp::find_profile(&mut sitzung, pd, a.profil)?;
    drop(sitzung);

    let herst = pw_text(&p, "Hersteller", "");
    if herst.is_empty() {
        return Err(fehler(format!(
            "Das Profil '{}' hat keinen 'Hersteller'.",
            p.s("Name")
        )));
    }

    // 2) Sitzung mit den Einstellungen des Profils (Geraet vor Profil vor Standard) und Abfrage
    let sn = pw(&p, "Snmp", V::Null);
    let comm = if a.community.is_empty() {
        pw_text(&sn, "Community", a.snmp_community)
    } else {
        a.community.to_string()
    };
    let ver = if a.geraete_version.is_empty() {
        pw_text(&sn, "Version", a.snmp_version)
    } else {
        a.geraete_version.to_string()
    };
    let mut sitzung = snmp::new_session(
        a.ziel,
        &comm,
        &ver,
        pw_int(&sn, "Port", 161),
        pw_int(&sn, "TimeoutMs", 2000),
        pw_int(&sn, "Wiederholungen", 1),
    )?;
    let s = snmp::get_printer_info(&mut sitzung, &p)?;
    drop(sitzung);

    let haupt = as_list(s.g("Hauptzaehler"));
    let senden_z = as_list(s.g("SendenZaehler"));
    let material = as_list(s.g("Verbrauchsmaterial"));
    let s_geraet = s.g("Geraet");
    if haupt.len() + senden_z.len() == 0 {
        return Err(fehler(format!(
            "Per SNMP wurden keine Zaehlerwerte geliefert (Profil '{}'). OIDs im Profil pruefen.",
            p.s("Name")
        )));
    }
    let zaehler =
        json!({"Hauptzaehler": haupt, "Senden": {"AnwendungsId": V::Null, "Zaehler": senden_z}});

    // 3) Ergebnis. Geraet braucht eine Seriennummer (zusammen mit dem Hersteller der Schluessel des Geraets).
    if !s_geraet.is_object() || s_geraet.s("Seriennummer").trim().is_empty() {
        return Err(fehler(format!("Das Geraet liefert keine Seriennummer (Profil '{}'). Im Profil unter 'Geraet' -> 'Seriennummer' die richtige OID eintragen.", p.s("Name"))));
    }
    let mut g = s_geraet.clone();
    if let V::Object(m) = &mut g {
        m.insert("Hersteller".into(), V::from(herst));
    }
    Ok(json!({
        "Abfragezeitpunkt": util::iso_zeit(&util::jetzt()),
        "BaseUrl": format!("snmp://{}", a.ziel),
        "Profil": p.s("Name"),
        "Geraet": g,
        "Geraetestatus": s.g("Geraetestatus").clone(),
        "Fehlerinformationen": s.g("Fehlerinformationen").clone(),
        "Papier": s.g("Papier").clone(),
        "Verbrauchsmaterial": material,
        "Zaehler": zaehler
    }))
}

/// Ein Geraet abfragen und (optional) speichern. Laeuft in einem Abfrage-Arbeiter oder - fuer Tests - in einem Web-Arbeiter.
/// Ergebnis: Id, Ziel, Status (OK | Schon vorhanden | Nicht erreichbar | Fehler), Seriennummer, GeraetId, Meldung, Profil, DauerMs, Info
pub fn invoke_geraet_abfrage(
    dev: &AbfrageGeraet,
    std: &AbfrageStandard,
    pd: &ProfilDaten,
    speichern: bool,
    mit_info: bool,
) -> V {
    let start = Instant::now();
    let mut res: Map<String, V> = Map::new();
    res.insert("Id".into(), V::from(dev.id));
    res.insert("Ziel".into(), V::from(dev.ziel.clone()));
    res.insert("Status".into(), V::from("OK"));
    for k in ["Seriennummer", "GeraetId", "Meldung", "Profil", "Info"] {
        res.insert(k.into(), V::Null);
    }
    res.insert("DauerMs".into(), V::from(0));
    res.insert("Erreichbarkeit".into(), V::Null);

    let comm = if dev.community.is_empty() {
        std.community.clone()
    } else {
        dev.community.clone()
    };
    let snmp_version = if dev.snmp_version.is_empty() {
        std.snmp_version.clone()
    } else {
        dev.snmp_version.clone()
    };
    // Erreichbarkeit: Ping vor der Abfrage, bei einem Fehler danach zusaetzlich SNMP (erreichbar.rs)
    let pruefen = erreichbar::eingeschaltet();
    let warte_ms = erreichbar::wartezeit_ms();
    let mut pruefung = if pruefen {
        erreichbar::vorab(&dev.ziel, warte_ms)
    } else {
        erreichbar::Pruefung::default()
    };

    let r = (|| -> SR<()> {
        let info = get_drucker_daten(
            &DruckerParam {
                ziel: &dev.ziel,
                profil: &dev.profil,
                community: &comm,
                geraete_version: &dev.snmp_version,
                snmp_community: &std.community,
                snmp_version: &std.snmp_version,
            },
            pd,
        )?;
        res.insert("Profil".into(), V::from(info.s("Profil")));
        if mit_info {
            res.insert("Info".into(), info.clone());
        }
        res.insert(
            "Seriennummer".into(),
            V::from(pw_text(info.g("Geraet"), "Seriennummer", "")),
        );

        if speichern {
            // Abfragen laufen parallel, das Speichern nacheinander (eine Sperre fuer alle Arbeiter)
            let r = {
                let _sperre = CFG.db_sperre.lock().unwrap_or_else(|e| e.into_inner());
                speichern::save_printer_info(&info, "", &info.s("BaseUrl"))
            };
            let r = r.map_err(|e| fehler(e.msg))?;
            res.insert("Seriennummer".into(), V::from(r.s("Seriennummer")));
            res.insert("GeraetId".into(), r.g("GeraetId").clone());
            if !r.b("Neu") {
                res.insert("Status".into(), V::from("Schon vorhanden"));
            }
        }
        Ok(())
    })();
    if pruefen {
        pruefung = erreichbar::abschliessen(
            pruefung,
            r.is_ok(),
            &dev.ziel,
            &comm,
            &snmp_version,
            warte_ms,
        );
        res.insert("Erreichbarkeit".into(), pruefung.json());
    }
    if let Err(e) = r {
        res.insert("Status".into(), V::from("Fehler"));
        res.insert("Meldung".into(), V::from(e.msg.clone()));
        // Antwortet das Geraet nicht (SNMP), gilt es als nicht erreichbar und nicht als Fehler
        if !e.status.is_empty() {
            res.insert("Status".into(), V::from(e.status.clone()));
        }
        // Bei einem Fehler steht in der Meldung, was die Pruefung ergab ("Ping 3 ms, SNMP antwortet")
        let t = pruefung.text();
        if pruefen && !t.is_empty() {
            let m = format!("{} [{}]", res.s("Meldung"), t);
            res.insert("Meldung".into(), V::from(m));
        }
    }
    res.insert(
        "DauerMs".into(),
        V::from(start.elapsed().as_millis() as i64),
    );
    V::Object(res)
}

/// Ergebnis einer Abfrage fuer die Oberflaeche (Test ohne Speichern)
pub fn zusammenfassung(res: &V) -> V {
    let st = res.s("Status");
    let gut = st == "OK" || st == "Schon vorhanden";
    let mut o: Map<String, V> = Map::new();
    o.insert("ok".into(), V::from(gut));
    o.insert("status".into(), V::from(st));
    o.insert("meldung".into(), res.g("Meldung").clone());
    o.insert("dauerMs".into(), V::from(res.l("DauerMs")));
    o.insert("profil".into(), res.g("Profil").clone());
    let e = res.g("Erreichbarkeit");
    if e.is_object() {
        o.insert(
            "erreichbarkeit".into(),
            json!({"erreichbar": e.g("Erreichbar"), "pingOk": e.g("PingOk"), "pingMs": e.g("PingMs"), "snmpOk": e.g("SnmpOk"), "text": e.s("Text")}),
        );
    }
    let i = res.g("Info");
    if i.is_object() {
        let g = i.g("Geraet");
        for (k, f) in [
            ("hersteller", "Hersteller"),
            ("seriennummer", "Seriennummer"),
            ("modell", "Modell"),
            ("name", "Name"),
            ("produkt", "Produkt"),
            ("standort", "Standort"),
        ] {
            o.insert(k.into(), V::from(pw_text(g, f, "")));
        }
        o.insert("baseUrl".into(), V::from(i.s("BaseUrl")));
        let mut zl: Vec<V> = Vec::new();
        let zz = i.g("Zaehler");
        for z in as_list(zz.g("Hauptzaehler")) {
            zl.push(json!({"gruppe": "haupt", "id": pw_text(&z, "Id", ""), "name": pw_text(&z, "Name", ""), "anzahl": pw(&z, "Anzahl", V::Null)}));
        }
        for z in as_list(zz.g("Senden").g("Zaehler")) {
            zl.push(json!({"gruppe": "senden", "id": pw_text(&z, "Id", ""), "name": pw_text(&z, "Name", ""), "anzahl": pw(&z, "Anzahl", V::Null)}));
        }
        o.insert("zaehler".into(), V::Array(zl));
        let ml: Vec<V> = as_list(i.g("Verbrauchsmaterial")).iter().map(|m| json!({"art": pw_text(m, "Art", ""), "farbe": pw_text(m, "Farbe", ""), "prozent": pw(m, "ProzentRest", V::Null)})).collect();
        o.insert("material".into(), V::Array(ml));
        o.insert("anzahlPapier".into(), V::from(as_list(i.g("Papier")).len()));
        o.insert(
            "anzahlStatus".into(),
            V::from(as_list(i.g("Geraetestatus")).len()),
        );
        o.insert(
            "anzahlFehler".into(),
            V::from(as_list(i.g("Fehlerinformationen").g("Eintraege")).len()),
        );
    }
    V::Object(o)
}

// ============================================================================
// SNMP-Profile in der Datenbank (Tabelle stat_snmp_profil)
// ============================================================================

/// Profile als Objekt wie frueher aus snmp_profile.json (Reihenfolge = Erkennung)
pub fn profil_daten_aus_db() -> R<ProfilDaten> {
    let mut pd = ProfilDaten::default();
    for r in
        db::rows0("SELECT name, definition FROM stat_snmp_profil ORDER BY reihenfolge, profil_id")?
    {
        match serde_json::from_str::<V>(&util::s(&r[1])) {
            Ok(p @ V::Object(_)) => pd.profile.push(p),
            Ok(_) => {}
            Err(e) => log::warn(&format!(
                "Das Profil '{}' ist kein gueltiges JSON und wird ignoriert: {}",
                util::s(&r[0]),
                e
            )),
        }
    }
    Ok(pd)
}

pub fn profil_namen() -> R<Vec<String>> {
    Ok(
        db::rows0("SELECT name FROM stat_snmp_profil ORDER BY reihenfolge, profil_id")?
            .iter()
            .map(|r| util::s(&r[0]))
            .collect(),
    )
}

/// Profile fuer die Oberflaeche: Definition als Text, damit nichts umgeschrieben wird
pub fn profil_liste() -> R<V> {
    let rows = db::rows0("SELECT p.profil_id, p.name, p.reihenfolge, p.definition, p.geaendert_am, p.geaendert_von, (SELECT COUNT(*) FROM stat_geraet_quelle q WHERE q.profil = p.name) FROM stat_snmp_profil p ORDER BY p.reihenfolge, p.profil_id")?;
    Ok(V::Array(
        rows.iter()
            .map(|r| json!({"id": util::l(&r[0]), "name": util::s(&r[1]), "reihenfolge": util::l(&r[2]), "definition": util::s(&r[3]), "geaendertAm": util::iso(&r[4]), "geaendertVon": util::s(&r[5]), "geraete": util::l(&r[6])}))
            .collect(),
    ))
}

pub fn test_oid_text(wert: &V, wo: &str) -> R<String> {
    let t = util::s(wert).trim().trim_matches('.').to_string();
    if !util::is_match(&t, r"^\d+(\.\d+)+$") {
        bail!(
            "{}: '{}' ist keine gueltige OID (Beispiel: 1.3.6.1.2.1.1.5.0).",
            wo,
            util::s(wert)
        );
    }
    Ok(t)
}

pub fn test_ganzzahl(wert: &str, wo: &str, min: i64, max: i64) -> R<i64> {
    match wert.trim().parse::<i32>() {
        Ok(z) if (z as i64) >= min && (z as i64) <= max => Ok(z as i64),
        _ => Err(Err::user(format!(
            "{}: Bitte eine ganze Zahl von {} bis {} angeben.",
            wo, min, max
        ))),
    }
}

fn test_zahl_feld(o: &V, name: &str, wo: &str, min: i64, max: i64) -> R<()> {
    let v = pw(o, name, V::Null);
    if !v.is_null() && !util::s(&v).is_empty() {
        test_ganzzahl(&util::s(&v), wo, min, max)?;
    }
    Ok(())
}

/// Profildefinition (JSON-Text) pruefen. Liefert Name und Objekt, sonst einen Fehler mit verstaendlicher Meldung.
pub fn test_profil_definition(text: &str) -> R<ProfilTest> {
    if text.trim().is_empty() {
        bail!("Die Profildefinition ist leer.");
    }
    if text.chars().count() > 200000 {
        bail!("Die Profildefinition ist zu gross.");
    }
    let p: V = match serde_json::from_str(text) {
        Ok(v) => v,
        Err(e) => bail!("Die Profildefinition ist kein gueltiges JSON: {}", e),
    };
    if !p.is_object() {
        bail!("Ein Profil muss ein JSON-Objekt sein.");
    }

    let name = pw_text(&p, "Name", "").trim().to_string();
    if !util::is_match(&name, "^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$") {
        bail!("Name: 1 bis 100 Zeichen, nur Buchstaben, Ziffern, Punkt, Unterstrich und Minus.");
    }
    let herst = pw_text(&p, "Hersteller", "").trim().to_string();
    if herst.is_empty() || herst.chars().count() > 50 || herst.contains(['\r', '\n']) {
        bail!("Hersteller: 1 bis 50 Zeichen (wird als Hersteller in der Datenbank gespeichert).");
    }

    let e = pw(&p, "Erkennung", V::Null);
    if !e.is_null() {
        for pre in as_list(&pw(&e, "SysObjectIdPrefix", V::Null)) {
            test_oid_text(&pre, "Erkennung, sysObjectID-Anfang")?;
        }
        let rx = pw_text(&e, "SysDescrRegex", "");
        if !rx.is_empty() {
            if let Err(m) = util::rx_pruefen(&rx) {
                bail!(
                    "Erkennung, sysDescr-Muster ist kein gueltiger regulaerer Ausdruck: {}",
                    m
                );
            }
        }
    }

    let s = pw(&p, "Snmp", V::Null);
    if !s.is_null() {
        let v = pw_text(&s, "Version", "");
        if !v.is_empty() && v != "1" && v != "2c" {
            bail!("SNMP, Version: 1 oder 2c.");
        }
        test_zahl_feld(&s, "Port", "SNMP, Port", 1, 65535)?;
        test_zahl_feld(&s, "TimeoutMs", "SNMP, Zeitlimit (ms)", 200, 60000)?;
        test_zahl_feld(&s, "Wiederholungen", "SNMP, Wiederholungen", 0, 5)?;
        if pw_text(&s, "Community", "").chars().count() > 100 {
            bail!("SNMP, Community: hoechstens 100 Zeichen.");
        }
    }

    let g = pw(&p, "Geraet", V::Null);
    let mut ser_oids = 0;
    if !g.is_null() {
        for f in ["Seriennummer", "Modell", "Name", "Standort", "Produkt"] {
            for o in as_list(&pw(&g, f, V::Null)) {
                test_oid_text(&o, &format!("Geraet, {}", f))?;
                if f == "Seriennummer" {
                    ser_oids += 1;
                }
            }
        }
    }
    if ser_oids == 0 {
        bail!("Das Profil braucht unter Geraet mindestens eine OID fuer die Seriennummer.");
    }

    let zl = as_list(&pw(&p, "Zaehler", V::Null));
    if zl.is_empty() {
        bail!("Das Profil braucht mindestens einen Zaehler (Tabelle oder Einzelwert).");
    }
    for (i, z) in zl.iter().enumerate() {
        let wo = format!("Zaehler {}", i + 1);
        let gr = pw_text(z, "Gruppe", "haupt");
        if !util::gleich(&gr, "haupt") && !util::gleich(&gr, "senden") {
            bail!("{}: Gruppe muss haupt oder senden sein.", wo);
        }
        let tab = pw_text(z, "Tabelle", "");
        if !tab.is_empty() {
            test_oid_text(&V::from(tab), &format!("{}, Tabelle", wo))?;
            let ws = pw(z, "WertSpalte", V::Null);
            if ws.is_null() || util::s(&ws).is_empty() {
                bail!("{}: Bei einer Tabelle ist die Wertspalte Pflicht.", wo);
            }
            test_ganzzahl(&util::s(&ws), &format!("{}, Wertspalte", wo), 1, 999)?;
            for sp in ["NameSpalte", "IdSpalte"] {
                test_zahl_feld(z, sp, &format!("{}, {}", wo, sp), 1, 999)?;
            }
        } else {
            let o = pw_text(z, "Oid", "");
            if o.is_empty() {
                bail!("{}: Es fehlt die Tabelle oder die OID.", wo);
            }
            test_oid_text(&V::from(o), &format!("{}, OID", wo))?;
        }
    }

    for (i, v) in as_list(&pw(&p, "Verbrauchsmaterial", V::Null))
        .iter()
        .enumerate()
    {
        let wo = format!("Verbrauchsmaterial {}", i + 1);
        let tab = pw_text(v, "Tabelle", "");
        if tab.is_empty() {
            bail!("{}: Die Tabelle fehlt.", wo);
        }
        test_oid_text(&V::from(tab), &format!("{}, Tabelle", wo))?;
        let fs = pw(v, "FuellstandSpalte", V::Null);
        if fs.is_null() || util::s(&fs).is_empty() {
            bail!("{}: Die Fuellstandspalte ist Pflicht.", wo);
        }
        test_ganzzahl(&util::s(&fs), &format!("{}, Fuellstandspalte", wo), 1, 999)?;
        for sp in [
            "BeschreibungSpalte",
            "TypSpalte",
            "MaximumSpalte",
            "KlasseSpalte",
        ] {
            test_zahl_feld(v, sp, &format!("{}, {}", wo, sp), 1, 999)?;
        }
    }
    let st = pw(&p, "Status", V::Null);
    if !st.is_null() {
        if !st.is_object() {
            bail!("Status: Es muss ein Objekt mit der OID sein.");
        }
        let o = pw_text(&st, "Oid", "");
        if o.is_empty() {
            bail!("Status: Die OID fehlt.");
        }
        test_oid_text(&V::from(o), "Status, OID")?;
    }
    let pa = pw(&p, "Papier", V::Null);
    if !pa.is_null() {
        if !pa.is_object() {
            bail!("Papier: Es muss ein Objekt mit Tabelle und Spalten sein.");
        }
        let tab = pw_text(&pa, "Tabelle", "");
        if tab.is_empty() {
            bail!("Papier: Die Tabelle fehlt.");
        }
        test_oid_text(&V::from(tab), "Papier, Tabelle")?;
        let fs = pw(&pa, "FuellstandSpalte", V::Null);
        if fs.is_null() || util::s(&fs).is_empty() {
            bail!("Papier: Die Fuellstandspalte ist Pflicht.");
        }
        for sp in [
            "FuellstandSpalte",
            "NameSpalte",
            "TypSpalte",
            "MaximumSpalte",
            "MasseinheitSpalte",
            "KanteASpalte",
            "KanteBSpalte",
        ] {
            test_zahl_feld(&pa, sp, &format!("Papier, {}", sp), 1, 999)?;
        }
    }
    let fe = pw(&p, "Fehler", V::Null);
    if !fe.is_null() {
        if !fe.is_object() {
            bail!("Fehler: Es muss ein Objekt mit Tabelle und Spalten sein.");
        }
        let tab = pw_text(&fe, "Tabelle", "");
        if tab.is_empty() {
            bail!("Fehler: Die Tabelle fehlt.");
        }
        test_oid_text(&V::from(tab), "Fehler, Tabelle")?;
        let cs = pw(&fe, "CodeSpalte", V::Null);
        if cs.is_null() || util::s(&cs).is_empty() {
            bail!("Fehler: Die Codespalte ist Pflicht.");
        }
        for sp in [
            "CodeSpalte",
            "SchwereSpalte",
            "GruppeSpalte",
            "GruppenIndexSpalte",
            "BeschreibungSpalte",
        ] {
            test_zahl_feld(&fe, sp, &format!("Fehler, {}", sp), 1, 999)?;
        }
        for w in as_list(&pw(&fe, "NurSchwere", V::Null)) {
            let t = util::s(&w);
            if t.trim().parse::<i64>().is_err() {
                bail!("Fehler, NurSchwere: Ganze Zahlen (z. B. 3 = kritisch, 4 = Warnung).");
            }
        }
    }
    for (i, bl) in as_list(&pw(&p, "VerbrauchsmaterialBlock", V::Null))
        .iter()
        .enumerate()
    {
        let wo = format!("Verbrauchsmaterial-Block {}", i + 1);
        test_oid_text(&V::from(pw_text(bl, "Oid", "")), &format!("{}, OID", wo))?;
        let eintraege = as_list(&pw(bl, "Eintraege", V::Null));
        if eintraege.is_empty() {
            bail!("{}: Es fehlen die Eintraege.", wo);
        }
        for be in &eintraege {
            if !util::is_match(pw_text(be, "Id", "").trim(), "^[0-9A-Fa-f]{2}$") {
                bail!(
                    "{}: Die Id eines Eintrags muss ein Hexwert mit zwei Stellen sein (z. B. 6F).",
                    wo
                );
            }
            test_zahl_feld(be, "Teiler", &format!("{}, Teiler", wo), 1, 100000)?;
        }
    }
    Ok(ProfilTest { name, objekt: p })
}

/// Profil anlegen (id = 0) oder aendern. Ergebnis: Id des Profils.
pub fn save_profil(id: i64, definition: &str, von: &str) -> R<i64> {
    let t = test_profil_definition(definition)?;
    let name = t.name;
    let doppelt = db::scalar_l(
        "SELECT COUNT(*) FROM stat_snmp_profil WHERE name = @n AND profil_id <> @id",
        &prm! {"n" => name.clone(), "id" => id},
    )?;
    if doppelt > 0 {
        bail!("Ein Profil mit dem Namen '{}' gibt es schon.", name);
    }
    if id <= 0 {
        let max = db::scalar_l0("SELECT COALESCE(MAX(reihenfolge), 0) FROM stat_snmp_profil")?;
        db::exec("INSERT INTO stat_snmp_profil (name, reihenfolge, definition, geaendert_von) VALUES (@n, @r, @d, @v)", &prm! {"n" => name.clone(), "r" => max + 10, "d" => definition.trim(), "v" => von})?;
        return db::scalar_l(
            "SELECT profil_id FROM stat_snmp_profil WHERE name = @n",
            &prm! {"n" => name},
        );
    }
    let alt = db::scalar(
        "SELECT name FROM stat_snmp_profil WHERE profil_id = @id",
        &prm! {"id" => id},
    )?;
    if alt.is_null() {
        bail!("Das Profil wurde nicht gefunden.");
    }
    db::exec("UPDATE stat_snmp_profil SET name = @n, definition = @d, geaendert_von = @v WHERE profil_id = @id", &prm! {"n" => name.clone(), "d" => definition.trim(), "v" => von, "id" => id})?;
    if util::s(&alt) != name {
        db::exec(
            "UPDATE stat_geraet_quelle SET profil = @neu WHERE profil = @alt",
            &prm! {"neu" => name, "alt" => util::s(&alt)},
        )?;
    }
    Ok(id)
}

pub fn remove_profil(id: i64) -> R<()> {
    let name = db::scalar(
        "SELECT name FROM stat_snmp_profil WHERE profil_id = @id",
        &prm! {"id" => id},
    )?;
    if name.is_null() {
        bail!("Das Profil wurde nicht gefunden.");
    }
    let n = db::scalar_l(
        "SELECT COUNT(*) FROM stat_geraet_quelle WHERE profil = @n",
        &prm! {"n" => util::s(&name)},
    )?;
    if n > 0 {
        bail!("Das Profil '{}' wird von {} Geraet(en) verwendet. Bitte zuerst dort ein anderes Profil (oder Automatik) waehlen.", util::s(&name), n);
    }
    db::exec(
        "DELETE FROM stat_snmp_profil WHERE profil_id = @id",
        &prm! {"id" => id},
    )?;
    Ok(())
}

/// Reihenfolge der Profile festlegen (bei der automatischen Erkennung gilt der erste Treffer)
pub fn set_profil_reihenfolge(ids: &V) -> R<()> {
    let mut i = 0;
    for id in as_list(ids) {
        i += 10;
        db::exec(
            "UPDATE stat_snmp_profil SET reihenfolge = @r WHERE profil_id = @id",
            &prm! {"r" => i, "id" => util::l(&id)},
        )?;
    }
    Ok(())
}

/// Profile aus dem Text einer snmp_profile.json (Eigenschaft Profile) oder aus einem einzelnen Profilobjekt importieren
pub fn import_profile(text: &str, ueberschreiben: bool, von: &str) -> R<V> {
    if text.trim().is_empty() {
        bail!("Der Text ist leer.");
    }
    let daten: V = match serde_json::from_str(text.trim_start_matches('\u{feff}')) {
        Ok(d) => d,
        Err(e) => bail!("Das ist kein gueltiges JSON: {}", e),
    };
    let liste: Vec<V> = match &daten {
        V::Array(a) => a.clone(),
        d if d.is_object() && d.has("Profile") => as_list(d.g("Profile")),
        d if d.is_object() && d.has("Name") => vec![d.clone()],
        _ => vec![],
    };
    if liste.is_empty() {
        bail!("Im Text wurden keine Profile gefunden (erwartet wird die Eigenschaft 'Profile' oder ein Profil mit 'Name').");
    }
    let (mut neu, mut geaendert, mut uebersprungen) = (0, 0, 0);
    let mut fehler_liste: Vec<V> = Vec::new();
    for p in &liste {
        let mut name = "?".to_string();
        let r = (|| -> R<()> {
            name = pw_text(p, "Name", "?");
            let json_text = serde_json::to_string(p).unwrap_or_default();
            let t = test_profil_definition(&json_text)?;
            let id = db::scalar(
                "SELECT profil_id FROM stat_snmp_profil WHERE name = @n",
                &prm! {"n" => t.name.clone()},
            )?;
            if !id.is_null() {
                if !ueberschreiben {
                    uebersprungen += 1;
                    return Ok(());
                }
                save_profil(util::l(&id), &json_text, von)?;
                geaendert += 1;
            } else {
                save_profil(0, &json_text, von)?;
                neu += 1;
            }
            Ok(())
        })();
        if let Err(e) = r {
            fehler_liste.push(V::from(format!("{}: {}", name, e.msg)));
        }
    }
    Ok(
        json!({"neu": neu, "geaendert": geaendert, "uebersprungen": uebersprungen, "fehler": fehler_liste}),
    )
}

// ============================================================================
// Geraete in der Datenbank (Tabelle stat_geraet_quelle)
// ============================================================================

const QUELLE_SQL_A: &str = "SELECT q.quelle_id, q.ziel, q.bezeichnung, q.modell, q.aktiv, q.profil, q.community, q.snmp_version, q.notiz, q.standort_nr, q.raum, q.geraet_id, q.letzte_abfrage, q.letzter_status, q.letzte_meldung, q.letzte_dauer_ms, q.letzte_seriennummer, q.letztes_profil, q.letzter_erfolg, q.fehler_seit, q.erstellt_am, g.modell AS modell_erfasst, g.name AS name_erfasst";
/// Spalten der Erreichbarkeit (nur, wenn sie in der Datenbank vorhanden sind, siehe erreichbar::spalten_einrichten)
const QUELLE_SQL_PING: &str = ", q.ping_zeit, q.ping_ok, q.ping_ms, q.snmp_ok, q.unerreichbar_seit";
const QUELLE_SQL_Z: &str =
    " FROM stat_geraet_quelle q LEFT JOIN geraet g ON g.geraet_id = q.geraet_id";

fn quelle_sql() -> String {
    let ping = if erreichbar::spalten_da() {
        QUELLE_SQL_PING
    } else {
        ""
    };
    format!("{}{}{}", QUELLE_SQL_A, ping, QUELLE_SQL_Z)
}

/// Geraete lesen (Objekt mit den Spaltennamen als Schluessel)
pub fn quellen(id: i64, nur_aktive: bool) -> R<Vec<Map<String, V>>> {
    let mut sql = quelle_sql();
    let mut p: Map<String, V> = Map::new();
    let mut w: Vec<&str> = Vec::new();
    if id > 0 {
        w.push("q.quelle_id = @id");
        p.insert("id".into(), V::from(id));
    }
    if nur_aktive {
        w.push("q.aktiv = 1");
    }
    if !w.is_empty() {
        sql.push_str(&format!(" WHERE {}", w.join(" AND ")));
    }
    sql.push_str(" ORDER BY q.quelle_id");
    db::query(&sql, &p)
}

fn nicht_leer(v: &V) -> bool {
    !v.is_null() && !util::s(v).is_empty()
}

pub fn quelle_ansicht(q: &Map<String, V>) -> V {
    let gid = if nicht_leer(q.g("geraet_id")) {
        V::from(q.l("geraet_id"))
    } else {
        V::Null
    };
    let dauer = if nicht_leer(q.g("letzte_dauer_ms")) {
        V::from(q.l("letzte_dauer_ms"))
    } else {
        V::Null
    };
    json!({
        "id": q.l("quelle_id"),
        "ziel": q.s("ziel"),
        "bezeichnung": q.s("bezeichnung"),
        "modell": q.s("modell"),
        "modellErfasst": q.s("modell_erfasst"),
        "nameErfasst": q.s("name_erfasst"),
        "aktiv": q.b("aktiv"),
        "profil": q.s("profil"),
        "community": q.s("community"),
        "snmpVersion": q.s("snmp_version"),
        "notiz": q.s("notiz"),
        "standortNr": q.s("standort_nr"),
        "raum": q.s("raum"),
        "geraetId": gid,
        "letzteAbfrage": q.g("letzte_abfrage").clone(),
        "status": q.s("letzter_status"),
        "meldung": q.s("letzte_meldung"),
        "dauerMs": dauer,
        "seriennummer": q.s("letzte_seriennummer"),
        "letztesProfil": q.s("letztes_profil"),
        "letzterErfolg": q.g("letzter_erfolg").clone(),
        "fehlerSeit": q.g("fehler_seit").clone(),
        "pingZeit": q.g("ping_zeit").clone(),
        "pingOk": opt_bool(q.g("ping_ok")),
        "pingMs": if nicht_leer(q.g("ping_ms")) { V::from(q.l("ping_ms")) } else { V::Null },
        "snmpOk": opt_bool(q.g("snmp_ok")),
        "unerreichbarSeit": q.g("unerreichbar_seit").clone()
    })
}

/// 1/0 aus der Datenbank als true/false, NULL (oder fehlende Spalte) als null
fn opt_bool(v: &V) -> V {
    if nicht_leer(v) {
        V::from(util::l(v) != 0)
    } else {
        V::Null
    }
}

/// Geraet fuer den Abfrage-Arbeiter
pub fn zu_abfrage_geraet(q: &Map<String, V>) -> AbfrageGeraet {
    AbfrageGeraet {
        id: q.l("quelle_id"),
        geraet_id: if nicht_leer(q.g("geraet_id")) {
            q.l("geraet_id")
        } else {
            0
        },
        ziel: q.s("ziel"),
        profil: q.s("profil"),
        community: q.s("community"),
        snmp_version: q.s("snmp_version"),
    }
}

/// Textfeld aus der Eingabe lesen (getrimmt), mit Laengen- und Umbruchpruefung
fn text_feld(
    b: &Map<String, V>,
    name: &str,
    max: usize,
    anzeige: &str,
    kein_umbruch: bool,
) -> R<String> {
    let v = if b.g(name).is_null() {
        String::new()
    } else {
        util::s(b.g(name)).trim().to_string()
    };
    if v.chars().count() > max {
        bail!("{}: hoechstens {} Zeichen.", anzeige, max);
    }
    if kein_umbruch && v.contains(['\r', '\n']) {
        bail!("{}: Zeilenumbrueche sind nicht erlaubt.", anzeige);
    }
    Ok(v)
}

/// Eingaben fuer ein Geraet pruefen. Ergebnis: bereinigte Werte.
pub fn test_quelle_eingabe(b: &Map<String, V>) -> R<Map<String, V>> {
    let ziel = text_feld(b, "ziel", 255, "Adresse", true)?;
    if !test_ziel_name(&ziel) {
        bail!("Adresse: Bitte eine IP-Adresse oder einen Hostnamen ohne http:// und ohne Port eingeben.");
    }
    let mut profil = text_feld(b, "profil", 100, "Profil", true)?;
    if profil == "auto" || profil == "-" {
        profil.clear();
    }
    if !profil.is_empty() {
        let n = db::scalar_l(
            "SELECT COUNT(*) FROM stat_snmp_profil WHERE name = @n",
            &prm! {"n" => profil.clone()},
        )?;
        if n == 0 {
            bail!("Das Profil '{}' gibt es nicht.", profil);
        }
    }
    let comm = text_feld(b, "community", 100, "Community", true)?;
    let ver = text_feld(b, "snmpVersion", 5, "SNMP-Version", true)?;
    if !ver.is_empty() && ver != "1" && ver != "2c" {
        bail!("SNMP-Version: leer lassen, 1 oder 2c.");
    }
    let aktiv = if b.has("aktiv") { b.b("aktiv") } else { true };
    let standort = text_feld(b, "standortNr", 20, "Standort", true)?;
    if !standort.is_empty() {
        if !einst::test_standort_nr(&standort) {
            bail!("Standort: Die Standortnummer ist ungueltig (1 bis 20 Zeichen: Buchstaben, Ziffern, Punkt, Bindestrich, Unterstrich).");
        }
        let sn = db::scalar_l(
            "SELECT COUNT(*) FROM stat_standort WHERE standort_nr = @n",
            &prm! {"n" => standort.clone()},
        )?;
        if sn == 0 {
            bail!(
                "Den Standort {} gibt es nicht. Bitte zuerst unter Einstellungen > Standorte anlegen.",
                standort
            );
        }
    }
    let mut o: Map<String, V> = Map::new();
    o.insert("ziel".into(), V::from(ziel));
    o.insert(
        "bezeichnung".into(),
        V::from(text_feld(b, "bezeichnung", 150, "Geraetename", true)?),
    );
    o.insert(
        "modell".into(),
        V::from(text_feld(b, "modell", 150, "Modell", true)?),
    );
    o.insert("aktiv".into(), V::from(aktiv));
    o.insert("profil".into(), V::from(profil));
    o.insert("community".into(), V::from(comm));
    o.insert("snmp_version".into(), V::from(ver));
    o.insert(
        "notiz".into(),
        V::from(text_feld(b, "notiz", 500, "Notiz", false)?),
    );
    o.insert("standortNr".into(), V::from(standort));
    o.insert(
        "raum".into(),
        V::from(text_feld(b, "raum", 100, "Raum", true)?),
    );
    Ok(o)
}

fn null_wenn_leer(s: String) -> V {
    if s.is_empty() {
        V::Null
    } else {
        V::from(s)
    }
}

/// Geraet anlegen (id = 0) oder aendern.
pub fn save_quelle(b: &Map<String, V>, id: i64, von: &str) -> R<i64> {
    let w = test_quelle_eingabe(b)?;
    let doppelt = db::scalar_l(
        "SELECT COUNT(*) FROM stat_geraet_quelle WHERE ziel = @z AND quelle_id <> @id",
        &prm! {"z" => w.g("ziel").clone(), "id" => id},
    )?;
    if doppelt > 0 {
        bail!("Das Geraet {} ist schon eingetragen.", w.s("ziel"));
    }

    // Standort, Raum und Modell: leer wird als NULL gespeichert
    let mut p = prm! {"z" => w.g("ziel").clone(), "b" => w.g("bezeichnung").clone(), "mo" => null_wenn_leer(w.s("modell")), "a" => w.g("aktiv").clone(), "pr" => w.g("profil").clone(), "c" => w.g("community").clone(), "v" => w.g("snmp_version").clone(), "n" => w.g("notiz").clone(), "sn" => null_wenn_leer(w.s("standortNr")), "rm" => null_wenn_leer(w.s("raum")), "von" => von};
    if id <= 0 {
        db::exec("INSERT INTO stat_geraet_quelle (ziel, bezeichnung, modell, aktiv, profil, community, snmp_version, notiz, standort_nr, raum, geaendert_von) VALUES (@z, @b, @mo, @a, @pr, @c, @v, @n, @sn, @rm, @von)", &p)?;
        return db::scalar_l(
            "SELECT quelle_id FROM stat_geraet_quelle WHERE ziel = @z",
            &prm! {"z" => w.g("ziel").clone()},
        );
    }
    let vorhanden = db::scalar_l(
        "SELECT COUNT(*) FROM stat_geraet_quelle WHERE quelle_id = @id",
        &prm! {"id" => id},
    )?;
    if vorhanden == 0 {
        bail!("Das Geraet wurde nicht gefunden.");
    }
    p.insert("id".into(), V::from(id));
    db::exec("UPDATE stat_geraet_quelle SET ziel = @z, bezeichnung = @b, modell = @mo, aktiv = @a, profil = @pr, community = @c, snmp_version = @v, notiz = @n, standort_nr = @sn, raum = @rm, geaendert_von = @von WHERE quelle_id = @id", &p)?;
    Ok(id)
}

/// Sammelaktionen fuer mehrere Geraete: aktivieren, deaktivieren, loeschen, profil (Wert), community (Wert), standort (Standortnummer, leer = keine)
pub fn quellen_aktion(ids: &V, aktion: &str, wert: &str) -> R<u64> {
    let liste = util::id_liste(as_list(ids).iter().map(util::l));
    let n = match aktion {
        "aktivieren" => db::exec0(&format!(
            "UPDATE stat_geraet_quelle SET aktiv = 1 WHERE quelle_id IN ({})",
            liste
        ))?,
        "deaktivieren" => db::exec0(&format!(
            "UPDATE stat_geraet_quelle SET aktiv = 0 WHERE quelle_id IN ({})",
            liste
        ))?,
        "loeschen" => db::exec0(&format!(
            "DELETE FROM stat_geraet_quelle WHERE quelle_id IN ({})",
            liste
        ))?,
        "profil" => {
            let mut pn = wert.trim().to_string();
            if pn == "auto" {
                pn.clear();
            }
            if !pn.is_empty() {
                let c = db::scalar_l(
                    "SELECT COUNT(*) FROM stat_snmp_profil WHERE name = @n",
                    &prm! {"n" => pn.clone()},
                )?;
                if c == 0 {
                    bail!("Das Profil '{}' gibt es nicht.", pn);
                }
            }
            db::exec(
                &format!(
                    "UPDATE stat_geraet_quelle SET profil = @p WHERE quelle_id IN ({})",
                    liste
                ),
                &prm! {"p" => pn},
            )?
        }
        "standort" => {
            let sw = wert.trim().to_string();
            let mut sv = V::Null;
            if !sw.is_empty() {
                if !einst::test_standort_nr(&sw) {
                    bail!("Die Standortnummer ist ungueltig (1 bis 20 Zeichen: Buchstaben, Ziffern, Punkt, Bindestrich, Unterstrich).");
                }
                let c = db::scalar_l(
                    "SELECT COUNT(*) FROM stat_standort WHERE standort_nr = @n",
                    &prm! {"n" => sw.clone()},
                )?;
                if c == 0 {
                    bail!("Den Standort {} gibt es nicht.", sw);
                }
                sv = V::from(sw);
            }
            db::exec(
                &format!(
                    "UPDATE stat_geraet_quelle SET standort_nr = @s WHERE quelle_id IN ({})",
                    liste
                ),
                &prm! {"s" => sv},
            )?
        }
        "community" => {
            let cv = wert.trim().to_string();
            if cv.chars().count() > 100 || cv.contains(['\r', '\n']) {
                bail!("Community: hoechstens 100 Zeichen ohne Zeilenumbruch.");
            }
            db::exec(
                &format!(
                    "UPDATE stat_geraet_quelle SET community = @c WHERE quelle_id IN ({})",
                    liste
                ),
                &prm! {"c" => cv},
            )?
        }
        _ => bail!("Unbekannte Aktion."),
    };
    Ok(n)
}

struct ListenEintrag {
    zeile: usize,
    ziel: String,
    profil: String,
    community: String,
}

/// Eine Zeile je Geraet einlesen: <IP oder Hostname> [Profil] [Community], Leerzeilen und Text hinter # werden ignoriert.
/// Die Spalten sind durch Leerzeichen, Tabulator oder Semikolon getrennt, "-" bedeutet "nicht angegeben".
fn geraeteliste_lesen(text: &str) -> Vec<ListenEintrag> {
    let mut erg: Vec<ListenEintrag> = Vec::new();
    let mut gesehen: HashSet<String> = HashSet::new();
    for (i, zeile) in text.lines().enumerate() {
        let t = util::ersetze(zeile, "#.*$", "");
        let t = t.trim();
        if t.is_empty() {
            continue;
        }
        let f: Vec<String> = util::teile(t, r"[;\s]+")
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect();
        if f.is_empty() {
            continue;
        }
        let ziel = f[0].clone();
        if !gesehen.insert(ziel.to_lowercase()) {
            continue;
        }
        erg.push(ListenEintrag {
            zeile: i + 1,
            ziel,
            profil: if f.len() >= 2 && f[1] != "-" {
                f[1].clone()
            } else {
                String::new()
            },
            community: if f.len() >= 3 && f[2] != "-" {
                f[2].clone()
            } else {
                String::new()
            },
        });
    }
    erg
}

/// Geraete aus einer Liste (Text) hinzufuegen. Vorhandene Adressen bleiben unveraendert.
pub fn import_geraete(text: &str, von: &str) -> R<V> {
    if text.chars().count() > 200000 {
        bail!("Die Liste ist zu gross.");
    }
    let profile: std::collections::HashMap<String, String> = profil_namen()?
        .into_iter()
        .map(|n| (n.to_lowercase(), n))
        .collect();
    let (mut neu, mut vorhanden) = (0, 0);
    let mut fehler_liste: Vec<V> = Vec::new();
    for g in geraeteliste_lesen(text.trim_start_matches('\u{feff}')) {
        if !test_ziel_name(&g.ziel) {
            fehler_liste.push(V::from(format!(
                "Zeile {}: '{}' ist keine gueltige Adresse.",
                g.zeile, g.ziel
            )));
            continue;
        }
        let mut profil = String::new();
        if !g.profil.is_empty() && g.profil != "auto" {
            match profile.get(&g.profil.to_lowercase()) {
                Some(p) => profil = p.clone(),
                None => {
                    fehler_liste.push(V::from(format!(
                        "Zeile {}: Das Profil '{}' gibt es nicht.",
                        g.zeile, g.profil
                    )));
                    continue;
                }
            }
        }
        if g.community.chars().count() > 100 {
            fehler_liste.push(V::from(format!(
                "Zeile {}: Die Community ist zu lang.",
                g.zeile
            )));
            continue;
        }
        let c = db::scalar_l(
            "SELECT COUNT(*) FROM stat_geraet_quelle WHERE ziel = @z",
            &prm! {"z" => g.ziel.clone()},
        )?;
        if c > 0 {
            vorhanden += 1;
            continue;
        }
        match db::exec("INSERT INTO stat_geraet_quelle (ziel, aktiv, profil, community, geaendert_von) VALUES (@z, 1, @p, @c, @v)", &prm! {"z" => g.ziel.clone(), "p" => profil, "c" => g.community.clone(), "v" => von}) {
            Ok(_) => neu += 1,
            Err(e) => fehler_liste.push(V::from(format!("Zeile {}: {}", g.zeile, e.msg))),
        }
    }
    Ok(json!({"neu": neu, "vorhanden": vorhanden, "fehler": fehler_liste}))
}

/// Ergebnis einer Abfrage beim Geraet vermerken (Sammlung, nach jedem fertigen Geraet)
pub fn set_quelle_status(res: &V, zeit: chrono::NaiveDateTime) -> R<()> {
    let st = res.s("Status");
    let gut = st == "OK" || st == "Schon vorhanden";
    let meld: String = res.s("Meldung").chars().take(1000).collect();
    let id = res.l("Id");
    let t = util::iso_zeit(&zeit);
    db::exec("UPDATE stat_geraet_quelle SET letzte_abfrage = @t, letzter_status = @s, letzte_meldung = @m, letzte_dauer_ms = @d, letztes_profil = @pr WHERE quelle_id = @id", &prm! {"t" => t.clone(), "s" => st, "m" => meld, "d" => res.l("DauerMs"), "pr" => res.s("Profil"), "id" => id})?;
    if gut {
        db::exec("UPDATE stat_geraet_quelle SET letzter_erfolg = @t, fehler_seit = NULL WHERE quelle_id = @id", &prm! {"t" => t.clone(), "id" => id})?;
        if !res.s("Seriennummer").is_empty() {
            db::exec(
                "UPDATE stat_geraet_quelle SET letzte_seriennummer = @sn WHERE quelle_id = @id",
                &prm! {"sn" => res.s("Seriennummer"), "id" => id},
            )?;
        }
        if !res.g("GeraetId").is_null() {
            db::exec(
                "UPDATE stat_geraet_quelle SET geraet_id = @g WHERE quelle_id = @id",
                &prm! {"g" => res.l("GeraetId"), "id" => id},
            )?;
        }
    } else {
        db::exec("UPDATE stat_geraet_quelle SET fehler_seit = @t WHERE quelle_id = @id AND fehler_seit IS NULL", &prm! {"t" => t.clone(), "id" => id})?;
    }
    erreichbarkeit_vermerken(res, &t)?;
    Ok(())
}

/// Ergebnis der Erreichbarkeitspruefung (Ping, SNMP) beim Geraet vermerken. Ohne Pruefung (ausgeschaltet) bleibt alles, wie es war.
fn erreichbarkeit_vermerken(res: &V, t: &str) -> R<()> {
    let e = res.g("Erreichbarkeit");
    if !erreichbar::spalten_da() || !e.is_object() {
        return Ok(());
    }
    let zahl = |v: &V| -> V {
        if v.is_null() {
            V::Null
        } else {
            V::from(i64::from(util::b(v)))
        }
    };
    let ms = if e.g("PingMs").is_null() {
        V::Null
    } else {
        V::from(e.l("PingMs"))
    };
    let id = res.l("Id");
    db::exec("UPDATE stat_geraet_quelle SET ping_zeit = @t, ping_ok = @p, ping_ms = @ms, snmp_ok = @s WHERE quelle_id = @id", &prm! {"t" => t, "p" => zahl(e.g("PingOk")), "ms" => ms, "s" => zahl(e.g("SnmpOk")), "id" => id})?;
    // Beginn der Zeit ohne Antwort: bleibt, solange das Geraet unerreichbar ist, und wird geloescht, sobald es antwortet
    match e.g("Erreichbar").as_bool() {
        Some(true) => {
            db::exec(
                "UPDATE stat_geraet_quelle SET unerreichbar_seit = NULL WHERE quelle_id = @id",
                &prm! {"id" => id},
            )?;
        }
        Some(false) => {
            db::exec("UPDATE stat_geraet_quelle SET unerreichbar_seit = @t WHERE quelle_id = @id AND unerreichbar_seit IS NULL", &prm! {"t" => t, "id" => id})?;
        }
        None => {}
    }
    Ok(())
}

// ============================================================================
// Erster Start: vorhandene Listen uebernehmen
// ============================================================================

/// Profile, die noch das fruehere Web-Modul "canon-remoteui" nennen, auf reines SNMP umstellen: "Web" entfernen und die
/// fehlenden Abschnitte (Geraet, Status, Papier, Fehler, Verbrauchsmaterial) aus dem eingebetteten Canon-Profil ergaenzen.
/// Eigene Eintraege bleiben unveraendert. Ohne "Web" im Profil tut die Funktion nichts, sie darf also bei jedem Start laufen.
pub fn profile_ohne_web_umstellen() -> R<()> {
    const MATERIAL_TABELLE: &str = "1.3.6.1.2.1.43.11.1.1";
    let rows = db::rows0(
        "SELECT profil_id, name, definition FROM stat_snmp_profil WHERE definition LIKE '%\"Web\"%'",
    )?;
    if rows.is_empty() {
        return Ok(());
    }
    let vorlage: V = serde_json::from_str::<V>(crate::schema::SNMP_PROFILE)
        .ok()
        .map(|d| as_list(d.g("Profile")))
        .and_then(|l| l.into_iter().find(|p| p.s("Name") == "canon-ir-adv"))
        .unwrap_or(V::Null);
    for r in rows {
        let id = util::l(&r[0]);
        let name = util::s(&r[1]);
        let mut p: V = match serde_json::from_str(&util::s(&r[2])) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let o = match p.as_object_mut() {
            Some(o) => o,
            None => continue,
        };
        if o.remove("Web").is_none() {
            continue;
        }
        if let Some(vg) = vorlage.get("Geraet").and_then(|x| x.as_object()) {
            let ziel = o.entry("Geraet").or_insert_with(|| json!({}));
            if let Some(go) = ziel.as_object_mut() {
                for (k, v) in vg {
                    if !go.contains_key(k) {
                        go.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        // Die Beschreibung des mitgelieferten Profils nannte die Remote UI: durch den neuen Text ersetzen
        let alt_text = o.get("Beschreibung").map(util::s).unwrap_or_default();
        if alt_text.contains("Remote UI") {
            if let Some(b) = vorlage.get("Beschreibung") {
                o.insert("Beschreibung".to_string(), b.clone());
            }
        }
        for k in ["Status", "Papier", "Fehler"] {
            if !o.contains_key(k) {
                if let Some(v) = vorlage.get(k) {
                    o.insert(k.to_string(), v.clone());
                }
            }
        }
        let hat_material = o
            .get("Verbrauchsmaterial")
            .map(|m| !as_list(m).is_empty())
            .unwrap_or(false);
        if !hat_material {
            if let Some(v) = vorlage.get("Verbrauchsmaterial") {
                o.insert("Verbrauchsmaterial".to_string(), v.clone());
            }
        } else if let Some(V::Array(liste)) = o.get_mut("Verbrauchsmaterial") {
            // Resttonerbehaelter melden den Fuellstand: die Klasse (Spalte 4) sagt es der Auswertung
            for m in liste.iter_mut() {
                if let Some(mo) = m.as_object_mut() {
                    let tab = mo.get("Tabelle").map(util::s).unwrap_or_default();
                    if tab == MATERIAL_TABELLE && !mo.contains_key("KlasseSpalte") {
                        mo.insert("KlasseSpalte".to_string(), json!(4));
                    }
                }
            }
        }
        let text = serde_json::to_string_pretty(&p).unwrap_or_default();
        if let Err(e) = test_profil_definition(&text) {
            log::warn(&format!(
                "Profil '{}': Die Umstellung auf reines SNMP ergibt kein gueltiges Profil und wurde nicht gespeichert: {}",
                name, e.msg
            ));
            continue;
        }
        db::exec(
            "UPDATE stat_snmp_profil SET definition = @d, geaendert_von = @v WHERE profil_id = @id",
            &prm! {"d" => text, "v" => "Umstellung", "id" => id},
        )?;
        log::info(&format!(
            "SNMP-Profil '{}': Das Web-Modul (Remote UI) wurde entfernt, Status, Papier und Fehler kommen jetzt per SNMP.",
            name
        ));
    }
    Ok(())
}

pub fn init_abfrage_daten(geraete_datei: &str, profil_datei: &str) -> R<()> {
    if einst::get("intern.import_erledigt") == "1" {
        return Ok(());
    }
    let mut importiert = false;

    // Profile: eine Datei neben dem Programm (oder --profil-datei) hat Vorrang, sonst gelten die eingebetteten
    let np = db::scalar_l0("SELECT COUNT(*) FROM stat_snmp_profil")?;
    if np == 0 {
        let mut quelle = "den eingebetteten Profilen".to_string();
        let r = (|| -> R<()> {
            let text = if !profil_datei.is_empty() && std::path::Path::new(profil_datei).is_file() {
                quelle = profil_datei.to_string();
                std::fs::read_to_string(profil_datei).map_err(|e| Err::other(e.to_string()))?
            } else {
                crate::schema::SNMP_PROFILE.to_string()
            };
            let r = import_profile(&text, false, "Import beim Start")?;
            log::info(&format!(
                "SNMP-Profile aus {} uebernommen: {} neu",
                quelle,
                r.i("neu")
            ));
            for f in r.a("fehler").cloned().unwrap_or_default() {
                log::warn(&format!("Profilimport: {}", util::s(&f)));
            }
            if r.i("neu") > 0 {
                importiert = true;
            }
            Ok(())
        })();
        if let Err(e) = r {
            log::warn(&format!(
                "Profilimport aus {} fehlgeschlagen: {}",
                quelle, e.msg
            ));
        }
    }

    let nq = db::scalar_l0("SELECT COUNT(*) FROM stat_geraet_quelle")?;
    if nq == 0 && !geraete_datei.is_empty() && std::path::Path::new(geraete_datei).is_file() {
        let r = (|| -> R<()> {
            let text =
                std::fs::read_to_string(geraete_datei).map_err(|e| Err::other(e.to_string()))?;
            let r = import_geraete(&text, "Import beim Start")?;
            log::info(&format!(
                "Geraete aus {} uebernommen: {} neu",
                geraete_datei,
                r.i("neu")
            ));
            for f in r.a("fehler").cloned().unwrap_or_default() {
                log::warn(&format!("Geraeteimport: {}", util::s(&f)));
            }
            if r.i("neu") > 0 {
                importiert = true;
            }
            Ok(())
        })();
        if let Err(e) = r {
            log::warn(&format!(
                "Geraeteimport aus {} fehlgeschlagen: {}",
                geraete_datei, e.msg
            ));
        }
    }
    if importiert {
        einst::set("intern.import_erledigt", "1", "Import beim Start")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ziel_namen() {
        assert!(test_ziel_name("192.0.2.20"));
        assert!(test_ziel_name("drucker-01.example.org"));
        assert!(!test_ziel_name("http://x"));
        assert!(!test_ziel_name("a:80"));
        assert!(!test_ziel_name(""));
    }

    #[test]
    fn profil_pruefen() {
        let ok = r#"{"Name":"t1","Hersteller":"X","Geraet":{"Seriennummer":["1.3.6.1.2.1.43.5.1.1.17.1"]},"Zaehler":[{"Gruppe":"haupt","Id":"a","Oid":"1.3.6.1.2.1.43.10.2.1.4.1.1"}]}"#;
        assert_eq!(test_profil_definition(ok).unwrap().name, "t1");
        let ohne_ser = r#"{"Name":"t2","Hersteller":"X","Zaehler":[{"Oid":"1.3.6.1.2"}]}"#;
        assert!(test_profil_definition(ohne_ser)
            .unwrap_err()
            .msg
            .contains("Seriennummer"));
        assert!(test_profil_definition("{").is_err());
        assert!(test_profil_definition(r#"{"Name":"-x","Hersteller":"X"}"#).is_err());
    }

    #[test]
    fn mitgelieferte_profile_sind_gueltig() {
        let d: V = serde_json::from_str(crate::schema::SNMP_PROFILE.trim_start_matches('\u{feff}'))
            .unwrap();
        let liste = as_list(d.g("Profile"));
        assert!(!liste.is_empty());
        for p in liste {
            let t = serde_json::to_string(&p).unwrap();
            if let Err(e) = test_profil_definition(&t) {
                panic!("Profil {} ungueltig: {}", p.s("Name"), e.msg);
            }
        }
    }

    #[test]
    fn listen() {
        let l = geraeteliste_lesen(
            "# Kommentar\n10.0.0.1 auto public\n10.0.0.2;-;x # Rest\n\n10.0.0.1\n",
        );
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].community, "public");
        assert_eq!(l[1].profil, "");
        assert_eq!(l[1].community, "x");
        assert_eq!(l[1].zeile, 3);
    }
}
