//! Hot Cache fuer die Auswertungen der Weboberflaeche.
//!
//! Bisher rechnete jeder Aufruf einer Seite (Uebersicht, Geraete, Material, Fehler, Geraetedetail) die Werte aus
//! der Datenbank, sobald der Zwischenspeicher (util::cache, Standard 120 Sekunden) abgelaufen oder durch einen Abfragelauf
//! geleert war. Der erste Benutzer nach jedem Lauf wartete also auf die Berechnung.
//!
//! Der Hot Cache haelt die fertigen Antworten (JSON) im Speicher und rechnet sie im Hintergrund neu, bevor jemand sie braucht:
//!
//! * **Grundansichten** (Standardzeitraum und die Zeitraeume der Schaltflaechen: 7, 30, 90 Tage, dieser Monat, Vormonat, dieses
//!   Jahr; je Auswertung, ohne Filter) und je Zugriffsregel (Standortfreigabe) der Standardzeitraum stehen immer bereit.
//! * **Gemerkte Ansichten:** Jede andere Ansicht (Standort- oder Geraetefilter, andere Zeitraeume, Geraetedetail, Spaltenwahl),
//!   die jemand aufruft, wird danach ebenfalls im Hintergrund aktuell gehalten, solange sie benutzt wird (20 Minuten nach dem
//!   letzten Aufruf), und nach zwei Stunden ohne Aufruf vergessen.
//! * **Neue Daten:** Nach einem Abfragelauf oder neuen Druckauftraegen (`cache::clear_daten`) und wenn ein Geraet in einen anderen
//!   Zustand wechselt (z. B. nicht mehr erreichbar) liefert der Server die bisherige Antwort weiter aus, bis die neue fertig
//!   ist (hoechstens das Dreifache des eingestellten Zwischenspeichers, mindestens 3 Minuten).
//! * **Geaenderte Einstellungen, Stammdaten oder Zuordnungen** (`cache::clear`) machen alle Antworten sofort ungueltig; wer sie
//!   in den ersten Sekunden danach aufruft, wartet auf die Berechnung (wie bisher), alle anderen nicht.
//!
//! Ein einzelner Hintergrundfaden rechnet, damit die Datenbank nicht zusaetzlich belastet wird: Er legt nach jeder Berechnung eine
//! Pause von der halben Rechenzeit ein. Gleichzeitige Aufrufe derselben Ansicht rechnen nicht doppelt, sondern warten auf das
//! Ergebnis des ersten. Mit `allgemein.cache_sekunden = 0` oder `allgemein.hotcache = 0` ist der Hot Cache aus.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, LazyLock, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::{Datelike, Duration as CDur, NaiveDate};

use crate::anmeldung;
use crate::cfg::CFG;
use crate::util::{self, cache, log, Qs};
use crate::web::Ctx;
use crate::zugriff::{self, ZugriffInfo};
use crate::{db, einst, json, statistik, statistik_daten, zeit, Err, R, V};

/// So lange wartet ein Aufruf auf die Berechnung derselben Ansicht durch einen anderen Faden.
const WARTEN: Duration = Duration::from_secs(30);
/// Eine gemerkte Ansicht (keine Grundansicht) wird im Hintergrund nur aufgefrischt, wenn sie in dieser Zeit aufgerufen wurde.
const AKTIV: Duration = Duration::from_secs(20 * 60);
/// Eine gemerkte Ansicht, die so lange nicht aufgerufen wurde, wird vergessen.
const BEHALTEN: Duration = Duration::from_secs(2 * 3600);
/// Hoechstens so viele gemerkte Ansichten (ohne Grundansichten); die am laengsten nicht aufgerufenen fallen zuerst weg.
const MAX_GEMERKT: usize = 120;
/// Obergrenze fuer den Speicher aller Antworten.
const MAX_BYTES: usize = 96 * 1024 * 1024;
/// Hoechstens so viele Zugriffsregeln (Standortfreigaben) bekommen eigene Grundansichten.
const MAX_REGELN: usize = 30;
/// Abstand der Planung (Grundansichten, Aufraeumen) und der Pruefung auf Zustandswechsel der Geraete.
const PLAN_ABSTAND: Duration = Duration::from_secs(20);

// ---------------------------- Ansichten ----------------------------

/// Eine Auswertung der Weboberflaeche.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Art {
    Uebersicht,
    Geraete,
    Material,
    Fehler,
    /// Detailseite eines Geraets
    Geraet(i64),
}

impl Art {
    fn name(&self) -> String {
        match self {
            Art::Uebersicht => "uebersicht".into(),
            Art::Geraete => "geraete".into(),
            Art::Material => "material".into(),
            Art::Fehler => "fehler".into(),
            Art::Geraet(id) => format!("geraet:{}", id),
        }
    }
    /// Hangt das Ergebnis vom Zeitraum ab? (Material zeigt nur den aktuellen Stand.)
    fn mit_zeitraum(&self) -> bool {
        !matches!(self, Art::Material)
    }
    /// Gelten die Filter Standort und Geraet? (Beim Geraetedetail steht das Geraet in der Adresse.)
    fn mit_filter(&self) -> bool {
        !matches!(self, Art::Geraet(_))
    }
}

/// Das Ergebnis der Berechnung einer Ansicht.
fn berechne(art: &Art, qs: &Qs) -> R<Option<V>> {
    match art {
        Art::Uebersicht => statistik_daten::uebersicht_daten(qs).map(Some),
        Art::Geraete => statistik_daten::geraete_liste_daten(qs).map(Some),
        Art::Material => statistik_daten::material_daten(qs).map(Some),
        Art::Fehler => statistik_daten::fehler_daten(qs).map(Some),
        Art::Geraet(id) => statistik_daten::geraet_detail_daten(*id, qs),
    }
}

/// Eine Anfrage in genormter Form: Der Schluessel enthaelt nur, was das Ergebnis tatsaechlich beeinflusst (Zeitraum so, wie ihn der
/// Server aufloest, Filter, Sicht des Benutzers), `qs` enthaelt genau diese Angaben fuer die Neuberechnung.
#[derive(Clone)]
struct Anfrage {
    art: Art,
    qs: Qs,
    schluessel: String,
}

/// Schluessel und genormte Angaben bilden. `zeitraum` ist der aufgeloeste Zeitraum (von, bis), falls die Auswertung ihn nutzt.
fn anfrage_bauen(
    art: Art,
    zeitraum: Option<(NaiveDate, NaiveDate)>,
    standort: &str,
    geraet: &str,
    sicht: &str,
) -> Anfrage {
    let mut paare: Vec<(String, String)> = Vec::new();
    if art.mit_zeitraum() {
        if let Some((von, bis)) = zeitraum {
            paare.push(("von".into(), util::tag_text(&von)));
            paare.push(("bis".into(), util::tag_text(&bis)));
        }
    }
    if art.mit_filter() {
        if !standort.is_empty() {
            paare.push(("standort".into(), standort.to_string()));
        }
        if !geraet.is_empty() {
            paare.push(("geraet".into(), geraet.to_string()));
        }
    }
    // Debug-Schreibweise: Anfuehrungszeichen und Trennzeichen in den Werten koennen zwei verschiedene Anfragen nicht zu
    // demselben Schluessel machen.
    let schluessel = format!("{}|{:?}|{}", art.name(), paare, sicht);
    Anfrage {
        art,
        qs: Qs { paare },
        schluessel,
    }
}

/// Anfrage eines Benutzers: Der Zeitraum wird wie bei der Berechnung aufgeloest (fehlende Angaben, Obergrenzen), damit gleiche
/// Ansichten denselben Schluessel haben, egal wie die Adresse geschrieben ist.
fn anfrage_aus(art: Art, roh: &Qs, sicht: &str) -> Anfrage {
    let zeitraum = if art.mit_zeitraum() {
        let z = statistik::get_zeitraum(roh);
        Some((z.von, z.bis))
    } else {
        None
    };
    anfrage_bauen(art, zeitraum, &roh.s("standort"), &roh.s("geraet"), sicht)
}

// ---------------------------- Gueltigkeit ----------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Bewertung {
    /// Keine Aenderung bekannt: auslieferbar.
    Frisch,
    /// Neue Daten sind da, die Neuberechnung laeuft noch: noch auslieferbar.
    Veraltet,
    /// Nicht mehr auslieferbar: neu rechnen.
    Unbrauchbar,
}

/// So lange bleibt eine Antwort ohne bekannte Aenderung auslieferbar (Sicherheitsnetz, falls jemand die Datenbank an diesem Server
/// vorbei aendert): das Fuenffache des Zwischenspeichers, mindestens 5 Minuten. Neue Daten ersetzen sie ohnehin sofort.
fn frisch_max(ttl: i64) -> Duration {
    Duration::from_secs((ttl.max(60) as u64) * 5)
}

/// So lange bleibt eine Antwort nach neuen Daten noch auslieferbar, bis die Neuberechnung fertig ist.
fn veraltet_max(ttl: i64) -> Duration {
    Duration::from_secs(((ttl.max(0) as u64) * 3).max(180))
}

fn bewerte(stand: (u64, u64), alter: Duration, jetzt: (u64, u64), ttl: i64) -> Bewertung {
    if stand.0 != jetzt.0 {
        return Bewertung::Unbrauchbar;
    }
    if stand.1 == jetzt.1 {
        if alter < frisch_max(ttl) {
            Bewertung::Frisch
        } else {
            Bewertung::Unbrauchbar
        }
    } else if alter < veraltet_max(ttl) {
        Bewertung::Veraltet
    } else {
        Bewertung::Unbrauchbar
    }
}

/// Muss der Hintergrundfaden die Antwort neu rechnen?
fn braucht_auffrischung(stand: (u64, u64), alter: Duration, jetzt: (u64, u64), ttl: i64) -> bool {
    stand != jetzt || alter >= frisch_max(ttl).mul_f64(0.8)
}

struct Eintrag {
    art: Art,
    qs: Qs,
    zugriff: Option<ZugriffInfo>,
    json: Arc<Vec<u8>>,
    /// Stand von `cache::generation()` vor der Berechnung
    stand: (u64, u64),
    berechnet: Instant,
    angelegt: Instant,
    /// Letzter Aufruf durch einen Benutzer (None: noch nie, nur vorberechnet)
    gefragt: Option<Instant>,
}

impl Eintrag {
    fn zuletzt_noetig(&self) -> Instant {
        self.gefragt.unwrap_or(self.angelegt)
    }
    fn aktiv(&self) -> bool {
        self.gefragt.is_some_and(|t| t.elapsed() < AKTIV)
    }
}

// ---------------------------- Speicher ----------------------------

/// Was der Hintergrundfaden als Naechstes rechnet.
#[derive(Clone)]
struct Plan {
    schluessel: String,
    art: Art,
    qs: Qs,
    zugriff: Option<ZugriffInfo>,
}

#[derive(Default)]
struct Zustand {
    karte: HashMap<String, Eintrag>,
    /// Ansichten, die gerade jemand rechnet (Aufruf oder Hintergrundfaden)
    in_arbeit: HashSet<String>,
    /// Schluessel der Grundansichten
    fest: HashSet<String>,
    plan: Vec<Plan>,
    /// Nach Fehlern: Anzahl und fruehester naechster Versuch
    sperre: HashMap<String, (u32, Instant)>,
    bytes: usize,
}

impl Zustand {
    fn einfuegen(&mut self, schluessel: String, neu: Eintrag) {
        self.bytes += neu.json.len();
        if let Some(alt) = self.karte.insert(schluessel, neu) {
            self.bytes = self.bytes.saturating_sub(alt.json.len());
        }
    }

    fn entfernen(&mut self, schluessel: &str) {
        if let Some(alt) = self.karte.remove(schluessel) {
            self.bytes = self.bytes.saturating_sub(alt.json.len());
        }
    }

    /// Gemerkte Ansichten (keine Grundansichten) begrenzen: die am laengsten nicht benutzten fallen weg.
    fn begrenzen(&mut self, geschuetzt: &str) {
        loop {
            let gemerkt = self
                .karte
                .keys()
                .filter(|k| !self.fest.contains(*k))
                .count();
            if gemerkt <= MAX_GEMERKT && self.bytes <= MAX_BYTES {
                return;
            }
            let aeltester = self
                .karte
                .iter()
                .filter(|(k, _)| {
                    !self.fest.contains(*k)
                        && k.as_str() != geschuetzt
                        && !self.in_arbeit.contains(*k)
                })
                .min_by_key(|(_, e)| e.zuletzt_noetig())
                .map(|(k, _)| k.clone());
            match aeltester {
                Some(k) => self.entfernen(&k),
                None => return,
            }
        }
    }

    /// Vergessene Ansichten entfernen.
    fn aufraeumen(&mut self) {
        let weg: Vec<String> = self
            .karte
            .iter()
            .filter(|(k, e)| !self.fest.contains(*k) && e.zuletzt_noetig().elapsed() > BEHALTEN)
            .map(|(k, _)| k.clone())
            .collect();
        for k in weg {
            self.entfernen(&k);
        }
        // Sperren zu Ansichten, die es nicht mehr gibt (weder Eintrag noch Plan), brauchen niemanden mehr
        let plan: HashSet<&String> = self.plan.iter().map(|p| &p.schluessel).collect();
        let karte = &self.karte;
        self.sperre
            .retain(|k, _| karte.contains_key(k) || plan.contains(k));
    }
}

/// Wie eine Antwort zustande kam (Kopf `X-Hot-Cache`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Wie {
    Treffer,
    Veraltet,
    Berechnet,
}

impl Wie {
    fn text(self) -> &'static str {
        match self {
            Wie::Treffer => "treffer",
            Wie::Veraltet => "veraltet",
            Wie::Berechnet => "berechnet",
        }
    }
}

pub struct Hot {
    z: Mutex<Zustand>,
    cv: Condvar,
}

/// Meldet das Ende einer Berechnung, auch bei einem Fehler oder einer Panik.
struct Wache<'a> {
    hot: &'a Hot,
    schluessel: String,
}

impl Drop for Wache<'_> {
    fn drop(&mut self) {
        self.hot.sperren().in_arbeit.remove(&self.schluessel);
        self.hot.cv.notify_all();
    }
}

type Gen<'a> = &'a dyn Fn() -> (u64, u64);

impl Hot {
    fn neu() -> Hot {
        Hot {
            z: Mutex::new(Zustand::default()),
            cv: Condvar::new(),
        }
    }

    fn sperren(&self) -> MutexGuard<'_, Zustand> {
        self.z.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Antwort einer Ansicht: aus dem Speicher, sonst berechnen und merken. None: die Ansicht gibt es nicht (z. B. unbekanntes Geraet).
    fn hole(
        &self,
        a: &Anfrage,
        ttl: i64,
        gens: Gen,
        zugriff: Option<ZugriffInfo>,
        rechne: impl FnOnce(&Anfrage) -> R<Option<V>>,
    ) -> R<Option<(Arc<Vec<u8>>, Wie)>> {
        let mut z = self.sperren();
        let mut gewartet = false;
        loop {
            let jetzt = gens();
            if let Some(e) = z.karte.get_mut(&a.schluessel) {
                e.gefragt = Some(Instant::now());
                match bewerte(e.stand, e.berechnet.elapsed(), jetzt, ttl) {
                    Bewertung::Frisch => return Ok(Some((e.json.clone(), Wie::Treffer))),
                    Bewertung::Veraltet => return Ok(Some((e.json.clone(), Wie::Veraltet))),
                    Bewertung::Unbrauchbar => {}
                }
            }
            if z.in_arbeit.contains(&a.schluessel) && !gewartet {
                // Jemand rechnet genau diese Ansicht schon: sein Ergebnis abwarten, statt es doppelt zu berechnen
                let (g, _) = self
                    .cv
                    .wait_timeout(z, WARTEN)
                    .unwrap_or_else(|e| e.into_inner());
                z = g;
                gewartet = true;
                continue;
            }
            break;
        }
        z.in_arbeit.insert(a.schluessel.clone());
        drop(z);
        let _wache = Wache {
            hot: self,
            schluessel: a.schluessel.clone(),
        };
        let bytes = self.rechne_und_merke(a, &zugriff, gens, true, || rechne(a))?;
        Ok(bytes.map(|b| (b, Wie::Berechnet)))
    }

    /// Berechnen und im Speicher ablegen. Der Aufrufer hat die Ansicht in `in_arbeit` eingetragen (und meldet das Ende mit `Wache`).
    /// `von_benutzer`: Der Aufruf kommt von einem Benutzer (merkt sich den Zeitpunkt), nicht vom Hintergrundfaden.
    fn rechne_und_merke(
        &self,
        a: &Anfrage,
        zugriff: &Option<ZugriffInfo>,
        gens: Gen,
        von_benutzer: bool,
        rechne: impl FnOnce() -> R<Option<V>>,
    ) -> R<Option<Arc<Vec<u8>>>> {
        // Der Stand wird VOR der Berechnung gemerkt: Aendert sich waehrenddessen etwas, gilt das Ergebnis sofort als veraltet.
        let stand = gens();
        let wert = match rechne()? {
            Some(v) => v,
            None => {
                self.sperren().entfernen(&a.schluessel);
                return Ok(None);
            }
        };
        let bytes =
            Arc::new(serde_json::to_vec(&wert).map_err(|e| Err::other(format!("JSON: {}", e)))?);
        let jetzt = Instant::now();
        let mut z = self.sperren();
        let (angelegt, gefragt) = match z.karte.get(&a.schluessel) {
            Some(alt) => (alt.angelegt, alt.gefragt),
            None => (jetzt, None),
        };
        z.einfuegen(
            a.schluessel.clone(),
            Eintrag {
                art: a.art.clone(),
                qs: a.qs.clone(),
                zugriff: zugriff.clone(),
                json: bytes.clone(),
                stand,
                berechnet: jetzt,
                angelegt,
                gefragt: if von_benutzer { Some(jetzt) } else { gefragt },
            },
        );
        z.sperre.remove(&a.schluessel);
        z.begrenzen(&a.schluessel);
        Ok(Some(bytes))
    }

    /// Naechste Ansicht, die der Hintergrundfaden rechnen soll: zuerst, was niemand mehr ausliefern darf oder was noch fehlt, dann
    /// benutzte Ansichten, dann Grundansichten, jeweils die aelteste zuerst.
    fn waehle(&self, ttl: i64, jetzt: (u64, u64)) -> Option<Plan> {
        let z = self.sperren();
        let t = Instant::now();
        // Rang: (nicht auslieferbar, benutzt, Alter in Sekunden); groesser = dringender
        let mut beste: Option<((u8, u8, u64), Plan)> = None;
        let mut pruefe = |rang: (u8, u8, u64), p: Plan| {
            if beste.as_ref().is_none_or(|(r, _)| rang > *r) {
                beste = Some((rang, p));
            }
        };
        for (k, e) in &z.karte {
            if z.in_arbeit.contains(k) || z.sperre.get(k).is_some_and(|(_, bis)| *bis > t) {
                continue;
            }
            let fest = z.fest.contains(k);
            if !fest && !e.aktiv() {
                continue;
            }
            let alter = e.berechnet.elapsed();
            if !braucht_auffrischung(e.stand, alter, jetzt, ttl) {
                continue;
            }
            let ungueltig = bewerte(e.stand, alter, jetzt, ttl) == Bewertung::Unbrauchbar;
            pruefe(
                (ungueltig as u8, e.aktiv() as u8, alter.as_secs()),
                Plan {
                    schluessel: k.clone(),
                    art: e.art.clone(),
                    qs: e.qs.clone(),
                    zugriff: e.zugriff.clone(),
                },
            );
        }
        for p in &z.plan {
            if z.karte.contains_key(&p.schluessel)
                || z.in_arbeit.contains(&p.schluessel)
                || z.sperre.get(&p.schluessel).is_some_and(|(_, bis)| *bis > t)
            {
                continue;
            }
            // Fehlt ganz: wer die Ansicht jetzt aufruft, muss warten
            pruefe((1, 0, 0), p.clone());
        }
        beste.map(|(_, p)| p)
    }

    /// Eine Ansicht im Hintergrund rechnen. Ergebnis: Dauer der Berechnung (None, wenn sie schon jemand anderes rechnet).
    fn erledige(&self, p: &Plan, gens: Gen) -> Option<Duration> {
        {
            let mut z = self.sperren();
            if z.in_arbeit.contains(&p.schluessel) {
                return None;
            }
            z.in_arbeit.insert(p.schluessel.clone());
        }
        let _wache = Wache {
            hot: self,
            schluessel: p.schluessel.clone(),
        };
        let a = Anfrage {
            art: p.art.clone(),
            qs: p.qs.clone(),
            schluessel: p.schluessel.clone(),
        };
        let start = Instant::now();
        let erg = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            self.rechne_und_merke(&a, &p.zugriff, gens, false, || {
                // Die Auswertungen lesen die Sicht des Benutzers aus dem Kontext des Fadens: hier die gemerkte Sicht
                anmeldung::set_req_sitzung(None);
                anmeldung::set_req_zugriff(p.zugriff.clone());
                let r = berechne(&p.art, &p.qs);
                anmeldung::set_req_zugriff(None);
                r
            })
        }));
        let dauer = start.elapsed();
        let fehler = match erg {
            Ok(Ok(_)) => {
                AUFGEFRISCHT.fetch_add(1, Ordering::Relaxed);
                LETZTE_DAUER_MS.store(dauer.as_millis() as u64, Ordering::Relaxed);
                *LETZTE_AUFFRISCHUNG
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(util::jetzt());
                None
            }
            Ok(Err(e)) => Some(e.msg),
            Err(_) => {
                // Nach einer Panik ist die Datenbankverbindung des Fadens in unklarem Zustand
                anmeldung::set_req_zugriff(None);
                db::close();
                Some("interner Fehler (Panik)".to_string())
            }
        };
        if let Some(msg) = fehler {
            FEHLER.fetch_add(1, Ordering::Relaxed);
            let mut z = self.sperren();
            let n = z.sperre.get(&p.schluessel).map(|s| s.0).unwrap_or(0) + 1;
            // 10 s, 20 s, 40 s ... hoechstens 5 Minuten
            let pause = Duration::from_secs((10u64 << (n - 1).min(5)).min(300));
            z.sperre
                .insert(p.schluessel.clone(), (n, Instant::now() + pause));
            drop(z);
            if n == 1 || n.is_multiple_of(10) {
                log::warn(&format!(
                    "Hot Cache: Die Ansicht {} konnte nicht berechnet werden (Versuch {}): {}",
                    p.art.name(),
                    n,
                    msg
                ));
            }
        }
        Some(dauer)
    }

    fn leeren(&self) {
        let mut z = self.sperren();
        z.karte.clear();
        z.fest.clear();
        z.plan.clear();
        z.sperre.clear();
        z.bytes = 0;
    }
}

static HOT: LazyLock<Hot> = LazyLock::new(Hot::neu);

static TREFFER: AtomicU64 = AtomicU64::new(0);
static VERALTET: AtomicU64 = AtomicU64::new(0);
static BERECHNET: AtomicU64 = AtomicU64::new(0);
static AUFGEFRISCHT: AtomicU64 = AtomicU64::new(0);
static FEHLER: AtomicU64 = AtomicU64::new(0);
static LETZTE_DAUER_MS: AtomicU64 = AtomicU64::new(0);
static LETZTE_AUFFRISCHUNG: Mutex<Option<chrono::NaiveDateTime>> = Mutex::new(None);
static FADEN: Mutex<Option<JoinHandle<()>>> = Mutex::new(None);

// ---------------------------- Aufruf aus der Weboberflaeche ----------------------------

/// Der Hot Cache ist eingeschaltet (Einstellungen: Zwischenspeicher mehr als 0 Sekunden und Hot Cache an).
pub fn aktiv() -> bool {
    einst::get_int("allgemein.cache_sekunden", 120) > 0 && einst::get_bool("allgemein.hotcache")
}

/// Antwortet auf eine Anfrage der Weboberflaeche mit der fertigen Auswertung. `fehlt`: Text der Antwort 404, wenn es die Ansicht nicht gibt.
pub fn antwort(ctx: &mut Ctx, art: Art, roh: &Qs, fehlt: &str) -> R<()> {
    let ttl = einst::get_int("allgemein.cache_sekunden", 120);
    if ttl <= 0 || !einst::get_bool("allgemein.hotcache") {
        match berechne(&art, roh)? {
            Some(v) => ctx.send_json(&v),
            None => ctx.send_fehler(404, fehlt),
        }
        return Ok(());
    }
    let a = anfrage_aus(art, roh, &zugriff::schluessel());
    let sicht = anmeldung::req_zugriff();
    let erg = HOT.hole(&a, ttl, &cache::generation, sicht, |a| {
        berechne(&a.art, &a.qs)
    })?;
    match erg {
        Some((bytes, wie)) => {
            match wie {
                Wie::Treffer => {
                    TREFFER.fetch_add(1, Ordering::Relaxed);
                    zeit::zwischenspeicher(true);
                }
                Wie::Veraltet => {
                    VERALTET.fetch_add(1, Ordering::Relaxed);
                    zeit::zwischenspeicher(true);
                }
                Wie::Berechnet => {
                    BERECHNET.fetch_add(1, Ordering::Relaxed);
                    zeit::zwischenspeicher(false);
                }
            }
            ctx.send_bytes(
                bytes.as_ref().clone(),
                "application/json; charset=utf-8",
                200,
                &[("Cache-Control", "no-store"), ("X-Hot-Cache", wie.text())],
            );
        }
        None => ctx.send_fehler(404, fehlt),
    }
    Ok(())
}

/// Zustand fuer die Ueberwachung (/api/gesundheit) und Einstellungen > System.
pub fn status() -> V {
    let an = aktiv();
    let z = HOT.sperren();
    let letzte = LETZTE_AUFFRISCHUNG
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .map(|t| V::from(util::iso_zeit(&t)))
        .unwrap_or(V::Null);
    json!({
        "aktiv": an,
        "ansichten": z.karte.len(),
        "grundansichten": z.fest.len(),
        "bytes": z.bytes,
        "treffer": TREFFER.load(Ordering::Relaxed),
        "veraltet": VERALTET.load(Ordering::Relaxed),
        "berechnet": BERECHNET.load(Ordering::Relaxed),
        "aufgefrischt": AUFGEFRISCHT.load(Ordering::Relaxed),
        "fehler": FEHLER.load(Ordering::Relaxed),
        "letzteAuffrischung": letzte,
        "letzteDauerMs": LETZTE_DAUER_MS.load(Ordering::Relaxed)
    })
}

// ---------------------------- Grundansichten ----------------------------

/// Zeitraeume der Schaltflaechen der Oberflaeche (web/app.js, `presets`) und der Standardzeitraum, ohne Wiederholungen.
fn zeitraeume(heute: NaiveDate, standard_tage: i64) -> Vec<(NaiveDate, NaiveDate)> {
    let std = if standard_tage < 1 {
        30
    } else {
        standard_tage.min(800)
    };
    let monat1 = NaiveDate::from_ymd_opt(heute.year(), heute.month(), 1).unwrap_or(heute);
    let vor_ende = monat1 - CDur::days(1);
    let vor_1 = NaiveDate::from_ymd_opt(vor_ende.year(), vor_ende.month(), 1).unwrap_or(vor_ende);
    let jahr1 = NaiveDate::from_ymd_opt(heute.year(), 1, 1).unwrap_or(heute);
    let kandidaten = [
        (heute - CDur::days(std - 1), heute),
        (heute - CDur::days(6), heute),
        (heute - CDur::days(29), heute),
        (heute - CDur::days(89), heute),
        (monat1, heute),
        (vor_1, vor_ende),
        (jahr1, heute),
    ];
    let mut liste: Vec<(NaiveDate, NaiveDate)> = Vec::new();
    for k in kandidaten {
        if !liste.contains(&k) {
            liste.push(k);
        }
    }
    liste
}

/// Die Auswertungen mit Zeitraum, die als Grundansicht bereitstehen.
const GRUND_ARTEN: [Art; 3] = [Art::Uebersicht, Art::Geraete, Art::Fehler];

fn plan_fuer(
    art: Art,
    zeitraum: Option<(NaiveDate, NaiveDate)>,
    zugriff: Option<ZugriffInfo>,
) -> Plan {
    let sicht = zugriff::schluessel_fuer(zugriff.as_ref());
    let a = anfrage_bauen(art, zeitraum, "", "", &sicht);
    Plan {
        schluessel: a.schluessel,
        art: a.art,
        qs: a.qs,
        zugriff,
    }
}

/// Alle Grundansichten fuer heute: ohne Einschraenkung alle Zeitraeume, je Standortfreigabe nur der Standardzeitraum.
fn grundansichten(
    heute: NaiveDate,
    standard_tage: i64,
    regeln: &[zugriff::ZugriffRegel],
) -> Vec<Plan> {
    let perioden = zeitraeume(heute, standard_tage);
    let mut plan: Vec<Plan> = Vec::new();
    for art in GRUND_ARTEN {
        for p in &perioden {
            plan.push(plan_fuer(art.clone(), Some(*p), None));
        }
    }
    plan.push(plan_fuer(Art::Material, None, None));
    for r in regeln
        .iter()
        .filter(|r| !r.alle && !r.standorte.is_empty())
        .take(MAX_REGELN)
    {
        let info = ZugriffInfo {
            alle: false,
            standorte: r.standorte.iter().cloned().collect(),
            regeln: 1,
            geraete: None,
        };
        for art in GRUND_ARTEN {
            plan.push(plan_fuer(art, Some(perioden[0]), Some(info.clone())));
        }
        plan.push(plan_fuer(Art::Material, None, Some(info.clone())));
    }
    let mut gesehen: HashSet<String> = HashSet::new();
    plan.retain(|p| gesehen.insert(p.schluessel.clone()));
    plan
}

fn planen() {
    let heute = util::heute();
    let std = einst::get_int("allgemein.standard_tage", 30);
    // Ohne Anmeldung (--auth Keine) gibt es keine Einschraenkungen
    let regeln = if CFG.auth() == "Keine" {
        Vec::new()
    } else {
        zugriff::regeln()
    };
    let plan = grundansichten(heute, std, &regeln);
    let mut z = HOT.sperren();
    z.fest = plan.iter().map(|p| p.schluessel.clone()).collect();
    z.plan = plan;
    z.aufraeumen();
}

// ---------------------------- Hintergrundfaden ----------------------------

/// Kennzahl des Zustands aller Geraete (ok, Fehler, nicht erreichbar, inaktiv). Aendert sie sich, ohne dass neue Daten kamen
/// (ein Geraet meldet sich seit 30 Minuten nicht mehr), sind die Auswertungen veraltet.
fn status_signatur() -> Option<u64> {
    use std::hash::{Hash, Hasher};
    let liste = statistik::geraete_basis_alle().ok()?;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for g in &liste {
        g.id.hash(&mut h);
        statistik::geraet_status(g).hash(&mut h);
    }
    Some(h.finish())
}

fn pause(ms: u64) {
    let ende = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < ende && !CFG.stopped() {
        std::thread::sleep(Duration::from_millis(100).min(ende - Instant::now()));
    }
}

fn schleife() {
    let start = Instant::now();
    let mut letzte_planung: Option<Instant> = None;
    let mut signatur: Option<u64> = None;
    let mut warm_gemeldet = false;
    let mut aus = false;
    while !CFG.stopped() {
        if !aktiv() {
            if !aus {
                HOT.leeren();
                aus = true;
                warm_gemeldet = false;
            }
            pause(2000);
            continue;
        }
        if aus {
            aus = false;
            letzte_planung = None;
        }
        let ttl = einst::get_int("allgemein.cache_sekunden", 120);
        if letzte_planung.is_none_or(|t| t.elapsed() >= PLAN_ABSTAND) {
            letzte_planung = Some(Instant::now());
            let neu = status_signatur();
            if neu.is_some() && signatur.is_some() && neu != signatur {
                cache::clear_daten();
            }
            if neu.is_some() {
                signatur = neu;
            }
            planen();
        }
        let jetzt = cache::generation();
        match HOT.waehle(ttl, jetzt) {
            Some(p) => {
                if let Some(dauer) = HOT.erledige(&p, &cache::generation) {
                    // Die Datenbank nicht dauernd belasten: halbe Rechenzeit Pause, hoechstens 2 Sekunden
                    pause((dauer.as_millis() as u64 / 2).min(2000));
                }
            }
            None => {
                if !warm_gemeldet {
                    warm_gemeldet = true;
                    let z = HOT.sperren();
                    log::info(&format!(
                        "Hot Cache: {} Ansichten vorberechnet ({} Grundansichten, {:.1} MB, {:.1} s seit dem Start).",
                        z.karte.len(),
                        z.fest.len(),
                        z.bytes as f64 / 1_048_576.0,
                        start.elapsed().as_secs_f64()
                    ));
                }
                pause(500);
            }
        }
    }
    db::close();
}

/// Hintergrundfaden starten (nach dem Verbinden mit der Datenbank).
pub fn starten() {
    let mut f = FADEN.lock().unwrap_or_else(|e| e.into_inner());
    if f.is_some() {
        return;
    }
    match std::thread::Builder::new()
        .name("hotcache".into())
        .spawn(|| {
            if std::panic::catch_unwind(schleife).is_err() {
                log::fehler("Hot Cache: Der Hintergrundfaden ist ausgefallen. Die Auswertungen werden wie bisher bei Bedarf berechnet.");
                db::close();
            }
        }) {
        Ok(h) => *f = Some(h),
        Err(e) => log::warn(&format!(
            "Hot Cache: Der Hintergrundfaden laesst sich nicht starten: {}",
            e
        )),
    }
}

/// Beim Beenden des Servers.
pub fn stop() {
    let h = FADEN.lock().unwrap_or_else(|e| e.into_inner()).take();
    if let Some(h) = h {
        let ende = Instant::now() + Duration::from_secs(5);
        while !h.is_finished() && Instant::now() < ende {
            std::thread::sleep(Duration::from_millis(100));
        }
        if h.is_finished() {
            let _ = h.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    fn tag(j: i32, m: u32, t: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(j, m, t).unwrap()
    }

    fn anfrage(art: Art, von: NaiveDate, bis: NaiveDate, sicht: &str) -> Anfrage {
        anfrage_bauen(art, Some((von, bis)), "", "", sicht)
    }

    fn json_von(n: i64) -> R<Option<V>> {
        Ok(Some(json!({ "n": n })))
    }

    #[test]
    fn zeitraeume_wie_die_schaltflaechen() {
        let z = zeitraeume(tag(2026, 12, 16), 30);
        // Standard = 30 Tage: keine Wiederholung
        assert_eq!(z.len(), 6);
        assert_eq!(z[0], (tag(2026, 11, 17), tag(2026, 12, 16)));
        assert!(z.contains(&(tag(2026, 12, 10), tag(2026, 12, 16)))); // 7 Tage
        assert!(z.contains(&(tag(2026, 9, 18), tag(2026, 12, 16)))); // 90 Tage
        assert!(z.contains(&(tag(2026, 12, 1), tag(2026, 12, 16)))); // dieser Monat
        assert!(z.contains(&(tag(2026, 11, 1), tag(2026, 11, 30)))); // Vormonat
        assert!(z.contains(&(tag(2026, 1, 1), tag(2026, 12, 16)))); // dieses Jahr
                                                                    // anderer Standard: eigener Eintrag an erster Stelle
        let z = zeitraeume(tag(2026, 12, 16), 14);
        assert_eq!(z.len(), 7);
        assert_eq!(z[0], (tag(2026, 12, 3), tag(2026, 12, 16)));
        // Vormonat ueber den Jahreswechsel, Standard ungueltig = 30
        let z = zeitraeume(tag(2027, 1, 5), 0);
        assert!(z.contains(&(tag(2026, 12, 1), tag(2026, 12, 31))));
        assert_eq!(z[0], (tag(2026, 12, 7), tag(2027, 1, 5)));
        // Am Monatsersten ist "dieser Monat" ein einzelner Tag
        let z = zeitraeume(tag(2026, 3, 1), 30);
        assert!(z.contains(&(tag(2026, 3, 1), tag(2026, 3, 1))));
        assert!(z.contains(&(tag(2026, 2, 1), tag(2026, 2, 28))));
    }

    #[test]
    fn schluessel_enthaelt_nur_was_zaehlt() {
        let (v, b) = (tag(2026, 11, 17), tag(2026, 12, 16));
        // Der Standortfilter gehoert zur Uebersicht
        let a = anfrage_bauen(Art::Uebersicht, Some((v, b)), "1001", "", "alle");
        let b1 = anfrage_bauen(Art::Uebersicht, Some((v, b)), "", "", "alle");
        assert_ne!(a.schluessel, b1.schluessel);
        // Material hat keinen Zeitraum
        let m1 = anfrage_bauen(Art::Material, Some((v, b)), "", "", "alle");
        let m2 = anfrage_bauen(Art::Material, None, "", "", "alle");
        assert_eq!(m1.schluessel, m2.schluessel);
        assert!(m2.qs.paare.is_empty());
        // Die Sicht trennt Benutzer mit verschiedenen Freigaben
        let e = anfrage_bauen(Art::Uebersicht, Some((v, b)), "", "", "m:1001");
        let f = anfrage_bauen(Art::Uebersicht, Some((v, b)), "", "", "alle");
        assert_ne!(e.schluessel, f.schluessel);
        // Geraetedetail: der Filter gilt nicht, die Nummer schon
        let g1 = anfrage_bauen(Art::Geraet(5), Some((v, b)), "1001", "7", "alle");
        let g2 = anfrage_bauen(Art::Geraet(5), Some((v, b)), "", "", "alle");
        let g3 = anfrage_bauen(Art::Geraet(6), Some((v, b)), "", "", "alle");
        assert_eq!(g1.schluessel, g2.schluessel);
        assert_ne!(g2.schluessel, g3.schluessel);
        // Die genormten Angaben enthalten genau die Parameter der Berechnung
        let h = anfrage_bauen(Art::Geraete, Some((v, b)), "1001", "9", "alle");
        let namen: Vec<&str> = h.qs.paare.iter().map(|p| p.0.as_str()).collect();
        assert_eq!(namen, ["von", "bis", "standort", "geraet"]);
    }

    #[test]
    fn werte_koennen_keine_fremden_schluessel_vortaeuschen() {
        let (v, b) = (tag(2026, 11, 17), tag(2026, 12, 16));
        // standort="1001&geraet=7" darf nicht wie standort=1001 mit geraet=7 aussehen
        let a = anfrage_bauen(Art::Geraete, Some((v, b)), "1001&geraet=7", "", "alle");
        let c = anfrage_bauen(Art::Geraete, Some((v, b)), "1001", "7", "alle");
        assert_ne!(a.schluessel, c.schluessel);
        let d = anfrage_bauen(Art::Geraete, Some((v, b)), "", "1\", \"", "alle");
        let e = anfrage_bauen(Art::Geraete, Some((v, b)), "", "1", "alle");
        assert_ne!(d.schluessel, e.schluessel);
    }

    #[test]
    fn gueltigkeit() {
        let s = Duration::from_secs;
        // Keine Aenderung bekannt: auslieferbar bis zum Fuenffachen des Zwischenspeichers (mindestens 5 Minuten)
        assert_eq!(bewerte((1, 1), s(0), (1, 1), 120), Bewertung::Frisch);
        assert_eq!(bewerte((1, 1), s(599), (1, 1), 120), Bewertung::Frisch);
        assert_eq!(bewerte((1, 1), s(600), (1, 1), 120), Bewertung::Unbrauchbar);
        assert_eq!(bewerte((1, 1), s(299), (1, 1), 5), Bewertung::Frisch);
        assert_eq!(bewerte((1, 1), s(300), (1, 1), 5), Bewertung::Unbrauchbar);
        // Neue Daten: noch auslieferbar bis zum Dreifachen (mindestens 3 Minuten)
        assert_eq!(bewerte((1, 1), s(10), (1, 2), 120), Bewertung::Veraltet);
        assert_eq!(bewerte((1, 1), s(359), (1, 2), 120), Bewertung::Veraltet);
        assert_eq!(bewerte((1, 1), s(360), (1, 2), 120), Bewertung::Unbrauchbar);
        assert_eq!(bewerte((1, 1), s(179), (1, 2), 10), Bewertung::Veraltet);
        assert_eq!(bewerte((1, 1), s(180), (1, 2), 10), Bewertung::Unbrauchbar);
        // Geaenderte Einstellungen: sofort unbrauchbar, auch wenn die Antwort jung ist
        assert_eq!(bewerte((1, 1), s(0), (2, 2), 120), Bewertung::Unbrauchbar);
        assert_eq!(bewerte((1, 5), s(0), (2, 5), 120), Bewertung::Unbrauchbar);
        // Auffrischen: bei neuen Daten sofort, sonst vor dem Ablauf
        assert!(braucht_auffrischung((1, 1), s(0), (1, 2), 120));
        assert!(!braucht_auffrischung((1, 1), s(100), (1, 1), 120));
        assert!(braucht_auffrischung((1, 1), s(480), (1, 1), 120));
    }

    #[test]
    fn zweiter_aufruf_kommt_aus_dem_speicher() {
        let hot = Hot::neu();
        let a = anfrage(Art::Uebersicht, tag(2026, 12, 1), tag(2026, 12, 16), "alle");
        let rechnungen = AtomicUsize::new(0);
        let gens = || (1u64, 1u64);
        let rechne = |_: &Anfrage| {
            rechnungen.fetch_add(1, Ordering::SeqCst);
            json_von(7)
        };
        let (b1, w1) = hot.hole(&a, 120, &gens, None, rechne).unwrap().unwrap();
        assert_eq!(w1, Wie::Berechnet);
        let (b2, w2) = hot.hole(&a, 120, &gens, None, rechne).unwrap().unwrap();
        assert_eq!(w2, Wie::Treffer);
        assert_eq!(rechnungen.load(Ordering::SeqCst), 1);
        assert_eq!(b1, b2);
        assert_eq!(std::str::from_utf8(&b1).unwrap(), r#"{"n":7}"#);
    }

    #[test]
    fn neue_daten_liefern_die_alte_antwort_bis_die_neue_fertig_ist() {
        let hot = Hot::neu();
        let a = anfrage(Art::Geraete, tag(2026, 12, 1), tag(2026, 12, 16), "alle");
        let stand = Mutex::new((1u64, 1u64));
        let gens = || *stand.lock().unwrap();
        hot.hole(&a, 120, &gens, None, |_| json_von(1)).unwrap();
        // Ein Abfragelauf bringt neue Daten
        *stand.lock().unwrap() = (1, 2);
        let (b, w) = hot
            .hole(&a, 120, &gens, None, |_| -> R<Option<V>> {
                panic!("darf nicht rechnen")
            })
            .unwrap()
            .unwrap();
        assert_eq!(w, Wie::Veraltet);
        assert_eq!(std::str::from_utf8(&b).unwrap(), r#"{"n":1}"#);
        // Der Hintergrundfaden rechnet die Ansicht neu (sie wurde gerade benutzt)
        let p = hot.waehle(120, gens()).expect("faellig");
        assert_eq!(p.schluessel, a.schluessel);
        let a2 = Anfrage {
            art: p.art.clone(),
            qs: p.qs.clone(),
            schluessel: p.schluessel.clone(),
        };
        {
            hot.sperren().in_arbeit.insert(p.schluessel.clone());
        }
        let _w = Wache {
            hot: &hot,
            schluessel: p.schluessel.clone(),
        };
        hot.rechne_und_merke(&a2, &None, &gens, false, || json_von(2))
            .unwrap();
        drop(_w);
        let (b, w) = hot
            .hole(&a, 120, &gens, None, |_| json_von(99))
            .unwrap()
            .unwrap();
        assert_eq!(w, Wie::Treffer);
        assert_eq!(std::str::from_utf8(&b).unwrap(), r#"{"n":2}"#);
        assert!(hot.waehle(120, gens()).is_none());
    }

    #[test]
    fn geaenderte_einstellungen_verwerfen_sofort() {
        let hot = Hot::neu();
        let a = anfrage(Art::Material, tag(2026, 12, 1), tag(2026, 12, 16), "alle");
        let stand = Mutex::new((1u64, 1u64));
        let gens = || *stand.lock().unwrap();
        hot.hole(&a, 120, &gens, None, |_| json_von(1)).unwrap();
        *stand.lock().unwrap() = (2, 2);
        let (b, w) = hot
            .hole(&a, 120, &gens, None, |_| json_von(2))
            .unwrap()
            .unwrap();
        assert_eq!(w, Wie::Berechnet);
        assert_eq!(std::str::from_utf8(&b).unwrap(), r#"{"n":2}"#);
    }

    #[test]
    fn rechnung_ohne_ergebnis_wird_nicht_gemerkt() {
        let hot = Hot::neu();
        let a = anfrage(Art::Geraet(9), tag(2026, 12, 1), tag(2026, 12, 16), "alle");
        let gens = || (1u64, 1u64);
        assert!(hot
            .hole(&a, 120, &gens, None, |_| Ok(None))
            .unwrap()
            .is_none());
        assert!(hot.sperren().karte.is_empty());
        // Fehler werden weitergegeben und nicht gemerkt; die Ansicht ist danach nicht mehr "in Arbeit"
        let r = hot.hole(&a, 120, &gens, None, |_| Err(Err::other("kaputt")));
        assert!(r.is_err());
        assert!(hot.sperren().karte.is_empty());
        assert!(hot.sperren().in_arbeit.is_empty());
        let (_, w) = hot
            .hole(&a, 120, &gens, None, |_| json_von(3))
            .unwrap()
            .unwrap();
        assert_eq!(w, Wie::Berechnet);
    }

    #[test]
    fn gleichzeitige_aufrufe_rechnen_nur_einmal() {
        let hot = Arc::new(Hot::neu());
        let a = anfrage(Art::Uebersicht, tag(2026, 12, 1), tag(2026, 12, 16), "alle");
        let rechnungen = Arc::new(AtomicUsize::new(0));
        let mut faeden = Vec::new();
        for _ in 0..8 {
            let (hot, a, rechnungen) = (hot.clone(), a.clone(), rechnungen.clone());
            faeden.push(std::thread::spawn(move || {
                let gens = || (1u64, 1u64);
                let (b, _) = hot
                    .hole(&a, 120, &gens, None, |_| {
                        rechnungen.fetch_add(1, Ordering::SeqCst);
                        std::thread::sleep(Duration::from_millis(300));
                        json_von(5)
                    })
                    .unwrap()
                    .unwrap();
                b
            }));
        }
        for f in faeden {
            assert_eq!(
                std::str::from_utf8(&f.join().unwrap()).unwrap(),
                r#"{"n":5}"#
            );
        }
        assert_eq!(rechnungen.load(Ordering::SeqCst), 1);
        assert!(hot.sperren().in_arbeit.is_empty());
    }

    #[test]
    fn fehlende_grundansichten_kommen_zuerst_dann_veraltete() {
        let hot = Hot::neu();
        let regeln: Vec<zugriff::ZugriffRegel> = vec![];
        let plan = grundansichten(tag(2026, 12, 16), 30, &regeln);
        // 3 Auswertungen mit 6 Zeitraeumen und Material
        assert_eq!(plan.len(), 3 * 6 + 1);
        {
            let mut z = hot.sperren();
            z.fest = plan.iter().map(|p| p.schluessel.clone()).collect();
            z.plan = plan.clone();
        }
        let p = hot.waehle(120, (1, 1)).expect("fehlt");
        assert!(plan.iter().any(|x| x.schluessel == p.schluessel));
        // Alle vorhanden und aktuell: nichts zu tun
        let gens = || (1u64, 1u64);
        for p in &plan {
            let a = Anfrage {
                art: p.art.clone(),
                qs: p.qs.clone(),
                schluessel: p.schluessel.clone(),
            };
            hot.rechne_und_merke(&a, &None, &gens, false, || json_von(1))
                .unwrap();
        }
        assert!(hot.waehle(120, (1, 1)).is_none());
        // Neue Daten: auch nie benutzte Grundansichten werden neu gerechnet
        assert!(hot.waehle(120, (1, 2)).is_some());
    }

    #[test]
    fn gemerkte_ansichten_nur_solange_sie_benutzt_werden() {
        let hot = Hot::neu();
        let a = anfrage(Art::Fehler, tag(2026, 12, 1), tag(2026, 12, 3), "alle");
        let gens = || (1u64, 1u64);
        hot.hole(&a, 120, &gens, None, |_| json_von(1)).unwrap();
        assert!(hot.waehle(120, (1, 2)).is_some());
        // Seit 30 Minuten nicht mehr aufgerufen: nicht mehr im Hintergrund auffrischen
        {
            let mut z = hot.sperren();
            let e = z.karte.get_mut(&a.schluessel).unwrap();
            e.gefragt = Instant::now().checked_sub(Duration::from_secs(1800));
            if e.gefragt.is_none() {
                return; // Rechner erst kurz gestartet: Zeitpunkt nicht darstellbar
            }
        }
        assert!(hot.waehle(120, (1, 2)).is_none());
    }

    #[test]
    fn begrenzung_wirft_die_aelteste_gemerkte_ansicht_weg() {
        let hot = Hot::neu();
        let gens = || (1u64, 1u64);
        let fest = anfrage(Art::Uebersicht, tag(2026, 12, 1), tag(2026, 12, 16), "alle");
        hot.sperren().fest.insert(fest.schluessel.clone());
        hot.hole(&fest, 120, &gens, None, |_| json_von(0)).unwrap();
        let mut erste = None;
        for i in 0..(MAX_GEMERKT + 5) {
            let a = anfrage_bauen(
                Art::Geraete,
                Some((tag(2026, 12, 1), tag(2026, 12, 16))),
                "",
                &i.to_string(),
                "alle",
            );
            erste.get_or_insert(a.schluessel.clone());
            hot.hole(&a, 120, &gens, None, |_| json_von(i as i64))
                .unwrap();
        }
        let z = hot.sperren();
        assert_eq!(z.karte.len(), MAX_GEMERKT + 1);
        assert!(
            z.karte.contains_key(&fest.schluessel),
            "Grundansichten bleiben"
        );
        assert!(!z.karte.contains_key(&erste.unwrap()));
        let summe: usize = z.karte.values().map(|e| e.json.len()).sum();
        assert_eq!(z.bytes, summe);
    }

    #[test]
    fn grundansichten_je_standortfreigabe() {
        let regeln = vec![
            zugriff::ZugriffRegel {
                gruppe: "A".into(),
                alle: false,
                standorte: vec!["1001".into(), "1002".into()],
            },
            zugriff::ZugriffRegel {
                gruppe: "B".into(),
                alle: true,
                standorte: vec![],
            },
        ];
        let plan = grundansichten(tag(2026, 12, 16), 30, &regeln);
        // ohne Einschraenkung 19, dazu fuer die Regel A nur der Standardzeitraum (3 Auswertungen und Material)
        assert_eq!(plan.len(), 19 + 4);
        let mit_sicht: Vec<&Plan> = plan.iter().filter(|p| p.zugriff.is_some()).collect();
        assert_eq!(mit_sicht.len(), 4);
        // Der Schluessel ist derselbe, den eine echte Anfrage dieser Freigabe bildet
        let info = mit_sicht[0].zugriff.clone().unwrap();
        let sicht = zugriff::schluessel_fuer(Some(&info));
        assert_eq!(sicht, "m:1001,1002");
        assert!(mit_sicht[0].schluessel.ends_with("|m:1001,1002"));
        // Alle Regeln mit "alle" oder ohne Standorte erzeugen nichts Eigenes
        let nur_alle = vec![zugriff::ZugriffRegel {
            gruppe: "B".into(),
            alle: true,
            standorte: vec![],
        }];
        assert_eq!(grundansichten(tag(2026, 12, 16), 30, &nur_alle).len(), 19);
    }
}
