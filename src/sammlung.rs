//! Zeitplan der Abfrage (Takt, Arbeiter, Verlauf der Durchlaeufe).
//! Init, Takt und Stop laufen nur im Hauptprogramm (main.rs). status und request_lauf werden auch von den Web-Arbeitern
//! benutzt und greifen nur auf den gemeinsamen Zustand zu.
//! Die Abfragen selbst laufen in Arbeits-Threads (parallel, begrenzt durch "Parallel"), das Speichern nacheinander
//! (abfrage::invoke_geraet_abfrage, Sperre cfg::db_sperre).

use std::collections::{HashMap, VecDeque};
use std::fs::File;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use chrono::{Duration as CDuration, NaiveDateTime, Timelike};

use crate::abfrage::{self, AbfrageGeraet, AbfrageStandard};
use crate::cfg::CFG;
use crate::snmp::ProfilDaten;
use crate::util::{self, cache, log, Jx};
use crate::{db, json, prm, Err, R, V};

#[derive(Clone)]
struct Letzter {
    gestartet: NaiveDateTime,
    dauer_s: i64,
    geraete: i64,
    ok: i64,
    vorhanden: i64,
    offline: i64,
    fehler: i64,
    ausloeser: String,
}

pub struct Anfrage {
    pub alle: bool,
    pub ids: Vec<i64>,
    pub von: String,
}

/// Gemeinsamer Zustand (Web-Arbeiter lesen, das Hauptprogramm schreibt)
struct Status {
    aus: bool,
    aktiv: bool,
    laeuft: bool,
    grund: String,
    ausloeser: String,
    gestartet: Option<NaiveDateTime>,
    naechster: Option<NaiveDateTime>,
    gesamt: usize,
    fertig: usize,
    letzter: Option<Letzter>,
    anfragen: VecDeque<Anfrage>,
}

static ST: Mutex<Status> = Mutex::new(Status {
    aus: false,
    aktiv: false,
    laeuft: false,
    grund: String::new(),
    ausloeser: String::new(),
    gestartet: None,
    naechster: None,
    gesamt: 0,
    fertig: 0,
    letzter: None,
    anfragen: VecDeque::new(),
});

struct JobInner {
    start: Option<Instant>,
    fertig: bool,
    eingesammelt: bool,
    abgebrochen: bool,
    ergebnis: Option<V>,
}

struct Job {
    id: i64,
    ziel: String,
    dev: AbfrageGeraet,
    s: Mutex<JobInner>,
}

struct Lauf {
    std: AbfrageStandard,
    ausloeser: String,
    start: NaiveDateTime,
    jobs: Vec<Arc<Job>>,
    warteschlange: Mutex<VecDeque<Arc<Job>>>,
    profile: ProfilDaten,
    abbruch: AtomicBool,
    ergebnisse: Mutex<Vec<V>>,
}

#[derive(Default)]
struct Intern {
    sperre_datei: Option<File>,
    sperre: bool,
    naechste_sperre: Option<Instant>,
    lauf: Option<Arc<Lauf>>,
    zustand: HashMap<String, String>,
    grund: String,
    threads: Vec<JoinHandle<()>>,
}

static INTERN: std::sync::LazyLock<Mutex<Intern>> =
    std::sync::LazyLock::new(|| Mutex::new(Intern::default()));

fn st() -> std::sync::MutexGuard<'static, Status> {
    ST.lock().unwrap_or_else(|e| e.into_inner())
}

fn intern() -> std::sync::MutexGuard<'static, Intern> {
    INTERN.lock().unwrap_or_else(|e| e.into_inner())
}

fn iso_oder_null(d: &Option<NaiveDateTime>) -> V {
    match d {
        Some(x) => V::from(util::iso_zeit(x)),
        None => V::Null,
    }
}

fn mitternacht(d: NaiveDateTime) -> NaiveDateTime {
    d.date().and_hms_opt(0, 0, 0).unwrap()
}

/// Naechster voller Termin im Raster des Intervalls (gerechnet ab Mitternacht)
pub fn naechster_abfrage_termin(minuten: i64) -> NaiveDateTime {
    let minuten = minuten.max(1);
    let jetzt = util::jetzt();
    let seit = jetzt.time().num_seconds_from_midnight() as f64 / 60.0;
    let nr = (seit / minuten as f64).floor() + 1.0;
    mitternacht(jetzt) + CDuration::minutes(nr as i64 * minuten)
}

// ---------------------------- Zugriff fuer die Web-Arbeiter ----------------------------
pub fn status() -> V {
    let s = st();
    let letzter = match &s.letzter {
        Some(l) => {
            json!({"gestartet": util::iso_zeit(&l.gestartet), "dauerS": l.dauer_s, "geraete": l.geraete, "ok": l.ok, "vorhanden": l.vorhanden, "offline": l.offline, "fehler": l.fehler, "ausloeser": l.ausloeser})
        }
        None => V::Null,
    };
    json!({
        "aus": s.aus,
        "aktiv": s.aktiv,
        "grund": s.grund,
        "laeuft": s.laeuft,
        "ausloeser": s.ausloeser,
        "gestartet": iso_oder_null(&s.gestartet),
        "gesamt": s.gesamt,
        "fertig": s.fertig,
        "naechster": iso_oder_null(&s.naechster),
        "letzter": letzter
    })
}

/// Durchlauf anfordern (wird vom Hauptprogramm innerhalb einer Sekunde gestartet)
pub fn request_lauf(ids: &[i64], alle: bool, von: &str) -> R<()> {
    let mut s = st();
    if s.aus {
        return Err(Err::user(
            "Die Abfrage ist in diesem Server abgeschaltet (Start mit --ohne-abfrage).",
        ));
    }
    if s.laeuft {
        return Err(Err::user(format!(
            "Es laeuft gerade ein Durchlauf ({} von {} Geraeten fertig). Bitte kurz warten.",
            s.fertig, s.gesamt
        )));
    }
    if !s.anfragen.is_empty() {
        return Err(Err::user("Es ist schon ein Durchlauf angefordert."));
    }
    s.anfragen.push_back(Anfrage {
        alle,
        ids: ids.to_vec(),
        von: von.to_string(),
    });
    Ok(())
}

// ---------------------------- Hauptprogramm ----------------------------
pub fn init(aus: bool) {
    let mut s = st();
    s.naechster = Some(util::jetzt() + CDuration::seconds(15));
    if aus {
        s.aus = true;
        s.aktiv = false;
        s.grund = "Der Server wurde mit --ohne-abfrage gestartet.".into();
        drop(s);
        log::info("Die Abfrage der Geraete ist abgeschaltet (--ohne-abfrage).");
        return;
    }
    s.grund = "Startet in Kuerze.".into();
}

/// Nur ein Abfrager gleichzeitig (Sperrdatei im Datenordner, gilt auch zwischen Prozessen)
fn get_sperre() -> bool {
    let mut i = intern();
    if i.sperre {
        return true;
    }
    if let Some(t) = i.naechste_sperre {
        if Instant::now() < t {
            return false;
        }
    }
    if i.sperre_datei.is_none() {
        let pfad = std::path::Path::new(&CFG.ordner()).join("abfrage.lock");
        let _ = std::fs::create_dir_all(CFG.ordner());
        match File::options()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&pfad)
        {
            Ok(f) => i.sperre_datei = Some(f),
            Err(e) => {
                drop(i);
                log::warn(&format!(
                    "Instanzsperre der Abfrage nicht moeglich, die Abfrage laeuft trotzdem: {}",
                    e
                ));
                intern().sperre = true;
                return true;
            }
        }
    }
    let ok = i
        .sperre_datei
        .as_ref()
        .map(|f| f.try_lock().is_ok())
        .unwrap_or(false);
    i.sperre = ok;
    if !ok {
        i.naechste_sperre = Some(Instant::now() + Duration::from_secs(60));
    }
    ok
}

fn set_grund_stufe(text: &str, stufe: &str) {
    let neu = {
        let mut i = intern();
        if i.grund != text {
            i.grund = text.to_string();
            true
        } else {
            false
        }
    };
    if neu {
        log::write(stufe, text);
    }
    st().grund = text.to_string();
}

fn set_grund(text: &str) {
    set_grund_stufe(text, "INFO");
}

/// Wird einmal pro Sekunde vom Hauptprogramm gerufen
pub fn takt() {
    let (aus, laeuft) = {
        let s = st();
        (s.aus, s.laeuft)
    };
    if aus {
        return;
    }
    if laeuft {
        schritt();
        return;
    }
    let anfrage = st().anfragen.pop_front();
    let jetzt = util::jetzt();
    if anfrage.is_none() {
        let naechster = st().naechster;
        if let Some(n) = naechster {
            if jetzt < n {
                return;
            }
        }
    }
    let std = abfrage::standard();
    if anfrage.is_none() && !std.aktiv {
        st().aktiv = false;
        set_grund("Die automatische Abfrage ist in den Einstellungen ausgeschaltet.");
        st().naechster = Some(jetzt + CDuration::seconds(30));
        return;
    }
    if !get_sperre() {
        st().aktiv = false;
        set_grund_stufe("Es laeuft schon eine andere Instanz des Servers, die abfragt (Sperrdatei abfrage.lock). Bitte sie beenden, sonst wird nicht abgefragt.", "WARN");
        st().naechster = Some(jetzt + CDuration::seconds(60));
        return;
    }
    st().aktiv = std.aktiv;
    if std.aktiv {
        set_grund("Die Abfrage laeuft.");
    } else {
        set_grund("Die automatische Abfrage ist ausgeschaltet (nur manuelle Durchlaeufe).");
    }
    start_zyklus(std, anfrage);
}

fn start_zyklus(std: AbfrageStandard, anfrage: Option<Anfrage>) {
    let ausloeser = if anfrage.is_some() {
        "manuell"
    } else {
        "zeitplan"
    };
    let r = (|| -> R<()> {
        let quellen = match &anfrage {
            Some(a) if !a.alle => abfrage::quellen(0, false)?
                .into_iter()
                .filter(|q| a.ids.contains(&q.l("quelle_id")))
                .collect::<Vec<_>>(),
            _ => abfrage::quellen(0, true)?,
        };
        if quellen.is_empty() {
            set_grund_stufe(
                "Es sind keine aktiven Geraete eingetragen (Einstellungen > Geraete).",
                "WARN",
            );
            st().naechster = Some(naechster_abfrage_termin(std.intervall));
            return Ok(());
        }
        let pd = abfrage::profil_daten_aus_db()?;
        if pd.profile.is_empty() {
            set_grund_stufe(
                "Es sind keine SNMP-Profile vorhanden (Einstellungen > SNMP-Profile).",
                "FEHLER",
            );
            st().naechster = Some(naechster_abfrage_termin(std.intervall));
            return Ok(());
        }
        let parallel = std.parallel.clamp(1, quellen.len().max(1) as i64) as usize;
        let mut jobs: Vec<Arc<Job>> = Vec::new();
        for q in &quellen {
            let dev = abfrage::zu_abfrage_geraet(q);
            jobs.push(Arc::new(Job {
                id: dev.id,
                ziel: dev.ziel.clone(),
                dev,
                s: Mutex::new(JobInner {
                    start: None,
                    fertig: false,
                    eingesammelt: false,
                    abgebrochen: false,
                    ergebnis: None,
                }),
            }));
        }
        let l = Arc::new(Lauf {
            std: std.clone(),
            ausloeser: ausloeser.to_string(),
            start: util::jetzt(),
            warteschlange: Mutex::new(jobs.iter().cloned().collect()),
            jobs,
            profile: pd,
            abbruch: AtomicBool::new(false),
            ergebnisse: Mutex::new(Vec::new()),
        });
        intern().lauf = Some(l.clone());
        {
            let mut s = st();
            s.gesamt = l.jobs.len();
            s.fertig = 0;
            s.gestartet = Some(l.start);
            s.ausloeser = ausloeser.to_string();
            s.laeuft = true;
        }
        for _ in 0..parallel {
            start_arbeiter(&l);
        }
        Ok(())
    })();
    if let Err(e) = r {
        log::fehler(&format!(
            "Durchlauf konnte nicht gestartet werden: {}",
            e.msg
        ));
        let alt = intern().lauf.take();
        if let Some(a) = alt {
            a.abbruch.store(true, Ordering::SeqCst);
        }
        st().laeuft = false;
        st().naechster = Some(naechster_abfrage_termin(std.intervall));
    }
}

fn start_arbeiter(l: &Arc<Lauf>) {
    let l2 = l.clone();
    match thread::Builder::new()
        .name("Abfrage".into())
        .stack_size(8 * 1024 * 1024)
        .spawn(move || arbeiter_lauf(l2))
    {
        Ok(h) => {
            let mut i = intern();
            i.threads.retain(|t| !t.is_finished());
            i.threads.push(h);
        }
        Err(e) => log::warn(&format!(
            "Abfrage-Arbeiter konnte nicht gestartet werden: {}",
            e
        )),
    }
}

fn fehler_ergebnis(id: i64, ziel: &str, meldung: &str, dauer_ms: i64) -> V {
    json!({"Id": id, "Ziel": ziel, "Status": "Fehler", "Seriennummer": V::Null, "GeraetId": V::Null, "Meldung": meldung, "Profil": V::Null, "DauerMs": dauer_ms, "Info": V::Null})
}

/// Arbeitsschritt: nimmt Geraete aus der Warteschlange, bis sie leer ist
fn arbeiter_lauf(l: Arc<Lauf>) {
    while !l.abbruch.load(Ordering::SeqCst) && !CFG.stopped() {
        let j = match l
            .warteschlange
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pop_front()
        {
            Some(j) => j,
            None => break,
        };
        j.s.lock().unwrap_or_else(|e| e.into_inner()).start = Some(Instant::now());
        let res = match catch_unwind(AssertUnwindSafe(|| {
            abfrage::invoke_geraet_abfrage(&j.dev, &l.std, &l.profile, true, false)
        })) {
            Ok(r) => r,
            Err(_) => fehler_ergebnis(j.id, &j.ziel, "Interner Fehler bei der Abfrage", 0),
        };
        let mut s = j.s.lock().unwrap_or_else(|e| e.into_inner());
        // Wurde das Geraet wegen Zeitueberschreitung schon gemeldet, ersetzt ein neuer Arbeiter diesen hier: beenden
        if s.abgebrochen {
            break;
        }
        s.ergebnis = Some(res);
        s.fertig = true;
    }
    db::close();
}

/// Fertige Geraete einsammeln, haengende abbrechen, am Ende den Durchlauf abschliessen
fn schritt() {
    let l = match intern().lauf.clone() {
        Some(l) => l,
        None => {
            st().laeuft = false;
            return;
        }
    };
    let zeitlimit = l.std.zeitlimit.max(30);
    for j in &l.jobs {
        let mut res: Option<V> = None;
        let mut ersatz = false;
        {
            let mut s = j.s.lock().unwrap_or_else(|e| e.into_inner());
            if s.eingesammelt {
                continue;
            }
            if s.fertig {
                res = s.ergebnis.clone();
            } else if let Some(start) = s.start {
                if start.elapsed().as_secs() as i64 > zeitlimit {
                    s.abgebrochen = true;
                    s.fertig = true;
                    let r = fehler_ergebnis(
                        j.id,
                        &j.ziel,
                        &format!(
                            "Zeitueberschreitung nach {} s, die Abfrage wurde abgebrochen",
                            zeitlimit
                        ),
                        zeitlimit * 1000,
                    );
                    s.ergebnis = Some(r.clone());
                    res = Some(r);
                    ersatz = true;
                }
            }
            if res.is_some() {
                s.eingesammelt = true;
            }
        }
        let res = match res {
            Some(r) => r,
            None => continue,
        };
        if ersatz
            && !l
                .warteschlange
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .is_empty()
        {
            start_arbeiter(&l); // der haengende Arbeiter wird ersetzt
        }
        let n = {
            let mut e = l.ergebnisse.lock().unwrap_or_else(|e| e.into_inner());
            e.push(res.clone());
            e.len()
        };
        st().fertig = n;
        if let Err(e) = abfrage::set_quelle_status(&res, util::jetzt()) {
            log::warn(&format!(
                "Status von {} nicht gespeichert: {}",
                res.s("Ziel"),
                e.msg
            ));
        }
    }
    let n = l.ergebnisse.lock().unwrap_or_else(|e| e.into_inner()).len();
    if n >= l.jobs.len() {
        abschluss(&l);
    }
}

fn abschluss(l: &Arc<Lauf>) {
    let std = &l.std;
    let erg: Vec<V> = l
        .ergebnisse
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    let dauer = util::jetzt() - l.start;
    let dauer_s = dauer.num_seconds();

    // Zustandsaenderungen je Geraet protokollieren (nicht jeden Durchlauf dieselbe Meldung)
    for r in &erg {
        let status = r.s("Status");
        let gut = status == "OK" || status == "Schon vorhanden";
        let neu = if gut {
            "OK".to_string()
        } else {
            format!("{}|{}", status, r.s("Meldung"))
        };
        let ziel = r.s("Ziel");
        let alt = intern().zustand.get(&ziel.to_lowercase()).cloned();
        if alt.as_deref() != Some(neu.as_str()) {
            if gut {
                if alt.map(|a| !a.is_empty()).unwrap_or(false) {
                    log::info(&format!(
                        "{} wieder in Ordnung ({})",
                        ziel,
                        r.s("Seriennummer")
                    ));
                }
            } else {
                log::warn(&format!("{} {}: {}", ziel, status, r.s("Meldung")));
            }
            intern().zustand.insert(ziel.to_lowercase(), neu);
        }
    }

    let (mut n_ok, mut n_doppel, mut n_off, mut n_fehler) = (0i64, 0i64, 0i64, 0i64);
    // Erreichbarkeit: Geraete, die weder auf Ping noch auf SNMP antworten, und solche, die antworten, deren Abfrage aber scheitert
    let (mut n_unerreichbar, mut n_ohne_daten) = (0i64, 0i64);
    let mut max_ms = 0.0f64;
    for r in &erg {
        let gut = matches!(r.s("Status").as_str(), "OK" | "Schon vorhanden");
        match r.g("Erreichbarkeit").g("Erreichbar").as_bool() {
            Some(false) => n_unerreichbar += 1,
            Some(true) if !gut => n_ohne_daten += 1,
            _ => {}
        }
        match r.s("Status").as_str() {
            "OK" => n_ok += 1,
            "Schon vorhanden" => n_doppel += 1,
            "Nicht erreichbar" => n_off += 1,
            "Fehler" => n_fehler += 1,
            _ => {}
        }
        if r.d("DauerMs") > max_ms {
            max_ms = r.d("DauerMs");
        }
    }
    let laengste = (max_ms / 1000.0).round_ties_even() as i64;
    let lvl = if n_fehler > 0 { "WARN" } else { "INFO" };
    log::write(lvl, &format!("Durchlauf ({}): {} Geraete in {} s (laengstes {} s), gespeichert {}, schon vorhanden {}, nicht erreichbar {}, Fehler {}{}", l.ausloeser, erg.len(), dauer_s, laengste, n_ok, n_doppel, n_off, n_fehler, erreichbarkeit_zusatz(n_unerreichbar, n_ohne_daten)));

    let r = (|| -> R<()> {
        db::exec("INSERT INTO stat_abfrage_lauf (gestartet, dauer_s, geraete, ok, vorhanden, offline, fehler, ausloeser) VALUES (@g, @d, @n, @ok, @v, @o, @f, @a)", &prm! {"g" => util::iso_zeit(&l.start), "d" => dauer_s, "n" => erg.len() as i64, "ok" => n_ok, "v" => n_doppel, "o" => n_off, "f" => n_fehler, "a" => l.ausloeser.clone()})?;
        db::exec(
            "DELETE FROM stat_abfrage_lauf WHERE gestartet < @g",
            &prm! {"g" => util::iso_zeit(&(util::jetzt() - CDuration::days(90)))},
        )?;
        Ok(())
    })();
    if let Err(e) = r {
        log::warn(&format!(
            "Verlauf der Durchlaeufe nicht gespeichert: {}",
            e.msg
        ));
    }

    {
        let mut s = st();
        s.letzter = Some(Letzter {
            gestartet: l.start,
            dauer_s,
            geraete: erg.len() as i64,
            ok: n_ok,
            vorhanden: n_doppel,
            offline: n_off,
            fehler: n_fehler,
            ausloeser: l.ausloeser.clone(),
        });
    }
    cache::clear_daten();

    if dauer.num_seconds() as f64 / 60.0 >= std.intervall as f64 && l.ausloeser == "zeitplan" {
        log::warn(&format!("Der Durchlauf dauerte {:.1} min und damit laenger als das Intervall von {} min. Mehr parallele Abfragen oder ein groesseres Intervall waehlen.", dauer.num_seconds() as f64 / 60.0, std.intervall));
    }

    l.abbruch.store(true, Ordering::SeqCst);
    intern().lauf = None;
    let mut s = st();
    s.laeuft = false;
    s.ausloeser.clear();
    if l.ausloeser == "zeitplan" || s.naechster.map(|n| n <= util::jetzt()).unwrap_or(true) {
        s.naechster = Some(naechster_abfrage_termin(std.intervall));
    }
}

/// Zusatz fuer die Protokollzeile eines Durchlaufs, z. B. " (ohne Antwort auf Ping und SNMP: 3, Antwort, aber keine Daten: 2)"
fn erreichbarkeit_zusatz(unerreichbar: i64, ohne_daten: i64) -> String {
    if unerreichbar == 0 && ohne_daten == 0 {
        return String::new();
    }
    format!(
        " (ohne Antwort auf Ping und SNMP: {}, Antwort, aber keine Daten: {})",
        unerreichbar, ohne_daten
    )
}

/// Beim Beenden des Servers
pub fn stop() {
    if let Some(l) = intern().lauf.clone() {
        l.abbruch.store(true, Ordering::SeqCst);
    }
    let ende = Instant::now() + Duration::from_secs(5);
    while Instant::now() < ende {
        let offen = intern().threads.iter().filter(|t| !t.is_finished()).count();
        if offen == 0 {
            break;
        }
        thread::sleep(Duration::from_millis(200));
    }
    let mut i = intern();
    if let Some(f) = i.sperre_datei.take() {
        if i.sperre {
            let _ = f.unlock();
        }
    }
    i.sperre = false;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn termin_im_raster() {
        let t = naechster_abfrage_termin(5);
        let jetzt = util::jetzt();
        assert!(t > jetzt);
        assert!((t - jetzt).num_seconds() <= 300);
        assert_eq!(t.time().minute() % 5, 0);
        assert_eq!(t.time().second(), 0);
        assert!(naechster_abfrage_termin(0) > jetzt);
    }

    #[test]
    fn anfrage_ohne_abfrage_gesperrt() {
        // Zustand ist global: nur pruefen, dass eine zweite Anfrage abgelehnt wird
        st().aus = false;
        st().laeuft = false;
        st().anfragen.clear();
        request_lauf(&[1], false, "t").unwrap();
        assert!(request_lauf(&[2], false, "t").is_err());
        st().anfragen.clear();
    }
}
