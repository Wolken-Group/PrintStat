//! Annahme der Verbindungen vor dem HTTP-Server.
//!
//! Der eigentliche HTTP-Server (tiny_http) lauscht nur auf der Schleifenadresse und ist von aussen nicht erreichbar. Dieses
//! Modul nimmt die Verbindungen der Clients an (HTTP und HTTPS), beendet TLS selbst (rustls) und reicht die Daten an den
//! HTTP-Server durch. So gelten fuer jede Verbindung Grenzen, die der HTTP-Server allein nicht kennt:
//!
//! - Hoechstzahl gleichzeitiger Verbindungen, insgesamt und je Adresse (ruhende Verbindungen weichen zuerst),
//! - Frist fuer den TLS-Handshake und fuer den Kopf einer Anfrage (langsam tropfende Anfragen),
//! - Leerlaufzeit ruhender Verbindungen,
//! - Hoechstmenge an Daten je Anfrage (der HTTP-Server begrenzt Kopfzeilen nicht selbst),
//! - Fristen der Anwendung fuer das Lesen des Inhalts und das Senden der Antwort (ein Client, der nicht weiterliest oder
//!   nicht weitersendet, blockiert keinen Arbeitsfaden dauerhaft).
//!
//! Eine Anfrage wird erst nach innen gereicht, wenn sie vollstaendig da ist (Kopf und angekuendigter Inhalt). Der
//! HTTP-Server und seine Arbeitsfaeden warten deshalb nie auf einen langsamen Client; wer eine Anfrage nur anfaengt, haelt
//! allein seine eigene Verbindung, bis die Frist sie schliesst. Dafuer liest dieses Modul nur, wo der Kopf endet und wie
//! lang der Inhalt ist. Ob eine Anfrage gueltig ist und was sie bedeutet, entscheidet weiterhin allein der HTTP-Server;
//! bei allem, was es nicht sicher einordnen kann (z. B. Inhalt in Teilstuecken), reicht es die Daten sofort durch.
//!
//! Die Anwendung erfaehrt ueber `fuer_anfrage` die wirkliche Adresse des Clients und ob die Verbindung verschluesselt ist.
//! Schluessel der Tabelle ist die Adresse, von der aus dieses Modul den HTTP-Server anspricht; sie bleibt belegt, bis der
//! HTTP-Server die Verbindung freigegeben hat. Eine Anfrage laesst sich deshalb nie einer anderen Verbindung zuordnen.
//! Wer den inneren Port direkt anspricht (nur von diesem Rechner aus moeglich), steht nicht in der Tabelle und wird abgewiesen.

use std::collections::HashMap;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, Once};
use std::time::{Duration, Instant};

use rustls::ServerConnection;

use crate::cfg::CFG;
use crate::util::log;

/// Grenzen einer Annahmestelle. Die Vorgaben passen fuer den Betrieb; Tests setzen kuerzere Zeiten.
#[derive(Clone, Debug)]
pub struct Grenzen {
    /// Gleichzeitige Verbindungen insgesamt
    pub max_gesamt: usize,
    /// Gleichzeitige Verbindungen je Adresse (hinter einem Terminalserver teilen sich viele Benutzer eine Adresse)
    pub max_je_adresse: usize,
    /// Der TLS-Handshake muss in dieser Zeit abgeschlossen sein
    pub handshake: Duration,
    /// Vom ersten Byte einer Anfrage bis zur Uebernahme durch einen Arbeitsfaden
    pub kopf: Duration,
    /// Ruhende Verbindung ohne Daten
    pub leerlauf: Duration,
    /// Laengste Bearbeitung einer Anfrage
    pub max_arbeit: Duration,
    /// Daten des Clients je Anfrage, wenn sie nicht gesammelt, sondern durchgereicht wird (z. B. Inhalt in Teilstuecken)
    pub max_anfrage_bytes: u64,
    /// Groesster Kopf einer Anfrage (Anfragezeile und Kopfzeilen)
    pub max_kopf_bytes: usize,
    /// Bis zu dieser Laenge wird der Inhalt einer Anfrage gesammelt, bevor sie nach innen geht (laengere Inhalte
    /// lehnt die Anwendung ohnehin ab; sie werden durchgereicht)
    pub max_inhalt_puffer: usize,
    /// So lange darf ein Schreibvorgang zum Client ohne jeden Fortschritt bleiben
    pub schreib_stillstand: Duration,
}

impl Default for Grenzen {
    fn default() -> Self {
        Grenzen {
            max_gesamt: 1024,
            max_je_adresse: 256,
            handshake: Duration::from_secs(15),
            kopf: Duration::from_secs(30),
            leerlauf: Duration::from_secs(120),
            max_arbeit: Duration::from_secs(4 * 3600),
            max_anfrage_bytes: 1024 * 1024,
            max_kopf_bytes: 64 * 1024,
            max_inhalt_puffer: 256 * 1024,
            schreib_stillstand: Duration::from_secs(60),
        }
    }
}

/// Stapelgroesse der Faeden einer Verbindung (die Puffer liegen im Freispeicher)
const STAPEL: usize = 256 * 1024;
/// Abstand, in dem der Waechter die Fristen prueft
const WAECHTER_TAKT: Duration = Duration::from_millis(250);
/// Notbehelf: so oft wacht der lesende Faden einer Verbindung auf, auch wenn das Schliessen ihn nicht geweckt hat
const LESE_TAKT: Duration = Duration::from_secs(10);
/// Nach dem Schliessen wartet der zweite Faden hoechstens so lange darauf, dass der HTTP-Server die Verbindung freigibt
const NACHLAUF: Duration = Duration::from_secs(6 * 3600);

#[derive(Clone, Copy, PartialEq, Debug)]
enum Phase {
    /// TLS-Handshake laeuft
    Handshake,
    /// ruhend, wartet auf die naechste Anfrage
    Frei,
    /// der Client sendet eine Anfrage, noch hat kein Arbeitsfaden sie uebernommen
    Empfang,
    /// ein Arbeitsfaden bearbeitet die Anfrage
    Arbeit,
}

/// Warum eine Verbindung geschlossen wurde (nur die auffaelligen Gruende stehen im Protokoll)
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Grund {
    Ende,
    Leerlauf,
    Handshake,
    Kopf,
    Frist,
    Menge,
    Reihe,
    Verdraengt,
    Voll,
}

impl Grund {
    fn text(self) -> Option<&'static str> {
        match self {
            Grund::Ende | Grund::Leerlauf | Grund::Verdraengt => None,
            Grund::Handshake => Some("der TLS-Handshake wurde nicht rechtzeitig abgeschlossen"),
            Grund::Kopf => Some("die Anfrage kam nicht rechtzeitig vollstaendig an"),
            Grund::Frist => Some("der Client hat den Inhalt nicht rechtzeitig gesendet oder die Antwort nicht abgeholt"),
            Grund::Menge => Some("die Anfrage ist zu gross"),
            Grund::Reihe => Some("mehrere Anfragen gleichzeitig auf einer Verbindung"),
            Grund::Voll => Some("zu viele gleichzeitige Verbindungen"),
        }
    }
}

struct Zustand {
    phase: Phase,
    /// Beginn der Phase
    seit: Instant,
    /// zuletzt geflossene Daten (beide Richtungen)
    aktiv: Instant,
    /// Arbeitsfaeden, die gerade eine Anfrage dieser Verbindung bearbeiten
    in_arbeit: u32,
    /// Frist der Anwendung (Inhalt lesen, Antwort senden)
    frist: Option<Instant>,
    beendet: Option<Instant>,
}

/// Eine angenommene Verbindung eines Clients.
pub struct Verbindung {
    /// Adresse des Clients
    pub remote: SocketAddr,
    /// Verbindung zum Client ist mit TLS verschluesselt
    pub sicher: bool,
    stelle: u64,
    aussen: TcpStream,
    innen: TcpStream,
    g: Arc<Grenzen>,
    z: Mutex<Zustand>,
}

static TABELLE: LazyLock<Mutex<HashMap<SocketAddr, Arc<Verbindung>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static STELLEN: AtomicU64 = AtomicU64::new(1);
static WAECHTER: Once = Once::new();
static MELDUNGEN: LazyLock<Mutex<HashMap<Grund, (Option<Instant>, u32)>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn tabelle() -> MutexGuard<'static, HashMap<SocketAddr, Arc<Verbindung>>> {
    TABELLE.lock().unwrap_or_else(|e| e.into_inner())
}

/// Auffaellige Schliessungen protokollieren, je Grund hoechstens einmal in der Minute (mit der Zahl der uebrigen).
fn melden(grund: Grund, remote: &SocketAddr) {
    let Some(text) = grund.text() else {
        return;
    };
    let jetzt = Instant::now();
    let weitere;
    {
        let mut m = MELDUNGEN.lock().unwrap_or_else(|e| e.into_inner());
        let e = m.entry(grund).or_insert((None, 0));
        if e.0
            .is_some_and(|z| jetzt.duration_since(z) < Duration::from_secs(60))
        {
            e.1 += 1;
            return;
        }
        weitere = e.1;
        *e = (Some(jetzt), 0);
    }
    let zusatz = if weitere > 0 {
        format!(" ({} weitere seit der letzten Meldung)", weitere)
    } else {
        String::new()
    };
    log::warn(&format!(
        "Verbindung von {} geschlossen: {}{}",
        remote.ip(),
        text,
        zusatz
    ));
}

impl Verbindung {
    fn sperre(&self) -> MutexGuard<'_, Zustand> {
        self.z.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn ist_beendet(&self) -> bool {
        self.sperre().beendet.is_some()
    }

    /// Verbindung beenden: Der Client wird getrennt, der HTTP-Server sieht das Ende der Eingabe. Wartende Lese- und
    /// Schreibvorgaenge der Arbeitsfaeden enden damit. Mehrfache Aufrufe sind unschaedlich.
    fn schliessen(&self, grund: Grund) {
        {
            let mut z = self.sperre();
            if z.beendet.is_some() {
                return;
            }
            z.beendet = Some(Instant::now());
        }
        let _ = self.aussen.shutdown(Shutdown::Both);
        let _ = self.innen.shutdown(Shutdown::Write);
        // Ab jetzt darf der zweite Faden beim Warten auf den HTTP-Server regelmaessig aufwachen
        let _ = self.innen.set_read_timeout(Some(Duration::from_secs(30)));
        melden(grund, &self.remote);
    }

    /// Ist eine Frist ueberschritten? Liefert den Grund.
    fn pruefen(&self, jetzt: Instant) -> Option<Grund> {
        let z = self.sperre();
        if z.beendet.is_some() {
            return None;
        }
        let g = &self.g;
        match z.phase {
            Phase::Handshake if jetzt.duration_since(z.seit) > g.handshake => {
                Some(Grund::Handshake)
            }
            Phase::Empfang if jetzt.duration_since(z.seit) > g.kopf => Some(Grund::Kopf),
            Phase::Frei if jetzt.duration_since(z.aktiv) > g.leerlauf => Some(Grund::Leerlauf),
            Phase::Arbeit => {
                if z.frist.is_some_and(|f| jetzt > f) || jetzt.duration_since(z.seit) > g.max_arbeit
                {
                    Some(Grund::Frist)
                } else {
                    None
                }
            }
            _ => None,
        }
    }

    /// Daten des Clients sind angekommen. Ergebnis: Mit diesen Daten beginnt nach einer Ruhephase eine neue Anfrage.
    fn client_daten(&self) -> bool {
        let mut z = self.sperre();
        let jetzt = Instant::now();
        z.aktiv = jetzt;
        if z.phase == Phase::Frei {
            z.phase = Phase::Empfang;
            z.seit = jetzt;
            return true;
        }
        false
    }

    fn server_bytes(&self) {
        self.sperre().aktiv = Instant::now();
    }

    fn handshake_fertig(&self) {
        let mut z = self.sperre();
        if z.phase == Phase::Handshake {
            let jetzt = Instant::now();
            z.phase = Phase::Frei;
            z.seit = jetzt;
            z.aktiv = jetzt;
        }
    }

    /// Ein Arbeitsfaden uebernimmt eine Anfrage dieser Verbindung. None: Die Verbindung wurde geschlossen, weil der Client
    /// Anfragen stapelt, ohne die Antworten abzuwarten (Browser tun das nicht); die Anfrage wird dann nicht bearbeitet.
    /// Das Ergebnis haelt die Anfrage als "in Arbeit" fest, bis es verworfen wird (nach dem Senden der Antwort).
    pub fn anfrage_beginnt(self: &Arc<Self>) -> Option<Laufend> {
        if self.beginnen() {
            Some(Laufend(self.clone()))
        } else {
            None
        }
    }

    fn beginnen(&self) -> bool {
        let zu_viele = {
            let mut z = self.sperre();
            if z.beendet.is_some() {
                return false;
            }
            // Zwei gleichzeitig sind moeglich, wenn die naechste Anfrage eintrifft, waehrend der vorige Arbeitsfaden
            // gerade erst fertig wird. Ab der dritten ist es Absicht.
            if z.in_arbeit >= 2 {
                true
            } else {
                z.in_arbeit += 1;
                if z.phase != Phase::Arbeit {
                    z.phase = Phase::Arbeit;
                    z.seit = Instant::now();
                }
                false
            }
        };
        if zu_viele {
            self.schliessen(Grund::Reihe);
            return false;
        }
        true
    }

    /// Die Antwort ist gesendet (oder die Anfrage verworfen).
    fn anfrage_fertig(&self) {
        let mut z = self.sperre();
        z.in_arbeit = z.in_arbeit.saturating_sub(1);
        if z.in_arbeit == 0 {
            z.frist = None;
            if z.phase == Phase::Arbeit {
                let jetzt = Instant::now();
                z.phase = Phase::Frei;
                z.seit = jetzt;
                z.aktiv = jetzt;
            }
        }
    }

    /// Frist der Anwendung setzen (Inhalt lesen, Antwort senden) oder aufheben. Laeuft sie ab, wird die Verbindung geschlossen.
    pub fn frist(&self, dauer: Option<Duration>) {
        let mut z = self.sperre();
        match dauer {
            Some(d) => {
                let neu = Instant::now() + d;
                z.frist = Some(z.frist.map_or(neu, |alt| alt.min(neu)));
            }
            None => {
                if z.in_arbeit <= 1 {
                    z.frist = None;
                }
            }
        }
    }
}

/// Eine Anfrage in Arbeit. Mit dem Verwerfen gilt sie als beantwortet; die Verbindung ruht dann wieder.
pub struct Laufend(Arc<Verbindung>);

impl std::ops::Deref for Laufend {
    type Target = Verbindung;
    fn deref(&self) -> &Verbindung {
        &self.0
    }
}

impl Drop for Laufend {
    fn drop(&mut self) {
        self.0.anfrage_fertig();
    }
}

/// Verbindung zu einer Anfrage des HTTP-Servers: `innen` ist die Gegenstelle, die der HTTP-Server meldet. None bei einer
/// Anfrage, die nicht ueber die Annahme kam, oder wenn die Verbindung schon geschlossen ist.
pub fn fuer_anfrage(innen: Option<&SocketAddr>) -> Option<Arc<Verbindung>> {
    let v = tabelle().get(innen?).cloned()?;
    if v.ist_beendet() {
        return None;
    }
    Some(v)
}

/// Anzahl der offenen Verbindungen (alle Annahmestellen).
pub fn anzahl() -> usize {
    tabelle().values().filter(|v| !v.ist_beendet()).count()
}

/// Alle Verbindungen schliessen (Ende des Servers).
pub fn alle_schliessen() {
    let alle: Vec<Arc<Verbindung>> = tabelle().values().cloned().collect();
    for v in alle {
        v.schliessen(Grund::Ende);
    }
}

fn waechter_starten() {
    WAECHTER.call_once(|| {
        let _ = std::thread::Builder::new()
            .name("annahme-waechter".into())
            .stack_size(STAPEL)
            .spawn(|| loop {
                std::thread::sleep(WAECHTER_TAKT);
                let alle: Vec<Arc<Verbindung>> = tabelle().values().cloned().collect();
                let jetzt = Instant::now();
                for v in alle {
                    if let Some(grund) = v.pruefen(jetzt) {
                        v.schliessen(grund);
                    }
                }
            });
    });
}

/// Platz fuer eine neue Verbindung dieser Adresse? Ist eine Grenze erreicht, weicht die am laengsten ruhende Verbindung
/// (derselben Adresse bzw. insgesamt). Gibt es keine ruhende, wird die neue Verbindung abgewiesen.
fn platz_schaffen(stelle: u64, ip: IpAddr, g: &Grenzen) -> bool {
    for _ in 0..2 {
        let mut gesamt = 0;
        let mut je_adresse = 0;
        let mut ruhend_adresse: Option<(Instant, Arc<Verbindung>)> = None;
        let mut ruhend_gesamt: Option<(Instant, Arc<Verbindung>)> = None;
        {
            let t = tabelle();
            for v in t.values() {
                if v.stelle != stelle {
                    continue;
                }
                let z = v.sperre();
                if z.beendet.is_some() {
                    continue;
                }
                gesamt += 1;
                let gleiche = v.remote.ip() == ip;
                if gleiche {
                    je_adresse += 1;
                }
                if z.phase == Phase::Frei {
                    if ruhend_gesamt.as_ref().is_none_or(|r| z.aktiv < r.0) {
                        ruhend_gesamt = Some((z.aktiv, v.clone()));
                    }
                    if gleiche && ruhend_adresse.as_ref().is_none_or(|r| z.aktiv < r.0) {
                        ruhend_adresse = Some((z.aktiv, v.clone()));
                    }
                }
            }
        }
        let opfer = if je_adresse >= g.max_je_adresse {
            ruhend_adresse
        } else if gesamt >= g.max_gesamt {
            ruhend_gesamt
        } else {
            return true;
        };
        match opfer {
            Some((_, v)) => v.schliessen(Grund::Verdraengt),
            None => return false,
        }
    }
    false
}

/// Annahmestelle oeffnen. `adresse`: oeffentliche Adresse mit Port. `tls`: Konfiguration fuer HTTPS (None = HTTP).
/// `innen`: Adresse des HTTP-Servers auf der Schleifenadresse. Ergebnis: die gebundene Adresse.
pub fn starten(
    adresse: &str,
    tls: Option<Arc<rustls::ServerConfig>>,
    innen: SocketAddr,
    grenzen: Grenzen,
) -> Result<SocketAddr, String> {
    let lauscher = TcpListener::bind(adresse).map_err(|e| e.to_string())?;
    let gebunden = lauscher.local_addr().map_err(|e| e.to_string())?;
    let stelle = STELLEN.fetch_add(1, Ordering::Relaxed);
    let g = Arc::new(grenzen);
    waechter_starten();
    std::thread::Builder::new()
        .name(format!("annahme-{}", gebunden.port()))
        .spawn(move || {
            while !CFG.stopped() {
                let (aussen, remote) = match lauscher.accept() {
                    Ok(x) => x,
                    Err(e) => {
                        if !CFG.stopped() {
                            log::warn(&format!("Annahme auf Port {}: {}", gebunden.port(), e));
                            std::thread::sleep(Duration::from_millis(200));
                        }
                        continue;
                    }
                };
                if CFG.stopped() {
                    break;
                }
                if !platz_schaffen(stelle, remote.ip(), &g) {
                    melden(Grund::Voll, &remote);
                    let _ = aussen.shutdown(Shutdown::Both);
                    continue;
                }
                // Erst eintragen, dann die Faeden starten: so zaehlt die Verbindung schon bei der naechsten Annahme mit
                let Some(p) = vorbereiten(aussen, remote, tls.as_ref(), innen, stelle, g.clone())
                else {
                    continue;
                };
                let (v, schluessel) = (p.v.clone(), p.schluessel);
                let faden = std::thread::Builder::new()
                    .name("annahme-ein".into())
                    .stack_size(STAPEL)
                    .spawn(move || bedienen(p));
                if faden.is_err() {
                    v.schliessen(Grund::Voll);
                    tabelle().remove(&schluessel);
                }
            }
        })
        .map_err(|e| e.to_string())?;
    Ok(gebunden)
}

/// Eine angenommene Verbindung mit allem, was ihre beiden Faeden brauchen
struct Paar {
    v: Arc<Verbindung>,
    schluessel: SocketAddr,
    aussen: TcpStream,
    innen: TcpStream,
    aussen_b: TcpStream,
    innen_b: TcpStream,
    sitzung: Option<Arc<Mutex<ServerConnection>>>,
}

/// Verbindung zum HTTP-Server aufbauen und in die Tabelle eintragen.
fn vorbereiten(
    aussen: TcpStream,
    remote: SocketAddr,
    tls: Option<&Arc<rustls::ServerConfig>>,
    innen_ziel: SocketAddr,
    stelle: u64,
    g: Arc<Grenzen>,
) -> Option<Paar> {
    let _ = aussen.set_nodelay(true);
    let _ = aussen.set_write_timeout(Some(g.schreib_stillstand));
    let _ = aussen.set_read_timeout(Some(LESE_TAKT));
    let innen = TcpStream::connect_timeout(&innen_ziel, Duration::from_secs(5)).ok()?;
    let _ = innen.set_nodelay(true);
    let _ = innen.set_write_timeout(Some(g.schreib_stillstand));
    let schluessel = innen.local_addr().ok()?;
    let aussen_zu = aussen.try_clone().ok()?;
    let innen_zu = innen.try_clone().ok()?;
    let aussen_b = aussen.try_clone().ok()?;
    let innen_b = innen.try_clone().ok()?;
    let sitzung = match tls {
        Some(k) => Some(Arc::new(Mutex::new(ServerConnection::new(k.clone()).ok()?))),
        None => None,
    };
    let jetzt = Instant::now();
    let v = Arc::new(Verbindung {
        remote,
        sicher: sitzung.is_some(),
        stelle,
        aussen: aussen_zu,
        innen: innen_zu,
        g,
        z: Mutex::new(Zustand {
            phase: if sitzung.is_some() {
                Phase::Handshake
            } else {
                Phase::Frei
            },
            seit: jetzt,
            aktiv: jetzt,
            in_arbeit: 0,
            frist: None,
            beendet: None,
        }),
    });
    tabelle().insert(schluessel, v.clone());
    Some(Paar {
        v,
        schluessel,
        aussen,
        innen,
        aussen_b,
        innen_b,
        sitzung,
    })
}

/// Eine Verbindung bedienen: Dieser Faden reicht die Daten des Clients nach innen, ein zweiter die Antworten nach aussen.
fn bedienen(p: Paar) {
    let (v2, sitzung2, schluessel) = (p.v.clone(), p.sitzung.clone(), p.schluessel);
    let (innen_b, aussen_b) = (p.innen_b, p.aussen_b);
    let zweiter = std::thread::Builder::new()
        .name("annahme-aus".into())
        .stack_size(STAPEL)
        .spawn(move || nach_aussen(v2, schluessel, innen_b, aussen_b, sitzung2));
    if zweiter.is_err() {
        p.v.schliessen(Grund::Voll);
        tabelle().remove(&schluessel);
        return;
    }
    nach_innen(&p.v, p.aussen, p.innen, p.sitzung);
}

/// Laenge des Inhalts laut Kopf einer Anfrage (ohne die abschliessende Leerzeile). None: nicht sicher bestimmbar; die
/// Anfrage wird dann nicht gesammelt, sondern sofort durchgereicht (Inhalt in Teilstuecken, widerspruechliche oder
/// ungueltige Angaben, "Expect", fortgesetzte Kopfzeilen).
fn inhalt_laenge(kopf: &[u8]) -> Option<usize> {
    let mut laenge: Option<usize> = None;
    for (nr, zeile) in kopf.split(|b| *b == b'\n').enumerate() {
        let zeile = zeile.strip_suffix(b"\r").unwrap_or(zeile);
        if nr == 0 {
            continue; // Anfragezeile
        }
        if zeile.first().is_some_and(|b| *b == b' ' || *b == b'\t') {
            return None;
        }
        let Some(p) = zeile.iter().position(|b| *b == b':') else {
            continue;
        };
        let name = zeile[..p].to_ascii_lowercase();
        let name = name.trim_ascii();
        if name == b"transfer-encoding" || name == b"expect" {
            return None;
        }
        if name == b"content-length" {
            let wert = std::str::from_utf8(zeile[p + 1..].trim_ascii()).ok()?;
            if wert.is_empty() || wert.len() > 12 || !wert.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let n: usize = wert.parse().ok()?;
            if laenge.is_some_and(|l| l != n) {
                return None;
            }
            laenge = Some(n);
        }
    }
    Some(laenge.unwrap_or(0))
}

/// Sammelt die Daten des Clients, bis eine Anfrage vollstaendig ist.
struct Sammler {
    /// noch nicht weitergereichte Daten; beginnt immer am Anfang einer Anfrage
    puffer: Vec<u8>,
    /// Some(n): der Kopf ist vollstaendig, es fehlen noch n Bytes des Inhalts
    fehlt: Option<usize>,
    /// bis hierhin ist der Puffer schon nach dem Kopfende durchsucht
    gesucht: usize,
    /// Die laufende Anfrage wird nicht gesammelt, sondern durchgereicht
    durch: bool,
    /// bisher durchgereichte Bytes der laufenden Anfrage
    durch_bytes: u64,
    max_kopf: usize,
    max_inhalt: usize,
    max_durch: u64,
}

/// Der Kopf einer Anfrage oder eine durchgereichte Anfrage ist groesser als erlaubt.
struct ZuGross;

impl Sammler {
    fn neu(g: &Grenzen) -> Sammler {
        Sammler {
            puffer: Vec::new(),
            fehlt: None,
            gesucht: 0,
            durch: false,
            durch_bytes: 0,
            max_kopf: g.max_kopf_bytes,
            max_inhalt: g.max_inhalt_puffer,
            max_durch: g.max_anfrage_bytes,
        }
    }

    /// Eine neue Anfrage beginnt (nach einer beantworteten): wieder sammeln
    fn neue_anfrage(&mut self) {
        if self.durch {
            self.durch = false;
            self.durch_bytes = 0;
            self.fehlt = None;
            self.gesucht = 0;
            self.puffer.clear();
        }
    }

    /// Daten aufnehmen. `aus` erhaelt, was jetzt nach innen gehen soll (vollstaendige Anfragen oder durchgereichte Daten).
    fn nimm(&mut self, mut daten: &[u8], aus: &mut Vec<u8>) -> Result<(), ZuGross> {
        if self.durch {
            self.durch_bytes = self.durch_bytes.saturating_add(daten.len() as u64);
            if self.durch_bytes > self.max_durch {
                return Err(ZuGross);
            }
            aus.extend_from_slice(daten);
            return Ok(());
        }
        // Fehlt nur noch Inhalt, zuerst diesen auffuellen
        if let Some(rest) = self.fehlt {
            let n = rest.min(daten.len());
            self.puffer.extend_from_slice(&daten[..n]);
            daten = &daten[n..];
            if n < rest {
                self.fehlt = Some(rest - n);
                return Ok(());
            }
            aus.append(&mut self.puffer);
            self.fehlt = None;
            self.gesucht = 0;
        }
        self.puffer.extend_from_slice(daten);
        // Der Puffer kann mehrere Anfragen hintereinander enthalten
        loop {
            if self.puffer.is_empty() {
                return Ok(());
            }
            // Das Kopfende kann ueber die Grenze zweier Lieferungen laufen
            let ab = self.gesucht.saturating_sub(3);
            let ende = self.puffer[ab..]
                .windows(4)
                .position(|w| w == b"\r\n\r\n")
                .map(|p| ab + p + 4);
            let Some(ende) = ende else {
                self.gesucht = self.puffer.len();
                if self.puffer.len() > self.max_kopf {
                    return Err(ZuGross);
                }
                return Ok(());
            };
            if ende > self.max_kopf + 4 {
                return Err(ZuGross);
            }
            match inhalt_laenge(&self.puffer[..ende - 4]) {
                Some(n) if n <= self.max_inhalt => {
                    let da = self.puffer.len() - ende;
                    if da < n {
                        self.fehlt = Some(n - da);
                        return Ok(());
                    }
                    // Anfrage vollstaendig; was folgt, gehoert zur naechsten
                    aus.extend_from_slice(&self.puffer[..ende + n]);
                    self.puffer.drain(..ende + n);
                    self.gesucht = 0;
                }
                _ => {
                    self.durch = true;
                    self.durch_bytes = self.puffer.len() as u64;
                    aus.append(&mut self.puffer);
                    return Ok(());
                }
            }
        }
    }
}

/// Daten des Clients zum HTTP-Server. Endet mit dem Ende der Eingabe des Clients oder dem Schliessen der Verbindung.
fn nach_innen(
    v: &Verbindung,
    mut aussen: TcpStream,
    mut innen: TcpStream,
    sitzung: Option<Arc<Mutex<ServerConnection>>>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    let mut klar: Vec<u8> = Vec::new();
    let mut hilf = vec![0u8; 8 * 1024];
    let mut sammler = Sammler::neu(&v.g);
    let mut weiter: Vec<u8> = Vec::new();
    let mut sauber = false;
    loop {
        if v.ist_beendet() {
            break;
        }
        let n = match aussen.read(&mut buf) {
            Ok(0) => {
                sauber = true;
                break;
            }
            Ok(n) => n,
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) =>
            {
                continue
            }
            Err(_) => {
                v.schliessen(Grund::Ende);
                break;
            }
        };
        let mut zu = false;
        let daten: &[u8] = match &sitzung {
            None => &buf[..n],
            Some(s) => {
                klar.clear();
                match tls_eingang(s, &buf[..n], &mut klar, &mut hilf, &mut aussen) {
                    Ok((ende, bereit)) => {
                        zu = ende;
                        if bereit {
                            v.handshake_fertig();
                        }
                    }
                    Err(()) => {
                        v.schliessen(Grund::Ende);
                        break;
                    }
                }
                &klar
            }
        };
        if !daten.is_empty() {
            if v.client_daten() {
                sammler.neue_anfrage();
            }
            weiter.clear();
            if sammler.nimm(daten, &mut weiter).is_err() {
                v.schliessen(Grund::Menge);
                break;
            }
            if !weiter.is_empty() && innen.write_all(&weiter).is_err() {
                v.schliessen(Grund::Ende);
                break;
            }
        } else {
            // Handshake-Daten ohne Nutzdaten zaehlen als Aktivitaet, aber nicht als Anfrage
            v.server_bytes();
        }
        if zu {
            sauber = true;
            break;
        }
    }
    // Der Client sendet nichts mehr: dem HTTP-Server das Ende der Eingabe zeigen. Eine laufende Antwort geht noch hinaus.
    // Eine nur angefangene Anfrage geht dabei nicht mehr nach innen.
    if sauber && !v.ist_beendet() {
        let _ = innen.shutdown(Shutdown::Write);
    }
}

/// Antworten des HTTP-Servers zum Client. Endet erst, wenn der HTTP-Server die Verbindung freigegeben hat; so lange bleibt
/// der Eintrag in der Tabelle (und damit die Zuordnung der Adresse) bestehen.
fn nach_aussen(
    v: Arc<Verbindung>,
    schluessel: SocketAddr,
    mut innen: TcpStream,
    mut aussen: TcpStream,
    sitzung: Option<Arc<Mutex<ServerConnection>>>,
) {
    let mut buf = vec![0u8; 16 * 1024];
    loop {
        match innen.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if v.ist_beendet() {
                    continue; // verwerfen, damit kein Arbeitsfaden beim Senden haengen bleibt
                }
                v.server_bytes();
                let r = match &sitzung {
                    None => aussen.write_all(&buf[..n]),
                    Some(s) => tls_senden(s, &buf[..n], &mut aussen),
                };
                if r.is_err() {
                    v.schliessen(Grund::Ende);
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                let lange = v.sperre().beendet.is_some_and(|b| b.elapsed() > NACHLAUF);
                if lange {
                    break;
                }
            }
            Err(_) => break,
        }
    }
    if let Some(s) = &sitzung {
        if !v.ist_beendet() {
            let mut c = s.lock().unwrap_or_else(|e| e.into_inner());
            c.send_close_notify();
            let _ = tls_ausgang_leeren(&mut c, &mut aussen);
        }
    }
    v.schliessen(Grund::Ende);
    tabelle().remove(&schluessel);
}

/// Verschluesselte Daten des Clients verarbeiten. `klar` erhaelt die entschluesselten Nutzdaten.
/// Ergebnis: (der Client hat die Verbindung sauber beendet, der Handshake ist abgeschlossen)
fn tls_eingang(
    sitzung: &Mutex<ServerConnection>,
    mut roh: &[u8],
    klar: &mut Vec<u8>,
    hilf: &mut [u8],
    aussen: &mut TcpStream,
) -> Result<(bool, bool), ()> {
    let mut c = sitzung.lock().unwrap_or_else(|e| e.into_inner());
    let mut zu = false;
    while !roh.is_empty() && !zu {
        match c.read_tls(&mut roh) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => return Err(()),
        }
        if c.process_new_packets().is_err() {
            // Den Alarm noch an den Client senden, dann abbrechen
            let _ = tls_ausgang_leeren(&mut c, aussen);
            return Err(());
        }
        loop {
            match c.reader().read(hilf) {
                Ok(0) => {
                    zu = true;
                    break;
                }
                Ok(m) => klar.extend_from_slice(&hilf[..m]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(_) => return Err(()),
            }
        }
    }
    tls_ausgang_leeren(&mut c, aussen).map_err(|_| ())?;
    Ok((zu, !c.is_handshaking()))
}

fn tls_ausgang_leeren(c: &mut ServerConnection, aussen: &mut TcpStream) -> std::io::Result<()> {
    while c.wants_write() {
        c.write_tls(aussen)?;
    }
    Ok(())
}

/// Nutzdaten verschluesselt an den Client senden.
fn tls_senden(
    sitzung: &Mutex<ServerConnection>,
    mut daten: &[u8],
    aussen: &mut TcpStream,
) -> std::io::Result<()> {
    let mut c = sitzung.lock().unwrap_or_else(|e| e.into_inner());
    while !daten.is_empty() {
        let m = c.writer().write(daten)?;
        daten = &daten[m..];
        let wartet = c.wants_write();
        tls_ausgang_leeren(&mut c, aussen)?;
        if m == 0 && !wartet {
            return Err(std::io::Error::new(
                ErrorKind::WriteZero,
                "TLS nimmt keine Daten an",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::mpsc;

    fn kurz() -> Grenzen {
        Grenzen {
            max_gesamt: 50,
            max_je_adresse: 50,
            handshake: Duration::from_millis(400),
            kopf: Duration::from_millis(400),
            leerlauf: Duration::from_millis(600),
            max_arbeit: Duration::from_secs(20),
            max_anfrage_bytes: 200_000,
            max_kopf_bytes: 8 * 1024,
            max_inhalt_puffer: 64 * 1024,
            schreib_stillstand: Duration::from_secs(5),
        }
    }

    /// Innerer Testserver. Jede Verbindung wird `f` uebergeben (mit der Gegenstelle, wie sie der HTTP-Server meldet).
    fn innen_server<F>(f: F) -> SocketAddr
    where
        F: Fn(TcpStream, SocketAddr) + Send + Sync + 'static,
    {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let adr = l.local_addr().unwrap();
        let f = Arc::new(f);
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let peer = s.peer_addr().unwrap();
                let f = f.clone();
                std::thread::spawn(move || f(s, peer));
            }
        });
        adr
    }

    /// Kopf einer Anfrage lesen (bis zur Leerzeile). None am Ende der Verbindung.
    fn lies_kopf(s: &mut TcpStream) -> Option<String> {
        let mut t = Vec::new();
        let mut b = [0u8; 1];
        loop {
            match s.read(&mut b) {
                Ok(1) => {
                    t.push(b[0]);
                    if t.ends_with(b"\r\n\r\n") {
                        return Some(String::from_utf8_lossy(&t).into_owned());
                    }
                }
                _ => return None,
            }
        }
    }

    fn laenge_aus(kopf: &str) -> usize {
        kopf.lines()
            .find_map(|z| {
                z.to_lowercase()
                    .strip_prefix("content-length:")
                    .map(|w| w.trim().parse().unwrap())
            })
            .unwrap_or(0)
    }

    /// Wie ein HTTP-Server im Kleinen: Anfrage lesen, uebernehmen, mit Herkunft und Anfragezeile antworten, freigeben.
    fn echo(mut s: TcpStream, peer: SocketAddr) {
        while let Some(kopf) = lies_kopf(&mut s) {
            let mut inhalt = vec![0u8; laenge_aus(&kopf)];
            if s.read_exact(&mut inhalt).is_err() {
                break;
            }
            let v = fuer_anfrage(Some(&peer));
            let laufend = v.as_ref().map(|v| v.anfrage_beginnt().unwrap());
            let herkunft = v
                .as_ref()
                .map(|v| format!("{} {}", v.remote, v.sicher))
                .unwrap_or_else(|| "unbekannt".into());
            let antwort = format!(
                "{} | {} | {}\n",
                herkunft,
                kopf.lines().next().unwrap_or(""),
                inhalt.len()
            );
            let _ = s.write_all(antwort.as_bytes());
            drop(laufend);
        }
    }

    fn lies_zeile(s: &mut TcpStream) -> String {
        let mut t = Vec::new();
        let mut b = [0u8; 1];
        while let Ok(1) = s.read(&mut b) {
            t.push(b[0]);
            if b[0] == b'\n' {
                break;
            }
        }
        String::from_utf8_lossy(&t).into_owned()
    }

    /// Wartet auf das Ende der Verbindung (Lesen liefert 0 oder einen Fehler). true, wenn es in der Zeit kam.
    fn endet(s: &mut TcpStream, in_ms: u64) -> bool {
        s.set_read_timeout(Some(Duration::from_millis(in_ms)))
            .unwrap();
        let mut b = [0u8; 64];
        loop {
            match s.read(&mut b) {
                Ok(0) => return true,
                Ok(_) => continue,
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return false
                }
                Err(_) => return true,
            }
        }
    }

    #[test]
    fn schliessen_weckt_wartendes_lesen() {
        // Das Beenden von Verbindungen nutzt, dass shutdown ein wartendes read eines anderen Fadens beendet.
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let c = TcpStream::connect(l.local_addr().unwrap()).unwrap();
        let (_s, _) = l.accept().unwrap();
        let mut leser = c.try_clone().unwrap();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut b = [0u8; 8];
            let r = leser.read(&mut b);
            let _ = tx.send(matches!(r, Ok(0) | Err(_)));
        });
        std::thread::sleep(Duration::from_millis(200));
        c.shutdown(Shutdown::Both).unwrap();
        let geweckt = rx.recv_timeout(Duration::from_secs(15));
        // Unter Linux ist das zugesichert. Auf anderen Systemen faengt es der Lesetakt der Verbindung auf (LESE_TAKT);
        // die Arbeitsfaeden werden in jedem Fall ueber das Ende der Eingabe des HTTP-Servers frei.
        if cfg!(unix) {
            assert_eq!(geweckt, Ok(true));
        } else {
            println!("shutdown weckt wartendes Lesen: {:?}", geweckt);
        }
    }

    #[test]
    fn laenge_des_inhalts() {
        assert_eq!(inhalt_laenge(b"GET / HTTP/1.1\r\nHost: x"), Some(0));
        assert_eq!(
            inhalt_laenge(b"POST /a HTTP/1.1\r\nHost: x\r\nContent-Length: 42"),
            Some(42)
        );
        assert_eq!(
            inhalt_laenge(b"POST /a HTTP/1.1\r\ncontent-LENGTH :  7 \r\nX: y"),
            Some(7)
        );
        // gleiche Angabe doppelt ist eindeutig, verschiedene nicht
        assert_eq!(
            inhalt_laenge(b"POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 5"),
            Some(5)
        );
        for unklar in [
            &b"POST / HTTP/1.1\r\nContent-Length: 5\r\nContent-Length: 6"[..],
            b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked",
            b"POST / HTTP/1.1\r\nContent-Length: 5\r\nTransfer-Encoding: chunked",
            b"POST / HTTP/1.1\r\nContent-Length: -1",
            b"POST / HTTP/1.1\r\nContent-Length: 1e3",
            b"POST / HTTP/1.1\r\nContent-Length: 99999999999999999999",
            b"POST / HTTP/1.1\r\nExpect: 100-continue\r\nContent-Length: 5",
            b"POST / HTTP/1.1\r\nX: a\r\n fortgesetzt\r\nContent-Length: 5",
        ] {
            assert_eq!(
                inhalt_laenge(unklar),
                None,
                "{}",
                String::from_utf8_lossy(unklar)
            );
        }
    }

    #[test]
    fn sammler_reicht_nur_vollstaendige_anfragen_weiter() {
        let g = kurz();
        let mut s = Sammler::neu(&g);
        let mut aus = Vec::new();
        // Kopf in Stuecken, Kopfende ueber die Grenze zweier Lieferungen
        for teil in ["POST /a HTTP/1.1\r\nContent-Le", "ngth: 5\r\n\r", "\nab"] {
            assert!(s.nimm(teil.as_bytes(), &mut aus).is_ok());
            assert!(
                aus.is_empty(),
                "zu frueh: {:?}",
                String::from_utf8_lossy(&aus)
            );
        }
        // Rest des Inhalts und gleich die naechste Anfrage dahinter (ohne Inhalt) samt Anfang einer dritten
        assert!(s
            .nimm(b"cdeGET /b HTTP/1.1\r\n\r\nGET /c", &mut aus)
            .is_ok());
        assert_eq!(
            String::from_utf8_lossy(&aus),
            "POST /a HTTP/1.1\r\nContent-Length: 5\r\n\r\nabcdeGET /b HTTP/1.1\r\n\r\n"
        );
        aus.clear();
        assert!(s.nimm(b" HTTP/1.1\r\n\r\n", &mut aus).is_ok());
        assert_eq!(String::from_utf8_lossy(&aus), "GET /c HTTP/1.1\r\n\r\n");

        // Inhalt in Teilstuecken: sofort durchreichen, bis die naechste Anfrage beginnt
        let mut s = Sammler::neu(&g);
        let mut aus = Vec::new();
        assert!(s
            .nimm(
                b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nab",
                &mut aus
            )
            .is_ok());
        assert!(aus.ends_with(b"5\r\nab"));
        aus.clear();
        assert!(s.nimm(b"cde\r\n0\r\n\r\n", &mut aus).is_ok());
        assert_eq!(aus, b"cde\r\n0\r\n\r\n");
        s.neue_anfrage();
        aus.clear();
        assert!(s.nimm(b"GET /x HTTP/1.1\r\n", &mut aus).is_ok());
        assert!(aus.is_empty());

        // Sehr langer Inhalt wird nicht gesammelt, sondern durchgereicht (die Anwendung lehnt ihn ab)
        let mut s = Sammler::neu(&g);
        let mut aus = Vec::new();
        assert!(s
            .nimm(
                b"POST / HTTP/1.1\r\nContent-Length: 9999999\r\n\r\nxy",
                &mut aus
            )
            .is_ok());
        assert!(aus.ends_with(b"\r\n\r\nxy"));

        // Kopf ohne Ende: abgelehnt, sobald er die Grenze ueberschreitet
        let mut s = Sammler::neu(&g);
        let mut aus = Vec::new();
        let mut abgelehnt = false;
        for _ in 0..100 {
            if s.nimm(&[b'a'; 1000], &mut aus).is_err() {
                abgelehnt = true;
                break;
            }
        }
        assert!(abgelehnt && aus.is_empty());
    }

    #[test]
    fn klartext_mit_herkunft() {
        let innen = innen_server(echo);
        let adr = starten("127.0.0.1:0", None, innen, kurz()).unwrap();
        let mut c = TcpStream::connect(adr).unwrap();
        let ich = c.local_addr().unwrap();
        c.write_all(b"GET /hallo HTTP/1.1\r\nHost: x\r\n\r\n")
            .unwrap();
        assert_eq!(
            lies_zeile(&mut c),
            format!("{} false | GET /hallo HTTP/1.1 | 0\n", ich)
        );
        // zweite Anfrage auf derselben Verbindung, mit Inhalt
        c.write_all(b"POST /nochmal HTTP/1.1\r\nContent-Length: 3\r\n\r\nabc")
            .unwrap();
        assert_eq!(
            lies_zeile(&mut c),
            format!("{} false | POST /nochmal HTTP/1.1 | 3\n", ich)
        );
    }

    #[test]
    fn direkter_zugriff_ist_unbekannt() {
        let innen = innen_server(echo);
        let mut c = TcpStream::connect(innen).unwrap();
        c.write_all(b"GET /x HTTP/1.1\r\n\r\n").unwrap();
        assert_eq!(lies_zeile(&mut c), "unbekannt | GET /x HTTP/1.1 | 0\n");
    }

    #[test]
    fn unvollstaendige_anfragen_erreichen_den_server_nicht() {
        static BYTES: AtomicUsize = AtomicUsize::new(0);
        let innen = innen_server(|mut s, _| {
            let mut b = [0u8; 4096];
            while let Ok(n) = s.read(&mut b) {
                if n == 0 {
                    break;
                }
                BYTES.fetch_add(n, Ordering::SeqCst);
            }
        });
        let adr = starten("127.0.0.1:0", None, innen, kurz()).unwrap();

        // ruhende Verbindung
        let mut c = TcpStream::connect(adr).unwrap();
        assert!(endet(&mut c, 3000), "Leerlauf");

        // angefangener Kopf: tropfende Bytes halten die Verbindung nicht am Leben
        let mut c = TcpStream::connect(adr).unwrap();
        let mut tropf = c.try_clone().unwrap();
        std::thread::spawn(move || {
            let _ = tropf.write_all(b"GET / HTTP/1.1\r\nX-A: ");
            for _ in 0..40 {
                if tropf.write_all(b"x").is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        });
        let start = Instant::now();
        assert!(endet(&mut c, 3000), "Kopffrist");
        assert!(start.elapsed() < Duration::from_millis(2500));

        // vollstaendiger Kopf, aber der angekuendigte Inhalt kommt nicht
        let mut c = TcpStream::connect(adr).unwrap();
        c.write_all(b"POST / HTTP/1.1\r\nContent-Length: 100\r\n\r\nnur zehn..")
            .unwrap();
        let start = Instant::now();
        assert!(endet(&mut c, 3000), "Inhalt");
        assert!(start.elapsed() < Duration::from_millis(2500));

        // Kopf ohne Ende, groesser als erlaubt
        let mut c = TcpStream::connect(adr).unwrap();
        let block = vec![b'a'; 4000];
        for _ in 0..20 {
            if c.write_all(&block).is_err() {
                break;
            }
        }
        assert!(endet(&mut c, 3000), "Kopfgroesse");

        assert_eq!(BYTES.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn inhalt_kommt_in_einem_stueck_an() {
        // Der Client sendet den Inhalt in zwei Teilen mit Pause. Innen kommt die Anfrage erst danach an, dann vollstaendig.
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let innen = innen_server(move |mut s, _| {
            let mut b = [0u8; 1];
            if s.read_exact(&mut b).is_ok() {
                let erstes = Instant::now();
                let _ = lies_kopf(&mut s);
                let mut inhalt = [0u8; 10];
                s.set_read_timeout(Some(Duration::from_millis(200)))
                    .unwrap();
                let ganz = s.read_exact(&mut inhalt).is_ok();
                let _ = tx.lock().unwrap().send((erstes, ganz));
            }
        });
        let adr = starten("127.0.0.1:0", None, innen, kurz()).unwrap();
        let mut c = TcpStream::connect(adr).unwrap();
        c.write_all(b"POST / HTTP/1.1\r\nContent-Length: 10\r\n\r\n01234")
            .unwrap();
        std::thread::sleep(Duration::from_millis(250));
        let zweiter_teil = Instant::now();
        c.write_all(b"56789").unwrap();
        let (erstes, ganz) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(ganz);
        assert!(erstes >= zweiter_teil);
    }

    #[test]
    fn hoechstmenge_je_anfrage() {
        // Durchgereichter Inhalt (in Teilstuecken) ohne Ende: die Hoechstmenge je Anfrage beendet die Verbindung
        let innen = innen_server(|mut s, peer| {
            let _ = lies_kopf(&mut s);
            let _laufend = fuer_anfrage(Some(&peer)).and_then(|v| v.anfrage_beginnt());
            let mut b = [0u8; 4096];
            while let Ok(n) = s.read(&mut b) {
                if n == 0 {
                    break;
                }
            }
        });
        let adr = starten("127.0.0.1:0", None, innen, kurz()).unwrap();
        let mut c = TcpStream::connect(adr).unwrap();
        c.write_all(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n")
            .unwrap();
        let block = vec![b'a'; 50_000];
        let mut gesendet = 0usize;
        for _ in 0..40 {
            if c.write_all(&block).is_err() {
                break;
            }
            gesendet += block.len();
        }
        assert!(endet(&mut c, 3000));
        assert!(gesendet <= 2_000_000);
    }

    /// Zustand einer Verbindung als Text (fuer Meldungen fehlgeschlagener Tests)
    fn zustand_text(v: &Verbindung) -> String {
        let z = v.sperre();
        format!(
            "Phase {:?} seit {:?}, in Arbeit {}, Frist {}, beendet {}",
            z.phase,
            z.seit.elapsed(),
            z.in_arbeit,
            match z.frist {
                Some(f) if f > Instant::now() => format!("in {:?}", f - Instant::now()),
                Some(f) => format!("seit {:?} abgelaufen", Instant::now() - f),
                None => "keine".to_string(),
            },
            match z.beendet {
                Some(b) => format!("vor {:?}", b.elapsed()),
                None => "nein".to_string(),
            }
        )
    }

    #[test]
    fn frist_der_anwendung_beendet_wartendes_lesen() {
        // Der "Arbeitsfaden" wartet auf Inhalt, der nie kommt (durchgereichte Anfrage). Nach der Frist sieht er das Ende.
        // Der Testserver meldet jeden Schritt (und scheitert nicht mit einem Absturz des Fadens), und der Test kennt den
        // Zustand der Verbindung: Ein Fehlschlag sagt dann, wo es haengt, statt nur "Timeout" zu melden. Die Fristen der
        // Annahme sind grosszuegig (ein ausgelasteter Windows-Rechner braucht fuer ein paar Millisekunden Arbeit auch
        // einmal mehr als eine halbe Sekunde); die Frist der Anwendung (300 ms) bleibt kurz, sie ist der Gegenstand.
        let (tx, rx) = mpsc::channel::<Result<(bool, Duration), String>>();
        let tx = Mutex::new(tx);
        let verbindung: Arc<Mutex<Option<Arc<Verbindung>>>> = Arc::new(Mutex::new(None));
        let verbindung_innen = verbindung.clone();
        let innen = innen_server(move |mut s, peer| {
            let melden = |r: Result<(bool, Duration), String>| {
                let _ = tx.lock().unwrap().send(r);
            };
            if lies_kopf(&mut s).is_none() {
                return melden(Err("der Kopf der Anfrage kam nicht an".into()));
            }
            let Some(v) = fuer_anfrage(Some(&peer)) else {
                return melden(Err(
                    "die Annahme kennt die Verbindung nicht (mehr) oder hat sie schon geschlossen"
                        .into(),
                ));
            };
            *verbindung_innen.lock().unwrap() = Some(v.clone());
            let Some(laufend) = v.anfrage_beginnt() else {
                return melden(Err("die Annahme hat die Anfrage nicht uebergeben".into()));
            };
            laufend.frist(Some(Duration::from_millis(300)));
            let start = Instant::now();
            let mut b = [0u8; 1];
            let r = s.read(&mut b);
            melden(Ok((matches!(r, Ok(0) | Err(_)), start.elapsed())));
        });
        let grenzen = Grenzen {
            handshake: Duration::from_secs(10),
            kopf: Duration::from_secs(10),
            leerlauf: Duration::from_secs(10),
            ..kurz()
        };
        let adr = starten("127.0.0.1:0", None, innen, grenzen).unwrap();
        let mut c = TcpStream::connect(adr).unwrap();
        c.write_all(b"POST / HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n")
            .unwrap();
        let zustand = || match verbindung.lock().unwrap().as_ref() {
            Some(v) => zustand_text(v),
            None => "dem Testserver nicht bekannt (die Anfrage kam dort nie an)".into(),
        };
        let gemeldet = match rx.recv_timeout(Duration::from_secs(15)) {
            Ok(r) => r,
            Err(e) => panic!(
                "der Testserver hat sich nicht gemeldet ({:?}); Verbindung: {}",
                e,
                zustand()
            ),
        };
        let (ende, dauer) = gemeldet.unwrap_or_else(|m| panic!("{}; Verbindung: {}", m, zustand()));
        assert!(
            ende,
            "das wartende Lesen endete mit Daten; Verbindung: {}",
            zustand()
        );
        assert!(
            dauer < Duration::from_secs(5),
            "das wartende Lesen endete erst nach {:?}; Verbindung: {}",
            dauer,
            zustand()
        );
        assert!(
            endet(&mut c, 5000),
            "der Client sieht kein Ende der Verbindung; Verbindung: {}",
            zustand()
        );
    }

    #[test]
    fn frist_gibt_haengendes_senden_frei() {
        // Der Client holt die Antwort nicht ab. Der "Arbeitsfaden" kommt trotzdem zum Ende.
        let (tx, rx) = mpsc::channel();
        let tx = Mutex::new(tx);
        let innen = innen_server(move |mut s, peer| {
            let _ = lies_kopf(&mut s);
            let v = fuer_anfrage(Some(&peer)).unwrap();
            let laufend = v.anfrage_beginnt().unwrap();
            laufend.frist(Some(Duration::from_millis(400)));
            let gross = vec![b'z'; 64 * 1024];
            let start = Instant::now();
            for _ in 0..1024 {
                if s.write_all(&gross).is_err() {
                    break;
                }
                if start.elapsed() > Duration::from_secs(10) {
                    break;
                }
            }
            drop(laufend);
            let _ = tx.lock().unwrap().send(start.elapsed());
        });
        let adr = starten("127.0.0.1:0", None, innen, kurz()).unwrap();
        let mut c = TcpStream::connect(adr).unwrap();
        c.write_all(b"GET /gross HTTP/1.1\r\n\r\n").unwrap();
        // nichts lesen
        let dauer = rx.recv_timeout(Duration::from_secs(15)).unwrap();
        assert!(dauer < Duration::from_secs(8), "{:?}", dauer);
        drop(c);
    }

    #[test]
    fn grenze_je_adresse() {
        let innen = innen_server(echo);
        let mut g = kurz();
        g.max_je_adresse = 2;
        g.leerlauf = Duration::from_secs(30);
        let adr = starten("127.0.0.1:0", None, innen, g).unwrap();
        let frage = |c: &mut TcpStream, pfad: &str| -> String {
            c.write_all(format!("GET /{} HTTP/1.1\r\n\r\n", pfad).as_bytes())
                .unwrap();
            lies_zeile(c)
        };
        let mut a = TcpStream::connect(adr).unwrap();
        assert!(frage(&mut a, "a").contains("| GET /a "));
        std::thread::sleep(Duration::from_millis(50));
        let mut b = TcpStream::connect(adr).unwrap();
        assert!(frage(&mut b, "b").contains("| GET /b "));
        // Die dritte Verbindung verdraengt die am laengsten ruhende (a)
        let mut c = TcpStream::connect(adr).unwrap();
        assert!(frage(&mut c, "c").contains("| GET /c "));
        assert!(endet(&mut a, 2000));
        assert!(frage(&mut b, "b2").contains("| GET /b2 "));
    }

    #[test]
    fn stapeln_von_anfragen_schliesst_die_verbindung() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let innen = l.local_addr().unwrap();
        let adr = starten("127.0.0.1:0", None, innen, kurz()).unwrap();
        let mut c = TcpStream::connect(adr).unwrap();
        let (_s, peer) = l.accept().unwrap();
        // Die Annahme traegt die Verbindung ein, bevor sie Daten nach innen reicht; hier kommen keine Daten, also kurz warten
        let ab = Instant::now();
        let v = loop {
            if let Some(v) = fuer_anfrage(Some(&peer)) {
                break v;
            }
            assert!(ab.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        };
        let erste = v.anfrage_beginnt();
        let zweite = v.anfrage_beginnt();
        assert!(erste.is_some() && zweite.is_some());
        assert!(v.anfrage_beginnt().is_none());
        assert!(v.ist_beendet());
        assert!(fuer_anfrage(Some(&peer)).is_none());
        assert!(endet(&mut c, 2000));
    }

    // ---------------- TLS ----------------

    #[derive(Debug)]
    struct Jedes(Arc<rustls::crypto::CryptoProvider>);

    impl rustls::client::danger::ServerCertVerifier for Jedes {
        fn verify_server_cert(
            &self,
            _e: &rustls::pki_types::CertificateDer<'_>,
            _i: &[rustls::pki_types::CertificateDer<'_>],
            _n: &rustls::pki_types::ServerName<'_>,
            _o: &[u8],
            _now: rustls::pki_types::UnixTime,
        ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
            Ok(rustls::client::danger::ServerCertVerified::assertion())
        }
        fn verify_tls12_signature(
            &self,
            m: &[u8],
            c: &rustls::pki_types::CertificateDer<'_>,
            d: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls12_signature(
                m,
                c,
                d,
                &self.0.signature_verification_algorithms,
            )
        }
        fn verify_tls13_signature(
            &self,
            m: &[u8],
            c: &rustls::pki_types::CertificateDer<'_>,
            d: &rustls::DigitallySignedStruct,
        ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
            rustls::crypto::verify_tls13_signature(
                m,
                c,
                d,
                &self.0.signature_verification_algorithms,
            )
        }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
            self.0.signature_verification_algorithms.supported_schemes()
        }
    }

    fn tls_server() -> Arc<rustls::ServerConfig> {
        let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
        let kette = vec![rustls::pki_types::CertificateDer::from(
            ck.cert.der().to_vec(),
        )];
        let key = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(ck.signing_key.serialize_der()),
        );
        Arc::new(
            rustls::ServerConfig::builder_with_provider(crate::db::crypto_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(kette, key)
                .unwrap(),
        )
    }

    fn tls_client(adr: SocketAddr) -> rustls::StreamOwned<rustls::ClientConnection, TcpStream> {
        let prov = crate::db::crypto_provider();
        let cfg = rustls::ClientConfig::builder_with_provider(prov.clone())
            .with_safe_default_protocol_versions()
            .unwrap()
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Jedes(prov)))
            .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
        let c = rustls::ClientConnection::new(Arc::new(cfg), name).unwrap();
        let s = TcpStream::connect(adr).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        rustls::StreamOwned::new(c, s)
    }

    /// Innen: Anfrage mit Inhalt lesen, den Inhalt achtmal zurueckgeben (deutlich mehr als die Puffer fassen)
    fn achtfach(mut s: TcpStream, peer: SocketAddr) {
        let Some(kopf) = lies_kopf(&mut s) else {
            return;
        };
        let v = fuer_anfrage(Some(&peer)).unwrap();
        assert!(v.sicher);
        let laufend = v.anfrage_beginnt().unwrap();
        let mut daten = vec![0u8; laenge_aus(&kopf)];
        s.read_exact(&mut daten).unwrap();
        for _ in 0..8 {
            s.write_all(&daten).unwrap();
        }
        drop(laufend);
    }

    #[test]
    fn tls_durchreichen_auch_grosse_mengen() {
        let n = 150_000usize;
        let daten: Vec<u8> = (0..n).map(|i| (i % 251) as u8).collect();
        // einmal gesammelt (Inhalt passt in den Puffer), einmal durchgereicht (Inhalt groesser als der Puffer)
        for puffer in [400_000usize, 10_000] {
            let mut g = kurz();
            g.max_anfrage_bytes = 2_000_000;
            g.max_inhalt_puffer = puffer;
            g.kopf = Duration::from_secs(10);
            g.leerlauf = Duration::from_secs(20);
            let adr =
                starten("127.0.0.1:0", Some(tls_server()), innen_server(achtfach), g).unwrap();
            let mut c = tls_client(adr);
            c.write_all(format!("POST / HTTP/1.1\r\nContent-Length: {}\r\n\r\n", n).as_bytes())
                .unwrap();
            c.write_all(&daten).unwrap();
            c.flush().unwrap();
            let mut zurueck = vec![0u8; n * 8];
            c.read_exact(&mut zurueck).unwrap();
            for teil in zurueck.chunks(n) {
                assert!(teil == &daten[..]);
            }
        }
    }

    #[test]
    fn tls_handshake_frist_und_klartext_am_tls_port() {
        let innen = innen_server(echo);
        let adr = starten("127.0.0.1:0", Some(tls_server()), innen, kurz()).unwrap();
        // Verbindung ohne Handshake
        let mut c = TcpStream::connect(adr).unwrap();
        assert!(endet(&mut c, 3000));
        // Klartext statt TLS: wird abgewiesen, nichts erreicht den HTTP-Server
        let mut c = TcpStream::connect(adr).unwrap();
        c.write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let mut alles = Vec::new();
        let _ = c.read_to_end(&mut alles);
        assert!(!String::from_utf8_lossy(&alles).contains("|"));
        // und mit TLS geht es
        let mut c = tls_client(adr);
        c.write_all(b"GET /sicher HTTP/1.1\r\n\r\n").unwrap();
        let mut b = [0u8; 256];
        let n = c.read(&mut b).unwrap();
        assert!(String::from_utf8_lossy(&b[..n]).contains("true | GET /sicher HTTP/1.1 | 0"));
    }
}
