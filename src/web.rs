//! Antworten senden, Anfragen lesen, statische Dateien aus den eingebetteten Ressourcen.

use std::collections::HashMap;
use std::io::Read;
use std::net::IpAddr;
use std::sync::LazyLock;
use std::time::Duration;

use rust_embed::RustEmbed;
use sha2::{Digest, Sha256};
use tiny_http::{Header, Request, Response, StatusCode};

use crate::annahme::{self, Laufend};
use crate::util::{self, Qs};
use crate::{Err, Map, R, V};

pub const ANFRAGE_KOPF: &str = "X-DS-Anfrage";

/// Groesster Inhalt einer Anfrage (JSON der Oberflaeche, hochgeladene Zertifikatsdateien als Base64)
pub const MAX_INHALT: usize = 262_144;
/// So lange darf der Client fuer den Inhalt einer Anfrage brauchen
const FRIST_INHALT: Duration = Duration::from_secs(30);
/// Antworten bis zu dieser Groesse sendet der Arbeitsfaden selbst
const ANTWORT_DIREKT: u64 = 16 * 1024;

/// Name dieses Rechners, klein geschrieben (einmal ermittelt)
static RECHNER: LazyLock<String> =
    LazyLock::new(|| crate::server::rechnername().trim().to_lowercase());

#[derive(RustEmbed)]
#[folder = "web/"]
struct WebDateien;

/// Eine angenommene Anfrage samt Antwortmoeglichkeit.
pub struct Ctx {
    req: Option<Request>,
    /// Verbindung des Clients in der Annahme (Fristen). Solange dieser Wert lebt, gilt die Anfrage als in Arbeit;
    /// None, sobald die Antwort gesendet ist oder ihr Senden an einen eigenen Faden abgegeben wurde.
    verb: Option<Laufend>,
    /// Der Host-Kopf nennt diesen Rechner selbst (localhost, Schleifenadresse, Rechnername)
    host_eigen: bool,
    pub methode: String,
    pub pfad: String,
    pub roh_url: String,
    pub qs: Qs,
    pub kopf: HashMap<String, String>,
    pub remote: Option<IpAddr>,
    pub lokal_ip: Option<IpAddr>,
    pub sicher: bool,
    pub antwort_kopf: Vec<(String, String)>,
    pub gesendet: bool,
}

fn mime(ext: &str) -> Option<&'static str> {
    Some(match ext {
        "html" => "text/html; charset=utf-8",
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "ico" => "image/x-icon",
        "json" => "application/json; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "woff2" => "font/woff2",
        _ => return None,
    })
}

/// Rechnername aus dem Host-Kopf: ohne Port, klein geschrieben, IPv6-Adressen ohne eckige Klammern.
pub fn host_name(kopf: &str) -> String {
    let h = kopf.trim().to_lowercase();
    if let Some(rest) = h.strip_prefix('[') {
        return rest.split(']').next().unwrap_or("").to_string();
    }
    match h.rfind(':') {
        Some(p) if h[p + 1..].chars().all(|c| c.is_ascii_digit()) => h[..p].to_string(),
        _ => h,
    }
}

/// Nennt der Host-Kopf diesen Rechner selbst? Nur dann gilt eine Anfrage von der Schleifenadresse als "vom Server selbst".
/// Ohne diese Pruefung koennte eine fremde Webseite, deren Name auf 127.0.0.1 zeigt (DNS-Rebinding), im Browser eines
/// Benutzers am Server als lokaler Zugriff auftreten. Ein fehlender Host-Kopf kommt nie aus einem Browser und ist erlaubt.
pub fn host_ist_eigen(name: &str, rechner: &str, domaenen: &[String]) -> bool {
    if name.is_empty() || name == "localhost" {
        return true;
    }
    if let Ok(ip) = name.parse::<IpAddr>() {
        return ip.is_loopback();
    }
    let kurz = rechner.split('.').next().unwrap_or("");
    if kurz.is_empty() {
        return false;
    }
    if name == kurz || name == rechner {
        return true;
    }
    domaenen
        .iter()
        .any(|d| !d.is_empty() && name == format!("{}.{}", kurz, d.to_lowercase()))
}

/// Fuer den Betrieb ohne Anmeldung (--auth Keine): Der Server antwortet nur unter einer IP-Adresse, localhost oder dem
/// eigenen Rechnernamen (auch mit Domaene). Unter einem fremden Namen (DNS-Rebinding) gibt es keine Daten.
pub fn host_bekannt(name: &str, rechner: &str) -> bool {
    if name.is_empty() || name == "localhost" || name.parse::<IpAddr>().is_ok() {
        return true;
    }
    let kurz = rechner.split('.').next().unwrap_or("");
    !kurz.is_empty() && name.split('.').next() == Some(kurz)
}

impl Ctx {
    /// Anfrage des HTTP-Servers uebernehmen. None, wenn sie nicht ueber die Annahme der Verbindungen kam (direkter Zugriff
    /// auf den inneren Port) oder ihre Verbindung inzwischen geschlossen ist; sie ist dann schon beantwortet.
    pub fn neu(req: Request) -> Option<Ctx> {
        let verb = match annahme::fuer_anfrage(req.remote_addr()) {
            Some(v) => v,
            None => {
                let _ = req.respond(Response::empty(StatusCode(403)));
                return None;
            }
        };
        let laufend = verb.anfrage_beginnt()?;
        let roh_url = req.url().to_string();
        let (pfad, q) = match roh_url.find('?') {
            Some(p) => (roh_url[..p].to_string(), roh_url[p + 1..].to_string()),
            None => (roh_url.clone(), String::new()),
        };
        let mut kopf = HashMap::new();
        for h in req.headers() {
            kopf.insert(
                h.field.as_str().as_str().to_lowercase(),
                h.value.as_str().to_string(),
            );
        }
        let remote = verb.remote.ip();
        // Nur fuer Anfragen von der Schleifenadresse von Belang (und nur dann wird die Domaene gebraucht)
        let host_eigen = remote.is_loopback() && {
            let name = host_name(kopf.get("host").map(|x| x.as_str()).unwrap_or(""));
            host_ist_eigen(&name, &RECHNER, &[])
                || host_ist_eigen(
                    &name,
                    &RECHNER,
                    &[crate::anmeldung::domaene(&crate::anmeldung::konfig())],
                )
        };
        Some(Ctx {
            methode: req.method().as_str().to_uppercase(),
            pfad: entpfad(&pfad),
            roh_url,
            qs: Qs::parse(&q),
            kopf,
            remote: Some(remote),
            lokal_ip: None,
            sicher: verb.sicher,
            antwort_kopf: Vec::new(),
            gesendet: false,
            host_eigen,
            verb: Some(laufend),
            req: Some(req),
        })
    }

    pub fn kopf(&self, name: &str) -> String {
        self.kopf
            .get(&name.to_lowercase())
            .cloned()
            .unwrap_or_default()
    }

    /// Zugriff von diesem Rechner selbst (Schleifenadresse und eigener Name im Host-Kopf)
    pub fn ist_lokal(&self) -> bool {
        match self.remote {
            Some(ip) => {
                (ip.is_loopback() && self.host_eigen)
                    || self.lokal_ip.map(|l| l == ip).unwrap_or(false)
            }
            None => false,
        }
    }

    pub fn ist_loopback(&self) -> bool {
        self.host_eigen && self.remote.map(|ip| ip.is_loopback()).unwrap_or(false)
    }

    /// Fuer den Betrieb ohne Anmeldung: Ist der Name im Host-Kopf eine IP-Adresse, localhost oder dieser Rechner?
    pub fn host_bekannt(&self) -> bool {
        host_bekannt(&host_name(&self.host()), &RECHNER)
    }

    pub fn ip(&self) -> String {
        self.remote.map(|i| i.to_string()).unwrap_or_default()
    }

    pub fn host(&self) -> String {
        self.kopf("host")
    }

    pub fn cookie(&self, name: &str) -> String {
        for teil in self.kopf("cookie").split(';') {
            let t = teil.trim();
            if let Some(p) = t.find('=') {
                if t[..p].trim() == name {
                    return t[p + 1..].trim().to_string();
                }
            }
        }
        String::new()
    }

    pub fn add_kopf(&mut self, k: &str, v: &str) {
        self.antwort_kopf.push((k.to_string(), v.to_string()));
    }

    // ---------------------------- Antworten senden ----------------------------
    pub fn send_bytes(&mut self, bytes: Vec<u8>, typ: &str, status: u16, kopf: &[(&str, &str)]) {
        if self.gesendet {
            return;
        }
        self.gesendet = true;
        let req = match self.req.take() {
            Some(r) => r,
            None => return,
        };
        let groesse = bytes.len() as u64;
        let mut res = Response::from_data(bytes).with_status_code(StatusCode(status));
        let mut set = |k: &str, v: &str| {
            if let Ok(h) = Header::from_bytes(k.as_bytes(), v.as_bytes()) {
                res.add_header(h);
            }
        };
        set("Content-Type", typ);
        sicherheitskopf(&mut set);
        for (k, v) in kopf {
            set(k, v);
        }
        for (k, v) in &self.antwort_kopf {
            set(k, v);
        }
        // Holt der Client die Antwort nicht ab, schliesst die Annahme die Verbindung nach dieser Frist
        // (eine Minute und zusaetzlich eine Sekunde je 4 KB)
        let laufend = self.verb.take();
        if let Some(v) = &laufend {
            v.frist(Some(Duration::from_secs(60 + groesse / 4096)));
        }
        // Kleine Antworten passen immer in die Puffer der Verbindung. Grosse sendet ein eigener Faden: Der Arbeitsfaden
        // ist sofort wieder frei, auch wenn der Client die Antwort langsam oder gar nicht abholt.
        if groesse <= ANTWORT_DIREKT {
            let _ = req.respond(res);
            return;
        }
        let paket = std::sync::Mutex::new(Some((req, res, laufend)));
        let paket = std::sync::Arc::new(paket);
        let fuer_faden = paket.clone();
        let faden = std::thread::Builder::new()
            .name("antwort".into())
            .stack_size(256 * 1024)
            .spawn(move || {
                let p = fuer_faden.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some((req, res, _laufend)) = p {
                    let _ = req.respond(res);
                }
            });
        if faden.is_err() {
            // Kein weiterer Faden moeglich: dann eben hier senden
            let p = paket.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some((req, res, _laufend)) = p {
                let _ = req.respond(res);
            }
        }
    }

    pub fn send_json(&mut self, v: &V) {
        self.send_json_status(v, 200)
    }

    pub fn send_json_status(&mut self, v: &V, status: u16) {
        let text = serde_json::to_string(v).unwrap_or_else(|_| "null".into());
        self.send_bytes(
            text.into_bytes(),
            "application/json; charset=utf-8",
            status,
            &[("Cache-Control", "no-store")],
        );
    }

    pub fn send_fehler(&mut self, status: u16, text: &str) {
        self.send_json_status(&serde_json::json!({ "fehler": text }), status);
    }

    pub fn send_text(&mut self, text: String, typ: &str, status: u16) {
        self.send_bytes(
            text.into_bytes(),
            typ,
            status,
            &[("Cache-Control", "no-store")],
        );
    }

    /// Weiterleitung von HTTP auf HTTPS (307: Methode und Inhalt bleiben erhalten, wird nicht dauerhaft gemerkt).
    /// Das Ziel ist immer dieser Server: Rechnername aus dem Host-Kopf (nur gueltige Namen), Pfad der Anfrage.
    pub fn send_https_umleitung(&mut self, port: u16) {
        let h = host_name(&self.host());
        let ist_v6 = h.parse::<std::net::Ipv6Addr>().is_ok();
        if !ist_v6 && !util::is_match(&h, r"^[a-z0-9]([a-z0-9._-]{0,253}[a-z0-9])?$") {
            return self.send_fehler(
                400,
                "Dieser Server ist nur ueber HTTPS erreichbar. Der Servername (Host) der Anfrage fehlt oder ist ungueltig.",
            );
        }
        let mut ziel = if ist_v6 {
            format!("https://[{}]", h)
        } else {
            format!("https://{}", h)
        };
        if port != 443 {
            ziel.push_str(&format!(":{}", port));
        }
        // Nur ein Pfad auf diesem Server, nie eine vollstaendige Adresse aus der Anfragezeile
        if self.roh_url.starts_with('/') && !util::is_match(&self.roh_url, r"[\x00-\x20\\]") {
            ziel.push_str(&self.roh_url);
        } else {
            ziel.push('/');
        }
        self.send_bytes(
            Vec::new(),
            "text/plain",
            307,
            &[("Location", &ziel), ("Cache-Control", "no-store")],
        );
    }

    /// Inhalt der Anfrage als Text (hoechstens 256 KB). Der Client hat dafuer eine feste Frist; sendet er den
    /// angekuendigten Inhalt nicht, schliesst die Annahme die Verbindung und der Arbeitsfaden wird wieder frei.
    pub fn lies_body(&mut self) -> R<String> {
        let req = match self.req.as_mut() {
            Some(r) => r,
            None => return Ok(String::new()),
        };
        if req.body_length().is_some_and(|n| n > MAX_INHALT) {
            return Err(Err::status("Die Anfrage ist zu gross.", 413));
        }
        if let Some(v) = &self.verb {
            v.frist(Some(FRIST_INHALT));
        }
        let mut buf = Vec::new();
        let r = req
            .as_reader()
            .take(MAX_INHALT as u64 + 1)
            .read_to_end(&mut buf);
        if let Some(v) = &self.verb {
            v.frist(None);
        }
        let n = r.map_err(|_| {
            Err::status(
                "Der Inhalt der Anfrage ist nicht vollstaendig angekommen.",
                400,
            )
        })?;
        if n > MAX_INHALT {
            return Err(Err::status("Die Anfrage ist zu gross.", 413));
        }
        Ok(String::from_utf8_lossy(&buf).into_owned())
    }

    /// Inhalt der Anfrage als JSON-Objekt (None bei leerem Inhalt).
    pub fn lies_json(&mut self) -> R<Option<Map<String, V>>> {
        let text = self.lies_body()?;
        if text.trim().is_empty() {
            return Ok(None);
        }
        match serde_json::from_str::<V>(&text) {
            Ok(V::Object(o)) => Ok(Some(o)),
            Ok(V::Null) => Ok(None),
            _ => Err(Err::status(
                "Der Inhalt der Anfrage ist kein gueltiges JSON.",
                400,
            )),
        }
    }

    /// Schreibende Anfragen nur aus der eigenen Oberflaeche: eigener Kopf (loest im Browser eine Vorabpruefung aus,
    /// die dieser Server nicht beantwortet) und, falls vorhanden, passende Herkunft. Browser melden ausserdem selbst,
    /// woher eine Anfrage stammt (Sec-Fetch-Site): alles ausser der eigenen Seite wird abgelehnt.
    pub fn test_anfragekopf(&self) -> bool {
        if self.kopf(ANFRAGE_KOPF) != "1" {
            return false;
        }
        let o = self.kopf("origin");
        if !o.is_empty() {
            let auth = o
                .split("://")
                .nth(1)
                .unwrap_or("")
                .trim_end_matches('/')
                .to_lowercase();
            if auth != self.host().to_lowercase() {
                return false;
            }
        }
        let sfs = self.kopf("sec-fetch-site").trim().to_lowercase();
        sfs.is_empty() || sfs == "same-origin" || sfs == "none"
    }

    // ---------------------------- Statische Dateien ----------------------------
    pub fn send_datei(&mut self) {
        if self.methode != "GET" {
            return self.send_fehler(405, "Methode nicht erlaubt.");
        }
        let mut rel = self.pfad.trim_start_matches('/').to_string();
        if rel.is_empty() {
            rel = "index.html".into();
        }
        if util::is_match(&rel, r#"[\x00-\x1f\\:*?"<>|]"#) || rel.contains("..") {
            return self.send_fehler(404, "Nicht gefunden.");
        }
        let ext = rel.rsplit('.').next().unwrap_or("").to_lowercase();
        let typ = mime(&ext);
        let datei = typ.and_then(|_| WebDateien::get(&rel));
        let (datei, typ) = match (datei, typ) {
            (Some(d), Some(t)) => (d, t),
            _ => return self.send_fehler(404, "Nicht gefunden."),
        };
        let bytes = datei.data.into_owned();
        let etag = format!("\"{}\"", &util::hex(&Sha256::digest(&bytes))[..16]);
        if self.kopf("if-none-match") == etag {
            return self.send_bytes(Vec::new(), typ, 304, &[("ETag", &etag)]);
        }
        self.send_bytes(
            bytes,
            typ,
            200,
            &[("ETag", &etag), ("Cache-Control", "no-cache")],
        );
    }
}

/// Koepfe jeder Antwort. HSTS (Strict-Transport-Security) wird bewusst nicht gesetzt: Es gilt je Rechnername fuer alle
/// Ports und wuerde den HTTP-Port dieses Servers (Umleitung) und andere HTTP-Dienste desselben Rechners unerreichbar machen.
fn sicherheitskopf(set: &mut dyn FnMut(&str, &str)) {
    // Der HTTP-Server nennt sonst seine Bibliothek; Art und Version der Software gehen Fremde nichts an
    set("Server", "PrintStat");
    set("X-Content-Type-Options", "nosniff");
    set("X-Frame-Options", "DENY");
    set("Referrer-Policy", "no-referrer");
    set("Cross-Origin-Opener-Policy", "same-origin");
    set("Cross-Origin-Resource-Policy", "same-origin");
    set("X-Permitted-Cross-Domain-Policies", "none");
    set(
        "Permissions-Policy",
        "accelerometer=(), camera=(), geolocation=(), gyroscope=(), magnetometer=(), microphone=(), payment=(), usb=()",
    );
    set(
        "Content-Security-Policy",
        "default-src 'self'; img-src 'self' data:; style-src 'self' 'unsafe-inline'; script-src 'self'; object-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
    );
}

impl Drop for Ctx {
    fn drop(&mut self) {
        // Eine unbeantwortete Anfrage beantwortet der HTTP-Server beim Verwerfen selbst; danach ist die Verbindung wieder frei
        drop(self.req.take());
        drop(self.verb.take());
    }
}

fn entpfad(p: &str) -> String {
    percent_encoding::percent_decode_str(p)
        .decode_utf8_lossy()
        .into_owned()
}

/// Namen aller eingebetteten Dateien der Oberflaeche.
pub fn web_namen() -> Vec<String> {
    WebDateien::iter().map(|x| x.to_string()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_kopf_zerlegen() {
        assert_eq!(host_name("Server01:8080"), "server01");
        assert_eq!(
            host_name("server01.firma.example"),
            "server01.firma.example"
        );
        assert_eq!(host_name("[::1]:8443"), "::1");
        assert_eq!(host_name(" 127.0.0.1:80 "), "127.0.0.1");
        assert_eq!(host_name(""), "");
    }

    #[test]
    fn lokaler_zugriff_nur_unter_eigenem_namen() {
        let dom = vec!["firma.example".to_string()];
        for gut in [
            "",
            "localhost",
            "127.0.0.1",
            "127.0.0.2",
            "::1",
            "server01",
            "server01.firma.example",
        ] {
            assert!(host_ist_eigen(gut, "server01", &dom), "{gut}");
        }
        // Fremde Namen, auch wenn sie auf die Schleifenadresse zeigen (DNS-Rebinding), und andere Adressen
        for fremd in [
            "boese.example",
            "server01.boese.example",
            "localhost.boese.example",
            "192.168.1.5",
            "server02",
        ] {
            assert!(!host_ist_eigen(fremd, "server01", &dom), "{fremd}");
        }
        // Ohne bekannten Rechnernamen gelten nur localhost und die Schleifenadresse
        assert!(!host_ist_eigen("server01", "", &dom));
        assert!(host_ist_eigen("localhost", "", &dom));
    }

    #[test]
    fn ohne_anmeldung_nur_bekannte_namen() {
        for gut in [
            "",
            "localhost",
            "10.1.2.3",
            "::1",
            "server01",
            "server01.firma.example",
        ] {
            assert!(host_bekannt(gut, "server01"), "{gut}");
        }
        for fremd in [
            "boese.example",
            "printstat.boese.example",
            "localhost.boese.example",
        ] {
            assert!(!host_bekannt(fremd, "server01"), "{fremd}");
        }
        assert!(!host_bekannt("server01", ""));
    }
}
