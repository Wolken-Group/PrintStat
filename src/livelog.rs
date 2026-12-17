//! Live-Protokolle: Server-Protokoll (Datei), Druckauftraege (Datenbank) und Ereignisprotokoll des Druckdienstes (Windows).
//! Alle Aufrufe sind inkrementell: Die Oberflaeche fragt mit der Marke des letzten Eintrags (nach / ab) nach neuen Zeilen und
//! bekommt nur diese. Ohne Marke kommen die letzten Eintraege.
//! Die Protokolle enthalten Kontonamen und Adressen; die Aufrufe sind nur fuer Administratoren freigegeben (http.rs).

use std::io::{Read, Seek, SeekFrom};

use crate::cfg::CFG;
use crate::druckserver;
use crate::util::{self, Jx, Qs};
use crate::{db, json, Err, Map, R, V};

pub const LOG_DATEI_MUSTER: &str = r"^server_\d{4}-\d{2}-\d{2}\.log$";

/// Ganzzahl aus dem Query-String (Standard bei fehlender oder ungueltiger Angabe)
pub fn qs_ganzzahl(qs: &Qs, name: &str, standard: i64) -> i64 {
    let s = qs.s(name);
    if !s.is_empty() && util::is_match(&s, r"^[+-]?\d{1,18}$") {
        return s.parse().unwrap_or(standard);
    }
    standard
}

// ---------------------------- Server-Protokoll (Dateien in logs/) ----------------------------
pub fn dateien() -> V {
    let mut liste: Vec<(String, u64)> = Vec::new();
    let ordner = CFG.log_ordner();
    if !ordner.is_empty() {
        if let Ok(rd) = std::fs::read_dir(&ordner) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().to_string();
                if util::is_match(&name, LOG_DATEI_MUSTER) {
                    liste.push((name, e.metadata().map(|m| m.len()).unwrap_or(0)));
                }
            }
        }
    }
    liste.sort_by(|a, b| b.0.to_lowercase().cmp(&a.0.to_lowercase()));
    V::Array(
        liste
            .into_iter()
            .take(60)
            .map(|(n, g)| json!({"name": n, "groesse": g}))
            .collect(),
    )
}

fn log_zeile(zeile: &str) -> V {
    let mut t = zeile.to_string();
    if t.chars().count() > 2000 {
        t = t.chars().take(2000).collect::<String>() + " ...";
    }
    if let Some(m) =
        util::rx(r"^(\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}) \[([A-Za-z]+)\] (.*)$").captures(&t)
    {
        return json!({"z": m[1].to_string(), "s": m[2].to_uppercase(), "t": m[3].to_string()});
    }
    json!({"z": "", "s": "", "t": t})
}

/// Parameter: datei (leer = heute), ab (Byte-Position der letzten Antwort, fehlt beim ersten Aufruf), zeilen (beim ersten Aufruf)
pub fn server_log_daten(qs: &Qs) -> R<V> {
    let heute_name = format!("server_{}.log", chrono::Local::now().format("%Y-%m-%d"));
    let mut name = qs.s("datei");
    if name.is_empty() || !util::is_match(&name, LOG_DATEI_MUSTER) {
        name = heute_name.clone();
    }
    let ab = qs_ganzzahl(qs, "ab", -1);
    let max = qs_ganzzahl(qs, "zeilen", 300).clamp(20, 2000) as usize;

    let mut res = json!({"datei": name, "heute": name.eq_ignore_ascii_case(&heute_name), "vorhanden": false, "ende": 0, "zuruecksetzen": false, "gekuerzt": false, "zeilen": []});
    let ordner = CFG.log_ordner();
    if ordner.is_empty() {
        return Ok(res);
    }
    let pfad = std::path::Path::new(&ordner).join(&name);
    let mut f = match std::fs::File::open(&pfad) {
        Ok(f) => f,
        Err(_) => return Ok(res),
    };
    res["vorhanden"] = true.into();

    const FENSTER: i64 = 262144;
    let laenge = f.metadata().map(|m| m.len() as i64).unwrap_or(0);
    let mut start: i64;
    let mut teilzeile = false;
    if ab < 0 {
        start = (laenge - FENSTER).max(0);
        teilzeile = start > 0;
    } else if ab > laenge {
        // Datei ist kleiner geworden (neu angelegt): von vorn lesen
        res["zuruecksetzen"] = true.into();
        start = (laenge - FENSTER).max(0);
        teilzeile = start > 0;
    } else {
        start = ab;
        if laenge - start > FENSTER * 2 {
            start = laenge - FENSTER;
            res["gekuerzt"] = true.into();
            teilzeile = true;
        }
    }
    let n = laenge - start;
    if n <= 0 {
        res["ende"] = start.into();
        return Ok(res);
    }
    f.seek(SeekFrom::Start(start as u64))
        .map_err(|e| Err::other(e.to_string()))?;
    let mut buf = Vec::with_capacity(n as usize);
    f.take(n as u64)
        .read_to_end(&mut buf)
        .map_err(|e| Err::other(e.to_string()))?;
    // Nur vollstaendige Zeilen liefern: bis zum letzten Zeilenumbruch
    let letzter = match buf.iter().rposition(|b| *b == 10) {
        Some(i) => i,
        None => {
            res["ende"] = start.into();
            return Ok(res);
        }
    };
    let text = String::from_utf8_lossy(&buf[..=letzter]).to_string();
    res["ende"] = (start + letzter as i64 + 1).into();

    let mut liste: Vec<V> = Vec::new();
    for (i, z) in text.split('\n').enumerate() {
        let z = z.trim_end_matches('\r');
        if i == 0 && teilzeile {
            continue;
        }
        if z.is_empty() {
            continue;
        }
        liste.push(log_zeile(z));
    }
    if liste.len() > max {
        liste.drain(..liste.len() - max);
        if ab >= 0 {
            res["gekuerzt"] = true.into();
        }
    }
    res["zeilen"] = liste.into();
    Ok(res)
}

// ---------------------------- Druckauftraege (Datenbank) ----------------------------
/// Parameter: nach (Auftrags-Id der letzten Antwort, fehlt beim ersten Aufruf), benutzer (Teil des Namens, optional)
pub fn druck_job_log_daten(qs: &Qs) -> R<V> {
    let mut nach = qs_ganzzahl(qs, "nach", 0);
    let such = qs.s("benutzer");
    let mut bedingung = String::new();
    let mut par: Map<String, V> = Map::new();
    if !such.is_empty() && such.chars().count() <= 100 {
        let esc = such
            .trim()
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        bedingung = " AND (j.benutzer COLLATE \"und-x-icu\" ILIKE @b OR b.anzeigename COLLATE \"und-x-icu\" ILIKE @b)".into();
        par.insert("b".into(), format!("%{}%", esc).into());
    }
    let max_id = db::scalar_l0("SELECT COALESCE(MAX(job_id), 0) FROM stat_druckjob")?;
    let mut zur = false;
    if nach > max_id {
        zur = true;
        nach = 0;
    }
    const SPALTEN: &str = "SELECT j.job_id, j.zeit, j.benutzer, b.anzeigename, j.client, j.drucker, j.seiten, j.bytes, j.dokument FROM stat_druckjob j LEFT JOIN stat_benutzer b ON b.benutzer = j.benutzer";
    let rows = if nach > 0 {
        par.insert("n".into(), nach.into());
        db::rows(
            &format!(
                "{} WHERE j.job_id > @n{} ORDER BY j.job_id LIMIT 500",
                SPALTEN, bedingung
            ),
            &par,
        )?
    } else {
        db::rows(
            &format!(
                "{} WHERE 1 = 1{} ORDER BY j.job_id DESC LIMIT 200",
                SPALTEN, bedingung
            ),
            &par,
        )?
    };
    let mut liste: Vec<V> = rows
        .iter()
        .map(|r| json!({"id": util::l(&r[0]), "zeit": util::iso(&r[1]), "benutzer": util::s(&r[2]), "name": util::s(&r[3]), "client": util::s(&r[4]), "drucker": util::s(&r[5]), "seiten": util::l(&r[6]), "bytes": util::l(&r[7]), "dokument": util::s(&r[8])}))
        .collect();
    if nach <= 0 {
        liste.reverse();
    }
    let mut letzte = nach;
    for x in &liste {
        letzte = letzte.max(x.l("id"));
    }
    if letzte <= 0 {
        letzte = max_id;
    }
    Ok(
        json!({"letzte": letzte, "zuruecksetzen": zur, "eintraege": liste, "erfassung": druckserver::status()}),
    )
}

// ---------------------------- Ereignisprotokoll des Druckdienstes (Windows) ----------------------------
fn xml_text(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn ebene_name(e: i64) -> &'static str {
    match e {
        1 => "Kritisch",
        2 => "Fehler",
        3 => "Warnung",
        4 => "Informationen",
        5 => "Ausfuehrlich",
        _ => "",
    }
}

/// Ein Ereignis (XML) fuer die Oberflaeche: Kennung, Zeit, Ebene und die Werte des Ereignisses als Text
fn ereignis_aus_xml(xml: &str) -> V {
    let erste = |muster: &str| -> String {
        util::rx(muster)
            .captures(xml)
            .map(|m| m[1].to_string())
            .unwrap_or_default()
    };
    let rid: i64 = erste(r"<EventRecordID>(\d+)</EventRecordID>")
        .parse()
        .unwrap_or(0);
    let nr: i64 = erste(r"<EventID(?:\s[^>]*)?>(\d+)</EventID>")
        .parse()
        .unwrap_or(0);
    let ebene: i64 = erste(r"<Level>(\d+)</Level>").parse().unwrap_or(0);
    let zeit = util::rx(r#"<TimeCreated[^>]*SystemTime=['"]([^'"]+)['"]"#)
        .captures(xml)
        .and_then(|m| chrono::DateTime::parse_from_rfc3339(&m[1]).ok())
        .map(|d| util::iso_zeit(&d.with_timezone(&chrono::Local).naive_local()));
    // Die Werte (Param1.. bzw. Data) in der Reihenfolge, wie sie im Ereignis stehen
    let mut teile: Vec<String> = Vec::new();
    for m in
        util::rx(r"<(?:Param\d+|Data)(?:\s[^>]*)?>([^<]*)</(?:Param\d+|Data)>").captures_iter(xml)
    {
        let t = xml_text(&m[1]);
        if !t.is_empty() {
            teile.push(t);
        }
    }
    let mut text = teile.join(" | ");
    text = util::ersetze(&text, r"[\r\n]+", " ").trim().to_string();
    if text.chars().count() > 800 {
        text = text.chars().take(800).collect::<String>() + " ...";
    }
    json!({"id": rid, "zeit": zeit, "nr": nr, "ebene": ebene, "stufe": ebene_name(ebene), "text": text})
}

/// Parameter: log (operational | admin), nach (RecordId der letzten Antwort), stufe (alle | warnung = nur Warnungen und Fehler)
pub fn ereignis_log_daten(qs: &Qs) -> R<V> {
    if !cfg!(windows) {
        return Err(Err::user(
            "Das Ereignisprotokoll des Druckdienstes gibt es nur unter Windows.",
        ));
    }
    let (mut log_name, mut art) = (druckserver::LOG_NAME, "operational");
    if qs.s("log") == "admin" {
        log_name = druckserver::LOG_ADMIN;
        art = "admin";
    }
    let mut nach = qs_ganzzahl(qs, "nach", 0);
    let nur_fehler = qs.s("stufe") == "warnung";
    let mut zur = false;

    let neueste = druckserver::lese_kanal(log_name, "", 1, true)?;
    let neueste_id = neueste
        .first()
        .map(|x| ereignis_aus_xml(x).l("id"))
        .unwrap_or(0);
    if nach > neueste_id {
        zur = true;
        nach = 0;
    }
    let mut xmls: Vec<String> = Vec::new();
    if nach > 0 {
        if neueste_id > nach {
            let mut xp = format!("*[System[(EventRecordID > {}", nach);
            if nur_fehler {
                xp.push_str(") and (Level=1 or Level=2 or Level=3");
            }
            xp.push_str(")]]");
            xmls = druckserver::lese_kanal(log_name, &xp, 300, false)?;
        }
    } else {
        xmls = if nur_fehler {
            druckserver::lese_kanal(
                log_name,
                "*[System[(Level=1 or Level=2 or Level=3)]]",
                200,
                true,
            )?
        } else {
            druckserver::lese_kanal(log_name, "", 200, true)?
        };
        xmls.reverse();
    }
    let liste: Vec<V> = xmls.iter().map(|x| ereignis_aus_xml(x)).collect();
    let letzte = liste.iter().fold(nach, |a, e| a.max(e.l("id")));
    Ok(json!({"log": art, "letzte": letzte, "zuruecksetzen": zur, "eintraege": liste}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn logzeile() {
        let z = log_zeile("2026-03-02 07:15:42 [warn] Test & mehr");
        assert_eq!(z.s("s"), "WARN");
        assert_eq!(z.s("t"), "Test & mehr");
        assert_eq!(log_zeile("freier Text").s("t"), "freier Text");
    }

    #[test]
    fn ereignis() {
        let x = r#"<Event><System><EventID>372</EventID><Level>3</Level><TimeCreated SystemTime="2026-03-02T07:15:42.1Z"/><EventRecordID>99</EventRecordID></System><UserData><Param1>a&amp;b</Param1><Param2>c</Param2></UserData></Event>"#;
        let e = ereignis_aus_xml(x);
        assert_eq!(e.l("id"), 99);
        assert_eq!(e.l("nr"), 372);
        assert_eq!(e.s("stufe"), "Warnung");
        assert_eq!(e.s("text"), "a&b | c");
    }
}
