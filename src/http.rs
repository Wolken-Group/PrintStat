//! HTTP-Teil des PrintStat-Servers: Router der API, Daten fuer die Oberflaeche, Einstieg je Anfrage.
//! Jeder Arbeitsfaden ruft anfrage fuer eine angenommene Anfrage auf.

use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Instant;

use crate::abfrage::{self, AbfrageGeraet};
use crate::anmeldung;
use crate::benutzer;
use crate::bericht;
use crate::cfg::CFG;
use crate::druckerzuordnung;
use crate::einst;
use crate::hotcache;
use crate::https::{self, HTTPS};
use crate::observium;
use crate::sammlung;
use crate::snmp::ProfilDaten;
use crate::standard;
use crate::statistik;
use crate::statistik_daten;
use crate::util::{self, cache, log, Jx};
use crate::web::{Ctx, ANFRAGE_KOPF};
use crate::zugriff;
use crate::{db, info, json, Err, Map, R, V};

static ADMIN_HINWEIS: Mutex<Option<HashSet<String>>> = Mutex::new(None);

// ---------------------------- Anmeldung und Rechte ----------------------------
pub fn anfrage_benutzer() -> String {
    if CFG.auth() == "Keine" {
        return "lokal".into();
    }
    match anmeldung::req_sitzung() {
        Some(s) => s.konto,
        None => "unbekannt".into(),
    }
}

pub fn test_admin(ctx: &Ctx) -> bool {
    test_admin_liste(ctx, None)
}

/// Administrator: Konto oder Gruppe aus der Liste server.admins. Ohne Anmeldung (--auth Keine) gelten nur Zugriffe vom Server selbst.
pub fn test_admin_liste(ctx: &Ctx, liste: Option<&[String]>) -> bool {
    if CFG.auth() == "Keine" {
        return ctx.ist_loopback();
    }
    anmeldung::ist_admin(anmeldung::req_sitzung().as_ref(), liste)
}

fn anfrage_anzeigename() -> String {
    match anmeldung::req_sitzung() {
        Some(s) if !s.anzeige.is_empty() => s.anzeige,
        _ => String::new(),
    }
}

// ---------------------------- Daten fuer die Oberflaeche ----------------------------
pub fn meta_daten(ist_admin: bool) -> R<V> {
    let g = statistik::meta_grunddaten()?;
    let h = einst::alle()?;
    let hg = |k: &str| h.get(k).cloned().unwrap_or_default();
    if !ist_admin {
        let wer = anfrage_benutzer();
        let mut s = ADMIN_HINWEIS.lock().unwrap_or_else(|e| e.into_inner());
        let set = s.get_or_insert_with(HashSet::new);
        if set.insert(wer.to_lowercase()) {
            log::info(&format!("{} gilt nicht als Administrator, die Einstellungen sind gesperrt. Konto in Einstellungen > Allgemein > Administratoren eintragen oder den Server mit --administratoren starten.", wer));
        }
    }
    Ok(json!({
        "titel": hg("allgemein.titel"),
        "version": info::VERSION,
        "benutzer": anfrage_benutzer(),
        "admin": ist_admin,
        "auth": CFG.auth(),
        "anzeigename": anfrage_anzeigename(),
        "anfrageKopf": ANFRAGE_KOPF,
        "standardTage": einst::get_int("allgemein.standard_tage", 30),
        "autoRefresh": einst::get_int("allgemein.auto_refresh_sekunden", 300),
        "toner": {"warn": einst::get_int("allgemein.toner_warn", 20), "kritisch": einst::get_int("allgemein.toner_kritisch", 10)},
        "standorte": g["standorte"].clone(),
        "ohneStandort": g["ohneStandort"].clone(),
        "geraete": g["geraete"].clone(),
        "zuordnungVorhanden": g["zuordnungVorhanden"].clone(),
        "mailEingerichtet": !hg("smtp.host").is_empty(),
        "beschraenkt": zugriff::beschraenkt(),
        "jetzt": util::iso_zeit(&util::jetzt())
    }))
}

pub fn einstellungen_daten() -> R<V> {
    let h = einst::alle()?;
    let hg = |k: &str| h.get(k).cloned().unwrap_or_default();
    let mut werte: Map<String, V> = Map::new();
    for (k, _) in standard::STD {
        let kl = k.to_lowercase();
        if *k != "smtp.passwort" && !kl.starts_with("intern.") && !kl.starts_with("https.") {
            werte.insert(k.to_string(), V::from(hg(k)));
        }
    }
    Ok(json!({
        "werte": werte,
        "smtpPasswortGesetzt": !hg("smtp.passwort").is_empty(),
        "computername": crate::druckserver::hostname(),
        "laufenderPort": CFG.port(),
        "httpsAktiv": HTTPS.b("Aktiv"),
        "httpsPort": HTTPS.l("Port"),
        "auth": CFG.auth(),
        "serverKonto": anmeldung::server_konto(),
        "version": info::VERSION,
        "copyright": info::COPYRIGHT
    }))
}

/// Anmeldung an der Datenbank und Alter der Daten fuer die Ueberwachung
pub fn gesundheit_daten() -> R<V> {
    let mut n = 0;
    let mut letzte: Option<chrono::NaiveDateTime> = None;
    for g in statistik::geraete_basis()? {
        n += 1;
        if let Some(z) = g.zuletzt {
            if letzte.map(|l| z > l).unwrap_or(true) {
                letzte = Some(z);
            }
        }
    }
    Ok(json!({
        "ok": true,
        "version": info::VERSION,
        "geraete": n,
        "letzteAbfrage": letzte.map(|l| V::from(util::iso_zeit(&l))).unwrap_or(V::Null),
        "gestartet": util::iso_zeit(&server_start_zeit()),
        "https": HTTPS.b("Aktiv"),
        "abfrage": sammlung::status(),
        "hotcache": hotcache::status()
    }))
}

fn server_start_zeit() -> chrono::NaiveDateTime {
    util::jetzt() - chrono::Duration::seconds(CFG.start.elapsed().as_secs() as i64)
}

// ---------------------------- Abfrage: Geraete, Profile, Status ----------------------------
pub fn quellen_daten() -> R<V> {
    let q = abfrage::quellen(0, false)?;
    // Zugeordnete Drucker des Windows-Druckservers je Geraet (leer, wenn es keine gibt oder die Tabelle fehlt)
    let mut dz = druckerzuordnung::drucker_je_quelle().unwrap_or_default();
    let mut liste: Vec<V> = Vec::new();
    for r in &q {
        let mut a = abfrage::quelle_ansicht(r);
        let dk = a.s("id");
        a["druckserver"] = V::Array(dz.remove(&dk).unwrap_or_default());
        liste.push(a);
    }
    Ok(
        json!({"geraete": liste, "profile": abfrage::profil_namen()?, "standorte": einst::standorte_liste()?}),
    )
}

pub fn profile_daten() -> R<V> {
    Ok(json!({"profile": abfrage::profil_liste()?}))
}

pub fn abfrage_status_daten() -> R<V> {
    let std = abfrage::standard();
    let mut laeufe: Vec<V> = Vec::new();
    for r in db::rows0("SELECT gestartet, dauer_s, geraete, ok, vorhanden, offline, fehler, ausloeser FROM stat_abfrage_lauf ORDER BY gestartet DESC LIMIT 20")? {
        laeufe.push(json!({"gestartet": util::iso(&r[0]), "dauerS": util::i(&r[1]), "geraete": util::i(&r[2]), "ok": util::i(&r[3]), "vorhanden": util::i(&r[4]), "offline": util::i(&r[5]), "fehler": util::i(&r[6]), "ausloeser": util::s(&r[7])}));
    }
    let n = db::rows0("SELECT COUNT(*), COALESCE(SUM(aktiv), 0) FROM stat_geraet_quelle")?;
    let (anz, akt) = n
        .first()
        .map(|r| (util::i(&r[0]), util::i(&r[1])))
        .unwrap_or((0, 0));
    Ok(
        json!({"status": sammlung::status(), "laeufe": laeufe, "geraete": anz, "aktiv": akt, "intervall": std.intervall, "jetzt": util::iso_zeit(&util::jetzt())}),
    )
}

/// Inhalt der Anfrage als JSON-Objekt; ohne Inhalt wird 400 gesendet und None geliefert
fn body_oder_fehler(ctx: &mut Ctx) -> R<Option<Map<String, V>>> {
    match ctx.lies_json()? {
        Some(b) => Ok(Some(b)),
        None => {
            ctx.send_fehler(400, "Die Anfrage ist leer.");
            Ok(None)
        }
    }
}

/// Ergebnis pruefen: bei einem Fehler 400 mit dem Text senden und aus der Funktion zurueckkehren
macro_rules! ok400 {
    ($ctx:expr, $e:expr) => {
        match $e {
            Ok(v) => v,
            Err(e) => {
                $ctx.send_fehler(400, &e.msg);
                return Ok(true);
            }
        }
    };
}

macro_rules! body {
    ($ctx:expr) => {
        match body_oder_fehler($ctx)? {
            Some(b) => b,
            None => return Ok(true),
        }
    };
}

fn lies_json_v(ctx: &mut Ctx) -> R<V> {
    Ok(ctx.lies_json()?.map(V::Object).unwrap_or(V::Null))
}

// Schreibende und testende Aufrufe unter /api/abfrage. Liefert true, wenn die Anfrage beantwortet wurde.
fn abfrage_api(ctx: &mut Ctx, pfad: &str, methode: &str, benutzer: &str) -> R<bool> {
    // ----- Geraete -----
    if pfad == "/api/abfrage/geraete" && methode == "POST" {
        let b = body!(ctx);
        let id = ok400!(ctx, abfrage::save_quelle(&b, 0, benutzer));
        cache::clear();
        log::info(&format!("{}: Geraet {} angelegt", benutzer, b.s("ziel")));
        let q = abfrage::quellen(id, false)?;
        ctx.send_json(&abfrage::quelle_ansicht(&q[0]));
        return Ok(true);
    }
    if let Some(m) = util::rx(r"^/api/abfrage/geraete/(\d{1,9})$").captures(pfad) {
        let id: i64 = m[1].parse().unwrap_or(0);
        if methode == "PUT" {
            let b = body!(ctx);
            ok400!(ctx, abfrage::save_quelle(&b, id, benutzer));
            cache::clear();
            log::info(&format!("{}: Geraet {} geaendert", benutzer, b.s("ziel")));
            let q = abfrage::quellen(id, false)?;
            match q.first() {
                Some(r) => ctx.send_json(&abfrage::quelle_ansicht(r)),
                None => ctx.send_fehler(404, "Das Geraet wurde nicht gefunden."),
            }
            return Ok(true);
        }
        if methode == "DELETE" {
            abfrage::quellen_aktion(&json!([id]), "loeschen", "")?;
            log::info(&format!(
                "{}: Geraet {} aus der Abfrage entfernt",
                benutzer, id
            ));
            ctx.send_json(&json!({"ok": true}));
            return Ok(true);
        }
    }
    if pfad == "/api/abfrage/geraete/aktion" && methode == "POST" {
        let b = body!(ctx);
        let n = ok400!(
            ctx,
            abfrage::quellen_aktion(b.g("ids"), &b.s("aktion"), &b.s("wert"))
        );
        cache::clear();
        log::info(&format!(
            "{}: Aktion {} fuer {} Geraet(e)",
            benutzer,
            b.s("aktion"),
            n
        ));
        ctx.send_json(&json!({"ok": true, "anzahl": n}));
        return Ok(true);
    }
    if pfad == "/api/abfrage/geraete/import" && methode == "POST" {
        let b = body!(ctx);
        let r = ok400!(ctx, abfrage::import_geraete(&b.s("text"), benutzer));
        log::info(&format!(
            "{}: Geraeteliste importiert ({} neu, {} vorhanden, {} Fehler)",
            benutzer,
            r.s("neu"),
            r.s("vorhanden"),
            r.a("fehler").map(|a| a.len()).unwrap_or(0)
        ));
        ctx.send_json(&r);
        return Ok(true);
    }

    // ----- Profile aus dem Observium MIB Browser -----
    if pfad == "/api/abfrage/observium/auswerten" && methode == "POST" {
        let b = body!(ctx);
        let r = ok400!(ctx, observium::auswertung(&b));
        log::info(&format!(
            "{}: Observium-MIB {} ausgewertet ({} Objekte)",
            benutzer,
            r.s("mib"),
            r.s("anzahl")
        ));
        ctx.send_json(&r);
        return Ok(true);
    }
    if pfad == "/api/abfrage/observium/profil" && methode == "POST" {
        let b = body!(ctx);
        let r = ok400!(ctx, observium::profil_anlegen(&b, benutzer));
        if r.has("id") {
            log::info(&format!(
                "{}: SNMP-Profil {} aus Observium importiert",
                benutzer,
                r.s("id")
            ));
        }
        ctx.send_json(&r);
        return Ok(true);
    }

    // ----- Profile -----
    if pfad == "/api/abfrage/profile" && methode == "POST" {
        let b = body!(ctx);
        let id = ok400!(ctx, abfrage::save_profil(0, &b.s("definition"), benutzer));
        log::info(&format!("{}: SNMP-Profil {} angelegt", benutzer, id));
        ctx.send_json(&json!({"ok": true, "id": id}));
        return Ok(true);
    }
    if let Some(m) = util::rx(r"^/api/abfrage/profile/(\d{1,9})$").captures(pfad) {
        let id: i64 = m[1].parse().unwrap_or(0);
        if methode == "PUT" {
            let b = body!(ctx);
            ok400!(ctx, abfrage::save_profil(id, &b.s("definition"), benutzer));
            log::info(&format!("{}: SNMP-Profil {} geaendert", benutzer, id));
            ctx.send_json(&json!({"ok": true, "id": id}));
            return Ok(true);
        }
        if methode == "DELETE" {
            ok400!(ctx, abfrage::remove_profil(id));
            log::info(&format!("{}: SNMP-Profil {} geloescht", benutzer, id));
            ctx.send_json(&json!({"ok": true}));
            return Ok(true);
        }
    }
    if pfad == "/api/abfrage/profile/reihenfolge" && methode == "POST" {
        let b = body!(ctx);
        ok400!(ctx, abfrage::set_profil_reihenfolge(b.g("ids")));
        ctx.send_json(&json!({"ok": true}));
        return Ok(true);
    }
    if pfad == "/api/abfrage/profile/import" && methode == "POST" {
        let b = body!(ctx);
        let r = ok400!(
            ctx,
            abfrage::import_profile(&b.s("text"), b.b("ueberschreiben"), benutzer)
        );
        log::info(&format!(
            "{}: Profile importiert ({} neu, {} geaendert, {} Fehler)",
            benutzer,
            r.s("neu"),
            r.s("geaendert"),
            r.a("fehler").map(|a| a.len()).unwrap_or(0)
        ));
        ctx.send_json(&r);
        return Ok(true);
    }

    // ----- Test und Durchlauf -----
    if pfad == "/api/abfrage/test" && methode == "POST" {
        let b = body!(ctx);
        let r = ok400!(ctx, abfrage_test(&b));
        ctx.send_json(&r);
        return Ok(true);
    }
    if pfad == "/api/abfrage/jetzt" && methode == "POST" {
        let b = ctx.lies_json()?;
        let mut ids: Vec<i64> = Vec::new();
        let mut alle = true;
        if let Some(b) = &b {
            if b.has("ids") {
                match b.g("ids") {
                    V::Array(ia) if !ia.is_empty() => {
                        ids.extend(ia.iter().map(util::l));
                        alle = false;
                    }
                    V::Array(_) | V::Null => {}
                    x => {
                        ids.push(util::l(x));
                        alle = false;
                    }
                }
            }
        }
        if let Err(e) = sammlung::request_lauf(&ids, alle, benutzer) {
            ctx.send_fehler(409, &e.msg);
            return Ok(true);
        }
        log::info(&format!(
            "{}: Durchlauf angefordert ({})",
            benutzer,
            if alle {
                "alle Geraete".to_string()
            } else {
                format!("{} Geraet(e)", ids.len())
            }
        ));
        ctx.send_json(&json!({"ok": true, "meldung": "Der Durchlauf wurde angefordert und startet in wenigen Sekunden."}));
        return Ok(true);
    }
    Ok(false)
}

/// Testabfrage ohne Speichern. Die Eingaben (Adresse, Profil, Community) koennen noch ungespeichert sein.
/// profilDefinition: Profil statt der gespeicherten.
fn abfrage_test(b: &Map<String, V>) -> R<V> {
    let ziel = b.s("ziel").trim().to_string();
    if !abfrage::test_ziel_name(&ziel) {
        return Err(Err::user("Adresse: Bitte eine IP-Adresse oder einen Hostnamen ohne http:// und ohne Port eingeben."));
    }
    let std = abfrage::standard();
    let mut dev = AbfrageGeraet {
        id: 0,
        ziel,
        profil: b.s("profil").trim().to_string(),
        community: b.s("community").trim().to_string(),
        snmp_version: b.s("snmpVersion").trim().to_string(),
        geraet_id: 0,
    };
    if dev.profil == "auto" {
        dev.profil.clear();
    }
    if !dev.snmp_version.is_empty() && dev.snmp_version != "1" && dev.snmp_version != "2c" {
        return Err(Err::user("SNMP-Version: leer lassen, 1 oder 2c."));
    }
    let def = if b.has("profilDefinition") {
        b.s("profilDefinition")
    } else {
        String::new()
    };
    let pd = if !def.trim().is_empty() {
        let t = abfrage::test_profil_definition(&def)?;
        dev.profil = t.name;
        ProfilDaten {
            profile: vec![t.objekt],
        }
    } else {
        abfrage::profil_daten_aus_db()?
    };
    let res = abfrage::invoke_geraet_abfrage(&dev, &std, &pd, false, true);
    Ok(abfrage::zusammenfassung(&res))
}

// ---------------------------- Router ----------------------------
fn api(ctx: &mut Ctx, pfad: &str, methode: &str) -> R<()> {
    let benutzer = anfrage_benutzer();
    let benutzer = benutzer.as_str();

    if !matches!(methode, "GET" | "POST" | "PUT" | "DELETE") {
        ctx.send_fehler(405, "Methode nicht erlaubt.");
        return Ok(());
    }
    if methode != "GET" && !ctx.test_anfragekopf() {
        ctx.send_fehler(
            403,
            "Die Anfrage wurde abgelehnt (Anfragekopf fehlt oder Herkunft stimmt nicht).",
        );
        return Ok(());
    }

    // ----- Anmeldung (ohne Sitzung erreichbar) -----
    if pfad == "/api/anmeldung" && methode == "GET" {
        let d = anmeldung::daten(ctx);
        ctx.send_json(&d);
        return Ok(());
    }
    if pfad == "/api/anmelden" && methode == "POST" {
        anmeldung::anmelden(ctx);
        return Ok(());
    }
    if pfad == "/api/abmelden" && methode == "POST" {
        anmeldung::abmelden(ctx);
        return Ok(());
    }

    // Alles andere nur mit Sitzung. Die Antwort 401 mit dem Kennzeichen "anmeldung" zeigt der Oberflaeche die Loginseite.
    if CFG.auth() != "Keine" && anmeldung::req_sitzung().is_none() {
        if pfad == "/api/gesundheit" && methode == "GET" {
            ctx.send_json(&json!({"ok": true}));
            return Ok(());
        }
        ctx.send_json_status(
            &json!({"fehler": "Bitte anmelden.", "anmeldung": true}),
            401,
        );
        return Ok(());
    }

    let admin = test_admin(ctx);
    // Aendern duerfen nur Administratoren. Das gilt fuer jede schreibende Anfrage, unabhaengig von der Liste der
    // Adressen weiter unten: Eine neue Adresse ist damit von vornherein geschuetzt.
    if methode != "GET" && !admin {
        ctx.send_fehler(403, "Dafuer sind Administratorrechte noetig.");
        return Ok(());
    }
    // Mandanten: Wer kein Administrator ist, sieht nur die Standorte, die seinen Gruppen freigegeben sind.
    // Ohne passende Regel gibt es keinen Zugriff; eine noch bestehende Sitzung endet (z. B. nach dem Loeschen einer Regel).
    // Dasselbe gilt, wenn das Konto nicht mehr zu den zugelassenen Gruppen gehoert (die Liste wurde geaendert).
    anmeldung::set_req_zugriff(None);
    if CFG.auth() != "Keine" && !admin {
        let sitzung = anmeldung::req_sitzung();
        let zg = zugriff::fuer_sitzung(sitzung.as_ref());
        let gruppe_ok = sitzung
            .as_ref()
            .is_some_and(|s| anmeldung::gruppe_zugelassen(s, &anmeldung::konfig()));
        if zg.regeln < 1 || !gruppe_ok {
            log::warn(&format!(
                "{}: Zugriff beendet, dem Konto ist kein Standort (mehr) freigegeben oder es gehoert keiner zugelassenen Gruppe (mehr) an.",
                benutzer
            ));
            anmeldung::abmelden_stumm(ctx);
            ctx.send_json_status(&json!({"fehler": "Dieses Konto hat keinen Zugriff auf PrintStat.", "anmeldung": true}), 401);
            return Ok(());
        }
        anmeldung::set_req_zugriff(Some(zg));
    }

    let admin_pfad = pfad == "/api/zugriff"
        || pfad == "/api/einstellungen"
        || pfad == "/api/zuordnung"
        || pfad.starts_with("/api/berichte")
        || pfad == "/api/smtp/test"
        || pfad == "/api/cache/leeren"
        || pfad.starts_with("/api/abfrage")
        || pfad.starts_with("/api/standorte")
        || pfad.starts_with("/api/https")
        || pfad == "/api/anmeldung/test"
        || pfad.starts_with("/api/benutzer")
        || pfad.starts_with("/api/druckserver")
        || pfad.starts_with("/api/logs")
        || pfad.starts_with("/api/update");
    if admin_pfad && !admin {
        ctx.send_fehler(403, "Dafuer sind Administratorrechte noetig.");
        return Ok(());
    }

    // ----- Benutzerstatistik, Druckserver und Live-Protokolle (nur Administratoren, siehe oben) -----
    if pfad.starts_with("/api/benutzer")
        || pfad.starts_with("/api/druckserver")
        || pfad.starts_with("/api/logs")
    {
        // Freigegebene Drucker des Druckservers und letzte Druckauftraege je Geraet (Druckerzuordnung)
        if (pfad.starts_with("/api/druckserver/drucker")
            || pfad.starts_with("/api/druckserver/geraet"))
            && druckerzuordnung::api(ctx, pfad, methode, benutzer)
        {
            return Ok(());
        }
        if benutzer::druckserver_api(ctx, pfad, methode, benutzer) {
            return Ok(());
        }
        ctx.send_fehler(404, "Unbekannte Adresse.");
        return Ok(());
    }

    if pfad.starts_with("/api/update") {
        if !crate::update::api(ctx, pfad, methode, benutzer)? {
            ctx.send_fehler(404, "Unbekannte Adresse.");
        }
        return Ok(());
    }

    if methode == "GET" {
        lesen(ctx, pfad, admin)?;
    } else {
        schreiben(ctx, pfad, methode, benutzer)?;
    }
    Ok(())
}

// ----- lesen -----
fn lesen(ctx: &mut Ctx, pfad: &str, admin: bool) -> R<()> {
    let qs = ctx.qs.clone();
    match pfad {
        "/api/meta" => {
            return {
                ctx.send_json(&meta_daten(admin)?);
                Ok(())
            }
        }
        "/api/gesundheit" => {
            return {
                ctx.send_json(&gesundheit_daten()?);
                Ok(())
            }
        }
        "/api/uebersicht" => {
            return hotcache::antwort(ctx, hotcache::Art::Uebersicht, &qs, "");
        }
        "/api/seiten/detail" => {
            match statistik_daten::seiten_detail_daten(&qs)? {
                Some(d) => ctx.send_json(&d),
                None => ctx.send_fehler(404, "Diesen Balken gibt es im Zeitraum nicht."),
            }
            return Ok(());
        }
        "/api/geraete" => {
            return hotcache::antwort(ctx, hotcache::Art::Geraete, &qs, "");
        }
        "/api/material" => {
            return hotcache::antwort(ctx, hotcache::Art::Material, &qs, "");
        }
        "/api/fehler" => {
            return hotcache::antwort(ctx, hotcache::Art::Fehler, &qs, "");
        }
        _ => {}
    }
    if let Some(m) = util::rx(r"^/api/geraet/(\d{1,18})$").captures(pfad) {
        let id: i64 = m[1].parse().unwrap_or(0);
        return hotcache::antwort(
            ctx,
            hotcache::Art::Geraet(id),
            &qs,
            "Das Geraet wurde nicht gefunden.",
        );
    }
    if pfad == "/api/export/geraete.csv" {
        match bericht::export_csv("geraete", &qs)? {
            Some(a) => {
                let disp = format!("attachment; filename=\"{}\"", a.name);
                ctx.send_bytes(
                    a.bytes,
                    "text/csv; charset=utf-8",
                    200,
                    &[
                        ("Content-Disposition", &disp),
                        ("Cache-Control", "no-store"),
                    ],
                );
            }
            None => ctx.send_fehler(404, "Keine Daten fuer den Export vorhanden."),
        }
        return Ok(());
    }

    match pfad {
        "/api/abfrage/status" => {
            return {
                ctx.send_json(&abfrage_status_daten()?);
                Ok(())
            }
        }
        "/api/abfrage/geraete" => {
            return {
                ctx.send_json(&quellen_daten()?);
                Ok(())
            }
        }
        "/api/abfrage/profile" => {
            return {
                ctx.send_json(&profile_daten()?);
                Ok(())
            }
        }
        _ => {}
    }
    if pfad == "/api/abfrage/observium/suche" {
        let suche = qs.s("q");
        if suche.trim().chars().count() < 2 || suche.chars().count() > 100 {
            return {
                ctx.send_fehler(400, "Bitte mindestens 2 Zeichen zum Suchen eingeben.");
                Ok(())
            };
        }
        match observium::suche_mibs(&suche, 60) {
            Ok(l) => ctx.send_json(&json!({"mibs": l})),
            Err(e) => ctx.send_fehler(502, &e.msg),
        }
        return Ok(());
    }
    match pfad {
        "/api/abfrage/observium/fehlend" => {
            return {
                ctx.send_json(&json!({"geraete": observium::fehlende_profile()?}));
                Ok(())
            }
        }
        "/api/einstellungen" => {
            return {
                ctx.send_json(&einstellungen_daten()?);
                Ok(())
            }
        }
        "/api/zuordnung" => {
            return {
                ctx.send_json(&statistik_daten::zuordnung_daten()?);
                Ok(())
            }
        }
        "/api/zugriff" => {
            return {
                ctx.send_json(&zugriff::daten()?);
                Ok(())
            }
        }
        "/api/standorte" => {
            return {
                ctx.send_json(&json!({"standorte": einst::standorte_liste()?}));
                Ok(())
            }
        }
        "/api/https" => {
            return {
                ctx.send_json(&https::daten(ctx.sicher)?);
                Ok(())
            }
        }
        "/api/berichte" => {
            return {
                ctx.send_json(&bericht::berichte_daten()?);
                Ok(())
            }
        }
        _ => {}
    }
    if let Some(m) = util::rx(r"^/api/berichte/(\d{1,9})/laeufe$").captures(pfad) {
        let id: i64 = m[1].parse().unwrap_or(0);
        return {
            ctx.send_json(&json!({"laeufe": bericht::laeufe(id)?}));
            Ok(())
        };
    }
    ctx.send_fehler(404, "Unbekannte Adresse.");
    Ok(())
}

// ----- schreiben (nur Administratoren, siehe oben) -----
fn schreiben(ctx: &mut Ctx, pfad: &str, methode: &str, benutzer: &str) -> R<()> {
    if pfad == "/api/einstellungen" && methode == "PUT" {
        let b = ctx.lies_json()?;
        let mut neustart = false;
        let r = (|| -> R<()> {
            let norm = einst::test_eingabe(b.as_ref().and_then(|b| b.o("werte")))?;
            if norm.has("server.admins") {
                let neu: Vec<String> = norm
                    .s("server.admins")
                    .split('\n')
                    .filter(|z| !z.is_empty())
                    .map(|z| z.to_string())
                    .collect();
                if !neu.is_empty() && !test_admin_liste(ctx, Some(&neu)) {
                    return Err(Err::user("Sie wuerden sich selbst aussperren. Tragen Sie Ihr eigenes Konto oder eine Gruppe, der Sie angehoeren, in die Liste ein."));
                }
            }
            // Wird die Pruefung des Zertifikats des Domaenencontrollers eingeschaltet (oder bei eingeschalteter Pruefung
            // das Ziel geaendert), muss sie mit den neuen Angaben gelingen. Sonst koennte sich niemand mehr anmelden.
            if CFG.auth() == "Login" {
                let alt = anmeldung::konfig();
                let mut neu = alt.clone();
                if norm.has("login.domaene") {
                    neu.domaene = norm.s("login.domaene");
                }
                if norm.has("login.server") {
                    neu.server = norm.s("login.server");
                }
                if norm.has("login.verbindung") {
                    neu.verbindung = norm.s("login.verbindung");
                }
                if norm.has("login.zertifikat_pruefen") {
                    neu.zertifikat_pruefen = norm.s("login.zertifikat_pruefen") == "1";
                }
                let betroffen = neu.zertifikat_pruefen
                    && (!alt.zertifikat_pruefen
                        || neu.domaene != alt.domaene
                        || neu.server != alt.server
                        || neu.verbindung != alt.verbindung);
                if betroffen {
                    if let Ok((false, grund)) = anmeldung::test_zertifikat(&neu) {
                        return Err(Err::user(format!("Mit diesen Einstellungen koennte sich niemand mehr anmelden: {} Die Einstellungen wurden nicht gespeichert.", grund)));
                    }
                }
            }
            for (k, v) in norm.iter() {
                einst::set(k, &util::s(v), benutzer)?;
            }
            if let Some(b) = &b {
                if b.b("smtpPasswortLoeschen") {
                    einst::set("smtp.passwort", "", benutzer)?;
                } else if !b.s("smtpPasswort").is_empty() {
                    einst::set(
                        "smtp.passwort",
                        &geschuetzt(&b.s("smtpPasswort"))?,
                        benutzer,
                    )?;
                }
            }
            cache::clear();
            if norm.has("server.port") && norm.i("server.port") as i64 != CFG.port() {
                neustart = true;
            }
            Ok(())
        })();
        if let Err(e) = r {
            return {
                ctx.send_fehler(400, &e.msg);
                Ok(())
            };
        }
        log::info(&format!("{}: Einstellungen gespeichert", benutzer));
        let mut daten = einstellungen_daten()?;
        daten["neustartNoetig"] = V::from(neustart);
        return {
            ctx.send_json(&daten);
            Ok(())
        };
    }

    if pfad == "/api/zuordnung" && methode == "PUT" {
        let b = ctx.lies_json()?;
        let n = match statistik_daten::save_zuordnung(
            b.as_ref().map(|b| b.g("eintraege")).unwrap_or(&V::Null),
        ) {
            Ok(n) => n,
            Err(e) => {
                return {
                    ctx.send_fehler(400, &e.msg);
                    Ok(())
                }
            }
        };
        log::info(&format!(
            "{}: Zaehlerzuordnung gespeichert ({} Zaehler)",
            benutzer, n
        ));
        return {
            ctx.send_json(&statistik_daten::zuordnung_daten()?);
            Ok(())
        };
    }

    // ----- HTTPS (Zertifikat waehlen, pruefen, Dateien hochladen) -----
    if pfad == "/api/https" && methode == "PUT" {
        let b = lies_json_v(ctx)?;
        let geaendert = match https::save_einstellungen(&b, benutzer) {
            Ok(g) => g,
            Err(e) => {
                return {
                    ctx.send_fehler(400, &e.msg);
                    Ok(())
                }
            }
        };
        log::info(&format!("{}: HTTPS-Einstellungen gespeichert", benutzer));
        let mut daten = https::daten(ctx.sicher)?;
        daten["neustartNoetig"] = V::from(geaendert);
        return {
            ctx.send_json(&daten);
            Ok(())
        };
    }
    if pfad == "/api/https/pruefen" && methode == "POST" {
        let b = lies_json_v(ctx)?;
        return {
            let _: () = match https::pruefung(&b) {
                Ok(r) => ctx.send_json(&r),
                Err(e) => ctx.send_fehler(400, &e.msg),
            };
            Ok(())
        };
    }
    if pfad == "/api/https/datei" && methode == "POST" {
        let b = lies_json_v(ctx)?;
        let (sicher, lokal) = (ctx.sicher, ctx.ist_lokal());
        return {
            let _: () = match https::save_datei(&b, sicher, lokal) {
                Ok(r) => {
                    log::info(&format!(
                        "{}: Zertifikatsdatei ({}) hochgeladen",
                        benutzer,
                        b.s("art")
                    ));
                    ctx.send_json(&r)
                }
                Err(e) => ctx.send_fehler(400, &e.msg),
            };
            Ok(())
        };
    }

    // ----- Mandanten: Standorte je AD-Gruppe (Einstellungen > Zugriff) -----
    if pfad == "/api/zugriff" && methode == "PUT" {
        let b = ctx.lies_json()?;
        let n = match zugriff::save_regeln(b.as_ref(), benutzer) {
            Ok(n) => n,
            Err(e) => {
                return {
                    ctx.send_fehler(400, &e.msg);
                    Ok(())
                }
            }
        };
        log::info(&format!(
            "{}: Zugriffsregeln gespeichert ({} Regeln)",
            benutzer, n
        ));
        return {
            ctx.send_json(&zugriff::daten()?);
            Ok(())
        };
    }

    // ----- Standorte -----
    if pfad == "/api/standorte" && methode == "POST" {
        let Some(b) = body_oder_fehler(ctx)? else {
            return Ok(());
        };
        let nr = match einst::save_standort(&b, benutzer) {
            Ok(n) => n,
            Err(e) => {
                return {
                    ctx.send_fehler(400, &e.msg);
                    Ok(())
                }
            }
        };
        log::info(&format!("{}: Standort {} gespeichert", benutzer, nr));
        return {
            ctx.send_json(&json!({"ok": true, "standorte": einst::standorte_liste()?}));
            Ok(())
        };
    }
    if pfad == "/api/standorte/import" && methode == "POST" {
        let Some(b) = body_oder_fehler(ctx)? else {
            return Ok(());
        };
        let r = match einst::import_standorte(&b.s("text"), benutzer) {
            Ok(r) => r,
            Err(e) => {
                return {
                    ctx.send_fehler(400, &e.msg);
                    Ok(())
                }
            }
        };
        log::info(&format!(
            "{}: Standorte importiert ({} neu, {} geaendert, {} Fehler)",
            benutzer,
            r.s("neu"),
            r.s("geaendert"),
            r.a("fehler").map(|a| a.len()).unwrap_or(0)
        ));
        return {
            ctx.send_json(&r);
            Ok(())
        };
    }
    if methode == "DELETE" {
        if let Some(m) =
            util::rx(r"^/api/standorte/([A-Za-z0-9][A-Za-z0-9._-]{0,19})$").captures(pfad)
        {
            let nr = m[1].to_string();
            if let Err(e) = einst::remove_standort(&nr) {
                return {
                    ctx.send_fehler(400, &e.msg);
                    Ok(())
                };
            }
            log::info(&format!("{}: Standort {} geloescht", benutzer, nr));
            return {
                ctx.send_json(&json!({"ok": true, "standorte": einst::standorte_liste()?}));
                Ok(())
            };
        }
    }

    if pfad.starts_with("/api/abfrage") && abfrage_api(ctx, pfad, methode, benutzer)? {
        return Ok(());
    }

    if pfad == "/api/anmeldung/test" && methode == "POST" {
        return {
            ctx.send_json(&anmeldung::test_verbindung());
            Ok(())
        };
    }

    if pfad == "/api/cache/leeren" && methode == "POST" {
        cache::clear();
        return {
            ctx.send_json(&json!({"ok": true}));
            Ok(())
        };
    }

    if pfad == "/api/smtp/test" && methode == "POST" {
        let b = ctx.lies_json()?;
        let an = b.as_ref().map(|b| b.s("an")).unwrap_or_default();
        match bericht::send_test_mail(&an) {
            Ok(()) => {
                log::info(&format!("{}: Testnachricht an {} gesendet", benutzer, an));
                let helo = einst::get("smtp.helo");
                let helo_text = if helo.is_empty() {
                    String::new()
                } else {
                    format!(" (HELO-Name: {})", helo)
                };
                ctx.send_json(&json!({"ok": true, "meldung": format!("Testnachricht an {} gesendet{}.", an, helo_text)}));
            }
            Err(e) => {
                log::fehler(&format!("Testnachricht: {}", e.msg));
                ctx.send_json(&json!({"ok": false, "meldung": e.msg}));
            }
        }
        return Ok(());
    }

    if pfad == "/api/berichte" && methode == "POST" {
        let b = ctx.lies_json()?;
        let r = match bericht::save(b.as_ref(), benutzer) {
            Ok(r) => r,
            Err(e) => {
                return {
                    ctx.send_fehler(400, &e.msg);
                    Ok(())
                }
            }
        };
        let inhalt = r
            .a("inhalt")
            .map(|a| a.iter().map(util::s).collect::<Vec<_>>().join(","))
            .unwrap_or_default();
        let ng = r.a("geraete").map(|a| a.len()).unwrap_or(0);
        let geraete = if ng > 0 {
            format!("{} ausgewaehlte Geraete", ng)
        } else {
            "alle Geraete".to_string()
        };
        log::info(&format!(
            "{}: Bericht {} ({}) gespeichert (Inhalt: {}; {})",
            benutzer,
            r.s("id"),
            r.s("name"),
            inhalt,
            geraete
        ));
        return {
            ctx.send_json(&r);
            Ok(())
        };
    }

    // Empfaenger eines Standorts fuer Berichte "je Standort"
    if pfad == "/api/berichte/standort" && methode == "PUT" {
        let b = ctx.lies_json()?;
        let nr = match bericht::set_standort_empfaenger(b.as_ref(), benutzer) {
            Ok(n) => n,
            Err(e) => {
                return {
                    ctx.send_fehler(400, &e.msg);
                    Ok(())
                }
            }
        };
        log::info(&format!(
            "{}: Berichtsempfaenger des Standorts {} gespeichert",
            benutzer, nr
        ));
        return {
            ctx.send_json(&bericht::berichte_daten()?);
            Ok(())
        };
    }

    if pfad == "/api/berichte/vorschau" && methode == "POST" {
        let b = ctx.lies_json()?;
        return {
            let _: () = match bericht::vorschau(b.as_ref()) {
                Ok(v) => ctx.send_json(&v),
                Err(e) => ctx.send_fehler(400, &e.msg),
            };
            Ok(())
        };
    }

    if pfad == "/api/berichte/sofort" && methode == "POST" {
        let Some(b) = body_oder_fehler(ctx)? else {
            return Ok(());
        };
        return {
            let _: () = match bericht::send_sofort(Some(&b), benutzer) {
                Ok(r) => ctx.send_json(&r),
                Err(e) => ctx.send_fehler(400, &e.msg),
            };
            Ok(())
        };
    }

    if methode == "POST" {
        if let Some(m) = util::rx(r"^/api/berichte/(\d{1,9})/senden$").captures(pfad) {
            let id: i64 = m[1].parse().unwrap_or(0);
            let b = ctx.lies_json()?;
            let an = b
                .as_ref()
                .map(|b| b.s("an").trim().to_string())
                .unwrap_or_default();
            return {
                let _: () = match bericht::senden(id, "manuell", &an) {
                    Ok(r) => {
                        log::info(&format!(
                            "{}: Bericht {} manuell gesendet ({})",
                            benutzer,
                            id,
                            r.s("status")
                        ));
                        ctx.send_json(&r)
                    }
                    Err(e) => ctx.send_fehler(400, &e.msg),
                };
                Ok(())
            };
        }
    }
    if methode == "DELETE" {
        if let Some(m) = util::rx(r"^/api/berichte/(\d{1,9})$").captures(pfad) {
            let id: i64 = m[1].parse().unwrap_or(0);
            bericht::remove(id)?;
            log::info(&format!("{}: Bericht {} geloescht", benutzer, id));
            return {
                ctx.send_json(&json!({"ok": true}));
                Ok(())
            };
        }
    }

    ctx.send_fehler(404, "Unbekannte Adresse.");
    Ok(())
}

fn geschuetzt(klartext: &str) -> R<String> {
    util::protect_text(klartext).map_err(|e| {
        Err::user(format!(
            "Der Wert konnte nicht geschuetzt gespeichert werden: {}",
            e
        ))
    })
}

// ---------------------------- Einstieg je Anfrage ----------------------------
pub fn anfrage(mut ctx: Ctx) {
    let start = Instant::now();
    crate::zeit::beginne();
    let pfad = ctx.pfad.clone();
    let methode = ctx.methode.clone();
    anmeldung::set_req_sitzung(None);
    anmeldung::set_req_zugriff(None);
    let r = (|| -> R<()> {
        // Sitzung des Browsers (Cookie) feststellen. Ohne Anmeldung (--auth Keine) gibt es keine.
        if CFG.auth() != "Keine" {
            anmeldung::set_req_sitzung(anmeldung::sitzung_der_anfrage(&ctx));
        }
        // HTTP-Zugriff von anderen Rechnern, wenn HTTPS aktiv ist: umleiten oder abweisen. Zugriffe vom Server selbst
        // (localhost) bleiben immer moeglich, damit sich die Einstellungen auch bei einem HTTPS-Problem aendern lassen.
        if HTTPS.b("Aktiv") && !ctx.sicher && !ctx.ist_lokal() {
            let modus = HTTPS.s("Http");
            if modus == "umleiten" {
                ctx.send_https_umleitung(HTTPS.l("Port") as u16);
                return Ok(());
            }
            if modus == "aus" {
                ctx.send_fehler(403, "Dieser Server ist nur ueber HTTPS erreichbar.");
                return Ok(());
            }
        }
        // Ohne Anmeldung (--auth Keine) antwortet der Server nur unter einer IP-Adresse, localhost oder dem eigenen
        // Rechnernamen. Sonst koennte eine fremde Webseite, deren Name auf diesen Server zeigt (DNS-Rebinding), ueber
        // den Browser eines Benutzers im Netz die Daten lesen.
        if CFG.auth() == "Keine" && !ctx.host_bekannt() {
            ctx.send_fehler(421, "Ohne Anmeldung (--auth Keine) ist der Server nur ueber seine IP-Adresse, localhost oder seinen Rechnernamen erreichbar.");
            return Ok(());
        }
        if pfad.starts_with("/api/") {
            api(&mut ctx, &pfad, &methode)
        } else {
            ctx.send_datei();
            Ok(())
        }
    })();
    if let Err(e) = r {
        log::fehler(&format!("{} {}: {}", methode, pfad, e.msg));
        let zeige = if (e.user && e.status < 500) || test_admin(&ctx) {
            e.msg.clone()
        } else {
            "Interner Fehler. Details stehen im Protokoll des Servers.".to_string()
        };
        let status = if e.user && e.status >= 400 {
            e.status
        } else {
            500
        };
        ctx.send_fehler(status, &zeige);
    }
    if !ctx.gesendet {
        ctx.send_fehler(
            500,
            "Interner Fehler. Details stehen im Protokoll des Servers.",
        );
    }
    anmeldung::set_req_zugriff(None);
    anmeldung::set_req_sitzung(None);
    // Langsame Anfragen (ab 1 s) mit ihren langsamsten Teilen ins Protokoll, Zeitraum der Anfrage zur Einordnung
    let zeitraum: Vec<String> = ["von", "bis"]
        .iter()
        .filter_map(|n| {
            let w = ctx.qs.s(n);
            (!w.is_empty()).then(|| format!("{} {}", n, w))
        })
        .collect();
    let kopf = if zeitraum.is_empty() {
        format!("{} {}", methode, pfad)
    } else {
        format!("{} {} ({})", methode, pfad, zeitraum.join(", "))
    };
    crate::zeit::beende(&kopf, pfad.starts_with("/api/"), start);
}
