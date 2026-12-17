//! SNMP-Profile aus dem Observium MIB Browser (https://mibs.observium.org) erzeugen.
//!
//! Ablauf:
//!   1. Die MIB-Liste (/all) oder eine MIB-Seite (/mib/<Name>/) von mibs.observium.org holen. Alternativ den Text der
//!      MIB-Seite verwenden, den der Benutzer eingefuegt hat (wenn der Server keinen Zugriff auf das Internet hat).
//!   2. Die Objekte (Name, Syntax, OID) aus der Seite lesen.
//!   3. Tabellen, Spalten und Einzelwerte erkennen und fuer jedes Objekt eine Rolle vorschlagen
//!      (Seriennummer, Modell, Name, Standort, Zaehler, Verbrauchsmaterial).
//!   4. Aus den (vom Benutzer bestaetigten) Rollen ein Profil als JSON bauen. Das Profil wird mit
//!      abfrage::test_profil_definition geprueft und dann im Profil-Editor geoeffnet oder gespeichert.
//!
//! Die Seiten werden nur gelesen; es wird nichts auf dem Geraet oder bei Observium veraendert.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::abfrage;
use crate::snmp::{as_list, pw};
use crate::util::{self, Jx};
use crate::{bail, db, einst, json, prm, Map, R, V};

const HOST: &str = "mibs.observium.org";
const ZUGRIFF_WORTE: &str = "^(read-?only|read-?write|read-?create|write-?only|not-?accessible|accessible-for-notify|current|deprecated|obsolete|mandatory|optional)$";

#[derive(Clone)]
struct MibObjekt {
    name: String,
    syntax: String,
    oid: String,
    spalte: bool,
}

#[derive(Clone)]
struct MibListeneintrag {
    name: String,
    hersteller: String,
    text: String,
}

struct MibZeile {
    name: String,
    syn_vor: String,
    syn_nach: String,
    oid: String,
    spalte: bool,
}

struct ListeCache {
    zeit: Option<Instant>,
    liste: Option<Vec<MibListeneintrag>>,
}

static CACHE: Mutex<ListeCache> = Mutex::new(ListeCache {
    zeit: None,
    liste: None,
});

// ---------------------------- Hilfsfunktionen ----------------------------
/// Wie in .NET: IgnoreCase und Singleline
fn new_regex(muster: &str) -> regex::Regex {
    util::rx_opt(&format!("(?s){}", muster), true)
}

fn m(text: &str, muster: &str) -> bool {
    util::is_match(text, muster)
}

fn html_decode(t: &str) -> String {
    let mut out = String::with_capacity(t.len());
    let mut rest = t;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match rest.find(';').filter(|&j| j <= 10) {
            Some(j) => {
                let name = &rest[1..j];
                let ersatz: Option<String> = match name {
                    "amp" => Some("&".into()),
                    "lt" => Some("<".into()),
                    "gt" => Some(">".into()),
                    "quot" => Some("\"".into()),
                    "apos" => Some("'".into()),
                    "nbsp" => Some("\u{a0}".into()),
                    n if n.starts_with("#x") || n.starts_with("#X") => {
                        u32::from_str_radix(&n[2..], 16)
                            .ok()
                            .and_then(char::from_u32)
                            .map(|c| c.to_string())
                    }
                    n if n.starts_with('#') => n[1..]
                        .parse::<u32>()
                        .ok()
                        .and_then(char::from_u32)
                        .map(|c| c.to_string()),
                    _ => None,
                };
                match ersatz {
                    Some(e) => {
                        out.push_str(&e);
                        rest = &rest[j + 1..];
                    }
                    None => {
                        out.push('&');
                        rest = &rest[1..];
                    }
                }
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn skripte_entfernen(html: &str) -> String {
    let t = new_regex(r"<script\b.*?</script\s*>")
        .replace_all(html, " ")
        .into_owned();
    new_regex(r"<style\b.*?</style\s*>")
        .replace_all(&t, " ")
        .into_owned()
}

/// HTML in einfachen Text umwandeln (Tags entfernen, Entitaeten aufloesen, Leerraum zusammenfassen)
fn plain(html: &str) -> String {
    if html.is_empty() {
        return String::new();
    }
    let t = skripte_entfernen(html);
    let t = util::rx_opt("<[^>]*>", true)
        .replace_all(&t, " ")
        .into_owned();
    let t = html_decode(&t);
    util::rx_opt(r"\s+", true)
        .replace_all(&t, " ")
        .trim()
        .to_string()
}

/// HTML in Zeilentext umwandeln: Tabellenzellen werden durch " | " getrennt, Zeilenenden bleiben erhalten
fn zeilentext(html: &str) -> String {
    let t = skripte_entfernen(html);
    let t = util::rx_opt(r"</t[dh]\s*>", true)
        .replace_all(&t, " | ")
        .into_owned();
    let t = util::rx_opt(
        r"<br\s*/?>|</(tr|li|div|p|h[1-6]|table|ul|ol|section)\s*>",
        true,
    )
    .replace_all(&t, "\n")
    .into_owned();
    let t = util::rx_opt("<[^>]*>", true)
        .replace_all(&t, " ")
        .into_owned();
    html_decode(&t)
}

fn eltern_oid(oid: &str) -> String {
    match oid.rfind('.') {
        Some(i) => oid[..i].to_string(),
        None => String::new(),
    }
}

fn letzter_bogen(oid: &str) -> i64 {
    oid.rfind('.')
        .and_then(|i| oid[i + 1..].parse::<i64>().ok())
        .unwrap_or(0)
}

// ---------------------------- Abruf ----------------------------
/// Eine Seite von mibs.observium.org lesen. Erlaubt sind nur /all und /mib/<Name>/ (kein freies Ziel).
fn seite(pfad: &str) -> R<String> {
    const MAX_BYTES: u64 = 30_000_000;
    if !m(pfad, "^/(all|mib/[A-Za-z0-9][A-Za-z0-9._-]{0,99}/)$") {
        bail!("Ungueltiger Pfad fuer den Abruf bei Observium.");
    }
    let mut url = format!("https://{}{}", HOST, pfad);
    let proxy = einst::get("observium.proxy").trim().to_string();

    let mut cfg = ureq::Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent(format!(
            "PrintStat-Server/{} (SNMP-Profil-Import)",
            crate::info::VERSION
        ));
    if util::gleich(&proxy, "direkt") {
        cfg = cfg.proxy(None);
    } else if !proxy.is_empty() {
        if !m(&proxy, r"^https?://[^\s/@]+(:\d{1,5})?/?$") {
            bail!("Der Proxy ist ungueltig (Einstellungen > Abfrage > Observium).");
        }
        let p = ureq::Proxy::new(&proxy).map_err(|e| {
            crate::Err::user(format!(
                "Der Proxy ist ungueltig (Einstellungen > Abfrage > Observium): {}",
                e
            ))
        })?;
        cfg = cfg.proxy(Some(p));
    }
    let agent = ureq::Agent::new_with_config(cfg.build());

    for _ in 0..6 {
        let mut resp = agent.get(&url).header("Accept", "text/html,application/xhtml+xml").call().map_err(|e| {
            crate::Err::user(format!("Observium ist vom Server aus nicht erreichbar ({}). Der Server braucht Zugriff auf https://{}; ggf. einen Proxy eintragen (Einstellungen > Abfrage) oder den Text der MIB-Seite einfuegen.", e, HOST))
        })?;
        let code = resp.status().as_u16();
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            let loc = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let neu = if loc.starts_with('/') {
                format!("https://{}{}", HOST, loc)
            } else {
                loc
            };
            // Nur Weiterleitungen innerhalb von Observium
            let host_ok = neu
                .strip_prefix("https://")
                .map(|r| r.split('/').next().unwrap_or(""))
                .map(|h| util::gleich(h, HOST))
                .unwrap_or(false);
            if !host_ok {
                bail!("Observium hat auf eine andere Adresse umgeleitet. Der Abruf wurde abgebrochen.");
            }
            url = neu;
            continue;
        }
        if code == 404 {
            bail!(
                "Diese Seite gibt es bei Observium nicht (404). Bitte den Namen der MIB pruefen."
            );
        }
        if code == 407 {
            bail!("Der Proxy verlangt eine Anmeldung (407). Einstellungen > Abfrage > Observium: anderen Proxy eintragen oder \"direkt\" waehlen.");
        }
        if code >= 400 {
            bail!("Observium antwortet mit HTTP {}.", code);
        }
        let bytes = resp
            .body_mut()
            .with_config()
            .limit(MAX_BYTES)
            .read_to_vec()
            .map_err(|e| {
                let t = e.to_string();
                if t.to_lowercase().contains("limit") {
                    crate::Err::user("Die Antwort von Observium ist zu gross.")
                } else {
                    crate::Err::user(format!("Die Antwort von Observium ist nicht lesbar: {}", t))
                }
            })?;
        return Ok(String::from_utf8_lossy(&bytes).into_owned());
    }
    bail!("Observium hat zu oft weitergeleitet. Der Abruf wurde abgebrochen.");
}

// ---------------------------- MIB-Liste (/all) ----------------------------
/// Liste der MIBs lesen. Ergebnis: Eintraege mit Name, Hersteller und Kurztext
fn liste_lesen(html: &str) -> Vec<MibListeneintrag> {
    let mut l: Vec<MibListeneintrag> = Vec::new();
    let mut gesehen: HashSet<String> = HashSet::new();
    let mut hersteller = String::new();
    let rx = new_regex(
        r#"<h[1-6]\b[^>]*>(?P<h>.*?)</h[1-6]\s*>|<a\s[^>]*?href\s*=\s*["'][^"']*?/mib/(?P<m>[A-Za-z0-9][A-Za-z0-9._-]*)/?["'][^>]*>(?P<t>.*?)</a\s*>"#,
    );
    let treffer: Vec<regex::Captures> = rx.captures_iter(html).collect();
    for (i, c) in treffer.iter().enumerate() {
        if let Some(mm) = c.name("m") {
            let name = mm.as_str().to_string();
            if !gesehen.insert(name.to_lowercase()) {
                continue;
            }
            let g0 = c.get(0).unwrap();
            let ende = g0.end();
            let bis = if i + 1 < treffer.len() {
                treffer[i + 1].get(0).unwrap().start()
            } else {
                html.len()
            };
            let mut laenge = bis.saturating_sub(ende).min(600);
            // an einer Zeichengrenze schneiden
            while laenge > 0 && !html.is_char_boundary(ende + laenge) {
                laenge -= 1;
            }
            let mut rest = if laenge > 0 {
                plain(&html[ende..ende + laenge])
            } else {
                String::new()
            };
            if rest.chars().count() > 140 {
                rest = rest.chars().take(140).collect();
            }
            l.push(MibListeneintrag {
                name,
                hersteller: hersteller.clone(),
                text: rest,
            });
        } else {
            let h = plain(c.name("h").map(|x| x.as_str()).unwrap_or(""));
            let h = util::rx_opt(r"\s*\(\d+\)\s*$", true)
                .replace(&h, "")
                .trim()
                .to_string();
            if !h.is_empty() && !util::gleich(&h, "All MIBs") {
                hersteller = h;
            }
        }
    }
    l
}

/// Liste der MIBs (6 Stunden im Speicher gehalten, damit nicht jede Suche die grosse Seite holt)
fn hole_liste() -> R<Vec<MibListeneintrag>> {
    {
        let c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let (Some(l), Some(z)) = (&c.liste, c.zeit) {
            if z.elapsed() < Duration::from_secs(6 * 3600) {
                return Ok(l.clone());
            }
        }
    }
    let html = seite("/all")?;
    let neu = liste_lesen(&html);
    if neu.is_empty() {
        bail!("Die MIB-Liste von Observium konnte nicht gelesen werden (Aufbau der Seite unbekannt). Den MIB-Namen bitte direkt eingeben.");
    }
    let mut c = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    c.liste = Some(neu.clone());
    c.zeit = Some(Instant::now());
    Ok(neu)
}

/// In der MIB-Liste suchen (Name, Hersteller, Kurztext). Alle Suchbegriffe muessen vorkommen.
pub fn suche_mibs(suche: &str, max: usize) -> R<V> {
    let teile: Vec<String> = util::teile(suche.trim().to_lowercase().as_str(), r"\s+")
        .into_iter()
        .filter(|t| !t.is_empty())
        .collect();
    if teile.is_empty() {
        return Ok(json!([]));
    }
    let alle = hole_liste()?;
    let mut gefunden: Vec<(i32, MibListeneintrag)> = Vec::new();
    for e in alle {
        let n = e.name.to_lowercase();
        let heu = format!(
            "{} {} {}",
            n,
            e.hersteller.to_lowercase(),
            e.text.to_lowercase()
        );
        if !teile.iter().all(|t| heu.contains(t)) {
            continue;
        }
        let punkt = if n.starts_with(&teile[0]) {
            0
        } else if n.contains(&teile[0]) {
            1
        } else {
            2
        };
        gefunden.push((punkt, e));
    }
    gefunden.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| util::vergleich(&a.1.name, &b.1.name))
    });
    Ok(V::Array(
        gefunden
            .into_iter()
            .take(max)
            .map(|(_, e)| json!({"name": e.name, "hersteller": e.hersteller, "text": e.text}))
            .collect(),
    ))
}

/// MIB-Name aus der Eingabe: Name oder Adresse einer MIB-Seite
fn mib_name(eingabe: &str) -> R<String> {
    let t = eingabe.trim();
    if t.is_empty() {
        bail!("Bitte den Namen einer MIB oder die Adresse der MIB-Seite angeben.");
    }
    let mut name = t.to_string();
    if m(t, "^https?://") {
        match util::rx(r"^https?://mibs\.observium\.org/(?:mib|object)/([A-Za-z0-9][A-Za-z0-9._-]{0,99})(?:[/?#]|$)").captures(t) {
            Some(c) => name = c[1].to_string(),
            None => bail!("Die Adresse muss auf eine MIB-Seite von mibs.observium.org zeigen (Beispiel: https://mibs.observium.org/mib/Printer-MIB/)."),
        }
    }
    if !m(&name, "^[A-Za-z0-9][A-Za-z0-9._-]{0,99}$") {
        bail!("Der MIB-Name darf nur Buchstaben, Ziffern, Punkt, Unterstrich und Minus enthalten.");
    }
    Ok(name)
}

// ---------------------------- MIB-Seite lesen ----------------------------
fn strich_syntax(s: &str) -> bool {
    util::rx_opt("^[-\u{2012}-\u{2015}]+$", false).is_match(s)
}

fn add_objekt(
    l: &mut Vec<MibObjekt>,
    index: &mut HashMap<String, usize>,
    name: &str,
    syntax: &str,
    oid: &str,
    spalte: bool,
) {
    let o = oid.trim().trim_matches('.').to_string();
    if !m(name, "^[A-Za-z][A-Za-z0-9_-]{0,99}$") {
        return;
    }
    if !m(&o, r"^\d+(\.\d+){2,}$") {
        return;
    }
    let mut syn = syntax.trim().to_string();
    if strich_syntax(&syn) {
        syn.clear();
    }
    if syn.chars().count() > 120 {
        syn = syn.chars().take(120).collect();
    }
    if let Some(&i) = index.get(&o.to_lowercase()) {
        let alt = &mut l[i];
        if alt.syntax.is_empty() && !syn.is_empty() {
            alt.syntax = syn;
            alt.name = name.to_string();
        }
        if spalte {
            alt.spalte = true;
        }
        return;
    }
    index.insert(o.to_lowercase(), l.len());
    l.push(MibObjekt {
        name: name.to_string(),
        syntax: syn,
        oid: o,
        spalte,
    });
}

/// Objekte (Name, Syntax, OID) aus dem HTML einer MIB-Seite oder aus eingefuegtem Text lesen.
fn objekte_lesen(inhalt: &str) -> Vec<MibObjekt> {
    let mut l: Vec<MibObjekt> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();

    if m(inhalt, r"<tr[\s>]") {
        let rx_tr = new_regex(r"<tr\b[^>]*>(.*?)</tr\s*>");
        let rx_td = new_regex(r"<t[dh]\b[^>]*>(.*?)</t[dh]\s*>");
        let rx_link = new_regex(r#"/object/[^/"'\s?#]+/([A-Za-z][A-Za-z0-9_-]*)"#);
        let mut zeilen_liste: Vec<MibZeile> = Vec::new();
        let mut mit_syntax_vor_oid = 0;
        for zeile_m in rx_tr.captures_iter(inhalt) {
            let zeile = &zeile_m[1];
            let zellen: Vec<String> = rx_td.captures_iter(zeile).map(|td| plain(&td[1])).collect();
            let oid_idx = match zellen.iter().position(|z| m(z, r"^\.?\d+(\.\d+){2,}$")) {
                Some(i) => i,
                None => continue,
            };
            let mut name = String::new();
            let mut name_idx: Option<usize> = None;
            if let Some(lm) = rx_link.captures(zeile) {
                name = lm[1].to_string();
                name_idx = zellen
                    .iter()
                    .enumerate()
                    .position(|(i, z)| i != oid_idx && z.contains(&name));
            } else {
                for (i, z) in zellen.iter().enumerate() {
                    if i != oid_idx && m(z, "^[A-Za-z][A-Za-z0-9_-]*$") {
                        name = z.clone();
                        name_idx = Some(i);
                        break;
                    }
                }
            }
            if name.is_empty() {
                continue;
            }
            // Syntax: Zelle zwischen Name und OID; ersatzweise (wenn die Seite die Syntax hinter der OID zeigt) die erste Zelle danach
            let mut syn_vor = String::new();
            let mut syn_nach = String::new();
            let mut von_idx = 0;
            if let Some(ni) = name_idx {
                if ni < oid_idx {
                    von_idx = ni + 1;
                }
            }
            for z in &zellen[von_idx.min(oid_idx)..oid_idx] {
                if z.is_empty() || z.chars().count() > 80 || m(z, ZUGRIFF_WORTE) {
                    continue;
                }
                syn_vor = z.clone();
                break;
            }
            for z in &zellen[oid_idx + 1..] {
                if !z.is_empty()
                    && z.chars().count() <= 40
                    && m(z, "^[A-Za-z][A-Za-z0-9 ._()-]*$")
                    && !m(z, ZUGRIFF_WORTE)
                {
                    syn_nach = z.clone();
                    break;
                }
            }
            if !syn_vor.is_empty() && !strich_syntax(&syn_vor) {
                mit_syntax_vor_oid += 1;
            }
            zeilen_liste.push(MibZeile {
                name,
                syn_vor,
                syn_nach,
                oid: zellen[oid_idx].clone(),
                spalte: m(zeile, "edit-table-delete-column"),
            });
        }
        for r in &zeilen_liste {
            let syntax = if mit_syntax_vor_oid == 0 {
                &r.syn_nach
            } else {
                &r.syn_vor
            };
            add_objekt(&mut l, &mut index, &r.name, syntax, &r.oid, r.spalte);
        }
    }
    if !l.is_empty() {
        return l;
    }

    // Kein Tabellen-HTML (oder nichts gefunden): als Text lesen, eine Zeile je Objekt
    let mut text = inhalt.to_string();
    if m(&text, "<[a-zA-Z/]") {
        text = zeilentext(&text);
    }
    for z0 in text.lines() {
        let z = z0.trim();
        if z.chars().count() < 8 || z.chars().count() > 600 {
            continue;
        }
        let mut tok: Vec<String> = util::teile(z, r"\s*\|\s*|\t+|\s{2,}")
            .iter()
            .map(|x| x.trim().to_string())
            .filter(|x| !x.is_empty())
            .collect();
        let mut oid_idx = tok.iter().position(|t| m(t, r"^\.?\d+(\.\d+){2,}$"));
        if oid_idx.is_none() {
            tok = util::teile(z, r"\s+")
                .into_iter()
                .filter(|x| !x.is_empty())
                .collect();
            oid_idx = tok.iter().position(|t| m(t, r"^\.?\d+(\.\d+){2,}$"));
        }
        let oid_idx = match oid_idx {
            Some(i) if i >= 1 => i,
            _ => continue,
        };
        let name = tok[0].clone();
        let syn = tok[1..oid_idx].join(" ");
        add_objekt(&mut l, &mut index, &name, &syn, &tok[oid_idx], false);
    }
    l
}

// ---------------------------- Erkennung von Tabellen und Rollen ----------------------------
fn syntax_art(syntax: &str) -> &'static str {
    let s = syntax.trim();
    if m(
        s,
        r"^(Counter|Counter32|Counter64|ZeroBasedCounter32|ZeroBasedCounter64|CounterBasedGauge64)\b",
    ) {
        return "zaehler";
    }
    if m(s, "(DisplayString|OCTET STRING|OctetString|SnmpAdminString|Utf8String|PhysAddress|String|Text)") {
        return "text";
    }
    if m(
        s,
        r"^(Gauge|Gauge32|Gauge64|Unsigned32|Unsigned64|Integer32|Integer|UInteger32|TimeTicks|Unsigned)\b",
    ) {
        return "zahl";
    }
    "andere"
}

/// Rolle eines Einzelwerts vorschlagen. Ergebnis: seriennummer, modell, name, standort, zaehler, zaehler_senden oder leer.
fn rolle(n: &str, art: &str) -> &'static str {
    if art == "text" || art == "andere" {
        if m(n, "serial")
            && !m(
                n,
                "serial(port|line|if|interface|baud|speed|cable)|usbserial|rs232",
            )
        {
            return "seriennummer";
        }
        if m(n, "(sysName|hostName|deviceName|printerName|nodeName)") {
            return "name";
        }
        if m(n, "location") {
            return "standort";
        }
        if m(n, "(model|productName|productDescr|productString|machineType|machineName|deviceDescr|deviceModel|printerType)") {
            return "modell";
        }
        return "";
    }
    const NEG: &str = "(group|status|state|index|unit|error|alert|level|capacity|threshold|temperature|timeout|speed|limit|size|offset|resolution|margin|timer|poweron|bootcount|reboot|jam|fail|trap|warning|enabled|mode|type|alarm|interval|retry|maxim|minim|percent|id$|number$|version|address|dest|source)";
    const POS: &str = "(page|print|copy|copies|scan|fax|click|impression|sheet|total|duplex|mono|colou?r|black|a3|a4|count|meter|usage)";
    if !m(n, NEG) && m(n, POS) {
        if m(n, "(scan|send|fax|email|mail|transmit)") {
            return "zaehler_senden";
        }
        return "zaehler";
    }
    ""
}

struct Spalte {
    nr: i64,
    name: String,
    syntax: String,
    art: &'static str,
}

fn find_spalte(spalten: &[Spalte], muster: &str, arten: Option<&[&str]>, ohne: &str) -> i64 {
    for s in spalten {
        if let Some(a) = arten {
            if !a.is_empty() && !a.iter().any(|x| util::gleich(x, s.art)) {
                continue;
            }
        }
        if !ohne.is_empty() && m(&s.name, ohne) {
            continue;
        }
        if m(&s.name, muster) {
            return s.nr;
        }
    }
    0
}

struct TabRolle {
    rolle: &'static str,
    z_wert: i64,
    z_name: i64,
    m_fuell: i64,
    m_max: i64,
    m_besch: i64,
    m_typ: i64,
}

/// Spaltenzuordnung und Rollenvorschlag fuer eine Tabelle
fn tabellen_rolle(tabellen_name: &str, spalten: &[Spalte]) -> TabRolle {
    let zahl: &[&str] = &["zahl", "zaehler"];
    let txt: &[&str] = &["text", "andere"];

    let mut wert = find_spalte(
        spalten,
        "(count|total|value|pages|meter)",
        Some(&["zaehler"]),
        "",
    );
    if wert == 0 {
        wert = find_spalte(
            spalten,
            "(count|total|value|pages|meter)",
            Some(&["zahl"]),
            "(index|group|id$|type|kind|status|unit)",
        );
    }
    if wert == 0 {
        wert = find_spalte(spalten, ".", Some(&["zaehler"]), "");
    }
    let z_name = find_spalte(spalten, "(descr|name|label|type|kind)", Some(txt), "");

    let fuell = find_spalte(spalten, "(level|remain|percent|fill)", Some(zahl), "");
    let (mut max, mut besch, mut typ) = (0, 0, 0);
    if fuell != 0 {
        max = find_spalte(spalten, "max", Some(zahl), "");
        besch = find_spalte(spalten, "(descr|colorname|colou?r)", Some(txt), "");
        typ = find_spalte(spalten, "type$", None, "");
        if typ == 0 {
            typ = find_spalte(spalten, "class$", None, "");
        }
    }

    let mut r = "";
    if fuell != 0
        && m(tabellen_name, "(suppl|toner|ink|cartridge|consumable)")
        && !m(tabellen_name, "(alert|event)")
    {
        r = "material";
    } else if wert != 0
        && m(tabellen_name, "(count|meter|page|usage|print|copy|click)")
        && !m(tabellen_name, "(suppl|alert|event)")
        && !m(tabellen_name, "^if")
    {
        r = "zaehler";
        if m(tabellen_name, "(scan|send|fax|mail)") {
            r = "zaehler_senden";
        }
    }
    TabRolle {
        rolle: r,
        z_wert: wert,
        z_name,
        m_fuell: fuell,
        m_max: max,
        m_besch: besch,
        m_typ: typ,
    }
}

/// Haeufigste Herstellerkennung (1.3.6.1.4.1.<Nummer>) der Objekte als Vorschlag fuer die automatische Erkennung
fn erkennung(objekte: &[MibObjekt]) -> V {
    let mut reihenfolge: Vec<String> = Vec::new();
    let mut z: HashMap<String, i32> = HashMap::new();
    let rx = util::rx(r"^(1\.3\.6\.1\.4\.1\.\d+)(\.|$)");
    for o in objekte {
        if let Some(c) = rx.captures(&o.oid) {
            let k = c[1].to_string();
            if !z.contains_key(&k) {
                z.insert(k.clone(), 0);
                reihenfolge.push(k.clone());
            }
            *z.get_mut(&k).unwrap() += 1;
        }
    }
    if z.is_empty() {
        return json!([]);
    }
    let mut best = reihenfolge[0].clone();
    for k in &reihenfolge {
        if z[k] > z[&best] {
            best = k.clone();
        }
    }
    json!([best])
}

/// Letzter Teil der OID, mit dem ein Einzelwert abgefragt wird: Skalare enden auf .0, Tabellenspalten brauchen den Zeilenindex.
fn instanz(mib_name: &str, tabellen_name: &str, spalte: bool) -> &'static str {
    if !spalte {
        return ".0";
    }
    if util::gleich(mib_name, "Printer-MIB") && !m(tabellen_name, "^prtGeneral") {
        return ".1.1";
    }
    ".1"
}

fn ist_sequence(syntax: &str) -> bool {
    m(syntax, "^SEQUENCE")
}

/// Objekte auswerten: Tabellen, Spalten, Einzelwerte, Rollenvorschlaege
fn analyse(objekte: &[MibObjekt], mib_name: &str) -> Map<String, V> {
    let mut idx: HashMap<String, usize> = HashMap::new();
    for (i, o) in objekte.iter().enumerate() {
        idx.insert(o.oid.clone(), i);
    }
    let mut kinder: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, o) in objekte.iter().enumerate() {
        kinder.entry(eltern_oid(&o.oid)).or_default().push(i);
    }

    // Zeilen-Eintraege (Entry) und ihre Tabellen: aus den Spalten-Symbolen der Seite, sonst aus Namen (...Table / ...Entry)
    let mut eintraege: HashMap<String, usize> = HashMap::new();
    for o in objekte {
        if !o.spalte {
            continue;
        }
        let ep = eltern_oid(&o.oid);
        let tp = eltern_oid(&ep);
        if idx.contains_key(&ep) && idx.contains_key(&tp) {
            eintraege.insert(ep, idx[&tp]);
        }
    }
    for (oi, o) in objekte.iter().enumerate() {
        if !o.syntax.is_empty() && !ist_sequence(&o.syntax) {
            continue;
        }
        let ei = match idx.get(&format!("{}.1", o.oid)) {
            Some(&e) => e,
            None => continue,
        };
        let e = &objekte[ei];
        if !e.syntax.is_empty() && !ist_sequence(&e.syntax) {
            continue;
        }
        if !m(&o.name, "(Table|Tbl)$") && !m(&e.name, "(Entry|Row)$") {
            continue;
        }
        if !kinder.contains_key(&e.oid) {
            continue;
        }
        eintraege.insert(e.oid.clone(), oi);
    }

    let mut tabellen: Vec<V> = Vec::new();
    let mut spalten_oids: HashMap<String, usize> = HashMap::new();
    let mut ep_liste: Vec<String> = eintraege.keys().cloned().collect();
    ep_liste.sort_by(|a, b| util::vergleich(a, b));
    for ep in &ep_liste {
        let t = &objekte[eintraege[ep]];
        let kl = match kinder.get(ep) {
            Some(k) => k,
            None => continue,
        };
        let mut sortiert: Vec<usize> = kl.clone();
        sortiert.sort_by_key(|&i| letzter_bogen(&objekte[i].oid));
        let mut spalten: Vec<Spalte> = Vec::new();
        for &ki in &sortiert {
            let k = &objekte[ki];
            if k.syntax.is_empty() || ist_sequence(&k.syntax) {
                continue;
            }
            spalten.push(Spalte {
                nr: letzter_bogen(&k.oid),
                name: k.name.clone(),
                syntax: k.syntax.clone(),
                art: syntax_art(&k.syntax),
            });
            spalten_oids.insert(k.oid.clone(), eintraege[ep]);
        }
        if spalten.is_empty() {
            continue;
        }
        let r = tabellen_rolle(&t.name, &spalten);
        // Nur Tabellen anbieten, aus denen sich Zaehler oder Verbrauchsmaterial bilden laesst
        if r.z_wert == 0 && r.m_fuell == 0 {
            continue;
        }
        let sp_json: Vec<V> = spalten
            .iter()
            .map(|s| json!({"nr": s.nr, "name": s.name, "syntax": s.syntax, "art": s.art}))
            .collect();
        tabellen.push(json!({
            "name": t.name,
            "oid": ep,
            "rolle": r.rolle,
            "spalten": sp_json,
            "zaehler": {"wert": r.z_wert, "name": r.z_name, "id": 0},
            "material": {"fuell": r.m_fuell, "max": r.m_max, "beschreibung": r.m_besch, "typ": r.m_typ}
        }));
    }

    // Tabellen, die als Zaehler oder Verbrauchsmaterial vorgeschlagen werden: ihre Spalten nicht zusaetzlich als Einzelzaehler vorbelegen
    let tab_rolle: HashMap<String, String> = tabellen
        .iter()
        .map(|t| (t.s("name").to_lowercase(), t.s("rolle")))
        .collect();

    // Einzelwerte: Skalare und einzelne Spalten (mit Standard-Zeilenindex)
    let mut einzel: Vec<Map<String, V>> = Vec::new();
    for o in objekte {
        if o.syntax.is_empty() {
            continue;
        }
        if m(
            &o.syntax,
            "^(SEQUENCE|OBJECT IDENTIFIER|NOTIFICATION|MODULE)",
        ) {
            continue;
        }
        let ist_spalte = spalten_oids.contains_key(&o.oid);
        if !ist_spalte && eintraege.contains_key(&o.oid) {
            continue;
        }
        let tab_name = if ist_spalte {
            objekte[spalten_oids[&o.oid]].name.clone()
        } else {
            String::new()
        };
        if ist_spalte && m(&o.name, "Index$") {
            continue;
        }
        let art = syntax_art(&o.syntax);
        let mut ro = rolle(&o.name, art).to_string();
        if ist_spalte
            && ro.to_lowercase().starts_with("zaehler")
            && tab_rolle
                .get(&tab_name.to_lowercase())
                .map(|t| !t.is_empty())
                .unwrap_or(false)
        {
            ro.clear();
        }
        let mut e: Map<String, V> = Map::new();
        e.insert("name".into(), V::from(o.name.clone()));
        e.insert(
            "oid".into(),
            V::from(format!(
                "{}{}",
                o.oid,
                instanz(mib_name, &tab_name, ist_spalte)
            )),
        );
        e.insert("syntax".into(), V::from(o.syntax.clone()));
        e.insert("art".into(), V::from(art));
        e.insert("spalte".into(), V::from(ist_spalte));
        e.insert("tabelle".into(), V::from(tab_name));
        e.insert("rolle".into(), V::from(ro));
        einzel.push(e);
    }
    // Seriennummer, Modell, Name und Standort: nur das beste Objekt vorbelegen (Skalare vor Tabellenspalten allgemeiner Tabellen)
    for tr in ["seriennummer", "modell", "name", "standort"] {
        let mut beste: Option<usize> = None;
        let mut beste_rang = 99;
        for (i, e) in einzel.iter().enumerate() {
            if !util::gleich(&e.s("rolle"), tr) {
                continue;
            }
            let rang = if !e.b("spalte") {
                0
            } else if m(
                &e.s("tabelle"),
                "(general|device|info|prod|system|entity|ident|hardware|printer|machine)",
            ) {
                1
            } else {
                2
            };
            if rang < beste_rang {
                beste = Some(i);
                beste_rang = rang;
            }
        }
        // Spalten beliebiger Tabellen (z. B. Papierfach, Ausgabe) sind kein Geraetemerkmal und werden nicht vorbelegt
        if beste_rang >= 2 {
            beste = None;
        }
        for (i, e) in einzel.iter_mut().enumerate() {
            if util::gleich(&e.s("rolle"), tr) && Some(i) != beste {
                e.insert("rolle".into(), V::from(""));
            }
        }
    }
    // Objekte mit Rolle zuerst, sonst in der Reihenfolge der Seite
    let mut alle: Vec<Map<String, V>> = einzel
        .iter()
        .filter(|e| !e.s("rolle").is_empty())
        .cloned()
        .collect();
    alle.extend(einzel.iter().filter(|e| e.s("rolle").is_empty()).cloned());
    let mut abgeschnitten = false;
    if alle.len() > 3000 {
        alle.truncate(3000);
        abgeschnitten = true;
    }

    let mut r: Map<String, V> = Map::new();
    r.insert("anzahl".into(), V::from(objekte.len()));
    r.insert("erkennung".into(), erkennung(objekte));
    r.insert(
        "einzel".into(),
        V::Array(alle.into_iter().map(V::Object).collect()),
    );
    r.insert("tabellen".into(), V::Array(tabellen));
    r.insert("abgeschnitten".into(), V::from(abgeschnitten));
    r
}

/// Vorschlag fuer den Herstellernamen aus dem Eintrag der MIB-Liste oder dem MIB-Namen
fn hersteller_vorschlag(mib_name: &str, aus_liste: &str) -> String {
    let h = aus_liste.trim();
    if !h.is_empty() && h.chars().count() <= 50 && !h.contains(['\r', '\n']) {
        return h.to_string();
    }
    let t = util::teile(mib_name, "[-_.]")
        .into_iter()
        .next()
        .unwrap_or_default();
    if t.is_empty() || m(&t, r"^(printer|host|snmpv2|if|rfc\d*|eigene)$") {
        return "Allgemein".into();
    }
    if t.chars().count() <= 4 && t == t.to_uppercase() {
        return t;
    }
    let mut c = t.chars();
    let erster: String = c
        .next()
        .map(|x| x.to_uppercase().collect())
        .unwrap_or_default();
    format!("{}{}", erster, c.as_str().to_lowercase())
}

/// Auswertung einer MIB. b: Objekt aus der Oberflaeche mit mib (Name oder Adresse) oder text (eingefuegter Text der MIB-Seite).
pub fn auswertung(b: &Map<String, V>) -> R<V> {
    let text = if b.has("text") {
        b.s("text")
    } else {
        String::new()
    };
    let eingabe = if b.has("mib") {
        b.s("mib")
    } else {
        String::new()
    };
    let (mut mib, quelle, inhalt);
    let mut kanon: Option<MibListeneintrag> = None;
    if !text.trim().is_empty() {
        quelle = "text";
        mib = if !eingabe.trim().is_empty() {
            mib_name(&eingabe)?
        } else {
            "eigene-mib".to_string()
        };
        inhalt = text;
    } else {
        mib = mib_name(&eingabe)?;
        quelle = "observium";
        // Gross-/Kleinschreibung wie bei Observium (die Adressen unterscheiden sie); nur wenn die Liste schon geladen ist
        let c = CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .liste
            .clone();
        if let Some(c) = c {
            kanon = c.into_iter().find(|e| util::gleich(&e.name, &mib));
            if let Some(k) = &kanon {
                mib = k.name.clone();
            }
        }
        inhalt = seite(&format!("/mib/{}/", mib))?;
    }
    let objekte = objekte_lesen(&inhalt);
    if objekte.is_empty() {
        bail!("In dieser Seite wurden keine MIB-Objekte (Name, Syntax, OID) gefunden. Bei eingefuegtem Text bitte die Tabelle \"Objects\" der MIB-Seite kopieren.");
    }
    let a = analyse(&objekte, &mib);
    let herst = kanon
        .as_ref()
        .map(|k| k.hersteller.clone())
        .unwrap_or_default();
    let mut r: Map<String, V> = Map::new();
    r.insert("mib".into(), V::from(mib.clone()));
    r.insert("quelle".into(), V::from(quelle));
    r.insert(
        "hersteller".into(),
        V::from(hersteller_vorschlag(&mib, &herst)),
    );
    for (k, v) in a {
        r.insert(k, v);
    }
    Ok(V::Object(r))
}

// ---------------------------- Profil bauen ----------------------------
fn kennung(name: &str) -> String {
    let s = util::rx_opt("[^a-z0-9]+", false)
        .replace_all(&name.to_lowercase(), "_")
        .trim_matches('_')
        .to_string();
    let s = if s.is_empty() {
        "zaehler".to_string()
    } else {
        s
    };
    s.chars().take(60).collect()
}

fn spaltennummer(wert: &V) -> i64 {
    match util::s(wert).trim().parse::<i32>() {
        Ok(z) if z > 0 => z as i64,
        _ => 0,
    }
}

/// Profil (JSON-Text) aus dem Vorschlag der Oberflaeche bauen. v: name, hersteller, beschreibung, erkennung[], einzel[], tabellen[]
fn new_profil_json(v: &V, mib_name: &str) -> R<String> {
    let name = util::s(&pw(v, "name", V::from(""))).trim().to_string();
    let hersteller = util::s(&pw(v, "hersteller", V::from("")))
        .trim()
        .to_string();
    let mut beschr = util::s(&pw(v, "beschreibung", V::from("")))
        .trim()
        .to_string();
    if beschr.is_empty() {
        beschr = format!("Erzeugt aus der MIB {} (Observium MIB Browser, {}). Die OIDs der Einzelwerte enden auf .0, die der Tabellenspalten auf den Standard-Zeilenindex (.1 bzw. .1.1). Mit einem Test am Geraet pruefen und bei Bedarf anpassen.", mib_name, util::jetzt().format("%d.%m.%Y"));
    }
    if beschr.chars().count() > 600 {
        beschr = beschr.chars().take(600).collect();
    }

    let mut p: Map<String, V> = Map::new();
    p.insert("Name".into(), V::from(name));
    p.insert("Beschreibung".into(), V::from(beschr));
    p.insert("Hersteller".into(), V::from(hersteller));

    let mut pre: Vec<V> = Vec::new();
    for e in as_list(&pw(v, "erkennung", V::Null)) {
        let t = util::s(&e).trim().trim_matches('.').to_string();
        if !t.is_empty() {
            pre.push(V::from(abfrage::test_oid_text(
                &V::from(t),
                "Erkennung, sysObjectID-Anfang",
            )?));
        }
    }
    if !pre.is_empty() {
        p.insert("Erkennung".into(), json!({"SysObjectIdPrefix": pre}));
    }

    const GERAET_FELDER: [&str; 4] = ["Seriennummer", "Modell", "Name", "Standort"];
    let mut geraet: HashMap<&str, Vec<String>> =
        GERAET_FELDER.iter().map(|f| (*f, Vec::new())).collect();
    let feld_von_rolle = |r: &str| -> Option<&'static str> {
        match r {
            "seriennummer" => Some("Seriennummer"),
            "modell" => Some("Modell"),
            "name" => Some("Name"),
            "standort" => Some("Standort"),
            _ => None,
        }
    };
    let mut zaehler: Vec<V> = Vec::new();
    let mut kennungen: HashSet<String> = HashSet::new();

    for eo in as_list(&pw(v, "einzel", V::Null)) {
        let ro = util::s(&pw(&eo, "rolle", V::from("")))
            .trim()
            .to_lowercase();
        if ro.is_empty() {
            continue;
        }
        let oname = util::s(&pw(&eo, "name", V::from(""))).trim().to_string();
        let oid = abfrage::test_oid_text(
            &pw(&eo, "oid", V::from("")),
            &format!("Einzelwert {}", oname),
        )?;
        if let Some(feld) = feld_von_rolle(&ro) {
            let l = geraet.get_mut(feld).unwrap();
            if !l.contains(&oid) {
                l.push(oid);
            }
        } else if ro == "zaehler" || ro == "zaehler_senden" {
            let mut id = kennung(if oname.is_empty() { &oid } else { &oname });
            let basis = id.clone();
            let mut n = 1;
            while kennungen.contains(&id.to_lowercase()) {
                n += 1;
                id = format!("{}_{}", basis, n);
            }
            kennungen.insert(id.to_lowercase());
            let gruppe = if ro == "zaehler_senden" {
                "senden"
            } else {
                "haupt"
            };
            let mut z: Map<String, V> = Map::new();
            z.insert("Gruppe".into(), V::from(gruppe));
            z.insert("Id".into(), V::from(id));
            if !oname.is_empty() {
                z.insert("Name".into(), V::from(oname));
            }
            z.insert("Oid".into(), V::from(oid));
            zaehler.push(V::Object(z));
        } else {
            bail!("Unbekannte Rolle '{}' bei {}.", ro, oname);
        }
    }

    let mut material: Vec<V> = Vec::new();
    for to in as_list(&pw(v, "tabellen", V::Null)) {
        let ro = util::s(&pw(&to, "rolle", V::from("")))
            .trim()
            .to_lowercase();
        if ro.is_empty() {
            continue;
        }
        let tname = util::s(&pw(&to, "name", V::from(""))).trim().to_string();
        let toid =
            abfrage::test_oid_text(&pw(&to, "oid", V::from("")), &format!("Tabelle {}", tname))?;
        if ro == "zaehler" || ro == "zaehler_senden" {
            let zs = pw(&to, "zaehler", V::Null);
            let wert = spaltennummer(&pw(&zs, "wert", V::from(0)));
            if wert <= 0 {
                bail!(
                    "Tabelle {}: Fuer Zaehler fehlt die Spalte mit dem Zaehlerstand.",
                    tname
                );
            }
            let mut z: Map<String, V> = Map::new();
            z.insert(
                "Gruppe".into(),
                V::from(if ro == "zaehler_senden" {
                    "senden"
                } else {
                    "haupt"
                }),
            );
            z.insert("Tabelle".into(), V::from(toid));
            let ns = spaltennummer(&pw(&zs, "name", V::from(0)));
            if ns > 0 {
                z.insert("NameSpalte".into(), V::from(ns));
            }
            let isp = spaltennummer(&pw(&zs, "id", V::from(0)));
            if isp > 0 {
                z.insert("IdSpalte".into(), V::from(isp));
            }
            z.insert("WertSpalte".into(), V::from(wert));
            zaehler.push(V::Object(z));
        } else if ro == "material" {
            let ms = pw(&to, "material", V::Null);
            let fuell = spaltennummer(&pw(&ms, "fuell", V::from(0)));
            if fuell <= 0 {
                bail!(
                    "Tabelle {}: Fuer Verbrauchsmaterial fehlt die Spalte mit dem Fuellstand.",
                    tname
                );
            }
            let mut mm: Map<String, V> = Map::new();
            mm.insert("Tabelle".into(), V::from(toid));
            let ts = spaltennummer(&pw(&ms, "typ", V::from(0)));
            if ts > 0 {
                mm.insert("TypSpalte".into(), V::from(ts));
            }
            let bs = spaltennummer(&pw(&ms, "beschreibung", V::from(0)));
            if bs > 0 {
                mm.insert("BeschreibungSpalte".into(), V::from(bs));
            }
            let xs = spaltennummer(&pw(&ms, "max", V::from(0)));
            if xs > 0 {
                mm.insert("MaximumSpalte".into(), V::from(xs));
            }
            mm.insert("FuellstandSpalte".into(), V::from(fuell));
            material.push(V::Object(mm));
        } else {
            bail!("Unbekannte Rolle '{}' bei Tabelle {}.", ro, tname);
        }
    }

    // Standardwerte aus MIB-II und Printer-MIB als letzte Rueckfaelle (die erste OID mit Wert gilt)
    let rueckfall: [(&str, &str); 4] = [
        ("Seriennummer", "1.3.6.1.2.1.43.5.1.1.17.1"),
        ("Modell", "1.3.6.1.2.1.1.1.0"),
        ("Name", "1.3.6.1.2.1.1.5.0"),
        ("Standort", "1.3.6.1.2.1.1.6.0"),
    ];
    for (f, oid) in rueckfall {
        let l = geraet.get_mut(f).unwrap();
        if !l.iter().any(|x| x == oid) {
            l.push(oid.to_string());
        }
    }

    let mut g: Map<String, V> = Map::new();
    for f in GERAET_FELDER {
        let l = &geraet[f];
        if !l.is_empty() {
            g.insert(
                f.into(),
                V::Array(l.iter().map(|x| V::from(x.clone())).collect()),
            );
        }
    }
    if !g.is_empty() {
        p.insert("Geraet".into(), V::Object(g));
    }
    p.insert("Zaehler".into(), V::Array(zaehler));
    if !material.is_empty() {
        p.insert("Verbrauchsmaterial".into(), V::Array(material));
    }
    serde_json::to_string_pretty(&V::Object(p)).map_err(|e| crate::Err::other(e.to_string()))
}

/// Profil aus dem Vorschlag erzeugen, pruefen und (optional) speichern.
/// Ergebnis: definition (JSON-Text), pruefung (leer oder Hinweis, was noch fehlt), bei Speichern auch id.
pub fn profil_anlegen(b: &Map<String, V>, benutzer: &str) -> R<V> {
    let v = pw(&V::Object(b.clone()), "vorschlag", V::Null);
    if !v.is_object() {
        bail!("Der Vorschlag fehlt.");
    }
    let mut mib = util::s(&pw(&V::Object(b.clone()), "mib", V::from("")))
        .trim()
        .to_string();
    if mib.chars().count() > 100 || mib.contains(['\r', '\n']) {
        mib.clear();
    }
    let json_text = new_profil_json(&v, &mib)?;
    let pruefung = match abfrage::test_profil_definition(&json_text) {
        Ok(_) => String::new(),
        Err(e) => e.msg,
    };
    let mut r: Map<String, V> = Map::new();
    r.insert("definition".into(), V::from(json_text.clone()));
    r.insert("pruefung".into(), V::from(pruefung.clone()));
    if util::b(&pw(&V::Object(b.clone()), "speichern", V::from(false))) {
        if !pruefung.is_empty() {
            return Err(crate::Err::user(pruefung));
        }
        r.insert(
            "id".into(),
            V::from(abfrage::save_profil(0, &json_text, benutzer)?),
        );
    }
    Ok(V::Object(r))
}

// ---------------------------- Geraete ohne passendes Profil ----------------------------
/// Geraete, bei denen die automatische Profilwahl fehlgeschlagen ist, samt Suchvorschlag fuer Observium
pub fn fehlende_profile() -> R<V> {
    let rows = db::rows("SELECT q.quelle_id, q.ziel, q.bezeichnung, q.letzte_meldung FROM stat_geraet_quelle q WHERE q.aktiv = 1 AND q.letzte_meldung ILIKE @m ORDER BY q.quelle_id", &prm! {"m" => "%Kein Profil passt%"})?;
    let mut reihenfolge: Vec<String> = Vec::new();
    let mut gruppen: HashMap<String, Map<String, V>> = HashMap::new();
    let rx = util::rx("sysObjectID '([^']*)', sysDescr '([^']*)'");
    let rx_such = util::rx("([A-Za-z][A-Za-z0-9]{2,})");
    for r in rows {
        let meld = util::s(&r[3]);
        let (mut oid, mut descr) = (String::new(), String::new());
        if let Some(c) = rx.captures(&meld) {
            oid = c[1].to_string();
            descr = c[2].to_string();
        }
        let key = format!("{}|{}", oid, descr).to_lowercase();
        let mut bez = util::s(&r[2]);
        if bez.is_empty() {
            bez = util::s(&r[1]);
        }
        if !gruppen.contains_key(&key) {
            let such = rx_such
                .captures(&descr)
                .map(|c| c[1].to_string())
                .unwrap_or_default();
            let mut g: Map<String, V> = Map::new();
            g.insert("sysObjectId".into(), V::from(oid));
            g.insert("sysDescr".into(), V::from(descr));
            g.insert("suche".into(), V::from(such));
            g.insert("geraete".into(), json!([]));
            gruppen.insert(key.clone(), g);
            reihenfolge.push(key.clone());
        }
        if let Some(V::Array(gl)) = gruppen.get_mut(&key).unwrap().get_mut("geraete") {
            if gl.len() < 5 {
                gl.push(V::from(bez));
            }
        }
    }
    Ok(V::Array(
        reihenfolge
            .into_iter()
            .filter_map(|k| gruppen.remove(&k))
            .map(V::Object)
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEITE: &str = r#"<table><tr><th>Object</th><th>Syntax</th><th>OID</th></tr>
<tr><td><a href="/object/Printer-MIB/prtGeneralSerialNumber">prtGeneralSerialNumber</a></td><td>OCTET STRING</td><td>1.3.6.1.2.1.43.5.1.1.17</td></tr>
<tr><td><a href="/object/Printer-MIB/prtMarkerLifeCount">prtMarkerLifeCount</a></td><td>Counter32</td><td>1.3.6.1.2.1.43.10.2.1.4</td></tr>
<tr><td><a href="/object/Printer-MIB/prtMarkerSuppliesTable">prtMarkerSuppliesTable</a></td><td>SEQUENCE OF</td><td>1.3.6.1.2.1.43.11.1</td></tr>
<tr><td><a href="/object/Printer-MIB/prtMarkerSuppliesEntry">prtMarkerSuppliesEntry</a></td><td>SEQUENCE</td><td>1.3.6.1.2.1.43.11.1.1</td></tr>
<tr><td><a href="/object/Printer-MIB/prtMarkerSuppliesDescription">prtMarkerSuppliesDescription</a></td><td>OCTET STRING</td><td>1.3.6.1.2.1.43.11.1.1.6</td></tr>
<tr><td><a href="/object/Printer-MIB/prtMarkerSuppliesLevel">prtMarkerSuppliesLevel</a></td><td>Integer32</td><td>1.3.6.1.2.1.43.11.1.1.9</td></tr>
<tr><td><a href="/object/Printer-MIB/prtMarkerSuppliesMaxCapacity">prtMarkerSuppliesMaxCapacity</a></td><td>Integer32</td><td>1.3.6.1.2.1.43.11.1.1.8</td></tr>
</table>"#;

    #[test]
    fn seite_lesen_und_analysieren() {
        let o = objekte_lesen(SEITE);
        assert_eq!(o.len(), 7);
        let a = analyse(&o, "Printer-MIB");
        let tab = a.get("tabellen").unwrap().as_array().unwrap();
        assert_eq!(tab.len(), 1);
        assert_eq!(tab[0].s("rolle"), "material");
        assert_eq!(tab[0].g("material").l("fuell"), 9);
        assert_eq!(tab[0].g("material").l("max"), 8);
        let einzel = a.get("einzel").unwrap().as_array().unwrap();
        let ser = einzel
            .iter()
            .find(|e| e.s("name") == "prtGeneralSerialNumber")
            .unwrap();
        assert_eq!(ser.s("rolle"), "seriennummer");
        assert_eq!(ser.s("oid"), "1.3.6.1.2.1.43.5.1.1.17.0");
        let zl = einzel
            .iter()
            .find(|e| e.s("name") == "prtMarkerLifeCount")
            .unwrap();
        assert_eq!(zl.s("rolle"), "zaehler");
    }

    #[test]
    fn profil_bauen() {
        let o = objekte_lesen(SEITE);
        let a = analyse(&o, "Printer-MIB");
        let vorschlag = json!({"name": "test-profil", "hersteller": "Test", "erkennung": a.get("erkennung").unwrap().clone(), "einzel": a.get("einzel").unwrap().clone(), "tabellen": a.get("tabellen").unwrap().clone()});
        let t = new_profil_json(&vorschlag, "Printer-MIB").unwrap();
        let p = abfrage::test_profil_definition(&t).unwrap();
        assert_eq!(p.name, "test-profil");
        assert_eq!(as_list(p.objekt.g("Verbrauchsmaterial")).len(), 1);
    }

    #[test]
    fn html_und_namen() {
        assert_eq!(
            html_decode("a &amp; b &lt;c&gt; &#65;&#x42;"),
            "a & b <c> AB"
        );
        assert_eq!(
            plain("<b>Hallo</b>  <script>x()</script>Welt"),
            "Hallo Welt"
        );
        assert_eq!(
            mib_name("https://mibs.observium.org/mib/Printer-MIB/").unwrap(),
            "Printer-MIB"
        );
        assert!(mib_name("https://evil.example/mib/X/").is_err());
        assert_eq!(hersteller_vorschlag("CANON-MIB", ""), "Canon");
        assert_eq!(hersteller_vorschlag("X", "Brother"), "Brother");
        assert_eq!(kennung("Total Pages (A4)"), "total_pages_a4");
    }

    #[test]
    fn mib_liste() {
        let html = r#"<h2>Brother (3)</h2><a href="/mib/BROTHER-MIB/">BROTHER-MIB</a> Druckerdaten <a href="/mib/BRMIB2/">BRMIB2</a>"#;
        let l = liste_lesen(html);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].hersteller, "Brother");
        assert!(l[0].text.contains("Druckerdaten"));
    }
}
