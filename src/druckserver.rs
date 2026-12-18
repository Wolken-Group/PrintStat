//! Druckserver: Erfassung der Druckauftraege aller Benutzer (Active Directory).
//!
//! Quelle ist das Ereignisprotokoll des Druckdienstes (Microsoft-Windows-PrintService/Operational), Ereignis 307
//! "Dokument gedruckt". Der Druckdienst schreibt dort den Besitzer des Auftrags (das Konto, in dem gedruckt wurde), den
//! Rechner des Benutzers, den Drucker, die Seitenzahl (mit Kopien) und die Datenmenge. Das Protokoll ist in Windows
//! standardmaessig ausgeschaltet (Befehl "set-druckserver" schaltet es ein).
//!
//! Die Erfassung laeuft im Hintergrund: Das Hauptprogramm startet in einem festen Abstand (Einstellung) einen Lauf in einem
//! eigenen Thread. Der Lauf liest neue Ereignisse, speichert sie in stat_druckjob (doppelte Ereignisse werden durch einen
//! eindeutigen Schluessel verhindert) und ergaenzt die Benutzer aus dem Active Directory (stat_benutzer).
//!
//! Die Erfassung gibt es nur unter Windows. Auf anderen Systemen bleibt sie ausgeschaltet; alle anderen Auswertungen laufen
//! unveraendert.

use std::collections::HashSet;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use chrono::TimeZone;
use chrono::{Duration as CDur, Local, NaiveDateTime, Utc};

#[allow(unused_imports)]
use crate::util::{self, log, Jx};
use crate::{anmeldung, bail, db, einst, json, prm, Err, Map, R, V};

/// Quelle der Eintraege im Server-Protokoll
const LOG: log::Quelle = log::Quelle("Druckserver");

pub const LOG_NAME: &str = "Microsoft-Windows-PrintService/Operational";
pub const LOG_ADMIN: &str = "Microsoft-Windows-PrintService/Admin";

#[derive(Clone, Default)]
pub struct DruckLetzter {
    pub zeit: Option<NaiveDateTime>,
    pub ok: bool,
    pub meldung: String,
    pub gelesen: i64,
    pub neu: i64,
    pub benutzer: i64,
    pub dauer_s: i64,
}

#[derive(Clone, Default)]
pub struct DruckErgebnis {
    pub ok: bool,
    pub meldung: String,
    pub gelesen: i64,
    pub neu: i64,
    pub benutzer: i64,
    pub ad_anzahl: i64,
    pub dauer_s: i64,
}

#[derive(Clone, Default, Debug)]
pub struct DruckJob {
    pub quelle: String,
    pub record_id: i64,
    pub zeit: NaiveDateTime,
    pub benutzer: String,
    pub client: String,
    pub drucker: String,
    pub port: String,
    pub dokument: Option<String>,
    pub bytes: i64,
    pub seiten: i64,
    pub nr: i64,
}

struct Zustand {
    aus: bool,
    aktiv: bool,
    laeuft: bool,
    anforderung: bool,
    grund: String,
    ad_fehler: String,
    // true: nur einzelne Benutzer waren nicht abfragbar (ad_fehler nennt die Zahl); false: Abfrage insgesamt gescheitert
    ad_teilweise: bool,
    naechster: Option<Instant>,
    naechster_zeit: Option<NaiveDateTime>,
    letzter: Option<DruckLetzter>,
    gesamt_neu: i64,
    letzter_ad: Option<Instant>,
    letztes_aufraeumen: Option<Instant>,
    // laufender Arbeitsschritt
    job_start: Option<Instant>,
    job_ergebnis: Option<Arc<Mutex<Option<DruckErgebnis>>>>,
    job_beendet: bool,
    // Merker fuer Protokolleintraege: Zustaende ("grund", "lauf", "ad") stehen nur bei einer Aenderung im Protokoll
    wechsel: log::Wechsel,
}

static ST: LazyLock<Mutex<Zustand>> = LazyLock::new(|| {
    Mutex::new(Zustand {
        aus: false,
        aktiv: false,
        laeuft: false,
        anforderung: false,
        grund: "Noch nicht gestartet.".into(),
        ad_fehler: String::new(),
        ad_teilweise: false,
        naechster: None,
        naechster_zeit: None,
        letzter: None,
        gesamt_neu: 0,
        letzter_ad: None,
        letztes_aufraeumen: None,
        job_start: None,
        job_ergebnis: None,
        job_beendet: false,
        wechsel: log::Wechsel::default(),
    })
});

fn rechnername() -> String {
    hostname()
}

pub fn hostname() -> String {
    for n in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(h) = std::env::var(n) {
            if !h.is_empty() {
                return h;
            }
        }
    }
    if let Ok(h) = std::fs::read_to_string("/etc/hostname") {
        let h = h.trim().to_string();
        if !h.is_empty() {
            return h;
        }
    }
    "localhost".into()
}

// ---------------------------- Zustand fuer die Web-Arbeiter ----------------------------
pub fn status() -> V {
    let st = ST.lock().unwrap();
    let letzter = st.letzter.as_ref().map(|l| json!({"zeit": l.zeit.map(|z| util::iso_zeit(&z)), "ok": l.ok, "meldung": l.meldung, "gelesen": l.gelesen, "neu": l.neu, "benutzer": l.benutzer, "dauerS": l.dauer_s}));
    json!({
        "aus": st.aus,
        "aktiv": st.aktiv,
        "grund": st.grund,
        "laeuft": st.laeuft,
        "naechster": st.naechster_zeit.map(|z| util::iso_zeit(&z)),
        "letzter": letzter,
        "gesamtNeu": st.gesamt_neu,
        "adFehler": st.ad_fehler,
        "adTeilweise": st.ad_teilweise
    })
}

/// Einen Lauf sofort anfordern (das Hauptprogramm startet ihn innerhalb einer Sekunde)
pub fn request_lauf() -> R<()> {
    let mut st = ST.lock().unwrap();
    if st.aus {
        bail!("Die Erfassung ist in diesem Server nicht verfuegbar.");
    }
    if !einst::get_bool("druckserver.aktiv") {
        bail!("Die Erfassung ist ausgeschaltet (Einstellungen > Druckserver).");
    }
    if st.laeuft {
        bail!("Es laeuft gerade ein Abruf. Bitte kurz warten.");
    }
    st.anforderung = true;
    Ok(())
}

fn set_grund(st: &mut Zustand, text: &str, stufe: log::Stufe) {
    if st.wechsel.geaendert("grund", text) {
        LOG.eintrag(stufe, text);
    }
    st.grund = text.to_string();
}

// ---------------------------- Zeitplan im Hauptprogramm ----------------------------
pub fn init(aus: bool) {
    let mut st = ST.lock().unwrap();
    st.naechster = Some(Instant::now() + Duration::from_secs(25));
    if aus || !cfg!(windows) {
        st.aus = true;
        st.aktiv = false;
        if aus {
            st.grund = "Der Server wurde mit --ohne-druckserver gestartet.".into();
            LOG.info("Die Erfassung der Druckauftraege ist abgeschaltet (--ohne-druckserver).");
        } else {
            st.grund = "Die Erfassung der Druckauftraege gibt es nur unter Windows (Ereignisprotokoll des Druckdienstes).".into();
            LOG.info("Die Erfassung der Druckauftraege ist auf diesem System nicht verfuegbar (nur unter Windows).");
        }
        return;
    }
    st.grund = "Startet in Kuerze.".into();
}

/// Wird einmal pro Sekunde vom Hauptprogramm gerufen
pub fn takt() {
    {
        let st = ST.lock().unwrap();
        if st.aus {
            return;
        }
        if st.laeuft {
            drop(st);
            schritt();
            return;
        }
        let jetzt = Instant::now();
        if !st.anforderung && st.naechster.map(|n| jetzt < n).unwrap_or(false) {
            return;
        }
    }
    let iv = einst::get_int("druckserver.intervall_sekunden", 60).max(10);
    let aktiv = einst::get_bool("druckserver.aktiv");
    {
        let mut st = ST.lock().unwrap();
        st.anforderung = false;
        st.naechster = Some(Instant::now() + Duration::from_secs(iv as u64));
        st.naechster_zeit = Some(util::jetzt() + CDur::seconds(iv));
        if !aktiv {
            st.aktiv = false;
            set_grund(
                &mut st,
                "Die Erfassung ist ausgeschaltet (Einstellungen > Druckserver).",
                log::Stufe::Info,
            );
            return;
        }
        st.aktiv = true;
    }
    start_lauf();
}

fn start_lauf() {
    let slot: Arc<Mutex<Option<DruckErgebnis>>> = Arc::new(Mutex::new(None));
    let slot2 = slot.clone();
    let r = std::thread::Builder::new()
        .name("Druckserver".into())
        .spawn(move || {
            let r = match lauf() {
                Ok(r) => r,
                Err(e) => DruckErgebnis {
                    ok: false,
                    meldung: e.msg,
                    ..Default::default()
                },
            };
            db::close();
            *slot2.lock().unwrap() = Some(r);
        });
    let mut st = ST.lock().unwrap();
    match r {
        Ok(_) => {
            st.job_ergebnis = Some(slot);
            st.job_start = Some(Instant::now());
            st.job_beendet = false;
            st.laeuft = true;
        }
        Err(e) => {
            LOG.fehler(&format!("Der Abruf konnte nicht gestartet werden: {}", e));
            st.laeuft = false;
        }
    }
}

fn schritt() {
    let (slot, start) = {
        let st = ST.lock().unwrap();
        (st.job_ergebnis.clone(), st.job_start)
    };
    let slot = match slot {
        Some(s) => s,
        None => {
            ST.lock().unwrap().laeuft = false;
            return;
        }
    };
    let res = slot.lock().unwrap().clone();
    let res = match res {
        Some(r) => r,
        None => {
            if start.map(|s| s.elapsed().as_secs() > 900).unwrap_or(false) {
                LOG.warn("Der Abruf dauerte laenger als 15 Minuten und wurde aufgegeben.");
                let mut st = ST.lock().unwrap();
                st.letzter = Some(DruckLetzter {
                    zeit: Some(util::jetzt()),
                    ok: false,
                    meldung: "Zeitueberschreitung nach 15 Minuten".into(),
                    dauer_s: 900,
                    ..Default::default()
                });
                st.job_ergebnis = None;
                st.laeuft = false;
            }
            return;
        }
    };
    let mut st = ST.lock().unwrap();
    st.job_ergebnis = None;
    st.laeuft = false;
    st.letzter = Some(DruckLetzter {
        zeit: Some(util::jetzt()),
        ok: res.ok,
        meldung: res.meldung.clone(),
        gelesen: res.gelesen,
        neu: res.neu,
        benutzer: res.benutzer,
        dauer_s: res.dauer_s,
    });
    st.gesamt_neu += res.neu;
    if res.neu > 0 {
        // Neue Druckauftraege veraendern die Aufteilung nach Druckweg: Auswertungen neu rechnen
        crate::util::cache::clear_daten();
    }

    // Protokoll: Fehler und Zustandswechsel, nicht jeder Abruf
    if res.ok {
        if st.wechsel.geaendert("lauf", "ok") {
            LOG.info(&format!(
                "Erfassung laeuft ({} Ereignisse gelesen, {} neue Druckauftraege).",
                res.gelesen, res.neu
            ));
        }
        set_grund(&mut st, "Die Erfassung laeuft.", log::Stufe::Info);
        // Hinweis zum Active Directory nur bei Aenderung melden (er kehrt alle 10 Minuten wieder, solange das Problem besteht)
        if !res.meldung.is_empty() {
            if st.wechsel.geaendert("ad", &res.meldung) {
                LOG.warn(&res.meldung);
            }
        } else if res.ad_anzahl > 0 {
            st.wechsel.vergessen("ad");
        }
    } else {
        if st
            .wechsel
            .geaendert("lauf", &format!("fehler|{}", res.meldung))
        {
            LOG.fehler(&res.meldung);
        }
        st.grund = res.meldung;
    }
}

pub fn stop() {
    let ende = Instant::now() + Duration::from_secs(5);
    while Instant::now() < ende && ST.lock().unwrap().laeuft {
        let slot = ST.lock().unwrap().job_ergebnis.clone();
        if slot.map(|s| s.lock().unwrap().is_some()).unwrap_or(true) {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

// ---------------------------- Hilfen ----------------------------
/// Kontoname vereinheitlichen: ohne Domaene, kleingeschrieben (so wie sAMAccountName in der Datenbank steht)
pub fn norm_benutzer(name: &str) -> String {
    let mut n = name.trim().to_string();
    if let Some(bs) = n.rfind('\\') {
        n = n[bs + 1..].to_string();
    }
    if let Some(at) = n.find('@') {
        if at > 0 {
            n.truncate(at);
        }
    }
    n = util::ersetze(&n, r"[\x00-\x1f]", "").trim().to_string();
    if n.chars().count() > 100 {
        n = n.chars().take(100).collect();
    }
    n.to_lowercase()
}

pub fn kurz_text(text: &str, max: usize) -> String {
    let t = util::ersetze(text, r"[\x00-\x1f]", " ").trim().to_string();
    if t.chars().count() > max {
        t.chars().take(max).collect()
    } else {
        t
    }
}

fn ausgeschlossen(benutzer: &str, muster: &[String]) -> bool {
    muster
        .iter()
        .any(|m| !m.is_empty() && util::like(benutzer, &m.to_lowercase()).unwrap_or(false))
}

// ---------------------------- Ereignisse lesen ----------------------------
fn xml_text(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

/// Ein Ereignis 307 (XML) in einen Datensatz umwandeln. Eigenschaften (UserData/DocumentPrinted/Param1-8):
/// 1 Auftragsnummer, 2 Dokument, 3 Benutzer, 4 Rechner, 5 Drucker, 6 Anschluss, 7 Bytes, 8 Seiten.
/// Liefert None, wenn das Ereignis nicht passt.
pub fn job_aus_xml(xml: &str, quelle: &str, mit_dokument: bool) -> Option<DruckJob> {
    let param = |n: usize| -> Option<String> {
        let rx = util::rx_opt(
            &format!(r"<Param{0}(?:\s[^>]*)?>(.*?)</Param{0}>", n),
            false,
        );
        rx.captures(xml).map(|m| xml_text(&m[1]))
    };
    let p: Vec<String> = (1..=8).map(|i| param(i).unwrap_or_default()).collect();
    if (1..=8).any(|i| param(i).is_none()) {
        return None;
    }
    let benutzer = norm_benutzer(&p[2]);
    if benutzer.is_empty() {
        return None;
    }
    let sys_zeit = util::rx_opt(r#"<TimeCreated[^>]*SystemTime=['"]([^'"]+)['"]"#, false)
        .captures(xml)
        .map(|m| m[1].to_string());
    let zeit = sys_zeit
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(&t).ok())
        .map(|d| d.with_timezone(&Local).naive_local())
        .unwrap_or_else(util::jetzt);
    let zeit = zeit.with_nanosecond_zero();
    let nr = util::l(&V::String(p[0].clone()));
    let bytes = util::l(&V::String(p[6].clone())).max(0);
    let seiten = util::l(&V::String(p[7].clone())).clamp(0, 2_000_000);
    let rid = util::rx_opt(r"<EventRecordID>(\d+)</EventRecordID>", false)
        .captures(xml)
        .map(|m| m[1].parse::<i64>().unwrap_or(0))
        .unwrap_or(0);
    let client = p[3].trim_start_matches('\\').trim().to_string();
    Some(DruckJob {
        quelle: quelle.to_string(),
        record_id: rid,
        zeit,
        benutzer,
        client: kurz_text(&client, 150),
        drucker: kurz_text(&p[4], 150),
        port: kurz_text(&p[5], 150),
        dokument: if mit_dokument {
            Some(kurz_text(&p[1], 500))
        } else {
            None
        },
        bytes,
        seiten,
        nr,
    })
}

trait ZeitRunden {
    fn with_nanosecond_zero(self) -> Self;
}
impl ZeitRunden for NaiveDateTime {
    fn with_nanosecond_zero(self) -> Self {
        use chrono::Timelike;
        self.with_nanosecond(0).unwrap_or(self)
    }
}

#[cfg(windows)]
mod evt {
    //! Ereignisprotokoll lesen (wevtapi).
    use std::ptr::null_mut;

    #[link(name = "wevtapi")]
    extern "system" {
        fn EvtQuery(session: isize, path: *const u16, query: *const u16, flags: u32) -> isize;
        fn EvtNext(
            result_set: isize,
            size: u32,
            events: *mut isize,
            timeout: u32,
            flags: u32,
            returned: *mut u32,
        ) -> i32;
        fn EvtRender(
            context: isize,
            fragment: isize,
            flags: u32,
            buffer_size: u32,
            buffer: *mut u16,
            used: *mut u32,
            count: *mut u32,
        ) -> i32;
        fn EvtClose(h: isize) -> i32;
    }

    pub enum Fehler {
        KeinProtokoll,
        Zugriff,
        Anders(String),
    }

    fn letzter_fehler() -> i32 {
        std::io::Error::last_os_error().raw_os_error().unwrap_or(0)
    }

    fn breit(t: &str) -> Vec<u16> {
        t.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Ereignisse (XML) in aufsteigender Reihenfolge, hoechstens max.
    pub fn lesen(
        kanal: &str,
        xpath: &str,
        max: usize,
        rueckwaerts: bool,
    ) -> Result<Vec<String>, Fehler> {
        const CHANNEL_PATH: u32 = 0x1;
        const FORWARD: u32 = 0x100;
        const REVERSE: u32 = 0x200;
        let k = breit(kanal);
        let q = breit(xpath);
        let h = unsafe {
            EvtQuery(
                0,
                k.as_ptr(),
                q.as_ptr(),
                CHANNEL_PATH | if rueckwaerts { REVERSE } else { FORWARD },
            )
        };
        if h == 0 {
            return match letzter_fehler() {
                15007 | 15011 => Err(Fehler::KeinProtokoll),
                5 => Err(Fehler::Zugriff),
                e => Err(Fehler::Anders(format!(
                    "Das Ereignisprotokoll konnte nicht gelesen werden (Fehler {}).",
                    e
                ))),
            };
        }
        let mut liste: Vec<String> = Vec::new();
        let mut fehler: Option<Fehler> = None;
        'aussen: while liste.len() < max {
            let mut ev = [0isize; 64];
            let mut n: u32 = 0;
            let ok = unsafe { EvtNext(h, 64, ev.as_mut_ptr(), 2000, 0, &mut n) };
            if ok == 0 {
                match letzter_fehler() {
                    259 | 1460 => {}
                    5 => fehler = Some(Fehler::Zugriff),
                    e => {
                        fehler = Some(Fehler::Anders(format!(
                            "Das Ereignisprotokoll konnte nicht gelesen werden (Fehler {}).",
                            e
                        )))
                    }
                }
                break;
            }
            for i in 0..n as usize {
                if liste.len() < max {
                    if let Some(x) = render(ev[i]) {
                        liste.push(x);
                    }
                }
                unsafe { EvtClose(ev[i]) };
                if liste.len() >= max && i + 1 < n as usize {
                    for r in ev.iter().take(n as usize).skip(i + 1) {
                        unsafe { EvtClose(*r) };
                    }
                    break 'aussen;
                }
            }
        }
        unsafe { EvtClose(h) };
        match fehler {
            Some(f) => Err(f),
            None => Ok(liste),
        }
    }

    fn render(ev: isize) -> Option<String> {
        const RENDER_XML: u32 = 1;
        let mut size: u32 = 8192;
        for _ in 0..3 {
            let mut buf: Vec<u16> = vec![0; (size as usize) / 2 + 2];
            let mut used: u32 = 0;
            let mut cnt: u32 = 0;
            let ok = unsafe {
                EvtRender(
                    0,
                    ev,
                    RENDER_XML,
                    size,
                    buf.as_mut_ptr(),
                    &mut used,
                    &mut cnt,
                )
            };
            if ok != 0 {
                let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
                return Some(String::from_utf16_lossy(&buf[..len]));
            }
            if letzter_fehler() == 122 {
                size = used.max(size * 2);
            } else {
                return None;
            }
        }
        let _ = null_mut::<u8>();
        None
    }
}

/// Ereignisse eines Protokolls als XML. xpath leer = alle. rueckwaerts = neueste zuerst.
#[cfg(windows)]
pub fn lese_kanal(kanal: &str, xpath: &str, max: usize, rueckwaerts: bool) -> R<Vec<String>> {
    let xp = if xpath.is_empty() { "*" } else { xpath };
    match evt::lesen(kanal, xp, max, rueckwaerts) {
        Ok(l) => Ok(l),
        Err(evt::Fehler::KeinProtokoll) => bail!("Das Ereignisprotokoll des Druckdienstes gibt es auf diesem Rechner nicht. Die Erfassung muss auf dem Druckserver laufen (Rolle Druck- und Dokumentdienste)."),
        Err(evt::Fehler::Zugriff) => bail!("Zugriff auf das Ereignisprotokoll des Druckdienstes verweigert. Das Konto des Servers muss lokaler Administrator oder Mitglied der Gruppe \"Ereignisprotokollleser\" (Event Log Readers) sein."),
        Err(evt::Fehler::Anders(m)) => Err(Err::other(m)),
    }
}

#[cfg(not(windows))]
pub fn lese_kanal(_kanal: &str, _xpath: &str, _max: usize, _rueckwaerts: bool) -> R<Vec<String>> {
    Err(Err::user(
        "Das Ereignisprotokoll des Druckdienstes gibt es nur unter Windows.",
    ))
}

fn lese_ereignisse(ab: NaiveDateTime, max: usize) -> R<Vec<String>> {
    let utc = Local
        .from_local_datetime(&ab)
        .earliest()
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_else(|| Utc::now() - CDur::days(1));
    let xp = format!(
        "*[System[(EventID=307) and TimeCreated[@SystemTime>='{}']]]",
        utc.format("%Y-%m-%dT%H:%M:%S%.3fZ")
    );
    lese_kanal(LOG_NAME, &xp, max, false)
}

// ---------------------------- Speichern ----------------------------
/// Mehrere Auftraege in einer Anweisung (je 100). ON CONFLICT DO NOTHING ueberspringt schon vorhandene Ereignisse
/// (eindeutiger Schluessel quelle + record_id + zeit). Ergebnis: Anzahl der neu gespeicherten Auftraege.
fn save_jobs(jobs: &[DruckJob]) -> R<i64> {
    let mut neu = 0;
    for teil in jobs.chunks(100) {
        let mut teile = Vec::new();
        let mut par: Map<String, V> = Map::new();
        for (k, j) in teil.iter().enumerate() {
            teile.push(format!(
                "(@q{k}, @r{k}, @z{k}, @u{k}, @c{k}, @d{k}, @o{k}, @t{k}, @b{k}, @s{k}, @n{k})"
            ));
            par.insert(format!("q{k}"), j.quelle.clone().into());
            par.insert(format!("r{k}"), j.record_id.into());
            par.insert(format!("z{k}"), util::iso_zeit(&j.zeit).into());
            par.insert(format!("u{k}"), j.benutzer.clone().into());
            par.insert(format!("c{k}"), j.client.clone().into());
            par.insert(format!("d{k}"), j.drucker.clone().into());
            par.insert(format!("o{k}"), j.port.clone().into());
            par.insert(
                format!("t{k}"),
                j.dokument.clone().map(V::String).unwrap_or(V::Null),
            );
            par.insert(format!("b{k}"), j.bytes.into());
            par.insert(format!("s{k}"), j.seiten.into());
            par.insert(format!("n{k}"), j.nr.into());
        }
        let sql = format!("INSERT INTO stat_druckjob (quelle, record_id, zeit, benutzer, client, drucker, port, dokument, bytes, seiten, druckjob_nr) VALUES {} ON CONFLICT DO NOTHING", teile.join(", "));
        neu += db::exec(&sql, &par)? as i64;
    }
    Ok(neu)
}

/// Ereignisse lesen und speichern. Ergebnis: (gelesen, neu, verschiedene Benutzer im Abruf)
fn import_ereignisse() -> R<(i64, i64, i64)> {
    let quelle = rechnername();
    let aufbew = einst::get_int("druckserver.aufbewahrung_tage", 180);
    let mit_dok = einst::get_bool("druckserver.dokumentnamen");
    let ausschluss: Vec<String> = util::teile(&einst::get("druckserver.ausschluss"), r"[\r\n]+")
        .into_iter()
        .map(|m| m.trim().to_string())
        .filter(|m| !m.is_empty())
        .collect();

    let letzte = db::scalar(
        "SELECT MAX(zeit) FROM stat_druckjob WHERE quelle = @q",
        &prm! {"q" => quelle.clone()},
    )?;
    let mut ab = match util::zeit(&letzte) {
        None => {
            // Erster Abruf: alles, was das Protokoll noch hat, hoechstens die Aufbewahrungszeit
            let tage = if aufbew > 0 { aufbew } else { 3650 };
            util::jetzt() - CDur::days(tage)
        }
        Some(lz) => lz - CDur::minutes(2),
    };
    let (mut gelesen, mut neu) = (0, 0);
    let mut benutzer: HashSet<String> = HashSet::new();
    for _runde in 0..25 {
        let ev = lese_ereignisse(ab, 2000)?;
        if ev.is_empty() {
            break;
        }
        let mut jobs = Vec::new();
        let mut letzte_zeit = ab;
        for e in &ev {
            gelesen += 1;
            let j = match job_aus_xml(e, &quelle, mit_dok) {
                Some(j) => j,
                None => continue,
            };
            if j.zeit > letzte_zeit {
                letzte_zeit = j.zeit;
            }
            if ausgeschlossen(&j.benutzer, &ausschluss) {
                continue;
            }
            benutzer.insert(j.benutzer.to_lowercase());
            jobs.push(j);
        }
        if !jobs.is_empty() {
            neu += save_jobs(&jobs)?;
        }
        if ev.len() < 2000 {
            break;
        }
        ab = if letzte_zeit <= ab {
            ab + CDur::seconds(1)
        } else {
            letzte_zeit
        };
    }
    Ok((gelesen, neu, benutzer.len() as i64))
}

// ---------------------------- Active Directory ----------------------------
/// Organisationseinheiten aus dem Distinguished Name, von aussen nach innen: "Zentrale / Team".
pub fn ou_pfad(dn: &str) -> String {
    let mut ou: Vec<String> = Vec::new();
    // an Kommas teilen, die nicht mit einem Rueckstrich maskiert sind
    let mut teile: Vec<String> = Vec::new();
    let mut akt = String::new();
    let mut vorher = '\0';
    for c in dn.chars() {
        if c == ',' && vorher != '\\' {
            teile.push(std::mem::take(&mut akt));
        } else {
            akt.push(c);
        }
        vorher = c;
    }
    teile.push(akt);
    for t in teile {
        let s = t.trim();
        if s.len() >= 3 && s[..3].eq_ignore_ascii_case("OU=") {
            ou.push(s[3..].replace("\\,", ","));
        }
    }
    ou.reverse();
    ou.join(" / ")
}

/// Meldung eines PowerShell-Fehlers fuer die Oberflaeche kuerzen: ohne die Stelle im Skript ("In Zeile:11 Zeichen:3 + ..."),
/// ohne die Huelle der Ausnahme (`Ausnahme beim Aufrufen von "FindOne" mit 0 Argument(en): "Text"`), einzeilig, hoechstens
/// 300 Zeichen.
fn ad_meldung_kuerzen(roh: &str) -> String {
    let mut t = roh.trim();
    for marke in ["In Zeile:", "At line:"] {
        if let Some(p) = t.find(marke) {
            t = &t[..p];
        }
    }
    let einzeilig = t.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut m = einzeilig.as_str();
    let umhuellt = m.starts_with("Ausnahme beim Aufrufen") || m.starts_with("Exception calling");
    if umhuellt {
        if let Some(p) = m.find("): \"") {
            let innen = &m[p + 4..];
            m = innen.strip_suffix('"').unwrap_or(innen).trim();
        }
    }
    if m.is_empty() {
        return "Unbekannter Fehler.".into();
    }
    if m.chars().count() > 300 {
        let kurz: String = m.chars().take(300).collect();
        return format!("{}...", kurz.trim_end());
    }
    m.to_string()
}

#[derive(Default, Clone)]
struct AdEintrag {
    gefunden: bool,
    anzeige: String,
    mail: String,
    abt: String,
    titel: String,
    ou: String,
    deaktiviert: bool,
    /// Die Abfrage dieses Benutzers ist gescheitert (Verzeichnis nicht erreichbar); leer = Abfrage hat geklappt
    fehler: String,
}

/// Benutzer im Active Directory suchen. Die Abfrage laeuft unter dem Konto des Servers (Windows, ADSI) und braucht deshalb
/// weder Kennwort noch Einstellung. Nur unter Windows.
#[cfg(windows)]
fn ad_abfragen(namen: &[String]) -> Result<Vec<AdEintrag>, String> {
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Command, Stdio};
    let eingabe: Vec<V> = namen.iter().map(|n| json!({"n": n, "f": format!("(&(objectCategory=person)(objectClass=user)(sAMAccountName={}))", anmeldung::ldap_filter_wert(n))})).collect();
    // Jeder Benutzer wird einzeln abgefragt: Ein Fehler (Domaenencontroller kurz nicht erreichbar) bricht nicht den ganzen Stapel ab.
    // Je Benutzer bis zu drei Versuche mit einem neuen Suchobjekt (es sucht sich dabei einen erreichbaren Controller). Scheitern zwei
    // Benutzer hintereinander, ist das Verzeichnis nicht erreichbar: Der Rest des Stapels wird nicht mehr versucht.
    const SKRIPT: &str = r#"$ErrorActionPreference = 'Stop'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$roh = [Console]::In.ReadToEnd()
$liste = @($roh | ConvertFrom-Json)
$aus = @()
$serie = 0
$abbruch = ''
foreach ($e in $liste) {
  if ($abbruch -ne '') { $aus += [pscustomobject]@{ gefunden = $false; fehler = $abbruch } ; continue }
  $r = $null
  $fehler = ''
  for ($v = 1; $v -le 3; $v++) {
    $s = $null
    try {
      $s = New-Object System.DirectoryServices.DirectorySearcher
      $s.Filter = $e.f
      $s.PageSize = 2
      [void]$s.PropertiesToLoad.AddRange(@('displayName','cn','mail','department','title','distinguishedName','userAccountControl'))
      $r = $s.FindOne()
      $fehler = ''
      break
    } catch {
      $x = $_.Exception
      while ($x.InnerException -ne $null) { $x = $x.InnerException }
      $fehler = ($x.Message -replace '\s+', ' ').Trim()
      if ($fehler -eq '') { $fehler = 'Unbekannter Fehler.' }
      if ($v -lt 3) { Start-Sleep -Seconds (2 * $v) }
    } finally {
      if ($s -ne $null) { $s.Dispose() }
    }
  }
  if ($fehler -ne '') {
    $serie++
    if ($serie -ge 2) { $abbruch = $fehler }
    $aus += [pscustomobject]@{ gefunden = $false; fehler = $fehler }
    continue
  }
  $serie = 0
  if ($r -eq $null) { $aus += [pscustomobject]@{ gefunden = $false; fehler = '' } ; continue }
  $p = $r.Properties
  $g = { param($n) if ($p[$n].Count -gt 0) { [string]$p[$n][0] } else { '' } }
  $aus += [pscustomobject]@{ gefunden = $true; fehler = ''; anzeige = (& $g 'displayname'); cn = (& $g 'cn'); mail = (& $g 'mail'); abt = (& $g 'department'); titel = (& $g 'title'); dn = (& $g 'distinguishedname'); uac = (& $g 'useraccountcontrol') }
}
ConvertTo-Json -InputObject @($aus) -Compress -Depth 4
"#;
    let mut kind = Command::new(crate::util::systemprogramm("powershell.exe"))
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            SKRIPT,
        ])
        .creation_flags(0x0800_0000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("PowerShell konnte nicht gestartet werden: {}", e))?;
    kind.stdin
        .take()
        .unwrap()
        .write_all(serde_json::to_string(&eingabe).unwrap().as_bytes())
        .map_err(|e| e.to_string())?;
    let o = kind.wait_with_output().map_err(|e| e.to_string())?;
    if !o.status.success() {
        let e = String::from_utf8_lossy(&o.stderr).trim().to_string();
        return Err(if e.is_empty() {
            "Die Abfrage des Active Directory ist fehlgeschlagen.".into()
        } else {
            ad_meldung_kuerzen(&e)
        });
    }
    let text = String::from_utf8_lossy(&o.stdout)
        .trim()
        .trim_start_matches('\u{feff}')
        .to_string();
    let v: V = serde_json::from_str(&text)
        .map_err(|e| format!("Die Antwort des Active Directory ist nicht lesbar: {}", e))?;
    let arr = match v {
        V::Array(a) => a,
        x => vec![x],
    };
    Ok(arr
        .iter()
        .map(|x| {
            let fehler = x.s("fehler");
            if !fehler.is_empty() {
                return AdEintrag {
                    fehler,
                    ..Default::default()
                };
            }
            if !x.b("gefunden") {
                return AdEintrag::default();
            }
            let mut anzeige = x.s("anzeige");
            if anzeige.is_empty() {
                anzeige = x.s("cn");
            }
            let uac: i64 = x.s("uac").parse().unwrap_or(0);
            AdEintrag {
                gefunden: true,
                anzeige,
                mail: x.s("mail"),
                abt: x.s("abt"),
                titel: x.s("titel"),
                ou: ou_pfad(&x.s("dn")),
                deaktiviert: uac & 2 != 0,
                fehler: String::new(),
            }
        })
        .collect())
}

#[cfg(not(windows))]
fn ad_abfragen(_namen: &[String]) -> Result<Vec<AdEintrag>, String> {
    let _ = anmeldung::ldap_filter_wert("");
    Err("Der Abgleich mit dem Active Directory gibt es nur unter Windows.".into())
}

/// Liefert die Zahl der gespeicherten Benutzer und einen Hinweis, wenn einzelne Benutzer nicht abfragbar waren (sonst leer).
/// Gescheiterte Benutzer werden nicht gespeichert, damit der naechste Lauf sie erneut abfragt (nicht als "nicht gefunden").
/// Scheitert die Abfrage insgesamt, ist das Ergebnis ein Fehler.
fn update_benutzer_ad(max: i64) -> R<(i64, String)> {
    let tage = einst::get_int("druckserver.ad_tage", 7).max(1);
    let grenze = util::jetzt() - CDur::days(tage);
    let seit = util::jetzt() - CDur::days(90);
    let rows = db::rows(
        &format!("SELECT j.benutzer FROM (SELECT DISTINCT benutzer FROM stat_druckjob WHERE zeit >= @s) j LEFT JOIN stat_benutzer b ON b.benutzer = j.benutzer WHERE b.benutzer IS NULL OR b.aktualisiert IS NULL OR b.aktualisiert < @g LIMIT {}", max),
        &prm! {"s" => util::iso_zeit(&seit), "g" => util::iso_zeit(&grenze)},
    )?;
    if rows.is_empty() {
        return Ok((0, String::new()));
    }
    let namen: Vec<String> = rows.iter().map(|r| util::s(&r[0])).collect();
    let ad_gescheitert = |m: String| {
        let mut st = ST.lock().unwrap();
        st.ad_fehler = m.clone();
        st.ad_teilweise = false;
        Err::other(m)
    };
    let erg = match ad_abfragen(&namen) {
        Ok(e) => e,
        Err(m) => return Err(ad_gescheitert(ad_meldung_kuerzen(&m))),
    };
    let gescheitert = erg.iter().filter(|e| !e.fehler.is_empty()).count();
    if gescheitert > 0 && gescheitert == erg.len() {
        return Err(ad_gescheitert(ad_meldung_kuerzen(&erg[0].fehler)));
    }
    let mut hinweis = String::new();
    {
        let mut st = ST.lock().unwrap();
        if gescheitert == 0 {
            st.ad_fehler.clear();
            st.ad_teilweise = false;
        } else {
            let grund = erg
                .iter()
                .find(|e| !e.fehler.is_empty())
                .map(|e| ad_meldung_kuerzen(&e.fehler))
                .unwrap_or_default();
            hinweis = format!(
                "Bei {} von {} Benutzern ist die Abfrage fehlgeschlagen: {}",
                gescheitert,
                erg.len(),
                grund
            );
            st.ad_fehler = hinweis.clone();
            st.ad_teilweise = true;
        }
    }
    let mut n = 0;
    for (name, e) in namen.iter().zip(erg.iter()) {
        if !e.fehler.is_empty() {
            continue;
        }
        let status = if !e.gefunden {
            "nicht gefunden"
        } else if e.deaktiviert {
            "deaktiviert"
        } else {
            "ok"
        };
        db::exec(
            "INSERT INTO stat_benutzer (benutzer, anzeigename, email, abteilung, titel, ou, ad_status, aktualisiert) VALUES (@b, @a, @e, @d, @t, @o, @s, @z) ON CONFLICT (benutzer) DO UPDATE SET anzeigename = EXCLUDED.anzeigename, email = EXCLUDED.email, abteilung = EXCLUDED.abteilung, titel = EXCLUDED.titel, ou = EXCLUDED.ou, ad_status = EXCLUDED.ad_status, aktualisiert = EXCLUDED.aktualisiert",
            &prm! {"b" => name.clone(), "a" => kurz_text(&e.anzeige, 200), "e" => kurz_text(&e.mail, 200), "d" => kurz_text(&e.abt, 200), "t" => kurz_text(&e.titel, 200), "o" => kurz_text(&e.ou, 400), "s" => status, "z" => util::iso_zeit(&util::jetzt())},
        )?;
        n += 1;
    }
    Ok((n, hinweis))
}

// ---------------------------- Aufbewahrung ----------------------------
fn remove_alte_jobs() -> R<u64> {
    let tage = einst::get_int("druckserver.aufbewahrung_tage", 180);
    if tage <= 0 {
        return Ok(0);
    }
    let grenze = util::heute() - CDur::days(tage);
    let n = db::exec(
        "DELETE FROM stat_druckjob WHERE zeit < @g",
        &prm! {"g" => format!("{} 00:00:00", util::tag_text(&grenze))},
    )?;
    db::exec0("DELETE FROM stat_benutzer WHERE NOT EXISTS (SELECT 1 FROM stat_druckjob j WHERE j.benutzer = stat_benutzer.benutzer)")?;
    Ok(n)
}

// ---------------------------- Ein Lauf (im Arbeitsschritt) ----------------------------
fn lauf() -> R<DruckErgebnis> {
    let start = Instant::now();
    let mut res = DruckErgebnis {
        ok: true,
        ..Default::default()
    };
    let (gelesen, neu, benutzer) = import_ereignisse()?;
    res.gelesen = gelesen;
    res.neu = neu;
    res.benutzer = benutzer;

    // Benutzer aus dem Active Directory ergaenzen: nach neuen Auftraegen sofort, sonst hoechstens alle 30 Minuten.
    // Nach einem Fehler (Controller nicht erreichbar) wird fruehestens nach 10 Minuten erneut versucht.
    if einst::get_bool("druckserver.ad_abgleich") {
        let (seit, ad_fehler) = {
            let st = ST.lock().unwrap();
            (
                st.letzter_ad
                    .map(|l| l.elapsed().as_secs_f64() / 60.0)
                    .unwrap_or(1e9),
                !st.ad_fehler.is_empty() && !st.ad_teilweise,
            )
        };
        let mut faellig = seit >= 30.0 || (res.neu > 0 && seit >= 1.0);
        if ad_fehler && seit < 10.0 {
            faellig = false;
        }
        if faellig {
            ST.lock().unwrap().letzter_ad = Some(Instant::now());
            match update_benutzer_ad(60) {
                Ok((n, hinweis)) => {
                    res.ad_anzahl = n;
                    if !hinweis.is_empty() {
                        res.meldung = format!(
                            "Abgleich mit dem Active Directory unvollstaendig: {}",
                            hinweis
                        );
                    }
                }
                Err(e) => {
                    res.meldung = format!(
                        "Abgleich mit dem Active Directory nicht moeglich: {}",
                        e.msg
                    )
                }
            }
        }
    }

    // Freigegebene Drucker dieses Rechners mit der Geraeteliste abgleichen, hoechstens alle 15 Minuten
    if let Err(e) = crate::druckerzuordnung::update_freigaben(900) {
        LOG.warn(&format!(
            "Die freigegebenen Drucker konnten nicht abgeglichen werden: {}",
            e.msg
        ));
    }

    // Alte Auftraege einmal am Tag loeschen
    let faellig = ST
        .lock()
        .unwrap()
        .letztes_aufraeumen
        .map(|l| l.elapsed().as_secs() >= 86400)
        .unwrap_or(true);
    if faellig {
        ST.lock().unwrap().letztes_aufraeumen = Some(Instant::now());
        if let Err(e) = remove_alte_jobs() {
            LOG.warn(&format!(
                "Alte Auftraege konnten nicht geloescht werden: {}",
                e.msg
            ));
        }
    }
    res.dauer_s = start.elapsed().as_secs() as i64;
    Ok(res)
}

// ---------------------------- Zustand des Ereignisprotokolls (fuer die Oberflaeche) ----------------------------
/// zustand: ok | aus (Protokoll nicht aktiviert) | klein (unter 20 MB) | fehlt (kein Druckserver) | zugriff | fehler | nur_windows
pub fn log_info() -> V {
    let mut r = json!({"name": LOG_NAME, "zustand": "ok", "aktiviert": false, "maxMb": 0.0, "groesseMb": null, "anzahl": null, "fehler": ""});
    #[cfg(not(windows))]
    {
        r["zustand"] = "nur_windows".into();
        r
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let wevt = |args: &[&str]| {
            std::process::Command::new(crate::util::systemprogramm("wevtutil.exe"))
                .args(args)
                .creation_flags(0x0800_0000)
                .output()
        };
        let o = match wevt(&["gl", LOG_NAME]) {
            Ok(o) => o,
            Err(e) => {
                r["zustand"] = "fehler".into();
                r["fehler"] = e.to_string().into();
                return r;
            }
        };
        let text =
            String::from_utf8_lossy(&o.stdout).to_string() + &String::from_utf8_lossy(&o.stderr);
        if !o.status.success() {
            if text.contains("15007")
                || util::is_match(&text, "(?i)not found|nicht gefunden|konnte nicht gefunden")
            {
                r["zustand"] = "fehlt".into();
            } else if text.contains("Zugriff")
                || text.to_lowercase().contains("access is denied")
                || text.contains("5)")
            {
                r["zustand"] = "zugriff".into();
            } else {
                r["zustand"] = "fehler".into();
                r["fehler"] = text.trim().into();
            }
            return r;
        }
        let wert = |t: &str, k: &str| -> Option<String> {
            for z in t.lines() {
                if let Some(p) = z.find(':') {
                    if z[..p].trim().eq_ignore_ascii_case(k) {
                        return Some(z[p + 1..].trim().to_string());
                    }
                }
            }
            None
        };
        let aktiviert = wert(&text, "enabled")
            .map(|w| w.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        let max_mb = wert(&text, "maxSize")
            .and_then(|w| w.parse::<f64>().ok())
            .map(|b| (b / 1048576.0 * 10.0).round() / 10.0)
            .unwrap_or(0.0);
        r["aktiviert"] = aktiviert.into();
        r["maxMb"] = json!(max_mb);
        if let Ok(o2) = wevt(&["gli", LOG_NAME]) {
            let t2 = String::from_utf8_lossy(&o2.stdout).to_string();
            if let Some(b) = wert(&t2, "fileSize").and_then(|w| w.parse::<f64>().ok()) {
                r["groesseMb"] = json!((b / 1048576.0 * 10.0).round() / 10.0);
            }
            if let Some(n) = wert(&t2, "numberOfLogRecords").and_then(|w| w.parse::<i64>().ok()) {
                r["anzahl"] = json!(n);
            }
        }
        if !aktiviert {
            r["zustand"] = "aus".into();
        } else if max_mb < 20.0 {
            r["zustand"] = "klein".into();
        }
        r
    }
}

pub fn status_daten() -> R<V> {
    let n = db::rows0("SELECT COUNT(*), MIN(zeit), MAX(zeit) FROM stat_druckjob")?;
    let (anz, erst, letzt) = match n.first() {
        Some(x) => (util::l(&x[0]), x[1].clone(), x[2].clone()),
        None => (0, V::Null, V::Null),
    };
    let bn = db::scalar_l0("SELECT COUNT(*) FROM stat_benutzer")?;
    let ad = db::scalar_l0(
        "SELECT COUNT(*) FROM stat_benutzer WHERE ad_status IN ('ok', 'deaktiviert')",
    )?;
    Ok(json!({
        "aktiv": einst::get_bool("druckserver.aktiv"),
        "rechner": rechnername(),
        "status": status(),
        "log": log_info(),
        "auftraege": anz,
        "erster": util::iso(&erst),
        "letzter": util::iso(&letzt),
        "benutzer": bn,
        "benutzerAd": ad,
        "aufbewahrung": einst::get_int("druckserver.aufbewahrung_tage", 180),
        "dokumentnamen": einst::get_bool("druckserver.dokumentnamen"),
        "adAbgleich": einst::get_bool("druckserver.ad_abgleich"),
        "bereinigung": crate::druckbereinigung::status(),
        "jetzt": util::iso_zeit(&util::jetzt())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = r#"<Event xmlns="http://schemas.microsoft.com/win/2004/08/events/event"><System><Provider Name="Microsoft-Windows-PrintService"/><EventID>307</EventID><TimeCreated SystemTime="2026-03-02T07:15:42.1234567Z"/><EventRecordID>4711</EventRecordID></System><UserData><DocumentPrinted xmlns="http://manifests.microsoft.com/win/2005/08/windows/printing/spooler/core/events"><Param1>55</Param1><Param2>Zeugnis &amp; Noten.docx</Param2><Param3>CORP\Mueller</Param3><Param4>\\PC-204</Param4><Param5>Sekretariat</Param5><Param6>IP_192.0.2.10</Param6><Param7>20480</Param7><Param8>3</Param8></DocumentPrinted></UserData></Event>"#;

    #[test]
    fn ereignis_lesen() {
        let j = job_aus_xml(XML, "DRUCK01", true).unwrap();
        assert_eq!(j.benutzer, "mueller");
        assert_eq!(j.drucker, "Sekretariat");
        assert_eq!(j.client, "PC-204");
        assert_eq!(j.seiten, 3);
        assert_eq!(j.bytes, 20480);
        assert_eq!(j.record_id, 4711);
        assert_eq!(j.dokument.as_deref(), Some("Zeugnis & Noten.docx"));
        assert!(job_aus_xml(XML, "x", false).unwrap().dokument.is_none());
        assert!(job_aus_xml("<Event/>", "x", false).is_none());
    }

    #[test]
    fn konto_normalisieren() {
        assert_eq!(norm_benutzer("CORP\\Mueller"), "mueller");
        assert_eq!(norm_benutzer("Max.Muster@example.org"), "max.muster");
    }

    #[test]
    fn ad_meldung_ohne_skriptstelle() {
        // Fehlertext, wie PowerShell ihn ausgibt (deutsch, mit Stelle im Skript und Zeigerzeile)
        let roh = "Ausnahme beim Aufrufen von \"FindOne\" mit 0 Argument(en): \"Der Verzeichnisdienst ist nicht verfügbar. \"\r\nIn Zeile:11 Zeichen:3\r\n+   $r = $s.FindOne()\r\n+   ~~~~~~~~~~~~~~~~~\r\n    + CategoryInfo          : NotSpecified: (:) [], ParentContainsErrorRecordException\r\n    + FullyQualifiedErrorId : COMException\r\n";
        assert_eq!(
            ad_meldung_kuerzen(roh),
            "Der Verzeichnisdienst ist nicht verfügbar."
        );
        // englische Ausgabe
        let en = "Exception calling \"FindOne\" with \"0\" argument(s): \"The server is not operational.\"\nAt line:11 char:3";
        assert_eq!(ad_meldung_kuerzen(en), "The server is not operational.");
        // andere Meldungen bleiben, nur einzeilig
        assert_eq!(
            ad_meldung_kuerzen("Der Zugriff\r\nwurde verweigert.\n"),
            "Der Zugriff wurde verweigert."
        );
        assert_eq!(ad_meldung_kuerzen("  \n "), "Unbekannter Fehler.");
        let lang = "x".repeat(500);
        assert_eq!(ad_meldung_kuerzen(&lang).chars().count(), 303);
    }

    #[test]
    fn ou_pfad_bilden() {
        assert_eq!(
            ou_pfad("CN=Mueller\\, Hans,OU=Team,OU=Zentrale,DC=corp,DC=example"),
            "Zentrale / Team"
        );
    }
}
