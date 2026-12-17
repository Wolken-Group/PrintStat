//! HTTPS fuer den PrintStat-Server.
//!
//! Der Server beendet TLS selbst (rustls, in der Annahme der Verbindungen, siehe annahme.rs). Das Zertifikat kommt aus Dateien (PEM-Zertifikat mit privatem Schluessel
//! oder PFX mit Kennwort) oder, nur unter Windows, aus dem Computerspeicher (LocalMachine\My; das Zertifikat wird mit
//! PowerShell exportiert, der private Schluessel muss dafuer exportierbar sein). Es braucht keine Administratorrechte.
//! Eine Aenderung der Einstellungen wirkt nach einem Neustart des Servers. Der Status steht in HTTPS (gemeinsamer Zustand,
//! von allen Arbeitern lesbar).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};

use base64::Engine;
use chrono::{DateTime, Local, NaiveDateTime};
use rustls_pki_types::pem::PemObject;
use sha1::{Digest, Sha1};
use x509_parser::prelude::*;

use crate::cfg::{Shared, CFG};
use crate::util::{self, log};
use crate::{bail, einst, json, Err, R, V};

pub static HTTPS: LazyLock<Shared> = LazyLock::new(Shared::new);

/// TLS-Konfiguration des Servers (Zertifikatskette und privater Schluessel), nachdem init sie geladen hat
static GELADEN: Mutex<Option<Arc<rustls::ServerConfig>>> = Mutex::new(None);

#[derive(Clone, Default)]
pub struct HttpsEinst {
    pub modus: String,
    pub port: i64,
    pub http: String,
    pub fingerabdruck: String,
    pub betreff: String,
    pub datei_typ: String,
    pub pfx_datei: String,
    pub pfx_kennwort: String,
    pub pfx_kennwort_gesetzt: bool,
    pub pfx_kennwort_fehler: bool,
    pub pem_zertifikat: String,
    pub pem_schluessel: String,
    pub kennwort_neu: bool,
    pub kennwort_loeschen: bool,
}

/// Aus Dateien (oder dem Computerspeicher) geladenes Zertifikat
pub struct GeladenesZertifikat {
    /// DER des Serverzertifikats, danach die weiteren Zertifikate der Kette
    pub kette: Vec<Vec<u8>>,
    /// PKCS#8- oder PKCS#1-DER des privaten Schluessels
    pub schluessel: Option<(Vec<u8>, bool)>,
    pub quelle: String,
}

// ---------------------------- Allgemeines ----------------------------
/// Laeuft der Prozess mit erhoehten Rechten (Administrator bzw. root)? Fuer den Betrieb nicht noetig, nur zur Anzeige.
pub fn prozess_erhoeht() -> bool {
    #[cfg(windows)]
    {
        std::process::Command::new(crate::util::systemprogramm("net.exe"))
            .arg("session")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        std::fs::read_to_string("/proc/self/status")
            .map(|t| {
                t.lines()
                    .any(|l| l.starts_with("Uid:") && l.split_whitespace().nth(2) == Some("0"))
            })
            .unwrap_or(false)
    }
}

/// Fingerabdruck als 40 Hexzeichen in Grossbuchstaben (Leerzeichen und Trennzeichen entfallen)
pub fn fingerabdruck_text(text: &str) -> String {
    text.chars()
        .filter(|c| c.is_ascii_hexdigit())
        .collect::<String>()
        .to_uppercase()
}

fn thumbprint(der: &[u8]) -> String {
    let mut h = Sha1::new();
    h.update(der);
    h.finalize().iter().map(|b| format!("{:02X}", b)).collect()
}

/// Einstellungen aus der Datenbank (das Kennwort der PFX-Datei ist entschluesselt, nie an den Browser senden)
pub fn einstellungen() -> R<HttpsEinst> {
    let h: HashMap<String, String> = einst::alle()?;
    let g = |k: &str| h.get(k).cloned().unwrap_or_default();
    let mut e = HttpsEinst {
        port: 8443,
        ..Default::default()
    };
    if let Ok(z) = g("https.port").trim().parse::<i64>() {
        if (1..=65535).contains(&z) {
            e.port = z;
        }
    }
    let mut modus = g("https.modus").trim().to_lowercase();
    if modus != "computer" && modus != "datei" {
        modus = "aus".into();
    }
    e.modus = modus;
    let mut http = g("https.http").trim().to_lowercase();
    if http != "parallel" && http != "aus" {
        http = "umleiten".into();
    }
    e.http = http;
    let mut typ = g("https.datei_typ").trim().to_lowercase();
    if typ != "pem" {
        typ = "pfx".into();
    }
    e.datei_typ = typ;
    e.pfx_kennwort_gesetzt = !g("https.pfx_kennwort").is_empty();
    if e.pfx_kennwort_gesetzt {
        match util::unprotect_text(&g("https.pfx_kennwort")) {
            Ok(k) => e.pfx_kennwort = k,
            Err(_) => e.pfx_kennwort_fehler = true,
        }
    }
    e.fingerabdruck = fingerabdruck_text(&g("https.fingerabdruck"));
    e.betreff = g("https.betreff");
    e.pfx_datei = g("https.pfx_datei");
    e.pem_zertifikat = g("https.pem_zertifikat");
    e.pem_schluessel = g("https.pem_schluessel");
    Ok(e)
}

/// Kurzform der Einstellungen, um spaeter zu erkennen, ob sich seit dem Start etwas geaendert hat
pub fn signatur(e: &HttpsEinst) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}",
        e.modus,
        e.port,
        e.fingerabdruck,
        e.datei_typ,
        e.pfx_datei,
        e.pem_zertifikat,
        e.pem_schluessel
    )
}

pub fn reset_status() -> &'static Shared {
    let st: &Shared = &HTTPS;
    st.set("Modus", V::from("aus"));
    st.set("Port", V::from(0));
    st.set("Http", V::from("umleiten"));
    for k in [
        "Gewuenscht",
        "Bereit",
        "PrefixAktiv",
        "Aktiv",
        "Erhoeht",
        "ImSpeicher",
    ] {
        st.set(k, V::from(false));
    }
    for k in [
        "Quelle",
        "Fingerabdruck",
        "Fehler",
        "VerbindungFehler",
        "Hinweis",
        "Abgeschaltet",
        "Konfig",
    ] {
        st.set(k, V::from(""));
    }
    st.set("Zertifikat", V::Null);
    st.set("Hinweise", json!([]));
    st
}

// ---------------------------- Zertifikat beurteilen ----------------------------
fn zeit_lokal(t: &ASN1Time) -> NaiveDateTime {
    DateTime::from_timestamp(t.timestamp(), 0)
        .map(|d| d.with_timezone(&Local).naive_local())
        .unwrap_or_default()
}

fn einfacher_name(n: &X509Name) -> String {
    if let Some(cn) = n.iter_common_name().next().and_then(|a| a.as_str().ok()) {
        return cn.to_string();
    }
    if let Some(o) = n.iter_organization().next().and_then(|a| a.as_str().ok()) {
        return o.to_string();
    }
    n.to_string()
}

/// Angaben zu einem Zertifikat fuer die Oberflaeche. schluessel_vorhanden: der private Schluessel liegt vor.
pub fn zertifikat_info(der: &[u8], schluessel_vorhanden: bool) -> R<V> {
    let (_, z) = X509Certificate::from_der(der)
        .map_err(|e| Err::user(format!("Das Zertifikat ist nicht lesbar: {}", e)))?;
    let jetzt = util::jetzt();
    let ab = zeit_lokal(&z.validity().not_before);
    let bis = zeit_lokal(&z.validity().not_after);
    let mut server_auth = true;
    if let Ok(Some(eku)) = z.extended_key_usage() {
        server_auth = eku.value.any || eku.value.server_auth;
    }
    let mut dns: Vec<V> = Vec::new();
    if let Ok(Some(san)) = z.subject_alternative_name() {
        for n in &san.value.general_names {
            if let GeneralName::DNSName(d) = n {
                dns.push(V::from(d.to_string()));
            }
        }
    }
    let tage_rest = ((bis - jetzt).num_seconds() as f64 / 86400.0).floor() as i64;
    Ok(json!({
        "fingerabdruck": thumbprint(der),
        "name": einfacher_name(z.subject()),
        "betreff": z.subject().to_string(),
        "aussteller": einfacher_name(z.issuer()),
        "gueltigAb": util::iso_zeit(&ab),
        "gueltigBis": util::iso_zeit(&bis),
        "gueltigBisText": bis.format("%d.%m.%Y").to_string(),
        "tageRest": tage_rest,
        "abgelaufen": bis < jetzt,
        "nochNichtGueltig": ab > jetzt,
        "privaterSchluessel": schluessel_vorhanden,
        "serverAuth": server_auth,
        "selbstsigniert": z.subject().to_string() == z.issuer().to_string(),
        "dnsNamen": dns,
        "imComputerspeicher": false
    }))
}

fn rechnername() -> String {
    for k in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(k) {
            if !v.is_empty() {
                return v;
            }
        }
    }
    std::fs::read_to_string("/etc/hostname")
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

/// Steht der Name des Servers im Zertifikat? Platzhalter wie *.example.org zaehlen.
fn zertifikat_passt_zum_server(info: &V) -> bool {
    let mut namen: Vec<String> = info["dnsNamen"]
        .as_array()
        .map(|a| a.iter().map(|n| util::s(n).to_lowercase()).collect())
        .unwrap_or_default();
    if namen.is_empty() {
        namen.push(util::s(&info["name"]).to_lowercase());
    }
    let kurz = rechnername().to_lowercase();
    if kurz.is_empty() {
        return true;
    }
    let kurz = kurz.split('.').next().unwrap_or("").to_string();
    for m in &namen {
        let m0 = m.split('.').next().unwrap_or("");
        if *m == kurz || (m.contains('.') && m0 == kurz) {
            return true;
        }
        if m.starts_with("*.") {
            return true; // Platzhalter: die Domaene des Servers ist hier nicht sicher bekannt
        }
    }
    false
}

/// Hinweise zum Zertifikat: stufe "fehler" (so nicht verwendbar) oder "warnung"
pub fn zertifikat_hinweise(info: &V) -> V {
    let b = |k: &str| info.get(k).map(util::b).unwrap_or(false);
    let mut l: Vec<V> = Vec::new();
    let tage = info.get("tageRest").map(util::l).unwrap_or(0);
    let bis_text = util::s(&info["gueltigBisText"]);
    if !b("privaterSchluessel") {
        l.push(json!({"stufe": "fehler", "text": "Zu diesem Zertifikat gibt es keinen privaten Schluessel."}));
    }
    if b("abgelaufen") {
        l.push(json!({"stufe": "fehler", "text": format!("Das Zertifikat ist abgelaufen (gueltig bis {}).", bis_text)}));
    } else if b("nochNichtGueltig") {
        l.push(json!({"stufe": "fehler", "text": "Das Zertifikat ist noch nicht gueltig."}));
    } else if tage < 30 {
        l.push(json!({"stufe": "warnung", "text": format!("Das Zertifikat laeuft in {} Tagen ab ({}).", tage, bis_text)}));
    }
    if !b("serverAuth") {
        l.push(json!({"stufe": "warnung", "text": "Das Zertifikat ist nicht fuer die Serverauthentifizierung vorgesehen. Browser koennen es ablehnen."}));
    }
    if !zertifikat_passt_zum_server(info) {
        l.push(json!({"stufe": "warnung", "text": format!("Der Servername ({}) steht nicht im Zertifikat. Wird der Server unter einem anderen Namen aufgerufen, zeigen Browser eine Warnung, wenn dieser Name nicht im Zertifikat steht.", rechnername())}));
    }
    if b("selbstsigniert") {
        l.push(json!({"stufe": "warnung", "text": "Das Zertifikat ist selbst signiert. Browser warnen, bis es auf den Arbeitsplaetzen als vertrauenswuerdig eingetragen ist."}));
    }
    V::Array(l)
}

// ---------------------------- Zertifikat aus Dateien ----------------------------
fn lese_datei_bytes(pfad: &str, was: &str) -> R<Vec<u8>> {
    if pfad.trim().is_empty() {
        bail!("{}: Es ist keine Datei angegeben.", was);
    }
    let p = std::path::Path::new(pfad);
    if !p.is_file() {
        bail!(
            "{}: Die Datei {} gibt es nicht (oder der Server darf sie nicht lesen).",
            was,
            pfad
        );
    }
    match std::fs::metadata(p) {
        Ok(m) if m.len() > 1_000_000 => bail!("{}: Die Datei ist zu gross.", was),
        _ => {}
    }
    std::fs::read(p).map_err(|e| {
        Err::user(format!(
            "{}: Die Datei {} ist nicht lesbar: {}",
            was, pfad, e
        ))
    })
}

fn pem_kodieren(art: &str, der: &[u8]) -> Vec<u8> {
    let b64 = base64::engine::general_purpose::STANDARD.encode(der);
    let mut s = format!("-----BEGIN {}-----\n", art);
    for z in b64.as_bytes().chunks(64) {
        s.push_str(std::str::from_utf8(z).unwrap_or(""));
        s.push('\n');
    }
    s.push_str(&format!("-----END {}-----\n", art));
    s.into_bytes()
}

fn kette_aus_pem(bytes: &[u8]) -> R<Vec<Vec<u8>>> {
    let mut l: Vec<Vec<u8>> = Vec::new();
    for c in rustls_pki_types::CertificateDer::pem_slice_iter(bytes) {
        match c {
            Ok(c) => l.push(c.as_ref().to_vec()),
            Err(e) => bail!("Die Zertifikatsdatei ist nicht lesbar: {}", e),
        }
    }
    Ok(l)
}

/// Privater Schluessel aus PEM. Ergebnis: DER und Art (true = PKCS#8, false = PKCS#1 RSA)
fn schluessel_aus_pem(bytes: &[u8]) -> R<(Vec<u8>, bool)> {
    let text = String::from_utf8_lossy(bytes);
    if text.contains("ENCRYPTED PRIVATE KEY") {
        bail!("Der private Schluessel ist mit einem Kennwort geschuetzt. Bitte einen unverschluesselten Schluessel (PKCS#8 oder RSA) verwenden oder eine PFX-Datei nehmen.");
    }
    match rustls_pki_types::PrivateKeyDer::from_pem_slice(bytes) {
        Ok(rustls_pki_types::PrivateKeyDer::Pkcs8(k)) => Ok((k.secret_pkcs8_der().to_vec(), true)),
        Ok(rustls_pki_types::PrivateKeyDer::Pkcs1(k)) => Ok((k.secret_pkcs1_der().to_vec(), false)),
        Ok(_) => bail!("Der Schluessel liegt im Format \"EC PRIVATE KEY\" vor. Bitte nach PKCS#8 umwandeln (openssl pkcs8 -topk8 -nocrypt) oder eine PFX-Datei nehmen."),
        Err(rustls_pki_types::pem::Error::NoItemsFound) => bail!("In der Schluesseldatei wurde kein privater Schluessel gefunden (-----BEGIN PRIVATE KEY-----)."),
        Err(e) => bail!("Die Schluesseldatei ist nicht lesbar: {}", e),
    }
}

/// Reihenfolge der Kette: Serverzertifikat zuerst (das, dessen Antragsteller bei keinem anderen als Aussteller steht)
fn kette_ordnen(kette: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
    if kette.len() < 2 {
        return kette;
    }
    let namen: Vec<(String, String)> = kette
        .iter()
        .map(|d| {
            X509Certificate::from_der(d)
                .map(|(_, z)| (z.subject().to_string(), z.issuer().to_string()))
                .unwrap_or_default()
        })
        .collect();
    let blatt = (0..kette.len()).find(|&i| {
        !namen
            .iter()
            .enumerate()
            .any(|(j, n)| j != i && n.1 == namen[i].0 && n.0 != n.1)
    });
    let mut erg = kette.clone();
    if let Some(i) = blatt {
        if i != 0 {
            let z = erg.remove(i);
            erg.insert(0, z);
        }
    }
    erg
}

fn pfx_laden(bytes: &[u8], kennwort: &str) -> R<GeladenesZertifikat> {
    if bytes.first() != Some(&0x30) {
        bail!("Das ist keine PFX-Datei (.pfx oder .p12).");
    }
    let ks = p12_keystore::KeyStore::from_pkcs12(bytes, kennwort, p12_keystore::Pkcs12ImportPolicy::Relaxed).map_err(|e| {
        let t = e.to_string();
        if t.to_lowercase().contains("mac") || t.to_lowercase().contains("password") || t.to_lowercase().contains("decrypt") {
            Err::user("Die PFX-Datei konnte nicht geoeffnet werden. Das Kennwort stimmt nicht oder die Datei ist beschaedigt.")
        } else {
            Err::user(format!("Die PFX-Datei konnte nicht gelesen werden: {}", t))
        }
    })?;
    let (_, kc) = ks.private_key_chain().ok_or_else(|| {
        Err::user("Die PFX-Datei enthaelt kein Zertifikat mit privatem Schluessel.")
    })?;
    let kette: Vec<Vec<u8>> = kc.certs().iter().map(|c| c.as_der().to_vec()).collect();
    if kette.is_empty() {
        bail!("Die PFX-Datei enthaelt kein Zertifikat zum privaten Schluessel.");
    }
    Ok(GeladenesZertifikat {
        kette: kette_ordnen(kette),
        schluessel: Some((kc.key().as_der().to_vec(), true)),
        quelle: "PFX-Datei".into(),
    })
}

/// Zertifikat laut Einstellungen aus Dateien laden (importiert und bindet nichts)
pub fn zertifikat_aus_dateien(e: &HttpsEinst) -> R<GeladenesZertifikat> {
    if e.datei_typ == "pem" {
        let zb = lese_datei_bytes(&e.pem_zertifikat, "Zertifikat (PEM)")?;
        let kette = kette_aus_pem(&zb)?;
        if kette.is_empty() {
            bail!("Zertifikat (PEM): In der Datei steht kein Zertifikat (-----BEGIN CERTIFICATE-----).");
        }
        // Liegt der Schluessel in einer eigenen Datei, wird sie gelesen, sonst wird er in der Zertifikatsdatei gesucht
        let sb = if e.pem_schluessel.trim().is_empty()
            || util::gleich(e.pem_schluessel.trim(), e.pem_zertifikat.trim())
        {
            zb.clone()
        } else {
            lese_datei_bytes(&e.pem_schluessel, "Privater Schluessel (PEM)")?
        };
        let schluessel = schluessel_aus_pem(&sb)?;
        Ok(GeladenesZertifikat {
            kette: kette_ordnen(kette),
            schluessel: Some(schluessel),
            quelle: "PEM-Dateien".into(),
        })
    } else {
        if e.pfx_kennwort_fehler {
            bail!("Das gespeicherte Kennwort der PFX-Datei ist mit dem Schluessel dieses Servers nicht lesbar. Bitte das Kennwort neu eingeben.");
        }
        let b = lese_datei_bytes(&e.pfx_datei, "PFX-Datei")?;
        pfx_laden(&b, &e.pfx_kennwort)
    }
}

/// TLS-Konfiguration des Servers aus Zertifikatskette und Schluessel. Prueft zugleich, ob Schluessel und Zertifikat
/// zusammenpassen. Erlaubt sind TLS 1.2 und TLS 1.3 mit den Verfahren, die rustls als sicher vorgibt.
pub fn tls_konfig(g: &GeladenesZertifikat) -> R<Arc<rustls::ServerConfig>> {
    let (key_der, pkcs8) = g
        .schluessel
        .clone()
        .ok_or_else(|| Err::user("Zu diesem Zertifikat gibt es keinen privaten Schluessel."))?;
    let chain: Vec<rustls_pki_types::CertificateDer<'static>> = g
        .kette
        .iter()
        .map(|c| rustls_pki_types::CertificateDer::from(c.clone()))
        .collect();
    let key = if pkcs8 {
        rustls_pki_types::PrivateKeyDer::Pkcs8(rustls_pki_types::PrivatePkcs8KeyDer::from(key_der))
    } else {
        rustls_pki_types::PrivateKeyDer::Pkcs1(rustls_pki_types::PrivatePkcs1KeyDer::from(key_der))
    };
    let r = rustls::ServerConfig::builder_with_provider(crate::db::crypto_provider())
        .with_safe_default_protocol_versions()
        .map_err(|e| Err::other(e.to_string()))?
        .with_no_client_auth()
        .with_single_cert(chain, key);
    match r {
        Ok(mut k) => {
            k.alpn_protocols = vec![b"http/1.1".to_vec()];
            Ok(Arc::new(k))
        }
        Err(e) => bail!(
            "Der private Schluessel passt nicht zum Zertifikat oder wird nicht unterstuetzt ({}).",
            e
        ),
    }
}

/// Zertifikatskette und Schluessel als PEM. Prueft zugleich, ob Schluessel und Zertifikat zusammenpassen.
pub fn pem_fuer_server(g: &GeladenesZertifikat) -> R<(Vec<u8>, Vec<u8>)> {
    let (key_der, pkcs8) = g
        .schluessel
        .clone()
        .ok_or_else(|| Err::user("Zu diesem Zertifikat gibt es keinen privaten Schluessel."))?;
    tls_konfig(g)?;
    let mut ketten_pem: Vec<u8> = Vec::new();
    for c in &g.kette {
        ketten_pem.extend(pem_kodieren("CERTIFICATE", c));
    }
    let key_pem = pem_kodieren(
        if pkcs8 {
            "PRIVATE KEY"
        } else {
            "RSA PRIVATE KEY"
        },
        &key_der,
    );
    Ok((ketten_pem, key_pem))
}

// ---------------------------- Computerspeicher (nur Windows) ----------------------------
#[cfg(windows)]
mod computerspeicher {
    use super::*;
    use std::process::Command;

    fn powershell(skript: &str, umgebung: &[(&str, &str)]) -> R<String> {
        let mut c = Command::new(crate::util::systemprogramm("powershell.exe"));
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            skript,
        ]);
        for (k, v) in umgebung {
            c.env(k, v);
        }
        let o = c
            .output()
            .map_err(|e| Err::user(format!("PowerShell konnte nicht gestartet werden: {}", e)))?;
        if !o.status.success() {
            let t = String::from_utf8_lossy(&o.stderr).trim().to_string();
            bail!(
                "{}",
                if t.is_empty() {
                    "PowerShell meldet einen Fehler.".to_string()
                } else {
                    t
                }
            );
        }
        Ok(String::from_utf8_lossy(&o.stdout).into_owned())
    }

    /// Zertifikate mit privatem Schluessel (Zertifikate > Eigene Zertifikate des Computers), DER
    pub fn liste() -> R<Vec<Vec<u8>>> {
        let t = powershell("Get-ChildItem Cert:\\LocalMachine\\My | Where-Object { $_.HasPrivateKey } | ForEach-Object { [Convert]::ToBase64String($_.RawData) }", &[])?;
        let mut l = Vec::new();
        for z in t.lines().map(|z| z.trim()).filter(|z| !z.is_empty()) {
            if let Ok(d) = base64::engine::general_purpose::STANDARD.decode(z) {
                l.push(d);
            }
        }
        Ok(l)
    }

    /// Zertifikat samt Schluessel exportieren und laden (der Schluessel muss exportierbar sein)
    pub fn laden(fingerabdruck: &str) -> R<GeladenesZertifikat> {
        let fp = fingerabdruck_text(fingerabdruck);
        if fp.len() != 40 {
            bail!("Es ist kein Computerzertifikat ausgewaehlt.");
        }
        let kennwort: String = (0..24)
            .map(|_| char::from(b'a' + (rand::random::<u32>() % 26) as u8))
            .collect();
        // Die Exportdatei bekommt einen zufaelligen Namen und liegt im Zertifikatsordner des Servers (nicht im
        // gemeinsamen Temp-Ordner). Sie wird leer und mit eingeschraenkten Rechten angelegt, bevor PowerShell sie fuellt.
        let zufall: String = (0..16)
            .map(|_| char::from(b'a' + (rand::random::<u32>() % 26) as u8))
            .collect();
        let name = format!("export-{}.pfx", zufall);
        let mut datei = std::env::temp_dir().join(&name);
        let ordner = CFG.cert_ordner();
        if !ordner.is_empty() {
            let o = std::path::Path::new(&ordner);
            util::ordner_privat_anlegen(o);
            let d = o.join(&name);
            if util::schreibe_privat(&d, b"").is_ok() {
                datei = d;
            }
        }
        if util::schreibe_privat(&datei, b"").is_ok() {
            crate::zugang::nur_konto_und_admin(&datei);
        }
        let skript = format!("$ErrorActionPreference='Stop'; $p = ConvertTo-SecureString -String $env:DS_PFX_PW -AsPlainText -Force; Export-PfxCertificate -Cert 'Cert:\\LocalMachine\\My\\{}' -FilePath $env:DS_PFX_DATEI -Password $p | Out-Null", fp);
        let r = powershell(
            &skript,
            &[
                ("DS_PFX_PW", &kennwort),
                ("DS_PFX_DATEI", &datei.to_string_lossy()),
            ],
        );
        let bytes = std::fs::read(&datei);
        let _ = std::fs::remove_file(&datei);
        if let Err(e) = r {
            bail!("Das Computerzertifikat konnte nicht exportiert werden. Der private Schluessel muss exportierbar sein und der Server braucht Zugriff darauf. ({})", e.msg);
        }
        let b = bytes.map_err(|e| {
            Err::user(format!(
                "Der Export des Computerzertifikats ist nicht lesbar: {}",
                e
            ))
        })?;
        let mut g = pfx_laden(&b, &kennwort)?;
        g.quelle = "Computerzertifikat".into();
        Ok(g)
    }
}

/// Computerzertifikate fuer die Auswahl in der Oberflaeche
pub fn computer_zertifikate() -> R<V> {
    #[cfg(windows)]
    {
        let mut liste: Vec<V> = Vec::new();
        for d in computerspeicher::liste()? {
            let mut i = zertifikat_info(&d, true)?;
            i["imComputerspeicher"] = V::from(true);
            liste.push(i);
        }
        liste.sort_by(|a, b| {
            util::vergleich(&util::s(&a["name"]), &util::s(&b["name"]))
                .then_with(|| util::s(&b["gueltigBis"]).cmp(&util::s(&a["gueltigBis"])))
        });
        Ok(V::Array(liste))
    }
    #[cfg(not(windows))]
    {
        Ok(json!([]))
    }
}

fn computer_zertifikat_laden(fingerabdruck: &str) -> R<GeladenesZertifikat> {
    #[cfg(windows)]
    {
        computerspeicher::laden(fingerabdruck)
    }
    #[cfg(not(windows))]
    {
        let _ = fingerabdruck;
        bail!("Computerzertifikate gibt es nur unter Windows. Bitte \"Dateien\" als Zertifikatquelle waehlen.")
    }
}

// ---------------------------- Start ----------------------------
/// Beim Start: Einstellungen lesen und das Zertifikat laden. Wirft nie einen Fehler; Probleme stehen im Status (Fehler).
/// Bereit = der Server kann HTTPS anbieten (tls_fuer_zugriff liefert dann die Konfiguration).
pub fn init(pfx_kennwort: &str) {
    let st = reset_status();
    st.set("Erhoeht", V::from(prozess_erhoeht()));
    *GELADEN.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let r = (|| -> R<()> {
        let mut e = einstellungen()?;
        if !pfx_kennwort.is_empty() {
            e.pfx_kennwort = pfx_kennwort.to_string();
            e.pfx_kennwort_fehler = false;
        }
        st.set("Modus", V::from(e.modus.clone()));
        st.set("Port", V::from(e.port));
        st.set("Http", V::from(e.http.clone()));
        st.set("Konfig", V::from(signatur(&e)));
        if e.modus == "aus" {
            return Ok(());
        }
        st.set("Gewuenscht", V::from(true));
        let http_port = if CFG.port() > 0 {
            CFG.port()
        } else {
            einst::get_int("server.port", 8080)
        };
        if e.port == http_port {
            bail!("Der HTTPS-Port ({}) ist derselbe wie der Port fuer HTTP. Bitte in den Einstellungen verschiedene Ports waehlen.", e.port);
        }
        let g = if e.modus == "computer" {
            computer_zertifikat_laden(&e.fingerabdruck)?
        } else {
            zertifikat_aus_dateien(&e)?
        };
        let mut info = zertifikat_info(&g.kette[0], g.schluessel.is_some())?;
        info["imComputerspeicher"] = V::from(e.modus == "computer");
        st.set("Quelle", V::from(g.quelle.clone()));
        st.set("ImSpeicher", V::from(e.modus == "computer"));
        st.set("Fingerabdruck", V::from(util::s(&info["fingerabdruck"])));
        let hinweise = zertifikat_hinweise(&info);
        st.set("Zertifikat", info);
        if let V::Array(h) = &hinweise {
            if let Some(f) = h.iter().find(|x| util::s(&x["stufe"]) == "fehler") {
                st.set("Hinweise", hinweise.clone());
                bail!("{}", util::s(&f["text"]));
            }
        }
        st.set("Hinweise", hinweise);
        let konfig = tls_konfig(&g)?;
        *GELADEN.lock().unwrap_or_else(|e| e.into_inner()) = Some(konfig);
        st.set("Bereit", V::from(true));
        Ok(())
    })();
    if let Err(e) = r {
        st.set("Fehler", V::from(e.msg.clone()));
        st.set("Bereit", V::from(false));
        log::warn(&format!("HTTPS: {}", e.msg));
    }
}

/// TLS-Konfiguration fuer die Annahme der Verbindungen, wenn init das Zertifikat geladen hat
pub fn tls_fuer_zugriff() -> Option<Arc<rustls::ServerConfig>> {
    GELADEN.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

// ---------------------------- Oberflaeche: Daten, Pruefen, Speichern, Hochladen ----------------------------
fn datei_status(pfad: &str) -> V {
    if pfad.is_empty() {
        return json!({"pfad": "", "vorhanden": false, "groesse": 0});
    }
    match std::fs::metadata(pfad) {
        Ok(m) if m.is_file() => json!({"pfad": pfad, "vorhanden": true, "groesse": m.len()}),
        _ => json!({"pfad": pfad, "vorhanden": false, "groesse": 0}),
    }
}

/// Befehl, mit dem der Server von Hand gestartet wird (Hinweis fuer die Oberflaeche)
pub fn befehl() -> String {
    "printstat --neu-starten".to_string()
}

pub fn daten(sicher: bool) -> R<V> {
    let e = einstellungen()?;
    let st: &Shared = &HTTPS;
    let mut liste_fehler = String::new();
    let computer = match computer_zertifikate() {
        Ok(c) => c,
        Err(x) => {
            liste_fehler = x.msg;
            json!([])
        }
    };
    let laufend = st.s("Konfig") == signatur(&e);
    let hinweise = if st.get("Hinweise").is_array() {
        st.get("Hinweise")
    } else {
        json!([])
    };
    let status = json!({
        "gewuenscht": st.b("Gewuenscht"),
        "aktiv": st.b("Aktiv"),
        "prefixAktiv": st.b("PrefixAktiv"),
        "port": st.l("Port"),
        "quelle": st.s("Quelle"),
        "fehler": st.s("Fehler"),
        "verbindungFehler": st.s("VerbindungFehler"),
        "hinweis": st.s("Hinweis"),
        "abgeschaltet": st.s("Abgeschaltet"),
        "zertifikat": st.get("Zertifikat"),
        "hinweise": hinweise,
        "entspricht": laufend
    });
    Ok(json!({
        "einstellungen": {"modus": e.modus, "port": e.port, "http": e.http, "fingerabdruck": e.fingerabdruck, "dateiTyp": e.datei_typ, "pfxDatei": e.pfx_datei, "pfxKennwortGesetzt": e.pfx_kennwort_gesetzt, "pemZertifikat": e.pem_zertifikat, "pemSchluessel": e.pem_schluessel},
        "status": status,
        "computerZertifikate": computer,
        "computerListeFehler": liste_fehler,
        "dateien": {"pfx": datei_status(&e.pfx_datei), "pemZertifikat": datei_status(&e.pem_zertifikat), "pemSchluessel": datei_status(&e.pem_schluessel)},
        "erhoeht": prozess_erhoeht(),
        "verbindungSicher": sicher,
        "laufzeit": format!("Rust {}", env!("CARGO_PKG_VERSION")),
        "httpPort": CFG.port(),
        "befehl": befehl(),
        "ordner": CFG.ordner(),
        "zertifikateOrdner": CFG.cert_ordner()
    }))
}

/// Pfad aus der Oberflaeche pruefen (leer ist erlaubt)
fn test_dateipfad(wert: &V, name: &str) -> R<String> {
    let p = util::s(wert).trim().to_string();
    if p.is_empty() {
        return Ok(p);
    }
    if p.chars().count() > 400
        || p.chars()
            .any(|c| (c as u32) < 0x20 || "\"<>|*?".contains(c))
    {
        bail!("{}: Der Pfad ist ungueltig.", name);
    }
    if !std::path::Path::new(&p).is_absolute() {
        bail!(
            "{}: Bitte den vollstaendigen Pfad auf dem Server angeben, z. B. {}",
            name,
            if cfg!(windows) {
                "C:\\Zertifikate\\server.pfx"
            } else {
                "/etc/printstat/server.pfx"
            }
        );
    }
    Ok(p)
}

/// Eingabe der Oberflaeche pruefen. Ergebnis: Einstellungen in der Form von einstellungen(), dazu kennwort_neu / kennwort_loeschen.
fn test_eingabe(b: &V) -> R<HttpsEinst> {
    if !b.is_object() {
        bail!("Die Anfrage ist leer.");
    }
    let mut e = einstellungen()?;
    let bs = |k: &str| util::s(&b[k]);
    let modus = bs("modus").trim().to_lowercase();
    if modus != "aus" && modus != "computer" && modus != "datei" {
        bail!("Die Zertifikatquelle muss \"aus\", \"computer\" oder \"datei\" sein.");
    }
    e.modus = modus.clone();
    e.port = einst::zahl_bereich("HTTPS-Port", bs("port").trim(), 1, 65535)?
        .parse::<i64>()
        .unwrap_or(8443);
    if e.port == CFG.port() || e.port == einst::get_int("server.port", 8080) {
        bail!("Der HTTPS-Port muss sich vom Port fuer HTTP unterscheiden.");
    }
    let http = bs("http").trim().to_lowercase();
    if http != "umleiten" && http != "parallel" && http != "aus" {
        bail!("Der HTTP-Zugriff muss \"umleiten\", \"parallel\" oder \"aus\" sein.");
    }
    e.http = http;
    e.fingerabdruck = fingerabdruck_text(&bs("fingerabdruck"));
    if modus == "computer" && e.fingerabdruck.len() != 40 {
        bail!("Bitte ein Computerzertifikat auswaehlen.");
    }
    let mut typ = bs("dateiTyp").trim().to_lowercase();
    if typ != "pfx" && typ != "pem" {
        typ = "pfx".into();
    }
    e.datei_typ = typ;
    e.pfx_datei = test_dateipfad(&b["pfxDatei"], "PFX-Datei")?;
    e.pem_zertifikat = test_dateipfad(&b["pemZertifikat"], "Zertifikat (PEM)")?;
    e.pem_schluessel = test_dateipfad(&b["pemSchluessel"], "Privater Schluessel (PEM)")?;
    e.kennwort_neu = false;
    e.kennwort_loeschen = false;
    if util::b(&b["pfxKennwortLoeschen"]) {
        e.pfx_kennwort.clear();
        e.pfx_kennwort_gesetzt = false;
        e.pfx_kennwort_fehler = false;
        e.kennwort_loeschen = true;
    } else if !bs("pfxKennwort").is_empty() {
        if bs("pfxKennwort").chars().count() > 200 {
            bail!("Das Kennwort der PFX-Datei ist zu lang.");
        }
        e.pfx_kennwort = bs("pfxKennwort");
        e.pfx_kennwort_gesetzt = true;
        e.pfx_kennwort_fehler = false;
        e.kennwort_neu = true;
    }
    Ok(e)
}

/// Zertifikat der Eingabe laden und beurteilen (aendert nichts). Fehler, die HTTPS verhindern, werden gemeldet.
fn test_konfiguration(e: &HttpsEinst) -> R<(V, V, String)> {
    let g = if e.modus == "computer" {
        computer_zertifikat_laden(&e.fingerabdruck)?
    } else {
        zertifikat_aus_dateien(e)?
    };
    let mut info = zertifikat_info(&g.kette[0], g.schluessel.is_some())?;
    info["imComputerspeicher"] = V::from(e.modus == "computer");
    let hinweise = zertifikat_hinweise(&info);
    if let V::Array(h) = &hinweise {
        if let Some(f) = h.iter().find(|x| util::s(&x["stufe"]) == "fehler") {
            bail!("{}", util::s(&f["text"]));
        }
    }
    tls_konfig(&g)?;
    Ok((info, hinweise, g.quelle))
}

/// Pruefergebnis fuer die Oberflaeche
pub fn pruefung(b: &V) -> R<V> {
    let e = test_eingabe(b)?;
    if e.modus == "aus" {
        return Ok(
            json!({"ok": true, "meldung": "HTTPS ist ausgeschaltet. Es gibt nichts zu pruefen.", "zertifikat": V::Null, "hinweise": []}),
        );
    }
    let (info, hinweise, quelle) = test_konfiguration(&e)?;
    Ok(
        json!({"ok": true, "meldung": format!("Das Zertifikat ist verwendbar ({}).", quelle), "zertifikat": info, "hinweise": hinweise}),
    )
}

/// Einstellungen speichern. Ergebnis: true, wenn sich etwas geaendert hat, das erst nach einem Neustart wirkt.
pub fn save_einstellungen(b: &V, von: &str) -> R<bool> {
    let e = test_eingabe(b)?;
    let mut info = V::Null;
    if e.modus != "aus" {
        info = test_konfiguration(&e)?.0;
    }
    let alt = einstellungen()?;
    let geaendert = signatur(&alt) != signatur(&e) || e.kennwort_neu || e.kennwort_loeschen;
    einst::set("https.modus", &e.modus, von)?;
    einst::set("https.port", &e.port.to_string(), von)?;
    einst::set("https.http", &e.http, von)?;
    einst::set("https.fingerabdruck", &e.fingerabdruck, von)?;
    if e.modus == "computer" && info.is_object() {
        einst::set("https.betreff", &util::s(&info["betreff"]), von)?;
    } else if e.modus != "computer" {
        einst::set("https.betreff", "", von)?;
    }
    einst::set("https.datei_typ", &e.datei_typ, von)?;
    einst::set("https.pfx_datei", &e.pfx_datei, von)?;
    einst::set("https.pem_zertifikat", &e.pem_zertifikat, von)?;
    einst::set("https.pem_schluessel", &e.pem_schluessel, von)?;
    if e.kennwort_loeschen {
        einst::set("https.pfx_kennwort", "", von)?;
    } else if e.kennwort_neu {
        let geschuetzt = util::protect_text(&e.pfx_kennwort).map_err(|x| {
            Err::other(format!(
                "Das Kennwort konnte nicht geschuetzt gespeichert werden: {}",
                x
            ))
        })?;
        einst::set("https.pfx_kennwort", &geschuetzt, von)?;
    }
    // Die Art des HTTP-Zugriffs gilt sofort, alles andere nach einem Neustart
    HTTPS.set("Http", V::from(e.http.clone()));
    Ok(geaendert)
}

/// Hochgeladene Datei (Base64) im Ordner "zertifikate" neben dem Server ablegen. Ergebnis: Pfad.
/// lokal: die Anfrage kommt von diesem Rechner; sicher: die Verbindung ist verschluesselt.
pub fn save_datei(b: &V, sicher: bool, lokal: bool) -> R<V> {
    if !b.is_object() {
        bail!("Die Anfrage ist leer.");
    }
    let art = util::s(&b["art"]).trim().to_lowercase();
    let datei_name = match art.as_str() {
        "pfx" => "server.pfx",
        "zertifikat" => "server.pem",
        "schluessel" => "server.key",
        _ => bail!("Unbekannte Dateiart."),
    };
    if art == "schluessel" && !(sicher || lokal) {
        bail!("Ein privater Schluessel wird nicht ueber eine unverschluesselte Verbindung hochgeladen. Bitte eine PFX-Datei mit Kennwort hochladen oder die Datei direkt auf dem Server ablegen und den Pfad eintragen.");
    }
    let b64: String = util::s(&b["daten"])
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    if b64.is_empty() {
        bail!("Die Datei ist leer.");
    }
    if b64.len() > 240000 {
        bail!("Die Datei ist zu gross (hoechstens etwa 170 KB).");
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.as_bytes())
        .map_err(|_| Err::user("Die Datei konnte nicht gelesen werden."))?;
    if bytes.len() < 16 {
        bail!("Die Datei ist zu klein.");
    }
    if art == "pfx" {
        if bytes[0] != 0x30 {
            bail!("Das ist keine PFX-Datei (.pfx oder .p12).");
        }
    } else {
        let text = String::from_utf8_lossy(&bytes).to_lowercase();
        if !text.contains("-----begin ") {
            bail!("Das ist keine PEM-Datei (Text mit -----BEGIN ...-----). Dateien im DER-Format bitte zuerst nach PEM umwandeln.");
        }
        if art == "zertifikat" && !text.contains("begin certificate") {
            bail!("Die Datei enthaelt kein Zertifikat (-----BEGIN CERTIFICATE-----).");
        }
        if art == "schluessel" && !text.contains("private key") {
            bail!("Die Datei enthaelt keinen privaten Schluessel (-----BEGIN PRIVATE KEY-----).");
        }
    }
    let ordner = CFG.cert_ordner();
    if ordner.is_empty() {
        bail!("Der Ordner fuer Zertifikate ist nicht festgelegt.");
    }
    util::ordner_privat_anlegen(std::path::Path::new(&ordner));
    if !std::path::Path::new(&ordner).is_dir() {
        return Err(Err::other(format!(
            "Der Ordner {} konnte nicht angelegt werden.",
            ordner
        )));
    }
    let pfad = std::path::Path::new(&ordner).join(datei_name);
    // Nur das Konto des Servers (und Administratoren) darf die Datei lesen. Die Rechte stehen fest, bevor der Inhalt
    // geschrieben wird: erst eine leere Datei anlegen und einschraenken, dann fuellen.
    util::schreibe_privat(&pfad, b"")
        .map_err(|e| Err::other(format!("Die Datei konnte nicht gespeichert werden: {}", e)))?;
    if !crate::zugang::nur_konto_und_admin(&pfad) {
        log::warn(&format!(
            "Die Zugriffsrechte der Datei {} konnten nicht eingeschraenkt werden.",
            pfad.display()
        ));
    }
    util::schreibe_privat(&pfad, &bytes)
        .map_err(|e| Err::other(format!("Die Datei konnte nicht gespeichert werden: {}", e)))?;
    // Eine neue Datei wirkt erst nach einem Neustart
    HTTPS.set("Konfig", V::from("geaendert"));
    Ok(json!({"ok": true, "pfad": pfad.to_string_lossy(), "groesse": bytes.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selbst_signiert() -> (String, String) {
        let ck =
            rcgen::generate_simple_self_signed(vec!["server.example.org".to_string()]).unwrap();
        (ck.cert.pem(), ck.signing_key.serialize_pem())
    }

    #[test]
    fn fingerabdruck() {
        assert_eq!(fingerabdruck_text("ab:cd 12-zz"), "ABCD12");
    }

    #[test]
    fn pem_zertifikat_laden_und_beurteilen() {
        let (c, k) = selbst_signiert();
        let kette = kette_aus_pem(c.as_bytes()).unwrap();
        assert_eq!(kette.len(), 1);
        let (kd, pk8) = schluessel_aus_pem(k.as_bytes()).unwrap();
        assert!(pk8);
        let g = GeladenesZertifikat {
            kette: kette.clone(),
            schluessel: Some((kd, pk8)),
            quelle: "PEM-Dateien".into(),
        };
        let (ketten_pem, key_pem) = pem_fuer_server(&g).unwrap();
        assert!(String::from_utf8_lossy(&ketten_pem).contains("BEGIN CERTIFICATE"));
        assert!(String::from_utf8_lossy(&key_pem).contains("BEGIN PRIVATE KEY"));
        let info = zertifikat_info(&kette[0], true).unwrap();
        assert_eq!(util::s(&info["fingerabdruck"]).len(), 40);
        assert!(info["selbstsigniert"].as_bool().unwrap());
        assert_eq!(info["dnsNamen"][0], "server.example.org");
        assert!(!info["abgelaufen"].as_bool().unwrap());
        let h = zertifikat_hinweise(&info);
        assert!(h
            .as_array()
            .unwrap()
            .iter()
            .any(|x| util::s(&x["text"]).contains("selbst signiert")));
        assert!(!h
            .as_array()
            .unwrap()
            .iter()
            .any(|x| util::s(&x["stufe"]) == "fehler"));
    }

    #[test]
    fn falscher_schluessel() {
        let (c, _) = selbst_signiert();
        let (_, k2) = selbst_signiert();
        let kette = kette_aus_pem(c.as_bytes()).unwrap();
        let key = schluessel_aus_pem(k2.as_bytes()).unwrap();
        let g = GeladenesZertifikat {
            kette,
            schluessel: Some(key),
            quelle: String::new(),
        };
        assert!(pem_fuer_server(&g).is_err());
    }

    #[test]
    fn pfx_falsches_format() {
        assert!(pfx_laden(b"hallo", "x").is_err());
        assert!(schluessel_aus_pem(
            b"-----BEGIN ENCRYPTED PRIVATE KEY-----\nAAAA\n-----END ENCRYPTED PRIVATE KEY-----\n"
        )
        .is_err());
    }

    #[test]
    fn pfx_aus_keystore_roundtrip() {
        use p12_keystore::{Certificate, KeyStore, KeyStoreEntry, PrivateKey, PrivateKeyChain};
        let ck = rcgen::generate_simple_self_signed(vec!["pfx.example".to_string()]).unwrap();
        let cert_der = ck.cert.der().to_vec();
        let key_der = ck.signing_key.serialize_der();
        let chain = PrivateKeyChain::new(
            vec![1u8, 2, 3, 4],
            PrivateKey::from_der(&key_der).unwrap(),
            vec![Certificate::from_der(&cert_der).unwrap()],
        );
        let mut ks = KeyStore::new();
        ks.add_entry("server", KeyStoreEntry::PrivateKeyChain(chain));
        let bytes = ks.writer("geheim").write().unwrap();
        let g = pfx_laden(&bytes, "geheim").unwrap();
        assert_eq!(g.kette.len(), 1);
        assert!(pem_fuer_server(&g).is_ok());
        assert!(pfx_laden(&bytes, "falsch").is_err());
    }
}
