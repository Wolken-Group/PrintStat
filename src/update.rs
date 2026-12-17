//! Aktualisierung des Programms ueber GitHub-Releases.
//!
//! Ablauf: Das neueste Release des Repositorys wird ueber die GitHub-API gelesen (bei privaten Repositories mit einem
//! Token), das Paket `printstat-<Tag>-<Plattform>.zip` geladen, seine SHA-256-Pruefsumme (von GitHub als `digest` am Anhang
//! gemeldet) und das enthaltene Programm geprueft (`printstat version` muss die neue Version nennen) und dann ausgetauscht:
//!  - Linux: Die Datei wird atomar ersetzt (die alte bleibt als `printstat.alt` erhalten), der Server faehrt geordnet herunter
//!    und startet sich im selben Prozess mit dem neuen Programm neu (`exec`). Das geht auch in der abgeschotteten systemd-Einheit,
//!    die keinen Zugriff auf `systemctl` hat.
//!  - Windows: Eine einmalige Aufgabe (SYSTEM) startet das neue Programm mit dem Befehl `update-anwenden`. Es beendet den
//!    Server, tauscht die Datei aus, startet die Aufgabe des Servers und stellt bei einem Fehlschlag die alte Version wieder her.
//!
//! Der Token wird geschuetzt gespeichert (wie das SMTP-Kennwort), nie an den Browser gesendet und nie an andere Hosts als
//! `api.github.com` weitergegeben (auch nicht bei Weiterleitungen auf die Download-Adresse von GitHub).

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};

use crate::args::Argumente;
use crate::cfg::CFG;
use crate::util::{self, log, Jx};
use crate::web::Ctx;
use crate::{bail, einst, info, json, Err, Map, R, V};

pub const STANDARD_REPO: &str = "Wolken-Group/PrintStat";
const API_BASIS: &str = "https://api.github.com";
/// Hoechste Groesse des Pakets und des darin enthaltenen Programms.
const MAX_PAKET: u64 = 150 * 1024 * 1024;
const MAX_PROGRAMM: u64 = 200 * 1024 * 1024;
/// Zwischen zwei automatischen Pruefungen (nur beim Aufruf der Oberflaeche), nach einem Fehler kuerzer.
const PRUEF_INTERVALL: Duration = Duration::from_secs(24 * 3600);
const PRUEF_INTERVALL_FEHLER: Duration = Duration::from_secs(3600);
/// Name der einmaligen Aufgabe (Windows), die den Austausch ausfuehrt.
#[cfg(windows)]
const HILFSAUFGABE: &str = "PrintStatUpdate";

// ---------------------------- Zustand ----------------------------

#[derive(Clone, Default, Debug)]
pub struct Paket {
    pub id: u64,
    pub name: String,
    pub groesse: u64,
    pub sha256: String,
}

#[derive(Clone, Default, Debug)]
pub struct Release {
    pub tag: String,
    pub version: String,
    pub name: String,
    pub notizen: String,
    pub url: String,
    pub veroeffentlicht: String,
    pub paket: Option<Paket>,
}

#[derive(Default)]
struct Zustand {
    geprueft: String,
    geprueft_instant: Option<Instant>,
    letzter_fehler: bool,
    fehler: String,
    release: Option<Release>,
    pruefung_laeuft: bool,
    /// "", "laden", "pruefen", "anwenden", "neustart" oder "fehler"
    phase: String,
    text: String,
    geladen: u64,
    gesamt: u64,
}

static ZUSTAND: LazyLock<Mutex<Zustand>> = LazyLock::new(|| Mutex::new(Zustand::default()));

/// Ein Neustart mit dem neuen Programm ist vorbereitet (Linux): Pfad des Programms. `neustart_falls_geplant` fuehrt ihn aus.
static NEUSTART: Mutex<Option<PathBuf>> = Mutex::new(None);
static NEUSTART_GEPLANT: AtomicBool = AtomicBool::new(false);

fn z() -> MutexGuard<'static, Zustand> {
    ZUSTAND.lock().unwrap_or_else(|e| e.into_inner())
}

fn laeuft_phase(p: &str) -> bool {
    matches!(p, "laden" | "pruefen" | "anwenden" | "neustart")
}

fn phase(p: &str, text: &str) {
    let mut s = z();
    s.phase = p.to_string();
    s.text = text.to_string();
    if p != "laden" {
        s.geladen = 0;
        s.gesamt = 0;
    }
}

// ---------------------------- Einstellungen ----------------------------

/// Wo und wie GitHub abgefragt wird. In Tests zeigt `basis` auf einen lokalen Server (`strikt = false`).
#[derive(Clone)]
struct Quelle {
    basis: String,
    repo: String,
    token: String,
    proxy: String,
    strikt: bool,
}

impl Quelle {
    fn aus_einstellungen() -> Quelle {
        let repo = einst::get("intern.update_repo").trim().to_string();
        let t = einst::get("intern.update_token");
        Quelle {
            basis: API_BASIS.to_string(),
            repo: if repo.is_empty() {
                STANDARD_REPO.to_string()
            } else {
                repo
            },
            token: if t.is_empty() {
                String::new()
            } else {
                util::unprotect_text(&t).unwrap_or_default()
            },
            proxy: einst::get("intern.update_proxy").trim().to_string(),
            strikt: true,
        }
    }
}

pub fn repo_gueltig(r: &str) -> bool {
    util::is_match(
        r,
        r"^[A-Za-z0-9][A-Za-z0-9_.-]{0,99}/[A-Za-z0-9_.-]{1,100}$",
    )
}

pub fn token_gueltig(t: &str) -> bool {
    !t.is_empty()
        && t.len() <= 255
        && t.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn proxy_gueltig(p: &str) -> bool {
    util::is_match(p, r"^https?://[^\s/@]+(:\d{1,5})?/?$")
}

/// Einstellungen speichern: Repository, Proxy, automatische Pruefung, Token (leer = unveraendert).
fn speichern(b: &Map<String, V>, benutzer: &str) -> R<()> {
    let repo = b.s("repo").trim().to_string();
    if !repo.is_empty() && !repo_gueltig(&repo) {
        return Err(Err::user(
            "Das Repository muss die Form Besitzer/Name haben, zum Beispiel Wolken-Group/PrintStat.",
        ));
    }
    let proxy = b.s("proxy").trim().to_string();
    if !proxy.is_empty() && !util::gleich(&proxy, "direkt") && !proxy_gueltig(&proxy) {
        return Err(Err::user(
            "Der Proxy muss die Form http://Server:Port haben (oder \"direkt\" fuer keinen Proxy, leer fuer die Vorgabe des Systems).",
        ));
    }
    let token = b.s("token").trim().to_string();
    if !token.is_empty() && !token_gueltig(&token) {
        return Err(Err::user("Der Token enthaelt ungueltige Zeichen. Erlaubt sind Buchstaben, Ziffern, Unterstrich und Bindestrich."));
    }
    let geschuetzt = if token.is_empty() {
        None
    } else {
        Some(util::protect_text(&token).map_err(|e| {
            Err::user(format!(
                "Der Token konnte nicht geschuetzt gespeichert werden: {}",
                e
            ))
        })?)
    };
    einst::set("intern.update_repo", &repo, benutzer)?;
    einst::set("intern.update_proxy", &proxy, benutzer)?;
    einst::set(
        "intern.update_auto",
        if b.has("auto") && !b.b("auto") {
            "0"
        } else {
            "1"
        },
        benutzer,
    )?;
    if b.b("tokenLoeschen") {
        einst::set("intern.update_token", "", benutzer)?;
    } else if let Some(g) = geschuetzt {
        einst::set("intern.update_token", &g, benutzer)?;
    }
    // Die Aenderung gilt fuer die naechste Pruefung; das alte Ergebnis passt nicht mehr
    let mut s = z();
    s.release = None;
    s.geprueft.clear();
    s.geprueft_instant = None;
    s.fehler.clear();
    s.letzter_fehler = false;
    Ok(())
}

// ---------------------------- Versionen ----------------------------

fn version_teile(v: &str) -> Option<Vec<u64>> {
    let v = v.trim().trim_start_matches(['v', 'V']);
    let teile: Vec<u64> = v
        .split('.')
        .map(|t| t.parse::<u64>().ok())
        .collect::<Option<Vec<u64>>>()?;
    if teile.is_empty() || teile.len() > 4 {
        return None;
    }
    Some(teile)
}

/// Ist `neu` eine hoehere Version als `alt`? Nicht lesbare Versionen gelten nie als neuer.
pub fn ist_neuer(neu: &str, alt: &str) -> bool {
    let (Some(mut n), Some(mut a)) = (version_teile(neu), version_teile(alt)) else {
        return false;
    };
    let len = n.len().max(a.len());
    n.resize(len, 0);
    a.resize(len, 0);
    n > a
}

/// Plattformteil im Namen des Pakets (siehe release.yml).
pub fn plattform() -> Option<&'static str> {
    if cfg!(all(windows, target_arch = "x86_64")) {
        Some("windows-x64")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("linux-x64")
    } else {
        None
    }
}

fn programm_name() -> &'static str {
    if cfg!(windows) {
        "printstat.exe"
    } else {
        "printstat"
    }
}

/// "sha256:<64 Hexziffern>" -> Hexziffern
fn digest_sha256(d: &str) -> Option<String> {
    let h = d.strip_prefix("sha256:")?;
    (h.len() == 64 && h.chars().all(|c| c.is_ascii_hexdigit())).then(|| h.to_lowercase())
}

/// Release aus der Antwort der GitHub-API (`/releases/latest`) fuer die angegebene Plattform.
fn release_aus_json(v: &V, plattform: Option<&str>) -> R<Release> {
    let tag = v.g("tag_name").as_str().unwrap_or("").to_string();
    if version_teile(&tag).is_none() {
        bail!(
            "Das neueste Release hat keine lesbare Versionsnummer (Tag \"{}\").",
            tag.chars().take(40).collect::<String>()
        );
    }
    let mut r = Release {
        version: tag.trim_start_matches(['v', 'V']).to_string(),
        name: util::s(v.g("name")),
        notizen: util::s(v.g("body")).chars().take(4000).collect(),
        url: util::s(v.g("html_url")),
        veroeffentlicht: util::s(v.g("published_at")),
        tag,
        paket: None,
    };
    if !r.url.starts_with("https://") {
        r.url.clear();
    }
    if let (Some(p), Some(liste)) = (plattform, v.g("assets").as_array()) {
        let soll = format!("printstat-{}-{}.zip", r.tag, p);
        for a in liste {
            if util::s(a.g("name")) == soll {
                r.paket = Some(Paket {
                    id: a.g("id").as_u64().unwrap_or(0),
                    name: soll.clone(),
                    groesse: a.g("size").as_u64().unwrap_or(0),
                    sha256: digest_sha256(&util::s(a.g("digest"))).unwrap_or_default(),
                });
                break;
            }
        }
    }
    Ok(r)
}

// ---------------------------- GitHub abfragen ----------------------------

fn agent(q: &Quelle, zeitlimit: u64) -> R<ureq::Agent> {
    let mut cfg = ureq::Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .https_only(q.strikt)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(zeitlimit)))
        .user_agent(format!("PrintStat-Server/{} (Update)", info::VERSION));
    if util::gleich(&q.proxy, "direkt") {
        cfg = cfg.proxy(None);
    } else if !q.proxy.is_empty() {
        if !proxy_gueltig(&q.proxy) {
            return Err(Err::user(
                "Der Proxy ist ungueltig (Einstellungen > Update).",
            ));
        }
        let p = ureq::Proxy::new(&q.proxy).map_err(|e| {
            Err::user(format!(
                "Der Proxy ist ungueltig (Einstellungen > Update): {}",
                e
            ))
        })?;
        cfg = cfg.proxy(Some(p));
    }
    Ok(ureq::Agent::new_with_config(cfg.build()))
}

/// "host[:port]" einer URL in Kleinbuchstaben, nur fuer http(s) ohne Zugangsdaten in der Adresse.
fn autoritaet_von(url: &str) -> Option<String> {
    let r = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let a = r.split(['/', '?', '#']).next()?;
    if a.is_empty() || a.contains('@') || a.contains(char::is_whitespace) {
        return None;
    }
    Some(a.to_lowercase())
}

/// Hosts, zu denen GitHub fuer Downloads weiterleitet.
fn host_erlaubt(a: &str) -> bool {
    let h = a.split(':').next().unwrap_or("");
    h == "github.com" || h.ends_with(".github.com") || h.ends_with(".githubusercontent.com")
}

fn netzfehler(e: &ureq::Error) -> Err {
    let text = e.to_string();
    let zusatz = if text.contains("UnknownIssuer") || text.contains("invalid peer certificate") {
        " Das Zertifikat der Verbindung wird nicht anerkannt, zum Beispiel weil ein Proxy oder eine Firewall HTTPS-Verbindungen aufbricht (SSL-Inspektion). Fuer api.github.com und github.com muss diese Pruefung ausgenommen werden."
    } else {
        ""
    };
    Err::user(format!(
        "GitHub ist vom Server aus nicht erreichbar ({}). Der Server braucht Zugriff auf https://api.github.com; gegebenenfalls einen Proxy eintragen (Einstellungen > Update).{}",
        text, zusatz
    ))
}

fn statusfehler(code: u16, verbleibend: Option<&str>, hat_token: bool) -> Err {
    Err::user(match code {
        401 => "GitHub lehnt den Token ab (ungueltig oder abgelaufen).".to_string(),
        403 | 429 if verbleibend == Some("0") => {
            if hat_token {
                "Das Abfragelimit von GitHub ist erreicht. Bitte spaeter noch einmal versuchen.".to_string()
            } else {
                "Das Abfragelimit von GitHub ist erreicht. Mit einem Token (Einstellungen > Update) ist es deutlich hoeher.".to_string()
            }
        }
        403 => "GitHub verweigert den Zugriff. Der Token braucht Leserechte auf das Repository (bei einem feingranularen Token: Contents, Lesen).".to_string(),
        404 => "Repository oder Release nicht gefunden. Bei einem privaten Repository ist ein Token mit Leserechten noetig; sonst Name des Repositorys und ein veroeffentlichtes Release pruefen.".to_string(),
        c => format!("GitHub antwortete mit dem Status {}.", c),
    })
}

type Antwort = ureq::http::Response<ureq::Body>;

/// GET mit Weiterleitungen von Hand: Der Token geht nur an den Host der API, nie an die Download-Adresse, und nur
/// Adressen von GitHub sind erlaubt.
fn hole(q: &Quelle, agent: &ureq::Agent, url: &str, accept: &str) -> R<Antwort> {
    let api = autoritaet_von(&q.basis).unwrap_or_default();
    let mut url = url.to_string();
    for _ in 0..6 {
        let a = autoritaet_von(&url)
            .filter(|a| !q.strikt || (url.starts_with("https://") && (*a == api || host_erlaubt(a))))
            .ok_or_else(|| Err::user("GitHub hat auf eine nicht erlaubte Adresse verwiesen. Der Vorgang wurde abgebrochen."))?;
        let mut req = agent.get(&url);
        if a == api {
            req = req
                .header("Accept", accept)
                .header("X-GitHub-Api-Version", "2022-11-28");
            if !q.token.is_empty() {
                req = req.header("Authorization", format!("Bearer {}", q.token));
            }
        }
        let resp = req.call().map_err(|e| netzfehler(&e))?;
        let code = resp.status().as_u16();
        if matches!(code, 301 | 302 | 303 | 307 | 308) {
            url = resp
                .headers()
                .get("location")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string())
                .ok_or_else(|| Err::user("GitHub hat eine Weiterleitung ohne Ziel gesendet."))?;
            continue;
        }
        return Ok(resp);
    }
    bail!("GitHub hat zu oft weitergeleitet.")
}

fn neuestes_release(q: &Quelle) -> R<Release> {
    if !repo_gueltig(&q.repo) {
        bail!("Das Repository ist ungueltig (Einstellungen > Update).");
    }
    let agent = agent(q, 30)?;
    let url = format!("{}/repos/{}/releases/latest", q.basis, q.repo);
    let mut resp = hole(q, &agent, &url, "application/vnd.github+json")?;
    let code = resp.status().as_u16();
    if code != 200 {
        let rest = resp
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        return Err(statusfehler(code, rest.as_deref(), !q.token.is_empty()));
    }
    let text = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| Err::user(format!("Die Antwort von GitHub war nicht lesbar: {}", e)))?;
    let v: V = serde_json::from_str(&text)
        .map_err(|_| Err::user("Die Antwort von GitHub war kein gueltiges JSON."))?;
    release_aus_json(&v, plattform())
}

fn jetzt_text() -> String {
    chrono::Local::now().format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// Neuestes Release lesen und im Zustand merken.
pub fn pruefen() -> R<()> {
    {
        let mut s = z();
        if s.pruefung_laeuft {
            return Err(Err::user("Eine Pruefung laeuft bereits."));
        }
        if laeuft_phase(&s.phase) {
            return Err(Err::user(
                "Waehrend einer Aktualisierung wird nicht geprueft.",
            ));
        }
        s.pruefung_laeuft = true;
    }
    let r = neuestes_release(&Quelle::aus_einstellungen());
    let mut s = z();
    s.pruefung_laeuft = false;
    s.geprueft = jetzt_text();
    s.geprueft_instant = Some(Instant::now());
    match &r {
        Ok(rel) => {
            s.release = Some(rel.clone());
            s.fehler.clear();
            s.letzter_fehler = false;
        }
        Err(e) => {
            s.fehler = e.msg.clone();
            s.letzter_fehler = true;
        }
    }
    r.map(|_| ())
}

// ---------------------------- Status ----------------------------

#[cfg(windows)]
fn aufgabenname() -> String {
    use winreg::enums::*;
    use winreg::RegKey;
    RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey(r"Software\bit-Systemberatung\PrintStat")
        .and_then(|k| k.get_value::<String, _>("TaskName"))
        .ok()
        .filter(|n| util::is_match(n, r"^[A-Za-z0-9 _.-]{1,100}$"))
        .unwrap_or_else(|| "DruckerServer".to_string())
}

/// Warum laesst sich nicht installieren? (None = es geht)
fn hindernis(rel: Option<&Release>) -> Option<String> {
    let Some(pl) = plattform() else {
        return Some(
            "Fuer diese Plattform gibt es keine Pakete (nur Windows und Linux, 64 Bit).".into(),
        );
    };
    let Some(rel) = rel else {
        return Some("Es wurde noch nicht nach Updates gesucht.".into());
    };
    if !ist_neuer(&rel.version, info::VERSION) {
        return Some("Es laeuft bereits die neueste Version.".into());
    }
    let Some(p) = &rel.paket else {
        return Some(format!(
            "Das Release {} enthaelt kein Paket fuer {}.",
            rel.tag, pl
        ));
    };
    if p.sha256.is_empty() || p.id == 0 {
        return Some("GitHub meldet fuer das Paket keine Pruefsumme. Aus Sicherheitsgruenden wird es nicht installiert.".into());
    }
    if p.groesse == 0 || p.groesse > MAX_PAKET {
        return Some("Die Groesse des Pakets ist unplausibel.".into());
    }
    if laeuft_phase(&z().phase) {
        return Some("Eine Aktualisierung laeuft bereits.".into());
    }
    let upd = Path::new(&CFG.ordner()).join("update");
    util::ordner_privat_anlegen(&upd);
    let test = upd.join(".schreibtest");
    if std::fs::write(&test, b"x").is_err() {
        return Some(format!(
            "Der Programmordner ist fuer den Server nicht beschreibbar ({}).",
            upd.display()
        ));
    }
    let _ = std::fs::remove_file(&test);
    #[cfg(windows)]
    {
        if !crate::https::prozess_erhoeht() {
            return Some("Der Server laeuft ohne Administratorrechte und kann sich nicht selbst aktualisieren.".into());
        }
        let name = aufgabenname();
        let d = crate::befehle::dienst_info(&name);
        if !d.existiert || !d.laeuft {
            return Some(format!(
                "Die geplante Aufgabe \"{}\" laeuft nicht. Das Update funktioniert nur, wenn der Server als Aufgabe laeuft (printstat install).",
                name
            ));
        }
    }
    None
}

pub fn status() -> V {
    let q = Quelle::aus_einstellungen();
    // Hoechstens einmal am Tag im Hintergrund nach Updates suchen (nur wenn eingeschaltet)
    let faellig = {
        let s = z();
        let alter = s.geprueft_instant.map(|t| t.elapsed());
        let grenze = if s.letzter_fehler {
            PRUEF_INTERVALL_FEHLER
        } else {
            PRUEF_INTERVALL
        };
        einst::get("intern.update_auto") != "0"
            && !s.pruefung_laeuft
            && !laeuft_phase(&s.phase)
            && alter.is_none_or(|a| a >= grenze)
    };
    if faellig {
        // Sofort als geprueft vormerken, damit parallele Aufrufe keine zweite Pruefung starten
        {
            let mut s = z();
            s.geprueft_instant = Some(Instant::now());
        }
        let _ = std::thread::Builder::new()
            .name("update-pruefung".into())
            .spawn(|| {
                if let Err(e) = pruefen() {
                    log::info(&format!("Suche nach Updates: {}", e.msg));
                }
            });
    }
    let (rel, geprueft, fehler, laeuft_pruefung, ph, text, geladen, gesamt) = {
        let s = z();
        (
            s.release.clone(),
            s.geprueft.clone(),
            s.fehler.clone(),
            s.pruefung_laeuft,
            s.phase.clone(),
            s.text.clone(),
            s.geladen,
            s.gesamt,
        )
    };
    let verfuegbar = rel
        .as_ref()
        .is_some_and(|r| ist_neuer(&r.version, info::VERSION));
    let grund = hindernis(rel.as_ref());
    let neueste = rel.as_ref().map(|r| {
        json!({
            "tag": r.tag, "version": r.version, "name": r.name, "notizen": r.notizen,
            "url": r.url, "veroeffentlicht": r.veroeffentlicht,
            "paket": r.paket.as_ref().map(|p| json!({"name": p.name, "groesse": p.groesse}))
        })
    });
    json!({
        "version": info::VERSION,
        "repo": q.repo,
        "standardRepo": STANDARD_REPO,
        "proxy": q.proxy,
        "auto": einst::get("intern.update_auto") != "0",
        "tokenGesetzt": !q.token.is_empty(),
        "plattform": plattform(),
        "geprueft": geprueft,
        "fehler": fehler,
        "pruefungLaeuft": laeuft_pruefung,
        "neueste": neueste,
        "verfuegbar": verfuegbar,
        "installierbar": verfuegbar && grund.is_none(),
        "hindernis": if verfuegbar { grund } else { None },
        "installation": {
            "phase": ph, "text": text, "geladen": geladen, "gesamt": gesamt,
            "laeuft": laeuft_phase(&ph)
        }
    })
}

// ---------------------------- Download und Pruefung ----------------------------

fn fortschritt(geladen: u64, gesamt: u64) {
    let mut s = z();
    s.geladen = geladen;
    s.gesamt = gesamt;
}

fn herunterladen(q: &Quelle, p: &Paket, ziel: &Path) -> R<()> {
    let agent = agent(q, 900)?;
    let url = format!("{}/repos/{}/releases/assets/{}", q.basis, q.repo, p.id);
    let mut resp = hole(q, &agent, &url, "application/octet-stream")?;
    let code = resp.status().as_u16();
    if code != 200 {
        let rest = resp
            .headers()
            .get("x-ratelimit-remaining")
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());
        return Err(statusfehler(code, rest.as_deref(), !q.token.is_empty()));
    }
    let mut reader = resp
        .body_mut()
        .with_config()
        .limit(p.groesse.saturating_add(1))
        .reader();
    let mut f = File::create(ziel)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut summe = 0u64;
    let mut letzte = Instant::now();
    fortschritt(0, p.groesse);
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| Err::user(format!("Der Download wurde unterbrochen: {}", e)))?;
        if n == 0 {
            break;
        }
        summe += n as u64;
        if summe > p.groesse {
            bail!("Die heruntergeladene Datei ist groesser als angekuendigt.");
        }
        h.update(&buf[..n]);
        f.write_all(&buf[..n])?;
        if letzte.elapsed() >= Duration::from_millis(150) {
            letzte = Instant::now();
            fortschritt(summe, p.groesse);
        }
    }
    f.flush()?;
    drop(f);
    fortschritt(summe, p.groesse);
    if summe != p.groesse {
        let _ = std::fs::remove_file(ziel);
        bail!(
            "Der Download ist unvollstaendig ({} von {} Bytes).",
            summe,
            p.groesse
        );
    }
    let hex = util::hex(h.finalize().as_ref());
    if !hex.eq_ignore_ascii_case(&p.sha256) {
        let _ = std::fs::remove_file(ziel);
        bail!("Die Pruefsumme des Pakets stimmt nicht mit der von GitHub gemeldeten ueberein. Das Update wurde abgebrochen.");
    }
    Ok(())
}

fn le16(b: &[u8], o: usize) -> usize {
    u16::from_le_bytes([b[o], b[o + 1]]) as usize
}
fn le32(b: &[u8], o: usize) -> u64 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as u64
}

/// Entpackt genau die Datei `name` (im Hauptverzeichnis) aus einem ZIP-Archiv nach `ziel` und prueft Groesse und CRC-32.
/// Es werden nur die Methoden "gespeichert" und "deflate" gelesen; Namen aus dem Archiv werden nie als Pfad verwendet.
fn zip_entpacken(zip: &Path, name: &str, ziel: &Path, max: u64) -> R<u64> {
    let schlecht = || Err::user("Das heruntergeladene Paket ist kein gueltiges ZIP-Archiv.");
    let mut f = File::open(zip)?;
    let laenge = f.metadata()?.len();
    if laenge < 22 {
        return Err(schlecht());
    }
    let lese = laenge.min(22 + 65535);
    f.seek(SeekFrom::End(-(lese as i64)))?;
    let mut buf = vec![0u8; lese as usize];
    f.read_exact(&mut buf)?;
    let pos = buf
        .windows(4)
        .rposition(|w| w == [0x50, 0x4b, 0x05, 0x06])
        .ok_or_else(schlecht)?;
    let e = &buf[pos..];
    if e.len() < 22 {
        return Err(schlecht());
    }
    let anzahl = le16(e, 10);
    let cd_groesse = le32(e, 12);
    let cd_offset = le32(e, 16);
    if anzahl == 0xFFFF || cd_groesse == 0xFFFF_FFFF || cd_offset == 0xFFFF_FFFF {
        bail!("ZIP64-Archive werden nicht unterstuetzt.");
    }
    if cd_offset + cd_groesse > laenge {
        return Err(schlecht());
    }
    f.seek(SeekFrom::Start(cd_offset))?;
    let mut cd = vec![0u8; cd_groesse as usize];
    f.read_exact(&mut cd)?;
    let mut p = 0usize;
    for _ in 0..anzahl {
        if p + 46 > cd.len() || cd[p..p + 4] != [0x50, 0x4b, 0x01, 0x02] {
            return Err(schlecht());
        }
        let flags = le16(&cd, p + 8);
        let methode = le16(&cd, p + 10);
        let crc = le32(&cd, p + 16);
        let csize = le32(&cd, p + 20);
        let usize_ = le32(&cd, p + 24);
        let nlen = le16(&cd, p + 28);
        let elen = le16(&cd, p + 30);
        let clen = le16(&cd, p + 32);
        let lho = le32(&cd, p + 42);
        if p + 46 + nlen > cd.len() {
            return Err(schlecht());
        }
        let n = String::from_utf8_lossy(&cd[p + 46..p + 46 + nlen]).to_string();
        p += 46 + nlen + elen + clen;
        if n.trim_start_matches("./") != name {
            continue;
        }
        if flags & 1 != 0 {
            bail!("Verschluesselte ZIP-Archive werden nicht unterstuetzt.");
        }
        if methode != 0 && methode != 8 {
            bail!(
                "Die Komprimierung des Pakets (Methode {}) wird nicht unterstuetzt.",
                methode
            );
        }
        if usize_ == 0 || usize_ > max || csize > laenge {
            bail!("Die Groesse von {} im Paket ist unplausibel.", name);
        }
        f.seek(SeekFrom::Start(lho))?;
        let mut lh = [0u8; 30];
        f.read_exact(&mut lh)?;
        if lh[..4] != [0x50, 0x4b, 0x03, 0x04] {
            return Err(schlecht());
        }
        let daten = lho + 30 + le16(&lh, 26) as u64 + le16(&lh, 28) as u64;
        if daten + csize > laenge {
            return Err(schlecht());
        }
        f.seek(SeekFrom::Start(daten))?;
        let roh = (&mut f).take(csize);
        let mut quelle: Box<dyn Read> = if methode == 8 {
            Box::new(flate2::read::DeflateDecoder::new(roh))
        } else {
            Box::new(roh)
        };
        let mut quelle = (&mut quelle).take(usize_ + 1);
        let mut out = File::create(ziel)?;
        let mut crc_h = crc32fast::Hasher::new();
        let mut b = vec![0u8; 64 * 1024];
        let mut summe = 0u64;
        loop {
            let k = quelle
                .read(&mut b)
                .map_err(|e| Err::user(format!("Das Paket konnte nicht entpackt werden: {}", e)))?;
            if k == 0 {
                break;
            }
            summe += k as u64;
            crc_h.update(&b[..k]);
            out.write_all(&b[..k])?;
        }
        out.flush()?;
        drop(out);
        if summe != usize_ || crc_h.finalize() as u64 != crc {
            let _ = std::fs::remove_file(ziel);
            bail!(
                "Die Datei {} im Paket ist beschaedigt (Groesse oder CRC stimmen nicht).",
                name
            );
        }
        return Ok(summe);
    }
    bail!("Das Paket enthaelt die Datei {} nicht.", name)
}

/// Das neue Programm einmal mit `version` starten: Es muss laufen und die erwartete Version nennen.
fn vorabtest(neu: &Path, version: &str) -> R<()> {
    let mut versuch = 0;
    let mut kind = loop {
        versuch += 1;
        match std::process::Command::new(neu)
            .arg("version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
        {
            Ok(k) => break k,
            // "Text file busy": Die Datei war gerade noch zum Schreiben geoeffnet (ein anderer Prozess hat den Dateikenner kurz geerbt)
            Err(e) if versuch < 5 && e.raw_os_error() == Some(26) => {
                std::thread::sleep(Duration::from_millis(200))
            }
            Err(e) => {
                return Err(Err::user(format!(
                    "Das neue Programm laesst sich auf diesem Rechner nicht starten: {}",
                    e
                )))
            }
        }
    };
    let frist = Instant::now() + Duration::from_secs(20);
    let status = loop {
        match kind.try_wait()? {
            Some(s) => break s,
            None if Instant::now() >= frist => {
                let _ = kind.kill();
                let _ = kind.wait();
                bail!("Das neue Programm antwortet nicht (Zeitlimit beim Test).");
            }
            None => std::thread::sleep(Duration::from_millis(100)),
        }
    };
    let mut aus = String::new();
    if let Some(mut o) = kind.stdout.take() {
        let _ = o.by_ref().take(4096).read_to_string(&mut aus);
    }
    if !status.success() || !aus.contains(&format!("{} {}", info::PRODUKT, version)) {
        bail!(
            "Das neue Programm meldet nicht die erwartete Version {} (Test: {}).",
            version,
            aus.lines().next().unwrap_or("keine Ausgabe")
        );
    }
    Ok(())
}

/// Laden, pruefen, entpacken und testen. Ergebnis: Pfad des neuen, geprueften Programms im Ordner `upd`.
fn vorbereiten(q: &Quelle, rel: &Release, upd: &Path) -> R<PathBuf> {
    let p = rel
        .paket
        .as_ref()
        .ok_or_else(|| Err::user("Das Release enthaelt kein Paket."))?;
    let zip = upd.join("paket.zip");
    let neu = upd.join(if cfg!(windows) {
        "printstat.neu.exe"
    } else {
        "printstat.neu"
    });
    phase("laden", &format!("Paket {} wird geladen ...", p.name));
    herunterladen(q, p, &zip)?;
    phase(
        "pruefen",
        "Prueffsumme stimmt. Das Programm wird entpackt und getestet ...",
    );
    zip_entpacken(&zip, programm_name(), &neu, MAX_PROGRAMM)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&neu, std::fs::Permissions::from_mode(0o755))?;
    }
    vorabtest(&neu, &rel.version)?;
    let _ = std::fs::remove_file(&zip);
    Ok(neu)
}

// ---------------------------- Austausch ----------------------------

fn alt_pfad(ziel: &Path) -> PathBuf {
    let mut n = ziel.file_name().unwrap_or_default().to_os_string();
    n.push(".alt");
    ziel.with_file_name(n)
}

/// Programm `ziel` durch `neu` ersetzen; die bisherige Datei bleibt als `alt` erhalten.
/// Unix: `alt` ist ein harter Verweis auf die bisherige Datei, `neu` ersetzt `ziel` atomar (auch bei laufendem Programm).
/// Windows: die laufende Datei laesst sich umbenennen, aber nicht ueberschreiben.
fn tausche_programm(ziel: &Path, neu: &Path, alt: &Path) -> R<()> {
    let _ = std::fs::remove_file(alt);
    #[cfg(unix)]
    {
        if std::fs::hard_link(ziel, alt).is_err() {
            std::fs::copy(ziel, alt)?;
        }
        if let Err(e) = std::fs::rename(neu, ziel) {
            // Anderes Dateisystem o. a.: kopieren, dann ersetzen
            let tmp = ziel.with_extension("tmp");
            std::fs::copy(neu, &tmp)
                .and_then(|_| std::fs::rename(&tmp, ziel))
                .map_err(|e2| {
                    let _ = std::fs::remove_file(&tmp);
                    Err::user(format!(
                        "Das Programm konnte nicht ersetzt werden: {} / {}",
                        e, e2
                    ))
                })?;
            let _ = std::fs::remove_file(neu);
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::rename(ziel, alt).map_err(|e| {
            Err::user(format!(
                "Das bisherige Programm liess sich nicht sichern: {}",
                e
            ))
        })?;
        if let Err(e) = std::fs::copy(neu, ziel) {
            let _ = std::fs::remove_file(ziel);
            let _ = std::fs::rename(alt, ziel);
            return Err(Err::user(format!(
                "Das neue Programm liess sich nicht kopieren: {}",
                e
            )));
        }
        Ok(())
    }
}

fn ergebnis_datei() -> PathBuf {
    Path::new(&CFG.ordner()).join("update.json")
}

fn ergebnis_merken(von: &str, nach: &str) {
    let _ = std::fs::write(
        ergebnis_datei(),
        json!({"von": von, "nach": nach, "zeit": jetzt_text()}).to_string(),
    );
}

/// Gleicher Ordner? (Gross-/Kleinschreibung und ein Schraegstrich am Ende spielen keine Rolle.)
pub fn gleicher_ordner(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        s.trim()
            .trim_end_matches(['\\', '/'])
            .to_lowercase()
            .replace('/', "\\")
    };
    let (a, b) = (norm(a), norm(b));
    !a.is_empty() && a == b
}

/// Neue Werte fuer den Eintrag unter "Apps und Features": (DisplayVersion, DisplayName), jeweils nur wenn sie sich aendern.
/// Der Name wird nur angefasst, wenn er vom Setup stammt ("PrintStat <Version>").
pub fn anzeige_aenderung(
    version: &str,
    anzeige_version: &str,
    anzeige_name: &str,
) -> (Option<String>, Option<String>) {
    let v = (anzeige_version != version).then(|| version.to_string());
    let soll = format!("{} {}", info::PRODUKT, version);
    let n = (anzeige_name.starts_with(info::PRODUKT) && anzeige_name != soll).then_some(soll);
    (v, n)
}

/// Windows: Die Version im Eintrag unter "Apps und Features" (Uninstall-Schluessel des Setups) und im Schluessel des
/// Programms nachfuehren. Das Setup schreibt sie nur bei der Installation; nach einem Update waere dort sonst die alte
/// Version zu lesen. Betrifft nur die Installation, die das Setup in diesen Ordner gemacht hat.
#[cfg(windows)]
fn registrierung_nachfuehren() {
    use winreg::enums::*;
    use winreg::RegKey;
    const UNINSTALL: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{48D5154C-C7E0-47C0-A1D6-5AC69A1D6044}_is1";
    const PROGRAMM: &str = r"Software\bit-Systemberatung\PrintStat";
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let flags = KEY_READ | KEY_WRITE | KEY_WOW64_64KEY;
    let Ok(prog) = hklm.open_subkey_with_flags(PROGRAMM, flags) else {
        return;
    };
    let ordner: String = prog.get_value("InstallDir").unwrap_or_default();
    if !gleicher_ordner(&ordner, &CFG.ordner()) {
        return;
    }
    let v = info::VERSION;
    let mut geaendert = false;
    if prog.get_value::<String, _>("Version").unwrap_or_default() != v
        && prog.set_value("Version", &v.to_string()).is_ok()
    {
        geaendert = true;
    }
    if let Ok(k) = hklm.open_subkey_with_flags(UNINSTALL, flags) {
        let dv: String = k.get_value("DisplayVersion").unwrap_or_default();
        let name: String = k.get_value("DisplayName").unwrap_or_default();
        let (neue_version, neuer_name) = anzeige_aenderung(v, &dv, &name);
        if let Some(x) = neue_version {
            geaendert |= k.set_value("DisplayVersion", &x).is_ok();
        }
        if let Some(x) = neuer_name {
            geaendert |= k.set_value("DisplayName", &x).is_ok();
        }
    }
    if geaendert {
        log::info(&format!(
            "Der Eintrag unter Apps und Features nennt jetzt Version {}.",
            v
        ));
    }
}

/// Beim Start: Ergebnis einer vorangegangenen Aktualisierung protokollieren und Reste wegraeumen.
pub fn beim_start() {
    #[cfg(windows)]
    registrierung_nachfuehren();
    if let Ok(t) = std::fs::read_to_string(ergebnis_datei()) {
        if let Ok(v) = serde_json::from_str::<V>(&t) {
            let (von, nach) = (util::s(v.g("von")), util::s(v.g("nach")));
            if nach == info::VERSION {
                log::info(&format!(
                    "Aktualisierung von {} auf {} abgeschlossen.",
                    von, nach
                ));
            } else {
                log::warn(&format!(
                    "Die Aktualisierung von {} auf {} wurde nicht uebernommen. Es laeuft Version {}.",
                    von,
                    nach,
                    info::VERSION
                ));
            }
        }
        let _ = std::fs::remove_file(ergebnis_datei());
    }
    let upd = Path::new(&CFG.ordner()).join("update");
    #[cfg(not(windows))]
    if upd.exists() {
        let _ = std::fs::remove_dir_all(&upd);
    }
    // Windows: Die Hilfsaufgabe wartet nach dem Austausch noch, ob der neue Server antwortet, und stellt sonst die alte
    // Version wieder her. Sie darf erst weg, wenn der Server sicher laeuft: nach zwei Minuten Laufzeit.
    #[cfg(windows)]
    if upd.exists() || crate::befehle::dienst_info(HILFSAUFGABE).existiert {
        let _ = std::thread::Builder::new()
            .name("update-aufraeumen".into())
            .spawn(move || {
                std::thread::sleep(Duration::from_secs(120));
                crate::befehle::dienst_entfernen(HILFSAUFGABE);
                let _ = std::fs::remove_dir_all(&upd);
            });
    }
}

#[cfg(not(windows))]
fn anwenden(neu: &Path, rel: &Release) -> R<()> {
    let ziel = PathBuf::from(crate::befehle::exe_pfad());
    if ziel.as_os_str().is_empty() {
        bail!("Der Pfad des laufenden Programms ist unbekannt.");
    }
    // current_exe() zeigt nach dem Austausch auf die gesicherte Datei: den Pfad jetzt merken
    let alt = alt_pfad(&ziel);
    tausche_programm(&ziel, neu, &alt)?;
    ergebnis_merken(info::VERSION, &rel.version);
    log::info(&format!(
        "Update auf {}: Das Programm wurde ersetzt (Sicherung: {}). Der Server startet neu.",
        rel.version,
        alt.display()
    ));
    *NEUSTART.lock().unwrap_or_else(|e| e.into_inner()) = Some(ziel);
    NEUSTART_GEPLANT.store(true, Ordering::SeqCst);
    phase(
        "neustart",
        "Der Server startet mit der neuen Version neu ...",
    );
    CFG.stop.store(true, Ordering::SeqCst);
    Ok(())
}

#[cfg(windows)]
fn anwenden(neu: &Path, rel: &Release) -> R<()> {
    let ziel = crate::befehle::exe_pfad();
    let name = aufgabenname();
    let args = format!(
        "update-anwenden --ziel \"{}\" --aufgabe \"{}\" --port {} --version {}",
        ziel,
        name,
        CFG.port(),
        rel.version
    );
    ergebnis_merken(info::VERSION, &rel.version);
    log::info(&format!(
        "Update auf {}: Die Hilfsaufgabe {} beendet den Server, tauscht das Programm aus und startet ihn neu.",
        rel.version, HILFSAUFGABE
    ));
    crate::befehle::hilfsaufgabe_starten(
        HILFSAUFGABE,
        &neu.to_string_lossy(),
        &args,
        &CFG.ordner(),
    )?;
    phase(
        "neustart",
        "Der Server startet mit der neuen Version neu ...",
    );
    Ok(())
}

/// Fuehrt den vorbereiteten Neustart aus (Linux): Das neue Programm ersetzt diesen Prozess. Wird in `main` nach dem
/// geordneten Herunterfahren aufgerufen; kehrt nur bei einem Fehler zurueck.
pub fn neustart_falls_geplant() {
    if !NEUSTART_GEPLANT.load(Ordering::SeqCst) {
        return;
    }
    let ziel = NEUSTART.lock().unwrap_or_else(|e| e.into_inner()).clone();
    #[cfg(unix)]
    if let Some(ziel) = ziel {
        use std::os::unix::process::CommandExt;
        let args: Vec<std::ffi::OsString> = std::env::args_os().skip(1).collect();
        let e = std::process::Command::new(&ziel).args(args).exec();
        log::fehler(&format!(
            "Der Neustart mit dem neuen Programm {} ist fehlgeschlagen: {}",
            ziel.display(),
            e
        ));
    }
    #[cfg(not(unix))]
    let _ = ziel;
}

// ---------------------------- Installation ----------------------------

/// Startet die Aktualisierung im Hintergrund. Der Fortschritt steht in `status()`.
pub fn installieren(benutzer: &str) -> R<()> {
    let rel = z().release.clone();
    if let Some(h) = hindernis(rel.as_ref()) {
        return Err(Err::user(h));
    }
    let rel = rel.ok_or_else(|| Err::user("Es wurde noch nicht nach Updates gesucht."))?;
    {
        let mut s = z();
        if laeuft_phase(&s.phase) {
            return Err(Err::user("Eine Aktualisierung laeuft bereits."));
        }
        s.phase = "laden".into();
        s.text = "Das Update wird vorbereitet ...".into();
        s.geladen = 0;
        s.gesamt = 0;
    }
    log::info(&format!(
        "{}: Aktualisierung von {} auf {} gestartet.",
        benutzer,
        info::VERSION,
        rel.version
    ));
    let q = Quelle::aus_einstellungen();
    std::thread::Builder::new()
        .name("update".into())
        .spawn(move || {
            let upd = Path::new(&CFG.ordner()).join("update");
            let r = (|| -> R<()> {
                let _ = std::fs::remove_dir_all(&upd);
                util::ordner_privat_anlegen(&upd);
                let neu = vorbereiten(&q, &rel, &upd)?;
                phase("anwenden", "Das Programm wird ausgetauscht ...");
                anwenden(&neu, &rel)
            })();
            if let Err(e) = r {
                log::fehler(&format!(
                    "Aktualisierung auf {} fehlgeschlagen: {}",
                    rel.version, e.msg
                ));
                phase("fehler", &e.msg);
                let _ = std::fs::remove_dir_all(&upd);
            }
        })
        .map_err(|e| {
            Err::user(format!(
                "Die Aktualisierung konnte nicht gestartet werden: {}",
                e
            ))
        })?;
    Ok(())
}

// ---------------------------- Hilfsbefehl fuer Windows ----------------------------

/// `printstat update-anwenden --ziel <Programm> --aufgabe <Name> --port <Zahl> --version <Version>`
/// Wird von der einmaligen Aufgabe gestartet (nicht von Hand): beendet den Server, tauscht das Programm aus, startet die
/// Aufgabe des Servers wieder und stellt die alte Version her, wenn der neue Server nicht antwortet.
pub fn anwenden_helfer(a: &Argumente) -> R<i32> {
    use crate::befehle;
    let ziel = PathBuf::from(a.text("ziel", ""));
    let name = a.text("aufgabe", "DruckerServer");
    let port = a.zahl("port", 8080, 1, 65535)?;
    let version = a.text("version", "");
    if !util::is_match(&name, r"^[A-Za-z0-9 _.-]{1,100}$") || version_teile(&version).is_none() {
        bail!("Ungueltige Angaben (Aufgabe oder Version).");
    }
    if ziel.file_name().and_then(|n| n.to_str()) != Some(programm_name()) || !ziel.is_file() {
        bail!(
            "Das Ziel {} ist nicht das Programm des Servers.",
            ziel.display()
        );
    }
    let neu = std::env::current_exe()?;
    let ordner = ziel.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    *CFG.ordner.write().unwrap() = ordner.to_string_lossy().to_string();
    *CFG.log_ordner.write().unwrap() = ordner.join("logs").to_string_lossy().to_string();
    let alt = alt_pfad(&ziel);

    log::info(&format!(
        "Update auf {}: Der Server wird beendet ...",
        version
    ));
    befehle::server_beenden(&name);
    let mut getauscht = false;
    for versuch in 1..=10 {
        match tausche_programm(&ziel, &neu, &alt) {
            Ok(()) => {
                getauscht = true;
                break;
            }
            Err(e) => {
                log::warn(&format!(
                    "Update: Austausch, Versuch {}: {}",
                    versuch, e.msg
                ));
                std::thread::sleep(Duration::from_secs(3));
            }
        }
    }
    if !getauscht {
        log::fehler("Update: Das Programm liess sich nicht austauschen. Der Server wird mit der bisherigen Version gestartet.");
        let _ = befehle::dienst_starten(&name);
        return Ok(1);
    }
    log::info(&format!(
        "Update auf {}: Das Programm wurde ersetzt, der Server wird gestartet ...",
        version
    ));
    let gestartet = befehle::dienst_starten(&name).is_ok() && befehle::warte_auf_server(port, 18);
    if gestartet {
        log::info(&format!("Update auf {}: Der Server antwortet.", version));
        return Ok(0);
    }
    log::fehler(&format!(
        "Update auf {}: Der neue Server antwortet nicht. Die bisherige Version wird wiederhergestellt.",
        version
    ));
    befehle::server_beenden(&name);
    let _ = std::fs::remove_file(&ziel);
    match std::fs::rename(&alt, &ziel) {
        Ok(()) => log::info("Update: Die bisherige Version ist wiederhergestellt."),
        Err(e) => log::fehler(&format!(
            "Update: Die bisherige Version liess sich nicht wiederherstellen ({}). Sicherung: {}",
            e,
            alt.display()
        )),
    }
    let _ = befehle::dienst_starten(&name);
    Ok(1)
}

// ---------------------------- HTTP ----------------------------

/// Adressen unter /api/update (nur Administratoren, siehe http.rs). Ergebnis: true, wenn die Anfrage beantwortet wurde.
pub fn api(ctx: &mut Ctx, pfad: &str, methode: &str, benutzer: &str) -> R<bool> {
    match (methode, pfad) {
        ("GET", "/api/update") => ctx.send_json(&status()),
        ("PUT", "/api/update") => {
            let Some(b) = ctx.lies_json()? else {
                ctx.send_fehler(400, "Die Anfrage ist leer.");
                return Ok(true);
            };
            match speichern(&b, benutzer) {
                Ok(()) => {
                    log::info(&format!("{}: Update-Einstellungen gespeichert", benutzer));
                    ctx.send_json(&status())
                }
                Err(e) => ctx.send_fehler(400, &e.msg),
            }
        }
        ("POST", "/api/update/pruefen") => match pruefen() {
            Ok(()) => ctx.send_json(&status()),
            Err(e) => ctx.send_fehler(400, &e.msg),
        },
        ("POST", "/api/update/installieren") => match installieren(benutzer) {
            Ok(()) => ctx.send_json(&status()),
            Err(e) => ctx.send_fehler(400, &e.msg),
        },
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::sync::Arc;

    fn temp(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!(
            "printstat-update-test-{}-{}",
            std::process::id(),
            name
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn crc(d: &[u8]) -> u32 {
        let mut h = crc32fast::Hasher::new();
        h.update(d);
        h.finalize()
    }

    #[cfg(unix)]
    fn sha(d: &[u8]) -> String {
        util::hex(Sha256::digest(d).as_ref())
    }

    /// ZIP-Archiv von Hand bauen: (Name, Inhalt, mit Deflate?)
    fn zip_bauen(eintraege: &[(&str, &[u8], bool)]) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        let mut zentral: Vec<u8> = Vec::new();
        for (name, daten, deflate) in eintraege {
            let (methode, roh): (u16, Vec<u8>) = if *deflate {
                let mut e =
                    flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
                e.write_all(daten).unwrap();
                (8, e.finish().unwrap())
            } else {
                (0, daten.to_vec())
            };
            let offset = out.len() as u32;
            let c = crc(daten);
            out.extend_from_slice(&0x04034b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&methode.to_le_bytes());
            out.extend_from_slice(&[0u8; 4]);
            out.extend_from_slice(&c.to_le_bytes());
            out.extend_from_slice(&(roh.len() as u32).to_le_bytes());
            out.extend_from_slice(&(daten.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&roh);

            zentral.extend_from_slice(&0x02014b50u32.to_le_bytes());
            zentral.extend_from_slice(&20u16.to_le_bytes());
            zentral.extend_from_slice(&20u16.to_le_bytes());
            zentral.extend_from_slice(&0u16.to_le_bytes());
            zentral.extend_from_slice(&methode.to_le_bytes());
            zentral.extend_from_slice(&[0u8; 4]);
            zentral.extend_from_slice(&c.to_le_bytes());
            zentral.extend_from_slice(&(roh.len() as u32).to_le_bytes());
            zentral.extend_from_slice(&(daten.len() as u32).to_le_bytes());
            zentral.extend_from_slice(&(name.len() as u16).to_le_bytes());
            zentral.extend_from_slice(&[0u8; 8]); // Extra, Kommentar, Datentraeger, interne Attribute
            zentral.extend_from_slice(&[0u8; 4]); // externe Attribute
            zentral.extend_from_slice(&offset.to_le_bytes());
            zentral.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&zentral);
        out.extend_from_slice(&0x06054b50u32.to_le_bytes());
        out.extend_from_slice(&[0u8; 4]);
        out.extend_from_slice(&(eintraege.len() as u16).to_le_bytes());
        out.extend_from_slice(&(eintraege.len() as u16).to_le_bytes());
        out.extend_from_slice(&(zentral.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    fn beispieldaten(n: usize) -> Vec<u8> {
        let mut x: u32 = 12345;
        (0..n)
            .map(|i| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                if i % 3 == 0 {
                    (x >> 24) as u8
                } else {
                    (i % 251) as u8
                }
            })
            .collect()
    }

    #[test]
    fn versionen_vergleichen() {
        assert!(ist_neuer("0.14.0", "0.13.1"));
        assert!(ist_neuer("v0.14", "0.13.9"));
        assert!(ist_neuer("0.13.10", "0.13.9"));
        assert!(ist_neuer("1.0.0", "0.99.99"));
        assert!(!ist_neuer("0.13.1", "0.13.1"));
        assert!(!ist_neuer("0.13.1.0", "0.13.1"));
        assert!(!ist_neuer("0.13.0", "0.13.1"));
        assert!(!ist_neuer("nightly", "0.13.1"));
        assert!(!ist_neuer("1.0.0-rc1", "0.13.1"));
        assert!(!ist_neuer("0.14.0", "kaputt"));
        assert!(!ist_neuer("", ""));
    }

    #[test]
    fn eingaben_pruefen() {
        assert!(repo_gueltig("Wolken-Group/PrintStat"));
        assert!(repo_gueltig("a/b"));
        assert!(repo_gueltig("my-org/print_stat.v2"));
        for s in [
            "",
            "a",
            "../x",
            "a/b/c",
            "a b/c",
            "-a/b",
            "a/",
            "/b",
            "a/b\n",
            "https://github.com/a/b",
        ] {
            assert!(!repo_gueltig(s), "{s:?}");
        }
        assert!(token_gueltig("ghp_abcDEF123"));
        assert!(token_gueltig("github_pat_11AA_bb-cc"));
        for s in [
            "",
            "a b",
            "abc\n",
            "abc\r\nX-Evil: 1",
            "tok\u{e4}",
            &"a".repeat(256),
        ] {
            assert!(!token_gueltig(s), "{s:?}");
        }
        assert!(proxy_gueltig("http://proxy:3128"));
        assert!(proxy_gueltig("https://proxy.example.org/"));
        for s in [
            "proxy:3128",
            "http://u:p@proxy:3128",
            "http://a b",
            "ftp://x",
        ] {
            assert!(!proxy_gueltig(s), "{s:?}");
        }
    }

    #[test]
    fn adressen_und_hosts() {
        assert_eq!(
            autoritaet_von("https://API.github.com/repos").as_deref(),
            Some("api.github.com")
        );
        assert_eq!(
            autoritaet_von("http://127.0.0.1:8080/x?y#z").as_deref(),
            Some("127.0.0.1:8080")
        );
        assert_eq!(autoritaet_von("https://user@github.com/x"), None);
        assert_eq!(autoritaet_von("ftp://github.com/x"), None);
        assert_eq!(autoritaet_von("https:///x"), None);
        for h in [
            "github.com",
            "api.github.com",
            "objects.githubusercontent.com",
            "release-assets.githubusercontent.com",
            "github.com:443",
        ] {
            assert!(host_erlaubt(h), "{h}");
        }
        for h in [
            "evilgithub.com",
            "notgithub.com",
            "github.com.evil.org",
            "githubusercontent.com.evil.org",
            "example.org",
            "",
        ] {
            assert!(!host_erlaubt(h), "{h}");
        }
    }

    #[test]
    fn pruefsumme_aus_digest() {
        let h = "a".repeat(64);
        assert_eq!(digest_sha256(&format!("sha256:{h}")), Some(h.clone()));
        assert_eq!(
            digest_sha256(&format!("sha256:{}", h.to_uppercase())),
            Some(h)
        );
        assert_eq!(digest_sha256("sha256:abc"), None);
        assert_eq!(digest_sha256(&format!("sha1:{}", "a".repeat(64))), None);
        assert_eq!(digest_sha256(&format!("sha256:{}", "g".repeat(64))), None);
        assert_eq!(digest_sha256(""), None);
    }

    fn beispiel_release(tag: &str) -> V {
        json!({
            "tag_name": tag, "name": "Version", "body": "Neu: Updatefunktion",
            "html_url": "https://github.com/Wolken-Group/PrintStat/releases/tag/x",
            "published_at": "2026-12-14T10:00:00Z",
            "assets": [
                {"id": 11, "name": format!("printstat-{tag}-windows-x64.zip"), "size": 1000, "digest": format!("sha256:{}", "1".repeat(64))},
                {"id": 12, "name": format!("printstat-{tag}-linux-x64.zip"), "size": 2000, "digest": format!("sha256:{}", "2".repeat(64))},
                {"id": 13, "name": format!("PrintStat-Setup-{tag}.exe"), "size": 3000, "digest": format!("sha256:{}", "3".repeat(64))}
            ]
        })
    }

    #[test]
    fn release_lesen() {
        let v = beispiel_release("v0.14.0");
        let r = release_aus_json(&v, Some("linux-x64")).unwrap();
        assert_eq!(r.version, "0.14.0");
        assert_eq!(r.tag, "v0.14.0");
        let p = r.paket.unwrap();
        assert_eq!((p.id, p.groesse), (12, 2000));
        assert_eq!(p.name, "printstat-v0.14.0-linux-x64.zip");
        assert_eq!(p.sha256, "2".repeat(64));
        let r = release_aus_json(&v, Some("windows-x64")).unwrap();
        assert_eq!(r.paket.unwrap().id, 11);
        // Andere Plattform oder keine: kein Paket
        assert!(release_aus_json(&v, Some("macos-arm64"))
            .unwrap()
            .paket
            .is_none());
        assert!(release_aus_json(&v, None).unwrap().paket.is_none());
        // Ohne Pruefsumme wird sie leer gemeldet (die Installation lehnt das ab)
        let mut o = beispiel_release("v0.14.0");
        o["assets"][1]["digest"] = V::Null;
        assert_eq!(
            release_aus_json(&o, Some("linux-x64"))
                .unwrap()
                .paket
                .unwrap()
                .sha256,
            ""
        );
        // Tags ohne lesbare Version und fremde Adressen
        assert!(release_aus_json(&beispiel_release("nightly"), Some("linux-x64")).is_err());
        let mut o = beispiel_release("v0.14.0");
        o["html_url"] = json!("http://example.org/x");
        assert_eq!(release_aus_json(&o, None).unwrap().url, "");
        // Das Paket eines anderen Tags wird nicht genommen
        let mut o = beispiel_release("v0.14.0");
        o["tag_name"] = json!("v0.15.0");
        assert!(release_aus_json(&o, Some("linux-x64"))
            .unwrap()
            .paket
            .is_none());
    }

    #[test]
    fn fehlermeldungen() {
        assert!(statusfehler(401, None, true).msg.contains("Token"));
        assert!(statusfehler(403, Some("0"), false)
            .msg
            .contains("Abfragelimit"));
        assert!(statusfehler(403, Some("0"), false).msg.contains("Token"));
        assert!(!statusfehler(403, Some("0"), true)
            .msg
            .contains("Mit einem Token"));
        assert!(statusfehler(403, Some("50"), true)
            .msg
            .contains("verweigert"));
        assert!(statusfehler(404, None, false)
            .msg
            .contains("nicht gefunden"));
        assert!(statusfehler(500, None, false).msg.contains("500"));
    }

    #[test]
    fn hindernisse_ohne_dateizugriff() {
        let mut r = Release {
            tag: "v0.0.1".into(),
            version: "0.0.1".into(),
            ..Default::default()
        };
        assert!(hindernis(None).unwrap().contains("noch nicht"));
        assert!(hindernis(Some(&r)).unwrap().contains("neueste Version"));
        r.version = "99.0.0".into();
        r.tag = "v99.0.0".into();
        assert!(hindernis(Some(&r)).unwrap().contains("kein Paket"));
        r.paket = Some(Paket {
            id: 5,
            name: "x.zip".into(),
            groesse: 100,
            sha256: String::new(),
        });
        assert!(hindernis(Some(&r)).unwrap().contains("Pruefsumme"));
        r.paket.as_mut().unwrap().sha256 = "a".repeat(64);
        r.paket.as_mut().unwrap().groesse = MAX_PAKET + 1;
        assert!(hindernis(Some(&r)).unwrap().contains("unplausibel"));
    }

    #[test]
    fn zip_gespeichert_und_deflate() {
        let d = temp("zip1");
        let gross = beispieldaten(300_000);
        let klein = b"PrintStat".to_vec();
        for deflate in [false, true] {
            let z = zip_bauen(&[
                ("README.md", b"hallo", true),
                ("printstat", &gross, deflate),
                ("LICENSE", &klein, false),
            ]);
            let zp = d.join("p.zip");
            std::fs::write(&zp, &z).unwrap();
            let ziel = d.join("aus");
            let n = zip_entpacken(&zp, "printstat", &ziel, MAX_PROGRAMM).unwrap();
            assert_eq!(n, gross.len() as u64);
            assert_eq!(std::fs::read(&ziel).unwrap(), gross);
            // Auch die anderen Eintraege lassen sich einzeln finden
            let n = zip_entpacken(&zp, "LICENSE", &ziel, MAX_PROGRAMM).unwrap();
            assert_eq!(n, klein.len() as u64);
            assert_eq!(std::fs::read(&ziel).unwrap(), klein);
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn zip_fehlerfaelle() {
        let d = temp("zip2");
        let daten = beispieldaten(5000);
        let zp = d.join("p.zip");
        let ziel = d.join("aus");

        // Eintrag fehlt; Namen mit Ordnern oder .. passen nicht (kein Zip-Slip)
        let z = zip_bauen(&[
            ("unter/printstat", &daten, false),
            ("../printstat", &daten, false),
            ("printstat.exe", &daten, false),
        ]);
        std::fs::write(&zp, &z).unwrap();
        let e = zip_entpacken(&zp, "printstat", &ziel, MAX_PROGRAMM).unwrap_err();
        assert!(e.msg.contains("enthaelt"), "{}", e.msg);
        assert!(!ziel.exists());

        // Beschaedigte Daten: CRC stimmt nicht, das Ergebnis wird entfernt
        let mut z = zip_bauen(&[("printstat", &daten, false)]);
        z[30 + "printstat".len() + 100] ^= 0xFF;
        std::fs::write(&zp, &z).unwrap();
        let e = zip_entpacken(&zp, "printstat", &ziel, MAX_PROGRAMM).unwrap_err();
        assert!(e.msg.contains("beschaedigt"), "{}", e.msg);
        assert!(!ziel.exists());

        // Zu gross
        let z = zip_bauen(&[("printstat", &daten, true)]);
        std::fs::write(&zp, &z).unwrap();
        let e = zip_entpacken(&zp, "printstat", &ziel, 1000).unwrap_err();
        assert!(e.msg.contains("unplausibel"), "{}", e.msg);

        // Kein ZIP
        std::fs::write(&zp, b"<html>Not Found</html>").unwrap();
        assert!(zip_entpacken(&zp, "printstat", &ziel, MAX_PROGRAMM)
            .unwrap_err()
            .msg
            .contains("kein gueltiges ZIP"));
        std::fs::write(&zp, b"").unwrap();
        assert!(zip_entpacken(&zp, "printstat", &ziel, MAX_PROGRAMM).is_err());
        // Abgeschnittenes Archiv
        let z = zip_bauen(&[("printstat", &daten, false)]);
        std::fs::write(&zp, &z[..z.len() - 30]).unwrap();
        assert!(zip_entpacken(&zp, "printstat", &ziel, MAX_PROGRAMM).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn eintrag_apps_und_features() {
        // Neue Version: beide Werte werden nachgefuehrt
        assert_eq!(
            anzeige_aenderung("0.14.0", "0.13.1", "PrintStat 0.13.1"),
            (
                Some("0.14.0".to_string()),
                Some("PrintStat 0.14.0".to_string())
            )
        );
        // Schon aktuell: nichts zu tun
        assert_eq!(
            anzeige_aenderung("0.14.0", "0.14.0", "PrintStat 0.14.0"),
            (None, None)
        );
        // Ein fremder Anzeigename bleibt unangetastet
        assert_eq!(
            anzeige_aenderung("0.14.0", "0.13.1", "Mein Druckertool"),
            (Some("0.14.0".to_string()), None)
        );
        assert_eq!(
            anzeige_aenderung("0.14.0", "", ""),
            (Some("0.14.0".to_string()), None)
        );
        // Ordner vergleichen
        assert!(gleicher_ordner(
            r"C:\Program Files\PrintStat",
            r"c:\program files\printstat\"
        ));
        assert!(gleicher_ordner(
            "C:/Program Files/PrintStat/",
            r"C:\Program Files\PrintStat"
        ));
        assert!(!gleicher_ordner(
            r"C:\Program Files\PrintStat",
            r"D:\PrintStat"
        ));
        assert!(!gleicher_ordner("", ""));
        assert!(!gleicher_ordner(r"C:\PrintStat", ""));
    }

    #[test]
    fn alt_datei_name() {
        assert_eq!(
            alt_pfad(Path::new("/opt/ps/printstat")),
            PathBuf::from("/opt/ps/printstat.alt")
        );
        assert_eq!(
            alt_pfad(Path::new("C:/ps/printstat.exe")),
            PathBuf::from("C:/ps/printstat.exe.alt")
        );
    }

    #[cfg(unix)]
    fn skript(pfad: &Path, inhalt: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(pfad, inhalt).unwrap();
        std::fs::set_permissions(pfad, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn programm_tauschen() {
        let d = temp("tausch");
        let (ziel, neu, alt) = (
            d.join("printstat"),
            d.join("printstat.neu"),
            d.join("printstat.alt"),
        );
        std::fs::write(&ziel, "alt").unwrap();
        std::fs::write(&neu, "neu").unwrap();
        tausche_programm(&ziel, &neu, &alt).unwrap();
        assert_eq!(std::fs::read_to_string(&ziel).unwrap(), "neu");
        assert_eq!(std::fs::read_to_string(&alt).unwrap(), "alt");
        assert!(!neu.exists());
        // Zweites Update: die Sicherung wird ersetzt
        std::fs::write(&neu, "neuer").unwrap();
        tausche_programm(&ziel, &neu, &alt).unwrap();
        assert_eq!(std::fs::read_to_string(&ziel).unwrap(), "neuer");
        assert_eq!(std::fs::read_to_string(&alt).unwrap(), "neu");
        // Fehlt das neue Programm, bleibt das laufende unveraendert
        assert!(tausche_programm(&ziel, &d.join("gibtsnicht"), &alt).is_err());
        assert_eq!(std::fs::read_to_string(&ziel).unwrap(), "neuer");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn vorabtest_pruefen() {
        let d = temp("vorab");
        let p = d.join("prog");
        skript(&p, "#!/bin/sh\necho 'PrintStat 9.9.9'\necho Copyright\n");
        vorabtest(&p, "9.9.9").unwrap();
        let e = vorabtest(&p, "9.9.8").unwrap_err();
        assert!(e.msg.contains("erwartete Version"), "{}", e.msg);
        skript(&p, "#!/bin/sh\necho 'PrintStat 9.9.9'\nexit 3\n");
        assert!(vorabtest(&p, "9.9.9").is_err());
        skript(&p, "#!/bin/sh\nexit 0\n");
        assert!(vorabtest(&p, "9.9.9").is_err());
        assert!(vorabtest(&d.join("gibtsnicht"), "9.9.9")
            .unwrap_err()
            .msg
            .contains("nicht starten"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    type Aufzeichnung = Arc<Mutex<Vec<(String, String, String)>>>; // (Host, Pfad, Authorization)

    /// Nachbau der GitHub-Schnittstelle: eine "API" und ein davon getrennter "Download-Host".
    #[cfg(unix)]
    struct Nachbau {
        api: Arc<tiny_http::Server>,
        cdn: Arc<tiny_http::Server>,
        api_port: u16,
        anfragen: Aufzeichnung,
    }

    #[cfg(unix)]
    fn merke(a: &Aufzeichnung, host: &str, rq: &tiny_http::Request) -> String {
        let auth = rq
            .headers()
            .iter()
            .find(|h| h.field.equiv("Authorization"))
            .map(|h| h.value.as_str().to_string())
            .unwrap_or_default();
        a.lock()
            .unwrap()
            .push((host.to_string(), rq.url().to_string(), auth.clone()));
        auth
    }

    #[cfg(unix)]
    impl Nachbau {
        fn starte(release: String, paket: Vec<u8>, erwartet_token: &str) -> Nachbau {
            let api = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
            let cdn = Arc::new(tiny_http::Server::http("127.0.0.1:0").unwrap());
            let api_port = api.server_addr().to_ip().unwrap().port();
            let cdn_port = cdn.server_addr().to_ip().unwrap().port();
            let anfragen: Aufzeichnung = Arc::new(Mutex::new(Vec::new()));
            let (a2, an2, tok) = (api.clone(), anfragen.clone(), erwartet_token.to_string());
            std::thread::spawn(move || {
                for rq in a2.incoming_requests() {
                    let auth = merke(&an2, "api", &rq);
                    let accept = rq
                        .headers()
                        .iter()
                        .find(|h| h.field.equiv("Accept"))
                        .map(|h| h.value.as_str().to_string())
                        .unwrap_or_default();
                    let url = rq.url().to_string();
                    let antwort = if !tok.is_empty() && auth != format!("Bearer {tok}") {
                        tiny_http::Response::from_string("{}")
                            .with_status_code(401)
                            .boxed()
                    } else if url == "/repos/o/r/releases/latest" {
                        tiny_http::Response::from_string(release.clone()).boxed()
                    } else if url == "/repos/o/r/releases/assets/12"
                        && accept == "application/octet-stream"
                    {
                        let ziel = format!("http://127.0.0.1:{cdn_port}/dl/paket.zip?sig=1");
                        tiny_http::Response::empty(302)
                            .with_header(
                                tiny_http::Header::from_bytes(&b"Location"[..], ziel.as_bytes())
                                    .unwrap(),
                            )
                            .boxed()
                    } else {
                        tiny_http::Response::from_string("{}")
                            .with_status_code(404)
                            .boxed()
                    };
                    let _ = rq.respond(antwort);
                }
            });
            let (c2, an3) = (cdn.clone(), anfragen.clone());
            std::thread::spawn(move || {
                for rq in c2.incoming_requests() {
                    merke(&an3, "cdn", &rq);
                    let _ = rq.respond(tiny_http::Response::from_data(paket.clone()));
                }
            });
            Nachbau {
                api,
                cdn,
                api_port,
                anfragen,
            }
        }

        fn quelle(&self, token: &str) -> Quelle {
            Quelle {
                basis: format!("http://127.0.0.1:{}", self.api_port),
                repo: "o/r".into(),
                token: token.into(),
                proxy: "direkt".into(),
                strikt: false,
            }
        }
    }

    #[cfg(unix)]
    impl Drop for Nachbau {
        fn drop(&mut self) {
            self.api.unblock();
            self.cdn.unblock();
        }
    }

    #[cfg(unix)]
    #[test]
    fn ablauf_gegen_nachbau() {
        let Some(pl) = plattform() else { return };
        let d = temp("ablauf");
        let programm = b"#!/bin/sh\necho 'PrintStat 9.9.9'\n".to_vec();
        let zip = zip_bauen(&[
            ("README.md", b"hallo", true),
            ("printstat", &programm, true),
        ]);
        let mut v = beispiel_release("v9.9.9");
        v["assets"] = json!([
            {"id": 12, "name": format!("printstat-v9.9.9-{pl}.zip"), "size": zip.len(), "digest": format!("sha256:{}", sha(&zip))}
        ]);
        let n = Nachbau::starte(v.to_string(), zip.clone(), "geheim_123");

        // Pruefen: neueste Version wird gelesen, der Token geht an die API
        let q = n.quelle("geheim_123");
        let rel = neuestes_release(&q).unwrap();
        assert_eq!(rel.version, "9.9.9");
        assert!(ist_neuer(&rel.version, info::VERSION));
        let p = rel.paket.clone().unwrap();
        assert_eq!(p.groesse, zip.len() as u64);

        // Falscher Token und falsches Repository
        let e = neuestes_release(&n.quelle("falsch")).unwrap_err();
        assert!(e.msg.contains("Token"), "{}", e.msg);
        let mut q2 = n.quelle("geheim_123");
        q2.repo = "o/anderes".into();
        assert!(neuestes_release(&q2)
            .unwrap_err()
            .msg
            .contains("nicht gefunden"));

        // Herunterladen (mit Weiterleitung auf einen anderen Host), Pruefsumme, Entpacken, Vorabtest
        n.anfragen.lock().unwrap().clear();
        let neu = vorbereiten(&q, &rel, &d).unwrap();
        assert_eq!(std::fs::read(&neu).unwrap(), programm);
        assert!(!d.join("paket.zip").exists());
        {
            let a = n.anfragen.lock().unwrap();
            let api = a.iter().find(|(h, _, _)| h == "api").unwrap();
            let cdn = a.iter().find(|(h, _, _)| h == "cdn").unwrap();
            assert_eq!(api.2, "Bearer geheim_123");
            assert!(cdn.1.starts_with("/dl/paket.zip"));
            assert_eq!(cdn.2, "", "der Token darf nicht an den Download-Host gehen");
        }

        // Falsche Pruefsumme: der Download wird verworfen
        let mut falsch = p.clone();
        falsch.sha256 = "0".repeat(64);
        let ziel = d.join("falsch.zip");
        let e = herunterladen(&q, &falsch, &ziel).unwrap_err();
        assert!(e.msg.contains("Pruefsumme"), "{}", e.msg);
        assert!(!ziel.exists());
        // Angekuendigte Groesse zu klein / zu gross
        let mut klein = p.clone();
        klein.groesse -= 10;
        assert!(herunterladen(&q, &klein, &ziel)
            .unwrap_err()
            .msg
            .contains("groesser"));
        let mut gross = p.clone();
        gross.groesse += 10;
        assert!(herunterladen(&q, &gross, &ziel)
            .unwrap_err()
            .msg
            .contains("unvollstaendig"));
        drop(n);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn fremde_adressen_werden_abgelehnt() {
        // Strenger Modus: Adressen ausserhalb von GitHub und unverschluesselte Adressen werden nie angefragt
        let q = Quelle {
            basis: "https://api.github.com".into(),
            repo: "o/r".into(),
            token: "t".into(),
            proxy: "direkt".into(),
            strikt: true,
        };
        let a = agent(&q, 5).unwrap();
        for url in [
            "http://api.github.com/x",
            "https://example.org/x",
            "https://github.com.evil.org/x",
            "https://user@github.com/x",
            "ftp://github.com/x",
        ] {
            let e = hole(&q, &a, url, "application/json").err().unwrap();
            assert!(e.msg.contains("nicht erlaubte Adresse"), "{url}: {}", e.msg);
        }
    }
}
