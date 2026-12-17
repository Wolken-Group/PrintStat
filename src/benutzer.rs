//! Auswertung der Druckauftraege je AD-Benutzer (Tabellen stat_druckjob und stat_benutzer) und die Schnittstelle fuer die
//! Seiten "Benutzer" und "Logs".
//!
//! Die Daten sind personenbezogen. Alle Adressen dieser Datei sind nur fuer Administratoren freigegeben (http.rs).
//! "Seiten" sind die vom Druckdienst gemeldeten Seiten einschliesslich Kopien. Farbe oder Schwarzweiss meldet der
//! Druckdienst nicht. Bei Auftraegen, die der Client selbst aufbereitet, kann die Seitenzahl 0 sein (dann zaehlt nur der Auftrag).

use std::collections::HashMap;

use chrono::{Duration, NaiveDate};

use crate::bericht::{csv_bytes, MailAnhang};
use crate::statistik::{self, Zeitraum};
use crate::util::{self, cache, log, Jx, Qs};
use crate::web::Ctx;
use crate::{anmeldung, bail, db, druckserver, einst, json, livelog, zugriff, Map, R, V};

/// Gruppe eines Benutzers: Abteilung aus dem Active Directory, sonst die Organisationseinheit, sonst "(unbekannt)"
pub const GRUPPE_SQL: &str = "COALESCE(NULLIF(b.abteilung, ''), NULLIF(b.ou, ''), '(unbekannt)')";
const KURZ_WOCHENTAGE: [&str; 7] = ["Mo", "Di", "Mi", "Do", "Fr", "Sa", "So"];

#[derive(Clone, Default)]
pub struct DruckBasis {
    pub sql: String,
    pub par: Map<String, V>,
}

fn tag0(d: &NaiveDate) -> String {
    format!("{} 00:00:00", util::tag_text(d))
}

// ---------------------------- Filter ----------------------------
/// FROM- und WHERE-Teil mit Zeitraum und optionalen Filtern
pub fn new_basis(
    von: NaiveDate,
    bis_exkl: NaiveDate,
    drucker: &str,
    gruppe: &str,
    benutzer: &str,
) -> DruckBasis {
    let mut b = DruckBasis { sql: " FROM stat_druckjob j LEFT JOIN stat_benutzer b ON b.benutzer = j.benutzer WHERE j.zeit >= @von AND j.zeit < @bis".into(), par: Map::new() };
    b.par.insert("von".into(), tag0(&von).into());
    b.par.insert("bis".into(), tag0(&bis_exkl).into());
    // Bericht nur fuer ausgewaehlte Drucker: nur Auftraege ueber Warteschlangen, die einem der gewaehlten Geraete zugeordnet sind
    // (gleiche Zuordnung wie beim Druckweg: stat_druckwarteschlange.quelle_id -> stat_geraet_quelle.geraet_id)
    if let Some(zg) = anmeldung::req_zugriff() {
        if let Some(g) = zg.geraete {
            let mut gids: Vec<i64> = g.into_iter().collect();
            gids.sort();
            b.sql.push_str(&format!(" AND EXISTS (SELECT 1 FROM stat_druckwarteschlange w JOIN stat_geraet_quelle q ON q.quelle_id = w.quelle_id WHERE w.quelle = j.quelle AND w.drucker = j.drucker AND q.geraet_id IN ({}))", util::id_liste(gids)));
        }
    }
    if !drucker.is_empty() {
        b.sql.push_str(" AND j.drucker = @drucker");
        b.par.insert(
            "drucker".into(),
            drucker.chars().take(150).collect::<String>().into(),
        );
    }
    if !gruppe.is_empty() {
        let g = if gruppe == "__leer__" {
            "(unbekannt)"
        } else {
            gruppe
        };
        b.sql.push_str(&format!(" AND {} = @gruppe", GRUPPE_SQL));
        b.par.insert(
            "gruppe".into(),
            g.chars().take(400).collect::<String>().into(),
        );
    }
    if !benutzer.is_empty() {
        b.sql.push_str(" AND j.benutzer = @benutzer");
        b.par.insert("benutzer".into(), benutzer.into());
    }
    b
}

/// Suchtext fuer ILIKE vorbereiten (Platzhalter des Benutzers entschaerfen)
pub fn like_muster(text: &str) -> String {
    let t: String = text.trim().chars().take(100).collect();
    format!(
        "%{}%",
        t.replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_")
    )
}

// ---------------------------- Bausteine ----------------------------
pub fn kennzahlen(basis: &DruckBasis) -> R<V> {
    let r = db::rows(&format!("SELECT COALESCE(SUM(j.seiten), 0), COUNT(*), COUNT(DISTINCT j.benutzer), COALESCE(SUM(j.bytes), 0), COALESCE(SUM(CASE WHEN j.seiten = 0 THEN 1 ELSE 0 END), 0), MIN(j.zeit), MAX(j.zeit){}", basis.sql), &basis.par)?;
    let mut k = json!({"seiten": 0, "auftraege": 0, "benutzer": 0, "bytes": 0, "ohneSeiten": 0, "erster": null, "letzter": null});
    if let Some(x) = r.first() {
        k["seiten"] = util::l(&x[0]).into();
        k["auftraege"] = util::l(&x[1]).into();
        k["benutzer"] = util::l(&x[2]).into();
        k["bytes"] = util::l(&x[3]).into();
        k["ohneSeiten"] = util::l(&x[4]).into();
        k["erster"] = util::iso(&x[5]);
        k["letzter"] = util::iso(&x[6]);
    }
    Ok(k)
}

fn runde(x: f64, stellen: i32) -> f64 {
    let f = 10f64.powi(stellen);
    (x * f).round() / f
}

/// Seiten und Auftraege je Zeitabschnitt (Tag, Woche, Monat)
pub fn verlauf(basis: &DruckBasis, z: &Zeitraum) -> R<V> {
    let rows = db::rows(
        &format!(
            "SELECT to_char(j.zeit, 'YYYY-MM-DD'), SUM(j.seiten), COUNT(*){} GROUP BY 1",
            basis.sql
        ),
        &basis.par,
    )?;
    let mut tag_seiten: HashMap<String, f64> = HashMap::new();
    let mut tag_auftr: HashMap<String, f64> = HashMap::new();
    for r in &rows {
        let k = util::s(&r[0]);
        tag_seiten.insert(k.clone(), util::d(&r[1]));
        tag_auftr.insert(k, util::d(&r[2]));
    }
    let (mut schl, mut sv, mut av) = (Vec::new(), Vec::new(), Vec::new());
    for b in statistik::buckets(z.von, z.bis, &z.raster) {
        schl.push(V::from(b.schluessel.clone()));
        let (mut s, mut a) = (0.0, 0.0);
        for t in &b.tage {
            if let Some(x) = tag_seiten.get(t) {
                s += x;
                a += tag_auftr.get(t).copied().unwrap_or(0.0);
            }
        }
        sv.push(util::zahl(s.round()));
        av.push(util::zahl(a.round()));
    }
    Ok(json!({"raster": z.raster, "schluessel": schl, "seiten": sv, "auftraege": av}))
}

/// Rangliste: Spaltenausdruck (nur feste Ausdruecke aus dieser Datei), Gesamtseiten fuer den Anteil, Zeilenzahl
pub fn rangliste(
    basis: &DruckBasis,
    ausdruck: &str,
    gesamt: f64,
    max: usize,
    zusatz: &str,
) -> R<V> {
    let sql = format!("SELECT {} AS rang_name, SUM(j.seiten), COUNT(*), COUNT(DISTINCT j.benutzer){}{} GROUP BY rang_name ORDER BY SUM(j.seiten) DESC, COUNT(*) DESC LIMIT {}", ausdruck, basis.sql, zusatz, max);
    let mut liste = Vec::new();
    for r in db::rows(&sql, &basis.par)? {
        let s = util::d(&r[1]);
        let anteil = if gesamt > 0.0 {
            runde(s * 100.0 / gesamt, 1)
        } else {
            0.0
        };
        liste.push(json!({"name": util::s(&r[0]), "seiten": s as i64, "auftraege": util::l(&r[2]), "benutzer": util::l(&r[3]), "anteil": util::zahl(anteil)}));
    }
    Ok(V::Array(liste))
}

pub fn stunden(basis: &DruckBasis) -> R<V> {
    let rows = db::rows(
        &format!(
            "SELECT CAST(EXTRACT(HOUR FROM j.zeit) AS INTEGER), SUM(j.seiten){} GROUP BY 1",
            basis.sql
        ),
        &basis.par,
    )?;
    let mut h = [0i64; 24];
    for r in &rows {
        let i = util::l(&r[0]);
        if (0..24).contains(&i) {
            h[i as usize] = util::l(&r[1]);
        }
    }
    Ok(V::Array(h.iter().map(|x| V::from(*x)).collect()))
}

pub fn wochentage(basis: &DruckBasis) -> R<V> {
    let rows = db::rows(
        &format!(
            "SELECT CAST(EXTRACT(ISODOW FROM j.zeit) AS INTEGER) - 1, SUM(j.seiten){} GROUP BY 1",
            basis.sql
        ),
        &basis.par,
    )?;
    let mut w = [0i64; 7];
    for r in &rows {
        let i = util::l(&r[0]);
        if (0..7).contains(&i) {
            w[i as usize] = util::l(&r[1]);
        }
    }
    Ok(V::Array(
        (0..7)
            .map(|i| json!({"name": KURZ_WOCHENTAGE[i], "wert": w[i]}))
            .collect(),
    ))
}

// ---------------------------- Uebersicht ----------------------------
/// Auswahllisten fuer die Filter: Drucker und Gruppen mit Auftraegen im Zeitraum (ohne die gewaehlten Filter, damit man wieder wechseln kann)
pub fn filter_listen(z: &Zeitraum) -> R<V> {
    let alle = new_basis(z.von, z.bis_exkl, "", "", "");
    let drucker: Vec<V> = db::rows(
        &format!(
            "SELECT DISTINCT j.drucker{} ORDER BY j.drucker LIMIT 300",
            alle.sql
        ),
        &alle.par,
    )?
    .iter()
    .map(|r| V::from(util::s(&r[0])))
    .collect();
    let gruppen: Vec<V> = db::rows(
        &format!(
            "SELECT DISTINCT {} AS grp{} ORDER BY grp LIMIT 300",
            GRUPPE_SQL, alle.sql
        ),
        &alle.par,
    )?
    .iter()
    .map(|r| V::from(util::s(&r[0])))
    .collect();
    Ok(json!({"drucker": drucker, "gruppen": gruppen}))
}

fn uebersicht_rechnen(z: &Zeitraum, drucker: &str, gruppe: &str) -> R<V> {
    let basis = new_basis(z.von, z.bis_exkl, drucker, gruppe, "");
    let kpi = kennzahlen(&basis)?;
    let p_von = z.von - Duration::days(z.tage);
    let vorher = kennzahlen(&new_basis(p_von, z.von, drucker, gruppe, ""))?;
    let ges = kpi.d("seiten");

    // Rangliste der Benutzer mit Namen und Gruppe
    let rows = db::rows(&format!("SELECT j.benutzer, MAX(b.anzeigename), MAX({}), SUM(j.seiten), COUNT(*){} GROUP BY j.benutzer ORDER BY SUM(j.seiten) DESC, COUNT(*) DESC, j.benutzer LIMIT 10", GRUPPE_SQL, basis.sql), &basis.par)?;
    let top: Vec<V> = rows
        .iter()
        .map(|r| {
            let s = util::d(&r[3]);
            let anteil = if ges > 0.0 { runde(s * 100.0 / ges, 1) } else { 0.0 };
            json!({"benutzer": util::s(&r[0]), "name": util::s(&r[1]), "gruppe": util::s(&r[2]), "seiten": s as i64, "auftraege": util::l(&r[4]), "anteil": util::zahl(anteil)})
        })
        .collect();
    Ok(json!({
        "zeitraum": statistik::zeitraum_json(z),
        "vorher": {"von": util::tag_text(&p_von), "bis": util::tag_text(&(z.von - Duration::days(1)))},
        "kpi": kpi,
        "kpiVorher": vorher,
        "verlauf": verlauf(&basis, z)?,
        "topBenutzer": top,
        "topDrucker": rangliste(&basis, "j.drucker", ges, 10, "")?,
        "gruppen": rangliste(&basis, GRUPPE_SQL, ges, 15, "")?,
        "clients": rangliste(&basis, "j.client", ges, 10, " AND j.client <> ''")?,
        "stunden": stunden(&basis)?,
        "wochentage": wochentage(&basis)?,
        "filter": filter_listen(z)?
    }))
}

/// Zwischengespeicherte Uebersicht (auch fuer den Bericht)
pub fn uebersicht(z: &Zeitraum, drucker: &str, gruppe: &str) -> R<V> {
    let ttl = einst::get_int("allgemein.cache_sekunden", 120);
    let key = format!(
        "benutzer_uebersicht|{}|{}|{}|{}|{}",
        util::tag_text(&z.von),
        util::tag_text(&z.bis),
        drucker,
        gruppe,
        zugriff::geraete_schluessel()
    );
    cache::get_r(&key, ttl, || uebersicht_rechnen(z, drucker, gruppe))
}

pub fn uebersicht_daten(qs: &Qs) -> R<V> {
    let z = statistik::get_zeitraum(qs);
    let mut d = uebersicht(&z, &qs.s("drucker"), &qs.s("gruppe"))?;
    // Zustand der Erfassung nie zwischenspeichern: er soll aktuell sein
    d["erfassung"] = druckserver::status_daten()?;
    Ok(d)
}

// ---------------------------- Liste ----------------------------
pub fn liste_daten(qs: &Qs) -> R<V> {
    let z = statistik::get_zeitraum(qs);
    let mut basis = new_basis(z.von, z.bis_exkl, &qs.s("drucker"), &qs.s("gruppe"), "");
    let q = qs.s("q");
    if !q.trim().is_empty() {
        basis.sql.push_str(" AND (j.benutzer COLLATE \"und-x-icu\" ILIKE @q OR b.anzeigename COLLATE \"und-x-icu\" ILIKE @q OR b.abteilung COLLATE \"und-x-icu\" ILIKE @q OR b.ou COLLATE \"und-x-icu\" ILIKE @q)");
        basis.par.insert("q".into(), like_muster(&q).into());
    }
    let kpi = kennzahlen(&basis)?;
    let rows = db::rows(&format!("SELECT j.benutzer, MAX(b.anzeigename), MAX({}), MAX(b.ou), MAX(b.ad_status), SUM(j.seiten), COUNT(*), MAX(j.zeit), COUNT(DISTINCT j.drucker){} GROUP BY j.benutzer ORDER BY SUM(j.seiten) DESC, COUNT(*) DESC, j.benutzer LIMIT 2001", GRUPPE_SQL, basis.sql), &basis.par)?;
    let mut liste = Vec::new();
    let mut gekuerzt = false;
    for r in &rows {
        if liste.len() >= 2000 {
            gekuerzt = true;
            break;
        }
        let s = util::d(&r[5]);
        let anteil = if kpi.d("seiten") > 0.0 {
            runde(s * 100.0 / kpi.d("seiten"), 1)
        } else {
            0.0
        };
        liste.push(json!({"benutzer": util::s(&r[0]), "name": util::s(&r[1]), "gruppe": util::s(&r[2]), "ou": util::s(&r[3]), "adStatus": util::s(&r[4]), "seiten": s as i64, "auftraege": util::l(&r[6]), "letzter": util::iso(&r[7]), "drucker": util::l(&r[8]), "anteil": util::zahl(anteil)}));
    }
    let ttl = einst::get_int("allgemein.cache_sekunden", 120);
    let fl = cache::get_r(
        &format!(
            "benutzer_filter|{}|{}|{}",
            util::tag_text(&z.von),
            util::tag_text(&z.bis),
            zugriff::geraete_schluessel()
        ),
        ttl,
        || filter_listen(&z),
    )?;
    Ok(
        json!({"zeitraum": statistik::zeitraum_json(&z), "kpi": kpi, "benutzer": liste, "gekuerzt": gekuerzt, "filter": fl, "erfassung": druckserver::status_daten()?}),
    )
}

// ---------------------------- Einzelner Benutzer ----------------------------
pub fn detail_daten(name_roh: &str, qs: &Qs) -> R<Option<V>> {
    let name = druckserver::norm_benutzer(name_roh);
    if name.is_empty() {
        return Ok(None);
    }
    let z = statistik::get_zeitraum(qs);
    let prof = db::rows("SELECT benutzer, anzeigename, email, abteilung, titel, ou, ad_status, aktualisiert FROM stat_benutzer WHERE benutzer = @b", &crate::prm! {"b" => name.clone()})?;
    let gesamt = db::scalar_l(
        "SELECT COUNT(*) FROM stat_druckjob WHERE benutzer = @b",
        &crate::prm! {"b" => name.clone()},
    )?;
    if prof.is_empty() && gesamt == 0 {
        return Ok(None);
    }
    let mut profil = json!({"benutzer": name, "name": "", "email": "", "abteilung": "", "titel": "", "ou": "", "adStatus": "", "aktualisiert": null});
    if let Some(p) = prof.first() {
        profil["benutzer"] = util::s(&p[0]).into();
        profil["name"] = util::s(&p[1]).into();
        profil["email"] = util::s(&p[2]).into();
        profil["abteilung"] = util::s(&p[3]).into();
        profil["titel"] = util::s(&p[4]).into();
        profil["ou"] = util::s(&p[5]).into();
        profil["adStatus"] = util::s(&p[6]).into();
        profil["aktualisiert"] = util::iso(&p[7]);
    }
    let basis = new_basis(z.von, z.bis_exkl, "", "", &name);
    let kpi = kennzahlen(&basis)?;
    let p_von = z.von - Duration::days(z.tage);
    let vorher = kennzahlen(&new_basis(p_von, z.von, "", "", &name))?;
    let ges = kpi.d("seiten");

    let rows = db::rows(&format!("SELECT j.zeit, j.drucker, j.client, j.seiten, j.bytes, j.dokument{} ORDER BY j.zeit DESC, j.job_id DESC LIMIT 100", basis.sql), &basis.par)?;
    let auftr: Vec<V> = rows.iter().map(|r| json!({"zeit": util::iso(&r[0]), "drucker": util::s(&r[1]), "client": util::s(&r[2]), "seiten": util::l(&r[3]), "bytes": util::l(&r[4]), "dokument": util::s(&r[5])})).collect();
    Ok(Some(json!({
        "profil": profil,
        "zeitraum": statistik::zeitraum_json(&z),
        "kpi": kpi,
        "kpiVorher": vorher,
        "verlauf": verlauf(&basis, &z)?,
        "drucker": rangliste(&basis, "j.drucker", ges, 15, "")?,
        "clients": rangliste(&basis, "j.client", ges, 10, " AND j.client <> ''")?,
        "stunden": stunden(&basis)?,
        "wochentage": wochentage(&basis)?,
        "letzteAuftraege": auftr,
        "gesamtAuftraege": gesamt,
        "dokumentnamen": einst::get_bool("druckserver.dokumentnamen")
    })))
}

// ---------------------------- CSV ----------------------------
fn zeit_kurz(v: &V) -> String {
    util::zeit(v)
        .map(|z| z.format("%Y-%m-%d %H:%M").to_string())
        .unwrap_or_default()
}

/// Eine Zeile je Benutzer (ohne E-Mail-Adresse)
pub fn new_csv(z: &Zeitraum, drucker: &str, gruppe: &str) -> R<MailAnhang> {
    let basis = new_basis(z.von, z.bis_exkl, drucker, gruppe, "");
    let rows = db::rows(&format!("SELECT j.benutzer, MAX(b.anzeigename), MAX({}), MAX(b.ou), SUM(j.seiten), COUNT(*), COUNT(DISTINCT j.drucker), MIN(j.zeit), MAX(j.zeit){} GROUP BY j.benutzer ORDER BY SUM(j.seiten) DESC, COUNT(*) DESC, j.benutzer LIMIT 20000", GRUPPE_SQL, basis.sql), &basis.par)?;
    let mut zeilen: Vec<Vec<V>> = vec![[
        "Benutzer",
        "Name",
        "Gruppe",
        "Organisationseinheit",
        "Seiten",
        "Auftraege",
        "Drucker",
        "Erster Auftrag",
        "Letzter Auftrag",
    ]
    .iter()
    .map(|s| V::from(*s))
    .collect()];
    for r in &rows {
        zeilen.push(vec![
            util::s(&r[0]).into(),
            util::s(&r[1]).into(),
            util::s(&r[2]).into(),
            util::s(&r[3]).into(),
            util::l(&r[4]).into(),
            util::l(&r[5]).into(),
            util::l(&r[6]).into(),
            zeit_kurz(&r[7]).into(),
            zeit_kurz(&r[8]).into(),
        ]);
    }
    Ok(MailAnhang {
        name: format!(
            "druck_benutzer_{}_{}.csv",
            util::tag_text(&z.von),
            util::tag_text(&z.bis)
        ),
        bytes: csv_bytes(&zeilen),
    })
}

// ---------------------------- Loeschen ----------------------------
/// Loescht alle gespeicherten Auftraege und das Profil eines Benutzers aus der Datenbank. Die Ereignisse im Windows-Protokoll
/// bleiben bestehen. Mit ausschliessen wird das Konto zusaetzlich in die Ausschlussliste eingetragen (kuenftig nicht mehr erfasst).
pub fn remove_daten(name_roh: &str, ausschliessen: bool, von: &str) -> R<u64> {
    let name = druckserver::norm_benutzer(name_roh);
    if name.is_empty() {
        bail!("Es wurde kein Benutzer angegeben.");
    }
    let mut neu_liste: Option<String> = None;
    if ausschliessen {
        let mut liste: Vec<String> = Vec::new();
        let mut schon = false;
        for m in util::teile(&einst::get("druckserver.ausschluss"), r"[\r\n]+") {
            let t = m.trim().to_string();
            if t.is_empty() {
                continue;
            }
            if t.to_lowercase() == name {
                schon = true;
            }
            liste.push(t);
        }
        if !schon {
            liste.push(name.clone());
        }
        // vor dem Loeschen pruefen, damit nichts halb passiert
        neu_liste = Some(einst::test_wert(
            "druckserver.ausschluss",
            &V::from(liste.join("\n")),
        )?);
    }
    let n = db::exec(
        "DELETE FROM stat_druckjob WHERE benutzer = @b",
        &crate::prm! {"b" => name.clone()},
    )?;
    db::exec(
        "DELETE FROM stat_benutzer WHERE benutzer = @b",
        &crate::prm! {"b" => name},
    )?;
    if let Some(l) = neu_liste {
        einst::set("druckserver.ausschluss", &l, von)?;
    }
    cache::clear();
    Ok(n)
}

// ---------------------------- Schnittstelle ----------------------------
/// Ergebnis true, wenn die Adresse hier bearbeitet wurde. Alle Adressen sind nur fuer Administratoren (http.rs).
pub fn druckserver_api(ctx: &mut Ctx, pfad: &str, methode: &str, benutzer: &str) -> bool {
    match api_innen(ctx, pfad, methode, benutzer) {
        Ok(b) => b,
        Err(e) => {
            ctx.send_fehler(500, &e.msg);
            true
        }
    }
}

fn api_innen(ctx: &mut Ctx, pfad: &str, methode: &str, benutzer: &str) -> R<bool> {
    let qs = ctx.qs.clone();
    if methode == "GET" {
        match pfad {
            "/api/benutzer/uebersicht" => ctx.send_json(&uebersicht_daten(&qs)?),
            "/api/benutzer/liste" => ctx.send_json(&liste_daten(&qs)?),
            "/api/benutzer/detail" => {
                let n = qs.s("benutzer");
                if n.is_empty() || n.chars().count() > 200 {
                    ctx.send_fehler(400, "Der Benutzer fehlt.");
                    return Ok(true);
                }
                match detail_daten(&n, &qs)? {
                    Some(d) => ctx.send_json(&d),
                    None => ctx.send_fehler(
                        404,
                        "Zu diesem Benutzer sind keine Druckauftraege gespeichert.",
                    ),
                }
            }
            "/api/benutzer/export.csv" => {
                let z = statistik::get_zeitraum(&qs);
                let csv = new_csv(&z, &qs.s("drucker"), &qs.s("gruppe"))?;
                log::info(&format!(
                    "{}: Export der Benutzerstatistik ({} bis {})",
                    benutzer,
                    util::tag_text(&z.von),
                    util::tag_text(&z.bis)
                ));
                let disp = format!("attachment; filename=\"{}\"", csv.name);
                ctx.send_bytes(
                    csv.bytes,
                    "text/csv; charset=utf-8",
                    200,
                    &[
                        ("Content-Disposition", &disp),
                        ("Cache-Control", "no-store"),
                    ],
                );
            }
            "/api/druckserver/status" => ctx.send_json(&druckserver::status_daten()?),
            "/api/logs/dateien" => ctx.send_json(&json!({"dateien": livelog::dateien()})),
            "/api/logs/server" => ctx.send_json(&livelog::server_log_daten(&qs)?),
            "/api/logs/auftraege" => ctx.send_json(&livelog::druck_job_log_daten(&qs)?),
            "/api/logs/ereignisse" => ctx.send_json(&livelog::ereignis_log_daten(&qs)?),
            _ => return Ok(false),
        }
        return Ok(true);
    }
    if methode == "POST" {
        if pfad == "/api/druckserver/abruf" {
            if let Err(e) = druckserver::request_lauf() {
                ctx.send_fehler(409, &e.msg);
                return Ok(true);
            }
            log::info(&format!(
                "{}: Abruf der Druckauftraege angefordert",
                benutzer
            ));
            ctx.send_json(&json!({"ok": true, "meldung": "Der Abruf wurde angefordert und startet in wenigen Sekunden."}));
            return Ok(true);
        }
        if pfad == "/api/benutzer/loeschen" {
            let b = ctx.lies_json()?;
            let b = match b {
                Some(b) if !b.s("benutzer").is_empty() => b,
                _ => {
                    ctx.send_fehler(400, "Der Benutzer fehlt.");
                    return Ok(true);
                }
            };
            let ausschl = b.b("ausschliessen");
            let n = match remove_daten(&b.s("benutzer"), ausschl, benutzer) {
                Ok(n) => n,
                Err(e) => {
                    ctx.send_fehler(400, &e.msg);
                    return Ok(true);
                }
            };
            log::info(&format!(
                "{}: Druckdaten von {} geloescht ({} Auftraege{})",
                benutzer,
                druckserver::norm_benutzer(&b.s("benutzer")),
                n,
                if ausschl {
                    ", kuenftig ausgeschlossen"
                } else {
                    ""
                }
            ));
            ctx.send_json(&json!({"ok": true, "geloescht": n}));
            return Ok(true);
        }
    }
    Ok(false)
}
