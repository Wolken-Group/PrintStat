//! Anmeldung am Server: Loginseite, Pruefung der Zugangsdaten gegen das Active Directory (LDAP), Sitzungen,
//! Sperre bei Fehlversuchen, Rechte (Administrator, zugelassene Gruppen).
//!
//! Ablauf: Der Browser sendet Benutzername und Kennwort an /api/anmelden. Der Server meldet sich mit diesen Daten per LDAP am
//! Domaenencontroller an (das prueft das Kennwort), liest Konto und Gruppen und legt eine Sitzung im Speicher an. Der Browser
//! bekommt nur ein zufaelliges Token als Cookie (HttpOnly, SameSite=Strict, bei HTTPS Secure). Kennwoerter werden weder
//! gespeichert noch protokolliert.
//!
//! Verbindungsart "signiert" bedeutet hier: LDAP auf Port 389 mit StartTLS (die Leitung ist verschluesselt), "ldaps": Port 636.
//! Mit der Einstellung login.zertifikat_pruefen prueft der Server das Zertifikat des Domaenencontrollers (Aussteller aus dem
//! Zertifikatsspeicher des Rechners, Name passend zur Adresse). Ohne diese Pruefung ist die Leitung zwar verschluesselt,
//! aber ein Angreifer im Netz koennte sich als Domaenencontroller ausgeben und die Kennwoerter mitlesen.
//!
//! Wer angemeldet ist, bestimmt das Verzeichnis, nicht die Eingabe: Nach der Suche des Kontos meldet sich der Server mit dem
//! gefundenen Eintrag (DN) und dem Kennwort noch einmal an. So kann eine Eingabe, die das Verzeichnis einem anderen Konto
//! zuordnet als die Suche (gleicher Name in einer vertrauten Domaene, doppelter Anmeldename), nie zur Sitzung eines fremden
//! Kontos fuehren.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use ldap3::{LdapConn, LdapConnSettings, LdapError, Scope, SearchEntry};
use rand::RngExt;
use sha2::{Digest, Sha256};

use crate::util::{self, log, Jx};
use crate::web::Ctx;
use crate::zugriff::{self, ZugriffInfo};
use crate::{einst, json, Map, V};

pub const COOKIE_NAME: &str = "DSSitzung";
const GRENZE_BENUTZER: u32 = 5;
const GRENZE_ADRESSE: u32 = 20;
const FENSTER_MIN: u64 = 10;
const SPERRE_MIN: u64 = 5;
/// Zeitlimit je Schritt am Domaenencontroller (Verbindungsaufbau samt TLS, Anmeldung, Suche). Ein Domaenencontroller,
/// der nicht antwortet, haelt damit keinen Arbeitsfaden fest.
const LDAP_ZEITLIMIT: Duration = Duration::from_secs(20);
/// So viele Anmeldungen prueft der Server gleichzeitig am Domaenencontroller. Weitere werden kurz abgewiesen, damit
/// viele (auch boeswillige) Anmeldeversuche nicht alle Arbeitsfaeden belegen und die Dashboards erreichbar bleiben.
const MAX_ANMELDUNGEN_GLEICHZEITIG: usize = 4;
static ANMELDUNGEN_LAUFEND: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Platz fuer eine laufende Anmeldung; wird beim Verwerfen wieder frei
struct AnmeldePlatz;

impl AnmeldePlatz {
    fn nehmen() -> Option<AnmeldePlatz> {
        use std::sync::atomic::Ordering::SeqCst;
        if ANMELDUNGEN_LAUFEND.fetch_add(1, SeqCst) >= MAX_ANMELDUNGEN_GLEICHZEITIG {
            ANMELDUNGEN_LAUFEND.fetch_sub(1, SeqCst);
            return None;
        }
        Some(AnmeldePlatz)
    }
}

impl Drop for AnmeldePlatz {
    fn drop(&mut self) {
        ANMELDUNGEN_LAUFEND.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[derive(Clone, Default)]
pub struct LoginKonfig {
    pub domaene: String,
    pub server: String,
    pub verbindung: String,
    pub gruppen: Vec<String>,
    pub leerlauf_minuten: i64,
    pub max_stunden: i64,
    pub nur_https: bool,
    pub zertifikat_pruefen: bool,
}

#[derive(Default)]
pub struct LoginName {
    pub ok: bool,
    pub fehler: String,
    pub name: String,
    pub sam: String,
    pub upn: String,
}

#[derive(Clone, Default)]
pub struct AdGruppe {
    pub name: String,
    pub sam: String,
    pub sid: String,
}

#[derive(Default)]
pub struct AdDaten {
    pub kennwort_ok: bool,
    pub gefunden: bool,
    pub sam: String,
    pub upn: String,
    pub anzeige: String,
    pub sid: String,
    pub aktiv: bool,
    pub netbios: String,
    pub gruppen: Vec<AdGruppe>,
    pub gruppen_fehler: String,
}

#[derive(Clone)]
pub struct Sitzung {
    pub konto: String,
    pub anzeige: String,
    pub sam: String,
    pub upn: String,
    pub sid: String,
    pub netbios: String,
    pub domaene: String,
    pub gruppen_sids: Vec<String>,
    pub gruppen_anzahl: usize,
    pub kennungen: HashSet<String>, // klein geschrieben
    pub erstellt: Instant,
    pub zuletzt: Instant,
    pub ip: String,
}

thread_local! {
    static REQ_SITZUNG: RefCell<Option<Sitzung>> = const { RefCell::new(None) };
    static REQ_ZUGRIFF: RefCell<Option<ZugriffInfo>> = const { RefCell::new(None) };
}

/// Sitzung der gerade bearbeiteten Anfrage (jeder Arbeitsfaden bearbeitet eine Anfrage nach der anderen).
pub fn req_sitzung() -> Option<Sitzung> {
    REQ_SITZUNG.with(|s| s.borrow().clone())
}
pub fn set_req_sitzung(s: Option<Sitzung>) {
    REQ_SITZUNG.with(|x| *x.borrow_mut() = s);
}
pub fn req_zugriff() -> Option<ZugriffInfo> {
    REQ_ZUGRIFF.with(|s| s.borrow().clone())
}
pub fn set_req_zugriff(z: Option<ZugriffInfo>) {
    REQ_ZUGRIFF.with(|x| *x.borrow_mut() = z);
}

struct Versuch {
    n: u32,
    seit: Instant,
    bis: Option<Instant>,
}

static SITZUNGEN: LazyLock<Mutex<HashMap<String, Sitzung>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static VERSUCHE: LazyLock<Mutex<HashMap<String, Versuch>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NETBIOS: Mutex<String> = Mutex::new(String::new());
static LOKALE_ADMINS: Mutex<Option<(Instant, HashSet<String>)>> = Mutex::new(None);

// ---------------------------- Einstellungen ----------------------------
pub fn konfig() -> LoginKonfig {
    let h = einst::alle().unwrap_or_default();
    let g = |k: &str| h.get(k).cloned().unwrap_or_default();
    let mut k = LoginKonfig::default();
    k.domaene = g("login.domaene").trim().to_string();
    k.server = g("login.server").trim().to_string();
    k.verbindung = if g("login.verbindung").trim().eq_ignore_ascii_case("ldaps") {
        "ldaps".into()
    } else {
        "signiert".into()
    };
    k.gruppen = util::teile(&g("login.gruppen"), "[\r\n;]+")
        .into_iter()
        .map(|z| z.trim().to_string())
        .filter(|z| !z.is_empty())
        .collect();
    k.leerlauf_minuten = einst::get_int("login.leerlauf_minuten", 60).max(5);
    k.max_stunden = einst::get_int("login.max_stunden", 12).max(1);
    k.nur_https = util::b(&V::String(g("login.nur_https")));
    k.zertifikat_pruefen = util::b(&V::String(g("login.zertifikat_pruefen")));
    k
}

/// DNS-Name der Domaene: Einstellung, sonst die Domaene dieses Servers (Umgebung, sonst leer).
pub fn domaene(k: &LoginKonfig) -> String {
    if !k.domaene.is_empty() {
        return k.domaene.clone();
    }
    for n in ["USERDNSDOMAIN", "DNSDOMAIN"] {
        if let Ok(d) = std::env::var(n) {
            if !d.is_empty() {
                return d;
            }
        }
    }
    String::new()
}

/// Ziel der LDAP-Verbindung: der eingetragene Domaenencontroller, sonst die Domaene.
pub fn ziel(k: &LoginKonfig) -> String {
    if !k.server.is_empty() {
        k.server.clone()
    } else {
        domaene(k)
    }
}

fn domaen_namen(k: &LoginKonfig) -> Vec<String> {
    let mut l = Vec::new();
    let dns = domaene(k);
    if !dns.is_empty() {
        l.push(dns.clone());
        if let Some(p) = dns.find('.') {
            if p > 0 {
                l.push(dns[..p].to_string());
            }
        }
    }
    if k.domaene.is_empty() {
        if let Ok(ud) = std::env::var("USERDOMAIN") {
            if !ud.is_empty() {
                l.push(ud);
            }
        }
    }
    let nb = NETBIOS.lock().unwrap().clone();
    if !nb.is_empty() {
        l.push(nb);
    }
    l
}

// ---------------------------- Eingabe pruefen ----------------------------
/// Benutzername: "name", "DOMAENE\name" oder "name@domaene" (UPN). Die Domaene muss die eingestellte sein.
pub fn split_name(eingabe: &str, k: &LoginKonfig) -> LoginName {
    let mut r = LoginName::default();
    let t = eingabe.trim();
    let zeichen = t.chars().count();
    if zeichen < 1 {
        r.fehler = "Bitte den Benutzernamen eingeben.".into();
        return r;
    }
    if zeichen > 256 || util::is_match(t, r"[\x00-\x1f]") {
        r.fehler = "Der Benutzername ist ungueltig.".into();
        return r;
    }
    const SAM: &str = r#"^[^\x00-\x1f"/\\\[\]:;|=,+*?<>@]{1,64}$"#;
    if let Some(bs) = t.find('\\') {
        let dom = &t[..bs];
        let sam = &t[bs + 1..];
        if !domaen_namen(k).iter().any(|d| d.eq_ignore_ascii_case(dom)) {
            r.fehler = format!("Die Domaene \"{}\" ist hier nicht zugelassen.", dom);
            return r;
        }
        if !util::is_match(sam, SAM) {
            r.fehler = "Der Benutzername ist ungueltig.".into();
            return r;
        }
        r.sam = sam.into();
        r.name = sam.into();
        r.ok = true;
        return r;
    }
    if let Some(at) = t.find('@') {
        if at > 0 {
            if !util::is_match(
                t,
                r#"^[^\x00-\x1f\s"/\\\[\]:;|=,+*?<>@]{1,64}@[A-Za-z0-9]([A-Za-z0-9.-]{0,253}[A-Za-z0-9])?$"#,
            ) {
                r.fehler = "Der Benutzername ist ungueltig.".into();
                return r;
            }
            r.upn = t.into();
            r.sam = t[..at].into();
            r.name = t.into();
            r.ok = true;
            return r;
        }
    }
    if !util::is_match(t, SAM) {
        r.fehler = "Der Benutzername ist ungueltig.".into();
        return r;
    }
    r.sam = t.into();
    r.name = t.into();
    r.ok = true;
    r
}

// ---------------------------- Active Directory ----------------------------
pub fn ldap_filter_wert(t: &str) -> String {
    t.replace('\\', "\\5c")
        .replace('*', "\\2a")
        .replace('(', "\\28")
        .replace(')', "\\29")
        .replace('\0', "\\00")
}

/// SID aus den Rohbytes (Revision, Anzahl, 48-Bit-Autoritaet, Unterautoritaeten).
pub fn sid_text(roh: &[u8]) -> Option<String> {
    if roh.len() < 8 {
        return None;
    }
    let anz = roh[1] as usize;
    if roh.len() < 8 + anz * 4 {
        return None;
    }
    let mut auth: u64 = 0;
    for b in &roh[2..8] {
        auth = (auth << 8) | *b as u64;
    }
    let mut s = format!("S-{}-{}", roh[0], auth);
    for i in 0..anz {
        let o = 8 + i * 4;
        s.push_str(&format!(
            "-{}",
            u32::from_le_bytes([roh[o], roh[o + 1], roh[o + 2], roh[o + 3]])
        ));
    }
    Some(s)
}

fn ldap_fehler_text(e: &LdapError) -> String {
    match e {
        LdapError::LdapResult { result } => format!("LDAP-Fehler {} {}", result.rc, result.text),
        x => x.to_string(),
    }
}

fn ldap_code(e: &LdapError) -> Option<u32> {
    match e {
        LdapError::LdapResult { result } => Some(result.rc),
        _ => None,
    }
}

/// Verbindung zum Domaenencontroller nach den Einstellungen. Ohne Bind (der folgt in den Aufrufern).
pub fn neue_verbindung(k: &LoginKonfig) -> Result<LdapConn, String> {
    neue_verbindung_mit(k, k.zertifikat_pruefen)
}

/// Verbindung zum Domaenencontroller. pruefen: Das Zertifikat muss von einer Zertifizierungsstelle aus dem
/// Zertifikatsspeicher dieses Rechners stammen und auf den Namen des Ziels ausgestellt sein.
pub fn neue_verbindung_mit(k: &LoginKonfig, pruefen: bool) -> Result<LdapConn, String> {
    let z = ziel(k);
    if z.is_empty() {
        return Err("Es ist keine Domaene eingestellt (Einstellungen > Anmeldung).".into());
    }
    let ldaps = k.verbindung == "ldaps";
    let url = if ldaps {
        format!("ldaps://{}:636", z)
    } else {
        format!("ldap://{}:389", z)
    };
    verbinden(&url, !ldaps, pruefen).map_err(|t| match zertifikat_hinweis(&t, &z) {
        Some(h) => format!("{} ({})", h, t),
        None => t,
    })
}

/// Verbindung zu einer LDAP-Adresse aufbauen (ldap:// mit StartTLS oder ldaps://), mit oder ohne Pruefung des Zertifikats.
/// Der Aufbau samt TLS-Handshake hat ein festes Zeitlimit: Er laeuft in einem eigenen Faden, auf den hoechstens so lange
/// gewartet wird (die Bibliothek begrenzt nur den TCP-Verbindungsaufbau).
fn verbinden(url: &str, starttls: bool, pruefen: bool) -> Result<LdapConn, String> {
    let mut set = LdapConnSettings::new()
        .set_conn_timeout(LDAP_ZEITLIMIT)
        .set_no_tls_verify(!pruefen);
    if starttls {
        set = set.set_starttls(true);
    }
    let url = url.to_string();
    let (tx, rx) = std::sync::mpsc::channel();
    let faden = std::thread::Builder::new()
        .name("ldap-verbindung".into())
        .spawn(move || {
            let _ = tx.send(LdapConn::with_settings(set, &url).map_err(|e| ldap_fehler_text(&e)));
        });
    if faden.is_err() {
        return Err("Die Verbindung zum Domaenencontroller konnte nicht gestartet werden.".into());
    }
    match rx.recv_timeout(LDAP_ZEITLIMIT + Duration::from_secs(5)) {
        Ok(r) => r,
        Err(_) => Err(
            "Zeitueberschreitung beim Verbindungsaufbau zum Domaenencontroller (keine Antwort)."
                .into(),
        ),
    }
}

/// Deutet ein Verbindungsfehler auf das Zertifikat des Domaenencontrollers? Dann ein Hinweis, was zu tun ist.
pub fn zertifikat_hinweis(fehler: &str, ziel: &str) -> Option<String> {
    let f = fehler.to_lowercase();
    if !f.contains("certificate") && !f.contains("zertifikat") {
        return None;
    }
    Some(
        if f.contains("unknownissuer") || f.contains("unknown issuer") {
            "Das Zertifikat des Domaenencontrollers stammt von einer Zertifizierungsstelle, der dieser Rechner nicht vertraut. Das Stammzertifikat der Zertifizierungsstelle in den Zertifikatsspeicher des Rechners aufnehmen (Windows: Vertrauenswuerdige Stammzertifizierungsstellen des Computers; Linux: Zertifikatsspeicher des Systems).".to_string()
        } else if f.contains("notvalidforname") || f.contains("not valid for name") {
            format!("Das Zertifikat des Domaenencontrollers ist nicht auf den Namen {} ausgestellt. Unter \"Domaenencontroller\" den vollstaendigen Namen eintragen, der im Zertifikat steht (z. B. dc01.firma.example).", ziel)
        } else if f.contains("expired") {
            "Das Zertifikat des Domaenencontrollers ist abgelaufen.".to_string()
        } else if f.contains("notvalidyet") || f.contains("not valid yet") {
            "Das Zertifikat des Domaenencontrollers ist noch nicht gueltig (Uhrzeit dieses Rechners pruefen).".to_string()
        } else {
            "Das Zertifikat des Domaenencontrollers wurde nicht anerkannt.".to_string()
        },
    )
}

fn attr(e: &SearchEntry, name: &str) -> String {
    for (k, v) in &e.attrs {
        if k.eq_ignore_ascii_case(name) {
            return v.first().cloned().unwrap_or_default();
        }
    }
    String::new()
}

fn bin_attr(e: &SearchEntry, name: &str) -> Vec<Vec<u8>> {
    for (k, v) in &e.bin_attrs {
        if k.eq_ignore_ascii_case(name) {
            return v.clone();
        }
    }
    // manche Attribute kommen als Text, wenn sie gueltiges UTF-8 sind
    for (k, v) in &e.attrs {
        if k.eq_ignore_ascii_case(name) {
            return v.iter().map(|x| x.as_bytes().to_vec()).collect();
        }
    }
    Vec::new()
}

fn ad_suche(
    con: &mut LdapConn,
    basis: &str,
    filter: &str,
    bereich: Scope,
    attribute: &[&str],
) -> Result<Vec<SearchEntry>, String> {
    let (rs, _res) = con
        .with_timeout(LDAP_ZEITLIMIT)
        .search(basis, bereich, filter, attribute.to_vec())
        .map_err(|e| ldap_fehler_text(&e))?
        .success()
        .map_err(|e| ldap_fehler_text(&e))?;
    // Nur echte Eintraege: Verweise auf andere Verzeichnisbereiche zaehlen nicht als Treffer
    Ok(rs
        .into_iter()
        .filter(|e| !e.is_ref() && !e.is_intermediate())
        .map(SearchEntry::construct)
        .collect())
}

/// Grunddaten des Verzeichnisses (RootDSE): defaultNamingContext, configurationNamingContext, dnsHostName.
pub fn ad_grunddaten(con: &mut LdapConn) -> Result<[String; 3], String> {
    let e = ad_suche(
        con,
        "",
        "(objectClass=*)",
        Scope::Base,
        &[
            "defaultNamingContext",
            "configurationNamingContext",
            "dnsHostName",
        ],
    )?;
    let e = e
        .first()
        .ok_or("Der Domaenencontroller liefert keine Grunddaten (RootDSE).")?;
    Ok([
        attr(e, "defaultNamingContext"),
        attr(e, "configurationNamingContext"),
        attr(e, "dnsHostName"),
    ])
}

/// Anmeldung des Benutzers am Verzeichnis und Lesen von Konto und Gruppen.
/// Ergebnis: kennwort_ok false = Name oder Kennwort stimmt nicht (oder Konto gesperrt, deaktiviert, abgelaufen).
/// Andere Fehler (Controller nicht erreichbar) kommen als Err.
pub fn ad_anmeldung(name: &LoginName, kennwort: &str, k: &LoginKonfig) -> Result<AdDaten, String> {
    let mut d = AdDaten {
        aktiv: true,
        ..Default::default()
    };
    if kennwort.is_empty() {
        return Ok(d);
    }
    let dom = domaene(k);
    let wer = if !name.upn.is_empty() {
        name.upn.clone()
    } else {
        if dom.is_empty() {
            return Err(
                "Fuer die Anmeldung muss die Domaene eingestellt sein (Einstellungen > Anmeldung)."
                    .into(),
            );
        }
        format!("{}@{}", name.sam, dom)
    };
    let mut con = neue_verbindung(k)?;
    match con.with_timeout(LDAP_ZEITLIMIT).simple_bind(&wer, kennwort) {
        Ok(r) => {
            if r.rc == 49 {
                return Ok(d);
            }
            r.success().map_err(|e| ldap_fehler_text(&e))?;
        }
        Err(e) => {
            if ldap_code(&e) == Some(49) {
                return Ok(d);
            }
            return Err(ldap_fehler_text(&e));
        }
    }
    d.kennwort_ok = true;

    let g = ad_grunddaten(&mut con)?;
    let basis = g[0].clone();
    if basis.is_empty() {
        return Err(
            "Der Domaenencontroller nennt keinen Standardbereich (defaultNamingContext).".into(),
        );
    }
    let attrs = [
        "sAMAccountName",
        "userPrincipalName",
        "displayName",
        "cn",
        "objectSid",
        "userAccountControl",
    ];
    let mut filter = if !name.upn.is_empty() {
        format!(
            "(&(objectCategory=person)(objectClass=user)(userPrincipalName={}))",
            ldap_filter_wert(&name.upn)
        )
    } else {
        format!(
            "(&(objectCategory=person)(objectClass=user)(sAMAccountName={}))",
            ldap_filter_wert(&name.sam)
        )
    };
    let mut treffer = ad_suche(&mut con, &basis, &filter, Scope::Subtree, &attrs)?;
    if treffer.is_empty() && !name.upn.is_empty() {
        filter = format!(
            "(&(objectCategory=person)(objectClass=user)(sAMAccountName={}))",
            ldap_filter_wert(&name.sam)
        );
        treffer = ad_suche(&mut con, &basis, &filter, Scope::Subtree, &attrs)?;
    }
    // Mehrere Treffer (doppelter Anmeldename): keine Anmeldung, statt eines der Konten zu waehlen
    if treffer.len() > 1 {
        log::warn(&format!(
            "Anmeldung: Der Name {} ist im Verzeichnis nicht eindeutig ({} Konten). Die Anmeldung wird abgelehnt.",
            name.name,
            treffer.len()
        ));
        let _ = con.unbind();
        return Ok(d);
    }
    let u = match treffer.first() {
        Some(u) if !u.dn.is_empty() => u,
        _ => {
            let _ = con.unbind();
            return Ok(d);
        }
    };
    // Das Kennwort muss zu genau diesem Konto gehoeren: mit dem gefundenen Eintrag noch einmal anmelden.
    let bestaetigt = match con
        .with_timeout(LDAP_ZEITLIMIT)
        .simple_bind(&u.dn, kennwort)
    {
        Ok(r) if r.rc == 0 => true,
        Ok(r) if r.rc == 49 => false,
        Ok(r) => {
            r.success().map_err(|e| ldap_fehler_text(&e))?;
            false
        }
        Err(e) if ldap_code(&e) == Some(49) => false,
        Err(e) => return Err(ldap_fehler_text(&e)),
    };
    if !bestaetigt {
        log::warn(&format!(
            "Anmeldung: Das Verzeichnis ordnet die Eingabe {} einem anderen Konto zu als die Suche ({}). Die Anmeldung wird abgelehnt.",
            name.name, u.dn
        ));
        d.kennwort_ok = false;
        return Ok(d);
    }
    d.gefunden = true;
    d.sam = attr(u, "sAMAccountName");
    d.upn = attr(u, "userPrincipalName");
    d.anzeige = attr(u, "displayName");
    if d.anzeige.is_empty() {
        d.anzeige = attr(u, "cn");
    }
    d.sid = bin_attr(u, "objectSid")
        .first()
        .and_then(|b| sid_text(b))
        .unwrap_or_default();
    let uac: i64 = attr(u, "userAccountControl").parse().unwrap_or(0);
    if uac & 2 != 0 {
        d.aktiv = false;
    }

    // NetBIOS-Name der Domaene (fuer die Schreibweise DOMAENE\name)
    if !g[1].is_empty() {
        let f = format!(
            "(&(objectClass=crossRef)(nCName={}))",
            ldap_filter_wert(&basis)
        );
        if let Ok(x) = ad_suche(
            &mut con,
            &format!("CN=Partitions,{}", g[1]),
            &f,
            Scope::OneLevel,
            &["nETBIOSName"],
        ) {
            if let Some(e) = x.first() {
                d.netbios = attr(e, "nETBIOSName");
            }
        }
    }
    if d.netbios.is_empty() && !dom.is_empty() {
        let teil = dom.split('.').next().unwrap_or(&dom);
        d.netbios = teil.to_uppercase();
    }
    if !d.netbios.is_empty() {
        *NETBIOS.lock().unwrap() = d.netbios.clone();
    }

    // Gruppen: tokenGroups enthaelt die Kennungen aller Sicherheitsgruppen, auch verschachtelte und die primaere Gruppe
    let udn = u.dn.clone();
    let res: Result<(), String> = (|| {
        let t = ad_suche(
            &mut con,
            &udn,
            "(objectClass=*)",
            Scope::Base,
            &["tokenGroups"],
        )?;
        let mut sids: Vec<String> = Vec::new();
        if let Some(e) = t.first() {
            for b in bin_attr(e, "tokenGroups") {
                if let Some(s) = sid_text(&b) {
                    sids.push(s);
                }
            }
        }
        let mut namen: HashMap<String, AdGruppe> = HashMap::new();
        for teil in sids.chunks(40) {
            let f = format!(
                "(|{})",
                teil.iter()
                    .map(|s| format!("(objectSid={})", s))
                    .collect::<String>()
            );
            match ad_suche(
                &mut con,
                &basis,
                &f,
                Scope::Subtree,
                &["sAMAccountName", "cn", "objectSid"],
            ) {
                Ok(l) => {
                    for ge in l {
                        if let Some(gs) =
                            bin_attr(&ge, "objectSid").first().and_then(|b| sid_text(b))
                        {
                            namen.insert(
                                gs.to_lowercase(),
                                AdGruppe {
                                    name: attr(&ge, "cn"),
                                    sam: attr(&ge, "sAMAccountName"),
                                    sid: String::new(),
                                },
                            );
                        }
                    }
                }
                Err(e) => {
                    if d.gruppen_fehler.is_empty() {
                        d.gruppen_fehler =
                            format!("Die Namen der Gruppen konnten nicht gelesen werden: {}", e);
                    }
                }
            }
        }
        for s in sids {
            let mut gr = AdGruppe {
                sid: s.clone(),
                ..Default::default()
            };
            if let Some(n) = namen.get(&s.to_lowercase()) {
                gr.name = n.name.clone();
                gr.sam = n.sam.clone();
            }
            d.gruppen.push(gr);
        }
        Ok(())
    })();
    if let Err(e) = res {
        d.gruppen_fehler = e;
    }
    let _ = con.unbind();
    Ok(d)
}

/// Kennungen der Mitglieder der lokalen Gruppe Administratoren dieses Servers (nur Windows), fuenf Minuten im Speicher.
pub fn lokale_admin_sids() -> HashSet<String> {
    {
        let g = LOKALE_ADMINS.lock().unwrap();
        if let Some((z, s)) = g.as_ref() {
            if z.elapsed() < Duration::from_secs(300) {
                return s.clone();
            }
        }
    }
    #[allow(unused_mut)]
    let mut set: HashSet<String> = HashSet::new();
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let r = std::process::Command::new(crate::util::systemprogramm("powershell.exe"))
            .args(["-NoProfile", "-NonInteractive", "-Command", "Get-LocalGroupMember -SID S-1-5-32-544 -ErrorAction SilentlyContinue | ForEach-Object { $_.SID.Value }"])
            .creation_flags(0x0800_0000)
            .output();
        if let Ok(o) = r {
            for z in String::from_utf8_lossy(&o.stdout).lines() {
                let t = z.trim();
                if t.starts_with("S-1-") {
                    set.insert(t.to_lowercase());
                }
            }
        }
    }
    *LOKALE_ADMINS.lock().unwrap() = Some((Instant::now(), set.clone()));
    set
}

/// Konto, unter dem der Server laeuft (DOMAENE\Name oder Name).
pub fn server_konto() -> String {
    let u = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    match std::env::var("USERDOMAIN") {
        Ok(d) if !d.is_empty() && !u.is_empty() => format!("{}\\{}", d, u),
        _ => u,
    }
}

// ---------------------------- Sitzungen ----------------------------
fn neues_token() -> String {
    let mut b = [0u8; 32];
    rand::rng().fill(&mut b);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(b)
}

fn token_hash(t: &str) -> String {
    util::hex(&Sha256::digest(t.as_bytes()))
}

fn cookie_token(ctx: &Ctx) -> String {
    let t = ctx.cookie(COOKIE_NAME);
    if util::is_match(&t, "^[A-Za-z0-9_-]{43}$") {
        t
    } else {
        String::new()
    }
}

/// Sitzung dieser Anfrage oder None. Abgelaufene Sitzungen (Leerlauf oder Hoechstdauer) werden entfernt.
pub fn sitzung_der_anfrage(ctx: &Ctx) -> Option<Sitzung> {
    let tok = cookie_token(ctx);
    if tok.is_empty() {
        return None;
    }
    let hash = token_hash(&tok);
    let k = konfig();
    let mut m = SITZUNGEN.lock().unwrap();
    let sitz = m.get_mut(&hash)?;
    let jetzt = Instant::now();
    if jetzt.duration_since(sitz.zuletzt).as_secs() > (k.leerlauf_minuten * 60) as u64
        || jetzt.duration_since(sitz.erstellt).as_secs() > (k.max_stunden * 3600) as u64
    {
        m.remove(&hash);
        return None;
    }
    // Die automatische Aktualisierung der Seite (Kopf X-DS-Auto) haelt eine Sitzung nicht am Leben, sonst gaebe es keinen Leerlauf
    if ctx.kopf("x-ds-auto") != "1" {
        sitz.zuletzt = jetzt;
    }
    Some(sitz.clone())
}

fn kennungen(d: &AdDaten) -> HashSet<String> {
    let mut set = HashSet::new();
    let nb = &d.netbios;
    for n in [&d.sam, &d.upn, &d.sid] {
        if !n.is_empty() {
            set.insert(n.to_lowercase());
        }
    }
    if !d.sam.is_empty() && !nb.is_empty() {
        set.insert(format!("{}\\{}", nb, d.sam).to_lowercase());
    }
    for g in &d.gruppen {
        for n in [&g.name, &g.sam, &g.sid] {
            if !n.is_empty() {
                set.insert(n.to_lowercase());
            }
        }
        if !nb.is_empty() {
            for n in [&g.name, &g.sam] {
                if !n.is_empty() {
                    set.insert(format!("{}\\{}", nb, n).to_lowercase());
                }
            }
        }
    }
    set
}

fn zu_sitzung(d: &AdDaten, ip: &str, domaene: &str) -> Sitzung {
    let mut konto = d.sam.clone();
    if !d.netbios.is_empty() && !d.sam.is_empty() {
        konto = format!("{}\\{}", d.netbios, d.sam);
    }
    let anzeige = if d.anzeige.is_empty() {
        konto.clone()
    } else {
        d.anzeige.clone()
    };
    let jetzt = Instant::now();
    Sitzung {
        konto,
        anzeige,
        sam: d.sam.clone(),
        upn: d.upn.clone(),
        sid: d.sid.clone(),
        netbios: d.netbios.clone(),
        domaene: domaene.to_string(),
        gruppen_sids: d
            .gruppen
            .iter()
            .filter(|g| !g.sid.is_empty())
            .map(|g| g.sid.clone())
            .collect(),
        gruppen_anzahl: d.gruppen.len(),
        kennungen: kennungen(d),
        erstellt: jetzt,
        zuletzt: jetzt,
        ip: ip.to_string(),
    }
}

fn registrieren(s: Sitzung, k: &LoginKonfig) -> String {
    let token = neues_token();
    let mut m = SITZUNGEN.lock().unwrap();
    let jetzt = Instant::now();
    m.retain(|_, x| {
        jetzt.duration_since(x.zuletzt).as_secs() <= (k.leerlauf_minuten * 60) as u64
            && jetzt.duration_since(x.erstellt).as_secs() <= (k.max_stunden * 3600) as u64
    });
    if m.len() > 500 {
        let mut alle: Vec<(String, Instant)> =
            m.iter().map(|(k, v)| (k.clone(), v.zuletzt)).collect();
        alle.sort_by_key(|x| x.1);
        let anz = m.len() - 450;
        for (k, _) in alle.into_iter().take(anz) {
            m.remove(&k);
        }
    }
    m.insert(token_hash(&token), s);
    token
}

fn entfernen(ctx: &Ctx) {
    let tok = cookie_token(ctx);
    if !tok.is_empty() {
        SITZUNGEN.lock().unwrap().remove(&token_hash(&tok));
    }
}

fn set_cookie(ctx: &mut Ctx, token: &str, loeschen: bool) {
    let mut w = format!(
        "{}={}; Path=/; HttpOnly; SameSite=Strict",
        COOKIE_NAME, token
    );
    if loeschen {
        w.push_str("; Max-Age=0; Expires=Thu, 01 Jan 1970 00:00:00 GMT");
    }
    if ctx.sicher {
        w.push_str("; Secure");
    }
    ctx.add_kopf("Set-Cookie", &w);
}

// ---------------------------- Sperre bei Fehlversuchen ----------------------------
fn sperre(benutzer: &str, ip: &str) -> u64 {
    let jetzt = Instant::now();
    let m = VERSUCHE.lock().unwrap();
    let mut rest = 0;
    for schl in [
        format!("u:{}", benutzer.to_lowercase()),
        format!("i:{}", ip),
    ] {
        if let Some(e) = m.get(&schl) {
            if let Some(bis) = e.bis {
                if bis > jetzt {
                    let sek = (bis - jetzt).as_secs_f64().ceil() as u64;
                    rest = rest.max(sek);
                }
            }
        }
    }
    rest
}

fn fehlversuch(benutzer: &str, ip: &str) {
    let jetzt = Instant::now();
    let mut m = VERSUCHE.lock().unwrap();
    if m.len() > 2000 {
        m.retain(|_, v| {
            jetzt.duration_since(v.seit).as_secs() <= FENSTER_MIN * 60
                || v.bis.map(|b| b >= jetzt).unwrap_or(false)
        });
    }
    // Feste Obergrenze, auch wenn sehr viele Namen oder Adressen probiert werden: dann bleiben nur die laufenden Sperren
    if m.len() > 20000 {
        m.retain(|_, v| v.bis.map(|b| b >= jetzt).unwrap_or(false));
    }
    if m.len() > 40000 {
        m.clear();
    }
    let schluessel = [
        format!("u:{}", benutzer.to_lowercase()),
        format!("i:{}", ip),
    ];
    let grenzen = [GRENZE_BENUTZER, GRENZE_ADRESSE];
    for i in 0..2 {
        let e = m.entry(schluessel[i].clone()).or_insert(Versuch {
            n: 0,
            seit: jetzt,
            bis: None,
        });
        if jetzt.duration_since(e.seit).as_secs() > FENSTER_MIN * 60 {
            *e = Versuch {
                n: 0,
                seit: jetzt,
                bis: None,
            };
        }
        e.n += 1;
        if e.n >= grenzen[i] {
            e.bis = Some(jetzt + Duration::from_secs(SPERRE_MIN * 60));
            e.n = 0;
            e.seit = jetzt;
        }
    }
}

fn fehlversuche_loeschen(benutzer: &str) {
    VERSUCHE
        .lock()
        .unwrap()
        .remove(&format!("u:{}", benutzer.to_lowercase()));
}

// ---------------------------- Rechte ----------------------------
/// Steht ein Eintrag der Liste (Konto oder Gruppe) fuer diesen Benutzer? Erlaubt sind name, DOMAENE\name, UPN und SID.
pub fn test_eintrag(s: &Sitzung, eintrag: &str) -> bool {
    let e = eintrag.trim();
    if e.is_empty() {
        return false;
    }
    if s.kennungen.contains(&e.to_lowercase()) {
        return true;
    }
    if let Some(p) = e.find('\\') {
        if p > 0 {
            let dom = &e[..p];
            let rest = &e[p + 1..];
            let mut eigene = vec![s.netbios.clone(), s.domaene.clone()];
            if let Some(pu) = s.domaene.find('.') {
                if pu > 0 {
                    eigene.push(s.domaene[..pu].to_string());
                }
            }
            if eigene.iter().any(|x| x.eq_ignore_ascii_case(dom))
                && s.kennungen.contains(&rest.to_lowercase())
            {
                return true;
            }
        }
    }
    false
}

/// Administrator: Konto oder Gruppe aus der Liste server.admins. Ist die Liste leer, gelten Domaenen- und
/// Organisations-Administratoren, lokale Administratoren des Servers und das Konto, unter dem der Server selbst laeuft.
pub fn ist_admin(s: Option<&Sitzung>, liste: Option<&[String]>) -> bool {
    let s = match s {
        Some(s) => s,
        None => return false,
    };
    let eigene;
    let liste = match liste {
        Some(l) => l,
        None => {
            eigene = einst::admin_liste();
            &eigene
        }
    };
    if !liste.is_empty() {
        return liste.iter().any(|e| test_eintrag(s, e));
    }
    for sid in &s.gruppen_sids {
        if sid == "S-1-5-32-544"
            || util::like(sid, "S-1-5-21-*-512").unwrap_or(false)
            || util::like(sid, "S-1-5-21-*-519").unwrap_or(false)
        {
            return true;
        }
    }
    let lokal = lokale_admin_sids();
    if lokal.contains(&s.sid.to_lowercase())
        || s.gruppen_sids
            .iter()
            .any(|x| lokal.contains(&x.to_lowercase()))
    {
        return true;
    }
    let sk = server_konto();
    !sk.is_empty() && s.kennungen.contains(&sk.to_lowercase())
}

/// Darf sich dieses Konto anmelden? Administratoren immer. Alle anderen nur, wenn ihnen unter Einstellungen > Zugriff
/// mindestens ein Standort freigegeben ist. Ist zusaetzlich die Liste login.gruppen gefuellt, muss das Konto auch einer dieser Gruppen angehoeren.
pub fn zugelassen(s: &Sitzung, k: &LoginKonfig) -> bool {
    if ist_admin(Some(s), None) {
        return true;
    }
    if !gruppe_zugelassen(s, k) {
        return false;
    }
    zugriff::fuer_sitzung(Some(s)).regeln > 0
}

/// Gehoert das Konto einer der zugelassenen Gruppen an (login.gruppen)? Eine leere Liste schraenkt nicht ein.
pub fn gruppe_zugelassen(s: &Sitzung, k: &LoginKonfig) -> bool {
    k.gruppen.is_empty() || k.gruppen.iter().any(|e| test_eintrag(s, e))
}

// ---------------------------- Oberflaeche: Anmelden, Abmelden, Status ----------------------------
pub fn daten(ctx: &Ctx) -> V {
    let k = konfig();
    json!({
        "modus": crate::cfg::CFG.auth(),
        "titel": einst::get("allgemein.titel"),
        "domaene": domaene(&k),
        "angemeldet": req_sitzung().is_some(),
        "sicher": ctx.sicher,
        "lokal": ctx.ist_lokal(),
        "nurHttps": k.nur_https
    })
}

pub fn anmelden(ctx: &mut Ctx) {
    let ip = ctx.ip();
    if crate::cfg::CFG.auth() == "Keine" {
        return ctx.send_fehler(
            400,
            "Die Anmeldung ist abgeschaltet (Startparameter -Auth Keine).",
        );
    }
    let k = konfig();
    if k.nur_https && !ctx.sicher && !ctx.ist_lokal() {
        return ctx.send_fehler(
            403,
            "Die Anmeldung ist nur ueber HTTPS erlaubt. Bitte die Adresse mit https:// aufrufen.",
        );
    }
    let b: Option<Map<String, V>> = match ctx.lies_json() {
        Ok(b) => b,
        Err(e) => return ctx.send_fehler(400, &e.msg),
    };
    let (mut eingabe, kennwort) = match &b {
        Some(b) => (b.s("benutzer"), b.s("kennwort")),
        None => (String::new(), String::new()),
    };
    if eingabe.trim().is_empty() || kennwort.is_empty() {
        return ctx.send_fehler(400, "Bitte Benutzername und Kennwort eingeben.");
    }
    if eingabe.chars().count() > 256 || kennwort.chars().count() > 256 {
        return ctx.send_fehler(400, "Benutzername oder Kennwort ist zu lang.");
    }
    // Steuerzeichen nie in das Protokoll oder die Auswertung lassen
    eingabe = util::ersetze(&eingabe, r"[\x00-\x1f]", "?");
    let p = split_name(&eingabe, &k);
    // Fehlversuche zaehlen je Konto, egal ob name, DOMAENE\name oder name@domaene eingegeben wurde
    let schluessel = if p.ok { p.sam.clone() } else { eingabe.clone() };

    let warte = sperre(&schluessel, &ip);
    if warte > 0 {
        log::warn(&format!(
            "Anmeldung von {} ({}) abgewiesen: zu viele Fehlversuche, gesperrt fuer {} s.",
            eingabe, ip, warte
        ));
        let min = (warte as f64 / 60.0).ceil() as u64;
        return ctx.send_fehler(
            429,
            &format!(
                "Zu viele Fehlversuche. Bitte in {} Minute(n) erneut versuchen.",
                min
            ),
        );
    }
    if !p.ok {
        fehlversuch(&schluessel, &ip);
        log::warn(&format!(
            "Anmeldung von {} ({}) abgewiesen: {}",
            eingabe, ip, p.fehler
        ));
        return ctx.send_fehler(401, &p.fehler);
    }

    let _platz = match AnmeldePlatz::nehmen() {
        Some(p) => p,
        None => return ctx.send_fehler(
            503,
            "Zurzeit laufen sehr viele Anmeldungen. Bitte in einigen Sekunden erneut versuchen.",
        ),
    };
    let d = match ad_anmeldung(&p, &kennwort, &k) {
        Ok(d) => d,
        Err(ex) => {
            log::fehler(&format!("Anmeldung von {}: Das Active Directory konnte nicht abgefragt werden: {} [Ziel {}, {}]", eingabe, ex, ziel(&k), k.verbindung));
            return ctx.send_fehler(503, "Das Active Directory konnte nicht abgefragt werden. Einzelheiten stehen im Protokoll des Servers (Einstellungen > Anmeldung zeigt die Verbindung).");
        }
    };
    if !d.kennwort_ok {
        fehlversuch(&schluessel, &ip);
        log::warn(&format!("Anmeldung von {} ({}) fehlgeschlagen: Benutzername oder Kennwort falsch (oder Konto gesperrt, deaktiviert, abgelaufen).", eingabe, ip));
        std::thread::sleep(Duration::from_millis(400));
        return ctx.send_fehler(401, "Benutzername oder Kennwort ist falsch.");
    }
    if !d.gefunden || !d.aktiv {
        fehlversuch(&schluessel, &ip);
        log::warn(&format!("Anmeldung von {} ({}) abgewiesen: Das Konto wurde in der Domaene nicht gefunden oder ist deaktiviert.", eingabe, ip));
        std::thread::sleep(Duration::from_millis(400));
        return ctx.send_fehler(401, "Benutzername oder Kennwort ist falsch.");
    }
    if !d.gruppen_fehler.is_empty() {
        log::warn(&format!(
            "Anmeldung von {}: Die Gruppen konnten nicht vollstaendig gelesen werden: {}",
            eingabe, d.gruppen_fehler
        ));
    }
    let dom = domaene(&k);
    let sitz = zu_sitzung(&d, &ip, &dom);
    if !zugelassen(&sitz, &k) {
        log::warn(&format!("Anmeldung von {} ({}) abgewiesen: Dem Konto ist kein Standort freigegeben (Einstellungen > Zugriff), oder es gehoert keiner der zugelassenen Gruppen an.", sitz.konto, ip));
        return ctx.send_fehler(403, "Dieses Konto hat keinen Zugriff auf PrintStat. Den Zugriff vergibt ein Administrator (Einstellungen > Zugriff).");
    }
    let konto = sitz.konto.clone();
    let anzeige = sitz.anzeige.clone();
    let gruppen = sitz.gruppen_anzahl;
    let admin = ist_admin(Some(&sitz), None);
    let token = registrieren(sitz, &k);
    fehlversuche_loeschen(&schluessel);
    set_cookie(ctx, &token, false);
    log::info(&format!(
        "Angemeldet: {} von {} ({} Gruppen{})",
        konto,
        ip,
        gruppen,
        if admin { ", Administrator" } else { "" }
    ));
    ctx.send_json(&json!({"ok": true, "benutzer": konto, "anzeigename": anzeige, "admin": admin}));
}

/// Sitzung beenden und Cookie loeschen, ohne Antwort zu senden.
pub fn abmelden_stumm(ctx: &mut Ctx) {
    entfernen(ctx);
    set_cookie(ctx, "", true);
}

pub fn abmelden(ctx: &mut Ctx) {
    let sitz = req_sitzung();
    entfernen(ctx);
    set_cookie(ctx, "", true);
    if let Some(s) = sitz {
        log::info(&format!("Abgemeldet: {}", s.konto));
    }
    ctx.send_json(&json!({"ok": true}));
}

/// Erkennt der Server das Zertifikat des Domaenencontrollers an? Baut dazu eine Verbindung mit Pruefung auf (ohne Anmeldung).
/// Ok(true): anerkannt. Ok(false) mit Text: nicht anerkannt. Err: Der Domaenencontroller ist aus anderem Grund nicht erreichbar.
pub fn test_zertifikat(k: &LoginKonfig) -> Result<(bool, String), String> {
    match neue_verbindung_mit(k, true) {
        Ok(mut con) => {
            let _ = con.unbind();
            Ok((true, String::new()))
        }
        Err(e) => {
            if zertifikat_hinweis(&e, &ziel(k)).is_some() {
                Ok((false, e))
            } else {
                Err(e)
            }
        }
    }
}

/// Einstellungen > Anmeldung > Verbindung pruefen: Erreicht der Server einen Domaenencontroller (ohne Anmeldung)?
/// Das Zertifikat wird dabei immer beurteilt, auch wenn die Pruefung (noch) ausgeschaltet ist.
pub fn test_verbindung() -> V {
    let k = konfig();
    let mut r = json!({"ok": false, "meldung": "", "domaene": "", "controller": "", "zertifikatGeprueft": k.zertifikat_pruefen, "zertifikatOk": V::Null, "zertifikatMeldung": ""});
    let dom = domaene(&k);
    if dom.is_empty() && k.server.is_empty() {
        r["meldung"] = "Es ist keine Domaene eingestellt.".into();
        return r;
    }
    r["domaene"] = dom.into();
    let res: Result<[String; 3], String> = (|| {
        let mut con = neue_verbindung(&k)?;
        let g = ad_grunddaten(&mut con)?;
        let _ = con.unbind();
        Ok(g)
    })();
    match res {
        Ok(g) => {
            let art = if k.verbindung == "ldaps" {
                "LDAPS, Port 636"
            } else {
                "LDAP, Port 389, verschluesselt mit StartTLS"
            };
            r["ok"] = true.into();
            r["controller"] = g[2].clone().into();
            r["meldung"] = format!("Der Domaenencontroller {} ist erreichbar ({}, Verzeichnis {}). Konto und Gruppen werden bei jeder Anmeldung mit den Zugangsdaten des Benutzers gelesen.", g[2], art, g[0]).into();
        }
        Err(e) => r["meldung"] = format!("Die Verbindung ist fehlgeschlagen: {}", e).into(),
    }
    if k.zertifikat_pruefen {
        if r["ok"] == true {
            r["zertifikatOk"] = true.into();
            r["zertifikatMeldung"] =
                "Das Zertifikat des Domaenencontrollers wurde geprueft und anerkannt.".into();
        }
    } else {
        match test_zertifikat(&k) {
            Ok((true, _)) => {
                r["zertifikatOk"] = true.into();
                r["zertifikatMeldung"] = "Das Zertifikat des Domaenencontrollers wuerde anerkannt. Die Pruefung ist aber ausgeschaltet: Bitte \"Zertifikat des Domaenencontrollers pruefen\" einschalten und speichern.".into();
            }
            Ok((false, e)) => {
                r["zertifikatOk"] = false.into();
                r["zertifikatMeldung"] = format!("Die Pruefung des Zertifikats ist ausgeschaltet und wuerde derzeit fehlschlagen: {}", e).into();
            }
            Err(_) => {}
        }
    }
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sid_aus_bytes() {
        let roh = [1u8, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
        assert_eq!(sid_text(&roh).unwrap(), "S-1-5-32-544");
    }

    #[test]
    fn namen_zerlegen() {
        let mut k = LoginKonfig::default();
        k.domaene = "firma.example".into();
        let r = split_name("FIRMA\\max", &k);
        assert!(r.ok && r.sam == "max");
        assert!(!split_name("ANDERE\\max", &k).ok);
        let u = split_name("max@firma.example", &k);
        assert!(u.ok && u.upn == "max@firma.example");
        assert!(!split_name("a*b", &k).ok);
    }

    #[test]
    fn filter_maskiert() {
        assert_eq!(ldap_filter_wert("a*(b)\\"), "a\\2a\\28b\\29\\5c");
    }

    /// TLS-Gegenstelle mit selbst signiertem Zertifikat (wie ein Domaenencontroller, dem der Rechner nicht vertraut)
    fn tls_gegenstelle() -> u16 {
        use std::net::TcpListener;
        let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let kette = vec![rustls::pki_types::CertificateDer::from(
            ck.cert.der().to_vec(),
        )];
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(ck.signing_key.serialize_der()),
        );
        let cfg = std::sync::Arc::new(
            rustls::ServerConfig::builder_with_provider(crate::db::crypto_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(kette, key)
                .unwrap(),
        );
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let cfg = cfg.clone();
                std::thread::spawn(move || {
                    use std::io::Read;
                    let c = rustls::ServerConnection::new(cfg).unwrap();
                    let mut t = rustls::StreamOwned::new(c, s);
                    let mut b = [0u8; 256];
                    while let Ok(n) = t.read(&mut b) {
                        if n == 0 {
                            break;
                        }
                    }
                });
            }
        });
        port
    }

    #[test]
    fn zertifikat_des_domaenencontrollers_wird_geprueft() {
        let port = tls_gegenstelle();
        let url = format!("ldaps://localhost:{}", port);
        // Mit Pruefung: ein Zertifikat ohne vertrauten Aussteller wird abgelehnt und als Zertifikatsfehler erkannt
        let fehler = match verbinden(&url, false, true) {
            Ok(_) => panic!("Das selbst signierte Zertifikat wurde anerkannt"),
            Err(e) => e,
        };
        let hinweis = zertifikat_hinweis(&fehler, "localhost");
        assert!(
            hinweis.is_some(),
            "nicht als Zertifikatsfehler erkannt: {fehler}"
        );
        assert!(
            hinweis.unwrap().contains("Zertifizierungsstelle"),
            "{fehler}"
        );
        // Ohne Pruefung (bisheriges Verhalten) kommt die Verbindung zustande
        assert!(verbinden(&url, false, false).is_ok());
    }

    #[test]
    fn zertifikatsfehler_erkennen() {
        assert!(zertifikat_hinweis("connection refused", "dc01").is_none());
        let h = zertifikat_hinweis("invalid peer certificate: UnknownIssuer", "dc01").unwrap();
        assert!(h.contains("Zertifizierungsstelle"));
        let h = zertifikat_hinweis("invalid peer certificate: NotValidForName", "firma.example")
            .unwrap();
        assert!(h.contains("firma.example"));
    }
}
