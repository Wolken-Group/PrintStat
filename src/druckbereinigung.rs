//! Bereinigung der Druckwarteschlangen (Windows-Druckserver).
//!
//! Ein Auftrag mit Fehler haelt die Warteschlange seines Druckers an, ein sehr alter Auftrag will meist niemand mehr
//! ausgedruckt haben, und manche Auftraege lassen sich nicht mehr loeschen (Status "Deleting"). Der Server prueft die
//! Warteschlangen in einem festen Abstand und raeumt in drei Stufen auf:
//!
//! 1. **Fehler:** Auftraege mit dem Status "Error" werden nach einer kurzen Frist entfernt (Standard 30 Sekunden).
//! 2. **Alter:** Auftraege, die laenger als die Hoechstdauer in der Warteschlange stehen, werden entfernt (Standard 1 Stunde).
//! 3. **Haengend:** Steht trotzdem ein Auftrag laenger als die dritte Frist da (Standard 2 Stunden), wird der Dienst
//!    Druckwarteschlange (Spooler) beendet, die Spooldateien dieser Auftraege und alte temporaere Dateien werden geloescht,
//!    und der Dienst wird wieder gestartet. Waehrend dieser Sekunden kann niemand drucken, deshalb gibt es diesen Eingriff
//!    nur im Mindestabstand von zehn Minuten.
//!
//! Alles wird im Server-Protokoll festgehalten (`Druckbereinigung: ...`, ein Eintrag je Auftrag mit Grund, Auftragsnummer,
//! Drucker, Benutzer, Zeit und Status). Dokumentnamen stehen nur darin, wenn Einstellungen > Druckserver > "Dokumentnamen
//! speichern" eingeschaltet ist.
//!
//! Die Funktion gibt es nur unter Windows und ist nach der Installation **ausgeschaltet** (Einstellungen > Druckserver).
//!
//! Aufbau: Die Entscheidungen (`plane`, `haengende`, Spooldateien) und der Ablauf (`bereinige`) sind unabhaengig vom
//! Betriebssystem und werden mit einer nachgebildeten Warteschlange getestet. Nur `SystemWarteschlange` spricht mit Windows
//! (PowerShell: PrintManagement fuer die Auftraege, Dienststeuerung fuer den Spooler).

use std::collections::HashSet;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use chrono::NaiveDateTime;

use crate::cfg::CFG;
use crate::druckserver::kurz_text;
use crate::util::{self, log};
use crate::{einst, json, V};

/// Quelle der Eintraege im Server-Protokoll
const LOG: log::Quelle = log::Quelle("Druckbereinigung");

/// Der Spooler wird hoechstens in diesem Abstand angehalten, auch wenn Auftraege haengen bleiben (ein Auftrag, dessen
/// Spooldateien sich nicht loeschen lassen, wuerde sonst bei jeder Pruefung das Drucken unterbrechen).
pub const SPOOLER_ABSTAND: Duration = Duration::from_secs(600);

// ---------------------------- Datensaetze ----------------------------

/// Ein Auftrag in einer Warteschlange.
#[derive(Clone, Debug, PartialEq)]
pub struct Auftrag {
    pub id: i64,
    pub drucker: String,
    /// Status des Druckdienstes, z. B. "Normal", "Error", "Printing, Error", "Deleting"
    pub status: String,
    /// Zeitpunkt des Einreichens in UTC. Das Alter wird in UTC gerechnet: Zwischen zwei Ortszeiten fehlt oder zaehlt bei der
    /// Umstellung auf Sommer- oder Winterzeit eine Stunde zu viel, und ein junger Auftrag wuerde als alt entfernt.
    pub eingereicht: NaiveDateTime,
    /// Derselbe Zeitpunkt in Ortszeit, nur fuer das Protokoll
    pub eingereicht_lokal: NaiveDateTime,
    pub benutzer: String,
    pub dokument: String,
}

/// Fristen in Sekunden. 0 schaltet die jeweilige Stufe aus.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grenzen {
    /// Auftraege mit Fehler entfernen, wenn sie aelter sind als ...
    pub fehler_s: i64,
    /// Auftraege entfernen, wenn sie aelter sind als ...
    pub alter_s: i64,
    /// Spooler zuruecksetzen, wenn ein Auftrag aelter ist als ...
    pub haengend_s: i64,
}

impl Default for Grenzen {
    /// Standardwerte (wie in den Einstellungen): Fehler nach 30 Sekunden, Alter nach 1 Stunde, haengend nach 2 Stunden
    fn default() -> Self {
        Grenzen {
            fehler_s: 30,
            alter_s: 3600,
            haengend_s: 7200,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Grund {
    Fehler,
    Alter,
    Haengend,
}

impl Grund {
    pub fn text(self) -> &'static str {
        match self {
            Grund::Fehler => "Fehler",
            Grund::Alter => "Alter",
            Grund::Haengend => "Haengend",
        }
    }
}

/// Ergebnis eines Laufs
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Ergebnis {
    /// Auftraege in den Warteschlangen zu Beginn
    pub gelesen: usize,
    pub fehler: usize,
    pub alter: usize,
    pub haengend: usize,
    /// Auftraege, die sich nicht entfernen liessen
    pub misslungen: usize,
    /// Wurde versucht, den Spooler anzuhalten?
    pub spooler_versucht: bool,
    /// Fehlertext, wenn der Lauf nicht durchkam (leer = in Ordnung)
    pub meldung: String,
}

impl Ergebnis {
    pub fn entfernt(&self) -> usize {
        self.fehler + self.alter + self.haengend
    }
}

// ---------------------------- Entscheidungen ----------------------------

fn hat_status(status: &str, teil: &str) -> bool {
    status.to_lowercase().contains(teil)
}

fn alter_s(a: &Auftrag, jetzt: NaiveDateTime) -> i64 {
    (jetzt - a.eingereicht).num_seconds()
}

/// Stufe 1 und 2: Welche Auftraege werden entfernt, und warum? Auftraege, die schon geloescht werden ("Deleting"), bleiben
/// aussen vor. Ein Auftrag steht hoechstens einmal in der Liste (der Fehler hat Vorrang vor dem Alter).
pub fn plane<'a>(
    auftraege: &'a [Auftrag],
    jetzt: NaiveDateTime,
    g: &Grenzen,
) -> Vec<(Grund, &'a Auftrag)> {
    auftraege
        .iter()
        .filter(|a| !hat_status(&a.status, "deleting"))
        .filter_map(|a| {
            let alter = alter_s(a, jetzt);
            if g.fehler_s > 0 && hat_status(&a.status, "error") && alter > g.fehler_s {
                Some((Grund::Fehler, a))
            } else if g.alter_s > 0 && alter > g.alter_s {
                Some((Grund::Alter, a))
            } else {
                None
            }
        })
        .collect()
}

/// Stufe 3: Auftraege, die trotz allem laenger als die Frist in der Warteschlange stehen (auch solche im Status "Deleting").
pub fn haengende<'a>(
    auftraege: &'a [Auftrag],
    jetzt: NaiveDateTime,
    g: &Grenzen,
) -> Vec<&'a Auftrag> {
    if g.haengend_s <= 0 {
        return Vec::new();
    }
    auftraege
        .iter()
        .filter(|a| alter_s(a, jetzt) > g.haengend_s)
        .collect()
}

// ---------------------------- Spooldateien ----------------------------

/// Gehoert die Datei zum Auftrag? Der Spooler legt je Auftrag `<Nummer, mindestens fuenfstellig>.SPL` (Daten) und `.SHD`
/// (Beschreibung) an. Verglichen wird der ganze Name vor dem Punkt, damit "12345" nicht die Dateien von "123456" trifft.
pub fn ist_spooldatei_von(name: &str, id: i64) -> bool {
    if id <= 0 {
        return false;
    }
    match name.rsplit_once('.') {
        Some((stamm, endung)) => {
            stamm == format!("{:05}", id)
                && (endung.eq_ignore_ascii_case("spl") || endung.eq_ignore_ascii_case("shd"))
        }
        None => false,
    }
}

/// Spooldateien eines Auftrags nach dem Loeschen
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SpoolErgebnis {
    pub id: i64,
    pub geloescht: Vec<String>,
    pub fehler: Vec<String>,
}

/// Loescht die Spooldateien der Auftraege. Ein Fehler bei einer Datei bricht nichts ab. Nur Dateien, die genau so heissen
/// (siehe `ist_spooldatei_von`); Ordner und Verknuepfungen bleiben unberuehrt.
pub fn spooldateien_loeschen(ordner: &Path, ids: &[i64]) -> Result<Vec<SpoolErgebnis>, String> {
    let mut dateien: Vec<(String, PathBuf)> = Vec::new();
    for e in std::fs::read_dir(ordner)
        .map_err(|e| {
            format!(
                "Der Spoolordner {} ist nicht lesbar: {}",
                ordner.display(),
                e
            )
        })?
        .flatten()
    {
        if e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            dateien.push((e.file_name().to_string_lossy().into_owned(), e.path()));
        }
    }
    dateien.sort();
    Ok(ids
        .iter()
        .map(|&id| {
            let mut r = SpoolErgebnis {
                id,
                ..Default::default()
            };
            for (name, pfad) in dateien.iter().filter(|(n, _)| ist_spooldatei_von(n, id)) {
                match std::fs::remove_file(pfad) {
                    Ok(()) => r.geloescht.push(name.clone()),
                    Err(e) => r.fehler.push(format!("{}: {}", name, e)),
                }
            }
            r
        })
        .collect())
}

/// Darf der Ordner von temporaeren Dateien bereinigt werden? Nur der Spoolordner von Windows (`...\spool\PRINTERS`): Ein
/// frei gewaehlter Ordner koennte ein Laufwerk oder ein Ordner mit fremden Dateien sein.
pub fn temporaere_erlaubt(ordner: &Path) -> bool {
    // Beide Trennzeichen, damit die Pruefung auf jedem Betriebssystem dasselbe ergibt
    ordner
        .to_string_lossy()
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .map(|n| n.eq_ignore_ascii_case("printers"))
        .unwrap_or(false)
}

/// Loescht `*.tmp` im Ordner (ohne Unterordner), die seit `vor` nicht mehr geaendert wurden.
/// Ergebnis: Zahl der geloeschten Dateien und die Fehlermeldungen.
pub fn alte_temporaere_loeschen(ordner: &Path, vor: SystemTime) -> (usize, Vec<String>) {
    let (mut n, mut fehler) = (0, Vec::new());
    let rd = match std::fs::read_dir(ordner) {
        Ok(r) => r,
        Err(e) => return (0, vec![format!("{}: {}", ordner.display(), e)]),
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let ist_tmp = name
            .rsplit_once('.')
            .map(|(_, x)| x.eq_ignore_ascii_case("tmp"))
            .unwrap_or(false);
        if !ist_tmp || !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
            continue;
        }
        let alt = e
            .metadata()
            .and_then(|m| m.modified())
            .map(|z| z < vor)
            .unwrap_or(false);
        if alt {
            match std::fs::remove_file(e.path()) {
                Ok(()) => n += 1,
                Err(x) => fehler.push(format!("{}: {}", name, x)),
            }
        }
    }
    (n, fehler)
}

// ---------------------------- Ablauf ----------------------------

/// Die Warteschlangen und der Spooler. `SystemWarteschlange` ist die Anbindung an Windows; die Tests bilden sie nach.
pub trait Warteschlange {
    /// Alle Auftraege aller Drucker und Hinweise (z. B. Drucker, deren Warteschlange sich nicht lesen liess)
    fn auftraege(&self) -> Result<(Vec<Auftrag>, Vec<String>), String>;
    /// Entfernt Auftraege ueber den Druckdienst: ein Ergebnis je Auftrag, in derselben Reihenfolge
    fn entfernen(&self, auftraege: &[&Auftrag]) -> Vec<Result<(), String>>;
    fn spooler_stoppen(&self) -> Result<(), String>;
    /// Startet den Spooler; ist er schon gestartet, ist das kein Fehler.
    fn spooler_starten(&self) -> Result<(), String>;
    fn spool_ordner(&self) -> Result<PathBuf, String>;
    /// Pause zwischen zwei Startversuchen
    fn warten(&self, d: Duration) {
        std::thread::sleep(d)
    }
}

pub struct Optionen<'a> {
    pub grenzen: Grenzen,
    /// Dokumentnamen ins Protokoll schreiben?
    pub mit_dokument: bool,
    /// Darf der Spooler angehalten werden (Mindestabstand eingehalten)?
    pub spooler_erlaubt: bool,
    /// Jetzt in UTC (wie `Auftrag::eingereicht`)
    pub jetzt: NaiveDateTime,
    pub jetzt_system: SystemTime,
    /// Wird der Server gerade beendet? Dann beginnt keine neue Stufe, die den Spooler anhalten wuerde.
    pub abbruch: &'a dyn Fn() -> bool,
}

fn auftrag_text(a: &Auftrag, grund: Grund, mit_dokument: bool, zusatz: &[(&str, &str)]) -> String {
    let id = a.id.to_string();
    let zeit = a.eingereicht_lokal.format("%Y-%m-%d %H:%M:%S").to_string();
    let mut p: Vec<(&str, &str)> = vec![
        ("Grund", grund.text()),
        ("Auftrag", &id),
        ("Drucker", &a.drucker),
        ("Benutzer", &a.benutzer),
        ("Eingereicht", &zeit),
        ("Status", &a.status),
    ];
    if mit_dokument && !a.dokument.is_empty() {
        p.push(("Dokument", &a.dokument));
    }
    p.extend_from_slice(zusatz);
    log::felder(&p)
}

fn auftrag_schluessel(a: &Auftrag) -> String {
    format!("entfernen:{}:{}", a.drucker, a.id)
}

/// Startet den Spooler, bis zu dreimal.
fn spooler_starten_mit_wiederholung(w: &dyn Warteschlange) -> Result<(), String> {
    let mut letzte = String::new();
    for versuch in 1..=3 {
        match w.spooler_starten() {
            Ok(()) => return Ok(()),
            Err(e) => {
                letzte = e;
                if versuch < 3 {
                    w.warten(Duration::from_secs(3));
                }
            }
        }
    }
    Err(letzte)
}

/// Sorgt dafuer, dass der Spooler nach dem Anhalten wieder startet, auch wenn dazwischen etwas schiefgeht (Panik).
struct StartPflicht<'a> {
    w: &'a dyn Warteschlange,
    erledigt: bool,
}

impl Drop for StartPflicht<'_> {
    fn drop(&mut self) {
        if !self.erledigt {
            let _ = spooler_starten_mit_wiederholung(self.w);
        }
    }
}

/// Ein Lauf: Auftraege lesen, Stufe 1 und 2 ausfuehren, danach gegebenenfalls Stufe 3. Alles Bemerkenswerte geht an `melde`.
/// `wechsel` merkt sich Fehler, die bei jedem Lauf wiederkehren, damit sie nur einmal im Protokoll stehen.
pub fn bereinige(
    w: &dyn Warteschlange,
    o: &Optionen,
    wechsel: &mut log::Wechsel,
    melde: &mut dyn FnMut(log::Stufe, String),
) -> Ergebnis {
    use log::Stufe;
    let mut erg = Ergebnis::default();
    let g = &o.grenzen;

    let (auftraege, hinweise) = match w.auftraege() {
        Ok(x) => x,
        Err(e) => {
            if wechsel.geaendert("lesen", &e) {
                melde(
                    Stufe::Fehler,
                    format!("Die Warteschlangen konnten nicht gelesen werden: {}", e),
                );
            }
            erg.meldung = e;
            return erg;
        }
    };
    if wechsel.bekannt("lesen") {
        wechsel.vergessen("lesen");
        melde(
            Stufe::Info,
            "Die Warteschlangen lassen sich wieder lesen.".into(),
        );
    }
    if hinweise.is_empty() {
        wechsel.vergessen("hinweise");
    } else if wechsel.geaendert("hinweise", &hinweise.join(" | ")) {
        melde(
            Stufe::Warn,
            format!(
                "Nicht alle Warteschlangen liessen sich lesen: {}",
                hinweise.join(" | ")
            ),
        );
    }
    erg.gelesen = auftraege.len();
    // Meldungen zu Auftraegen, die es nicht mehr gibt, muessen nicht erhalten bleiben
    let vorhanden: HashSet<String> = auftraege.iter().map(auftrag_schluessel).collect();
    wechsel.vergessen_wenn(|k| k.starts_with("entfernen:") && !vorhanden.contains(k));

    // Stufe 1 und 2
    let liste = plane(&auftraege, o.jetzt, g);
    if !liste.is_empty() {
        let refs: Vec<&Auftrag> = liste.iter().map(|(_, a)| *a).collect();
        let ergebnisse = w.entfernen(&refs);
        for (i, (grund, a)) in liste.iter().enumerate() {
            let r = ergebnisse
                .get(i)
                .cloned()
                .unwrap_or_else(|| Err("keine Antwort des Druckdienstes".into()));
            let schluessel = auftrag_schluessel(a);
            match r {
                Ok(()) => {
                    wechsel.vergessen(&schluessel);
                    match grund {
                        Grund::Fehler => erg.fehler += 1,
                        _ => erg.alter += 1,
                    }
                    melde(
                        Stufe::Info,
                        format!(
                            "Auftrag entfernt: {}",
                            auftrag_text(a, *grund, o.mit_dokument, &[])
                        ),
                    );
                }
                Err(e) => {
                    erg.misslungen += 1;
                    if wechsel.geaendert(&schluessel, &e) {
                        melde(
                            Stufe::Warn,
                            format!(
                                "Auftrag konnte nicht entfernt werden: {}",
                                auftrag_text(a, *grund, o.mit_dokument, &[("Fehler", &e)])
                            ),
                        );
                    }
                }
            }
        }
    }

    // Stufe 3
    if g.haengend_s <= 0 {
        return erg;
    }
    let aktuell = if liste.is_empty() {
        auftraege
    } else {
        match w.auftraege() {
            Ok((a, _)) => a,
            Err(e) => {
                melde(
                    Stufe::Warn,
                    format!(
                        "Die Warteschlangen liessen sich nach dem Entfernen nicht erneut lesen: {}",
                        e
                    ),
                );
                return erg;
            }
        }
    };
    let haengend_liste = haengende(&aktuell, o.jetzt, g);
    if haengend_liste.is_empty() {
        wechsel.vergessen("spooler-pause");
        return erg;
    }
    if (o.abbruch)() {
        return erg;
    }
    if !o.spooler_erlaubt {
        if wechsel.geaendert("spooler-pause", "pause") {
            melde(
                Stufe::Warn,
                format!(
                    "{} haengende Auftraege, aber der Spooler wurde vor weniger als {} Minuten angehalten. Er wird jetzt nicht erneut angehalten.",
                    haengend_liste.len(),
                    SPOOLER_ABSTAND.as_secs() / 60
                ),
            );
        }
        return erg;
    }
    wechsel.vergessen("spooler-pause");
    spooler_zuruecksetzen(w, o, &haengend_liste, wechsel, melde, &mut erg);
    erg
}

/// Stufe 3: Spooler anhalten, Spooldateien der haengenden Auftraege und alte temporaere Dateien loeschen, Spooler starten.
fn spooler_zuruecksetzen(
    w: &dyn Warteschlange,
    o: &Optionen,
    haengende: &[&Auftrag],
    wechsel: &mut log::Wechsel,
    melde: &mut dyn FnMut(log::Stufe, String),
    erg: &mut Ergebnis,
) {
    use log::Stufe;
    erg.spooler_versucht = true;
    melde(
        Stufe::Info,
        format!(
            "{} haengende Auftraege (aelter als {} Sekunden): Der Spooler wird angehalten.",
            haengende.len(),
            o.grenzen.haengend_s
        ),
    );
    // Ab dem Versuch, ihn anzuhalten, muss er am Ende wieder laufen
    let mut pflicht = StartPflicht { w, erledigt: false };
    if let Err(e) = w.spooler_stoppen() {
        if wechsel.geaendert("spooler", &format!("stoppen|{}", e)) {
            melde(
                Stufe::Fehler,
                format!("Der Spooler konnte nicht angehalten werden: {}", e),
            );
        }
        erg.meldung = e;
        // Er kann halb angehalten sein: sicherheitshalber starten
        pflicht.erledigt = true;
        if let Err(e) = spooler_starten_mit_wiederholung(w) {
            melde(
                Stufe::Fehler,
                format!(
                    "Der Spooler laeuft vielleicht nicht und konnte nicht gestartet werden: {}",
                    e
                ),
            );
        }
        return;
    }
    melde(Stufe::Info, "Der Spooler wurde angehalten.".into());

    match w.spool_ordner() {
        Ok(ordner) => {
            let ids: Vec<i64> = haengende.iter().map(|a| a.id).collect();
            match spooldateien_loeschen(&ordner, &ids) {
                Ok(liste) => {
                    for (a, r) in haengende.iter().zip(liste.iter()) {
                        let dateien = r.geloescht.join(" ");
                        if !r.fehler.is_empty() {
                            erg.misslungen += 1;
                            melde(
                                Stufe::Warn,
                                format!(
                                    "Spooldateien eines Auftrags liessen sich nicht loeschen: {}",
                                    auftrag_text(
                                        a,
                                        Grund::Haengend,
                                        o.mit_dokument,
                                        &[("Fehler", &r.fehler.join(" | "))]
                                    )
                                ),
                            );
                        } else if r.geloescht.is_empty() {
                            melde(
                                Stufe::Warn,
                                format!(
                                    "Keine Spooldateien des Auftrags gefunden: {}",
                                    auftrag_text(a, Grund::Haengend, o.mit_dokument, &[])
                                ),
                            );
                        } else {
                            erg.haengend += 1;
                            melde(
                                Stufe::Info,
                                format!(
                                    "Auftrag entfernt: {}",
                                    auftrag_text(
                                        a,
                                        Grund::Haengend,
                                        o.mit_dokument,
                                        &[("Dateien", &dateien)]
                                    )
                                ),
                            );
                        }
                    }
                }
                Err(e) => melde(Stufe::Fehler, e),
            }
            if temporaere_erlaubt(&ordner) {
                let grenze = o
                    .jetzt_system
                    .checked_sub(Duration::from_secs(o.grenzen.haengend_s as u64))
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let (n, fehler) = alte_temporaere_loeschen(&ordner, grenze);
                if n > 0 {
                    melde(
                        Stufe::Info,
                        format!("{} alte temporaere Dateien im Spoolordner geloescht.", n),
                    );
                }
                if !fehler.is_empty() {
                    melde(
                        Stufe::Warn,
                        format!(
                            "Temporaere Dateien liessen sich nicht loeschen: {}",
                            fehler.join(" | ")
                        ),
                    );
                }
            }
        }
        Err(e) => melde(
            Stufe::Fehler,
            format!(
                "Der Spoolordner ist unbekannt, es wurden keine Dateien geloescht: {}",
                e
            ),
        ),
    }

    pflicht.erledigt = true;
    match spooler_starten_mit_wiederholung(w) {
        Ok(()) => {
            wechsel.vergessen("spooler");
            melde(Stufe::Info, "Der Spooler wurde gestartet.".into());
        }
        Err(e) => {
            erg.meldung = e.clone();
            melde(
                Stufe::Fehler,
                format!(
                    "Der Spooler konnte nicht gestartet werden, es kann niemand drucken: {}",
                    e
                ),
            );
        }
    }
}

// ---------------------------- Programme starten ----------------------------

/// Ausgang eines Programmlaufs
#[derive(Debug)]
struct Lauf {
    /// Beendigungscode (None: abgebrochen, weil die Frist ablief)
    code: Option<i32>,
    aus: String,
    fehler: String,
}

fn befehl(programm: &Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(programm);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000);
    }
    c
}

/// Fuehrt ein Programm aus, gibt `eingabe` auf den Standardeingang und wartet hoechstens `frist`. Die Ausgaben werden
/// waehrenddessen gelesen: Eine grosse Antwort fuellt sonst den Puffer, das Programm wartet, und die Frist laeuft ab.
fn programm_ausfuehren(
    mut c: Command,
    eingabe: Option<Vec<u8>>,
    frist: Duration,
) -> Result<Lauf, String> {
    c.stdin(if eingabe.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut kind = c
        .spawn()
        .map_err(|e| format!("Das Programm konnte nicht gestartet werden: {}", e))?;
    if let (Some(daten), Some(mut si)) = (eingabe, kind.stdin.take()) {
        std::thread::spawn(move || {
            let _ = si.write_all(&daten);
        });
    }
    let lesen = |mut r: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut v = Vec::new();
            let _ = r.read_to_end(&mut v);
            v
        })
    };
    let t_aus = kind.stdout.take().map(|r| lesen(Box::new(r)));
    let t_err = kind.stderr.take().map(|r| lesen(Box::new(r)));
    let start = Instant::now();
    let code = loop {
        match kind.try_wait() {
            Ok(Some(st)) => break Some(st.code().unwrap_or(-1)),
            Ok(None) => {}
            Err(e) => return Err(e.to_string()),
        }
        if start.elapsed() >= frist {
            let _ = kind.kill();
            let _ = kind.wait();
            // Die Lesefaeden werden nicht abgewartet: Ein Unterprozess koennte die Rohre noch offen halten.
            return Ok(Lauf {
                code: None,
                aus: String::new(),
                fehler: String::new(),
            });
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    let text = |t: Option<std::thread::JoinHandle<Vec<u8>>>| {
        t.and_then(|h| h.join().ok())
            .map(|v| String::from_utf8_lossy(&v).into_owned())
            .unwrap_or_default()
    };
    Ok(Lauf {
        code,
        aus: text(t_aus),
        fehler: text(t_err),
    })
}

/// Lesbarer Fehlertext aus der Fehlerausgabe von PowerShell. Manchmal steht dort statt des Texts eine XML-Huelle
/// ("#< CLIXML ..."), aus der die Fehlertexte herausgeholt werden.
pub fn fehlertext(stderr: &str) -> String {
    let t = stderr.trim();
    if !t.contains("#< CLIXML") {
        return t.to_string();
    }
    let teile: Vec<String> = util::rx(r#"<S S="Error">([^<]*)</S>"#)
        .captures_iter(t)
        .map(|m| {
            m[1].replace("_x000D__x000A_", " ")
                .replace("_x000A_", " ")
                .replace("&lt;", "<")
                .replace("&gt;", ">")
                .replace("&quot;", "\"")
                .replace("&amp;", "&")
                .trim()
                .to_string()
        })
        .filter(|s| !s.is_empty())
        .collect();
    if teile.is_empty() {
        "PowerShell meldet einen Fehler.".into()
    } else {
        teile.join(" ")
    }
}

/// JSON nur aus ASCII-Zeichen (alles andere als \uXXXX). PowerShell liest den Standardeingang in der Zeichentabelle der
/// Konsole, nicht in UTF-8: Ein Druckername mit Umlaut kaeme sonst falsch an, und der Auftrag liesse sich nicht entfernen.
pub fn json_ascii(v: &V) -> String {
    let text = v.to_string();
    let mut aus = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii() {
            aus.push(c);
        } else {
            let mut puffer = [0u16; 2];
            for einheit in c.encode_utf16(&mut puffer) {
                aus.push_str(&format!("\\u{:04x}", einheit));
            }
        }
    }
    aus
}

// ---------------------------- Anbindung an Windows ----------------------------

const LESEN_SKRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$inv = [System.Globalization.CultureInfo]::InvariantCulture
$auftraege = New-Object System.Collections.ArrayList
$hinweise = New-Object System.Collections.ArrayList
foreach ($d in @(Get-Printer)) {
  try {
    foreach ($j in @(Get-PrintJob -PrinterObject $d)) {
      $zeit = ''
      $utc = ''
      if ($j.SubmittedTime) {
        $zeit = $j.SubmittedTime.ToString('yyyy-MM-dd HH:mm:ss', $inv)
        $utc = $j.SubmittedTime.ToUniversalTime().ToString('yyyy-MM-dd HH:mm:ss', $inv)
      }
      [void]$auftraege.Add([pscustomobject]@{ id = [int64]$j.ID; drucker = [string]$d.Name; status = [string]$j.JobStatus; zeit = $zeit; utc = $utc; benutzer = [string]$j.UserName; dokument = [string]$j.DocumentName })
    }
  } catch { [void]$hinweise.Add(([string]$d.Name) + ': ' + $_.Exception.Message) }
}
ConvertTo-Json -InputObject ([pscustomobject]@{ auftraege = @($auftraege); hinweise = @($hinweise) }) -Compress -Depth 4
"#;

const ENTFERNEN_SKRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
$roh = [Console]::In.ReadToEnd()
$liste = ConvertFrom-Json -InputObject $roh
$aus = @()
foreach ($e in @($liste)) {
  $ok = $true
  $f = ''
  try { Remove-PrintJob -PrinterName ([string]$e.p) -ID ([int]$e.i) -ErrorAction Stop } catch { $ok = $false; $f = $_.Exception.Message }
  $aus += [pscustomobject]@{ ok = $ok; f = $f }
}
ConvertTo-Json -InputObject @($aus) -Compress -Depth 3
"#;

const SPOOLER_STOPPEN_SKRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$d = Get-Service -Name Spooler
if ($d.Status -ne 'Stopped') {
  Stop-Service -Name Spooler -ErrorAction Stop
  $d.WaitForStatus('Stopped', [TimeSpan]::FromSeconds(90))
}
$d.Refresh()
[string]$d.Status
"#;

const SPOOLER_STARTEN_SKRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$ProgressPreference = 'SilentlyContinue'
$d = Get-Service -Name Spooler
if ($d.Status -ne 'Running') {
  Start-Service -Name Spooler -ErrorAction Stop
  $d.WaitForStatus('Running', [TimeSpan]::FromSeconds(90))
}
$d.Refresh()
[string]$d.Status
"#;

/// Wert einer JSON-Antwort als Liste: PowerShell macht aus einer Liste mit einem Eintrag gern den Eintrag selbst.
fn als_liste(v: &V) -> Vec<V> {
    match v {
        V::Array(a) => a.clone(),
        V::Null => Vec::new(),
        x => vec![x.clone()],
    }
}

/// Auftraege aus der JSON-Antwort des Lese-Skripts. Eintraege ohne Nummer, Drucker oder lesbare Zeit werden uebersprungen
/// (ein Auftrag ohne bekannte Zeit wird nie entfernt); darauf weist der zweite Teil des Ergebnisses hin.
pub fn auftraege_aus_json(text: &str) -> Result<(Vec<Auftrag>, Vec<String>), String> {
    let text = text.trim().trim_start_matches('\u{feff}');
    let v: V = serde_json::from_str(text)
        .map_err(|e| format!("Die Antwort von PowerShell ist nicht lesbar: {}", e))?;
    let mut hinweise: Vec<String> = als_liste(&v["hinweise"])
        .iter()
        .map(|h| kurz_text(&util::s(h), 300))
        .filter(|h| !h.is_empty())
        .collect();
    let mut auftraege = Vec::new();
    let mut uebersprungen = 0;
    for x in als_liste(&v["auftraege"]) {
        let id = util::l(&x["id"]);
        let drucker = kurz_text(&util::s(&x["drucker"]), 150);
        let zeit_lesen = |feld: &str| {
            let t = util::s(&x[feld]);
            NaiveDateTime::parse_from_str(&t, "%Y-%m-%d %H:%M:%S")
                .or_else(|_| NaiveDateTime::parse_from_str(&t, "%Y-%m-%dT%H:%M:%S"))
        };
        match (
            id > 0 && !drucker.is_empty(),
            zeit_lesen("utc"),
            zeit_lesen("zeit"),
        ) {
            (true, Ok(eingereicht), Ok(eingereicht_lokal)) => auftraege.push(Auftrag {
                id,
                drucker,
                status: kurz_text(&util::s(&x["status"]), 100),
                eingereicht,
                eingereicht_lokal,
                benutzer: kurz_text(&util::s(&x["benutzer"]), 150),
                dokument: kurz_text(&util::s(&x["dokument"]), 500),
            }),
            _ => uebersprungen += 1,
        }
    }
    if uebersprungen > 0 {
        hinweise.push(format!(
            "{} Auftraege ohne Nummer, Drucker oder Zeit wurden uebersprungen",
            uebersprungen
        ));
    }
    Ok((auftraege, hinweise))
}

/// Spoolordner von Windows: `DefaultSpoolDirectory` aus der Registrierung (der Ordner laesst sich in den Servereigenschaften
/// verlegen), sonst `%SystemRoot%\System32\spool\PRINTERS`.
#[cfg(windows)]
fn spool_ordner_system() -> Result<PathBuf, String> {
    use winreg::enums::*;
    use winreg::RegKey;
    let eingetragen = RegKey::predef(HKEY_LOCAL_MACHINE)
        .open_subkey_with_flags(
            r"SYSTEM\CurrentControlSet\Control\Print\Printers",
            KEY_READ | KEY_WOW64_64KEY,
        )
        .and_then(|k| k.get_value::<String, _>("DefaultSpoolDirectory"))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && !s.contains('%'));
    let ordner = match eingetragen {
        Some(s) => PathBuf::from(s),
        None => {
            let wurzel = std::env::var_os("SystemRoot")
                .or_else(|| std::env::var_os("windir"))
                .ok_or("Der Windows-Ordner ist nicht bekannt.")?;
            PathBuf::from(wurzel)
                .join("System32")
                .join("spool")
                .join("PRINTERS")
        }
    };
    if ordner.is_dir() {
        Ok(ordner)
    } else {
        Err(format!(
            "Der Spoolordner {} gibt es nicht.",
            ordner.display()
        ))
    }
}

#[cfg(not(windows))]
fn spool_ordner_system() -> Result<PathBuf, String> {
    Err("Die Druckwarteschlange gibt es nur unter Windows.".into())
}

/// Die Warteschlangen dieses Rechners (Windows, PowerShell mit dem Modul PrintManagement).
pub struct SystemWarteschlange;

impl SystemWarteschlange {
    fn powershell(
        skript: &str,
        eingabe: Option<Vec<u8>>,
        frist: Duration,
    ) -> Result<String, String> {
        let mut c = befehl(&util::systemprogramm("powershell.exe"));
        c.args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            skript,
        ]);
        let l = programm_ausfuehren(c, eingabe, frist)?;
        match l.code {
            None => Err(format!(
                "PowerShell antwortete nicht innerhalb von {} Sekunden.",
                frist.as_secs()
            )),
            Some(0) => Ok(l.aus.trim().trim_start_matches('\u{feff}').to_string()),
            Some(c) => {
                let t = fehlertext(&l.fehler);
                Err(if t.is_empty() {
                    format!("PowerShell endete mit Code {}.", c)
                } else {
                    t
                })
            }
        }
    }
}

impl Warteschlange for SystemWarteschlange {
    fn auftraege(&self) -> Result<(Vec<Auftrag>, Vec<String>), String> {
        let t = Self::powershell(LESEN_SKRIPT, None, Duration::from_secs(180))?;
        auftraege_aus_json(&t)
    }

    fn entfernen(&self, auftraege: &[&Auftrag]) -> Vec<Result<(), String>> {
        let eingabe: Vec<V> = auftraege
            .iter()
            .map(|a| json!({"p": a.drucker, "i": a.id}))
            .collect();
        let frist = Duration::from_secs((60 + 5 * auftraege.len() as u64).min(600));
        let antwort = Self::powershell(
            ENTFERNEN_SKRIPT,
            Some(json_ascii(&V::Array(eingabe)).into_bytes()),
            frist,
        )
        .and_then(|t| {
            serde_json::from_str::<V>(&t)
                .map_err(|e| format!("Die Antwort von PowerShell ist nicht lesbar: {}", e))
        });
        match antwort {
            Ok(v) => {
                let liste = als_liste(&v);
                (0..auftraege.len())
                    .map(|i| match liste.get(i) {
                        Some(x) if util::b(&x["ok"]) => Ok(()),
                        Some(x) => Err(kurz_text(&util::s(&x["f"]), 300)),
                        None => Err("keine Antwort des Druckdienstes".into()),
                    })
                    .collect()
            }
            Err(e) => auftraege.iter().map(|_| Err(e.clone())).collect(),
        }
    }

    fn spooler_stoppen(&self) -> Result<(), String> {
        let t = Self::powershell(SPOOLER_STOPPEN_SKRIPT, None, Duration::from_secs(150))?;
        if t.eq_ignore_ascii_case("Stopped") {
            Ok(())
        } else {
            Err(format!("Der Dienst hat den Status \"{}\".", t))
        }
    }

    fn spooler_starten(&self) -> Result<(), String> {
        let t = Self::powershell(SPOOLER_STARTEN_SKRIPT, None, Duration::from_secs(150))?;
        if t.eq_ignore_ascii_case("Running") {
            Ok(())
        } else {
            Err(format!("Der Dienst hat den Status \"{}\".", t))
        }
    }

    fn spool_ordner(&self) -> Result<PathBuf, String> {
        spool_ordner_system()
    }
}

// ---------------------------- Zeitplan im Hauptprogramm ----------------------------

#[derive(Clone)]
struct Letzter {
    zeit: NaiveDateTime,
    ok: bool,
    meldung: String,
    gelesen: i64,
    entfernt: i64,
    dauer_ms: i64,
}

#[derive(Default)]
struct Summe {
    fehler: i64,
    alter: i64,
    haengend: i64,
    misslungen: i64,
    spooler: i64,
}

#[derive(Default)]
struct Zustand {
    aus: bool,
    laeuft: bool,
    naechster: Option<Instant>,
    letzter: Option<Letzter>,
    summe: Summe,
    letzter_spooler: Option<Instant>,
    /// zuletzt beobachtete Einstellungen: (eingeschaltet, Abstand, Fristen)
    einstellung: Option<(bool, i64, Grenzen)>,
    wechsel: log::Wechsel,
}

static ST: LazyLock<Mutex<Zustand>> = LazyLock::new(|| Mutex::new(Zustand::default()));

/// Einstellungen der Bereinigung
struct Einstellungen {
    aktiv: bool,
    intervall_s: i64,
    grenzen: Grenzen,
    mit_dokument: bool,
}

impl Einstellungen {
    fn lesen() -> Einstellungen {
        let standard = Grenzen::default();
        Einstellungen {
            aktiv: einst::get_bool("druckbereinigung.aktiv"),
            intervall_s: einst::get_int("druckbereinigung.intervall_sekunden", 60).clamp(10, 3600),
            grenzen: Grenzen {
                fehler_s: einst::get_int("druckbereinigung.fehler_sekunden", standard.fehler_s)
                    .max(0),
                alter_s: einst::get_int("druckbereinigung.alter_sekunden", standard.alter_s).max(0),
                haengend_s: einst::get_int(
                    "druckbereinigung.haengend_sekunden",
                    standard.haengend_s,
                )
                .max(0),
            },
            mit_dokument: einst::get_bool("druckserver.dokumentnamen"),
        }
    }
}

/// Fristen als Text fuer das Protokoll ("aus" fuer eine ausgeschaltete Stufe)
fn fristen_text(g: &Grenzen) -> String {
    let f = |s: i64| {
        if s > 0 {
            format!("{} s", s)
        } else {
            "aus".to_string()
        }
    };
    format!(
        "Fehler nach {}, Alter nach {}, haengend nach {}",
        f(g.fehler_s),
        f(g.alter_s),
        f(g.haengend_s)
    )
}

/// Beim Start des Servers. Ohne Windows (oder mit --ohne-druckserver) bleibt die Bereinigung aus.
pub fn init(aus: bool) {
    let mut st = ST.lock().unwrap();
    st.aus = aus || !cfg!(windows);
    st.naechster = Some(Instant::now() + Duration::from_secs(40));
}

/// Wird einmal pro Sekunde vom Hauptprogramm gerufen. Die Arbeit selbst laeuft in einem eigenen Faden.
pub fn takt() {
    {
        let st = ST.lock().unwrap();
        if st.aus || st.laeuft || st.naechster.map(|n| Instant::now() < n).unwrap_or(false) {
            return;
        }
    }
    let e = Einstellungen::lesen();
    let mut st = ST.lock().unwrap();
    if st.laeuft {
        return;
    }
    // Ausgeschaltet: Die Einstellung wird oefter angesehen, damit das Einschalten bald wirkt
    let abstand = if e.aktiv { e.intervall_s } else { 10 };
    st.naechster = Some(Instant::now() + Duration::from_secs(abstand as u64));

    // Wann das Entfernen von Auftraegen eingeschaltet oder geaendert wurde, soll im Protokoll stehen
    let neu = (e.aktiv, e.intervall_s, e.grenzen);
    let vorher = st.einstellung.replace(neu);
    if e.aktiv && vorher != Some(neu) {
        LOG.info(&format!(
            "Die Bereinigung der Druckwarteschlangen ist eingeschaltet (Pruefung alle {} s; {}).",
            e.intervall_s,
            fristen_text(&e.grenzen)
        ));
    } else if !e.aktiv && vorher.map(|v| v.0).unwrap_or(false) {
        LOG.info("Die Bereinigung der Druckwarteschlangen ist ausgeschaltet.");
    }
    if !e.aktiv {
        return;
    }

    let spooler_erlaubt = st
        .letzter_spooler
        .map(|t| t.elapsed() >= SPOOLER_ABSTAND)
        .unwrap_or(true);
    let mut wechsel = std::mem::take(&mut st.wechsel);
    st.laeuft = true;
    drop(st);

    let gestartet = std::thread::Builder::new()
        .name("Druckbereinigung".into())
        .spawn(move || {
            let start = Instant::now();
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let o = Optionen {
                    grenzen: e.grenzen,
                    mit_dokument: e.mit_dokument,
                    spooler_erlaubt,
                    jetzt: chrono::Utc::now().naive_utc(),
                    jetzt_system: SystemTime::now(),
                    abbruch: &|| CFG.stopped(),
                };
                bereinige(
                    &SystemWarteschlange,
                    &o,
                    &mut wechsel,
                    &mut |stufe, text| LOG.eintrag(stufe, &text),
                )
            }));
            let erg = r.unwrap_or_else(|_| {
                LOG.fehler("Unerwarteter Fehler in der Bereinigung.");
                Ergebnis {
                    meldung: "Unerwarteter Fehler".into(),
                    ..Default::default()
                }
            });
            let mut st = ST.lock().unwrap();
            st.wechsel = wechsel;
            st.laeuft = false;
            st.summe.fehler += erg.fehler as i64;
            st.summe.alter += erg.alter as i64;
            st.summe.haengend += erg.haengend as i64;
            st.summe.misslungen += erg.misslungen as i64;
            if erg.spooler_versucht {
                st.summe.spooler += 1;
                st.letzter_spooler = Some(Instant::now());
            }
            st.letzter = Some(Letzter {
                zeit: util::jetzt(),
                ok: erg.meldung.is_empty(),
                meldung: erg.meldung.clone(),
                gelesen: erg.gelesen as i64,
                entfernt: erg.entfernt() as i64,
                dauer_ms: start.elapsed().as_millis() as i64,
            });
        });
    if let Err(e) = gestartet {
        LOG.fehler(&format!("Der Lauf konnte nicht gestartet werden: {}", e));
        ST.lock().unwrap().laeuft = false;
    }
}

/// Beim Beenden des Servers: Eine laufende Bereinigung zu Ende fuehren lassen. Sie kann den Spooler angehalten haben; wird
/// der Prozess mittendrin beendet, bliebe er aus. Die Bereinigung beginnt bei einem Stopp keine neue Stufe mehr.
pub fn stop() {
    let ende = Instant::now() + Duration::from_secs(150);
    while Instant::now() < ende && ST.lock().unwrap().laeuft {
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Zustand fuer die Oberflaeche (Einstellungen > Druckserver)
pub fn status() -> V {
    let st = ST.lock().unwrap();
    let letzter = st.letzter.as_ref().map(|l| {
        json!({"zeit": util::iso_zeit(&l.zeit), "ok": l.ok, "meldung": l.meldung, "gelesen": l.gelesen, "entfernt": l.entfernt, "dauerMs": l.dauer_ms})
    });
    json!({
        "aktiv": einst::get_bool("druckbereinigung.aktiv"),
        "aus": st.aus,
        "nurWindows": !cfg!(windows),
        "laeuft": st.laeuft,
        "letzter": letzter,
        "seitStart": {"fehler": st.summe.fehler, "alter": st.summe.alter, "haengend": st.summe.haengend, "misslungen": st.summe.misslungen, "spooler": st.summe.spooler}
    })
}

// ---------------------------- Tests ----------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;
    use std::cell::RefCell;

    fn zeit(h: u32, m: u32, s: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 18)
            .unwrap()
            .and_hms_opt(h, m, s)
            .unwrap()
    }

    fn auftrag(id: i64, status: &str, eingereicht: NaiveDateTime) -> Auftrag {
        Auftrag {
            id,
            drucker: "HP LaserJet".into(),
            status: status.into(),
            eingereicht,
            eingereicht_lokal: eingereicht,
            benutzer: "mueller".into(),
            dokument: "Zeugnis.docx".into(),
        }
    }

    const G: Grenzen = Grenzen {
        fehler_s: 30,
        alter_s: 3600,
        haengend_s: 7200,
    };

    fn ids(l: &[(Grund, &Auftrag)]) -> Vec<(Grund, i64)> {
        l.iter().map(|(g, a)| (*g, a.id)).collect()
    }

    #[test]
    fn plan_fehler_und_alter() {
        let jetzt = zeit(12, 0, 0);
        let l = vec![
            auftrag(1, "Normal", zeit(11, 59, 0)), // jung, kein Fehler
            auftrag(2, "Error", zeit(11, 59, 40)), // Fehler, erst 20 s alt
            auftrag(3, "Error", zeit(11, 59, 20)), // Fehler, 40 s alt: entfernen
            auftrag(4, "Printing, Error", zeit(11, 59, 0)), // zusammengesetzter Status mit Fehler
            auftrag(5, "Normal", zeit(10, 59, 59)), // 3601 s alt: Alter
            auftrag(6, "Normal", zeit(11, 0, 0)),  // genau 3600 s: noch nicht
            auftrag(7, "Deleting", zeit(8, 0, 0)), // wird schon geloescht: auslassen
            auftrag(8, "Error", zeit(9, 0, 0)),    // Fehler UND alt: nur einmal, als Fehler
            auftrag(9, "ERROR", zeit(11, 0, 0)),   // Gross-/Kleinschreibung egal
        ];
        assert_eq!(
            ids(&plane(&l, jetzt, &G)),
            vec![
                (Grund::Fehler, 3),
                (Grund::Fehler, 4),
                (Grund::Alter, 5),
                (Grund::Fehler, 8),
                (Grund::Fehler, 9),
            ]
        );
    }

    #[test]
    fn plan_stufen_ausschaltbar() {
        let jetzt = zeit(12, 0, 0);
        let l = vec![
            auftrag(1, "Error", zeit(11, 0, 0)),
            auftrag(2, "Normal", zeit(8, 0, 0)),
        ];
        let ohne_fehler = Grenzen { fehler_s: 0, ..G };
        // Ohne Fehlerstufe faellt der Fehlerauftrag unter das Alter (nach 3600 s) - hier 3600 s alt, also noch nicht
        assert_eq!(
            ids(&plane(&l, jetzt, &ohne_fehler)),
            vec![(Grund::Alter, 2)]
        );
        let ohne_alter = Grenzen { alter_s: 0, ..G };
        assert_eq!(
            ids(&plane(&l, jetzt, &ohne_alter)),
            vec![(Grund::Fehler, 1)]
        );
        let nichts = Grenzen {
            fehler_s: 0,
            alter_s: 0,
            haengend_s: 0,
        };
        assert!(plane(&l, jetzt, &nichts).is_empty());
        // Auftraege "aus der Zukunft" (Uhr geht anders) werden nie entfernt
        let z = vec![auftrag(3, "Error", zeit(13, 0, 0))];
        assert!(plane(&z, jetzt, &G).is_empty());
    }

    #[test]
    fn alter_in_utc_anzeige_in_ortszeit() {
        // Ortszeit liegt 2 Stunden vor UTC (oder wegen der Sommerzeit gerade verschoben): fuer das Alter zaehlt allein UTC
        let jetzt = zeit(12, 0, 0);
        let mut a = auftrag(1, "Error", zeit(11, 59, 20));
        a.eingereicht_lokal = zeit(13, 59, 20);
        assert_eq!(alter_s(&a, jetzt), 40);
        assert_eq!(plane(std::slice::from_ref(&a), jetzt, &G).len(), 1);
        let t = auftrag_text(&a, Grund::Fehler, false, &[]);
        assert!(t.contains("Eingereicht=\"2026-12-18 13:59:20\""), "{}", t);
        // junger Auftrag bleibt jung, auch wenn die Ortszeit ihn viele Stunden alt aussehen laesst
        let mut b = auftrag(2, "Error", zeit(11, 59, 50));
        b.eingereicht_lokal = zeit(3, 0, 0);
        assert!(plane(std::slice::from_ref(&b), jetzt, &G).is_empty());
    }

    #[test]
    fn haengende_auftraege() {
        let jetzt = zeit(12, 0, 0);
        let l = vec![
            auftrag(1, "Deleting", zeit(9, 0, 0)),
            auftrag(2, "Normal", zeit(10, 0, 0)), // genau 7200 s: noch nicht
            auftrag(3, "Normal", zeit(9, 59, 59)), // 7201 s
            auftrag(4, "Normal", zeit(11, 59, 0)),
        ];
        let h: Vec<i64> = haengende(&l, jetzt, &G).iter().map(|a| a.id).collect();
        assert_eq!(h, vec![1, 3]);
        let aus = Grenzen { haengend_s: 0, ..G };
        assert!(haengende(&l, jetzt, &aus).is_empty());
    }

    #[test]
    fn spooldateien_namen() {
        assert!(ist_spooldatei_von("00012.SPL", 12));
        assert!(ist_spooldatei_von("00012.shd", 12));
        assert!(ist_spooldatei_von("100000.SPL", 100000));
        assert!(ist_spooldatei_von("12345.SPL", 12345));
        // Nummern, die nur mit denselben Ziffern beginnen, gehoeren nicht dazu
        assert!(!ist_spooldatei_von("123456.SPL", 12345));
        assert!(!ist_spooldatei_von("00120.SPL", 12));
        assert!(!ist_spooldatei_von("12.SPL", 12));
        // andere Endungen und Namen ebenso nicht
        assert!(!ist_spooldatei_von("00012.TMP", 12));
        assert!(!ist_spooldatei_von("00012", 12));
        assert!(!ist_spooldatei_von("FP00012.SPL", 12));
        assert!(!ist_spooldatei_von("00000.SPL", 0));
        assert!(!ist_spooldatei_von("00001.SPL", -1));
    }

    fn temp_ordner(name: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("ps-bereinigung-{}-{}", name, std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn datei(ordner: &Path, name: &str) -> PathBuf {
        let p = ordner.join(name);
        std::fs::write(&p, "x").unwrap();
        p
    }

    #[test]
    fn spooldateien_werden_gezielt_geloescht() {
        let o = temp_ordner("spl");
        let a1 = datei(&o, "00012.SPL");
        let a2 = datei(&o, "00012.SHD");
        let fremd1 = datei(&o, "00120.SPL");
        let fremd2 = datei(&o, "00013.SPL");
        let fremd3 = datei(&o, "00012.TMP");
        let fremd4 = datei(&o, "notiz.txt");
        std::fs::create_dir(o.join("00012.SPL.d")).unwrap();
        let r = spooldateien_loeschen(&o, &[12, 77]).unwrap();
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].id, 12);
        let mut g = r[0].geloescht.clone();
        g.sort();
        assert_eq!(g, vec!["00012.SHD".to_string(), "00012.SPL".to_string()]);
        assert!(r[0].fehler.is_empty());
        assert!(
            r[1].geloescht.is_empty() && r[1].fehler.is_empty(),
            "keine Dateien: nichts geloescht"
        );
        assert!(!a1.exists() && !a2.exists());
        for f in [&fremd1, &fremd2, &fremd3, &fremd4] {
            assert!(f.exists(), "{} darf nicht geloescht werden", f.display());
        }
        assert!(spooldateien_loeschen(&o.join("gibt-es-nicht"), &[1]).is_err());
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn alte_temporaere_dateien() {
        let o = temp_ordner("tmp");
        let alt = datei(&o, "alt.tmp");
        let alt_gross = datei(&o, "ALT2.TMP");
        let neu = datei(&o, "neu.tmp");
        let anders = datei(&o, "alt.spl");
        let drei_stunden = SystemTime::now() - Duration::from_secs(3 * 3600);
        for f in [&alt, &alt_gross, &anders] {
            std::fs::File::options()
                .write(true)
                .open(f)
                .unwrap()
                .set_modified(drei_stunden)
                .unwrap();
        }
        let (n, fehler) =
            alte_temporaere_loeschen(&o, SystemTime::now() - Duration::from_secs(7200));
        assert_eq!(n, 2, "{:?}", fehler);
        assert!(fehler.is_empty());
        assert!(!alt.exists() && !alt_gross.exists());
        assert!(neu.exists(), "junge Datei bleibt");
        assert!(anders.exists(), "nur *.tmp");
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn nur_der_spoolordner_von_windows() {
        assert!(temporaere_erlaubt(Path::new(
            r"C:\Windows\System32\spool\PRINTERS"
        )));
        assert!(temporaere_erlaubt(Path::new("/x/spool/printers")));
        assert!(temporaere_erlaubt(Path::new(r"D:\Spool\PRINTERS\")));
        assert!(!temporaere_erlaubt(Path::new(
            r"C:\Windows\System32\spool\PRINTERS\alt"
        )));
        assert!(!temporaere_erlaubt(Path::new("/")));
        assert!(!temporaere_erlaubt(Path::new("/x/spool")));
    }

    #[test]
    fn json_der_auftraege() {
        let t = "\u{feff}{\"auftraege\":[\
{\"id\":12,\"drucker\":\"HP LaserJet\",\"status\":\"Error\",\"zeit\":\"2026-12-18 12:59:20\",\"utc\":\"2026-12-18 11:59:20\",\"benutzer\":\"mueller\",\"dokument\":\"a\\u0007b.docx\"},\
{\"id\":\"13\",\"drucker\":\"Canon\",\"status\":\"Normal\",\"zeit\":\"2026-12-18T11:00:00\",\"utc\":\"2026-12-18T10:00:00\",\"benutzer\":\"\",\"dokument\":null},\
{\"id\":0,\"drucker\":\"X\",\"status\":\"Normal\",\"zeit\":\"2026-12-18 10:00:00\",\"utc\":\"2026-12-18 09:00:00\"},\
{\"id\":14,\"drucker\":\"X\",\"status\":\"Normal\",\"zeit\":\"\",\"utc\":\"\"},\
{\"id\":15,\"drucker\":\"X\",\"status\":\"Normal\",\"zeit\":\"2026-12-18 10:00:00\"}],\
\"hinweise\":[\"Kyocera: Zugriff verweigert\"]}";
        let (a, h) = auftraege_aus_json(t).unwrap();
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].id, 12);
        assert_eq!(a[0].drucker, "HP LaserJet");
        assert_eq!(a[0].eingereicht, zeit(11, 59, 20), "UTC fuer das Alter");
        assert_eq!(
            a[0].eingereicht_lokal,
            zeit(12, 59, 20),
            "Ortszeit fuers Protokoll"
        );
        assert_eq!(a[0].dokument, "a b.docx", "Steuerzeichen werden ersetzt");
        assert_eq!(a[1].id, 13, "Nummer als Text");
        assert_eq!(a[1].eingereicht, zeit(10, 0, 0));
        assert_eq!(a[1].eingereicht_lokal, zeit(11, 0, 0));
        assert_eq!(a[1].dokument, "");
        assert_eq!(h.len(), 2);
        assert_eq!(h[0], "Kyocera: Zugriff verweigert");
        assert!(h[1].starts_with("3 Auftraege"), "{:?}", h);
        // PowerShell macht aus Listen mit einem Eintrag gern den Eintrag selbst, aus leeren Listen manchmal null
        let (a, h) = auftraege_aus_json(
            "{\"auftraege\":{\"id\":5,\"drucker\":\"A\",\"status\":\"\",\"zeit\":\"2026-12-18 10:00:00\",\"utc\":\"2026-12-18 09:00:00\"},\"hinweise\":null}",
        )
        .unwrap();
        assert_eq!((a.len(), h.len()), (1, 0));
        let (a, h) = auftraege_aus_json("{\"auftraege\":[],\"hinweise\":[]}").unwrap();
        assert!(a.is_empty() && h.is_empty());
        assert!(auftraege_aus_json("kein json").is_err());
    }

    #[test]
    fn json_nur_ascii() {
        let v = json!([{"p": "Küche \"1\" \u{1F5A8}", "i": 3}, {"p": "plain", "i": 4}]);
        let t = json_ascii(&v);
        assert!(t.is_ascii(), "{}", t);
        assert!(t.contains("K\\u00fcche"), "{}", t);
        assert!(
            t.contains("\\ud83d\\udda8"),
            "Zeichen ausserhalb der Grundebene als Ersatzpaar: {}",
            t
        );
        let zurueck: V = serde_json::from_str(&t).unwrap();
        assert_eq!(zurueck, v, "die Zeichen kommen unveraendert wieder heraus");
        assert_eq!(json_ascii(&json!([])), "[]");
    }

    #[test]
    fn fehlertexte_von_powershell() {
        assert_eq!(
            fehlertext("  Get-Printer : Der Spooler laeuft nicht.\r\n"),
            "Get-Printer : Der Spooler laeuft nicht."
        );
        let clixml = "#< CLIXML\r\n<Objs Version=\"1.1.0.1\"><S S=\"Error\">Get-Printer : Zugriff _x000D__x000A_</S><S S=\"Error\">verweigert &amp; so</S></Objs>";
        assert_eq!(fehlertext(clixml), "Get-Printer : Zugriff verweigert & so");
        assert_eq!(
            fehlertext("#< CLIXML\n<Objs/>"),
            "PowerShell meldet einen Fehler."
        );
        assert_eq!(fehlertext(""), "");
    }

    // ----- nachgebildete Warteschlange -----
    struct Nachbau {
        auftraege: RefCell<Vec<Auftrag>>,
        hinweise: Vec<String>,
        lesefehler: RefCell<Option<String>>,
        /// Auftraege (Nummern), die sich nicht entfernen lassen
        nicht_entfernbar: Vec<i64>,
        /// Auftraege, die auch nach dem Entfernen stehen bleiben (hängen im Druckdienst)
        bleiben: Vec<i64>,
        stoppen_fehler: Option<String>,
        /// Anzahl der Startversuche, die scheitern
        starten_scheitert: RefCell<u32>,
        ordner: Result<PathBuf, String>,
        aufrufe: RefCell<Vec<String>>,
    }

    impl Nachbau {
        fn neu(auftraege: Vec<Auftrag>, ordner: PathBuf) -> Nachbau {
            Nachbau {
                auftraege: RefCell::new(auftraege),
                hinweise: vec![],
                lesefehler: RefCell::new(None),
                nicht_entfernbar: vec![],
                bleiben: vec![],
                stoppen_fehler: None,
                starten_scheitert: RefCell::new(0),
                ordner: Ok(ordner),
                aufrufe: RefCell::new(vec![]),
            }
        }
        fn aufrufe(&self) -> Vec<String> {
            self.aufrufe.borrow().clone()
        }
    }

    impl Warteschlange for Nachbau {
        fn auftraege(&self) -> Result<(Vec<Auftrag>, Vec<String>), String> {
            self.aufrufe.borrow_mut().push("lesen".into());
            if let Some(e) = self.lesefehler.borrow().clone() {
                return Err(e);
            }
            Ok((self.auftraege.borrow().clone(), self.hinweise.clone()))
        }
        fn entfernen(&self, auftraege: &[&Auftrag]) -> Vec<Result<(), String>> {
            self.aufrufe
                .borrow_mut()
                .push(format!("entfernen {}", auftraege.len()));
            auftraege
                .iter()
                .map(|a| {
                    if self.nicht_entfernbar.contains(&a.id) {
                        return Err("Zugriff verweigert".to_string());
                    }
                    if !self.bleiben.contains(&a.id) {
                        self.auftraege.borrow_mut().retain(|x| x.id != a.id);
                    }
                    Ok(())
                })
                .collect()
        }
        fn spooler_stoppen(&self) -> Result<(), String> {
            self.aufrufe.borrow_mut().push("stoppen".into());
            match &self.stoppen_fehler {
                Some(e) => Err(e.clone()),
                None => Ok(()),
            }
        }
        fn spooler_starten(&self) -> Result<(), String> {
            self.aufrufe.borrow_mut().push("starten".into());
            let mut n = self.starten_scheitert.borrow_mut();
            if *n > 0 {
                *n -= 1;
                return Err("Zeitueberschreitung".into());
            }
            Ok(())
        }
        fn spool_ordner(&self) -> Result<PathBuf, String> {
            self.ordner.clone()
        }
        fn warten(&self, _d: Duration) {}
    }

    struct Lauf2 {
        erg: Ergebnis,
        meldungen: Vec<(log::Stufe, String)>,
    }

    fn lauf(w: &Nachbau, wechsel: &mut log::Wechsel, erlaubt: bool, abbruch: bool) -> Lauf2 {
        let a = move || abbruch;
        let o = Optionen {
            grenzen: G,
            mit_dokument: false,
            spooler_erlaubt: erlaubt,
            jetzt: zeit(12, 0, 0),
            jetzt_system: SystemTime::now(),
            abbruch: &a,
        };
        let mut m = Vec::new();
        let erg = bereinige(w, &o, wechsel, &mut |s, t| m.push((s, t)));
        Lauf2 { erg, meldungen: m }
    }

    fn texte(l: &Lauf2) -> String {
        l.meldungen
            .iter()
            .map(|(s, t)| format!("[{}] {}", s.text(), t))
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn ablauf_ohne_befund_schreibt_nichts() {
        let o = temp_ordner("leer");
        let w = Nachbau::neu(vec![auftrag(1, "Normal", zeit(11, 59, 0))], o.clone());
        let l = lauf(&w, &mut log::Wechsel::default(), true, false);
        assert_eq!(l.erg.gelesen, 1);
        assert_eq!(l.erg.entfernt(), 0);
        assert!(l.meldungen.is_empty(), "{}", texte(&l));
        assert_eq!(
            w.aufrufe(),
            vec!["lesen"],
            "kein Eingriff, auch nicht am Spooler"
        );
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn ablauf_entfernt_und_protokolliert_ohne_dokumentnamen() {
        let o = temp_ordner("entf");
        let w = Nachbau::neu(
            vec![
                auftrag(3, "Error", zeit(11, 59, 20)),
                auftrag(5, "Normal", zeit(10, 59, 0)),
                auftrag(6, "Normal", zeit(11, 59, 50)),
            ],
            o.clone(),
        );
        let l = lauf(&w, &mut log::Wechsel::default(), true, false);
        assert_eq!((l.erg.fehler, l.erg.alter, l.erg.haengend), (1, 1, 0));
        assert_eq!(l.erg.misslungen, 0);
        assert_eq!(w.auftraege.borrow().len(), 1);
        assert_eq!(l.meldungen.len(), 2, "{}", texte(&l));
        let t = texte(&l);
        assert!(t.contains("[INFO] Auftrag entfernt: Grund=Fehler, Auftrag=3, Drucker=\"HP LaserJet\", Benutzer=mueller, Eingereicht=\"2026-12-18 11:59:20\", Status=Error"), "{}", t);
        assert!(t.contains("Grund=Alter, Auftrag=5"), "{}", t);
        assert!(
            !t.contains("Zeugnis"),
            "Dokumentname gehoert nur mit Erlaubnis ins Protokoll: {}",
            t
        );
        // Nach dem Entfernen wird noch einmal gelesen, um haengende Auftraege zu finden
        assert_eq!(w.aufrufe(), vec!["lesen", "entfernen 2", "lesen"]);
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn ablauf_mit_dokumentnamen_wenn_erlaubt() {
        let o = temp_ordner("dok");
        let w = Nachbau::neu(vec![auftrag(3, "Error", zeit(11, 59, 20))], o.clone());
        let a = || false;
        let opt = Optionen {
            grenzen: G,
            mit_dokument: true,
            spooler_erlaubt: true,
            jetzt: zeit(12, 0, 0),
            jetzt_system: SystemTime::now(),
            abbruch: &a,
        };
        let mut m = Vec::new();
        bereinige(&w, &opt, &mut log::Wechsel::default(), &mut |s, t| {
            m.push((s, t))
        });
        assert!(m[0].1.contains("Dokument=Zeugnis.docx"), "{:?}", m);
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn misslungenes_entfernen_wird_nur_einmal_gemeldet() {
        let o = temp_ordner("miss");
        let mut w = Nachbau::neu(vec![auftrag(3, "Error", zeit(11, 59, 20))], o.clone());
        w.nicht_entfernbar = vec![3];
        let mut wechsel = log::Wechsel::default();
        let l1 = lauf(&w, &mut wechsel, true, false);
        assert_eq!(l1.erg.misslungen, 1);
        assert_eq!(l1.meldungen.len(), 1);
        assert_eq!(l1.meldungen[0].0, log::Stufe::Warn);
        assert!(l1.meldungen[0]
            .1
            .contains("Auftrag konnte nicht entfernt werden: Grund=Fehler, Auftrag=3"));
        assert!(l1.meldungen[0].1.contains("Fehler=\"Zugriff verweigert\""));
        // naechster Lauf: derselbe Fehler, keine neue Meldung (der Zaehler steigt trotzdem)
        let l2 = lauf(&w, &mut wechsel, true, false);
        assert_eq!(l2.erg.misslungen, 1);
        assert!(l2.meldungen.is_empty(), "{}", texte(&l2));
        // Ist der Auftrag weg, wird die Merkung vergessen
        w.auftraege.borrow_mut().clear();
        lauf(&w, &mut wechsel, true, false);
        assert!(!wechsel.bekannt("entfernen:HP LaserJet:3"));
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn lesefehler_einmal_melden_und_erholung_melden() {
        let o = temp_ordner("lese");
        let w = Nachbau::neu(vec![], o.clone());
        *w.lesefehler.borrow_mut() = Some("Der Spooler laeuft nicht".into());
        let mut wechsel = log::Wechsel::default();
        let l1 = lauf(&w, &mut wechsel, true, false);
        assert_eq!(l1.erg.meldung, "Der Spooler laeuft nicht");
        assert_eq!(l1.meldungen.len(), 1);
        assert_eq!(l1.meldungen[0].0, log::Stufe::Fehler);
        assert!(
            lauf(&w, &mut wechsel, true, false).meldungen.is_empty(),
            "gleicher Fehler: still"
        );
        *w.lesefehler.borrow_mut() = None;
        let l3 = lauf(&w, &mut wechsel, true, false);
        assert!(l3.erg.meldung.is_empty());
        assert_eq!(l3.meldungen.len(), 1);
        assert_eq!(l3.meldungen[0].0, log::Stufe::Info);
        assert!(l3.meldungen[0].1.contains("wieder"));
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn hinweise_zu_einzelnen_druckern() {
        let o = temp_ordner("hinw");
        let mut w = Nachbau::neu(vec![], o.clone());
        w.hinweise = vec!["Kyocera: Zugriff verweigert".into()];
        let mut wechsel = log::Wechsel::default();
        let l1 = lauf(&w, &mut wechsel, true, false);
        assert_eq!(l1.meldungen.len(), 1);
        assert_eq!(l1.meldungen[0].0, log::Stufe::Warn);
        assert!(lauf(&w, &mut wechsel, true, false).meldungen.is_empty());
        let _ = std::fs::remove_dir_all(&o);
    }

    fn haengender_fall(o: &Path) -> Nachbau {
        // 1: haengt im Druckdienst (Deleting, 3 Stunden alt) - 2: Fehler, wird entfernt, bleibt aber stehen
        let mut w = Nachbau::neu(
            vec![
                auftrag(1, "Deleting", zeit(9, 0, 0)),
                auftrag(2, "Error", zeit(8, 0, 0)),
                auftrag(3, "Normal", zeit(11, 59, 0)),
            ],
            o.to_path_buf(),
        );
        w.bleiben = vec![2];
        w
    }

    #[test]
    fn haengende_stufe_stoppt_loescht_startet() {
        let o = temp_ordner("haengt");
        let spl1 = datei(&o, "00001.SPL");
        let shd1 = datei(&o, "00001.SHD");
        let spl2 = datei(&o, "00002.SPL");
        let spl3 = datei(&o, "00003.SPL");
        let tmp_alt = datei(&o, "alt.tmp");
        let tmp_neu = datei(&o, "neu.tmp");
        std::fs::File::options()
            .write(true)
            .open(&tmp_alt)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(3 * 3600))
            .unwrap();
        // der Ordner heisst nicht "PRINTERS": temporaere Dateien bleiben unberuehrt
        let w = haengender_fall(&o);
        let l = lauf(&w, &mut log::Wechsel::default(), true, false);
        assert_eq!(
            w.aufrufe(),
            vec!["lesen", "entfernen 1", "lesen", "stoppen", "starten"]
        );
        assert!(l.erg.spooler_versucht);
        assert_eq!(l.erg.fehler, 1, "Auftrag 2");
        assert_eq!(
            l.erg.haengend, 2,
            "Auftraege 1 und 2 haengen und verlieren ihre Spooldateien"
        );
        assert!(l.erg.meldung.is_empty());
        assert!(!spl1.exists() && !shd1.exists() && !spl2.exists());
        assert!(spl3.exists(), "Auftrag 3 haengt nicht");
        assert!(
            tmp_alt.exists() && tmp_neu.exists(),
            "Ordner ist nicht der Spoolordner von Windows"
        );
        let t = texte(&l);
        assert!(
            t.contains(
                "2 haengende Auftraege (aelter als 7200 Sekunden): Der Spooler wird angehalten."
            ),
            "{}",
            t
        );
        assert!(t.contains("Auftrag entfernt: Grund=Haengend, Auftrag=1, Drucker=\"HP LaserJet\", Benutzer=mueller, Eingereicht=\"2026-12-18 09:00:00\", Status=Deleting, Dateien=\"00001.SHD 00001.SPL\""), "{}", t);
        assert!(t.contains("Der Spooler wurde angehalten."));
        assert!(t.contains("Der Spooler wurde gestartet."));
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn temporaere_dateien_im_spoolordner() {
        let wurzel = temp_ordner("spoolwurzel");
        let o = wurzel.join("PRINTERS");
        std::fs::create_dir_all(&o).unwrap();
        datei(&o, "00001.SPL");
        let tmp_alt = datei(&o, "alt.tmp");
        let tmp_neu = datei(&o, "neu.tmp");
        std::fs::File::options()
            .write(true)
            .open(&tmp_alt)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(3 * 3600))
            .unwrap();
        let w = haengender_fall(&o);
        let l = lauf(&w, &mut log::Wechsel::default(), true, false);
        assert!(!tmp_alt.exists());
        assert!(tmp_neu.exists());
        assert!(
            texte(&l).contains("1 alte temporaere Dateien im Spoolordner geloescht."),
            "{}",
            texte(&l)
        );
        let _ = std::fs::remove_dir_all(&wurzel);
    }

    #[test]
    fn spooler_wird_immer_wieder_gestartet() {
        // Der Spoolordner fehlt: nichts wird geloescht, der Spooler startet trotzdem wieder
        let o = temp_ordner("ordnerfehlt");
        let mut w = haengender_fall(&o);
        w.ordner = Err("kein Ordner".into());
        let l = lauf(&w, &mut log::Wechsel::default(), true, false);
        assert_eq!(w.aufrufe().last().unwrap(), "starten");
        assert!(
            texte(&l).contains("[FEHLER] Der Spoolordner ist unbekannt"),
            "{}",
            texte(&l)
        );
        assert_eq!(l.erg.haengend, 0);

        // Der Ordner ist nicht lesbar: ebenso
        let mut w = haengender_fall(&o);
        w.ordner = Ok(o.join("gibt-es-nicht"));
        lauf(&w, &mut log::Wechsel::default(), true, false);
        assert_eq!(w.aufrufe().last().unwrap(), "starten");
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn start_wird_wiederholt() {
        let o = temp_ordner("start");
        let w = haengender_fall(&o);
        *w.starten_scheitert.borrow_mut() = 2;
        let l = lauf(&w, &mut log::Wechsel::default(), true, false);
        let starts = w.aufrufe().iter().filter(|a| *a == "starten").count();
        assert_eq!(starts, 3, "zwei Fehlversuche, dann gelungen");
        assert!(l.erg.meldung.is_empty());
        assert!(texte(&l).contains("Der Spooler wurde gestartet."));

        // scheitert er dreimal, ist das ein Fehler im Protokoll
        let w = haengender_fall(&o);
        *w.starten_scheitert.borrow_mut() = 5;
        let l = lauf(&w, &mut log::Wechsel::default(), true, false);
        let starts = w.aufrufe().iter().filter(|a| *a == "starten").count();
        assert_eq!(starts, 3);
        assert_eq!(l.erg.meldung, "Zeitueberschreitung");
        assert!(
            texte(&l).contains(
                "[FEHLER] Der Spooler konnte nicht gestartet werden, es kann niemand drucken"
            ),
            "{}",
            texte(&l)
        );
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn stoppen_scheitert_dann_wird_gestartet() {
        let o = temp_ordner("stopp");
        let spl = datei(&o, "00001.SPL");
        let mut w = haengender_fall(&o);
        w.stoppen_fehler = Some("Dienst reagiert nicht".into());
        let mut wechsel = log::Wechsel::default();
        let l = lauf(&w, &mut wechsel, true, false);
        assert!(
            spl.exists(),
            "ohne angehaltenen Spooler wird nichts geloescht"
        );
        assert_eq!(w.aufrufe().last().unwrap(), "starten", "sicherheitshalber");
        assert_eq!(l.erg.meldung, "Dienst reagiert nicht");
        assert!(l.erg.spooler_versucht);
        assert!(texte(&l).contains(
            "[FEHLER] Der Spooler konnte nicht angehalten werden: Dienst reagiert nicht"
        ));
        // derselbe Fehler beim naechsten Versuch: keine zweite Meldung
        let w2 = {
            let mut x = haengender_fall(&o);
            x.stoppen_fehler = Some("Dienst reagiert nicht".into());
            x
        };
        let l2 = lauf(&w2, &mut wechsel, true, false);
        assert!(
            !texte(&l2).contains("konnte nicht angehalten werden"),
            "{}",
            texte(&l2)
        );
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn spooler_pause_und_abbruch() {
        let o = temp_ordner("pause");
        let spl = datei(&o, "00001.SPL");
        // Mindestabstand noch nicht erreicht: kein Eingriff, ein Hinweis (nur einmal)
        let w = haengender_fall(&o);
        let mut wechsel = log::Wechsel::default();
        let l = lauf(&w, &mut wechsel, false, false);
        assert!(!w.aufrufe().contains(&"stoppen".to_string()));
        assert!(!l.erg.spooler_versucht);
        assert!(spl.exists());
        assert!(texte(&l).contains("[WARN] 2 haengende Auftraege, aber der Spooler wurde vor weniger als 10 Minuten angehalten"), "{}", texte(&l));
        let w2 = haengender_fall(&o);
        let l2 = lauf(&w2, &mut wechsel, false, false);
        assert!(
            l2.meldungen
                .iter()
                .all(|(_, t)| !t.contains("haengende Auftraege")),
            "{}",
            texte(&l2)
        );

        // Der Server wird beendet: die gefaehrliche Stufe beginnt nicht
        let w3 = haengender_fall(&o);
        let l3 = lauf(&w3, &mut log::Wechsel::default(), true, true);
        assert!(!w3.aufrufe().contains(&"stoppen".to_string()));
        assert!(!l3.erg.spooler_versucht);
        assert!(spl.exists());
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn haengend_ausgeschaltet() {
        let o = temp_ordner("aus");
        let w = haengender_fall(&o);
        let a = || false;
        let opt = Optionen {
            grenzen: Grenzen { haengend_s: 0, ..G },
            mit_dokument: false,
            spooler_erlaubt: true,
            jetzt: zeit(12, 0, 0),
            jetzt_system: SystemTime::now(),
            abbruch: &a,
        };
        let mut m = Vec::new();
        let erg = bereinige(&w, &opt, &mut log::Wechsel::default(), &mut |s, t| {
            m.push((s, t))
        });
        assert!(!erg.spooler_versucht);
        assert_eq!(w.aufrufe(), vec!["lesen", "entfernen 1"]);
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn auftraege_ohne_spooldateien_werden_gemeldet() {
        let o = temp_ordner("ohnedatei");
        let w = Nachbau::neu(vec![auftrag(9, "Deleting", zeit(8, 0, 0))], o.clone());
        let l = lauf(&w, &mut log::Wechsel::default(), true, false);
        assert_eq!(l.erg.haengend, 0);
        assert!(
            texte(&l).contains(
                "[WARN] Keine Spooldateien des Auftrags gefunden: Grund=Haengend, Auftrag=9"
            ),
            "{}",
            texte(&l)
        );
        assert_eq!(w.aufrufe().last().unwrap(), "starten");
        let _ = std::fs::remove_dir_all(&o);
    }

    #[test]
    fn frist_text_fuer_das_protokoll() {
        assert_eq!(
            fristen_text(&G),
            "Fehler nach 30 s, Alter nach 3600 s, haengend nach 7200 s"
        );
        assert_eq!(
            fristen_text(&Grenzen {
                fehler_s: 0,
                alter_s: 60,
                haengend_s: 0
            }),
            "Fehler nach aus, Alter nach 60 s, haengend nach aus"
        );
    }

    // ----- Programme starten (unter Linux mit sh) -----
    #[cfg(unix)]
    fn sh(skript: &str) -> Command {
        let mut c = Command::new("sh");
        c.args(["-c", skript]);
        c
    }

    #[cfg(unix)]
    #[test]
    fn programm_ausgaben_und_codes() {
        let l = programm_ausfuehren(
            sh("echo aus; echo fehler 1>&2; exit 3"),
            None,
            Duration::from_secs(10),
        )
        .unwrap();
        assert_eq!(l.code, Some(3));
        assert_eq!(l.aus.trim(), "aus");
        assert_eq!(l.fehler.trim(), "fehler");
        // Eingabe wird durchgereicht
        let l = programm_ausfuehren(sh("cat"), Some(b"hallo".to_vec()), Duration::from_secs(10))
            .unwrap();
        assert_eq!((l.code, l.aus.as_str()), (Some(0), "hallo"));
        // nicht vorhandenes Programm
        assert!(programm_ausfuehren(
            Command::new("gibt-es-sicher-nicht-123"),
            None,
            Duration::from_secs(1)
        )
        .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn programm_grosse_ausgabe_blockiert_nicht() {
        // Weit mehr als der Rohrpuffer (64 KB) fasst, auch auf der Fehlerausgabe
        let l = programm_ausfuehren(
            sh("head -c 600000 /dev/zero | tr '\\0' 'a'; head -c 300000 /dev/zero | tr '\\0' 'b' 1>&2"),
            None,
            Duration::from_secs(20),
        )
        .unwrap();
        assert_eq!(l.code, Some(0));
        assert_eq!(l.aus.len(), 600000);
        assert_eq!(l.fehler.len(), 300000);
        // und grosse Eingabe
        let eingabe = vec![b'x'; 500000];
        let l = programm_ausfuehren(sh("wc -c"), Some(eingabe), Duration::from_secs(20)).unwrap();
        assert_eq!(l.aus.trim(), "500000");
    }

    #[cfg(unix)]
    #[test]
    fn programm_frist_bricht_ab() {
        let start = Instant::now();
        let l = programm_ausfuehren(sh("sleep 30"), None, Duration::from_millis(300)).unwrap();
        assert_eq!(l.code, None);
        assert!(start.elapsed() < Duration::from_secs(5));
    }
}
