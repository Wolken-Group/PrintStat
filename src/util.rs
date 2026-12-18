//! Allgemeine Hilfsfunktionen: Umwandlungen, Protokoll, Zwischenspeicher, Mustervergleich, Schutz von Kennwoertern.

use std::any::Any;
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use chrono::{Local, NaiveDate, NaiveDateTime};
use regex::Regex;

use crate::cfg::CFG;
use crate::{Map, V};

pub const ISO: &str = "%Y-%m-%dT%H:%M:%S";

// ---------------- Umwandlungen ----------------

/// Text aus einem Wert (null ergibt "").
pub fn s(v: &V) -> String {
    match v {
        V::Null => String::new(),
        V::String(t) => t.clone(),
        V::Bool(b) => (if *b { "True" } else { "False" }).to_string(),
        V::Number(n) => {
            if let Some(i) = n.as_i64() {
                i.to_string()
            } else if let Some(f) = n.as_f64() {
                zahl_text(f)
            } else {
                n.to_string()
            }
        }
        other => other.to_string(),
    }
}

/// Gleitkommazahl als kuerzester Text (wie .NET "G" mit Punkt).
pub fn zahl_text(f: f64) -> String {
    if f.fract() == 0.0 && f.abs() < 1e15 {
        format!("{}", f as i64)
    } else {
        format!("{}", f)
    }
}

pub fn l_def(v: &V, def: i64) -> i64 {
    match v {
        V::Null => def,
        V::Bool(b) => *b as i64,
        V::Number(n) => {
            if let Some(i) = n.as_i64() {
                i
            } else if let Some(f) = n.as_f64() {
                if f.is_finite() {
                    f.round_ties_even() as i64
                } else {
                    def
                }
            } else {
                def
            }
        }
        V::String(t) => {
            let t = t.trim();
            if let Ok(i) = t.parse::<i64>() {
                return i;
            }
            match t.parse::<f64>() {
                Ok(f) if f.is_finite() => f.round_ties_even() as i64,
                _ => def,
            }
        }
        _ => def,
    }
}

pub fn l(v: &V) -> i64 {
    l_def(v, 0)
}

pub fn i(v: &V) -> i32 {
    l_def(v, 0).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

pub fn d_def(v: &V, def: f64) -> f64 {
    match v {
        V::Null => def,
        V::Number(n) => n.as_f64().unwrap_or(def),
        V::Bool(b) => *b as i64 as f64,
        V::String(t) => t.trim().replace(',', ".").parse::<f64>().unwrap_or(def),
        _ => def,
    }
}

pub fn d(v: &V) -> f64 {
    d_def(v, 0.0)
}

/// Wahrheitswert aus Datenbank (0/1, Text) oder JSON.
pub fn b(v: &V) -> bool {
    match v {
        V::Null => false,
        V::Bool(x) => *x,
        other => {
            let t = s(other).trim().to_lowercase();
            t == "1" || t == "true" || t == "ja" || t == "on"
        }
    }
}

pub fn zahl(f: f64) -> V {
    if f.is_finite() {
        if f.fract() == 0.0 && f.abs() < 9e15 {
            V::from(f as i64)
        } else {
            serde_json::Number::from_f64(f)
                .map(V::Number)
                .unwrap_or(V::Null)
        }
    } else {
        V::Null
    }
}

/// Zugriffe auf JSON-Objekte (Schluessel ohne Beachtung der Schreibweise, fehlend = Standardwert).
pub trait Jx {
    fn g(&self, k: &str) -> &V;
    fn has(&self, k: &str) -> bool;
    fn s(&self, k: &str) -> String {
        s(self.g(k))
    }
    fn s_def(&self, k: &str, def: &str) -> String {
        if self.g(k).is_null() {
            def.to_string()
        } else {
            s(self.g(k))
        }
    }
    fn l(&self, k: &str) -> i64 {
        l(self.g(k))
    }
    fn l_def(&self, k: &str, def: i64) -> i64 {
        l_def(self.g(k), def)
    }
    fn i(&self, k: &str) -> i32 {
        i(self.g(k))
    }
    fn d(&self, k: &str) -> f64 {
        d(self.g(k))
    }
    fn b(&self, k: &str) -> bool {
        b(self.g(k))
    }
    fn o(&self, k: &str) -> Option<&Map<String, V>> {
        self.g(k).as_object()
    }
    fn a(&self, k: &str) -> Option<&Vec<V>> {
        self.g(k).as_array()
    }
}

static NULL: V = V::Null;

impl Jx for Map<String, V> {
    fn g(&self, k: &str) -> &V {
        if let Some(v) = self.get(k) {
            return v;
        }
        let lk = k.to_lowercase();
        for (kk, v) in self.iter() {
            if kk.to_lowercase() == lk {
                return v;
            }
        }
        &NULL
    }
    fn has(&self, k: &str) -> bool {
        if self.contains_key(k) {
            return true;
        }
        let lk = k.to_lowercase();
        self.keys().any(|x| x.to_lowercase() == lk)
    }
}

impl Jx for V {
    fn g(&self, k: &str) -> &V {
        match self.as_object() {
            Some(m) => m.g(k),
            None => &NULL,
        }
    }
    fn has(&self, k: &str) -> bool {
        self.as_object().map(|m| m.has(k)).unwrap_or(false)
    }
}

/// Wert in ein Objekt eintragen (ersetzt einen vorhandenen Schluessel unabhaengig von der Schreibweise).
pub fn setze(m: &mut Map<String, V>, k: &str, v: V) {
    let lk = k.to_lowercase();
    let alt: Option<String> = m.keys().find(|x| x.to_lowercase() == lk).cloned();
    match alt {
        Some(a) => {
            m.insert(a, v);
        }
        None => {
            m.insert(k.to_string(), v);
        }
    }
}

pub fn obj() -> Map<String, V> {
    Map::new()
}

pub fn iso(v: &V) -> V {
    match v {
        V::Null => V::Null,
        other => V::String(s(other)),
    }
}

pub fn iso_zeit(d: &NaiveDateTime) -> String {
    d.format(ISO).to_string()
}

pub fn tag_text(d: &NaiveDate) -> String {
    d.format("%Y-%m-%d").to_string()
}

pub fn jetzt() -> NaiveDateTime {
    Local::now().naive_local()
}

pub fn heute() -> NaiveDate {
    Local::now().date_naive()
}

/// Zeit aus Text (ISO mit T oder Leerzeichen, auch nur Datum).
pub fn zeit(v: &V) -> Option<NaiveDateTime> {
    let t = match v {
        V::String(t) => t.trim().to_string(),
        _ => return None,
    };
    parse_zeit(&t)
}

pub fn parse_zeit(t: &str) -> Option<NaiveDateTime> {
    let t = t.trim();
    for f in [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
        "%d.%m.%Y %H:%M:%S",
        "%d.%m.%Y %H:%M",
    ] {
        if let Ok(x) = NaiveDateTime::parse_from_str(t, f) {
            return Some(x);
        }
    }
    for f in ["%Y-%m-%d", "%d.%m.%Y"] {
        if let Ok(x) = NaiveDate::parse_from_str(t, f) {
            return x.and_hms_opt(0, 0, 0);
        }
    }
    None
}

pub fn html(t: &str) -> String {
    let mut o = String::with_capacity(t.len() + 8);
    for c in t.chars() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\'' => o.push_str("&#39;"),
            _ => o.push(c),
        }
    }
    o
}

/// Zahlenliste fuer SQL IN (...): nur Ganzzahlen, nie Text aus Benutzereingaben.
pub fn id_liste<I: IntoIterator<Item = i64>>(ids: I) -> String {
    let t: Vec<String> = ids.into_iter().map(|x| x.to_string()).collect();
    if t.is_empty() {
        "-1".into()
    } else {
        t.join(",")
    }
}

pub fn trunc(t: &str, max: usize) -> String {
    t.chars().take(max).collect()
}

pub fn zeilen(t: &str) -> Vec<String> {
    t.split('\n')
        .map(|x| x.trim_end_matches('\r').to_string())
        .collect()
}

pub fn gleich(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// Sortierschluessel wie die deutsche Kultur ohne Beachtung der Schreibweise (Umlaute neben ihrem Grundbuchstaben).
pub fn sortschluessel(t: &str) -> String {
    t.chars()
        .map(|c| match c {
            'ä' | 'Ä' => 'a',
            'ö' | 'Ö' => 'o',
            'ü' | 'Ü' => 'u',
            'ß' => 's',
            other => other.to_ascii_lowercase(),
        })
        .collect()
}

pub fn vergleich(a: &str, b: &str) -> std::cmp::Ordering {
    sortschluessel(a)
        .cmp(&sortschluessel(b))
        .then_with(|| a.cmp(b))
}

// ---------------- Regulaere Ausdruecke (ohne Beachtung der Schreibweise wie in PowerShell) ----------------

static RX_CACHE: LazyLock<Mutex<HashMap<String, Regex>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub fn rx(muster: &str) -> Regex {
    rx_opt(muster, true)
}

pub fn rx_opt(muster: &str, ignore_case: bool) -> Regex {
    let key = format!("{}:{}", if ignore_case { "i" } else { "c" }, muster);
    let mut c = RX_CACHE.lock().unwrap();
    if let Some(r) = c.get(&key) {
        return r.clone();
    }
    let p = if ignore_case {
        format!("(?i){}", muster)
    } else {
        muster.to_string()
    };
    let r = Regex::new(&p).unwrap_or_else(|_| Regex::new("$^").unwrap());
    if c.len() > 500 {
        c.clear();
    }
    c.insert(key, r.clone());
    r
}

/// Muster pruefen (Fehlertext, wenn es kein gueltiger regulaerer Ausdruck ist).
pub fn rx_pruefen(muster: &str) -> Result<(), String> {
    Regex::new(muster).map(|_| ()).map_err(|e| e.to_string())
}

pub fn is_match(t: &str, muster: &str) -> bool {
    rx(muster).is_match(t)
}

pub fn ersetze(t: &str, muster: &str, durch: &str) -> String {
    rx(muster).replace_all(t, durch).into_owned()
}

pub fn teile(t: &str, muster: &str) -> Vec<String> {
    rx(muster).split(t).map(|x| x.to_string()).collect()
}

/// Wie PowerShell -like (Platzhalter * ? [abc]), Schreibweise egal. Ungueltige Muster ergeben einen Fehler.
pub fn like(eingabe: &str, muster: &str) -> Result<bool, String> {
    let m: Vec<char> = muster.chars().collect();
    let mut sb = String::from("^");
    let mut idx = 0;
    while idx < m.len() {
        let c = m[idx];
        if c == '*' {
            sb.push_str(".*");
        } else if c == '?' {
            sb.push('.');
        } else if c == '[' {
            let j = m[idx + 1..]
                .iter()
                .position(|x| *x == ']')
                .map(|p| p + idx + 1);
            let j = match j {
                Some(j) => j,
                None => {
                    return Err(
                        "Das Muster ist ungueltig (eckige Klammer ohne Gegenstueck).".into(),
                    )
                }
            };
            let inhalt: String = m[idx + 1..j].iter().collect();
            if inhalt.is_empty() {
                return Err("Das Muster ist ungueltig (leere eckige Klammern).".into());
            }
            sb.push('[');
            sb.push_str(&inhalt.replace('\\', "\\\\").replace('^', "\\^"));
            sb.push(']');
            idx = j;
        } else if c == '`' && idx + 1 < m.len() {
            idx += 1;
            sb.push_str(&regex::escape(&m[idx].to_string()));
        } else {
            sb.push_str(&regex::escape(&c.to_string()));
        }
        idx += 1;
    }
    sb.push('$');
    let r = Regex::new(&format!("(?is){}", sb)).map_err(|e| e.to_string())?;
    Ok(r.is_match(eingabe))
}

// ---------------- Hex ----------------

pub fn hex(b: &[u8]) -> String {
    let mut o = String::with_capacity(b.len() * 2);
    for x in b {
        o.push_str(&format!("{:02x}", x));
    }
    o
}

pub fn from_hex(h: &str) -> Result<Vec<u8>, String> {
    let h = h.trim();
    if !h.len().is_multiple_of(2) || !h.is_ascii() {
        return Err("Ungueltiger Hexwert.".into());
    }
    (0..h.len() / 2)
        .map(|k| {
            u8::from_str_radix(&h[k * 2..k * 2 + 2], 16)
                .map_err(|_| "Ungueltiger Hexwert.".to_string())
        })
        .collect()
}

// ---------------- Query-String ----------------

/// Query-String in Paare zerlegen (erste Angabe gilt, Namen ohne Beachtung der Schreibweise).
#[derive(Default, Clone)]
pub struct Qs {
    pub paare: Vec<(String, String)>,
}

impl Qs {
    pub fn parse(q: &str) -> Qs {
        let mut paare = Vec::new();
        for t in q.split('&') {
            if t.is_empty() {
                continue;
            }
            let (k, w) = match t.find('=') {
                Some(p) => (&t[..p], &t[p + 1..]),
                None => (t, ""),
            };
            paare.push((entcode(k), entcode(w)));
        }
        Qs { paare }
    }
    pub fn get(&self, name: &str) -> Option<String> {
        let ln = name.to_lowercase();
        self.paare
            .iter()
            .find(|(k, _)| k.to_lowercase() == ln)
            .map(|(_, w)| w.clone())
    }
    pub fn s(&self, name: &str) -> String {
        self.get(name).unwrap_or_default()
    }
    pub fn alle(&self, name: &str) -> Vec<String> {
        let ln = name.to_lowercase();
        self.paare
            .iter()
            .filter(|(k, _)| k.to_lowercase() == ln)
            .map(|(_, w)| w.clone())
            .collect()
    }
}

pub fn entcode(t: &str) -> String {
    let t = t.replace('+', " ");
    percent_encoding::percent_decode_str(&t)
        .decode_utf8_lossy()
        .into_owned()
}

pub fn urlcode(t: &str) -> String {
    percent_encoding::utf8_percent_encode(t, percent_encoding::NON_ALPHANUMERIC).to_string()
}

// ---------------- Protokoll ----------------

static LOG_SPERRE: Mutex<()> = Mutex::new(());

/// Protokoll des Servers: eine Zeile je Eintrag in `logs/server_<Datum>.log`, dazu die Ausgabe auf der Konsole.
///
/// Aufbau einer Zeile: `JJJJ-MM-TT HH:MM:SS [STUFE] Quelle: Text`. Die Quelle (z. B. "Druckserver") steht als erstes Wort
/// vor dem Doppelpunkt; in Logs > Server-Protokoll findet man sie mit dem Filter. Einzelwerte eines Eintrags (Auftrag,
/// Drucker, Benutzer ...) stehen als `Name=Wert`, siehe [`felder`].
pub mod log {
    use super::*;

    /// Wichtigkeit eines Eintrags.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Stufe {
        Info,
        Warn,
        Fehler,
    }

    impl Stufe {
        /// Text in der Protokollzeile.
        pub fn text(self) -> &'static str {
            match self {
                Stufe::Info => "INFO",
                Stufe::Warn => "WARN",
                Stufe::Fehler => "FEHLER",
            }
        }

        /// Stufe aus ihrem Text (Gross- und Kleinschreibung egal, auch WARNING und ERROR). Unbekanntes gilt als Info.
        pub fn aus_text(t: &str) -> Stufe {
            match t.trim().to_uppercase().as_str() {
                "WARN" | "WARNUNG" | "WARNING" => Stufe::Warn,
                "FEHLER" | "ERROR" | "KRITISCH" => Stufe::Fehler,
                _ => Stufe::Info,
            }
        }
    }

    /// Eine Protokollzeile ohne Zeilenende. Ein Eintrag ist genau eine Zeile: Zeilenumbrueche und Steuerzeichen aus Daten
    /// (Namen, Adressen, Meldungen fremder Systeme) koennen keine zusaetzlichen Eintraege vortaeuschen.
    pub fn zeile(zeit: NaiveDateTime, stufe: Stufe, text: &str) -> String {
        format!(
            "{} [{}] {}",
            zeit.format("%Y-%m-%d %H:%M:%S"),
            stufe.text(),
            einzeilig(text)
        )
    }

    /// Einen Eintrag schreiben (Konsole und Tagesdatei).
    pub fn eintrag(stufe: Stufe, text: &str) {
        let zeile = zeile(Local::now().naive_local(), stufe, text);
        println!("{}", zeile);
        let ordner = CFG.log_ordner();
        if !ordner.is_empty() {
            let _g = LOG_SPERRE.lock().unwrap_or_else(|e| e.into_inner());
            ordner_privat_anlegen(std::path::Path::new(&ordner));
            let datei = std::path::Path::new(&ordner)
                .join(format!("server_{}.log", Local::now().format("%Y-%m-%d")));
            let mut o = std::fs::OpenOptions::new();
            o.create(true).append(true);
            // Die Protokolle nennen Konten und Adressen: unter Linux nur fuer das Konto des Servers lesbar
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                o.mode(0o600);
            }
            if let Ok(mut f) = o.open(datei) {
                let _ = writeln!(f, "{}", zeile);
            }
        }
    }

    /// Eintrag mit der Stufe als Text (INFO, WARN, FEHLER). Fuer Aufrufer, die die Stufe erst zur Laufzeit bestimmen;
    /// sonst `info`, `warn` und `fehler` bzw. `Quelle` verwenden.
    pub fn write(level: &str, text: &str) {
        eintrag(Stufe::aus_text(level), text)
    }
    pub fn info(t: &str) {
        eintrag(Stufe::Info, t)
    }
    pub fn warn(t: &str) {
        eintrag(Stufe::Warn, t)
    }
    pub fn fehler(t: &str) {
        eintrag(Stufe::Fehler, t)
    }

    /// Programmteil, von dem Eintraege stammen. Sein Name steht als erstes Wort mit Doppelpunkt vor dem Text
    /// (`Druckserver: Erfassung laeuft ...`), so muss ihn kein Aufrufer von Hand davorschreiben.
    #[derive(Clone, Copy, Debug)]
    pub struct Quelle(pub &'static str);

    impl Quelle {
        pub fn eintrag(&self, stufe: Stufe, text: &str) {
            eintrag(stufe, &format!("{}: {}", self.0, text))
        }
        pub fn info(&self, text: &str) {
            self.eintrag(Stufe::Info, text)
        }
        pub fn warn(&self, text: &str) {
            self.eintrag(Stufe::Warn, text)
        }
        pub fn fehler(&self, text: &str) {
            self.eintrag(Stufe::Fehler, text)
        }
    }

    /// Einzelwerte eines Eintrags als `Name=Wert`, durch Komma getrennt. Werte mit Leerzeichen, Komma, Gleichheitszeichen,
    /// Anfuehrungszeichen oder Rueckstrich (und leere Werte) stehen in Anfuehrungszeichen, darin sind `"` und `\` mit einem
    /// Rueckstrich maskiert. So bleibt ein Eintrag eindeutig auslesbar, auch wenn Namen von Druckern oder Dokumenten
    /// Sonderzeichen enthalten.
    pub fn felder(paare: &[(&str, &str)]) -> String {
        fn wert(v: &str) -> String {
            let einfach = !v.is_empty()
                && !v.chars().any(|c| {
                    c.is_whitespace() || c.is_control() || matches!(c, ',' | '=' | '"' | '\\')
                });
            if einfach {
                return v.to_string();
            }
            let mut o = String::with_capacity(v.len() + 2);
            o.push('"');
            for c in v.chars() {
                if c == '"' || c == '\\' {
                    o.push('\\');
                }
                o.push(c);
            }
            o.push('"');
            o
        }
        paare
            .iter()
            .map(|(k, v)| format!("{}={}", k, wert(v)))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Merkt je Schluessel den zuletzt gemeldeten Zustand. Ein Zustand, der bei jedem Lauf wiederkehrt (ein Fehler, solange er
    /// besteht), soll nur einmal im Protokoll stehen: [`Wechsel::geaendert`] ist beim ersten Mal und bei jeder Aenderung wahr.
    /// Die Synchronisation uebernimmt der Besitzer (meist liegt der Merker im Zustand des Programmteils hinter dessen Sperre).
    #[derive(Default)]
    pub struct Wechsel {
        zustaende: HashMap<String, String>,
    }

    impl Wechsel {
        /// Ist `zustand` neu fuer `schluessel`? Merkt ihn sich dabei.
        pub fn geaendert(&mut self, schluessel: &str, zustand: &str) -> bool {
            if self.zustaende.get(schluessel).map(|z| z.as_str()) == Some(zustand) {
                return false;
            }
            self.zustaende
                .insert(schluessel.to_string(), zustand.to_string());
            true
        }

        /// Vergisst den Zustand: Die naechste Meldung gilt wieder als neu.
        pub fn vergessen(&mut self, schluessel: &str) {
            self.zustaende.remove(schluessel);
        }

        /// Vergisst alle Schluessel, fuer die `weg` wahr ist (z. B. Meldungen zu Auftraegen, die es nicht mehr gibt).
        pub fn vergessen_wenn(&mut self, weg: impl Fn(&str) -> bool) {
            self.zustaende.retain(|k, _| !weg(k));
        }

        /// Gibt es einen gemerkten Zustand?
        pub fn bekannt(&self, schluessel: &str) -> bool {
            self.zustaende.contains_key(schluessel)
        }
    }

    pub fn alte_loeschen(tage: i64) {
        if tage <= 0 {
            return;
        }
        let ordner = CFG.log_ordner();
        if ordner.is_empty() {
            return;
        }
        let grenze =
            std::time::SystemTime::now() - std::time::Duration::from_secs(tage as u64 * 86400);
        if let Ok(rd) = std::fs::read_dir(&ordner) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                if n.starts_with("server_") && n.ends_with(".log") {
                    if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                        if m < grenze {
                            let _ = std::fs::remove_file(e.path());
                        }
                    }
                }
            }
        }
    }
}

/// Text fuer genau eine Protokollzeile: Zeilenumbrueche werden sichtbar als \n geschrieben, andere Steuerzeichen und
/// Zeichen, die die Schreibrichtung umkehren, durch ein Fragezeichen ersetzt.
pub fn einzeilig(t: &str) -> std::borrow::Cow<'_, str> {
    fn stoert(c: char) -> bool {
        c.is_control()
            || matches!(c, '\u{2028}' | '\u{2029}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    }
    if !t.chars().any(stoert) {
        return std::borrow::Cow::Borrowed(t);
    }
    let mut o = String::with_capacity(t.len() + 8);
    for c in t.chars() {
        match c {
            '\n' => o.push_str("\\n"),
            '\r' => {}
            '\t' => o.push(' '),
            c if stoert(c) => o.push('?'),
            c => o.push(c),
        }
    }
    std::borrow::Cow::Owned(o)
}

// ---------------- Dateien und Programme ----------------

/// Ordner anlegen, falls er fehlt. Unter Linux darf ihn nur das Konto des Servers oeffnen (Protokolle, Zertifikate).
/// Ein vorhandener Ordner bleibt, wie er ist.
pub fn ordner_privat_anlegen(pfad: &std::path::Path) {
    if pfad.is_dir() {
        return;
    }
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        b.mode(0o700);
    }
    let _ = b.create(pfad);
}

/// Datei mit vertraulichem Inhalt schreiben (Schluessel, Zugangsdaten). Unter Linux ist sie von Anfang an nur fuer das
/// Konto des Servers lesbar: Die Rechte stehen fest, bevor der Inhalt geschrieben wird. Unter Windows regeln die Rechte
/// des Ordners den Zugriff (Installer: nur SYSTEM und Administratoren), zusaetzlich schraenken die Aufrufer die Datei ein.
pub fn schreibe_privat(pfad: &std::path::Path, inhalt: &[u8]) -> std::io::Result<()> {
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(pfad)?;
    #[cfg(unix)]
    {
        // Eine schon vorhandene Datei behaelt ihre alten Rechte: vor dem Schreiben einschraenken
        use std::os::unix::fs::PermissionsExt;
        f.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    }
    f.write_all(inhalt)?;
    f.flush()
}

/// Programm des Betriebssystems mit vollem Pfad (Windows: aus dem Systemordner). Der Server laeuft meist als SYSTEM;
/// so startet er nie ein gleichnamiges Programm, das jemand in den Programmordner oder einen Ordner des Suchpfads gelegt hat.
/// Unter Linux und bei unbekannten Namen bleibt es beim Namen.
pub fn systemprogramm(name: &str) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let wurzel = std::env::var_os("SystemRoot")
            .or_else(|| std::env::var_os("windir"))
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\Windows"));
        let datei = if name.contains('.') {
            name.to_string()
        } else {
            format!("{}.exe", name)
        };
        let system = wurzel.join("System32");
        let kandidat = if datei.eq_ignore_ascii_case("powershell.exe") {
            system.join("WindowsPowerShell").join("v1.0").join(&datei)
        } else {
            system.join(&datei)
        };
        if kandidat.is_file() {
            return kandidat;
        }
    }
    std::path::PathBuf::from(name)
}

// ---------------- Zwischenspeicher ----------------

struct Eintrag {
    zeit: Instant,
    wert: Arc<dyn Any + Send + Sync>,
}

static CACHE: LazyLock<Mutex<HashMap<String, Eintrag>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// Zaehler fuer den Hot Cache (hotcache.rs): `HART` steigt, wenn sich Einstellungen oder Stammdaten aendern (alte Antworten
/// duerfen dann nicht mehr ausgeliefert werden), `DATEN` steigt zusaetzlich bei neuen Messdaten (alte Antworten duerfen noch
/// kurz ausgeliefert werden, bis die neue Berechnung fertig ist).
static GEN_HART: AtomicU64 = AtomicU64::new(0);
static GEN_DATEN: AtomicU64 = AtomicU64::new(0);

pub mod cache {
    use super::*;

    /// Stand der beiden Zaehler (hart, daten), siehe `clear` und `clear_daten`.
    pub fn generation() -> (u64, u64) {
        (
            GEN_HART.load(AtomicOrdering::SeqCst),
            GEN_DATEN.load(AtomicOrdering::SeqCst),
        )
    }

    /// Neue Messdaten oder eine zeitabhaengige Aenderung (z. B. ein Geraet gilt jetzt als nicht erreichbar): Der Zwischenspeicher
    /// wird geleert, fertige Antworten des Hot Cache bleiben aber noch auslieferbar, bis ihre Neuberechnung fertig ist.
    pub fn clear_daten() {
        GEN_DATEN.fetch_add(1, AtomicOrdering::SeqCst);
        CACHE.lock().unwrap().clear();
    }

    pub fn try_get<T: Clone + Send + Sync + 'static>(key: &str, sekunden: i64) -> Option<T> {
        let c = CACHE.lock().unwrap();
        let e = c.get(&key.to_lowercase())?;
        if e.zeit.elapsed().as_secs_f64() < sekunden as f64 {
            e.wert.downcast_ref::<T>().cloned()
        } else {
            None
        }
    }

    pub fn put<T: Send + Sync + 'static>(key: &str, wert: T) {
        let mut c = CACHE.lock().unwrap();
        if c.len() > 300 {
            c.clear();
        }
        c.insert(
            key.to_lowercase(),
            Eintrag {
                zeit: Instant::now(),
                wert: Arc::new(wert),
            },
        );
    }

    pub fn get<T: Clone + Send + Sync + 'static, F: FnOnce() -> T>(
        key: &str,
        sekunden: i64,
        erzeuge: F,
    ) -> T {
        if let Some(v) = try_get::<T>(key, sekunden) {
            crate::zeit::zwischenspeicher(true);
            return v;
        }
        crate::zeit::zwischenspeicher(false);
        let w = crate::zeit::schritt(
            &format!("Berechnung {}", crate::zeit::schluessel_name(key)),
            erzeuge,
        );
        put(key, w.clone());
        w
    }

    /// Wie get, aber die Erzeugung darf scheitern (dann wird nichts gespeichert).
    pub fn get_r<T: Clone + Send + Sync + 'static, E, F: FnOnce() -> Result<T, E>>(
        key: &str,
        sekunden: i64,
        erzeuge: F,
    ) -> Result<T, E> {
        if let Some(v) = try_get::<T>(key, sekunden) {
            crate::zeit::zwischenspeicher(true);
            return Ok(v);
        }
        crate::zeit::zwischenspeicher(false);
        let w = crate::zeit::schritt(
            &format!("Berechnung {}", crate::zeit::schluessel_name(key)),
            erzeuge,
        )?;
        put(key, w.clone());
        Ok(w)
    }

    pub fn remove(key: &str) {
        CACHE.lock().unwrap().remove(&key.to_lowercase());
    }

    /// Alles verwerfen (Einstellungen, Stammdaten oder Zuordnungen wurden geaendert): Auch fertige Antworten des Hot Cache
    /// gelten sofort als ungueltig und werden im Hintergrund neu berechnet.
    pub fn clear() {
        GEN_HART.fetch_add(1, AtomicOrdering::SeqCst);
        GEN_DATEN.fetch_add(1, AtomicOrdering::SeqCst);
        CACHE.lock().unwrap().clear();
    }
}

// ---------------- Kennwoerter schuetzen ----------------

/// Kennwort schuetzen: "dpapi:" plus Hexwert (Windows, gebunden an diesen Rechner) oder "key:" plus Hexwert
/// (andere Systeme, Schluesseldatei `geheimnis.key` im Ordner der Anwendung). Leer bleibt leer.
pub fn protect_text(klartext: &str) -> Result<String, String> {
    if klartext.is_empty() {
        return Ok(String::new());
    }
    geheim::schuetzen(klartext)
}

pub fn unprotect_text(geschuetzt: &str) -> Result<String, String> {
    if geschuetzt.is_empty() {
        return Ok(String::new());
    }
    geheim::lesen(geschuetzt)
}

#[cfg(windows)]
mod geheim {
    use super::*;

    #[repr(C)]
    struct Blob {
        cb: u32,
        pb: *mut u8,
    }

    #[link(name = "crypt32")]
    extern "system" {
        fn CryptProtectData(
            inb: *const Blob,
            desc: *const u16,
            ent: *const Blob,
            res: *const u8,
            prompt: *const u8,
            flags: u32,
            out: *mut Blob,
        ) -> i32;
        fn CryptUnprotectData(
            inb: *const Blob,
            desc: *mut *mut u16,
            ent: *const Blob,
            res: *const u8,
            prompt: *const u8,
            flags: u32,
            out: *mut Blob,
        ) -> i32;
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LocalFree(p: *mut u8) -> *mut u8;
    }

    const LOCAL_MACHINE: u32 = 0x4;
    const UI_FORBIDDEN: u32 = 0x1;

    pub fn schuetzen(klartext: &str) -> Result<String, String> {
        let mut roh: Vec<u8> = klartext.as_bytes().to_vec();
        let inb = Blob {
            cb: roh.len() as u32,
            pb: roh.as_mut_ptr(),
        };
        let mut out = Blob {
            cb: 0,
            pb: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptProtectData(
                &inb,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                LOCAL_MACHINE | UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err("Das Kennwort konnte nicht mit DPAPI geschuetzt werden.".into());
        }
        let b = unsafe { std::slice::from_raw_parts(out.pb, out.cb as usize).to_vec() };
        unsafe { LocalFree(out.pb) };
        Ok(format!("dpapi:{}", hex(&b)))
    }

    pub fn lesen(g: &str) -> Result<String, String> {
        let h = g.strip_prefix("dpapi:").ok_or("Das Kennwort wurde auf einem anderen System geschuetzt und muss neu eingegeben werden.")?;
        let mut roh = from_hex(h)?;
        let inb = Blob {
            cb: roh.len() as u32,
            pb: roh.as_mut_ptr(),
        };
        let mut out = Blob {
            cb: 0,
            pb: std::ptr::null_mut(),
        };
        let ok = unsafe {
            CryptUnprotectData(
                &inb,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
                UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err("Das Kennwort konnte nicht entschluesselt werden (anderer Rechner oder anderes Konto). Bitte neu eingeben.".into());
        }
        let b = unsafe { std::slice::from_raw_parts(out.pb, out.cb as usize).to_vec() };
        unsafe { LocalFree(out.pb) };
        String::from_utf8(b).map_err(|e| e.to_string())
    }
}

#[cfg(not(windows))]
mod geheim {
    use super::*;
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};
    use rand::RngExt;

    fn schluessel() -> Result<[u8; 32], String> {
        let ordner = CFG.ordner();
        let pfad = std::path::Path::new(if ordner.is_empty() { "." } else { &ordner })
            .join("geheimnis.key");
        if let Ok(t) = std::fs::read_to_string(&pfad) {
            if let Ok(b) = from_hex(t.trim()) {
                if b.len() == 32 {
                    let mut k = [0u8; 32];
                    k.copy_from_slice(&b);
                    return Ok(k);
                }
            }
        }
        let mut k = [0u8; 32];
        rand::rng().fill(&mut k);
        schreibe_privat(&pfad, hex(&k).as_bytes())
            .map_err(|e| format!("Die Schluesseldatei konnte nicht angelegt werden: {}", e))?;
        Ok(k)
    }

    pub fn schuetzen(klartext: &str) -> Result<String, String> {
        let k = schluessel()?;
        let c = Aes256Gcm::new_from_slice(&k).map_err(|e| e.to_string())?;
        let mut n = [0u8; 12];
        rand::rng().fill(&mut n);
        let ct = c
            .encrypt(Nonce::from_slice(&n), klartext.as_bytes())
            .map_err(|_| "Verschluesselung fehlgeschlagen.".to_string())?;
        let mut all = n.to_vec();
        all.extend(ct);
        Ok(format!("key:{}", hex(&all)))
    }

    pub fn lesen(g: &str) -> Result<String, String> {
        let h = g.strip_prefix("key:").ok_or("Das Kennwort wurde auf einem anderen System geschuetzt und muss neu eingegeben werden.")?;
        let all = from_hex(h)?;
        if all.len() < 13 {
            return Err("Ungueltiger Wert.".into());
        }
        let k = schluessel()?;
        let c = Aes256Gcm::new_from_slice(&k).map_err(|e| e.to_string())?;
        let pt = c.decrypt(Nonce::from_slice(&all[..12]), &all[12..]).map_err(|_| "Das Kennwort konnte nicht entschluesselt werden (Schluesseldatei geaendert). Bitte neu eingeben.".to_string())?;
        String::from_utf8(pt).map_err(|e| e.to_string())
    }
}

/// Ob ein gespeicherter Wert schon geschuetzt ist.
pub fn ist_geschuetzt(w: &str) -> bool {
    w.starts_with("dpapi:") || w.starts_with("key:")
}

/// Einfache Pruefung einer E-Mail-Adresse.
pub fn mailadresse_ok(a: &str) -> bool {
    rx(r#"^[^@\s<>",;()\[\]\\]+@[^@\s<>",;()\[\]\\]+\.[^@\s<>",;()\[\]\\]+$"#).is_match(a)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protokollzeilen_bleiben_einzeilig() {
        assert_eq!(einzeilig("ganz normal äöü"), "ganz normal äöü");
        assert_eq!(
            einzeilig("GET /x\r\n2026-01-01 00:00:00 [INFO] Angemeldet: admin"),
            "GET /x\\n2026-01-01 00:00:00 [INFO] Angemeldet: admin"
        );
        assert_eq!(einzeilig("a\tb\u{0}c\u{1b}[31m"), "a b?c?[31m");
        assert_eq!(einzeilig("x\u{202e}y\u{2028}z"), "x?y?z");
    }

    #[test]
    fn protokoll_stufen_und_zeilen() {
        use log::Stufe;
        assert_eq!(Stufe::aus_text("info"), Stufe::Info);
        assert_eq!(Stufe::aus_text("WARN"), Stufe::Warn);
        assert_eq!(Stufe::aus_text("Warning"), Stufe::Warn);
        assert_eq!(Stufe::aus_text("FEHLER"), Stufe::Fehler);
        assert_eq!(Stufe::aus_text("error"), Stufe::Fehler);
        assert_eq!(Stufe::aus_text("irgendwas"), Stufe::Info);
        let zeit = NaiveDate::from_ymd_opt(2026, 3, 2)
            .unwrap()
            .and_hms_opt(7, 15, 42)
            .unwrap();
        // Format der Zeile bleibt: Zeit, [STUFE], Text (so liest es die Oberflaeche in livelog.rs)
        assert_eq!(
            log::zeile(zeit, Stufe::Warn, "Druckserver: Test"),
            "2026-03-02 07:15:42 [WARN] Druckserver: Test"
        );
        // und bleibt eine Zeile, auch wenn der Text einen Umbruch enthaelt
        assert_eq!(
            log::zeile(zeit, Stufe::Info, "a\n2026-01-01 00:00:00 [INFO] b"),
            "2026-03-02 07:15:42 [INFO] a\\n2026-01-01 00:00:00 [INFO] b"
        );
    }

    #[test]
    fn protokollfelder() {
        assert_eq!(
            log::felder(&[
                ("ID", "12"),
                ("Drucker", "HP LaserJet"),
                ("Benutzer", "mueller")
            ]),
            "ID=12, Drucker=\"HP LaserJet\", Benutzer=mueller"
        );
        // Leere Werte, Komma, Gleichheitszeichen, Anfuehrungszeichen und Rueckstrich werden eindeutig maskiert
        assert_eq!(
            log::felder(&[
                ("A", ""),
                ("B", "x,y"),
                ("C", "a=b"),
                ("D", "sag \"hallo\""),
                ("E", r"\\srv\pq")
            ]),
            r#"A="", B="x,y", C="a=b", D="sag \"hallo\"", E="\\\\srv\\pq""#
        );
        assert_eq!(log::felder(&[]), "");
        // Ein Umbruch im Wert wird erst in der Zeile unschaedlich gemacht (einzeilig), das Anfuehrungszeichen bleibt davor
        let t = log::felder(&[("Dokument", "a\nb")]);
        assert_eq!(einzeilig(&t), "Dokument=\"a\\nb\"");
    }

    #[test]
    fn protokoll_wechsel() {
        let mut w = log::Wechsel::default();
        assert!(w.geaendert("lauf", "ok"), "erste Meldung ist neu");
        assert!(
            !w.geaendert("lauf", "ok"),
            "gleicher Zustand: nichts melden"
        );
        assert!(w.geaendert("lauf", "fehler|x"), "anderer Zustand: melden");
        assert!(!w.geaendert("lauf", "fehler|x"));
        assert!(
            w.geaendert("lauf", "fehler|y"),
            "anderer Fehlertext: melden"
        );
        // Schluessel sind unabhaengig
        assert!(w.geaendert("ad", "fehler|x"));
        // Nach dem Vergessen gilt derselbe Zustand wieder als neu
        w.vergessen("lauf");
        assert!(!w.bekannt("lauf"));
        assert!(w.geaendert("lauf", "fehler|y"));
        // Mehrere auf einmal vergessen
        assert!(w.geaendert("auftrag:1", "x"));
        assert!(w.geaendert("auftrag:2", "x"));
        w.vergessen_wenn(|k| k.starts_with("auftrag:") && k != "auftrag:2");
        assert!(!w.bekannt("auftrag:1"));
        assert!(w.bekannt("auftrag:2"));
        assert!(w.bekannt("ad"));
    }

    #[test]
    fn systemprogramme() {
        // Unbekannte Programme bleiben beim Namen (unter Linux immer)
        assert_eq!(
            systemprogramm("gibt-es-sicher-nicht"),
            std::path::PathBuf::from("gibt-es-sicher-nicht")
        );
        #[cfg(windows)]
        {
            let p = systemprogramm("icacls.exe");
            assert!(p.is_absolute(), "{}", p.display());
            assert!(systemprogramm("powershell.exe").is_absolute());
            assert!(systemprogramm("hostname").is_absolute());
        }
    }

    #[test]
    fn vertrauliche_dateien() {
        let ordner = std::env::temp_dir().join(format!("ps-privat-{}", std::process::id()));
        let unter = ordner.join("neu");
        ordner_privat_anlegen(&unter);
        assert!(unter.is_dir());
        let datei = unter.join("geheim.txt");
        // Eine vorhandene, zu offen angelegte Datei wird vor dem Schreiben eingeschraenkt
        std::fs::write(&datei, "alt").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&datei, std::fs::Permissions::from_mode(0o644)).unwrap();
        }
        schreibe_privat(&datei, b"neu").unwrap();
        assert_eq!(std::fs::read_to_string(&datei).unwrap(), "neu");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let modus =
                |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!(modus(&datei), 0o600);
            assert_eq!(modus(&unter), 0o700);
        }
        let _ = std::fs::remove_dir_all(&ordner);
    }
}
