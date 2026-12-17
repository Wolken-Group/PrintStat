//! Zeitmessung je Anfrage: Wie viel der Antwortzeit geht an die Datenbank, an den Zwischenspeicher und an einzelne Schritte?
//! Der Server schreibt eine Anfrage ab `LANGSAM_MS` mit ihren langsamsten Teilen ins Protokoll. Gemessen wird nur auf dem Faden,
//! der die Anfrage bearbeitet (Verbindung und Transaktion der Datenbank gehoeren ebenfalls zu diesem Faden); ausserhalb einer
//! Anfrage (Hintergrundarbeit) tun alle Aufrufe nichts.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use crate::util::log;

/// Ab dieser Dauer (Millisekunden) steht eine Anfrage mit ihren langsamsten Teilen im Protokoll.
pub const LANGSAM_MS: u128 = 1000;
/// Ab dieser Dauer (Millisekunden) ist der Eintrag eine Warnung, darunter eine Information.
const WARNUNG_MS: u128 = 10_000;
/// Hoechstens so viele Teile merkt sich eine Anfrage (Schutz vor Schleifen mit vielen kleinen Abfragen).
const MAX_TEILE: usize = 200;
/// So viele der langsamsten Teile stehen im Protokoll, kuerzere als `MIN_TEIL_MS` nicht.
const ZEIGE_TEILE: usize = 6;
const MIN_TEIL_MS: u128 = 50;

#[derive(Default)]
struct Messung {
    sql_anzahl: u32,
    sql_ms: u128,
    treffer: u32,
    fehlgriffe: u32,
    teile: Vec<(String, u128)>,
}

thread_local! {
    static AKTIV: RefCell<Option<Messung>> = const { RefCell::new(None) };
}

// Der Zugriff haelt die Ausleihe nie waehrend fremder Code laeuft: gemessene Funktionen laufen immer ausserhalb von `mit`.
fn mit<F: FnOnce(&mut Messung)>(f: F) {
    AKTIV.with(|a| {
        if let Some(m) = a.borrow_mut().as_mut() {
            f(m)
        }
    });
}

fn teil(m: &mut Messung, name: String, ms: u128) {
    if m.teile.len() < MAX_TEILE {
        m.teile.push((name, ms));
    }
}

/// Beginnt die Messung einer Anfrage auf diesem Faden.
pub fn beginne() {
    AKTIV.with(|a| *a.borrow_mut() = Some(Messung::default()));
}

/// Fuehrt `f` aus und merkt sich die Dauer unter `name`.
pub fn schritt<T>(name: &str, f: impl FnOnce() -> T) -> T {
    let t = Instant::now();
    let r = f();
    let ms = t.elapsed().as_millis();
    mit(|m| teil(m, name.to_string(), ms));
    r
}

/// Eine Datenbankabfrage hat `d` gedauert (inklusive Umwandlung der Zeilen).
pub fn sql(text: &str, d: Duration) {
    let ms = d.as_millis();
    mit(|m| {
        m.sql_anzahl += 1;
        m.sql_ms += ms;
        teil(m, format!("SQL \"{}\"", kurz(text, 90)), ms);
    });
}

/// Treffer oder Fehlgriff im Zwischenspeicher.
pub fn zwischenspeicher(treffer: bool) {
    mit(|m| {
        if treffer {
            m.treffer += 1
        } else {
            m.fehlgriffe += 1
        }
    });
}

/// Schluessel des Zwischenspeichers ohne Parameter ("verbrauch|2026-12-01|..." -> "verbrauch").
pub fn schluessel_name(schluessel: &str) -> &str {
    schluessel.split('|').next().unwrap_or(schluessel)
}

/// Text auf eine Zeile bringen und kuerzen.
fn kurz(text: &str, max: usize) -> String {
    let t = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.chars().count() > max {
        t.chars().take(max).collect::<String>() + "..."
    } else {
        t
    }
}

fn bericht(m: &mut Messung, kopf: &str, ms: u128) -> String {
    m.teile.sort_by(|a, b| b.1.cmp(&a.1));
    let langsam: Vec<String> = m
        .teile
        .iter()
        .filter(|t| t.1 >= MIN_TEIL_MS)
        .take(ZEIGE_TEILE)
        .map(|t| format!("{} {} ms", t.0, t.1))
        .collect();
    format!(
        "Langsame Anfrage {} ({} ms): Datenbank {} ms (Abfragen: {}), Zwischenspeicher: {} Treffer, {} Fehlgriffe.{}",
        kopf,
        ms,
        m.sql_ms,
        m.sql_anzahl,
        m.treffer,
        m.fehlgriffe,
        if langsam.is_empty() {
            String::new()
        } else {
            format!(" Langsamste Teile: {}.", langsam.join("; "))
        }
    )
}

/// Beendet die Messung. Dauerte eine Anfrage an `/api/...` mindestens `LANGSAM_MS`, kommt sie ins Protokoll.
/// `kopf` ist z. B. "GET /api/uebersicht (von 2026-11-15, bis 2026-12-14)".
pub fn beende(kopf: &str, api: bool, start: Instant) {
    let m = AKTIV.with(|a| a.borrow_mut().take());
    let ms = start.elapsed().as_millis();
    let Some(mut m) = m else { return };
    if !api || ms < LANGSAM_MS {
        return;
    }
    let text = bericht(&mut m, kopf, ms);
    if ms >= WARNUNG_MS {
        log::warn(&text)
    } else {
        log::info(&text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ausserhalb_einer_anfrage_geschieht_nichts() {
        AKTIV.with(|a| *a.borrow_mut() = None);
        assert_eq!(schritt("x", || 5), 5);
        sql("SELECT 1", Duration::from_millis(5));
        zwischenspeicher(true);
        assert!(AKTIV.with(|a| a.borrow().is_none()));
    }

    #[test]
    fn misst_und_sortiert() {
        beginne();
        sql(
            "SELECT  a\n FROM   t WHERE x = 1",
            Duration::from_millis(1200),
        );
        sql("SELECT 2", Duration::from_millis(10));
        zwischenspeicher(true);
        zwischenspeicher(false);
        schritt("Berechnung verbrauch", || {
            std::thread::sleep(Duration::from_millis(60))
        });
        let mut m = AKTIV.with(|a| a.borrow_mut().take()).unwrap();
        let t = bericht(&mut m, "GET /api/x", 1500);
        assert!(t.contains("(1500 ms)"), "{t}");
        assert!(t.contains("Datenbank 1210 ms (Abfragen: 2)"), "{t}");
        assert!(
            t.contains("Zwischenspeicher: 1 Treffer, 1 Fehlgriffe"),
            "{t}"
        );
        // Reihenfolge: langsamster Teil zuerst, einzeilig, kurze Teile (unter 50 ms) fehlen
        let sql_pos = t
            .find("SQL \"SELECT a FROM t WHERE x = 1\" 1200 ms")
            .expect(&t);
        let ber_pos = t.find("Berechnung verbrauch").expect(&t);
        assert!(sql_pos < ber_pos, "{t}");
        assert!(!t.contains("SELECT 2"), "{t}");
    }

    #[test]
    fn begrenzt_die_teile() {
        beginne();
        for _ in 0..(MAX_TEILE + 50) {
            schritt("klein", || ());
        }
        let n = AKTIV.with(|a| a.borrow().as_ref().unwrap().teile.len());
        assert_eq!(n, MAX_TEILE);
        AKTIV.with(|a| *a.borrow_mut() = None);
    }

    #[test]
    fn kuerzt_lange_abfragen() {
        let lang = "SELECT ".to_string() + &"x, ".repeat(100);
        let k = kurz(&lang, 20);
        assert_eq!(k.chars().count(), 23);
        assert!(k.ends_with("..."));
    }

    #[test]
    fn schluessel() {
        assert_eq!(
            schluessel_name("verbrauch|2026-12-01|2026-12-14|alle"),
            "verbrauch"
        );
        assert_eq!(schluessel_name("meta"), "meta");
    }
}
