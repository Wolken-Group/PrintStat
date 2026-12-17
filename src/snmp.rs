//! SNMP-Abfrage von Druckern und Kopierern anhand von Profilen.
//!
//! Enthaelt, ohne fremde Bibliotheken:
//!   * einen kleinen SNMP-Client: GET und GETNEXT, SNMP v1 und v2c, ueber UDP (new_session, get_value, get_columns)
//!   * find_profile: Profil nach Name waehlen oder anhand von sysObjectID und sysDescr zuordnen
//!   * get_printer_info: ein Geraet anhand eines Profils abfragen (Zaehler, Verbrauchsmaterial, Geraetedaten)
//!
//! Welche OIDs abgefragt werden, steht nicht im Programm, sondern im Profil (Tabelle stat_snmp_profil, Aufbau siehe
//! SNMP-Profile in der Weboberflaeche). SNMP v3 wird nicht unterstuetzt.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::net::{ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

use crate::util::{self, Jx};
use crate::{json, Map, V};

/// Fehler einer SNMP-Abfrage. status ist gesetzt, wenn das Geraet nicht erreichbar war ("Nicht erreichbar").
#[derive(Debug, Clone)]
pub struct SnmpErr {
    pub msg: String,
    pub status: String,
}

impl fmt::Display for SnmpErr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for SnmpErr {}

pub type SR<T> = Result<T, SnmpErr>;

pub fn fehler(msg: impl Into<String>) -> SnmpErr {
    SnmpErr {
        msg: msg.into(),
        status: String::new(),
    }
}

pub fn fehler_status(msg: impl Into<String>, status: &str) -> SnmpErr {
    SnmpErr {
        msg: msg.into(),
        status: status.to_string(),
    }
}

#[derive(Clone, Debug, Default)]
pub struct SnmpVb {
    pub oid: String,
    pub typ: String,
    pub wert: V,
}

pub struct SnmpAntwort {
    pub request_id: i64,
    pub fehler: i64,
    pub fehler_index: i64,
    pub varbinds: Vec<SnmpVb>,
}

/// Oeffnet einen UDP-Kanal zum Geraet. Der Kanal wird beim Verwerfen geschlossen.
pub struct SnmpSession {
    udp: UdpSocket,
    pub ip: String,
    pub port: u16,
    pub community: String,
    pub version: i64,
    pub timeout_ms: u64,
    pub retries: i64,
    rid: i64,
}

/// Zeilen einer Tabellenabfrage in der Reihenfolge der Antwort: Zeilenindex -> (Spalten-OID -> Varbind)
#[derive(Default)]
pub struct SnmpZeilen {
    pub reihenfolge: Vec<String>,
    pub zeile: HashMap<String, HashMap<String, SnmpVb>>,
}

struct Tlv {
    tag: u8,
    start: usize,
    length: usize,
    end: usize,
}

/// Profile aus der Datenbank (Tabelle stat_snmp_profil)
#[derive(Default, Clone)]
pub struct ProfilDaten {
    pub profile: Vec<V>,
}

// ============================================================================
// Hilfen fuer Profile (JSON-Objekte)
// ============================================================================

/// Eigenschaft eines JSON-Objekts lesen, mit Vorgabe wenn sie fehlt oder null ist
pub fn pw(objekt: &V, name: &str, vorgabe: V) -> V {
    if !objekt.is_object() {
        return vorgabe;
    }
    let v = objekt.g(name);
    if v.is_null() {
        vorgabe
    } else {
        v.clone()
    }
}

/// Wert als Liste lesen (nie null): fehlend = leer, einzelner Wert = Liste mit einem Element
pub fn as_list(v: &V) -> Vec<V> {
    match v {
        V::Null => vec![],
        V::Array(a) => a.clone(),
        x => vec![x.clone()],
    }
}

// ============================================================================
// BER-Codierung (Aufbau der SNMP-Pakete)
// ============================================================================

fn ber_laenge(laenge: usize) -> Vec<u8> {
    if laenge < 128 {
        return vec![laenge as u8];
    }
    let mut b: Vec<u8> = Vec::new();
    let mut n = laenge;
    while n > 0 {
        b.insert(0, (n & 0xFF) as u8);
        n >>= 8;
    }
    b.insert(0, 0x80 | b.len() as u8);
    b
}

fn ber_tlv(tag: u8, inhalt: &[u8]) -> Vec<u8> {
    let mut o = vec![tag];
    o.extend(ber_laenge(inhalt.len()));
    o.extend_from_slice(inhalt);
    o
}

/// INTEGER (nur nicht-negative Werte, mehr braucht der Client nicht)
fn ber_integer(wert: i64) -> Vec<u8> {
    let mut b: Vec<u8> = Vec::new();
    let mut v = wert.max(0);
    loop {
        b.insert(0, (v & 0xFF) as u8);
        v >>= 8;
        if v == 0 {
            break;
        }
    }
    if b[0] & 0x80 != 0 {
        b.insert(0, 0);
    }
    ber_tlv(0x02, &b)
}

fn ber_oid(oid: &str) -> SR<Vec<u8>> {
    let mut teile: Vec<u64> = Vec::new();
    for t in oid.trim().trim_matches('.').split('.') {
        match t.parse::<u64>() {
            Ok(z) => teile.push(z),
            Err(_) => return Err(fehler(format!("Ungueltige OID: '{}'", oid))),
        }
    }
    if teile.len() < 2 {
        return Err(fehler(format!("Ungueltige OID: '{}'", oid)));
    }
    let mut arcs: Vec<u64> = vec![40 * teile[0] + teile[1]];
    arcs.extend_from_slice(&teile[2..]);
    let mut o: Vec<u8> = Vec::new();
    for a in arcs {
        let mut tmp: Vec<u8> = vec![(a & 0x7F) as u8];
        let mut v = a >> 7;
        while v > 0 {
            tmp.insert(0, ((v & 0x7F) | 0x80) as u8);
            v >>= 7;
        }
        o.extend(tmp);
    }
    Ok(ber_tlv(0x06, &o))
}

/// Anfrage-Paket: Version 0 = SNMP v1, 1 = v2c. pdu_tag 0xA0 = GET, 0xA1 = GETNEXT.
fn new_request(
    version: i64,
    community: &str,
    pdu_tag: u8,
    request_id: i64,
    oids: &[String],
) -> SR<Vec<u8>> {
    let mut vbs: Vec<u8> = Vec::new();
    for o in oids {
        let mut inhalt = ber_oid(o)?;
        inhalt.push(0x05); // NULL
        inhalt.push(0x00);
        vbs.extend(ber_tlv(0x30, &inhalt));
    }
    let mut pdu: Vec<u8> = Vec::new();
    pdu.extend(ber_integer(request_id));
    pdu.extend(ber_integer(0)); // error-status
    pdu.extend(ber_integer(0)); // error-index
    pdu.extend(ber_tlv(0x30, &vbs));

    let mut msg: Vec<u8> = Vec::new();
    msg.extend(ber_integer(version));
    msg.extend(ber_tlv(0x04, community.as_bytes()));
    msg.extend(ber_tlv(pdu_tag, &pdu));
    Ok(ber_tlv(0x30, &msg))
}

/// Ein BER-Element lesen: Tag, Beginn und Laenge des Inhalts und das Ende des Elements
fn read_tlv(buf: &[u8], pos: usize) -> SR<Tlv> {
    if pos + 2 > buf.len() {
        return Err(fehler("SNMP-Antwort ist abgeschnitten."));
    }
    let tag = buf[pos];
    let mut p = pos + 1;
    let mut len = buf[p] as usize;
    p += 1;
    if len & 0x80 != 0 {
        let n = len & 0x7F;
        if !(1..=4).contains(&n) || p + n > buf.len() {
            return Err(fehler("SNMP-Antwort hat eine ungueltige Laenge."));
        }
        len = 0;
        for _ in 0..n {
            len = (len << 8) | buf[p] as usize;
            p += 1;
        }
    }
    if p + len > buf.len() {
        return Err(fehler("SNMP-Antwort ist abgeschnitten."));
    }
    Ok(Tlv {
        tag,
        start: p,
        length: len,
        end: p + len,
    })
}

fn oid_aus_bytes(buf: &[u8], start: usize, laenge: usize) -> String {
    let mut sb = String::new();
    let mut v: u64 = 0;
    let mut erste = true;
    for &b in &buf[start..start + laenge] {
        v = (v << 7) | (b & 0x7F) as u64;
        if b & 0x80 == 0 {
            if erste {
                if v < 40 {
                    sb.push_str(&format!("0.{}", v));
                } else if v < 80 {
                    sb.push_str(&format!("1.{}", v - 40));
                } else {
                    sb.push_str(&format!("2.{}", v - 80));
                }
                erste = false;
            } else {
                sb.push_str(&format!(".{}", v));
            }
            v = 0;
        }
    }
    sb
}

/// OCTET STRING als Text. Enthaelt sie Steuerzeichen (z. B. MAC-Adresse), kommt eine Hex-Darstellung heraus.
fn octets_als_text(buf: &[u8], start: usize, laenge: usize) -> String {
    if laenge == 0 {
        return String::new();
    }
    let mut ende = start + laenge;
    while ende > start && buf[ende - 1] == 0 {
        ende -= 1; // Fuell-Nullen am Ende
    }
    let ist_text = buf[start..ende]
        .iter()
        .all(|&b| !((b < 0x20 && b != 9 && b != 10 && b != 13) || b == 0x7F));
    if ist_text {
        return match std::str::from_utf8(&buf[start..ende]) {
            Ok(t) => t.to_string(),
            Err(_) => buf[start..ende].iter().map(|&b| b as char).collect(), // Latin-1
        };
    }
    buf[start..start + laenge]
        .iter()
        .map(|b| format!("{:02X}", b))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Wert eines Varbinds (ohne OID)
fn wert_lesen(tag: u8, buf: &[u8], start: usize, laenge: usize) -> SnmpVb {
    let mut vb = SnmpVb::default();
    match tag {
        0x02 => {
            let mut v: i64 = if laenge > 0 && buf[start] & 0x80 != 0 {
                -1
            } else {
                0
            };
            for i in 0..laenge {
                v = (v << 8) | buf[start + i] as i64;
            }
            vb.typ = "Integer".into();
            vb.wert = V::from(v);
        }
        0x41 | 0x42 | 0x43 | 0x46 => {
            let mut d: u128 = 0;
            for i in 0..laenge.min(16) {
                d = (d << 8) | buf[start + i] as u128;
            }
            vb.typ = match tag {
                0x42 => "Gauge32",
                0x43 => "TimeTicks",
                0x46 => "Counter64",
                _ => "Counter32",
            }
            .into();
            vb.wert = if d <= i64::MAX as u128 {
                V::from(d as i64)
            } else {
                V::String(d.to_string())
            };
        }
        0x04 => {
            vb.typ = "OctetString".into();
            vb.wert = V::String(octets_als_text(buf, start, laenge));
        }
        0x05 => vb.typ = "Null".into(),
        0x06 => {
            vb.typ = "ObjectId".into();
            vb.wert = V::String(oid_aus_bytes(buf, start, laenge));
        }
        0x40 if laenge == 4 => {
            vb.typ = "IpAddress".into();
            vb.wert = V::String(format!(
                "{}.{}.{}.{}",
                buf[start],
                buf[start + 1],
                buf[start + 2],
                buf[start + 3]
            ));
        }
        0x80 => vb.typ = "noSuchObject".into(),
        0x81 => vb.typ = "noSuchInstance".into(),
        0x82 => vb.typ = "endOfMibView".into(),
        _ => {
            vb.typ = format!("Tag0x{:02X}", tag);
            vb.wert = V::String(octets_als_text(buf, start, laenge));
        }
    }
    vb
}

/// Antwortpaket zerlegen
fn antwort_lesen(buf: &[u8]) -> SR<SnmpAntwort> {
    let top = read_tlv(buf, 0)?;
    if top.tag != 0x30 {
        return Err(fehler("Keine SNMP-Nachricht."));
    }
    let ver = read_tlv(buf, top.start)?;
    let com = read_tlv(buf, ver.end)?;
    let pdu = read_tlv(buf, com.end)?;
    if pdu.tag != 0xA2 {
        return Err(fehler(format!("Unerwarteter PDU-Typ 0x{:02X}.", pdu.tag)));
    }
    let rid = read_tlv(buf, pdu.start)?;
    let est = read_tlv(buf, rid.end)?;
    let eix = read_tlv(buf, est.end)?;
    let vbl = read_tlv(buf, eix.end)?;

    let mut a = SnmpAntwort {
        request_id: util::l(&wert_lesen(0x02, buf, rid.start, rid.length).wert),
        fehler: util::l(&wert_lesen(0x02, buf, est.start, est.length).wert),
        fehler_index: util::l(&wert_lesen(0x02, buf, eix.start, eix.length).wert),
        varbinds: Vec::new(),
    };
    let mut r = vbl.start;
    while r < vbl.end {
        let vb = read_tlv(buf, r)?;
        r = vb.end;
        let o = read_tlv(buf, vb.start)?;
        let v = read_tlv(buf, o.end)?;
        let mut w = wert_lesen(v.tag, buf, v.start, v.length);
        w.oid = oid_aus_bytes(buf, o.start, o.length);
        a.varbinds.push(w);
    }
    Ok(a)
}

/// Numerischer Vergleich zweier OIDs: ist a groesser als b?
fn oid_groesser(a: &str, b: &str) -> bool {
    let x: Vec<&str> = a.split('.').collect();
    let y: Vec<&str> = b.split('.').collect();
    for i in 0..x.len().min(y.len()) {
        let p: u64 = x[i].parse().unwrap_or(0);
        let q: u64 = y[i].parse().unwrap_or(0);
        if p > q {
            return true;
        }
        if p < q {
            return false;
        }
    }
    x.len() > y.len()
}

// ============================================================================
// Sitzung und Anfragen
// ============================================================================

pub fn new_session(
    ip: &str,
    community: &str,
    version: &str,
    port: i64,
    timeout_ms: i64,
    retries: i64,
) -> SR<SnmpSession> {
    let vs = version.trim().to_lowercase();
    let v = match vs.as_str() {
        "1" | "v1" | "0" => 0,
        "2" | "2c" | "v2" | "v2c" => 1,
        _ => {
            return Err(fehler(format!(
                "SNMP-Version '{}' wird nicht unterstuetzt (erlaubt: 1 oder 2c).",
                version
            )))
        }
    };
    let port = if port <= 0 { 161 } else { port.min(65535) } as u16;
    let timeout_ms = if timeout_ms <= 0 { 2000 } else { timeout_ms } as u64;
    let retries = retries.max(0);

    let nicht_erreichbar = |e: String| {
        fehler_status(
            format!("SNMP: Adresse '{}' nicht erreichbar: {}", ip, e),
            "Nicht erreichbar",
        )
    };
    let adr = (ip, port)
        .to_socket_addrs()
        .map_err(|e| nicht_erreichbar(e.to_string()))?
        .next()
        .ok_or_else(|| nicht_erreichbar("Der Name konnte nicht aufgeloest werden.".into()))?;
    let bind = if adr.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
    let udp = UdpSocket::bind(bind).map_err(|e| nicht_erreichbar(e.to_string()))?;
    udp.connect(adr)
        .map_err(|e| nicht_erreichbar(e.to_string()))?;
    let rid = 1_000_000 + (rand::random::<u32>() % 900_000_000) as i64;
    Ok(SnmpSession {
        udp,
        ip: ip.to_string(),
        port,
        community: community.to_string(),
        version: v,
        timeout_ms,
        retries,
        rid,
    })
}

/// Eine Anfrage senden und auf die passende Antwort warten (mit Wiederholungen)
fn anfrage(s: &mut SnmpSession, pdu_tag: u8, oids: &[String]) -> SR<SnmpAntwort> {
    s.rid = (s.rid % 2_000_000_000) + 1;
    let rid = s.rid;
    let paket = new_request(s.version, &s.community, pdu_tag, rid, oids)?;
    let mut buf = vec![0u8; 65535];

    for _versuch in 0..=s.retries {
        let _ = s.udp.send(&paket);
        let frist = Instant::now() + Duration::from_millis(s.timeout_ms);
        loop {
            let jetzt = Instant::now();
            if jetzt >= frist {
                break;
            }
            let rest = (frist - jetzt).max(Duration::from_millis(1));
            let _ = s.udp.set_read_timeout(Some(rest));
            match s.udp.recv(&mut buf) {
                Ok(n) => {
                    let antwort = match antwort_lesen(&buf[..n]) {
                        Ok(a) => a,
                        Err(_) => continue, // fremde oder defekte Pakete ignorieren
                    };
                    if antwort.request_id != rid {
                        continue; // verspaetete Antwort auf eine fruehere Anfrage
                    }
                    return Ok(antwort);
                }
                Err(e) => match e.kind() {
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut => break,
                    std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionRefused => {
                        return Err(fehler_status(
                            format!("SNMP: Port {} auf {} ist nicht erreichbar.", s.port, s.ip),
                            "Nicht erreichbar",
                        ));
                    }
                    _ => return Err(fehler(format!("SNMP: Empfangsfehler von {}: {}", s.ip, e))),
                },
            }
        }
    }
    Err(fehler_status(format!("SNMP: keine Antwort von {} (Zeitueberschreitung; SNMP-Freigabe und Community pruefen).", s.ip), "Nicht erreichbar"))
}

/// Einzelwerte per GET holen. Ergebnis: OID -> Varbind. Fehlende OIDs fehlen im Ergebnis.
pub fn get_value(s: &mut SnmpSession, oid: &[String]) -> SR<HashMap<String, SnmpVb>> {
    let mut ergebnis: HashMap<String, SnmpVb> = HashMap::new();
    let mut offen: Vec<String> = Vec::new();
    for o in oid {
        let k = o.trim().trim_matches('.').to_string();
        if !k.is_empty() && !offen.contains(&k) {
            offen.push(k);
        }
    }
    let mut paket = 10usize;
    while !offen.is_empty() {
        let n = paket.min(offen.len());
        let stapel: Vec<String> = offen[..n].to_vec();
        let antw = anfrage(s, 0xA0, &stapel)?;
        if antw.fehler == 0 {
            for vb in antw.varbinds {
                if vb.typ != "noSuchObject"
                    && vb.typ != "noSuchInstance"
                    && vb.typ != "endOfMibView"
                {
                    ergebnis.insert(vb.oid.clone(), vb);
                }
            }
            offen.drain(..n);
        } else if antw.fehler == 2 && antw.fehler_index >= 1 && antw.fehler_index as usize <= n {
            // SNMP v1: noSuchName. Die fehlende OID verwerfen und den Rest erneut abfragen.
            offen.remove(antw.fehler_index as usize - 1);
        } else if antw.fehler == 1 && n > 1 {
            paket = (n / 2).max(1); // tooBig: kleinere Pakete
        } else {
            return Err(fehler(format!(
                "SNMP-Fehler {} (Index {}) von {}.",
                antw.fehler, antw.fehler_index, s.ip
            )));
        }
    }
    Ok(ergebnis)
}

/// Mehrere Spalten (Teilbaeume) gleichzeitig mit GETNEXT ablaufen. Eine Anfrage fragt alle Spalten ab,
/// das spart bei Tabellen mit Name und Wert die Haelfte der Anfragen.
/// Ergebnis: Zeilenindex (Rest der OID hinter der Spalte) -> (Spalten-OID -> Varbind), in der Reihenfolge der Antwort.
pub fn get_columns(s: &mut SnmpSession, roots: &[String], max_schritte: usize) -> SR<SnmpZeilen> {
    let mut wurzeln: Vec<String> = Vec::new();
    let mut aktuell: HashMap<String, String> = HashMap::new();
    for r in roots {
        let k = r.trim().trim_matches('.').to_string();
        if !k.is_empty() && !wurzeln.contains(&k) {
            aktuell.insert(k.clone(), k.clone());
            wurzeln.push(k);
        }
    }
    let mut aktiv = wurzeln.clone();
    let mut zeilen = SnmpZeilen::default();
    let mut schritte = 0;

    while !aktiv.is_empty() && schritte < max_schritte {
        schritte += 1;
        let anf: Vec<String> = aktiv.iter().map(|k| aktuell[k].clone()).collect();
        let antw = anfrage(s, 0xA1, &anf)?;

        if antw.fehler != 0 {
            if antw.fehler == 2
                && antw.fehler_index >= 1
                && antw.fehler_index as usize <= aktiv.len()
            {
                aktiv.remove(antw.fehler_index as usize - 1); // SNMP v1: Ende der MIB fuer diese Spalte
                continue;
            }
            return Err(fehler(format!(
                "SNMP-Fehler {} (Index {}) von {}.",
                antw.fehler, antw.fehler_index, s.ip
            )));
        }
        if antw.varbinds.len() != aktiv.len() {
            return Err(fehler(format!(
                "Unerwartete SNMP-Antwort von {} (Anzahl der Werte).",
                s.ip
            )));
        }

        let mut weiter: Vec<String> = Vec::new();
        for (i, k) in aktiv.iter().enumerate() {
            let vb = &antw.varbinds[i];
            if vb.typ == "endOfMibView" || vb.typ == "noSuchObject" || vb.typ == "noSuchInstance" {
                continue;
            }
            if !vb.oid.starts_with(&format!("{}.", k)) {
                continue; // Spalte zu Ende
            }
            if !oid_groesser(&vb.oid, &aktuell[k]) {
                continue; // Schutz vor Endlosschleife
            }
            let idx = vb.oid[k.len() + 1..].to_string();
            if !zeilen.zeile.contains_key(&idx) {
                zeilen.zeile.insert(idx.clone(), HashMap::new());
                zeilen.reihenfolge.push(idx.clone());
            }
            zeilen
                .zeile
                .get_mut(&idx)
                .unwrap()
                .insert(k.clone(), vb.clone());
            aktuell.insert(k.clone(), vb.oid.clone());
            weiter.push(k.clone());
        }
        aktiv = weiter;
    }
    Ok(zeilen)
}

// ============================================================================
// Textblock "Kennung 01 04 Wert Kennung 01 04 Wert ... FF" (Brother, OCTET STRING mit Steuerzeichen).
// octets_als_text liefert ihn als Hex-Text "76 01 04 00 00 00 01 ...". Ergebnis: Kennung (z. B. "6F") -> Wert (ganze Zahl).
// Unbrauchbare Reste ab der ersten Unstimmigkeit werden ignoriert.
// ============================================================================
fn hex_block(text: &str) -> HashMap<String, i64> {
    let mut erg: HashMap<String, i64> = HashMap::new();
    if text.is_empty() {
        return erg;
    }
    let tok: Vec<&str> = text.split_whitespace().collect();
    let hex = |t: &str| i64::from_str_radix(t, 16).ok();
    let mut i = 0;
    while i + 2 < tok.len() {
        if tok[i].eq_ignore_ascii_case("FF") {
            break;
        }
        let laenge = match hex(tok[i + 2]) {
            Some(l) => l,
            None => break,
        };
        if !(1..=4).contains(&laenge) || i + 3 + laenge as usize > tok.len() {
            break;
        }
        let mut wert: i64 = 0;
        let mut gut = true;
        for k in 0..laenge as usize {
            match hex(tok[i + 3 + k]) {
                Some(by) => wert = wert * 256 + by,
                None => {
                    gut = false;
                    break;
                }
            }
        }
        if !gut {
            break;
        }
        erg.insert(tok[i].to_uppercase(), wert);
        i += 3 + laenge as usize;
    }
    erg
}

// ============================================================================
// Profile
// ============================================================================

/// Profil nach Name waehlen (die Profile liegen in der Datenbank, Tabelle stat_snmp_profil), sonst anhand von
/// sysObjectID und sysDescr des Geraets zuordnen
pub fn find_profile(s: &mut SnmpSession, pd: &ProfilDaten, name: &str) -> SR<V> {
    let liste = &pd.profile;
    if !name.is_empty() && !util::gleich(name, "auto") {
        if let Some(p) = liste.iter().find(|p| util::gleich(&p.s("Name"), name)) {
            return Ok(p.clone());
        }
        let namen: Vec<String> = liste.iter().map(|p| p.s("Name")).collect();
        return Err(fehler(format!(
            "Profil '{}' ist nicht vorhanden (vorhanden: {}).",
            name,
            namen.join(", ")
        )));
    }

    const OID_OBJ: &str = "1.3.6.1.2.1.1.2.0";
    const OID_DES: &str = "1.3.6.1.2.1.1.1.0";
    let w = get_value(s, &[OID_OBJ.to_string(), OID_DES.to_string()])?;
    let sys_obj = w
        .get(OID_OBJ)
        .filter(|v| !v.wert.is_null())
        .map(|v| util::s(&v.wert).trim().trim_matches('.').to_string())
        .unwrap_or_default();
    let sys_des = w
        .get(OID_DES)
        .filter(|v| !v.wert.is_null())
        .map(|v| util::s(&v.wert))
        .unwrap_or_default();

    for p in liste {
        let e = pw(p, "Erkennung", V::Null);
        if e.is_null() {
            continue;
        }
        for pre0 in as_list(&pw(&e, "SysObjectIdPrefix", V::Null)) {
            let pre = util::s(&pre0).trim().trim_matches('.').to_string();
            if !pre.is_empty()
                && !sys_obj.is_empty()
                && (util::gleich(&sys_obj, &pre)
                    || sys_obj
                        .to_lowercase()
                        .starts_with(&format!("{}.", pre.to_lowercase())))
            {
                return Ok(p.clone());
            }
        }
        let rx = util::s(&pw(&e, "SysDescrRegex", V::String(String::new())));
        if !rx.is_empty() && !sys_des.is_empty() && util::is_match(&sys_des, &rx) {
            return Ok(p.clone());
        }
    }
    for p in liste {
        if pw(p, "Standard", V::Bool(false)) == V::Bool(true) {
            return Ok(p.clone());
        }
    }
    Err(fehler(format!("Kein Profil passt zu diesem Geraet (sysObjectID '{}', sysDescr '{}'). Beim Geraet ein Profil waehlen oder ein Profil mit passender 'Erkennung' anlegen (Einstellungen > SNMP-Profile).", sys_obj, sys_des)))
}

// ============================================================================
// Abfrage eines Geraets anhand eines Profils
// ============================================================================

/// Zahl aus einem Varbind. Liefert None, wenn der Wert keine passende Zahl ist.
fn zahl_aus(vb: Option<&SnmpVb>, auch_negativ: bool) -> Option<i64> {
    let vb = vb?;
    if vb.wert.is_null() {
        return None;
    }
    let z: i64 = match &vb.wert {
        V::Number(n) => n.as_i64().or_else(|| n.as_f64().map(|f| f as i64))?,
        w => util::s(w).trim().parse::<i64>().ok()?,
    };
    if z < 0 && !auch_negativ {
        return None;
    }
    Some(z)
}

fn farbe_aus(text: &str) -> Option<&'static str> {
    if text.is_empty() {
        return None;
    }
    if util::is_match(text, "cyan") {
        return Some("Cyan");
    }
    if util::is_match(text, "magenta") {
        return Some("Magenta");
    }
    if util::is_match(text, "yellow|gelb") {
        return Some("Gelb");
    }
    if util::is_match(text, "black|schwarz") {
        return Some("Schwarz");
    }
    None
}

/// Art des Verbrauchsmaterials aus prtMarkerSuppliesType (RFC 3805)
fn material_art(typ: i64) -> &'static str {
    match typ {
        3 | 21 => "Toner",
        4 => "Resttoner",
        9 => "Trommel",
        10 => "Entwickler",
        15 => "Fixiereinheit",
        18 => "Reinigungseinheit",
        20 => "Transfereinheit",
        _ => "Sonstiges",
    }
}

fn zelle<'a>(zeile: &'a HashMap<String, SnmpVb>, spalte: &Option<String>) -> Option<&'a SnmpVb> {
    spalte.as_ref().and_then(|s| zeile.get(s))
}

// ---------------------------- Status, Papier und Fehler (Printer-MIB) ------------------------

/// Text zu hrPrinterStatus (RFC 2790)
fn drucker_status_text(code: i64) -> &'static str {
    match code {
        1 => "Sonstiges",
        2 => "Unbekannt",
        3 => "Bereit",
        4 => "Druckt",
        5 => "Aufw\u{e4}rmen",
        _ => "Unbekannt",
    }
}

/// Name der Gruppe aus prtAlertGroup (RFC 3805)
fn alarm_gruppe_text(gruppe: i64) -> &'static str {
    match gruppe {
        3 => "Speicher",
        4 => "Ger\u{e4}t",
        5 => "Drucker",
        6 => "Abdeckung",
        7 => "Lokalisierung",
        8 => "Papierfach",
        9 => "Ausgabe",
        10 => "Druckwerk",
        11 => "Verbrauchsmaterial",
        12 => "Farbmittel",
        13 => "Papierweg",
        14 => "Kanal",
        15 => "Interpreter",
        16 => "Anzeige",
        17 => "Leuchten",
        _ => "Sonstiges",
    }
}

/// Text zu prtAlertSeverityLevel (RFC 3805)
fn alarm_schwere_text(schwere: i64) -> &'static str {
    match schwere {
        3 => "kritisch",
        4 => "Warnung",
        5 => "Warnung (Ereignis)",
        _ => "Sonstiges",
    }
}

/// Kantenlaenge in Mikrometern. einheit wie prtInputDimUnit: 3 = Zehntausendstel Zoll, sonst (4) Mikrometer.
/// Negative Werte (-1 anderes, -2 unbekannt) bleiben unveraendert.
fn masse_in_um(wert: i64, einheit: i64) -> i64 {
    if wert > 0 && einheit == 3 {
        (wert as f64 / 10000.0 * 25400.0).round() as i64
    } else {
        wert
    }
}

/// Papierformat aus den beiden Kantenlaengen in Mikrometern (kurze und lange Kante, unabhaengig von der Reihenfolge).
/// Unbekannte Masse liefern "BxH mm". Negative Werte (-1 anderes, -2 unbekannt) und 0 liefern None.
fn papierformat(a_um: i64, b_um: i64) -> Option<String> {
    if a_um <= 0 || b_um <= 0 {
        return None;
    }
    let (a, b) = (a_um as f64 / 1000.0, b_um as f64 / 1000.0);
    let (kurz, lang) = if a <= b { (a, b) } else { (b, a) };
    const FORMATE: [(f64, f64, &str); 14] = [
        (105.0, 148.0, "A6"),
        (148.0, 210.0, "A5"),
        (210.0, 297.0, "A4"),
        (297.0, 420.0, "A3"),
        (420.0, 594.0, "A2"),
        (182.0, 257.0, "B5"),
        (257.0, 364.0, "B4"),
        (216.0, 279.0, "Letter"),
        (216.0, 356.0, "Legal"),
        (279.0, 432.0, "Ledger"),
        (184.0, 267.0, "Executive"),
        (140.0, 216.0, "Statement"),
        (100.0, 148.0, "Postkarte"),
        (320.0, 450.0, "SRA3"),
    ];
    for (k, l, name) in FORMATE {
        if (kurz - k).abs() <= 3.0 && (lang - l).abs() <= 3.0 {
            return Some(name.to_string());
        }
    }
    Some(format!(
        "{}x{} mm",
        kurz.round() as i64,
        lang.round() as i64
    ))
}

/// Fuellstand eines Papierfachs. Ergebnis: Stufe (0 leer ... 3 voll, None = unbekannt), Fuellstand als Text, Status.
/// level und max wie prtInputCurrentLevel und prtInputMaxCapacity: -1 = anderes, -2 = unbekannt, -3 = mindestens ein Blatt.
fn papier_stufe(level: i64, max: i64) -> (Option<i64>, String, &'static str) {
    if level == 0 {
        return (Some(0), "Leer".into(), "Leer");
    }
    if level == -3 || (level > 0 && max <= 0) {
        return (Some(2), "Einige".into(), "Einige");
    }
    if level < 0 {
        return (None, "Unbekannt".into(), "Unbekannt");
    }
    let prozent = ((100.0 * level as f64 / max as f64).round() as i64).clamp(1, 100);
    let stufe = if prozent <= 20 {
        1
    } else if prozent <= 40 {
        2
    } else {
        3
    };
    (
        Some(stufe),
        format!("{} %", prozent),
        if stufe == 1 { "Niedrig" } else { "OK" },
    )
}

/// Status des Druckers (hrPrinterStatus). Ergebnis: Liste mit einem Eintrag (Funktion, Code, Text), leer ohne Abschnitt "Status".
fn status_lesen(s: &mut SnmpSession, profil: &V) -> SR<Vec<V>> {
    let st = pw(profil, "Status", V::Null);
    if !st.is_object() {
        return Ok(vec![]);
    }
    let oid = util::s(&pw(&st, "Oid", V::String(String::new())))
        .trim()
        .trim_matches('.')
        .to_string();
    if oid.is_empty() {
        return Ok(vec![]);
    }
    let werte = get_value(s, std::slice::from_ref(&oid))?;
    let code = match zahl_aus(werte.get(&oid), false) {
        Some(c) => c,
        None => return Ok(vec![]),
    };
    let funktion = util::s(&pw(&st, "Funktion", V::from("Drucker")));
    Ok(vec![
        json!({"Funktion": funktion, "Code": code, "Text": drucker_status_text(code)}),
    ])
}

/// Papierfaecher (prtInputTable). Eintrag: Quelle, Format, Typ, Stufe, Fuellstand, Status.
fn papier_lesen(s: &mut SnmpSession, profil: &V) -> SR<Vec<V>> {
    let pp = pw(profil, "Papier", V::Null);
    if !pp.is_object() {
        return Ok(vec![]);
    }
    let tabelle = util::s(&pw(&pp, "Tabelle", V::String(String::new())));
    if tabelle.is_empty() {
        return Ok(vec![]);
    }
    let wurzel = tabelle.trim().trim_matches('.').to_string();
    let sp_name = spalte(&wurzel, &pw(&pp, "NameSpalte", V::Null));
    let sp_fuell = spalte(&wurzel, &pw(&pp, "FuellstandSpalte", V::Null));
    let sp_max = spalte(&wurzel, &pw(&pp, "MaximumSpalte", V::Null));
    let sp_einheit = spalte(&wurzel, &pw(&pp, "MasseinheitSpalte", V::Null));
    let sp_a = spalte(&wurzel, &pw(&pp, "KanteASpalte", V::Null));
    let sp_b = spalte(&wurzel, &pw(&pp, "KanteBSpalte", V::Null));
    let sp_typ = spalte(&wurzel, &pw(&pp, "TypSpalte", V::Null));
    let sp_fuell_s = match &sp_fuell {
        Some(x) => x.clone(),
        None => return Ok(vec![]),
    };
    let mut wurzeln = vec![sp_fuell_s.clone()];
    for x in [&sp_name, &sp_max, &sp_einheit, &sp_a, &sp_b, &sp_typ]
        .into_iter()
        .flatten()
    {
        wurzeln.push(x.clone());
    }
    let zeilen = get_columns(s, &wurzeln, 500)?;
    let mut liste: Vec<V> = Vec::new();
    for idx in &zeilen.reihenfolge {
        let zeile = &zeilen.zeile[idx];
        let level = match zahl_aus(zeile.get(&sp_fuell_s), true) {
            Some(l) => l,
            None => continue,
        };
        let max = zahl_aus(zelle(zeile, &sp_max), true).unwrap_or(-2);
        let einheit = zahl_aus(zelle(zeile, &sp_einheit), true).unwrap_or(4);
        let a = masse_in_um(zahl_aus(zelle(zeile, &sp_a), true).unwrap_or(-2), einheit);
        let b = masse_in_um(zahl_aus(zelle(zeile, &sp_b), true).unwrap_or(-2), einheit);
        let name = zelle(zeile, &sp_name)
            .map(|v| util::s(&v.wert).trim().to_string())
            .filter(|t| !t.is_empty());
        let typ = zelle(zeile, &sp_typ)
            .map(|v| util::s(&v.wert).trim().to_string())
            .filter(|t| !t.is_empty());
        let (stufe, fuellstand, status) = papier_stufe(level, max);
        liste.push(json!({
            "Quelle": name.map(V::from).unwrap_or(V::Null),
            "Format": papierformat(a, b).map(V::from).unwrap_or(V::Null),
            "Typ": typ.map(V::from).unwrap_or(V::Null),
            "Stufe": stufe.map(V::from).unwrap_or(V::Null),
            "Fuellstand": fuellstand,
            "Status": status
        }));
    }
    Ok(liste)
}

/// Aktuelle Alarme (prtAlertTable). Standardmaessig nur der Schweregrad "kritisch" (3), einstellbar mit "NurSchwere".
/// Ergebnis (Objekt): Anzahl, Rohcodes, Eintraege (Code, Meldung, Detail, Quelle). Null ohne Abschnitt "Fehler".
fn fehler_lesen(s: &mut SnmpSession, profil: &V) -> SR<V> {
    let ff = pw(profil, "Fehler", V::Null);
    if !ff.is_object() {
        return Ok(V::Null);
    }
    let tabelle = util::s(&pw(&ff, "Tabelle", V::String(String::new())));
    if tabelle.is_empty() {
        return Ok(V::Null);
    }
    let wurzel = tabelle.trim().trim_matches('.').to_string();
    let sp_schwere = spalte(&wurzel, &pw(&ff, "SchwereSpalte", V::Null));
    let sp_gruppe = spalte(&wurzel, &pw(&ff, "GruppeSpalte", V::Null));
    let sp_gindex = spalte(&wurzel, &pw(&ff, "GruppenIndexSpalte", V::Null));
    let sp_code = spalte(&wurzel, &pw(&ff, "CodeSpalte", V::Null));
    let sp_text = spalte(&wurzel, &pw(&ff, "BeschreibungSpalte", V::Null));
    let sp_code_s = match &sp_code {
        Some(x) => x.clone(),
        None => return Ok(V::Null),
    };
    let nur: Vec<i64> = match pw(&ff, "NurSchwere", V::Null) {
        V::Null => vec![3],
        v => as_list(&v)
            .iter()
            .filter_map(|x| util::s(x).trim().parse::<i64>().ok())
            .collect(),
    };
    let mut wurzeln = vec![sp_code_s.clone()];
    for x in [&sp_schwere, &sp_gruppe, &sp_gindex, &sp_text]
        .into_iter()
        .flatten()
    {
        wurzeln.push(x.clone());
    }
    let zeilen = get_columns(s, &wurzeln, 500)?;
    let mut eintraege: Vec<V> = Vec::new();
    let mut codes: Vec<V> = Vec::new();
    for idx in &zeilen.reihenfolge {
        let zeile = &zeilen.zeile[idx];
        let code = match zahl_aus(zeile.get(&sp_code_s), true) {
            Some(c) => c,
            None => continue,
        };
        let schwere = zahl_aus(zelle(zeile, &sp_schwere), true).unwrap_or(1);
        if !nur.is_empty() && !nur.contains(&schwere) {
            continue;
        }
        let gruppe = zahl_aus(zelle(zeile, &sp_gruppe), true).unwrap_or(1);
        let gindex = zahl_aus(zelle(zeile, &sp_gindex), true);
        let text = zelle(zeile, &sp_text)
            .map(|v| util::s(&v.wert).trim().to_string())
            .filter(|t| !t.is_empty());
        let quelle = match gindex {
            Some(i) if i > 0 => format!("{} {}", alarm_gruppe_text(gruppe), i),
            _ => alarm_gruppe_text(gruppe).to_string(),
        };
        eintraege.push(json!({
            "Code": code.to_string(),
            "Meldung": text.map(V::from).unwrap_or(V::Null),
            "Detail": format!("Schweregrad: {}", alarm_schwere_text(schwere)),
            "Quelle": quelle
        }));
        codes.push(V::from(code.to_string()));
    }
    Ok(json!({"Anzahl": eintraege.len(), "Rohcodes": codes, "Eintraege": eintraege}))
}

fn enthaelt_text(liste: &[String], wert: &str) -> bool {
    liste.iter().any(|s| util::gleich(s, wert))
}

fn text_liste(v: &V) -> Vec<String> {
    as_list(v).iter().map(util::s).collect()
}

fn spalte(wurzel: &str, v: &V) -> Option<String> {
    if v.is_null() {
        None
    } else {
        Some(format!("{}.{}", wurzel, util::s(v)))
    }
}

/// Fragt ein Geraet per SNMP anhand eines Profils ab.
/// Ergebnis (Objekt): Profil, Hersteller, Geraet (Name, Produkt, Modell, Seriennummer, Standort; null wenn nicht vorhanden),
/// Hauptzaehler und SendenZaehler (je Id, Name, Anzahl), Verbrauchsmaterial (Art, Farbe, ProzentRest), Geraetestatus,
/// Papier (Papierfaecher) und Fehlerinformationen (aktuelle Alarme); die letzten drei nur, wenn das Profil sie beschreibt.
pub fn get_printer_info(s: &mut SnmpSession, profil: &V) -> SR<V> {
    let profil_name = profil.s("Name");

    // ---------------------------- Geraetedaten ------------------------------
    const FELDER: [&str; 5] = ["Name", "Produkt", "Modell", "Seriennummer", "Standort"];
    let mut geraet: Map<String, V> = Map::new();
    for f in FELDER {
        geraet.insert(f.into(), V::Null);
    }
    let gdef = pw(profil, "Geraet", V::Null);
    if !gdef.is_null() {
        let mut alle: Vec<String> = Vec::new();
        for f in FELDER {
            for o in as_list(&pw(&gdef, f, V::Null)) {
                alle.push(util::s(&o));
            }
        }
        if !alle.is_empty() {
            let werte = get_value(s, &alle)?;
            for f in FELDER {
                for o in as_list(&pw(&gdef, f, V::Null)) {
                    let k = util::s(&o).trim().trim_matches('.').to_string();
                    if let Some(vb) = werte.get(&k) {
                        if !vb.wert.is_null() {
                            let t = util::s(&vb.wert).trim().to_string();
                            if !t.is_empty() {
                                geraet.insert(f.into(), V::String(t));
                                break;
                            }
                        }
                    }
                }
            }
        }
        if util::s(geraet.g("Produkt")).is_empty() && !util::s(geraet.g("Modell")).is_empty() {
            let m = geraet.g("Modell").clone();
            geraet.insert("Produkt".into(), m);
        }
    }

    // ---------------------------- Zaehler -----------------------------------
    let eintraege = as_list(&pw(profil, "Zaehler", V::Null));

    // Einzelwerte aller Eintraege in einem Rutsch holen
    let mut skalar_oids: Vec<String> = Vec::new();
    for z in &eintraege {
        if util::s(&pw(z, "Tabelle", V::Null)).is_empty() {
            let o = util::s(&pw(z, "Oid", V::String(String::new())));
            if !o.is_empty() {
                skalar_oids.push(o);
            }
        }
    }
    let skalar_werte = if skalar_oids.is_empty() {
        HashMap::new()
    } else {
        get_value(s, &skalar_oids)?
    };

    let mut haupt: Vec<V> = Vec::new();
    let mut senden: Vec<V> = Vec::new();
    let mut gesehen: HashSet<String> = HashSet::new();

    for z in &eintraege {
        let gruppe = util::s(&pw(z, "Gruppe", V::from("haupt")));
        if !util::gleich(&gruppe, "haupt") && !util::gleich(&gruppe, "senden") {
            return Err(fehler(format!(
                "Profil '{}': Gruppe '{}' ist ungueltig (erlaubt: haupt, senden).",
                profil_name, gruppe
            )));
        }
        let mut treffer: Vec<(String, V, i64)> = Vec::new(); // Id, Name, Anzahl

        let tabelle = util::s(&pw(z, "Tabelle", V::String(String::new())));
        if !tabelle.is_empty() {
            let wurzel = tabelle.trim().trim_matches('.').to_string();
            let wert_sp = pw(z, "WertSpalte", V::Null);
            if wert_sp.is_null() {
                return Err(fehler(format!(
                    "Profil '{}': bei der Zaehler-Tabelle {} fehlt 'WertSpalte'.",
                    profil_name, wurzel
                )));
            }
            let sp_wert = format!("{}.{}", wurzel, util::s(&wert_sp));
            let sp_name = spalte(&wurzel, &pw(z, "NameSpalte", V::Null));
            let sp_id = spalte(&wurzel, &pw(z, "IdSpalte", V::Null));

            let nur = text_liste(&pw(z, "Nur", V::Null));
            let ohne = text_liste(&pw(z, "Ohne", V::Null));
            let namen = pw(z, "Namen", V::Null);

            let mut wurzeln = vec![sp_wert.clone()];
            wurzeln.extend(sp_name.clone());
            wurzeln.extend(sp_id.clone());
            let zeilen = get_columns(s, &wurzeln, 5000)?;
            for idx in &zeilen.reihenfolge {
                let zeile = &zeilen.zeile[idx];
                let anzahl = match zahl_aus(zeile.get(&sp_wert), false) {
                    Some(a) => a,
                    None => continue,
                };
                let mut id = idx.clone();
                if let Some(idvb) = zelle(zeile, &sp_id) {
                    if !idvb.wert.is_null() {
                        id = util::s(&idvb.wert).trim().to_string();
                    }
                }
                if !nur.is_empty() && !enthaelt_text(&nur, &id) {
                    continue;
                }
                if enthaelt_text(&ohne, &id) {
                    continue;
                }
                let mut name = V::Null;
                if let Some(nvb) = zelle(zeile, &sp_name) {
                    if !nvb.wert.is_null() {
                        name = V::String(util::s(&nvb.wert).trim().to_string());
                    }
                }
                if namen.is_object() && namen.has(&id) {
                    name = V::String(util::s(namen.g(&id)));
                }
                treffer.push((id, name, anzahl));
            }
        } else {
            let o = util::s(&pw(z, "Oid", V::String(String::new())))
                .trim()
                .trim_matches('.')
                .to_string();
            let id = util::s(&pw(z, "Id", V::String(o.clone())));
            if o.is_empty() {
                return Err(fehler(format!(
                    "Profil '{}': ein Zaehler-Eintrag hat weder 'Tabelle' noch 'Oid'.",
                    profil_name
                )));
            }
            if let Some(sv) = skalar_werte.get(&o) {
                if let Some(anzahl) = zahl_aus(Some(sv), false) {
                    treffer.push((
                        id,
                        V::String(util::s(&pw(z, "Name", V::String(String::new())))),
                        anzahl,
                    ));
                }
            }
        }

        for (id, name, anzahl) in treffer {
            let schluessel = format!("{}|{}", gruppe, id).to_lowercase();
            if !gesehen.insert(schluessel) {
                continue;
            }
            let obj = json!({"Id": id, "Name": name, "Anzahl": anzahl});
            if util::gleich(&gruppe, "haupt") {
                haupt.push(obj);
            } else {
                senden.push(obj);
            }
        }
    }

    // ---------------------------- Verbrauchsmaterial ------------------------
    let mut material: Vec<Map<String, V>> = Vec::new();
    for m in as_list(&pw(profil, "Verbrauchsmaterial", V::Null)) {
        let tabelle = util::s(&pw(&m, "Tabelle", V::String(String::new())));
        if tabelle.is_empty() {
            continue;
        }
        let wurzel = tabelle.trim().trim_matches('.').to_string();
        let fuell_sp = pw(&m, "FuellstandSpalte", V::Null);
        if fuell_sp.is_null() {
            return Err(fehler(format!(
                "Profil '{}': beim Verbrauchsmaterial {} fehlt 'FuellstandSpalte'.",
                profil_name, wurzel
            )));
        }
        let sp_fuell = format!("{}.{}", wurzel, util::s(&fuell_sp));
        let sp_beschr = spalte(&wurzel, &pw(&m, "BeschreibungSpalte", V::Null));
        let sp_typ = spalte(&wurzel, &pw(&m, "TypSpalte", V::Null));
        let sp_max = spalte(&wurzel, &pw(&m, "MaximumSpalte", V::Null));
        let sp_klasse = spalte(&wurzel, &pw(&m, "KlasseSpalte", V::Null));
        let feste_art = util::s(&pw(&m, "Art", V::String(String::new())));

        let mut wurzeln = vec![sp_fuell.clone()];
        wurzeln.extend(sp_beschr.clone());
        wurzeln.extend(sp_typ.clone());
        wurzeln.extend(sp_max.clone());
        wurzeln.extend(sp_klasse.clone());
        let zeilen = get_columns(s, &wurzeln, 5000)?;
        for idx in &zeilen.reihenfolge {
            let zeile = &zeilen.zeile[idx];
            let stufe = match zahl_aus(zeile.get(&sp_fuell), true) {
                Some(st) => st,
                None => continue,
            };
            let max = if sp_max.is_some() {
                zahl_aus(zelle(zeile, &sp_max), true)
            } else {
                None
            };
            let text = zelle(zeile, &sp_beschr).map(|b| util::s(&b.wert));

            let mut prozent: Option<i64> = None;
            if stufe >= 0 {
                match max {
                    Some(mx) if mx > 0 => {
                        prozent = Some((100.0 * stufe as f64 / mx as f64).round() as i64)
                    }
                    _ if stufe <= 100 => prozent = Some(stufe),
                    _ => {}
                }
            }
            prozent = prozent.map(|p| p.clamp(0, 100));
            // Behaelter, die sich fuellen (Klasse 4, z. B. Resttoner): der Wert ist der Fuellstand, gemeldet wird der freie Rest
            if zahl_aus(zelle(zeile, &sp_klasse), false) == Some(4) {
                prozent = prozent.map(|p| 100 - p);
            }

            let mut art = feste_art.clone();
            if art.is_empty() && sp_typ.is_some() {
                if let Some(tv) = zahl_aus(zelle(zeile, &sp_typ), false) {
                    art = material_art(tv).to_string();
                }
            }
            if art.is_empty() {
                art = "Toner".into();
            }
            let mut o = Map::new();
            o.insert("Art".into(), V::from(art));
            o.insert(
                "Farbe".into(),
                text.as_deref()
                    .and_then(farbe_aus)
                    .map(V::from)
                    .unwrap_or(V::Null),
            );
            o.insert(
                "ProzentRest".into(),
                prozent.map(V::from).unwrap_or(V::Null),
            );
            material.push(o);
        }
    }

    // ---------------------------- Verbrauchsmaterial aus Textblock (Brother) ------
    let mut block_material: Vec<Map<String, V>> = Vec::new();
    for bl in as_list(&pw(profil, "VerbrauchsmaterialBlock", V::Null)) {
        let bl_oid = util::s(&pw(&bl, "Oid", V::String(String::new())))
            .trim()
            .trim_matches('.')
            .to_string();
        if bl_oid.is_empty() {
            return Err(fehler(format!(
                "Profil '{}': beim VerbrauchsmaterialBlock fehlt 'Oid'.",
                profil_name
            )));
        }
        let bl_werte = get_value(s, std::slice::from_ref(&bl_oid))?;
        let bl_vb = match bl_werte.get(&bl_oid) {
            Some(v) if !v.wert.is_null() => v,
            _ => continue,
        };
        let bl_daten = hex_block(&util::s(&bl_vb.wert));
        for be in as_list(&pw(&bl, "Eintraege", V::Null)) {
            let kennung = util::s(&pw(&be, "Id", V::String(String::new())))
                .trim()
                .to_uppercase();
            if kennung.is_empty() || !bl_daten.contains_key(&kennung) {
                continue;
            }
            let mut teiler = util::d(&pw(&be, "Teiler", V::from(1)));
            if teiler <= 0.0 {
                teiler = 1.0;
            }
            let anteil = bl_daten[&kennung] as f64 / teiler;
            if !(0.0..=100.5).contains(&anteil) {
                continue;
            }
            let bl_farbe = util::s(&pw(&be, "Farbe", V::String(String::new())));
            let mut o = Map::new();
            o.insert(
                "Art".into(),
                V::from(util::s(&pw(&be, "Art", V::from("Toner")))),
            );
            o.insert(
                "Farbe".into(),
                if bl_farbe.is_empty() {
                    V::Null
                } else {
                    V::from(bl_farbe)
                },
            );
            o.insert(
                "ProzentRest".into(),
                V::from(anteil.min(100.0).round() as i64),
            );
            block_material.push(o);
        }
    }
    if !block_material.is_empty() {
        // Tabelleneintraege ohne Prozentwert (Brother: -3) weichen den Werten aus dem Textblock
        let mut behalten: Vec<Map<String, V>> = Vec::new();
        for mm in material {
            let mut ersetzt = false;
            if util::gleich(&mm.s("Art"), "Toner") && mm.g("ProzentRest").is_null() {
                for bm in &block_material {
                    if util::gleich(&bm.s("Art"), "Toner")
                        && (mm.s("Farbe").is_empty()
                            || util::gleich(&mm.s("Farbe"), &bm.s("Farbe")))
                    {
                        ersetzt = true;
                        break;
                    }
                }
            }
            if !ersetzt {
                behalten.push(mm);
            }
        }
        material = behalten;
        material.extend(block_material);
    }

    let mat_liste: Vec<V> = material.into_iter().map(V::Object).collect();

    // ---------------------------- Status, Papier, Fehler --------------------
    let geraetestatus = status_lesen(s, profil)?;
    let papier = papier_lesen(s, profil)?;
    let fehlerinfo = fehler_lesen(s, profil)?;

    Ok(json!({
        "Profil": profil_name,
        "Hersteller": util::s(&pw(profil, "Hersteller", V::String(String::new()))),
        "Geraet": V::Object(geraet),
        "Hauptzaehler": haupt,
        "SendenZaehler": senden,
        "Verbrauchsmaterial": mat_liste,
        "Geraetestatus": geraetestatus,
        "Papier": papier,
        "Fehlerinformationen": fehlerinfo
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oid_kodieren() {
        let b = ber_oid("1.3.6.1.2.1.1.1.0").unwrap();
        assert_eq!(
            b,
            vec![0x06, 0x08, 0x2B, 0x06, 0x01, 0x02, 0x01, 0x01, 0x01, 0x00]
        );
        assert_eq!(oid_aus_bytes(&b, 2, b.len() - 2), "1.3.6.1.2.1.1.1.0");
        let gross = ber_oid("1.3.6.1.4.1.1602.1.1.1.0.300").unwrap();
        assert_eq!(
            oid_aus_bytes(&gross, 2, gross.len() - 2),
            "1.3.6.1.4.1.1602.1.1.1.0.300"
        );
    }

    #[test]
    fn anfrage_und_antwort() {
        let paket = new_request(1, "public", 0xA0, 42, &["1.3.6.1.2.1.1.1.0".to_string()]).unwrap();
        assert_eq!(paket[0], 0x30);
        // Antwort nachbauen: Version, Community, GetResponse mit einem Varbind (OctetString "Drucker")
        let mut vb_inhalt = ber_oid("1.3.6.1.2.1.1.1.0").unwrap();
        vb_inhalt.extend(ber_tlv(0x04, b"Drucker"));
        let vbs = ber_tlv(0x30, &ber_tlv(0x30, &vb_inhalt));
        let mut pdu = ber_integer(42);
        pdu.extend(ber_integer(0));
        pdu.extend(ber_integer(0));
        pdu.extend(vbs);
        let mut msg = ber_integer(1);
        msg.extend(ber_tlv(0x04, b"public"));
        msg.extend(ber_tlv(0xA2, &pdu));
        let antwort = antwort_lesen(&ber_tlv(0x30, &msg)).unwrap();
        assert_eq!(antwort.request_id, 42);
        assert_eq!(antwort.fehler, 0);
        assert_eq!(antwort.varbinds.len(), 1);
        assert_eq!(antwort.varbinds[0].oid, "1.3.6.1.2.1.1.1.0");
        assert_eq!(util::s(&antwort.varbinds[0].wert), "Drucker");
    }

    #[test]
    fn werte() {
        assert_eq!(util::l(&wert_lesen(0x02, &[0xFF, 0xFE], 0, 2).wert), -2);
        assert_eq!(util::l(&wert_lesen(0x41, &[0x01, 0x00], 0, 2).wert), 256);
        assert_eq!(
            wert_lesen(0x04, &[0x00, 0x1B, 0x2C], 0, 3).wert,
            V::String("00 1B 2C".into())
        );
    }

    #[test]
    fn brother_block() {
        let h = hex_block("6F 01 04 00 00 00 50 70 01 04 00 00 00 20 FF");
        assert_eq!(h["6F"], 80);
        assert_eq!(h["70"], 32);
    }

    #[test]
    fn oid_vergleich() {
        assert!(oid_groesser("1.3.6.10", "1.3.6.9"));
        assert!(!oid_groesser("1.3.6.1", "1.3.6.1"));
        assert!(oid_groesser("1.3.6.1.0", "1.3.6.1"));
    }

    #[test]
    fn profil_erkennung() {
        let p = json!({"Name": "x", "Erkennung": {"SysObjectIdPrefix": ["1.3.6.1.4.1.1602"]}});
        assert_eq!(pw(&p, "Name", V::Null), V::from("x"));
        assert_eq!(
            as_list(&pw(&p.g("Erkennung").clone(), "SysObjectIdPrefix", V::Null)).len(),
            1
        );
    }

    #[test]
    fn papier_formate_und_stufen() {
        assert_eq!(papierformat(210000, 297000).as_deref(), Some("A4"));
        assert_eq!(papierformat(420000, 297000).as_deref(), Some("A3"));
        assert_eq!(
            papierformat(masse_in_um(85000, 3), masse_in_um(110000, 3)).as_deref(),
            Some("Letter")
        );
        assert_eq!(papierformat(-2, -2), None);
        assert_eq!(papierformat(0, 297000), None);
        assert_eq!(papierformat(100000, 200000).as_deref(), Some("100x200 mm"));
        // Werte aus dem Walk eines Canon iR-ADV C3926: Fach 1 275 von 550, Fach 4 leer, Mehrzweckfach 0 von 100
        assert_eq!(papier_stufe(275, 550), (Some(3), "50 %".to_string(), "OK"));
        assert_eq!(papier_stufe(0, 550), (Some(0), "Leer".to_string(), "Leer"));
        assert_eq!(
            papier_stufe(100, 550),
            (Some(1), "18 %".to_string(), "Niedrig")
        );
        assert_eq!(papier_stufe(165, 550), (Some(2), "30 %".to_string(), "OK"));
        assert_eq!(papier_stufe(550, 550), (Some(3), "100 %".to_string(), "OK"));
        assert_eq!(
            papier_stufe(1, 550),
            (Some(1), "1 %".to_string(), "Niedrig")
        );
        assert_eq!(
            papier_stufe(-3, -2),
            (Some(2), "Einige".to_string(), "Einige")
        );
        assert_eq!(
            papier_stufe(40, -2),
            (Some(2), "Einige".to_string(), "Einige")
        );
        assert_eq!(
            papier_stufe(-2, 550),
            (None, "Unbekannt".to_string(), "Unbekannt")
        );
    }

    #[test]
    fn status_und_alarmtexte() {
        assert_eq!(drucker_status_text(3), "Bereit");
        assert_eq!(drucker_status_text(4), "Druckt");
        assert_eq!(drucker_status_text(99), "Unbekannt");
        assert_eq!(alarm_gruppe_text(8), "Papierfach");
        assert_eq!(alarm_gruppe_text(11), "Verbrauchsmaterial");
        assert_eq!(alarm_schwere_text(3), "kritisch");
        assert_eq!(alarm_schwere_text(4), "Warnung");
    }
}
