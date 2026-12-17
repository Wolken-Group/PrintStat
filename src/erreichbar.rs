//! Erreichbarkeit der Geraete: Ping (ICMP-Echo ueber das Systemprogramm ping) und SNMP.
//!
//! Der Ping laeuft vor jeder Abfrage eines Geraets. Antwortet das Geraet nicht auf die Abfrage, kommt eine kurze SNMP-Abfrage
//! (GET sysUpTime und sysDescr) dazu: Manche Netze sperren ICMP, SNMP geht trotzdem. Ein Geraet gilt als erreichbar, wenn
//! der Ping oder SNMP antwortet. Beides ohne Antwort heisst "nicht erreichbar", Antwort auf den Ping ohne Daten aus der
//! Abfrage heisst "keine Daten" (die Abfrage selbst scheitert, z. B. wegen Community, Freigabe oder Anmeldung am Geraet).
//! Das Ergebnis steht je Geraet in stat_geraet_quelle (Spalten ping_*, snmp_ok, unerreichbar_seit; schema.sql, Teil erweiterung).

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::snmp;
use crate::util::{self, log};
use crate::{db, einst, json, prm, R, V};

/// OIDs der SNMP-Pruefung: sysUpTime.0 und sysDescr.0 (jeder SNMP-Agent kennt sie)
const OIDS: [&str; 2] = ["1.3.6.1.2.1.1.3.0", "1.3.6.1.2.1.1.1.0"];

/// Spalten fuer die Erreichbarkeit in stat_geraet_quelle vorhanden? Wird beim Start gesetzt (`spalten_einrichten`).
static SPALTEN: AtomicBool = AtomicBool::new(false);
/// Das Programm ping fehlt: nur noch SNMP pruefen, die Meldung kommt einmal.
static PING_FEHLT: AtomicBool = AtomicBool::new(false);

pub fn spalten_da() -> bool {
    SPALTEN.load(Ordering::Relaxed)
}

const SPALTEN_NAMEN: [&str; 5] = [
    "ping_zeit",
    "ping_ok",
    "ping_ms",
    "snmp_ok",
    "unerreichbar_seit",
];

fn spalten_zaehlen() -> R<i64> {
    let liste = SPALTEN_NAMEN
        .iter()
        .map(|n| format!("'{}'", n))
        .collect::<Vec<_>>()
        .join(", ");
    db::scalar_l0(&format!(
        "SELECT COUNT(*) FROM information_schema.columns WHERE table_schema = current_schema() \
         AND table_name = 'stat_geraet_quelle' AND column_name IN ({})",
        liste
    ))
}

/// Legt die Spalten der Erreichbarkeit an, falls sie fehlen (schema.sql, Teil erweiterung). Fehlen dem Datenbankbenutzer die
/// Rechte, laeuft der Server weiter und zeigt die Erreichbarkeit nicht an; im Protokoll steht, was zu tun ist.
pub fn spalten_einrichten() -> R<()> {
    let soll = SPALTEN_NAMEN.len() as i64;
    if spalten_zaehlen()? < soll {
        for a in crate::schema::erweiterung()? {
            if let Err(e) = db::exec(&a, &prm!()) {
                log::warn(&format!(
                    "Die Spalten fuer die Erreichbarkeit (Ping, SNMP) fehlen in stat_geraet_quelle und lassen sich nicht anlegen: {} -- Der Datenbankbenutzer muss die Tabelle besitzen, sonst den Teil \"erweiterung\" aus schema.sql mit einem Administratorkonto ausfuehren. Bis dahin zeigt der Server die Erreichbarkeit nicht an.",
                    e.msg
                ));
                SPALTEN.store(false, Ordering::Relaxed);
                return Ok(());
            }
        }
        if spalten_zaehlen()? >= soll {
            log::info("Spalten fuer die Erreichbarkeit der Geraete angelegt (stat_geraet_quelle).");
        }
    }
    SPALTEN.store(spalten_zaehlen()? >= soll, Ordering::Relaxed);
    Ok(())
}

// ---------------------------- Ping ----------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct PingErgebnis {
    pub ok: bool,
    /// Laufzeit in Millisekunden (bei "<1 ms" die 0)
    pub ms: Option<i64>,
    pub meldung: String,
}

/// Ziel fuer das Programm ping: ein Hostname oder eine IP-Adresse, nie etwas, das wie eine Option aussieht.
fn ziel_gueltig(ziel: &str) -> bool {
    crate::abfrage::test_ziel_name(ziel) || ziel.parse::<std::net::IpAddr>().is_ok()
}

/// Wertet die Ausgabe von ping aus. Ergebnis: None = keine Antwort des Geraets, Some(None) = Antwort ohne Laufzeit,
/// Some(Some(ms)) = Antwort nach ms. Eine Antwort erkennt man an "TTL=" (Windows, Linux) bzw. "hlim=" (IPv6 aelterer Linux);
/// "Zielhost nicht erreichbar" einer Zwischenstation hat das nicht (Windows meldet dabei trotzdem Code 0). Die Laufzeit steht
/// in jeder Sprache als "=3ms", "<1ms" oder "=0.52 ms" im Text.
pub fn ping_auswerten(text: &str) -> Option<Option<i64>> {
    let klein = text.to_lowercase();
    if !klein.contains("ttl=") && !klein.contains("hlim=") {
        return None;
    }
    let rx = util::rx(r"([=<])\s*([0-9]+(?:[.,][0-9]+)?)\s*ms");
    let ms = rx.captures(&klein).and_then(|m| {
        if &m[1] == "<" {
            return Some(0);
        }
        m[2].replace(',', ".")
            .parse::<f64>()
            .ok()
            .map(|v| v.round() as i64)
    });
    Some(ms)
}

#[cfg(windows)]
fn ping_befehl(ziel: &str, warte_ms: u64) -> Command {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(util::systemprogramm("ping.exe"));
    c.args(["-n", "1", "-w", &warte_ms.to_string(), ziel]);
    c.creation_flags(0x0800_0000);
    c
}

#[cfg(not(windows))]
fn ping_befehl(ziel: &str, warte_ms: u64) -> Command {
    let mut c = Command::new("ping");
    c.args([
        "-n",
        "-c",
        "1",
        "-W",
        &warte_ms.div_ceil(1000).max(1).to_string(),
        ziel,
    ]);
    c
}

/// Ausgang eines Programmlaufs
struct Lauf {
    /// Beendigungscode (None: abgebrochen, weil die Frist ablief)
    code: Option<i32>,
    aus: String,
    fehler: String,
}

/// Fuehrt ein Programm aus und wartet hoechstens `max`.
fn ausfuehren(mut c: Command, max: Duration) -> std::io::Result<Lauf> {
    c.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut kind = c.spawn()?;
    let start = Instant::now();
    let lesen = |kind: &mut std::process::Child| {
        let (mut a, mut e) = (Vec::new(), Vec::new());
        if let Some(mut o) = kind.stdout.take() {
            let _ = o.read_to_end(&mut a);
        }
        if let Some(mut o) = kind.stderr.take() {
            let _ = o.read_to_end(&mut e);
        }
        (
            String::from_utf8_lossy(&a).into_owned(),
            String::from_utf8_lossy(&e).into_owned(),
        )
    };
    loop {
        if let Some(st) = kind.try_wait()? {
            let (aus, fehler) = lesen(&mut kind);
            return Ok(Lauf {
                code: st.code(),
                aus,
                fehler,
            });
        }
        if start.elapsed() >= max {
            let _ = kind.kill();
            let _ = kind.wait();
            return Ok(Lauf {
                code: None,
                aus: String::new(),
                fehler: String::new(),
            });
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Meldet ping, dass es nicht pingen darf (kein Recht fuer ICMP-Sockets)? Dann hilft kein weiterer Versuch.
pub fn ping_verboten(fehlertext: &str) -> bool {
    let k = fehlertext.to_lowercase();
    [
        "not permitted",
        "permission denied",
        "lacking privilege",
        "operation not allowed",
    ]
    .iter()
    .any(|m| k.contains(m))
}

fn ping_ausfall_melden(grund: &str) {
    if !PING_FEHLT.swap(true, Ordering::Relaxed) {
        log::warn(&format!(
            "Ping ist auf diesem Rechner nicht moeglich ({}). Die Erreichbarkeit der Geraete wird nur per SNMP geprueft. Unter Linux erlaubt der Kernel ping ohne Administratorrechte nur, wenn net.ipv4.ping_group_range die Gruppe des Dienstes einschliesst (z. B. sysctl -w net.ipv4.ping_group_range=\"0 2147483647\").",
            grund
        ));
    }
}

/// Ein Ping an `ziel`. None, wenn sich nicht pingen laesst (ungueltiges Ziel oder ping fehlt bzw. darf nicht laufen).
pub fn ping(ziel: &str, warte_ms: u64) -> Option<PingErgebnis> {
    if !ziel_gueltig(ziel) || PING_FEHLT.load(Ordering::Relaxed) {
        return None;
    }
    let start = Instant::now();
    // Die Frist gilt fuer ping selbst, dazu etwas Zeit fuer die Namensaufloesung
    let frist = Duration::from_millis(warte_ms + 2500);
    let lauf = match ausfuehren(ping_befehl(ziel, warte_ms), frist) {
        Ok(l) => l,
        Err(e) => {
            // Fehlt das Programm (oder darf es nicht laufen), bleibt es dabei; ein voruebergehender Fehler zaehlt nicht
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
            ) {
                ping_ausfall_melden(&e.to_string());
            }
            return None;
        }
    };
    if ping_verboten(&lauf.fehler) || ping_verboten(&lauf.aus) {
        ping_ausfall_melden(lauf.fehler.trim());
        return None;
    }
    let gemessen = start.elapsed().as_millis() as i64;
    Some(match ping_auswerten(&lauf.aus) {
        Some(ms) => PingErgebnis {
            ok: true,
            ms: Some(ms.unwrap_or(gemessen)),
            meldung: String::new(),
        },
        None => PingErgebnis {
            ok: false,
            ms: None,
            meldung: if lauf.code.is_none() {
                "Zeitueberschreitung beim Ping".into()
            } else {
                "keine Antwort auf den Ping".into()
            },
        },
    })
}

// ---------------------------- SNMP ----------------------------

#[derive(Clone, Debug, PartialEq)]
pub struct SnmpErgebnis {
    pub ok: bool,
    pub ms: Option<i64>,
    pub meldung: String,
}

/// Fragt sysUpTime und sysDescr ab (Port 161, ein Versuch). Jede Antwort des Agenten zaehlt als erreichbar, auch ein
/// SNMP-Fehler; nur ausbleibende Antworten und eine abgewiesene Verbindung bedeuten "nicht erreichbar".
pub fn snmp_pruefen(ziel: &str, community: &str, version: &str, warte_ms: i64) -> SnmpErgebnis {
    let start = Instant::now();
    let fertig = |ok: bool, meldung: String| SnmpErgebnis {
        ok,
        ms: ok.then(|| start.elapsed().as_millis() as i64),
        meldung,
    };
    let mut sitzung = match snmp::new_session(ziel, community, version, 161, warte_ms, 0) {
        Ok(s) => s,
        Err(e) => return fertig(false, e.msg),
    };
    let oids: Vec<String> = OIDS.iter().map(|o| o.to_string()).collect();
    match snmp::get_value(&mut sitzung, &oids) {
        Ok(w) if w.is_empty() => fertig(true, "SNMP antwortet, liefert aber keine Werte".into()),
        Ok(_) => fertig(true, String::new()),
        Err(e) if e.status == "Nicht erreichbar" => fertig(false, e.msg),
        Err(e) => fertig(true, e.msg),
    }
}

// ---------------------------- Gesamtergebnis ----------------------------

/// Ergebnis der Pruefung eines Geraets. `snmp_ok`: Some(true), wenn SNMP antwortet (auch wenn die Abfrage selbst
/// gelungen ist), Some(false) ohne Antwort, None = nicht geprueft.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Pruefung {
    pub ping: Option<PingErgebnis>,
    pub snmp: Option<SnmpErgebnis>,
    pub snmp_ok: Option<bool>,
}

impl Pruefung {
    /// Some(true), wenn Ping oder SNMP antwortet; Some(false), wenn beides ausbleibt; None, wenn nichts geprueft wurde.
    pub fn erreichbar(&self) -> Option<bool> {
        let ping_ok = self.ping.as_ref().map(|p| p.ok);
        match (ping_ok, self.snmp_ok) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (None, None) => None,
            _ => Some(false),
        }
    }

    /// Kurztext fuer Meldungen und das Protokoll, z. B. "Ping 3 ms, SNMP ohne Antwort".
    pub fn text(&self) -> String {
        let mut t: Vec<String> = Vec::new();
        match &self.ping {
            Some(p) if p.ok => t.push(match p.ms {
                Some(ms) => format!("Ping {} ms", ms),
                None => "Ping ok".into(),
            }),
            Some(_) => t.push("Ping ohne Antwort".into()),
            None => {}
        }
        match self.snmp_ok {
            Some(true) => t.push("SNMP antwortet".into()),
            Some(false) => t.push("SNMP ohne Antwort".into()),
            None => {}
        }
        t.join(", ")
    }

    pub fn json(&self) -> V {
        let b = |x: Option<bool>| x.map(V::from).unwrap_or(V::Null);
        let ms = |x: Option<i64>| x.map(V::from).unwrap_or(V::Null);
        json!({
            "Erreichbar": b(self.erreichbar()),
            "PingOk": b(self.ping.as_ref().map(|p| p.ok)),
            "PingMs": ms(self.ping.as_ref().and_then(|p| p.ms)),
            "SnmpOk": b(self.snmp_ok),
            "Text": self.text()
        })
    }
}

/// Einstellungen der Pruefung (Einstellungen > Abfrage)
pub fn eingeschaltet() -> bool {
    einst::get_bool("abfrage.erreichbarkeit")
}

pub fn wartezeit_ms() -> i64 {
    einst::get_int("abfrage.erreichbarkeit_ms", 1500).clamp(200, 10_000)
}

/// Ping vor der Abfrage eines Geraets
pub fn vorab(ziel: &str, warte_ms: i64) -> Pruefung {
    Pruefung {
        ping: ping(ziel, warte_ms.max(200) as u64),
        snmp: None,
        snmp_ok: None,
    }
}

/// Nach der Abfrage: Hat sie geklappt, antwortet SNMP offensichtlich. Sonst kommt die kurze SNMP-Abfrage dazu, und das
/// Ergebnis sagt, ob das Geraet im Netz zu erreichen ist (Ping oder SNMP) oder nicht.
pub fn abschliessen(
    mut p: Pruefung,
    abfrage_gelungen: bool,
    ziel: &str,
    community: &str,
    version: &str,
    warte_ms: i64,
) -> Pruefung {
    if abfrage_gelungen {
        p.snmp_ok = Some(true);
        return p;
    }
    let s = snmp_pruefen(ziel, community, version, warte_ms);
    p.snmp_ok = Some(s.ok);
    p.snmp = Some(s);
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ping_windows_deutsch() {
        let t = "Ping wird ausgefuehrt fuer 172.17.176.6 mit 32 Bytes Daten:\r\nAntwort von 172.17.176.6: Bytes=32 Zeit=3ms TTL=62\r\n\r\nPing-Statistik fuer 172.17.176.6:\r\n    Pakete: Gesendet = 1, Empfangen = 1, Verloren = 0 (0% Verlust),";
        assert_eq!(ping_auswerten(t), Some(Some(3)));
        let schnell = "Antwort von 10.0.0.5: Bytes=32 Zeit<1ms TTL=128";
        assert_eq!(ping_auswerten(schnell), Some(Some(0)));
    }

    #[test]
    fn ping_windows_englisch_und_andere_sprachen() {
        assert_eq!(
            ping_auswerten("Reply from 10.1.1.1: bytes=32 time=12ms TTL=60"),
            Some(Some(12))
        );
        assert_eq!(
            ping_auswerten("Reponse de 10.1.1.1 : octets=32 temps=7 ms TTL=60"),
            Some(Some(7))
        );
        // Antwort ohne erkennbare Laufzeit
        assert_eq!(ping_auswerten("Antwort von 10.1.1.1: TTL=60"), Some(None));
    }

    #[test]
    fn ping_linux() {
        let t = "PING 172.17.176.6 (172.17.176.6) 56(84) bytes of data.\n64 bytes from 172.17.176.6: icmp_seq=1 ttl=62 time=0.521 ms\n\n--- 172.17.176.6 ping statistics ---\n1 packets transmitted, 1 received, 0% packet loss, time 0ms";
        assert_eq!(ping_auswerten(t), Some(Some(1)));
        let v6 = "64 bytes from fe80::1: icmp_seq=1 hlim=64 time=2.3 ms";
        assert_eq!(ping_auswerten(v6), Some(Some(2)));
    }

    #[test]
    fn ping_ohne_antwort() {
        // Windows: Zeitueberschreitung, Zwischenstation meldet "nicht erreichbar" (Code 0, aber keine Antwort des Geraets)
        assert_eq!(
            ping_auswerten(
                "Zeitueberschreitung der Anforderung.\r\nPakete: Gesendet = 1, Empfangen = 0"
            ),
            None
        );
        assert_eq!(
            ping_auswerten("Antwort von 10.0.0.1: Zielhost nicht erreichbar.\r\nPakete: Gesendet = 1, Empfangen = 1"),
            None
        );
        assert_eq!(
            ping_auswerten("Reply from 10.0.0.1: TTL expired in transit."),
            None
        );
        assert_eq!(
            ping_auswerten("From 10.0.0.1 icmp_seq=1 Destination Host Unreachable"),
            None
        );
        assert_eq!(ping_auswerten(""), None);
    }

    #[test]
    fn ping_ohne_recht() {
        assert!(ping_verboten("ping: socket: Operation not permitted"));
        assert!(ping_verboten("ping: socket: Permission denied"));
        assert!(ping_verboten("ping: lacking privilege for icmp socket"));
        assert!(!ping_verboten("ping: unknown host drucker-99"));
        assert!(!ping_verboten(""));
    }

    #[test]
    fn ziele_pruefen() {
        assert!(ziel_gueltig("172.17.176.6"));
        assert!(ziel_gueltig("drucker-01.example"));
        assert!(ziel_gueltig("fe80::1"));
        // nichts, was ping als Option oder Befehl lesen koennte
        assert!(!ziel_gueltig("-f"));
        assert!(!ziel_gueltig("-c 100 10.0.0.1"));
        assert!(!ziel_gueltig("10.0.0.1; reboot"));
        assert!(!ziel_gueltig(""));
    }

    #[test]
    fn gesamtergebnis() {
        let ok = |ms| PingErgebnis {
            ok: true,
            ms: Some(ms),
            meldung: String::new(),
        };
        let aus = PingErgebnis {
            ok: false,
            ms: None,
            meldung: "keine Antwort auf den Ping".into(),
        };
        // Nichts geprueft
        assert_eq!(Pruefung::default().erreichbar(), None);
        // Ping antwortet
        let p = Pruefung {
            ping: Some(ok(4)),
            ..Default::default()
        };
        assert_eq!(p.erreichbar(), Some(true));
        assert_eq!(p.text(), "Ping 4 ms");
        // Ping gesperrt, SNMP antwortet: erreichbar
        let p = Pruefung {
            ping: Some(aus.clone()),
            snmp: None,
            snmp_ok: Some(true),
        };
        assert_eq!(p.erreichbar(), Some(true));
        assert_eq!(p.text(), "Ping ohne Antwort, SNMP antwortet");
        // Beides ohne Antwort
        let p = Pruefung {
            ping: Some(aus.clone()),
            snmp: None,
            snmp_ok: Some(false),
        };
        assert_eq!(p.erreichbar(), Some(false));
        // Kein ping-Programm, SNMP ohne Antwort
        let p = Pruefung {
            ping: None,
            snmp: None,
            snmp_ok: Some(false),
        };
        assert_eq!(p.erreichbar(), Some(false));
        assert_eq!(p.text(), "SNMP ohne Antwort");
        // Ping ohne Antwort, SNMP nicht geprueft: weder noch bestaetigt
        let p = Pruefung {
            ping: Some(aus),
            snmp: None,
            snmp_ok: None,
        };
        assert_eq!(p.erreichbar(), Some(false));
    }

    #[test]
    fn snmp_ohne_agent() {
        // Auf dem eigenen Rechner antwortet auf Port 161 niemand: abgewiesen oder Zeitueberschreitung, nie "erreichbar"
        let s = snmp_pruefen("127.0.0.1", "public", "2c", 300);
        assert!(!s.ok, "{:?}", s);
        assert!(!s.meldung.is_empty());
    }

    #[test]
    fn ping_eigener_rechner() {
        // Ohne das Programm ping (Container) gibt es None; sonst muss eine Antwort eine Laufzeit haben
        if let Some(p) = ping("127.0.0.1", 1000) {
            assert!(!p.ok || p.ms.is_some());
        }
        assert!(ping("-f", 1000).is_none());
    }
}
