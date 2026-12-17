//! Speichert das Ergebnis einer Geraeteabfrage in der Datenbank (Schema: schema.sql, Teil 1).
//!
//! Pro Abfrage wird in einer Transaktion geschrieben: Geraet (Stammdaten werden aktualisiert), Abfragekopf, Geraetestatus,
//! Fehler, Papier, Verbrauchsmaterial (Toner), Zaehler.
//!
//! Ein Geraet ist durch Hersteller und Seriennummer eindeutig. Gibt es zu Geraet und Abfragezeitpunkt schon eine Abfrage,
//! wird nichts doppelt geschrieben (neu = false).
//!
//! Erwartete Schluessel des Objekts (wie bei snmp::get_printer_info; Gross-/Kleinschreibung egal): Abfragezeitpunkt,
//! Geraet (Name, Produkt, Seriennummer, Standort; optional Hersteller, Modell), Geraetestatus, Fehlerinformationen (Eintraege,
//! Rohcodes, Anzahl), Papier, Verbrauchsmaterial (Art, Farbe, ProzentRest), Zaehler (Hauptzaehler, Senden).

use std::collections::HashMap;

use chrono::Timelike;

use crate::util::{self, Jx};
use crate::{bail, db, json, prm, Map, R, V};

const FEHLER_FELDER: [&str; 9] = [
    "Code",
    "Meldung",
    "Detail",
    "MeldungZuCode",
    "Quelle",
    "Papierformat",
    "Farbe",
    "Trommel",
    "Wert1",
];

struct TypInfo {
    id: i64,
    name: String,
}

/// Eigenschaft als Liste lesen (nie null, auch bei 0 oder 1 Element)
pub fn liste(o: &V, name: &str) -> Vec<V> {
    match o.g(name) {
        V::Null => vec![],
        V::Array(a) => a.clone(),
        x => vec![x.clone()],
    }
}

fn prop<'a>(o: &'a V, name: &str) -> &'a V {
    o.g(name)
}

/// Text auf n Zeichen kuerzen; Null bleibt Null
pub fn limit(v: &V, n: usize) -> V {
    if v.is_null() {
        return V::Null;
    }
    let t = util::s(v);
    if t.chars().count() > n {
        V::from(t.chars().take(n).collect::<String>())
    } else {
        V::from(t)
    }
}

fn limit_s(t: &str, n: usize) -> V {
    limit(&V::from(t), n)
}

/// Mehrere Zeilen mit einem INSERT pro Paket schreiben. suffix wird hinter VALUES angehaengt, z. B. ON CONFLICT ... DO NOTHING
fn add_rows(tabelle: &str, spalten: &[&str], rows: &[Vec<V>], suffix: &str) -> R<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let chunk = (1500 / spalten.len()).max(1);
    for teil in rows.chunks(chunk) {
        let mut par: Map<String, V> = Map::new();
        let mut tuples: Vec<String> = Vec::new();
        for (r, zeile) in teil.iter().enumerate() {
            let mut ph: Vec<String> = Vec::new();
            for c in 0..spalten.len() {
                let k = format!("r{}c{}", r, c);
                par.insert(k.clone(), zeile[c].clone());
                ph.push(format!("@{}", k));
            }
            tuples.push(format!("({})", ph.join(",")));
        }
        let mut sql = format!(
            "INSERT INTO {} ({}) VALUES {}",
            tabelle,
            spalten.join(", "),
            tuples.join(", ")
        );
        if !suffix.is_empty() {
            sql.push(' ');
            sql.push_str(suffix);
        }
        db::exec(&sql, &par)?;
    }
    Ok(())
}

/// Zaehler einer Gruppe schreiben; zaehler_typ wird je Hersteller bei Bedarf angelegt oder aktualisiert
fn add_zaehler_rows(
    typ_cache: &mut HashMap<String, TypInfo>,
    herst: &str,
    gruppe: &str,
    liste: &[V],
    abfrage_id: i64,
    geraet_id: i64,
) -> R<usize> {
    let mut rows: Vec<Vec<V>> = Vec::new();
    let mut pos = 0;
    for co in liste {
        if co.is_null() {
            continue;
        }
        let kennung = util::s(prop(co, "Id"))
            .trim()
            .chars()
            .take(100)
            .collect::<String>();
        if kennung.is_empty() {
            continue;
        }
        pos += 1;
        let nm = limit(prop(co, "Name"), 150);
        let nm_s = if nm.is_null() {
            String::new()
        } else {
            util::s(&nm)
        };
        let ck = format!("{}|{}", herst, kennung).to_lowercase();
        let noetig = match typ_cache.get(&ck) {
            None => true,
            Some(ti) => !nm_s.is_empty() && !util::gleich(&ti.name, &nm_s),
        };
        if noetig {
            db::exec("INSERT INTO zaehler_typ (hersteller, kennung, name) VALUES (@h, @k, @name) ON CONFLICT (hersteller, kennung) DO UPDATE SET name = COALESCE(EXCLUDED.name, zaehler_typ.name)", &prm! {"h" => herst, "k" => kennung.clone(), "name" => nm.clone()})?;
            let tid = db::scalar_l(
                "SELECT zaehlertyp_id FROM zaehler_typ WHERE hersteller = @h AND kennung = @k",
                &prm! {"h" => herst, "k" => kennung.clone()},
            )?;
            typ_cache.insert(
                ck.clone(),
                TypInfo {
                    id: tid,
                    name: nm_s,
                },
            );
        }
        let tid = typ_cache[&ck].id;
        rows.push(vec![
            abfrage_id.into(),
            geraet_id.into(),
            gruppe.into(),
            (pos as i64).into(),
            tid.into(),
            util::l(prop(co, "Anzahl")).into(),
        ]);
    }
    add_rows(
        "zaehler",
        &[
            "abfrage_id",
            "geraet_id",
            "gruppe",
            "pos",
            "zaehlertyp_id",
            "anzahl",
        ],
        &rows,
        "",
    )?;
    Ok(rows.len())
}

/// Speichert eine Abfrage. Ergebnis: AbfrageId, GeraetId, Hersteller, Seriennummer, Abfragezeitpunkt, Neu.
/// Gibt einen Fehler zurueck, wenn nicht gespeichert werden kann (die Transaktion wird dann zurueckgerollt).
pub fn save_printer_info(d: &V, hersteller: &str, base_url: &str) -> R<V> {
    let mut typ_cache: HashMap<String, TypInfo> = HashMap::new();
    let dev = d.g("Geraet");

    // Hersteller: Parameter, sonst Geraet.Hersteller, sonst Canon
    let mut herst = hersteller.to_string();
    if herst.is_empty() {
        herst = util::s(prop(dev, "Hersteller"));
    }
    if herst.is_empty() {
        herst = "Canon".into();
    }
    herst = herst.trim().chars().take(50).collect();

    let ser = util::s(prop(dev, "Seriennummer"));
    if ser.trim().is_empty() {
        bail!("Das Objekt enthaelt keine Seriennummer (Geraet.Seriennummer). Es wurde nichts gespeichert.");
    }
    let ser = ser.trim().to_string();

    // Modell: Geraet.Modell, sonst Produktname ohne die Seriennummer in Klammern am Ende
    let mut modell = util::s(prop(dev, "Modell"));
    if modell.is_empty() {
        let prod = util::s(prop(dev, "Produkt"));
        if !prod.is_empty() {
            modell = util::ersetze(&prod, r"\s*\([^()]*\)\s*$", "")
                .trim()
                .to_string();
        }
    }

    let ts_raw = match util::zeit(d.g("Abfragezeitpunkt")) {
        Some(t) => t,
        None => bail!("Das Objekt enthaelt keinen Abfragezeitpunkt. Es wurde nichts gespeichert."),
    };
    let ts = ts_raw.with_nanosecond(0).unwrap_or(ts_raw); // sekundengenau
    let ts_s = util::iso_zeit(&ts);

    let fi = d.g("Fehlerinformationen");
    let fe = liste(fi, "Eintraege");
    let codes = liste(fi, "Rohcodes");
    let f_anz: i64 = if prop(fi, "Anzahl").is_null() {
        fe.len() as i64
    } else {
        util::l(prop(fi, "Anzahl"))
    };

    let z_obj = d.g("Zaehler");
    let haupt = liste(z_obj, "Hauptzaehler");
    let send_obj = prop(z_obj, "Senden");
    let senden = liste(send_obj, "Zaehler");
    let app_id = prop(send_obj, "AnwendungsId");

    db::begin()?;
    let res = (|| -> R<(i64, i64, bool)> {
        // 1) Geraet anlegen oder Stammdaten aktualisieren (Schluessel: Hersteller + Seriennummer)
        let sql = "INSERT INTO geraet (hersteller, seriennummer, modell, name, produkt, standort, base_url, zuletzt_erfasst) \
            VALUES (@herst, @ser, @modell, @name, @produkt, @standort, @base, @ts) \
            ON CONFLICT (hersteller, seriennummer) DO UPDATE SET modell = COALESCE(EXCLUDED.modell, geraet.modell), name = COALESCE(EXCLUDED.name, geraet.name), \
            produkt = COALESCE(EXCLUDED.produkt, geraet.produkt), standort = COALESCE(EXCLUDED.standort, geraet.standort), \
            base_url = COALESCE(EXCLUDED.base_url, geraet.base_url), \
            zuletzt_erfasst = GREATEST(COALESCE(geraet.zuletzt_erfasst, EXCLUDED.zuletzt_erfasst), EXCLUDED.zuletzt_erfasst)";
        db::exec(
            sql,
            &prm! {"herst" => herst.clone(), "ser" => ser.clone(), "modell" => limit_s(&modell, 150), "name" => limit(prop(dev, "Name"), 255), "produkt" => limit(prop(dev, "Produkt"), 255), "standort" => limit(prop(dev, "Standort"), 255), "base" => limit_s(base_url, 255), "ts" => ts_s.clone()},
        )?;
        let geraet_id = db::scalar_l(
            "SELECT geraet_id FROM geraet WHERE hersteller = @herst AND seriennummer = @ser",
            &prm! {"herst" => herst.clone(), "ser" => ser.clone()},
        )?;

        // 2) Gibt es die Abfrage schon?
        let vorh = db::scalar(
            "SELECT abfrage_id FROM abfrage WHERE geraet_id = @g AND abfragezeitpunkt = @ts",
            &prm! {"g" => geraet_id, "ts" => ts_s.clone()},
        )?;
        if !vorh.is_null() {
            return Ok((util::l(&vorh), geraet_id, false));
        }

        // 3) Abfragekopf
        let code_texte: Vec<String> = codes.iter().map(util::s).collect();
        db::exec("INSERT INTO abfrage (geraet_id, abfragezeitpunkt, fehler_anzahl, fehler_rohcodes, senden_anwendungs_id) VALUES (@g, @ts, @n, @codes, @app)", &prm! {"g" => geraet_id, "ts" => ts_s.clone(), "n" => f_anz, "codes" => limit_s(&code_texte.join(","), 1000), "app" => limit(app_id, 64)})?;
        let abfrage_id = db::scalar_l(
            "SELECT abfrage_id FROM abfrage WHERE geraet_id = @g AND abfragezeitpunkt = @ts",
            &prm! {"g" => geraet_id, "ts" => ts_s.clone()},
        )?;

        // 4) Geraetestatus
        let mut rows: Vec<Vec<V>> = Vec::new();
        for so in liste(d, "Geraetestatus") {
            if so.is_null() {
                continue;
            }
            rows.push(vec![
                abfrage_id.into(),
                limit(prop(&so, "Funktion"), 20),
                prop(&so, "Code").clone(),
                limit(prop(&so, "Text"), 255),
            ]);
        }
        add_rows(
            "geraetestatus",
            &["abfrage_id", "funktion", "code", "statustext"],
            &rows,
            "",
        )?;

        // 5) Fehler
        rows = Vec::new();
        for e in &fe {
            let eo = match e.as_object() {
                Some(o) => o,
                None => continue,
            };
            let mut rest: Map<String, V> = Map::new();
            for (k, v) in eo {
                if !FEHLER_FELDER.iter().any(|f| util::gleich(f, k)) {
                    rest.insert(k.clone(), v.clone());
                }
            }
            let zusatz = if rest.is_empty() {
                V::Null
            } else {
                V::from(serde_json::to_string(&V::Object(rest)).unwrap_or_default())
            };
            rows.push(vec![
                abfrage_id.into(),
                limit(prop(e, "Code"), 50),
                limit(prop(e, "Meldung"), 1000),
                limit(prop(e, "Detail"), 2000),
                limit(prop(e, "MeldungZuCode"), 50),
                limit(prop(e, "Quelle"), 100),
                limit(prop(e, "Papierformat"), 100),
                limit(prop(e, "Farbe"), 50),
                limit(prop(e, "Trommel"), 50),
                limit(prop(e, "Wert1"), 100),
                zusatz,
            ]);
        }
        add_rows(
            "fehler",
            &[
                "abfrage_id",
                "fehlercode",
                "meldung",
                "detail",
                "meldung_zu_code",
                "quelle",
                "papierformat",
                "farbe",
                "trommel",
                "wert1",
                "zusatz_json",
            ],
            &rows,
            "",
        )?;

        // 6) Papier
        rows = Vec::new();
        let mut pos = 0i64;
        for po in liste(d, "Papier") {
            if po.is_null() {
                continue;
            }
            pos += 1;
            rows.push(vec![
                abfrage_id.into(),
                pos.into(),
                limit(prop(&po, "Quelle"), 100),
                limit(prop(&po, "Format"), 50),
                limit(prop(&po, "Typ"), 100),
                prop(&po, "Stufe").clone(),
                limit(prop(&po, "Fuellstand"), 20),
                limit(prop(&po, "Status"), 20),
            ]);
        }
        add_rows(
            "papier",
            &[
                "abfrage_id",
                "pos",
                "quelle",
                "papierformat",
                "papiertyp",
                "stufe",
                "fuellstand",
                "fuellstatus",
            ],
            &rows,
            "",
        )?;

        // 7) Verbrauchsmaterial (Toner, Trommel, Resttonerbehaelter usw.)
        rows = Vec::new();
        let mut pos = 0i64;
        for vm in liste(d, "Verbrauchsmaterial") {
            if vm.is_null() {
                continue;
            }
            pos += 1;
            let mut art = util::s(prop(&vm, "Art"));
            if art.is_empty() {
                art = "Sonstiges".into();
            }
            rows.push(vec![
                abfrage_id.into(),
                geraet_id.into(),
                pos.into(),
                limit_s(&art, 30),
                limit(prop(&vm, "Farbe"), 30),
                prop(&vm, "ProzentRest").clone(),
            ]);
        }
        add_rows(
            "verbrauchsmaterial",
            &[
                "abfrage_id",
                "geraet_id",
                "pos",
                "art",
                "farbe",
                "prozent_rest",
            ],
            &rows,
            "",
        )?;

        // 8) Zaehler
        add_zaehler_rows(
            &mut typ_cache,
            &herst,
            "haupt",
            &haupt,
            abfrage_id,
            geraet_id,
        )?;
        add_zaehler_rows(
            &mut typ_cache,
            &herst,
            "senden",
            &senden,
            abfrage_id,
            geraet_id,
        )?;

        Ok((abfrage_id, geraet_id, true))
    })();
    let (abfrage_id, geraet_id, neu) = match res {
        Ok(r) => {
            db::commit()?;
            r
        }
        Err(e) => {
            db::rollback();
            return Err(e);
        }
    };
    Ok(
        json!({"AbfrageId": abfrage_id, "GeraetId": geraet_id, "Hersteller": herst, "Seriennummer": ser, "Abfragezeitpunkt": ts_s, "Neu": neu}),
    )
}
