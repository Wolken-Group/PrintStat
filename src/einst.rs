//! Einstellungen, Schema und Zaehlerzuordnung. Alle Einstellungen liegen in der Datenbank (Tabellen stat_*).
//! Die Tabellen des Agents werden nur gelesen.

use std::collections::{HashMap, HashSet};

use crate::standard::{QUELL_TABELLEN, STD};
use crate::util::{self, cache, log, Jx};
use crate::{bail, db, prm, schema, Err, Map, R, V};

#[derive(Clone, Default)]
pub struct SmtpCfg {
    pub host: String,
    pub port: i64,
    pub verschluesselung: String,
    pub benutzer: String,
    pub passwort: String,
    pub passwort_fehler: bool,
    pub windows_konto: bool,
    pub absender: String,
    pub absender_name: String,
    pub helo: String,
    pub timeout: i64,
    pub web_url: String,
}

pub fn ist_bekannt(schluessel: &str) -> bool {
    STD.iter().any(|(k, _)| k.eq_ignore_ascii_case(schluessel))
}

fn std_wert(schluessel: &str) -> Option<&'static str> {
    STD.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(schluessel))
        .map(|(_, v)| *v)
}

// ---------------------------- Schema ----------------------------

fn vorhandene_tabellen() -> R<HashSet<String>> {
    let mut h = HashSet::new();
    for r in db::rows0(
        "SELECT table_name FROM information_schema.tables WHERE table_schema = current_schema()",
    )? {
        h.insert(util::s(&r[0]).to_lowercase());
    }
    Ok(h)
}

fn fehlende_tabellen(namen: &[String]) -> R<Vec<String>> {
    let da = vorhandene_tabellen()?;
    Ok(namen
        .iter()
        .filter(|n| !da.contains(&n.to_lowercase()))
        .cloned()
        .collect())
}

/// Datenbanken aelterer Staende nannten die Standorte "schule": Tabelle, Spalten, Index, Trigger und Zugriffsregeln werden
/// einmalig umbenannt (schema.sql, Teil umstellung). Die Daten bleiben erhalten.
fn standorte_umstellen() -> R<()> {
    let da = vorhandene_tabellen()?;
    if !da.contains("stat_schule") || da.contains("stat_standort") {
        return Ok(());
    }
    // Der Trigger der umbenannten Tabelle braucht die Funktion stat_geaendert() (Teil grundlagen). In Datenbanken aelterer
    // Staende kann sie fehlen; dann wird sie vorher angelegt (CREATE OR REPLACE, aendert nichts an vorhandenen Daten).
    let funktion_da = db::scalar_l0(
        "SELECT COUNT(*) FROM pg_proc p JOIN pg_namespace n ON n.oid = p.pronamespace \
         WHERE p.proname = 'stat_geaendert' AND n.nspname = current_schema()",
    )? > 0;
    let mut anweisungen = if funktion_da {
        Vec::new()
    } else {
        schema::grundlagen()?
    };
    anweisungen.extend(schema::umstellung()?);
    for a in anweisungen {
        if let Err(ex) = db::exec(&a, &prm!()) {
            return Err(Err::other(format!(
                "Die Standorte konnten nicht umgestellt werden: {} -- Der Datenbankbenutzer muss die Tabellen besitzen, sonst den Teil \"umstellung\" aus schema.sql mit einem Administratorkonto ausfuehren.",
                ex.msg
            )));
        }
    }
    cache::clear();
    log::info("Datenbank umgestellt: Standorte (frueher stat_schule) uebernommen");
    Ok(())
}

/// Legt fehlende Tabellen und Standardwerte an. Fehler mit Hinweis, wenn die Rechte fehlen.
/// Die Anweisungen laufen nur, wenn mindestens eine Tabelle fehlt (dann braucht der Benutzer CREATE-Rechte).
pub fn init_stat_schema() -> R<()> {
    standorte_umstellen()?;
    let ddl = schema::statistik()?;
    let fehlen = fehlende_tabellen(&schema::tabellen(&ddl))?;
    if !fehlen.is_empty() {
        for a in &ddl {
            if let Err(ex) = db::exec(a, &prm!()) {
                return Err(Err::other(format!(
                    "Die Tabellen stat_* konnten nicht angelegt werden: {} -- Entweder dem Datenbankbenutzer CREATE-Rechte geben (am einfachsten: er besitzt die Datenbank) oder schema.sql mit einem Administratorkonto einspielen.",
                    ex.msg
                )));
            }
        }
        log::info(&format!("Tabellen angelegt: {}", fehlen.join(", ")));
    }
    // Spalten, die spaeter dazukamen (Erreichbarkeit der Geraete); fehlen die Rechte, laeuft der Server trotzdem
    crate::erreichbar::spalten_einrichten()?;
    // Abteilungsdaten und Zugangsdaten der frueheren Remote-UI-Abfrage loeschen (solange noch etwas davon da ist)
    abteilungsdaten_loeschen()?;
    // Die Pruefung des Zertifikats des Domaenencontrollers (login.zertifikat_pruefen) gilt fuer neue Installationen von
    // Anfang an. Eine bestehende Installation hat bisher ohne Pruefung gearbeitet; damit sich nach dem Update niemand
    // aussperrt, bleibt sie dort zunaechst ausgeschaltet. Der Server weist bei jedem Start und in den Einstellungen darauf hin.
    let bestand = db::scalar_l(
        "SELECT COUNT(*) FROM stat_einstellung WHERE schluessel = @k",
        &prm! {"k" => "login.verbindung"},
    )? > 0;
    if bestand {
        let n = db::exec("INSERT INTO stat_einstellung (schluessel, wert, geaendert_von) VALUES (@k, '0', 'Update') ON CONFLICT (schluessel) DO NOTHING", &prm! {"k" => "login.zertifikat_pruefen"})?;
        if n > 0 {
            log::info("Neue Einstellung \"Zertifikat des Domaenencontrollers pruefen\" (Einstellungen > Anmeldung): Sie ist bei dieser bestehenden Installation ausgeschaltet. Bitte dort die Verbindung pruefen und die Pruefung einschalten.");
        }
    }
    for (k, w) in STD {
        db::exec("INSERT INTO stat_einstellung (schluessel, wert) VALUES (@k, @w) ON CONFLICT (schluessel) DO NOTHING", &prm! {"k" => *k, "w" => *w})?;
    }
    Ok(())
}

/// Gibt es noch Tabellen oder Spalten der frueheren Abteilungsabfrage?
fn abteilungsreste_da() -> R<bool> {
    let n = db::scalar_l0(
        "SELECT (SELECT COUNT(*) FROM information_schema.tables WHERE table_schema = current_schema() \
         AND table_name IN ('abteilung', 'abteilungs_csv', 'abteilung_wert')) \
         + (SELECT COUNT(*) FROM information_schema.columns WHERE table_schema = current_schema() \
         AND table_name = 'stat_geraet_quelle' AND column_name IN ('web_port', 'dept_id', 'pin'))",
    )?;
    Ok(n > 0)
}

/// Fuehrt den Teil "bereinigung" aus schema.sql aus. Die Anweisungen, die Tabellen oder Spalten aendern, laufen nur, wenn es
/// noch etwas zu loeschen gibt (sie brauchen die Rechte des Tabellenbesitzers). Fehlen die Rechte, werden die Daten der
/// Tabellen wenigstens geloescht und der Server laeuft weiter; im Protokoll steht, was von Hand zu tun ist.
pub fn abteilungsdaten_loeschen() -> R<()> {
    let ddl_noetig = abteilungsreste_da()?;
    let tabelle_rx = util::rx(r"(?i)^\s*DROP\s+TABLE\s+IF\s+EXISTS\s+(\w+)");
    let mut ddl_fehler = false;
    for a in schema::bereinigung()? {
        let kopf = a.trim_start().to_uppercase();
        let ist_ddl = kopf.starts_with("DROP ") || kopf.starts_with("ALTER ");
        if ist_ddl && !ddl_noetig {
            continue;
        }
        if let Err(e) = db::exec(&a, &prm!()) {
            if !ist_ddl {
                return Err(e);
            }
            ddl_fehler = true;
            // Ohne Besitzerrechte: wenigstens die Daten der Tabelle loeschen
            if let Some(m) = tabelle_rx.captures(&a) {
                let _ = db::exec(&format!("DELETE FROM {}", &m[1]), &prm!());
            }
            log::warn(&format!(
                "Die frueheren Abteilungsdaten konnten nicht vollstaendig entfernt werden: {}",
                e.msg
            ));
        }
    }
    if ddl_noetig {
        if ddl_fehler {
            log::warn("Der Datenbankbenutzer muss die Tabellen besitzen, sonst den Teil \"bereinigung\" aus schema.sql mit einem Administratorkonto ausfuehren. Die Abteilungsdaten wurden, soweit moeglich, geleert.");
        } else {
            log::info("Abfrage der Abteilungen entfernt: Alle Abteilungsdaten und die Zugangsdaten der Remote UI wurden geloescht.");
        }
    }
    cache::remove("_einst");
    Ok(())
}

/// SQL-Text in einzelne Anweisungen zerlegen. Getrennt wird an ; ausserhalb von Zeichenketten ('...'), Namen in
/// Anfuehrungszeichen ("...") und $$-Bloecken (Funktionskoerper); Kommentare (-- bis Zeilenende und /* ... */) entfallen.
pub fn sql_anweisungen(text: &str) -> Vec<String> {
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let mut liste: Vec<String> = Vec::new();
    let mut sb = String::new();
    let mut i = 0;
    while i < n {
        let c = t[i];
        if c == '-' && i + 1 < n && t[i + 1] == '-' {
            while i < n && t[i] != '\n' {
                i += 1;
            }
            continue;
        }
        if c == '/' && i + 1 < n && t[i + 1] == '*' {
            let mut e = i + 2;
            let mut gefunden = false;
            while e + 1 < n {
                if t[e] == '*' && t[e + 1] == '/' {
                    gefunden = true;
                    break;
                }
                e += 1;
            }
            i = if gefunden { e + 2 } else { n };
            sb.push(' ');
            continue;
        }
        if c == '\'' || c == '"' {
            sb.push(c);
            i += 1;
            while i < n {
                sb.push(t[i]);
                if t[i] == c {
                    if i + 1 < n && t[i + 1] == c {
                        sb.push(t[i + 1]);
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if c == '$' {
            // $tag$ oder $$
            let mut j = i + 1;
            while j < n && (t[j].is_ascii_alphanumeric() || t[j] == '_') {
                j += 1;
            }
            let ok_tag = j < n && t[j] == '$' && (j == i + 1 || !t[i + 1].is_ascii_digit());
            if ok_tag {
                let tag: Vec<char> = t[i..=j].to_vec();
                let mut e = j + 1;
                let mut gefunden = false;
                while e + tag.len() <= n {
                    if t[e..e + tag.len()] == tag[..] {
                        gefunden = true;
                        break;
                    }
                    e += 1;
                }
                let ende = if gefunden { e + tag.len() } else { n };
                sb.extend(t[i..ende].iter());
                i = ende;
                continue;
            }
        }
        if c == ';' {
            let x = sb.trim().to_string();
            if !x.is_empty() {
                liste.push(x);
            }
            sb.clear();
            i += 1;
            continue;
        }
        sb.push(c);
        i += 1;
    }
    let rest = sb.trim().to_string();
    if !rest.is_empty() {
        liste.push(rest);
    }
    liste
}

/// Legt die Tabellen und Views des Agenten an, wenn sie fehlen.
pub fn init_agent_schema() -> R<usize> {
    let mut n = 0;
    for a in schema::agent()? {
        if let Err(ex) = db::exec(&a, &prm!()) {
            return Err(Err::other(format!(
                "Die Tabellen des Agenten konnten nicht angelegt werden: {} -- Entweder dem Datenbankbenutzer CREATE-Rechte geben (am einfachsten: er besitzt die Datenbank) oder schema.sql mit einem Administratorkonto einspielen.",
                ex.msg
            )));
        }
        n += 1;
    }
    Ok(n)
}

/// Hat der Datenbankbenutzer anscheinend Schreibrechte? Sonst ein Hinweistext.
pub fn schreibrechte_hinweis() -> Option<String> {
    let ok = db::scalar_l0(
        "SELECT CASE WHEN has_table_privilege(current_user, 'geraet', 'INSERT') AND has_table_privilege(current_user, 'geraet', 'UPDATE') \
         AND has_table_privilege(current_user, 'stat_einstellung', 'INSERT') AND has_table_privilege(current_user, 'stat_einstellung', 'UPDATE') \
         AND has_table_privilege(current_user, 'stat_einstellung', 'DELETE') THEN 1 ELSE 0 END",
    );
    match ok {
        Ok(1) | Err(_) => None,
        Ok(_) => Some("Der Datenbankbenutzer hat anscheinend keine Schreibrechte (INSERT, UPDATE, DELETE) auf die Tabellen der Datenbank. Ohne sie kann die Abfrage nichts speichern. Siehe schema.sql.".into()),
    }
}

/// Namen der Agent-Tabellen, die in der Datenbank fehlen.
pub fn fehlende_quell_tabellen() -> R<Vec<String>> {
    let namen: Vec<String> = QUELL_TABELLEN.iter().map(|x| x.to_string()).collect();
    fehlende_tabellen(&namen)
}

// ---------------------------- Einstellungen lesen und schreiben ----------------------------

pub fn alle() -> R<HashMap<String, String>> {
    if let Some(h) = cache::try_get::<HashMap<String, String>>("_einst", 10) {
        return Ok(h);
    }
    let mut h: HashMap<String, String> = STD
        .iter()
        .map(|(k, v)| (k.to_lowercase(), v.to_string()))
        .collect();
    for r in db::rows0("SELECT schluessel, wert FROM stat_einstellung")? {
        if !r[1].is_null() {
            h.insert(util::s(&r[0]).to_lowercase(), util::s(&r[1]));
        }
    }
    cache::put("_einst", h.clone());
    Ok(h)
}

pub fn get(schluessel: &str) -> String {
    alle()
        .ok()
        .and_then(|h| h.get(&schluessel.to_lowercase()).cloned())
        .or_else(|| std_wert(schluessel).map(|x| x.to_string()))
        .unwrap_or_default()
}

pub fn get_int(schluessel: &str, standard: i64) -> i64 {
    alle()
        .ok()
        .and_then(|h| {
            h.get(&schluessel.to_lowercase())
                .and_then(|w| w.trim().parse::<i64>().ok())
        })
        .unwrap_or(standard)
}

pub fn get_bool(schluessel: &str) -> bool {
    util::b(&V::String(get(schluessel)))
}

pub fn set(schluessel: &str, wert: &str, von: &str) -> R<()> {
    if !ist_bekannt(schluessel) {
        return Err(Err::other(format!(
            "Unbekannte Einstellung: {}",
            schluessel
        )));
    }
    db::exec(
        "INSERT INTO stat_einstellung (schluessel, wert, geaendert_von) VALUES (@k, @w, @v) ON CONFLICT (schluessel) DO UPDATE SET wert = EXCLUDED.wert, geaendert_von = EXCLUDED.geaendert_von",
        &prm! {"k" => schluessel.to_lowercase(), "w" => wert, "v" => von},
    )?;
    cache::remove("_einst");
    Ok(())
}

/// SMTP-Einstellungen mit entschluesseltem Passwort (nur fuer den Versand, nie an den Browser).
pub fn smtp() -> R<SmtpCfg> {
    let h = alle()?;
    let g = |k: &str| h.get(k).cloned().unwrap_or_default();
    let mut c = SmtpCfg::default();
    let pw = g("smtp.passwort");
    if !pw.is_empty() {
        match util::unprotect_text(&pw) {
            Ok(x) => c.passwort = x,
            Err(_) => c.passwort_fehler = true,
        }
    }
    c.host = g("smtp.host");
    c.port = util::l_def(&V::String(g("smtp.port")), 25);
    c.verschluesselung = g("smtp.verschluesselung");
    c.benutzer = g("smtp.benutzer");
    c.windows_konto = g("smtp.windows_konto") == "1";
    c.absender = g("smtp.absender");
    c.absender_name = g("smtp.absender_name");
    c.helo = g("smtp.helo");
    c.timeout = util::l_def(&V::String(g("smtp.timeout_sekunden")), 30);
    c.web_url = g("smtp.web_url");
    Ok(c)
}

/// Administratoren: ein Konto oder eine Gruppe je Zeile (DOMAENE\Name).
pub fn admin_liste() -> Vec<String> {
    util::teile(&get("server.admins"), "[\r\n;]+")
        .into_iter()
        .map(|z| z.trim().to_string())
        .filter(|z| !z.is_empty())
        .collect()
}

// ---------------------------- Zaehlerzuordnung ----------------------------

/// Vorschlag fuer neue Zaehlertypen: je Hersteller genau ein Gesamtzaehler (reiner "Gesamt"/"Total"-Zaehler mit der
/// kleinsten Kennung). Alles andere ordnet der Administrator in den Einstellungen zu.
pub fn update_zaehler_vorschlaege() -> R<usize> {
    let neu = db::rows0("SELECT t.zaehlertyp_id, t.hersteller, t.kennung, t.name FROM zaehler_typ t LEFT JOIN stat_zaehler_zuordnung z ON z.zaehlertyp_id = t.zaehlertyp_id WHERE z.zaehlertyp_id IS NULL")?;
    if neu.is_empty() {
        return Ok(0);
    }
    const ANDERE: &str = r"kopie|copy|druck|print|scan|fax|send|schwarz|black|farb|colo|vollfarb|einfarb|zweifarb|mono|gro|klein|large|small|a3|a4|duplex|empfang|receiv|^\s*$";
    let mut gruppen: Vec<(String, Vec<(String, i64)>)> = Vec::new();
    for r in &neu {
        let id = util::l(&r[0]);
        db::exec("INSERT INTO stat_zaehler_zuordnung (zaehlertyp_id, automatisch) VALUES (@id, 1) ON CONFLICT (zaehlertyp_id) DO NOTHING", &prm! {"id" => id})?;
        let herst = util::s(&r[1]);
        let name = util::s(&r[3]);
        if util::is_match(&name, "(gesamt|total)") && !util::is_match(&name, ANDERE) {
            let mut sk = util::s(&r[2]);
            if let Ok(z) = sk.trim().parse::<i64>() {
                sk = format!("{:09}", z);
            }
            match gruppen
                .iter_mut()
                .find(|(h, _)| h.eq_ignore_ascii_case(&herst))
            {
                Some((_, g)) => g.push((sk, id)),
                None => gruppen.push((herst, vec![(sk, id)])),
            }
        }
    }
    for (herst, mut g) in gruppen {
        let hat = db::scalar_l(
            "SELECT COUNT(*) FROM stat_zaehler_metrik m JOIN zaehler_typ t ON t.zaehlertyp_id = m.zaehlertyp_id WHERE t.hersteller = @h AND m.metrik = 'gesamt'",
            &prm! {"h" => herst},
        )?;
        if hat > 0 {
            continue;
        }
        g.sort_by_key(|a| a.0.to_lowercase());
        db::exec("INSERT INTO stat_zaehler_metrik (zaehlertyp_id, metrik) VALUES (@id, 'gesamt') ON CONFLICT (zaehlertyp_id, metrik) DO NOTHING", &prm! {"id" => g[0].1})?;
    }
    Ok(neu.len())
}

// ---------------------------- Einstellungen pruefen (Oberflaeche) ----------------------------

pub fn zahl_bereich(name: &str, wert: &str, min: i64, max: i64) -> R<String> {
    match wert.trim().parse::<i64>() {
        Ok(z) if z >= min && z <= max => Ok(z.to_string()),
        _ => bail!(
            "{}: Bitte eine ganze Zahl von {} bis {} eingeben.",
            name,
            min,
            max
        ),
    }
}

/// Frist in Sekunden: 0 schaltet sie aus, sonst gilt der Bereich `min` bis `max`.
pub fn frist_oder_aus(name: &str, wert: &str, min: i64, max: i64) -> R<String> {
    match wert.trim().parse::<i64>() {
        Ok(0) => Ok("0".into()),
        Ok(z) if z >= min && z <= max => Ok(z.to_string()),
        _ => bail!(
            "{}: Bitte 0 (aus) oder eine ganze Zahl von {} bis {} eingeben.",
            name,
            min,
            max
        ),
    }
}

/// Mehrzeilige Liste (Zeilen oder Semikolon) bereinigen: leere Zeilen und doppelte Eintraege entfallen.
pub fn zeilen_liste(text: &str, max_laenge: usize) -> R<String> {
    let mut liste: Vec<String> = Vec::new();
    for z in util::teile(text, "[\r\n;]+") {
        let t = z.trim().to_string();
        if !t.is_empty() && !liste.contains(&t) {
            liste.push(t);
        }
    }
    let s = liste.join("\n");
    if s.chars().count() > max_laenge {
        bail!("Die Liste ist zu lang (hoechstens {} Zeichen).", max_laenge);
    }
    Ok(s)
}

fn bool01(w: &V) -> String {
    if util::b(w) { "1" } else { "0" }.to_string()
}

pub fn test_wert(schluessel: &str, wert: &V) -> R<String> {
    let w = if wert.is_null() {
        String::new()
    } else {
        util::s(wert).trim().to_string()
    };
    let laenge = w.chars().count();
    let hat_zeilenumbruch = util::is_match(&w, "[\r\n]");
    match schluessel.to_lowercase().as_str() {
        "allgemein.titel" => {
            if !(1..=80).contains(&laenge) || hat_zeilenumbruch {
                bail!("Der Titel muss 1 bis 80 Zeichen lang sein.");
            }
            Ok(w)
        }
        "allgemein.toner_warn" => zahl_bereich("Toner-Warnschwelle", &w, 1, 100),
        "allgemein.toner_kritisch" => zahl_bereich("Toner kritisch", &w, 0, 100),
        "allgemein.offline_minuten" => zahl_bereich("Offline nach (Minuten)", &w, 5, 10080),
        "allgemein.inaktiv_tage" => zahl_bereich("Inaktiv nach (Tage)", &w, 1, 3650),
        "allgemein.standard_tage" => zahl_bereich("Standardzeitraum (Tage)", &w, 1, 800),
        "allgemein.auto_refresh_sekunden" => {
            if w == "0" {
                return Ok("0".into());
            }
            zahl_bereich("Aktualisierung (Sekunden, 0 = aus)", &w, 15, 3600)
        }
        "allgemein.cache_sekunden" => zahl_bereich("Zwischenspeicher (Sekunden)", &w, 0, 3600),
        "allgemein.hotcache" => Ok(bool01(wert)),
        "server.port" => zahl_bereich("Port", &w, 1, 65535),
        "server.admins" => zeilen_liste(&util::s(wert), 4000),
        "login.domaene" => {
            if laenge > 255
                || (laenge > 0 && !util::is_match(&w, "^[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?$"))
            {
                bail!("Die Domaene ist ungueltig. Erlaubt ist der DNS-Name der Domaene (z. B. firma.example), leer = Domaene dieses Servers.");
            }
            Ok(w)
        }
        "login.server" => {
            if laenge > 255
                || (laenge > 0 && !util::is_match(&w, "^[A-Za-z0-9]([A-Za-z0-9.-]*[A-Za-z0-9])?$"))
            {
                bail!("Der Domaenencontroller ist ungueltig. Erlaubt ist ein Rechnername oder eine IP-Adresse, leer = automatisch.");
            }
            Ok(w)
        }
        "login.verbindung" => {
            if w != "signiert" && w != "ldaps" {
                bail!("Die Verbindung muss \"signiert\" oder \"ldaps\" sein.");
            }
            Ok(w)
        }
        "login.gruppen" => zeilen_liste(&util::s(wert), 4000),
        "login.leerlauf_minuten" => zahl_bereich("Abmelden nach Leerlauf (Minuten)", &w, 5, 1440),
        "login.max_stunden" => zahl_bereich("Hoechstdauer einer Anmeldung (Stunden)", &w, 1, 168),
        "login.nur_https" => Ok(bool01(wert)),
        "login.zertifikat_pruefen" => Ok(bool01(wert)),
        "smtp.host" => {
            if laenge > 255 || util::is_match(&w, r"\s") {
                bail!("Der SMTP-Server ist ungueltig.");
            }
            Ok(w)
        }
        "smtp.port" => zahl_bereich("SMTP-Port", &w, 1, 65535),
        "smtp.verschluesselung" => {
            if w != "keine" && w != "starttls" && w != "ssl" {
                bail!("Die Verschluesselung muss \"keine\", \"starttls\" oder \"ssl\" sein.");
            }
            Ok(w)
        }
        "smtp.benutzer" => {
            if laenge > 255 || hat_zeilenumbruch {
                bail!("Der SMTP-Benutzer ist ungueltig.");
            }
            Ok(w)
        }
        "smtp.windows_konto" => Ok(bool01(wert)),
        "smtp.absender" => {
            if laenge > 0 && !util::mailadresse_ok(&w) {
                bail!("Die Absenderadresse ist ungueltig.");
            }
            Ok(w)
        }
        "smtp.absender_name" => {
            if laenge > 100 || hat_zeilenumbruch {
                bail!("Der Absendername ist ungueltig (hoechstens 100 Zeichen).");
            }
            Ok(w)
        }
        "smtp.helo" => {
            // HELO/EHLO-Name: Rechnername, voller Name (FQDN) oder IP-Adresse in eckigen Klammern. Leer = Name dieses Computers.
            if laenge > 0
                && (laenge > 255
                    || (!util::is_match(&w, "^[A-Za-z0-9]([A-Za-z0-9._-]*[A-Za-z0-9])?$")
                        && !util::is_match(&w, r"^\[[0-9A-Fa-f:.]+\]$")))
            {
                bail!("Der HELO-Name ist ungueltig. Erlaubt sind Buchstaben ohne Umlaute, Ziffern, Punkt, Bindestrich und Unterstrich (z. B. drucker.example.org) oder eine IP-Adresse in eckigen Klammern.");
            }
            Ok(w)
        }
        "smtp.timeout_sekunden" => zahl_bereich("SMTP-Zeitlimit (Sekunden)", &w, 5, 300),
        "smtp.web_url" => {
            if laenge > 0 && (laenge > 300 || !util::is_match(&w, r"^https?://\S+$")) {
                bail!("Die Adresse des Dashboards muss mit http:// oder https:// beginnen.");
            }
            Ok(w)
        }
        "allgemein.log_tage" => {
            zahl_bereich("Protokolle aufbewahren (Tage, 0 = unbegrenzt)", &w, 0, 3650)
        }
        "abfrage.aktiv" => Ok(bool01(wert)),
        "abfrage.intervall_minuten" => zahl_bereich("Abfrageintervall (Minuten)", &w, 1, 1440),
        "abfrage.parallel" => zahl_bereich("Parallele Abfragen", &w, 1, 32),
        "abfrage.zeitlimit_sekunden" => {
            zahl_bereich("Zeitlimit je Geraet (Sekunden)", &w, 30, 3600)
        }
        "abfrage.erreichbarkeit" => Ok(bool01(wert)),
        "abfrage.erreichbarkeit_ms" => {
            zahl_bereich("Wartezeit der Erreichbarkeitspruefung (ms)", &w, 200, 10000)
        }
        "abfrage.snmp_community" => {
            if !(1..=100).contains(&laenge) || hat_zeilenumbruch {
                bail!("Die Standard-Community muss 1 bis 100 Zeichen lang sein.");
            }
            Ok(w)
        }
        "abfrage.snmp_version" => {
            if w != "1" && w != "2c" {
                bail!("Die SNMP-Version muss 1 oder 2c sein.");
            }
            Ok(w)
        }
        "observium.proxy" => {
            // Proxy fuer den Abruf von mibs.observium.org: leer = Systemeinstellung, "direkt" = ohne Proxy, sonst http://Rechner:Port
            if w.eq_ignore_ascii_case("direkt") {
                return Ok("direkt".into());
            }
            if laenge > 0
                && (laenge > 200 || !util::is_match(&w, r"^https?://[^\s/@]+(:\d{1,5})?/?$"))
            {
                bail!("Der Proxy muss leer sein, \"direkt\" lauten oder eine Adresse wie http://proxy.example.org:3128 sein.");
            }
            Ok(w)
        }
        "druckserver.aktiv" => Ok(bool01(wert)),
        "druckserver.intervall_sekunden" => zahl_bereich("Abrufintervall (Sekunden)", &w, 10, 3600),
        "druckserver.aufbewahrung_tage" => zahl_bereich(
            "Druckauftraege aufbewahren (Tage, 0 = unbegrenzt)",
            &w,
            0,
            3650,
        ),
        "druckserver.dokumentnamen" => Ok(bool01(wert)),
        "druckserver.ad_abgleich" => Ok(bool01(wert)),
        "druckserver.ad_tage" => {
            zahl_bereich("Active-Directory-Daten erneuern nach (Tage)", &w, 1, 365)
        }
        "druckserver.ausschluss" => {
            // Kontonamen (mit * und ? als Platzhalter), die nicht erfasst werden, z. B. Dienstkonten
            let liste = zeilen_liste(&util::s(wert), 2000)?;
            for m in liste.split('\n') {
                if m.is_empty() {
                    continue;
                }
                if m.chars().count() > 100 {
                    bail!(
                        "Der Ausschluss \"{}...\" ist zu lang (hoechstens 100 Zeichen).",
                        m.chars().take(20).collect::<String>()
                    );
                }
                if util::like("x", m).is_err() {
                    bail!("Der Ausschluss \"{}\" ist kein gueltiges Muster (eckige Klammern bitte paarweise verwenden).", m);
                }
            }
            Ok(liste)
        }
        "druckbereinigung.aktiv" => Ok(bool01(wert)),
        "druckbereinigung.intervall_sekunden" => {
            zahl_bereich("Pruefintervall (Sekunden)", &w, 10, 3600)
        }
        "druckbereinigung.fehler_sekunden" => frist_oder_aus(
            "Auftraege mit Fehler entfernen nach (Sekunden, 0 = aus)",
            &w,
            5,
            86_400,
        ),
        "druckbereinigung.alter_sekunden" => frist_oder_aus(
            "Auftraege entfernen nach (Sekunden, 0 = aus)",
            &w,
            60,
            2_592_000,
        ),
        "druckbereinigung.haengend_sekunden" => frist_oder_aus(
            "Spooler zuruecksetzen nach (Sekunden, 0 = aus)",
            &w,
            600,
            2_592_000,
        ),
        _ => bail!("Unbekannte Einstellung: {}", schluessel),
    }
}

/// Werte aus der Oberflaeche (Objekt aus JSON) pruefen. Ergebnis: geordnete Liste der gueltigen, bereinigten Werte.
pub fn test_eingabe(werte: Option<&Map<String, V>>) -> R<Map<String, V>> {
    let mut res = Map::new();
    let werte = match werte {
        Some(w) => w,
        None => return Ok(res),
    };
    for (k, v) in werte {
        let lk = k.to_lowercase();
        if lk == "smtp.passwort" || lk.starts_with("intern.") {
            continue;
        }
        res.insert(k.clone(), V::String(test_wert(k, v)?));
    }
    let aktuell = alle()?;
    let mut warn = util::l_def(
        &V::String(
            aktuell
                .get("allgemein.toner_warn")
                .cloned()
                .unwrap_or_default(),
        ),
        20,
    );
    let mut krit = util::l_def(
        &V::String(
            aktuell
                .get("allgemein.toner_kritisch")
                .cloned()
                .unwrap_or_default(),
        ),
        10,
    );
    if res.has("allgemein.toner_warn") {
        warn = res.l("allgemein.toner_warn");
    }
    if res.has("allgemein.toner_kritisch") {
        krit = res.l("allgemein.toner_kritisch");
    }
    if krit > warn {
        bail!("Die kritische Toner-Schwelle darf nicht ueber der Warnschwelle liegen.");
    }
    // SMTP mit Benutzer und Kennwort nur ueber eine verschluesselte Verbindung: sonst ginge das Kennwort im Klartext ueber das Netz
    if res.has("smtp.benutzer") || res.has("smtp.verschluesselung") {
        let wert = |k: &str| {
            if res.has(k) {
                res.s(k)
            } else {
                aktuell.get(k).cloned().unwrap_or_default()
            }
        };
        if !wert("smtp.benutzer").is_empty() && wert("smtp.verschluesselung") == "keine" {
            bail!("Mit Benutzer und Kennwort muss die Verbindung zum SMTP-Server verschluesselt sein (STARTTLS oder SSL/TLS). Sonst wird das Kennwort im Klartext uebertragen.");
        }
    }
    Ok(res)
}

// ---------------------------- Standorte (Orte, an denen Geraete stehen) ----------------------------
// Anker ist die Standortnummer (1 bis 20 Zeichen). Der Name darf sich aendern, die Zuordnung der Geraete bleibt bestehen.

pub fn test_standort_nr(nummer: &str) -> bool {
    let n = nummer.chars().count();
    (1..=20).contains(&n)
        && nummer
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
        && nummer
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

pub fn test_standortname(name: &str) -> R<String> {
    let n = name.trim().to_string();
    if n.is_empty() {
        bail!("Bitte einen Standortnamen eingeben.");
    }
    if n.chars().count() > 200 {
        bail!("Der Standortname darf hoechstens 200 Zeichen lang sein.");
    }
    if util::is_match(&n, "[\r\n\t]") {
        bail!("Der Standortname darf keine Zeilenumbrueche oder Tabulatoren enthalten.");
    }
    Ok(n)
}

/// Alle Standorte mit der Anzahl der zugeordneten Geraete.
pub fn standorte_liste() -> R<Vec<V>> {
    let rows = db::rows0("SELECT s.standort_nr, s.name, (SELECT COUNT(*) FROM stat_geraet_quelle q WHERE q.standort_nr = s.standort_nr) FROM stat_standort s ORDER BY s.name, s.standort_nr")?;
    Ok(rows.iter().map(|r| serde_json::json!({"nummer": util::s(&r[0]), "name": util::s(&r[1]), "geraete": util::i(&r[2])})).collect())
}

/// Standort anlegen (neu = true) oder umbenennen. Die Standortnummer selbst kann nicht geaendert werden.
pub fn save_standort(b: &Map<String, V>, von: &str) -> R<String> {
    let nr = b.s("nummer").trim().to_string();
    if !test_standort_nr(&nr) {
        bail!("Die Standortnummer ist ungueltig (1 bis 20 Zeichen: Buchstaben, Ziffern, Punkt, Bindestrich, Unterstrich).");
    }
    let name = test_standortname(&b.s("name"))?;
    let neu = b.has("neu") && util::b(b.g("neu"));
    let vorhanden = db::scalar_l(
        "SELECT COUNT(*) FROM stat_standort WHERE standort_nr = @n",
        &prm! {"n" => nr.clone()},
    )?;
    if neu {
        if vorhanden > 0 {
            bail!("Die Standortnummer {} ist schon vorhanden.", nr);
        }
        db::exec(
            "INSERT INTO stat_standort (standort_nr, name, geaendert_von) VALUES (@n, @m, @v)",
            &prm! {"n" => nr.clone(), "m" => name, "v" => von},
        )?;
    } else {
        if vorhanden == 0 {
            bail!("Der Standort wurde nicht gefunden.");
        }
        db::exec(
            "UPDATE stat_standort SET name = @m, geaendert_von = @v WHERE standort_nr = @n",
            &prm! {"n" => nr.clone(), "m" => name, "v" => von},
        )?;
    }
    cache::clear();
    Ok(nr)
}

/// Standort loeschen, nur wenn kein Geraet mehr zugeordnet ist.
pub fn remove_standort(nummer: &str) -> R<()> {
    if !test_standort_nr(nummer) {
        bail!("Die Standortnummer ist ungueltig.");
    }
    let n = db::scalar_l(
        "SELECT COUNT(*) FROM stat_geraet_quelle WHERE standort_nr = @n",
        &prm! {"n" => nummer},
    )?;
    if n > 0 {
        bail!("Der Standort wird noch von {} Geraet(en) verwendet. Bitte zuerst diese Geraete einem anderen Standort zuordnen.", n);
    }
    db::exec(
        "DELETE FROM stat_standort WHERE standort_nr = @n",
        &prm! {"n" => nummer},
    )?;
    cache::clear();
    Ok(())
}

/// Liste importieren: ein Standort je Zeile, "Standortnummer;Name" (auch Tabulator oder Leerzeichen als Trenner).
/// Vorhandene Standortnummern bekommen den neuen Namen.
pub fn import_standorte(text: &str, von: &str) -> R<V> {
    if text.chars().count() > 400_000 {
        bail!("Die Liste ist zu gross.");
    }
    let (mut neu, mut geaendert, mut gleich) = (0, 0, 0);
    let mut fehler: Vec<V> = Vec::new();
    let mut gesehen: HashMap<String, usize> = HashMap::new();
    let zeile_rx = util::rx(r"^([A-Za-z0-9][A-Za-z0-9._-]{0,19})[\s;,]+(.+)$");
    let mut nr = 0;
    for zeile in util::zeilen(text) {
        nr += 1;
        let t = zeile.trim().to_string();
        if t.is_empty() || t.starts_with('#') || util::is_match(&t, r"^standortnummer\b") {
            continue;
        }
        let (num, name) = match zeile_rx.captures(&t) {
            Some(m) => (
                m[1].to_string(),
                m[2].trim().trim_matches('"').trim().to_string(),
            ),
            None => {
                fehler.push(V::String(format!(
                    "Zeile {}: Erwartet wird 'Standortnummer;Name' mit einer gueltigen Standortnummer (1 bis 20 Zeichen: Buchstaben, Ziffern, Punkt, Bindestrich, Unterstrich).",
                    nr
                )));
                continue;
            }
        };
        if let Some(z) = gesehen.get(&num) {
            fehler.push(V::String(format!(
                "Zeile {}: Die Standortnummer {} steht schon in Zeile {}.",
                nr, num, z
            )));
            continue;
        }
        gesehen.insert(num.clone(), nr);
        let res: R<()> = (|| {
            let name = test_standortname(&name)?;
            let alt = db::scalar(
                "SELECT name FROM stat_standort WHERE standort_nr = @n",
                &prm! {"n" => num.clone()},
            )?;
            if alt.is_null() {
                db::exec("INSERT INTO stat_standort (standort_nr, name, geaendert_von) VALUES (@n, @m, @v)", &prm! {"n" => num.clone(), "m" => name, "v" => von})?;
                neu += 1;
            } else if util::s(&alt) == name {
                gleich += 1;
            } else {
                db::exec(
                    "UPDATE stat_standort SET name = @m, geaendert_von = @v WHERE standort_nr = @n",
                    &prm! {"n" => num.clone(), "m" => name, "v" => von},
                )?;
                geaendert += 1;
            }
            Ok(())
        })();
        if let Err(e) = res {
            fehler.push(V::String(format!("Zeile {}: {}", nr, e.msg)));
        }
    }
    cache::clear();
    Ok(
        serde_json::json!({"neu": neu, "geaendert": geaendert, "unveraendert": gleich, "fehler": fehler}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standortnummern() {
        assert!(test_standort_nr("123456"));
        assert!(test_standort_nr("Nord-1"));
        assert!(test_standort_nr("a.b_c-9"));
        assert!(test_standort_nr(&"x".repeat(20)));
        assert!(!test_standort_nr(""));
        assert!(!test_standort_nr(&"x".repeat(21)));
        assert!(!test_standort_nr("-1"));
        assert!(!test_standort_nr("a b"));
        assert!(!test_standort_nr("a/b"));
        assert!(!test_standort_nr("__leer__"));
    }

    #[test]
    fn anweisungen_trennen() {
        let l = sql_anweisungen("-- Kommentar; mit Strichpunkt\nCREATE TABLE a (x int); /* x; y */ INSERT INTO a VALUES ('a;b'); CREATE FUNCTION f() RETURNS int AS $$ SELECT 1; SELECT 2; $$ LANGUAGE sql;");
        assert_eq!(l.len(), 3, "{:?}", l);
        assert!(l[1].contains("'a;b'"));
        assert!(l[2].contains("SELECT 2;"));
    }

    #[test]
    fn einstellungen_pruefen() {
        assert_eq!(
            test_wert("allgemein.toner_warn", &V::String("20".into())).unwrap(),
            "20"
        );
        assert!(test_wert("allgemein.toner_warn", &V::String("0".into())).is_err());
        assert!(test_wert("gibtesnicht", &V::Null).is_err());
        assert_eq!(test_wert("login.nur_https", &V::Bool(true)).unwrap(), "1");
    }

    #[test]
    fn druckbereinigung_pruefen() {
        let t = |k: &str, w: &str| test_wert(k, &V::String(w.into()));
        assert_eq!(t("druckbereinigung.aktiv", "1").unwrap(), "1");
        assert_eq!(
            t("druckbereinigung.intervall_sekunden", "60").unwrap(),
            "60"
        );
        assert!(t("druckbereinigung.intervall_sekunden", "5").is_err());
        assert!(t("druckbereinigung.intervall_sekunden", "0").is_err());
        // Fristen: 0 = aus, sonst nur sinnvolle Werte
        for k in [
            "druckbereinigung.fehler_sekunden",
            "druckbereinigung.alter_sekunden",
            "druckbereinigung.haengend_sekunden",
        ] {
            assert_eq!(t(k, "0").unwrap(), "0", "{}", k);
            assert!(t(k, "1").is_err(), "{}", k);
            assert!(t(k, "-5").is_err(), "{}", k);
            assert!(t(k, "abc").is_err(), "{}", k);
            assert!(t(k, "99999999").is_err(), "{}", k);
        }
        assert_eq!(t("druckbereinigung.fehler_sekunden", "30").unwrap(), "30");
        assert!(t("druckbereinigung.fehler_sekunden", "4").is_err());
        assert_eq!(
            t("druckbereinigung.alter_sekunden", " 3600 ").unwrap(),
            "3600"
        );
        assert!(t("druckbereinigung.alter_sekunden", "59").is_err());
        assert_eq!(
            t("druckbereinigung.haengend_sekunden", "7200").unwrap(),
            "7200"
        );
        assert!(t("druckbereinigung.haengend_sekunden", "599").is_err());
    }
}
