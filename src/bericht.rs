//! Berichte per E-Mail: Zeitplan, Eingaben, Daten, HTML- und Textfassung, CSV-Anhaenge, Versand ueber SMTP, Standortberichte.
//! Alle Einstellungen (SMTP, Berichte, Laeufe) liegen in der Datenbank (stat_einstellung, stat_report, stat_report_lauf).
//! Umlaute im Bericht stehen als HTML-Entitaeten (&auml; usw.).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

use chrono::{Datelike, Duration as CDur, NaiveDate, NaiveDateTime, NaiveTime};

use crate::standard::METRIK_NAMEN;
use crate::statistik::{self, GeraetBasis, MatEintrag, Zeitraum};
use crate::util::{self, log, Jx, Qs};
use crate::{
    anmeldung, bail, benutzer, db, einst, json, prm, statistik_daten, zugriff, Err, Map, R, V,
};

// ---------------------------- Typen ----------------------------
#[derive(Clone, Default)]
pub struct MailAnhang {
    pub name: String,
    pub bytes: Vec<u8>,
}

/// Ein Bericht: Zeile aus stat_report oder bereinigte Eingabe der Oberflaeche
#[derive(Clone, Default)]
pub struct BerichtDef {
    pub name: String,
    pub aktiv: bool,
    pub wochentag: i64,
    pub uhrzeit: String,
    pub empfaenger: String,
    pub betreff: String,
    pub zeitraum: String,
    pub inhalt: String,
    pub csv_anhang: bool,
    /// Geraete-IDs, auf die der Bericht beschraenkt ist. Leer = alle Geraete (steht nicht in stat_report)
    pub geraete: Vec<i64>,
}

impl BerichtDef {
    pub fn aus_zeile(r: &Map<String, V>) -> BerichtDef {
        BerichtDef {
            name: r.s("name"),
            aktiv: r.b("aktiv"),
            wochentag: r.l("wochentag"),
            uhrzeit: r.s("uhrzeit"),
            empfaenger: r.s("empfaenger"),
            betreff: r.s("betreff"),
            zeitraum: r.s("zeitraum"),
            inhalt: r.s("inhalt"),
            csv_anhang: r.b("csv_anhang"),
            geraete: Vec::new(),
        }
    }
}

/// Zeitraum eines Berichts (Vorwoche, letzte 7 Tage, ...) mit Anzeigenamen
#[derive(Clone)]
pub struct BerichtZeitraum {
    pub z: Zeitraum,
    pub name: String,
}

#[derive(Default)]
pub struct BerichtInhalt {
    pub betreff: String,
    pub html: String,
    pub text: String,
    pub anhaenge: Vec<MailAnhang>,
}

/// Empfaenger je Standort und Liste der Berichte mit der Option "je Standort"
#[derive(Default)]
struct StandortKonfig {
    empfaenger: BTreeMap<String, String>,
    berichte: Vec<i64>,
}

struct MatZeile {
    geraet: String,
    standort: String,
    farbe: String,
    prozent: i64,
    kritisch: bool,
}

struct OfflineZeile {
    geraet: String,
    standort: String,
    zuletzt: Option<NaiveDateTime>,
    /// "Nicht erreichbar" oder "Keine Daten (Ping 3 ms)": antwortet das Geraet, liegt das Problem bei der Abfrage
    status: String,
}

struct SgMaterial {
    name: String,
    art: String,
    farbe: String,
    prozent: Option<i64>,
    verbrauch: String,
    verbrauch_vor: String,
    rang: i64,
}

struct SgGeraet {
    name: String,
    modell: String,
    raum: String,
    status: String,
    akt: f64,
    vor: f64,
    farbe: Option<f64>,
    sw: Option<f64>,
    reihe_akt: Vec<f64>,
    reihe_vor: Vec<f64>,
    material: Vec<SgMaterial>,
}

struct SgStandort {
    name: String,
    nummer: String,
    geraete: Vec<SgGeraet>,
    akt: f64,
    vor: f64,
    kritisch: i64,
    niedrig: i64,
}

struct SgDaten {
    standorte: Vec<SgStandort>,
    labels: Vec<String>,
    von: NaiveDate,
    bis: NaiveDate,
    vor_von: NaiveDate,
    vor_bis: NaiveDate,
    gruppe: i64,
    t_warn: i64,
    t_krit: i64,
}

struct BerichtDaten {
    inhalt: Vec<String>,
    uebersicht: V,
    material: Option<Vec<MatZeile>>,
    standort_geraete: Option<SgDaten>,
    fehler: Option<V>,
    geraete: Option<V>,
    offline: Option<Vec<OfflineZeile>>,
    benutzer: Option<V>,
    benutzer_csv: Option<MailAnhang>,
    /// Namen der Geraete, auf die der Bericht beschraenkt ist. None = alle Geraete.
    auswahl: Option<Vec<String>>,
}

struct BalkenZeile {
    name: String,
    wert: f64,
    zusatz: String,
}

// Auswahl fuer die Oberflaeche
const INHALT_OPTIONEN: &[(&str, &str)] = &[
    ("kpi", "Kennzahlen"),
    ("verlauf", "Verlauf"),
    ("standorte", "Standorte"),
    ("geraete", "Top-Geraete"),
    ("material", "Verbrauchsmaterial"),
    (
        "standortgeraete",
        "Geraete je Standort (Drucke und Verbrauchsmaterial im Vergleich)",
    ),
    ("fehler", "Fehler"),
    ("offline", "Nicht erreichbare Geraete"),
    ("benutzer_kpi", "Benutzer: Kennzahlen"),
    (
        "benutzer_verlauf",
        "Benutzer: Verlauf der gedruckten Seiten",
    ),
    ("benutzer_top", "Benutzer: Top 10"),
    ("benutzer_gruppen", "Benutzer: Gruppen (Abteilungen)"),
    ("benutzer_drucker", "Benutzer: Drucker"),
];

const ZEITRAUM_OPTIONEN: &[(&str, &str)] = &[
    ("vorwoche", "Vorwoche (Montag bis Sonntag)"),
    ("letzte7", "Letzte 7 Tage"),
    ("vormonat", "Vormonat"),
    ("letzte30", "Letzte 30 Tage"),
];

const WOCHENTAG_NAMEN: [&str; 8] = [
    "",
    "Montag",
    "Dienstag",
    "Mittwoch",
    "Donnerstag",
    "Freitag",
    "Samstag",
    "Sonntag",
];

const BERICHT_SPALTEN: &str = "report_id, name, aktiv, wochentag, uhrzeit, empfaenger, betreff, zeitraum, inhalt, csv_anhang, letzter_lauf, letzter_status, letzte_meldung";

fn arr(v: &V) -> Vec<V> {
    v.as_array().cloned().unwrap_or_default()
}

// ---------------------------- Zeitraum und Termine ----------------------------
pub fn get_bericht_zeitraum(kennung: &str, jetzt: NaiveDateTime) -> BerichtZeitraum {
    let heute = jetzt.date();
    let (von, bis, name);
    match kennung.to_lowercase().as_str() {
        "letzte7" => {
            bis = heute - CDur::days(1);
            von = bis - CDur::days(6);
            name = "Letzte 7 Tage";
        }
        "letzte30" => {
            bis = heute - CDur::days(1);
            von = bis - CDur::days(29);
            name = "Letzte 30 Tage";
        }
        "vormonat" => {
            let ersten_diesen = heute.with_day(1).unwrap();
            let vm = if ersten_diesen.month() == 1 {
                NaiveDate::from_ymd_opt(ersten_diesen.year() - 1, 12, 1)
            } else {
                NaiveDate::from_ymd_opt(ersten_diesen.year(), ersten_diesen.month() - 1, 1)
            };
            von = vm.unwrap();
            bis = ersten_diesen - CDur::days(1);
            name = "Vormonat";
        }
        _ => {
            let off = heute.weekday().num_days_from_monday() as i64;
            let montag = heute - CDur::days(off);
            von = montag - CDur::days(7);
            bis = montag - CDur::days(1);
            name = "Vorwoche";
        }
    }
    BerichtZeitraum {
        z: Zeitraum {
            von,
            bis,
            bis_exkl: bis + CDur::days(1),
            tage: (bis - von).num_days() + 1,
            raster: "tag".into(),
        },
        name: name.to_string(),
    }
}

fn termin_zeit(tag: NaiveDate, uhrzeit: &str) -> NaiveDateTime {
    let t: Vec<&str> = uhrzeit.split(':').collect();
    let h: u32 = t.first().and_then(|x| x.parse().ok()).unwrap_or(0);
    let m: u32 = t.get(1).and_then(|x| x.parse().ok()).unwrap_or(0);
    tag.and_time(NaiveTime::from_hms_opt(h, m, 0).unwrap())
}

fn uhrzeit_ok(uhrzeit: &str) -> bool {
    util::rx_opt(r"^([01]\d|2[0-3]):[0-5]\d$", false).is_match(uhrzeit)
}

fn iso_tag(d: NaiveDate) -> i64 {
    d.weekday().number_from_monday() as i64
}

/// Letzter Termin (Wochentag 1 = Montag ... 7 = Sonntag, Uhrzeit HH:MM) bis einschliesslich jetzt
pub fn letzter_termin(
    wochentag: i64,
    uhrzeit: &str,
    jetzt: NaiveDateTime,
) -> Option<NaiveDateTime> {
    if !uhrzeit_ok(uhrzeit) {
        return None;
    }
    for i in 0..=7 {
        let d = jetzt.date() - CDur::days(i);
        if iso_tag(d) != wochentag {
            continue;
        }
        let t = termin_zeit(d, uhrzeit);
        if t <= jetzt {
            return Some(t);
        }
    }
    None
}

pub fn naechster_termin(
    wochentag: i64,
    uhrzeit: &str,
    jetzt: NaiveDateTime,
) -> Option<NaiveDateTime> {
    if !uhrzeit_ok(uhrzeit) {
        return None;
    }
    for i in 0..=7 {
        let d = jetzt.date() + CDur::days(i);
        if iso_tag(d) != wochentag {
            continue;
        }
        let t = termin_zeit(d, uhrzeit);
        if t > jetzt {
            return Some(t);
        }
    }
    None
}

// ---------------------------- Eingaben pruefen ----------------------------
pub fn empfaenger_liste(text: &str) -> Vec<String> {
    let mut liste: Vec<String> = Vec::new();
    for t in util::teile(text, r"[,;\s]+") {
        let a = t.trim().to_string();
        if !a.is_empty() && !liste.contains(&a) {
            liste.push(a);
        }
    }
    liste
}

pub fn test_mailadresse(adresse: &str) -> bool {
    util::rx("^[^@\\s<>\",;()\\[\\]\\\\]+@[^@\\s<>\",;()\\[\\]\\\\]+\\.[^@\\s<>\",;()\\[\\]\\\\]+$")
        .is_match(adresse)
}

fn inhalt_bekannt(k: &str) -> bool {
    INHALT_OPTIONEN
        .iter()
        .any(|(s, _)| s.eq_ignore_ascii_case(k))
}

fn zeitraum_bekannt(k: &str) -> bool {
    ZEITRAUM_OPTIONEN
        .iter()
        .any(|(s, _)| s.eq_ignore_ascii_case(k))
}

pub fn inhalt_liste(text: &str) -> Vec<String> {
    let mut liste: Vec<String> = Vec::new();
    for t in util::teile(text, r"[,;\s]+") {
        let k = t.trim().to_string();
        if !k.is_empty() && inhalt_bekannt(&k) && !liste.contains(&k) {
            liste.push(k);
        }
    }
    liste
}

fn bericht_betreff(bericht: &BerichtDef, z: &Zeitraum) -> String {
    let vorlage = if bericht.betreff.is_empty() {
        "PrintStat: {name} ({von} - {bis})"
    } else {
        bericht.betreff.as_str()
    };
    let t = vorlage
        .replace("{name}", &bericht.name)
        .replace("{von}", &datum(&z.von))
        .replace("{bis}", &datum(&z.bis))
        .replace("{kw}", &z.von.iso_week().week().to_string());
    util::ersetze(&t, "[\r\n]+", " ").trim().to_string()
}

// ---------------------------- Formate ----------------------------
fn gruppiert(n: i64) -> String {
    let neg = n < 0;
    let s = n.abs().to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push('.');
        }
        out.push(c);
    }
    if neg {
        format!("-{}", out)
    } else {
        out
    }
}

/// Ganzzahl mit Tausenderpunkt (wie "N0" in de-DE)
fn zahl(wert: f64) -> String {
    gruppiert(wert.round() as i64)
}

fn zahl_v(v: &V) -> String {
    if v.is_null() {
        "-".into()
    } else {
        zahl(util::d(v))
    }
}

fn dezimal1(x: f64) -> String {
    format!("{:.1}", x).replace('.', ",")
}

fn datum(d: &NaiveDate) -> String {
    d.format("%d.%m.%Y").to_string()
}

fn datum_zeit(z: Option<NaiveDateTime>) -> String {
    match z {
        Some(z) => z.format("%d.%m.%Y %H:%M").to_string(),
        None => "-".into(),
    }
}

fn inh(d: &BerichtDaten, k: &str) -> bool {
    d.inhalt.iter().any(|x| x.eq_ignore_ascii_case(k))
}

/// Aenderung in Prozent mit Pfeil (Text statt nur Farbe)
fn aenderung(neu: f64, alt: f64) -> String {
    if alt > 0.0 {
        let dp = 100.0 * (neu - alt) / alt;
        let pfeil = if dp < 0.0 { "&#9660;" } else { "&#9650;" };
        return format!("{} {} %", pfeil, dezimal1(dp.abs()));
    }
    if neu > 0.0 {
        return "neu".into();
    }
    "-".into()
}

fn prozent_zur_vorperiode(neu: f64, alt: f64) -> String {
    if alt <= 0.0 {
        return String::new();
    }
    let dp = 100.0 * (neu - alt) / alt;
    let pfeil = if dp < 0.0 { "&#9660;" } else { "&#9650;" };
    format!("{} {} % zur Vorperiode", pfeil, dezimal1(dp.abs()))
}

fn h(t: &str) -> String {
    util::html(t)
}

// ---------------------------- HTML-Bausteine (E-Mail: Tabellen und Inline-Stile) ----------------------------
fn mail_sektion(titel: &str, inhalt: &str) -> String {
    format!("<tr><td style=\"padding:22px 24px 0 24px;\"><div style=\"font-size:12px;font-weight:600;color:#52514e;text-transform:uppercase;letter-spacing:0.05em;padding-bottom:8px;border-bottom:1px solid #e1e0d9;\">{}</div>{}</td></tr>", titel, inhalt)
}

fn mail_hinweis(html: &str) -> String {
    format!(
        "<div style=\"font-size:13px;color:#52514e;padding-top:10px;\">{}</div>",
        html
    )
}

fn mail_kpi(label: &str, wert: &str, zusatz: &str) -> String {
    format!("<td width=\"25%\" valign=\"top\" style=\"padding:10px 12px;border:1px solid #e1e0d9;\"><div style=\"font-size:12px;color:#52514e;\">{}</div><div style=\"font-size:24px;font-weight:600;color:#0b0b0b;padding-top:4px;\">{}</div><div style=\"font-size:12px;color:#52514e;padding-top:2px;\">{}</div></td>", label, wert, zusatz)
}

/// Waagerechte Balken
fn mail_balken(zeilen: &[BalkenZeile], farbe: &str) -> String {
    let max = zeilen.iter().fold(0.0f64, |a, z| a.max(z.wert));
    let mut sb = String::from("<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"border-collapse:collapse;margin-top:6px;\">");
    for z in zeilen {
        let proz = if max > 0.0 && z.wert > 0.0 {
            ((100.0 * z.wert / max).round() as i64).max(1)
        } else {
            0
        };
        let zusatz = if z.zusatz.is_empty() {
            String::new()
        } else {
            format!(
                "<div style=\"font-size:11px;color:#898781;\">{}</div>",
                h(&z.zusatz)
            )
        };
        sb.push_str(&format!("<tr><td width=\"34%\" valign=\"middle\" style=\"padding:5px 8px 5px 0;font-size:13px;color:#0b0b0b;\">{}{}</td>", h(&z.name), zusatz));
        sb.push_str(&format!("<td valign=\"middle\" style=\"padding:5px 0;\"><table role=\"presentation\" width=\"{}%\" cellpadding=\"0\" cellspacing=\"0\" style=\"border-collapse:collapse;\"><tr><td style=\"background:{};height:10px;font-size:0;line-height:0;border-radius:0 4px 4px 0;\">&nbsp;</td></tr></table></td>", proz, farbe));
        sb.push_str(&format!("<td width=\"16%\" align=\"right\" valign=\"middle\" style=\"padding:5px 0 5px 8px;font-size:13px;color:#0b0b0b;\">{}</td></tr>", zahl(z.wert)));
    }
    sb.push_str("</table>");
    sb
}

/// Senkrechte Saeulen (ein Wert je Zeitabschnitt)
fn mail_saeulen(schluessel: &[String], werte: &[f64], farbe: &str) -> String {
    let max = werte.iter().fold(0.0f64, |a, w| a.max(*w));
    const H_MAX: i64 = 90;
    let mut sb = String::from("<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"border-collapse:collapse;table-layout:fixed;margin-top:12px;\"><tr>");
    for w in werte {
        let mut hh = if max > 0.0 {
            (H_MAX as f64 * w / max).round() as i64
        } else {
            0
        };
        if *w > 0.0 && hh < 2 {
            hh = 2;
        }
        sb.push_str(&format!("<td valign=\"bottom\" align=\"center\" style=\"padding:0 1px;height:{}px;\"><div style=\"height:{}px;background:{};font-size:0;line-height:0;border-radius:3px 3px 0 0;\">&nbsp;</div></td>", H_MAX, hh, farbe));
    }
    sb.push_str("</tr><tr>");
    for k in schluessel {
        let lbl: String = if k.chars().count() >= 10 {
            k.chars().skip(8).take(2).collect()
        } else {
            k.clone()
        };
        sb.push_str(&format!(
            "<td align=\"center\" style=\"font-size:10px;color:#898781;padding-top:4px;\">{}</td>",
            lbl
        ));
    }
    sb.push_str("</tr></table>");
    sb
}

fn double_liste(a: Option<&Vec<V>>) -> Vec<f64> {
    a.map(|a| a.iter().map(util::d).collect())
        .unwrap_or_default()
}

fn text_liste(a: Option<&Vec<V>>) -> Vec<String> {
    a.map(|a| a.iter().map(util::s).collect())
        .unwrap_or_default()
}

/// Tabelle: Kopf und Zellen werden unveraendert eingesetzt (Aufrufer kodieren), rechts = Spalten mit rechtsbuendigem Text
fn mail_tabelle(kopf: &[&str], zeilen: &[Vec<String>], rechts: &[usize]) -> String {
    let mut sb = String::from("<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"border-collapse:collapse;margin-top:6px;font-size:13px;\"><tr>");
    for (i, k) in kopf.iter().enumerate() {
        let al = if rechts.contains(&i) { "right" } else { "left" };
        sb.push_str(&format!("<td align=\"{}\" style=\"padding:5px 8px 5px 0;color:#52514e;font-size:12px;border-bottom:1px solid #e1e0d9;\">{}</td>", al, k));
    }
    sb.push_str("</tr>");
    for z in zeilen {
        sb.push_str("<tr>");
        for (i, c) in z.iter().enumerate() {
            let al = if rechts.contains(&i) { "right" } else { "left" };
            sb.push_str(&format!("<td align=\"{}\" valign=\"top\" style=\"padding:5px 8px 5px 0;color:#0b0b0b;border-bottom:1px solid #f0efec;\">{}</td>", al, c));
        }
        sb.push_str("</tr>");
    }
    sb.push_str("</table>");
    sb
}

/// Statusmarke mit Text (Farbe allein traegt nie die Bedeutung)
fn mail_marke(text: &str, stufe: &str) -> String {
    let (bg, fg) = match stufe {
        "warnung" => ("#fab219", "#0b0b0b"),
        "ok" => ("#0ca30c", "#ffffff"),
        _ => ("#d03b3b", "#ffffff"),
    };
    format!("<span style=\"display:inline-block;padding:1px 7px;border-radius:9px;font-size:11px;font-weight:600;background:{};color:{};\">{}</span>", bg, fg, text)
}

// ---------------------------- Geraete je Standort (Drucke und Verbrauchsmaterial im Vergleich) ----------------------------
/// Liste (Art, Farbe, Prozent) -> geordnete Tabelle "Art|Farbe" -> Prozent (doppelte Namen werden nummeriert)
fn material_schluessel(
    liste: Option<&Vec<MatEintrag>>,
    reihenfolge: &mut Vec<String>,
    werte: &mut HashMap<String, Option<i64>>,
) {
    let liste = match liste {
        Some(l) => l,
        None => return,
    };
    for e in liste {
        let k = format!("{}|{}", e.art, e.farbe);
        let mut kk = k.clone();
        let mut n = 1;
        while werte.contains_key(&kk.to_lowercase()) {
            n += 1;
            kk = format!("{}|{}", k, n);
        }
        werte.insert(kk.to_lowercase(), e.prozent);
        reihenfolge.push(kk);
    }
}

fn material_verbrauch_text(neu: Option<i64>, alt: Option<i64>) -> String {
    match (neu, alt) {
        (Some(n), Some(a)) => {
            let d = a - n;
            if d < 0 {
                "gewechselt".into()
            } else {
                format!("{} Pp", d)
            }
        }
        _ => "-".into(),
    }
}

fn material_rang(art: &str, farbe: &str) -> i64 {
    let mut r = 50;
    if util::gleich(art, "Toner") {
        r = 0;
    } else if util::gleich(art, "Trommel") {
        r = 10;
    } else if util::gleich(art, "Resttoner") {
        r = 30;
    }
    let mut f = 5;
    if util::gleich(farbe, "Schwarz") {
        f = 0;
    } else if util::gleich(farbe, "Cyan") {
        f = 1;
    } else if util::gleich(farbe, "Magenta") {
        f = 2;
    } else if util::gleich(farbe, "Gelb") {
        f = 3;
    }
    r + f
}

fn material_balken_farbe(farbe: &str) -> &'static str {
    if util::gleich(farbe, "Schwarz") {
        "#3a3a38"
    } else if util::gleich(farbe, "Cyan") {
        "#1fa3d6"
    } else if util::gleich(farbe, "Magenta") {
        "#d6409f"
    } else if util::gleich(farbe, "Gelb") {
        "#e0a800"
    } else {
        "#898781"
    }
}

/// Daten fuer den Berichtsteil: je Standort die Geraete mit Drucken (Berichtszeitraum und Vorperiode gleicher Laenge, Tageswerte
/// fuer die Grafik) und Verbrauchsmaterial (Stand zum Ende der Vorperiode, zum Beginn und zum Ende des Berichtszeitraums).
fn standort_geraete_daten(z: &Zeitraum) -> R<SgDaten> {
    let von = z.von;
    let bis = z.bis;
    let bis_exkl = bis + CDur::days(1);
    let tage = (bis - von).num_days() + 1;
    let v_von = von - CDur::days(tage);
    let v_bis = von - CDur::days(1);

    let v_a = statistik::get_verbrauch(von, bis_exkl, &None)?;
    let v_b = statistik::get_verbrauch(v_von, von, &None)?;
    let at = |d: NaiveDate| d.and_hms_opt(0, 0, 0).unwrap();
    let st_ende = statistik::material_stand(at(bis_exkl))?;
    let st_beginn = statistik::material_stand(at(von))?;
    let st_vorher = statistik::material_stand(at(v_von))?;
    let t_warn = einst::get_int("allgemein.toner_warn", 20);
    let t_krit = einst::get_int("allgemein.toner_kritisch", 10);

    // Zeitabschnitte der Grafik: hoechstens 16 Gruppen aus je 1 oder mehr Tagen
    let gruppe = ((tage as f64) / 16.0).ceil().max(1.0) as i64;
    let anz_b = ((tage as f64) / (gruppe as f64)).ceil() as usize;
    let labels: Vec<String> = (0..anz_b as i64)
        .map(|b| (von + CDur::days(b * gruppe)).format("%d").to_string())
        .collect();
    let tag_a: Vec<String> = (0..tage)
        .map(|i| util::tag_text(&(von + CDur::days(i))))
        .collect();
    let tag_b: Vec<String> = (0..tage)
        .map(|i| util::tag_text(&(v_von + CDur::days(i))))
        .collect();

    let mut standorte: Vec<SgStandort> = Vec::new();
    for g in statistik::geraete_basis()? {
        let st = statistik::geraet_status(&g);
        if st == "inaktiv" {
            continue;
        }
        let gk = g.id.to_string();
        let mut akt = vec![0.0; anz_b];
        let mut vor = vec![0.0; anz_b];
        let (mut sum_a, mut sum_v) = (0.0, 0.0);
        for i in 0..tage as usize {
            let b = i / gruppe as usize;
            let wa = statistik::geraet_tag_gesamt(&v_a, &gk, &tag_a[i]);
            let wv = statistik::geraet_tag_gesamt(&v_b, &gk, &tag_b[i]);
            akt[b] += wa;
            vor[b] += wv;
            sum_a += wa;
            sum_v += wv;
        }
        let (mut farbe, mut sw) = (None, None);
        if let Some(pg) = v_a.pro_geraet.get(&gk) {
            farbe = pg.get("farbe").copied();
            sw = pg.get("sw").copied();
        }

        // Verbrauchsmaterial
        let (mut ord_e, mut ord_b, mut ord_v) = (Vec::new(), Vec::new(), Vec::new());
        let (mut k_e, mut k_b, mut k_v): (
            HashMap<String, Option<i64>>,
            HashMap<String, Option<i64>>,
            HashMap<String, Option<i64>>,
        ) = (HashMap::new(), HashMap::new(), HashMap::new());
        material_schluessel(st_ende.get(&gk), &mut ord_e, &mut k_e);
        material_schluessel(st_beginn.get(&gk), &mut ord_b, &mut k_b);
        material_schluessel(st_vorher.get(&gk), &mut ord_v, &mut k_v);
        let mut mat: Vec<SgMaterial> = Vec::new();
        let (mut kritisch, mut niedrig) = (false, false);
        for key in &ord_e {
            let teile: Vec<&str> = key.split('|').collect();
            let art = teile[0].to_string();
            let fa = teile.get(1).map(|s| s.to_string()).unwrap_or_default();
            let kl = key.to_lowercase();
            let p_e = k_e.get(&kl).copied().flatten();
            let p_b = k_b.get(&kl).copied().flatten();
            let p_v = k_v.get(&kl).copied().flatten();
            if p_e.is_none() && p_b.is_none() {
                continue;
            }
            if util::gleich(&art, "Toner") {
                if let Some(p) = p_e {
                    if p <= t_krit {
                        kritisch = true;
                    } else if p <= t_warn {
                        niedrig = true;
                    }
                }
            }
            mat.push(SgMaterial {
                name: if fa.is_empty() {
                    art.clone()
                } else {
                    format!("{} {}", art, fa)
                },
                art: art.clone(),
                farbe: fa.clone(),
                prozent: p_e,
                verbrauch: material_verbrauch_text(p_e, p_b),
                verbrauch_vor: material_verbrauch_text(p_b, p_v),
                rang: material_rang(&art, &fa),
            });
        }
        mat.sort_by(|a, b| {
            a.rang
                .cmp(&b.rang)
                .then_with(|| util::vergleich(&a.name, &b.name))
        });

        let sk = g.standort_nr.clone();
        let idx = match standorte
            .iter()
            .position(|s| s.nummer.eq_ignore_ascii_case(&sk))
        {
            Some(i) => i,
            None => {
                standorte.push(SgStandort {
                    name: if sk.is_empty() {
                        "(ohne Standort)".into()
                    } else {
                        g.standort.clone()
                    },
                    nummer: sk.clone(),
                    geraete: Vec::new(),
                    akt: 0.0,
                    vor: 0.0,
                    kritisch: 0,
                    niedrig: 0,
                });
                standorte.len() - 1
            }
        };
        let s = &mut standorte[idx];
        s.akt += sum_a;
        s.vor += sum_v;
        if kritisch {
            s.kritisch += 1;
        } else if niedrig {
            s.niedrig += 1;
        }
        s.geraete.push(SgGeraet {
            name: g.name.clone(),
            modell: g.modell.clone(),
            raum: g.raum.clone(),
            status: st.to_string(),
            akt: sum_a,
            vor: sum_v,
            farbe,
            sw,
            reihe_akt: akt,
            reihe_vor: vor,
            material: mat,
        });
    }
    for s in standorte.iter_mut() {
        s.geraete.sort_by(|a, b| util::vergleich(&a.name, &b.name));
    }
    standorte.sort_by(|a, b| {
        (if a.nummer.is_empty() { 1 } else { 0 })
            .cmp(&(if b.nummer.is_empty() { 1 } else { 0 }))
            .then_with(|| util::vergleich(&a.name, &b.name))
    });
    Ok(SgDaten {
        standorte,
        labels,
        von,
        bis,
        vor_von: v_von,
        vor_bis: v_bis,
        gruppe,
        t_warn,
        t_krit,
    })
}

/// Paarweise Saeulen: je Zeitabschnitt links die Vorperiode (grau), rechts der Berichtszeitraum (blau)
fn mail_saeulen_vergleich(labels: &[String], akt: &[f64], vor: &[f64]) -> String {
    let max = akt.iter().chain(vor.iter()).fold(0.0f64, |a, x| a.max(*x));
    const H_MAX: i64 = 56;
    let mut sb = String::from("<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"border-collapse:collapse;table-layout:fixed;margin-top:8px;\"><tr>");
    for i in 0..akt.len() {
        let (mut hv, mut ha) = (0, 0);
        if max > 0.0 {
            hv = (H_MAX as f64 * vor[i] / max).round() as i64;
            ha = (H_MAX as f64 * akt[i] / max).round() as i64;
        }
        if vor[i] > 0.0 && hv < 2 {
            hv = 2;
        }
        if akt[i] > 0.0 && ha < 2 {
            ha = 2;
        }
        sb.push_str(&format!("<td valign=\"bottom\" style=\"padding:0 0 0 3px;height:{}px;\"><div style=\"height:{}px;background:#c3c1b8;font-size:0;line-height:0;\">&nbsp;</div></td>", H_MAX, hv));
        sb.push_str(&format!("<td valign=\"bottom\" style=\"padding:0;height:{}px;\"><div style=\"height:{}px;background:#2a78d6;font-size:0;line-height:0;\">&nbsp;</div></td>", H_MAX, ha));
    }
    sb.push_str("</tr><tr>");
    for l in labels {
        sb.push_str(&format!("<td colspan=\"2\" align=\"center\" style=\"font-size:10px;color:#898781;padding-top:3px;\">{}</td>", l));
    }
    sb.push_str("</tr></table>");
    sb
}

/// Ein Geraet: Kopf, Drucke im Vergleich, Grafik, Verbrauchsmaterial
fn mail_geraet_block(g: &SgGeraet, d: &SgDaten) -> String {
    let mut sb = String::from("<div style=\"margin-top:10px;padding:10px 12px;border:1px solid #e1e0d9;border-radius:4px;background:#ffffff;\">");
    let mut sub: Vec<String> = Vec::new();
    if !g.modell.is_empty() {
        sub.push(h(&g.modell));
    }
    if !g.raum.is_empty() {
        sub.push(format!("Raum {}", h(&g.raum)));
    }
    let marke = if g.status == "offline" {
        format!(" {}", mail_marke("Nicht erreichbar", "kritisch"))
    } else if g.status == "keine_daten" {
        format!(" {}", mail_marke("Keine Daten", "kritisch"))
    } else if g.status == "fehler" {
        format!(" {}", mail_marke("Fehler", "warnung"))
    } else {
        String::new()
    };
    sb.push_str(&format!(
        "<div style=\"font-size:14px;font-weight:600;color:#0b0b0b;\">{}{}</div>",
        h(&g.name),
        marke
    ));
    if !sub.is_empty() {
        sb.push_str(&format!(
            "<div style=\"font-size:12px;color:#52514e;\">{}</div>",
            sub.join(" - ")
        ));
    }

    // Drucke
    let mut zeile = format!(
        "<b>{}</b> Seiten &nbsp;|&nbsp; Vorperiode {} &nbsp;|&nbsp; {}",
        zahl(g.akt),
        zahl(g.vor),
        aenderung(g.akt, g.vor)
    );
    if g.farbe.is_some() || g.sw.is_some() {
        let f = g.farbe.map(zahl).unwrap_or_else(|| "-".into());
        let s = g.sw.map(zahl).unwrap_or_else(|| "-".into());
        zeile.push_str(&format!(
            " &nbsp;|&nbsp; Farbe {}, Schwarzwei&szlig; {}",
            f, s
        ));
    }
    sb.push_str(&format!(
        "<div style=\"font-size:13px;color:#0b0b0b;padding-top:6px;\">{}</div>",
        zeile
    ));
    if g.akt > 0.0 || g.vor > 0.0 {
        sb.push_str(&mail_saeulen_vergleich(
            &d.labels,
            &g.reihe_akt,
            &g.reihe_vor,
        ));
    } else {
        sb.push_str(&mail_hinweis(
            "Keine Drucke im Berichtszeitraum und in der Vorperiode.",
        ));
    }

    // Verbrauchsmaterial
    if !g.material.is_empty() {
        sb.push_str("<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"border-collapse:collapse;margin-top:10px;font-size:12px;\">");
        sb.push_str("<tr><td style=\"padding:3px 6px 3px 0;color:#52514e;border-bottom:1px solid #e1e0d9;\">Verbrauchsmaterial</td><td style=\"padding:3px 0;color:#52514e;border-bottom:1px solid #e1e0d9;\">F&uuml;llstand am Ende</td><td align=\"right\" style=\"padding:3px 0 3px 6px;color:#52514e;border-bottom:1px solid #e1e0d9;\">Verbrauch</td><td align=\"right\" style=\"padding:3px 0 3px 6px;color:#52514e;border-bottom:1px solid #e1e0d9;\">Vorperiode</td></tr>");
        for m in &g.material {
            let mut name = h(&m.name);
            let mut balken = String::new();
            let mut rest = "-".to_string();
            if let Some(pr) = m.prozent {
                let p = pr.clamp(0, 100);
                let w = p.max(1);
                rest = format!("{} %", p);
                balken = format!("<table role=\"presentation\" width=\"{}%\" cellpadding=\"0\" cellspacing=\"0\" style=\"border-collapse:collapse;display:inline-table;\"><tr><td style=\"background:{};height:8px;font-size:0;line-height:0;\">&nbsp;</td></tr></table>", w, material_balken_farbe(&m.farbe));
                if util::gleich(&m.art, "Toner") {
                    if p <= d.t_krit {
                        name = format!("{} {}", name, mail_marke("Kritisch", "kritisch"));
                    } else if p <= d.t_warn {
                        name = format!("{} {}", name, mail_marke("Niedrig", "warnung"));
                    }
                }
            }
            sb.push_str(&format!("<tr><td width=\"30%\" style=\"padding:3px 6px 3px 0;color:#0b0b0b;border-bottom:1px solid #f0efec;\">{}</td>", name));
            sb.push_str(&format!("<td style=\"padding:3px 0;border-bottom:1px solid #f0efec;\"><table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"border-collapse:collapse;\"><tr><td style=\"padding:0;\">{}</td><td width=\"38\" align=\"right\" style=\"padding:0 0 0 4px;color:#0b0b0b;\">{}</td></tr></table></td>", balken, rest));
            sb.push_str(&format!("<td width=\"70\" align=\"right\" style=\"padding:3px 0 3px 6px;color:#0b0b0b;border-bottom:1px solid #f0efec;\">{}</td>", m.verbrauch));
            sb.push_str(&format!("<td width=\"70\" align=\"right\" style=\"padding:3px 0 3px 6px;color:#52514e;border-bottom:1px solid #f0efec;\">{}</td></tr>", m.verbrauch_vor));
        }
        sb.push_str("</table>");
    } else {
        sb.push_str(&mail_hinweis(
            "Das Ger&auml;t meldet kein Verbrauchsmaterial.",
        ));
    }
    sb.push_str("</div>");
    sb
}

/// Gesamter Abschnitt: je Standort eine Ueberschrift mit Summe, darunter die Geraete
fn standort_geraete_html(s: &SgDaten) -> String {
    let mut sb = String::new();
    let mut hin = format!("Gegen&uuml;bergestellt werden der Berichtszeitraum ({} bis {}) und die Vorperiode gleicher L&auml;nge ({} bis {}). ", datum(&s.von), datum(&s.bis), datum(&s.vor_von), datum(&s.vor_bis));
    hin.push_str(
        "Grafik: je Zeitabschnitt links die Vorperiode (grau), rechts der Berichtszeitraum (blau)",
    );
    if s.gruppe > 1 {
        hin.push_str(&format!(
            "; ein Zeitabschnitt umfasst {} Tage, beschriftet mit dem Tag des Beginns",
            s.gruppe
        ));
    }
    hin.push_str(". Der F&uuml;llstand gilt zum Ende des jeweiligen Zeitraums. Verbrauch = R&uuml;ckgang des F&uuml;llstands in Prozentpunkten (Pp); &bdquo;gewechselt&ldquo; bedeutet, dass der Stand gestiegen ist.");
    sb.push_str(&mail_hinweis(&hin));
    if s.standorte.is_empty() {
        sb.push_str(&mail_hinweis(
            "Es sind keine aktiven Ger&auml;te vorhanden.",
        ));
        return sb;
    }
    for st in &s.standorte {
        let mut zus = format!(
            "{} Ger&auml;te &nbsp;|&nbsp; {} Seiten, Vorperiode {}, {}",
            st.geraete.len(),
            zahl(st.akt),
            zahl(st.vor),
            aenderung(st.akt, st.vor)
        );
        if st.kritisch > 0 {
            zus.push_str(&format!(" &nbsp;|&nbsp; Toner kritisch: {}", st.kritisch));
        }
        if st.niedrig > 0 {
            zus.push_str(&format!(" &nbsp;|&nbsp; Toner niedrig: {}", st.niedrig));
        }
        sb.push_str(&format!("<div style=\"margin-top:18px;padding:8px 12px;background:#efeee9;border-radius:4px;\"><div style=\"font-size:15px;font-weight:600;color:#0b0b0b;\">{}</div><div style=\"font-size:12px;color:#52514e;padding-top:2px;\">{}</div></div>", h(&st.name), zus));
        for g in &st.geraete {
            sb.push_str(&mail_geraet_block(g, s));
        }
    }
    sb
}

const AUSWAHL_MAX_NAMEN: usize = 8;

fn auswahl_kurz(namen: &[String]) -> String {
    if namen.len() <= AUSWAHL_MAX_NAMEN {
        return namen.join(", ");
    }
    format!(
        "{} und {} weitere",
        namen[..AUSWAHL_MAX_NAMEN].join(", "),
        namen.len() - AUSWAHL_MAX_NAMEN
    )
}

fn auswahl_text(namen: &[String]) -> String {
    format!(
        "Nur ausgewaehlte Geraete ({}{}",
        namen.len(),
        if namen.is_empty() {
            ")".to_string()
        } else {
            format!("): {}", auswahl_kurz(namen))
        }
    )
}

/// Hinweis im Berichtskopf, wenn der Bericht nur fuer ausgewaehlte Drucker erstellt wurde
fn auswahl_html(namen: &Option<Vec<String>>) -> String {
    match namen {
        None => String::new(),
        Some(n) => {
            let t = format!(
                "Nur ausgew&auml;hlte Ger&auml;te ({}{}",
                n.len(),
                if n.is_empty() {
                    ")".to_string()
                } else {
                    format!("): {}", h(&auswahl_kurz(n)))
                }
            );
            format!(
                "<div style=\"font-size:13px;color:#52514e;padding-top:2px;\">{}</div>",
                t
            )
        }
    }
}

// ---------------------------- Bericht (HTML) ----------------------------
fn bericht_html(
    bericht: &BerichtDef,
    daten: &BerichtDaten,
    zr: &BerichtZeitraum,
    betreff: &str,
) -> R<String> {
    let u = &daten.uebersicht;
    let web_url = einst::get("smtp.web_url");
    let titel = einst::get("allgemein.titel");
    let summen = u.g("summen");
    let mut zrt = format!("Zeitraum: {} bis {}", datum(&zr.z.von), datum(&zr.z.bis));
    if zr.name == "Vorwoche" {
        zrt.push_str(&format!(" (KW {})", zr.z.von.iso_week().week()));
    }

    let mut sb = String::new();
    sb.push_str(&format!("<!DOCTYPE html><html lang=\"de\"><head><meta charset=\"utf-8\"><meta name=\"viewport\" content=\"width=device-width,initial-scale=1\"><title>{}</title></head>", h(betreff)));
    sb.push_str("<body style=\"margin:0;padding:0;background:#f9f9f7;font-family:'Segoe UI',Arial,Helvetica,sans-serif;color:#0b0b0b;\">");
    sb.push_str("<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"0\" style=\"background:#f9f9f7;\"><tr><td align=\"center\" style=\"padding:20px 8px;\">");
    sb.push_str("<table role=\"presentation\" width=\"640\" cellpadding=\"0\" cellspacing=\"0\" style=\"width:100%;max-width:640px;background:#fcfcfb;border:1px solid #e1e0d9;border-radius:6px;\">");

    // Kopf
    sb.push_str(&format!("<tr><td style=\"padding:22px 24px 0 24px;\"><div style=\"font-size:12px;color:#52514e;\">{}</div><div style=\"font-size:22px;font-weight:600;color:#0b0b0b;padding-top:2px;\">{}</div><div style=\"font-size:13px;color:#52514e;padding-top:4px;\">{}</div>{}</td></tr>", h(&titel), h(&bericht.name), zrt, auswahl_html(&daten.auswahl)));

    // Kennzahlen
    if inh(daten, "kpi") {
        let mut zellen: Vec<String> = Vec::new();
        if summen.has("gesamt") {
            let mut alt = 0.0;
            let vorher = u.g("vorher");
            if vorher.has("gesamt") {
                alt = vorher.d("gesamt");
            }
            zellen.push(mail_kpi(
                "Seiten gesamt",
                &zahl_v(summen.g("gesamt")),
                &prozent_zur_vorperiode(summen.d("gesamt"), alt),
            ));
        }
        if summen.has("farbe") && summen.has("sw") {
            let fs = summen.d("farbe") + summen.d("sw");
            let anteil = if fs > 0.0 {
                100.0 * summen.d("farbe") / fs
            } else {
                0.0
            };
            zellen.push(mail_kpi(
                "Farbanteil",
                &format!("{} %", dezimal1(anteil)),
                &format!("{} Seiten Farbe", zahl_v(summen.g("farbe"))),
            ));
        }
        let gz = u.g("geraete");
        let aktiv = gz.i("gesamt") - gz.i("inaktiv");
        zellen.push(mail_kpi(
            "Ger&auml;te in Ordnung",
            &format!("{} von {}", gz.i("ok"), aktiv),
            &format!(
                "{} mit Fehler, {} nicht erreichbar{}",
                gz.i("fehler"),
                gz.i("offline"),
                if gz.i("keineDaten") > 0 {
                    format!(", {} ohne Daten", gz.i("keineDaten"))
                } else {
                    String::new()
                }
            ),
        ));
        let tn = u.g("toner");
        zellen.push(mail_kpi(
            "Toner kritisch",
            &tn.i("kritisch").to_string(),
            &format!("{} niedrig", tn.i("warnung")),
        ));
        sb.push_str("<tr><td style=\"padding:16px 24px 0 24px;\"><table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"6\" style=\"border-collapse:separate;margin:0 -6px;\"><tr>");
        for z in &zellen {
            sb.push_str(z);
        }
        sb.push_str("</tr></table></td></tr>");
        if !summen.has("gesamt") {
            sb.push_str(&format!("<tr><td style=\"padding:10px 24px 0 24px;\">{}</td></tr>", mail_hinweis("Es sind noch keine Seitenz&auml;hler zugeordnet. Bitte in der Weboberfl&auml;che unter Einstellungen &gt; Z&auml;hlerzuordnung pr&uuml;fen.")));
        }
    }

    // Verlauf
    let reihe = u.g("reihe");
    if inh(daten, "verlauf") && reihe.is_object() && reihe.g("serien").has("gesamt") {
        let raster = u.g("zeitraum").s("raster");
        let einheit = match raster.as_str() {
            "woche" => "Woche",
            "monat" => "Monat",
            _ => "Tag",
        };
        let schl = text_liste(reihe.a("schluessel"));
        let werte = double_liste(reihe.g("serien").a("gesamt"));
        let mut inhalt = mail_saeulen(&schl, &werte, "#2a78d6");
        let (mut max_w, mut max_k) = (0.0, String::new());
        for i in 0..schl.len().min(werte.len()) {
            if werte[i] > max_w {
                max_w = werte[i];
                max_k = schl[i].clone();
            }
        }
        if max_w > 0.0 {
            let md_text = match NaiveDate::parse_from_str(&max_k, "%Y-%m-%d") {
                Ok(md) => datum(&md),
                Err(_) => max_k.clone(),
            };
            inhalt.push_str(&mail_hinweis(&format!(
                "H&ouml;chster Wert: {} Seiten am {}",
                zahl(max_w),
                md_text
            )));
        }
        sb.push_str(&mail_sektion(&format!("Seiten pro {}", einheit), &inhalt));
    }

    // Standorte
    if inh(daten, "standorte") {
        let zl: Vec<BalkenZeile> = arr(u.g("topStandorte"))
            .iter()
            .map(|s| BalkenZeile {
                name: s.s("name"),
                wert: s.d("wert"),
                zusatz: String::new(),
            })
            .collect();
        if !zl.is_empty() {
            sb.push_str(&mail_sektion(
                "Seiten je Standort",
                &mail_balken(&zl, "#2a78d6"),
            ));
        } else {
            sb.push_str(&mail_sektion(
                "Seiten je Standort",
                &mail_hinweis("Keine Daten im Zeitraum."),
            ));
        }
    }

    // Top-Geraete
    if inh(daten, "geraete") {
        let zl: Vec<BalkenZeile> = arr(u.g("topGeraete"))
            .iter()
            .map(|g| BalkenZeile {
                name: g.s("name"),
                wert: g.d("wert"),
                zusatz: statistik::ort_text(&g.s("standort"), &g.s("raum")),
            })
            .collect();
        if !zl.is_empty() {
            sb.push_str(&mail_sektion(
                "Ger&auml;te mit den meisten Seiten",
                &mail_balken(&zl, "#2a78d6"),
            ));
        } else {
            sb.push_str(&mail_sektion(
                "Ger&auml;te mit den meisten Seiten",
                &mail_hinweis("Keine Daten im Zeitraum."),
            ));
        }
    }

    // Verbrauchsmaterial
    if inh(daten, "material") {
        match &daten.material {
            Some(mat) if !mat.is_empty() => {
                let zeilen: Vec<Vec<String>> = mat
                    .iter()
                    .map(|m| {
                        let (stufe, txt) = if m.kritisch {
                            ("kritisch", "Kritisch")
                        } else {
                            ("warnung", "Niedrig")
                        };
                        vec![
                            h(&m.geraet),
                            h(&m.standort),
                            h(&m.farbe),
                            format!("{} %", m.prozent),
                            mail_marke(txt, stufe),
                        ]
                    })
                    .collect();
                sb.push_str(&mail_sektion(
                    "Toner unter dem Schwellwert",
                    &mail_tabelle(
                        &["Ger&auml;t", "Standort", "Farbe", "Rest", "Stand"],
                        &zeilen,
                        &[3],
                    ),
                ));
            }
            _ => sb.push_str(&mail_sektion(
                "Toner unter dem Schwellwert",
                &mail_hinweis(&format!(
                    "{} Alle Toner liegen &uuml;ber dem Schwellwert.",
                    mail_marke("OK", "ok")
                )),
            )),
        }
    }

    // Fehler
    if inh(daten, "fehler") {
        if let Some(f) = &daten.fehler {
            let mut inhalt;
            let aktuell = arr(f.g("aktuell"));
            if !aktuell.is_empty() {
                let zeilen: Vec<Vec<String>> = aktuell
                    .iter()
                    .take(20)
                    .map(|x| {
                        let mut t = x.s("meldung");
                        if t.is_empty() {
                            t = x.s("code");
                        }
                        vec![
                            h(&x.s("geraet")),
                            h(&statistik::ort_text(&x.s("standort"), &x.s("raum"))),
                            h(&t),
                        ]
                    })
                    .collect();
                inhalt = format!("<div style=\"font-size:13px;color:#0b0b0b;padding-top:10px;\">Aktuelle Fehler</div>{}", mail_tabelle(&["Ger&auml;t", "Standort", "Meldung"], &zeilen, &[]));
            } else {
                inhalt = mail_hinweis(&format!(
                    "{} Zurzeit liegen keine Fehler vor.",
                    mail_marke("OK", "ok")
                ));
            }
            let haeufig = arr(f.g("haeufig"));
            if !haeufig.is_empty() {
                let zeilen: Vec<Vec<String>> = haeufig
                    .iter()
                    .take(5)
                    .map(|x| {
                        let mut t = x.s("meldung");
                        if t.is_empty() {
                            t = x.s("code");
                        }
                        vec![h(&t), zahl_v(x.g("geraete")), zahl_v(x.g("abfragen"))]
                    })
                    .collect();
                inhalt.push_str(&format!("<div style=\"font-size:13px;color:#0b0b0b;padding-top:14px;\">H&auml;ufigste Fehler im Zeitraum</div>{}", mail_tabelle(&["Meldung", "Ger&auml;te", "Abfragen"], &zeilen, &[1, 2])));
            }
            sb.push_str(&mail_sektion("Fehler", &inhalt));
        }
    }

    // Nicht erreichbar
    if inh(daten, "offline") {
        match &daten.offline {
            Some(off) if !off.is_empty() => {
                let zeilen: Vec<Vec<String>> = off
                    .iter()
                    .map(|x| {
                        vec![
                            h(&x.geraet),
                            h(&x.standort),
                            datum_zeit(x.zuletzt),
                            h(&x.status),
                        ]
                    })
                    .collect();
                sb.push_str(&mail_sektion(
                    "Nicht erreichbare Ger&auml;te",
                    &mail_tabelle(
                        &["Ger&auml;t", "Standort", "Letzte Daten", "Status"],
                        &zeilen,
                        &[],
                    ),
                ));
            }
            _ => sb.push_str(&mail_sektion(
                "Nicht erreichbare Ger&auml;te",
                &mail_hinweis(&format!(
                    "{} Alle Ger&auml;te liefern aktuelle Daten.",
                    mail_marke("OK", "ok")
                )),
            )),
        }
    }

    // Geraete je Standort
    if inh(daten, "standortgeraete") {
        if let Some(sg) = &daten.standort_geraete {
            sb.push_str(&mail_sektion(
                "Ger&auml;te je Standort",
                &standort_geraete_html(sg),
            ));
        }
    }

    // Benutzer (Druckauftraege je AD-Benutzer)
    if let Some(bn) = &daten.benutzer {
        let bk = bn.g("kpi");
        if bk.l("auftraege") == 0 {
            sb.push_str(&mail_sektion("Druckauftr&auml;ge der Benutzer", &mail_hinweis("Im Zeitraum wurden keine Druckauftr&auml;ge erfasst. Bitte in der Weboberfl&auml;che unter Einstellungen &gt; Druckserver pr&uuml;fen, ob die Erfassung l&auml;uft.")));
        } else {
            if inh(daten, "benutzer_kpi") {
                let alt = bn.g("kpiVorher").d("seiten");
                let zus = prozent_zur_vorperiode(bk.d("seiten"), alt);
                let schnitt = if bk.l("benutzer") > 0 {
                    (bk.d("seiten") / bk.d("benutzer")).round()
                } else {
                    0.0
                };
                let zellen = [
                    mail_kpi("Seiten der Benutzer", &zahl_v(bk.g("seiten")), &zus),
                    mail_kpi("Druckauftr&auml;ge", &zahl_v(bk.g("auftraege")), ""),
                    mail_kpi("Aktive Benutzer", &zahl_v(bk.g("benutzer")), ""),
                    mail_kpi("Seiten je Benutzer", &zahl(schnitt), "&Oslash; im Zeitraum"),
                ];
                let mut inhalt_kpi = format!("<table role=\"presentation\" width=\"100%\" cellpadding=\"0\" cellspacing=\"6\" style=\"border-collapse:separate;margin:0 -6px;\"><tr>{}</tr></table>", zellen.join(""));
                if bk.l("ohneSeiten") > 0 {
                    inhalt_kpi.push_str(&mail_hinweis(&format!("{} Auftr&auml;ge ohne Seitenzahl (der Druckdienst meldet bei manchen Auftr&auml;gen 0 Seiten).", zahl_v(bk.g("ohneSeiten")))));
                }
                sb.push_str(&format!("<tr><td style=\"padding:22px 24px 0 24px;\"><div style=\"font-size:12px;font-weight:600;color:#52514e;text-transform:uppercase;letter-spacing:0.05em;padding-bottom:8px;border-bottom:1px solid #e1e0d9;\">Druckauftr&auml;ge der Benutzer</div><div style=\"padding-top:10px;\">{}</div></td></tr>", inhalt_kpi));
            }
            if inh(daten, "benutzer_verlauf") {
                let v = bn.g("verlauf");
                let einheit = match v.s("raster").as_str() {
                    "woche" => "Woche",
                    "monat" => "Monat",
                    _ => "Tag",
                };
                sb.push_str(&mail_sektion(
                    &format!("Seiten der Benutzer pro {}", einheit),
                    &mail_saeulen(
                        &text_liste(v.a("schluessel")),
                        &double_liste(v.a("seiten")),
                        "#1baf7a",
                    ),
                ));
            }
            if inh(daten, "benutzer_top") {
                let zl: Vec<BalkenZeile> = arr(bn.g("topBenutzer"))
                    .iter()
                    .map(|x| {
                        let mut anzeige = x.s("name");
                        let mut zusatz = x.s("gruppe");
                        if !anzeige.is_empty() {
                            zusatz = format!(
                                "{}{}",
                                x.s("benutzer"),
                                if zusatz.is_empty() {
                                    String::new()
                                } else {
                                    format!(" - {}", zusatz)
                                }
                            );
                        } else {
                            anzeige = x.s("benutzer");
                        }
                        BalkenZeile {
                            name: anzeige,
                            wert: x.d("seiten"),
                            zusatz,
                        }
                    })
                    .collect();
                sb.push_str(&mail_sektion(
                    "Seiten je Benutzer (Top 10)",
                    &mail_balken(&zl, "#1baf7a"),
                ));
            }
            if inh(daten, "benutzer_gruppen") {
                let zl: Vec<BalkenZeile> = arr(bn.g("gruppen"))
                    .iter()
                    .map(|x| BalkenZeile {
                        name: x.s("name"),
                        wert: x.d("seiten"),
                        zusatz: format!("{} Benutzer", x.s("benutzer")),
                    })
                    .collect();
                sb.push_str(&mail_sektion(
                    "Seiten je Gruppe (Abteilung)",
                    &mail_balken(&zl, "#1baf7a"),
                ));
            }
            if inh(daten, "benutzer_drucker") {
                let zl: Vec<BalkenZeile> = arr(bn.g("topDrucker"))
                    .iter()
                    .map(|x| BalkenZeile {
                        name: x.s("name"),
                        wert: x.d("seiten"),
                        zusatz: format!("{} Benutzer", x.s("benutzer")),
                    })
                    .collect();
                sb.push_str(&mail_sektion(
                    "Seiten je Drucker (Druckserver)",
                    &mail_balken(&zl, "#1baf7a"),
                ));
            }
        }
        sb.push_str(&format!("<tr><td style=\"padding:10px 24px 0 24px;\">{}</td></tr>", mail_hinweis("Diese Angaben sind personenbezogen. Bitte nur an berechtigte Empf&auml;nger weitergeben.")));
    }

    // Fuss
    let mut fuss = format!("Erstellt am {} vom PrintStat-Server {}. &copy; 2026 Phillip Steffenhagen / bit-Systemberatung.", datum_zeit(Some(util::jetzt())), crate::info::VERSION);
    if util::rx(r"^https?://").is_match(&web_url) {
        fuss = format!("<a href=\"{}\" style=\"color:#2a78d6;text-decoration:none;\">Dashboard &ouml;ffnen</a> &nbsp;|&nbsp; {}", h(&web_url), fuss);
    }
    sb.push_str(&format!(
        "<tr><td style=\"padding:24px 24px 20px 24px;font-size:11px;color:#898781;\">{}</td></tr>",
        fuss
    ));
    sb.push_str("</table></td></tr></table></body></html>");
    Ok(sb)
}

/// Nur-Text-Fassung (Rueckfall fuer Mailprogramme ohne HTML)
fn bericht_text(bericht: &BerichtDef, daten: &BerichtDaten, zr: &BerichtZeitraum) -> String {
    let u = &daten.uebersicht;
    let mut z: Vec<String> = vec![
        bericht.name.clone(),
        format!("Zeitraum: {} bis {}", datum(&zr.z.von), datum(&zr.z.bis)),
    ];
    if let Some(a) = &daten.auswahl {
        z.push(auswahl_text(a));
    }
    z.push(String::new());
    // Berichte nur ueber Benutzer enthalten keine Geraetezahlen
    let nur_benutzer = !daten.inhalt.is_empty()
        && daten
            .inhalt
            .iter()
            .all(|k| k.to_lowercase().starts_with("benutzer_"));
    if !nur_benutzer {
        if let Some(summen) = u.g("summen").as_object() {
            for (k, v) in summen {
                let name = METRIK_NAMEN
                    .iter()
                    .find(|(mk, _)| util::gleich(mk, k))
                    .map(|(_, n)| n.to_string())
                    .unwrap_or_else(|| k.clone());
                z.push(format!("{}: {}", name, zahl_v(v)));
            }
        }
        let gz = u.g("geraete");
        z.push(format!(
            "Geraete in Ordnung: {}, mit Fehler: {}, nicht erreichbar: {}, ohne Daten: {}",
            gz.s("ok"),
            gz.s("fehler"),
            gz.s("offline"),
            gz.i("keineDaten")
        ));
        z.push(format!(
            "Toner kritisch: {}, niedrig: {}",
            u.g("toner").s("kritisch"),
            u.g("toner").s("warnung")
        ));
    }
    if let Some(bn) = &daten.benutzer {
        let bk = bn.g("kpi");
        z.push(String::new());
        z.push(format!(
            "Druckauftraege der Benutzer: {} Seiten, {} Auftraege, {} Benutzer",
            zahl_v(bk.g("seiten")),
            zahl_v(bk.g("auftraege")),
            zahl_v(bk.g("benutzer"))
        ));
        for (n, x) in arr(bn.g("topBenutzer")).iter().take(5).enumerate() {
            let mut anzeige = x.s("name");
            if anzeige.is_empty() {
                anzeige = x.s("benutzer");
            }
            z.push(format!(
                "  {}. {}: {} Seiten",
                n + 1,
                anzeige,
                zahl_v(x.g("seiten"))
            ));
        }
    }
    if let Some(sg) = &daten.standort_geraete {
        z.push(String::new());
        for st in &sg.standorte {
            z.push(format!(
                "{}: {} Seiten (Vorperiode {}), {} Geraete",
                st.name,
                zahl(st.akt),
                zahl(st.vor),
                st.geraete.len()
            ));
        }
    }
    z.push(String::new());
    z.push("Die Details stehen in der HTML-Fassung dieser Nachricht.".into());
    z.push(crate::info::COPYRIGHT.to_string());
    z.join(if cfg!(windows) { "\r\n" } else { "\n" })
}

// ---------------------------- CSV ----------------------------
/// Ein CSV-Feld. Werte, die mit = + - @, einem Tabulator oder Wagenruecklauf beginnen, werden mit einem Apostroph
/// geschuetzt (Formel-Einschleusung in Excel und anderen Tabellenprogrammen)
pub fn csv_feld(wert: &V) -> String {
    if wert.is_null() {
        return String::new();
    }
    let mut s = util::s(wert);
    if wert.is_string()
        && s.chars()
            .next()
            .map(|c| "=+-@\t\r".contains(c))
            .unwrap_or(false)
    {
        s = format!("'{}", s);
    }
    if s.contains(['"', ';', '\r', '\n']) {
        s = format!("\"{}\"", s.replace('"', "\"\""));
    }
    s
}

/// CSV mit Semikolon, Windows-Zeilenenden und UTF-8-Kennung (damit Excel Umlaute richtig liest)
pub fn csv_bytes(zeilen: &[Vec<V>]) -> Vec<u8> {
    let mut text = String::new();
    for z in zeilen {
        text.push_str(&z.iter().map(csv_feld).collect::<Vec<_>>().join(";"));
        text.push_str("\r\n");
    }
    let mut res = vec![0xEF, 0xBB, 0xBF];
    res.extend_from_slice(text.as_bytes());
    res
}

fn new_anhaenge(daten: &BerichtDaten, z: &Zeitraum) -> Vec<MailAnhang> {
    let mut liste = Vec::new();
    let suffix = format!("{}_{}", util::tag_text(&z.von), util::tag_text(&z.bis));
    let kopf = |namen: &[&str]| -> Vec<V> { namen.iter().map(|s| V::from(*s)).collect() };
    if let Some(g) = &daten.geraete {
        let mut zeilen = vec![kopf(&[
            "Geraet",
            "Standort",
            "Standortnummer",
            "Raum",
            "Hersteller",
            "Modell",
            "Seriennummer",
            "IP",
            "Status",
            "Seiten gesamt",
            "Farbe",
            "Schwarzweiss",
            "Kopie",
            "Druck",
            "Scan",
            "Fax",
            "Zaehlerstand",
            "Toner min. Prozent",
        ])];
        for x in arr(g.g("geraete")) {
            let mut zeile: Vec<V> = Vec::new();
            for w in [
                "name",
                "standort",
                "standortNr",
                "raum",
                "hersteller",
                "modell",
                "seriennummer",
                "ip",
                "status",
            ] {
                zeile.push(x.g(w).clone());
            }
            let s = x.g("seiten");
            for m in ["gesamt", "farbe", "sw", "kopie", "druck", "scan", "fax"] {
                zeile.push(if s.has(m) { s.g(m).clone() } else { V::Null });
            }
            zeile.push(x.g("zaehlerstand").clone());
            zeile.push(x.g("tonerMin").clone());
            zeilen.push(zeile);
        }
        liste.push(MailAnhang {
            name: format!("geraete_{}.csv", suffix),
            bytes: csv_bytes(&zeilen),
        });
    }
    if let Some(b) = &daten.benutzer_csv {
        liste.push(b.clone());
    }
    liste
}

// ---------------------------- Daten ----------------------------
fn bericht_qs(von: NaiveDate, bis: NaiveDate) -> Qs {
    Qs::parse(&format!(
        "von={}&bis={}",
        util::tag_text(&von),
        util::tag_text(&bis)
    ))
}

/// Namen der Geraete, auf die der Bericht gerade beschraenkt ist (fuer den Berichtskopf). None = keine Auswahl.
/// Es zaehlt die Sicht waehrend der Erstellung: bei einem Standortbericht nur die gewaehlten Geraete dieses Standorts.
fn auswahl_namen() -> R<Option<Vec<String>>> {
    match anmeldung::req_zugriff() {
        Some(z) if z.geraete.is_some() => {
            let mut namen: Vec<String> = statistik::geraete_basis()?
                .into_iter()
                .map(|g| g.name)
                .collect();
            namen.sort_by(|a, b| util::vergleich(a, b));
            Ok(Some(namen))
        }
        _ => Ok(None),
    }
}

fn bericht_daten_lesen(bericht: &BerichtDef, zr: &BerichtZeitraum) -> R<BerichtDaten> {
    let qs = bericht_qs(zr.z.von, zr.z.bis);
    let mut d = BerichtDaten {
        inhalt: inhalt_liste(&bericht.inhalt),
        uebersicht: V::Null,
        material: None,
        standort_geraete: None,
        fehler: None,
        geraete: None,
        offline: None,
        benutzer: None,
        benutzer_csv: None,
        auswahl: auswahl_namen()?,
    };
    d.uebersicht = statistik_daten::uebersicht_daten(&qs)?;

    if inh(&d, "material") {
        let m = statistik_daten::material_daten(&qs)?;
        let tw = m.g("schwellen").i("warn") as i64;
        let tk = m.g("schwellen").i("kritisch") as i64;
        let mut liste: Vec<MatZeile> = Vec::new();
        for g in arr(m.g("geraete")) {
            if g.s("status") == "inaktiv" {
                continue;
            }
            for e in arr(g.g("material")) {
                if !util::gleich(&e.s("art"), "Toner")
                    || e.g("prozent").is_null()
                    || e.l("prozent") < 0
                {
                    continue;
                }
                let p = e.l("prozent");
                if p <= tw {
                    liste.push(MatZeile {
                        geraet: g.s("name"),
                        standort: statistik::ort_text(&g.s("standort"), &g.s("raum")),
                        farbe: e.s("farbe"),
                        prozent: p,
                        kritisch: p <= tk,
                    });
                }
            }
        }
        liste.sort_by_key(|x| x.prozent);
        d.material = Some(liste);
    }
    if inh(&d, "standortgeraete") {
        d.standort_geraete = Some(standort_geraete_daten(&zr.z)?);
    }
    if inh(&d, "fehler") {
        d.fehler = Some(statistik_daten::fehler_daten(&qs)?);
    }
    if bericht.csv_anhang {
        d.geraete = Some(statistik_daten::geraete_liste_daten(&qs)?);
    }
    // Druckauftraege der Benutzer (Erfassung auf dem Druckserver, siehe druckserver.rs und benutzer.rs)
    if d.inhalt
        .iter()
        .any(|k| k.to_lowercase().starts_with("benutzer_"))
    {
        let zz = statistik::get_zeitraum(&qs);
        d.benutzer = Some(benutzer::uebersicht(&zz, "", "")?);
        if bericht.csv_anhang {
            d.benutzer_csv = Some(benutzer::new_csv(&zz, "", "")?);
        }
    }
    if inh(&d, "offline") {
        let mut off = Vec::new();
        for g in statistik::geraete_basis()? {
            let st = statistik::geraet_status(&g);
            if st == "offline" || st == "keine_daten" {
                let pt = if g.pruefung_aktuell() {
                    g.pruefung_text()
                } else {
                    String::new()
                };
                let mut status = if st == "offline" {
                    "Nicht erreichbar".to_string()
                } else {
                    "Keine Daten".to_string()
                };
                if !pt.is_empty() {
                    status = format!("{} ({})", status, pt);
                }
                off.push(OfflineZeile {
                    geraet: g.name.clone(),
                    standort: statistik::ort_text(&g.standort, &g.raum),
                    zuletzt: g.zuletzt,
                    status,
                });
            }
        }
        d.offline = Some(off);
    }
    Ok(d)
}

/// Betreff, HTML, Text und Anhaenge eines Berichts. Ist der Bericht auf bestimmte Geraete beschraenkt, zeigt die Zugriffssicht
/// waehrend der Erstellung auf diese Geraete (zusaetzlich zu einer schon gesetzten Sicht, etwa der eines Standorts).
fn new_bericht_inhalt(bericht: &BerichtDef, jetzt: NaiveDateTime) -> R<BerichtInhalt> {
    if bericht.geraete.is_empty() {
        return new_bericht_inhalt_rechnen(bericht, jetzt);
    }
    let vorher = anmeldung::req_zugriff();
    let mut wahl: HashSet<i64> = bericht.geraete.iter().copied().collect();
    if let Some(v) = &vorher {
        if let Some(vg) = &v.geraete {
            wahl = wahl.intersection(vg).copied().collect();
        }
    }
    // Sind alle gewaehlten Geraete inzwischen geloescht, soll kein Bericht ueber "nichts" (oder gar alle Geraete) rausgehen
    let vorhanden = statistik::geraete_basis_alle()?
        .iter()
        .any(|g| wahl.contains(&g.id));
    if !vorhanden {
        bail!("Keines der fuer diesen Bericht ausgewaehlten Geraete ist (noch) vorhanden. Bitte die Auswahl unter Einstellungen > Berichte pruefen.");
    }
    let mut z = zugriff::ZugriffInfo::default();
    match &vorher {
        Some(v) => {
            z.alle = v.alle;
            z.regeln = v.regeln;
            z.standorte = v.standorte.clone();
        }
        None => z.alle = true,
    }
    z.geraete = Some(wahl);
    anmeldung::set_req_zugriff(Some(z));
    let r = new_bericht_inhalt_rechnen(bericht, jetzt);
    anmeldung::set_req_zugriff(vorher);
    r
}

fn new_bericht_inhalt_rechnen(bericht: &BerichtDef, jetzt: NaiveDateTime) -> R<BerichtInhalt> {
    let z = get_bericht_zeitraum(&bericht.zeitraum, jetzt);
    let daten = bericht_daten_lesen(bericht, &z)?;
    let betreff = bericht_betreff(bericht, &z.z);
    let html = bericht_html(bericht, &daten, &z, &betreff)?;
    let text = bericht_text(bericht, &daten, &z);
    let anhaenge = if bericht.csv_anhang {
        new_anhaenge(&daten, &z.z)
    } else {
        Vec::new()
    };
    Ok(BerichtInhalt {
        betreff,
        html,
        text,
        anhaenge,
    })
}

// ---------------------------- Versand ----------------------------
fn send_mail(
    smtp: &einst::SmtpCfg,
    an: &[String],
    betreff: &str,
    html: &str,
    text: &str,
    anhaenge: &[MailAnhang],
) -> R<()> {
    use lettre::message::{header::ContentType, Attachment, Mailbox, MultiPart, SinglePart};
    use lettre::transport::smtp::authentication::Credentials;
    use lettre::transport::smtp::client::{Tls, TlsParameters};
    use lettre::transport::smtp::extension::ClientId;
    use lettre::{Message, SmtpTransport, Transport};

    if smtp.host.is_empty() {
        bail!("Es ist kein SMTP-Server eingestellt.");
    }
    if smtp.absender.is_empty() {
        bail!("Es ist keine Absenderadresse eingestellt.");
    }
    if !test_mailadresse(&smtp.absender) {
        bail!("Die Absenderadresse ist ungueltig.");
    }
    if smtp.passwort_fehler {
        bail!("Das SMTP-Kennwort kann mit dem Konto dieses Servers nicht entschluesselt werden. Bitte in den Einstellungen neu eingeben.");
    }
    if smtp.windows_konto {
        bail!("Die Anmeldung am SMTP-Server mit dem Windows-Konto des Servers gibt es in dieser Version nicht. Bitte Benutzer und Kennwort unter Einstellungen > E-Mail (SMTP) eintragen.");
    }
    let fehler = |m: &str, e: &dyn std::fmt::Display| Err::other(format!("{}: {}", m, e));
    let absender: Mailbox = Mailbox::new(
        if smtp.absender_name.is_empty() {
            None
        } else {
            Some(smtp.absender_name.clone())
        },
        smtp.absender
            .parse()
            .map_err(|e| fehler("Die Absenderadresse ist ungueltig", &e))?,
    );
    let mut b = Message::builder()
        .from(absender)
        .subject(util::ersetze(betreff, "[\r\n]+", " "));
    for a in an {
        b = b.to(a
            .parse::<Mailbox>()
            .map_err(|e| fehler(&format!("Die Empfaengeradresse {} ist ungueltig", a), &e))?);
    }
    let alt = MultiPart::alternative()
        .singlepart(SinglePart::plain(text.to_string()))
        .singlepart(SinglePart::html(html.to_string()));
    let body = if anhaenge.is_empty() {
        alt
    } else {
        let mut m = MultiPart::mixed().multipart(alt);
        for a in anhaenge {
            m = m.singlepart(
                Attachment::new(a.name.clone())
                    .body(a.bytes.clone(), ContentType::parse("text/csv").unwrap()),
            );
        }
        m
    };
    let msg = b
        .multipart(body)
        .map_err(|e| fehler("Die Nachricht konnte nicht erstellt werden", &e))?;

    let host = smtp.host.clone();
    let port = smtp.port.clamp(1, 65535) as u16;
    let mut tb = SmtpTransport::builder_dangerous(host.clone()).port(port);
    let tls = || TlsParameters::new(host.clone()).map_err(|e| fehler("TLS", &e));
    tb = match smtp.verschluesselung.as_str() {
        "starttls" => tb.tls(Tls::Required(tls()?)),
        "ssl" => tb.tls(Tls::Wrapper(tls()?)),
        _ => tb.tls(Tls::None),
    };
    let t = if smtp.timeout < 5 { 30 } else { smtp.timeout };
    tb = tb.timeout(Some(Duration::from_secs(t as u64)));
    if !smtp.helo.is_empty() {
        tb = tb.hello_name(ClientId::Domain(smtp.helo.clone()));
    }
    if !smtp.benutzer.is_empty() {
        if smtp.verschluesselung != "starttls" && smtp.verschluesselung != "ssl" {
            log::warn("E-Mail: Benutzer und Kennwort gehen unverschluesselt an den SMTP-Server. Bitte unter Einstellungen > E-Mail (SMTP) STARTTLS oder SSL/TLS waehlen.");
        }
        tb = tb.credentials(Credentials::new(
            smtp.benutzer.clone(),
            smtp.passwort.clone(),
        ));
    }
    tb.build()
        .send(&msg)
        .map_err(|e| Err::other(format!("Der Versand ist fehlgeschlagen: {}", e)))?;
    Ok(())
}

pub fn send_test_mail(an: &str) -> R<()> {
    if !test_mailadresse(an) {
        bail!("Die E-Mail-Adresse ist ungueltig.");
    }
    let smtp = einst::smtp()?;
    let titel = einst::get("allgemein.titel");
    let html = format!("<!DOCTYPE html><html lang=\"de\"><head><meta charset=\"utf-8\"></head><body style=\"font-family:'Segoe UI',Arial,sans-serif;color:#0b0b0b;\"><h2 style=\"font-weight:600;\">{}</h2><p>Dies ist eine Testnachricht. Der Versand &uuml;ber den SMTP-Server funktioniert.</p><p style=\"color:#898781;font-size:12px;\">Gesendet am {}</p></body></html>", h(&titel), datum_zeit(Some(util::jetzt())));
    let text = "Dies ist eine Testnachricht von PrintStat. Der Versand ueber den SMTP-Server funktioniert.";
    send_mail(
        &smtp,
        &[an.to_string()],
        "Testnachricht von PrintStat",
        &html,
        text,
        &[],
    )
}

// ---------------------------- Berichte je Standort ----------------------------
// Je Standort lassen sich zusaetzliche E-Mail-Adressen hinterlegen. Ein Bericht mit der Option "je Standort" geht wie
// bisher als Gesamtbericht an seine Empfaenger und zusaetzlich je Standort, beschraenkt auf dessen Geraete, an die Adressen des
// Standorts. Beides steht als JSON in der Einstellung bericht.standorte (Tabelle stat_einstellung, keine Schemaaenderung):
//   { "empfaenger": { "123456": "a@example.org; b@example.org" }, "berichte": [3, 7] }
// Waehrend der Standortbericht entsteht, zeigt die Zugriffssicht nur auf diese Standort, dadurch enthalten alle Auswertungen nur
// deren Geraete. Die Auswertungen der Benutzer (Druckauftraege je Konto) lassen sich nicht auf einen Standort eingrenzen und
// sind personenbezogen; sie fehlen deshalb im Standortbericht.
fn einstellung_lesen(schluessel: &str) -> String {
    db::scalar_s(
        "SELECT wert FROM stat_einstellung WHERE schluessel = @k",
        &prm! {"k" => schluessel},
    )
    .unwrap_or_default()
}

fn einstellung_schreiben(schluessel: &str, wert: &str, von: &str) -> R<()> {
    db::exec("INSERT INTO stat_einstellung (schluessel, wert, geaendert_von) VALUES (@k, @w, @v) ON CONFLICT (schluessel) DO UPDATE SET wert = EXCLUDED.wert, geaendert_von = EXCLUDED.geaendert_von", &prm! {"k" => schluessel, "w" => wert, "v" => von})?;
    Ok(())
}

fn standort_konfig_lesen() -> StandortKonfig {
    let mut k = StandortKonfig::default();
    let text = einstellung_lesen("bericht.standorte");
    if text.trim().is_empty() {
        return k;
    }
    match serde_json::from_str::<V>(&text) {
        Ok(o) => {
            if let Some(e) = o.g("empfaenger").as_object() {
                for (nr, w) in e {
                    let w = util::s(w).trim().to_string();
                    if einst::test_standort_nr(nr) && !w.is_empty() {
                        k.empfaenger.insert(nr.clone(), w);
                    }
                }
            }
            if let Some(b) = o.g("berichte").as_array() {
                for x in b {
                    let n = util::l(x);
                    if n > 0 && !k.berichte.contains(&n) {
                        k.berichte.push(n);
                    }
                }
            }
        }
        Err(e) => log::fehler(&format!(
            "Berichte je Standort: Die gespeicherten Angaben sind nicht lesbar: {}",
            e
        )),
    }
    k
}

fn standort_konfig_speichern(k: &StandortKonfig, von: &str) -> R<()> {
    let e: Map<String, V> = k
        .empfaenger
        .iter()
        .map(|(a, b)| (a.clone(), V::from(b.clone())))
        .collect();
    let json_text =
        serde_json::to_string(&json!({"empfaenger": e, "berichte": k.berichte})).unwrap();
    einstellung_schreiben("bericht.standorte", &json_text, von)
}

/// Option "je Standort" eines gespeicherten Berichts setzen oder entfernen
fn set_je_standort(bericht_id: i64, an: bool, von: &str) -> R<()> {
    if bericht_id < 1 {
        return Ok(());
    }
    let mut k = standort_konfig_lesen();
    let hat = k.berichte.contains(&bericht_id);
    if an == hat {
        return Ok(());
    }
    if an {
        k.berichte.push(bericht_id);
    } else {
        k.berichte.retain(|x| *x != bericht_id);
    }
    standort_konfig_speichern(&k, von)
}

/// Empfaenger eines Standorts speichern. b: { nummer, empfaenger }. Leere Empfaenger entfernen den Eintrag.
pub fn set_standort_empfaenger(b: Option<&Map<String, V>>, von: &str) -> R<String> {
    let b = match b {
        Some(b) => b,
        None => bail!("Die Anfrage ist leer."),
    };
    let nr = b.s("nummer").trim().to_string();
    if !einst::test_standort_nr(&nr) {
        bail!("Die Standortnummer ist ungueltig.");
    }
    if !einst::standorte_liste()?
        .iter()
        .any(|s| s.s("nummer") == nr)
    {
        bail!("Der Standort steht nicht in der Standortliste.");
    }
    let empf = empfaenger_liste(&b.s("empfaenger"));
    if empf.len() > 20 {
        bail!("Je Standort sind hoechstens 20 Empfaenger erlaubt.");
    }
    for a in &empf {
        if !test_mailadresse(a) {
            bail!("Die E-Mail-Adresse ist ungueltig: {}", a);
        }
    }
    let mut k = standort_konfig_lesen();
    if empf.is_empty() {
        k.empfaenger.remove(&nr);
    } else {
        k.empfaenger.insert(nr.clone(), empf.join("; "));
    }
    standort_konfig_speichern(&k, von)?;
    Ok(nr)
}

/// Alle Standorte mit ihren Empfaengern (fuer Einstellungen > Berichte)
fn standort_empfaenger_daten(k: &StandortKonfig) -> R<V> {
    let liste: Vec<V> = einst::standorte_liste()?
        .iter()
        .map(|sc| {
            let nr = sc.s("nummer");
            json!({"nummer": nr, "name": sc.s("name"), "geraete": sc.i("geraete"), "empfaenger": k.empfaenger.get(&nr).cloned().unwrap_or_default()})
        })
        .collect();
    Ok(V::Array(liste))
}

/// Inhalt eines Berichts fuer genau einen Standort (ohne die Auswertungen der Benutzer). None, wenn dafuer kein Inhalt bleibt.
fn new_bericht_inhalt_standort(
    bericht: &BerichtDef,
    jetzt: NaiveDateTime,
    nummer: &str,
    st_name: &str,
) -> R<Option<BerichtInhalt>> {
    let inh_neu: Vec<String> = inhalt_liste(&bericht.inhalt)
        .into_iter()
        .filter(|x| !x.to_lowercase().starts_with("benutzer_"))
        .collect();
    if inh_neu.is_empty() {
        return Ok(None);
    }
    if !geraete_im_standort(bericht, nummer)? {
        bail!(
            "Am Standort {} ist keiner der fuer diesen Bericht ausgewaehlten Drucker eingetragen.",
            st_name
        );
    }
    let mut kopie = bericht.clone();
    kopie.name = format!("{} - {}", bericht.name, st_name);
    kopie.inhalt = inh_neu.join(",");
    let vorher = anmeldung::req_zugriff();
    let mut z = zugriff::ZugriffInfo::default();
    z.alle = false;
    z.standorte.insert(nummer.to_string());
    z.regeln = 1;
    anmeldung::set_req_zugriff(Some(z));
    let teil = new_bericht_inhalt(&kopie, jetzt);
    anmeldung::set_req_zugriff(vorher);
    let mut teil = teil?;
    // Eigener Betreff ohne {name}: den Standort anhaengen, damit die Berichte unterscheidbar sind
    if !teil
        .betreff
        .to_lowercase()
        .contains(&st_name.to_lowercase())
    {
        teil.betreff = format!("{} - {}", teil.betreff, st_name);
    }
    Ok(Some(teil))
}

/// Sendet den Bericht je Standort an die hinterlegten Adressen. Ergebnis: (gesendet, fehler, text)
fn send_standorte(bericht: &BerichtDef, jetzt: NaiveDateTime) -> R<(i64, i64, String)> {
    let (mut gesendet, mut fehler) = (0i64, 0i64);
    let k = standort_konfig_lesen();
    let namen: HashMap<String, String> = einst::standorte_liste()?
        .iter()
        .map(|sc| (sc.s("nummer"), sc.s("name")))
        .collect();
    let smtp = einst::smtp()?;
    let mut fehler_liste: Vec<String> = Vec::new();
    let mut ohne_inhalt = false;
    let mut ohne_geraete = 0;
    let mut nummern: Vec<String> = k.empfaenger.keys().cloned().collect();
    nummern.sort_by(|a, b| util::vergleich(a, b));
    for nr in nummern {
        let name = match namen.get(&nr) {
            Some(n) => n.clone(),
            None => continue,
        };
        let empf = empfaenger_liste(&k.empfaenger[&nr]);
        if empf.is_empty() {
            continue;
        }
        // Bericht nur fuer ausgewaehlte Drucker: Standorte ohne einen dieser Drucker bekommen keinen (leeren) Bericht
        if !geraete_im_standort(bericht, &nr)? {
            ohne_geraete += 1;
            continue;
        }
        let r = (|| -> R<bool> {
            match new_bericht_inhalt_standort(bericht, jetzt, &nr, &name)? {
                None => Ok(false),
                Some(teil) => {
                    send_mail(
                        &smtp,
                        &empf,
                        &teil.betreff,
                        &teil.html,
                        &teil.text,
                        &teil.anhaenge,
                    )?;
                    Ok(true)
                }
            }
        })();
        match r {
            Ok(false) => {
                ohne_inhalt = true;
                break;
            }
            Ok(true) => gesendet += 1,
            Err(e) => {
                fehler += 1;
                if fehler_liste.len() < 3 {
                    fehler_liste.push(format!("{}: {}", name, e.msg));
                }
            }
        }
    }
    let text = if ohne_inhalt {
        "Standorte: nicht gesendet, der Bericht enthaelt nur Auswertungen der Benutzer".to_string()
    } else if gesendet + fehler == 0 {
        if ohne_geraete > 0 {
            "Standorte: nicht gesendet, an keinem Standort mit Empfaengern steht einer der ausgewaehlten Drucker".to_string()
        } else {
            "Standorte: keine Empfaenger hinterlegt".to_string()
        }
    } else {
        let mut t = format!("Standorte: {} gesendet", gesendet);
        if ohne_geraete > 0 {
            t.push_str(&format!(
                ", {} ohne ausgewaehlte Drucker uebersprungen",
                ohne_geraete
            ));
        }
        if fehler > 0 {
            t.push_str(&format!(
                ", {} Fehler ({})",
                fehler,
                fehler_liste.join("; ")
            ));
        }
        t
    };
    Ok((gesendet, fehler, text))
}

// ---------------------------- Berichte nur fuer ausgewaehlte Drucker ----------------------------
// Ein Bericht kann auf bestimmte Geraete (Drucker) beschraenkt werden. Dann enthalten alle Auswertungen, auch die der Benutzer
// (nur Auftraege ueber die Warteschlangen dieser Geraete), ausschliesslich diese Geraete. Ohne Auswahl gilt der Bericht fuer alle Geraete.
// Die Auswahl steht als JSON in der Einstellung bericht.geraete (Tabelle stat_einstellung, keine Schemaaenderung):
//   { "3": [12, 15], "7": [4] }      Schluessel = report_id, Werte = geraet_id
fn geraete_konfig_lesen() -> BTreeMap<i64, Vec<i64>> {
    let mut k = BTreeMap::new();
    let text = einstellung_lesen("bericht.geraete");
    if text.trim().is_empty() {
        return k;
    }
    match serde_json::from_str::<V>(&text) {
        Ok(V::Object(o)) => {
            for (schl, v) in &o {
                let rid: i64 = match schl.parse() {
                    Ok(r) if r >= 1 => r,
                    _ => continue,
                };
                let ids = geraete_ids(v);
                if !ids.is_empty() {
                    k.insert(rid, ids);
                }
            }
        }
        Ok(_) => {}
        Err(e) => log::fehler(&format!("Berichte nur fuer ausgewaehlte Drucker: Die gespeicherten Angaben sind nicht lesbar: {}", e)),
    }
    k
}

fn geraete_konfig_speichern(k: &BTreeMap<i64, Vec<i64>>, von: &str) -> R<()> {
    let o: Map<String, V> = k
        .iter()
        .map(|(rid, ids)| (rid.to_string(), json!(ids)))
        .collect();
    einstellung_schreiben(
        "bericht.geraete",
        &serde_json::to_string(&V::Object(o)).unwrap(),
        von,
    )
}

/// Geraete-IDs aus JSON (Array oder Text mit Trennzeichen): nur positive Zahlen, ohne Doppelte, aufsteigend
fn geraete_ids(v: &V) -> Vec<i64> {
    let teile: Vec<V> = match v {
        V::Array(a) => a.clone(),
        V::Null => vec![],
        x => util::teile(&util::s(x), r"[,;\s]+")
            .into_iter()
            .filter(|t| !t.is_empty())
            .map(V::from)
            .collect(),
    };
    let mut ids: Vec<i64> = Vec::new();
    for x in teile {
        let t = util::s(&x).trim().to_string();
        if util::is_match(&t, r"^\d{1,18}$") {
            let n: i64 = t.parse().unwrap_or(0);
            if n > 0 && !ids.contains(&n) {
                ids.push(n);
            }
        }
    }
    ids.sort();
    ids
}

/// Auswahl einer Eingabe der Oberflaeche pruefen: unbekannte Eintraege sind ein Fehler (Geraet inzwischen geloescht)
fn test_geraete_eingabe(roh: &V) -> R<Vec<i64>> {
    let ids = geraete_ids(roh);
    // Ungueltige Eintraege duerfen nicht stillschweigend wegfallen: eine leere Auswahl bedeutet "alle Geraete"
    if let V::Array(a) = roh {
        let angegeben: HashSet<String> = a
            .iter()
            .map(|x| util::s(x).trim().to_string())
            .filter(|t| !t.is_empty())
            .collect();
        if angegeben.len() != ids.len() {
            bail!("Die Auswahl der Geraete enthaelt ungueltige Eintraege.");
        }
    }
    if ids.len() > 2000 {
        bail!("Es sind hoechstens 2000 Geraete in der Auswahl erlaubt.");
    }
    if !ids.is_empty() {
        let vorhanden: HashSet<i64> = db::rows0(&format!(
            "SELECT geraet_id FROM geraet WHERE geraet_id IN ({})",
            util::id_liste(ids.iter().copied())
        ))?
        .iter()
        .map(|r| util::l(&r[0]))
        .collect();
        if ids.iter().any(|i| !vorhanden.contains(i)) {
            bail!("Mindestens ein ausgewaehltes Geraet existiert nicht (mehr). Bitte die Auswahl aktualisieren.");
        }
    }
    Ok(ids)
}

fn geraete_des_berichts(bericht_id: i64) -> Vec<i64> {
    geraete_konfig_lesen()
        .get(&bericht_id)
        .cloned()
        .unwrap_or_default()
}

/// Auswahl eines gespeicherten Berichts setzen. Leere Auswahl = alle Geraete (Eintrag wird entfernt).
fn set_geraete(bericht_id: i64, ids: &[i64], von: &str) -> R<()> {
    if bericht_id < 1 {
        return Ok(());
    }
    let mut k = geraete_konfig_lesen();
    let alt = k.get(&bericht_id).cloned();
    if ids.is_empty() {
        if alt.is_none() {
            return Ok(());
        }
        k.remove(&bericht_id);
    } else {
        if alt.as_deref() == Some(ids) {
            return Ok(());
        }
        k.insert(bericht_id, ids.to_vec());
    }
    geraete_konfig_speichern(&k, von)
}

/// Haben die gewaehlten Geraete (leer = alle) mindestens ein Geraet an diesem Standort?
fn geraete_im_standort(bericht: &BerichtDef, standort_nr: &str) -> R<bool> {
    if bericht.geraete.is_empty() {
        return Ok(true);
    }
    let wahl: HashSet<i64> = bericht.geraete.iter().copied().collect();
    Ok(statistik::geraete_basis_alle()?
        .iter()
        .any(|g| g.standort_nr == standort_nr && wahl.contains(&g.id)))
}

// ---------------------------- Berichte lesen und speichern ----------------------------
fn bericht_json(r: &Map<String, V>, sk: &StandortKonfig, gk: &BTreeMap<i64, Vec<i64>>) -> V {
    let id = r.l("report_id");
    let geraete_ids: Vec<i64> = gk.get(&id).cloned().unwrap_or_default();
    let aktiv = r.b("aktiv");
    let n = naechster_termin(r.l("wochentag"), &r.s("uhrzeit"), util::jetzt());
    let nt = if aktiv {
        n.map(|n| V::from(util::iso_zeit(&n))).unwrap_or(V::Null)
    } else {
        V::Null
    };
    let inhalt: Vec<V> = inhalt_liste(&r.s("inhalt"))
        .into_iter()
        .map(V::from)
        .collect();
    json!({
        "id": id,
        "name": r.s("name"),
        "aktiv": aktiv,
        "wochentag": r.l("wochentag"),
        "uhrzeit": r.s("uhrzeit"),
        "empfaenger": r.s("empfaenger"),
        "betreff": r.s("betreff"),
        "zeitraum": r.s("zeitraum"),
        "inhalt": inhalt,
        "csvAnhang": r.b("csv_anhang"),
        "jeStandort": sk.berichte.contains(&id),
        "geraete": geraete_ids,
        "letzterLauf": r.g("letzter_lauf").clone(),
        "letzterStatus": r.g("letzter_status").clone(),
        "letzteMeldung": r.g("letzte_meldung").clone(),
        "naechsterTermin": nt
    })
}

pub fn berichte_daten() -> R<V> {
    let rows = db::query0(&format!(
        "SELECT {} FROM stat_report ORDER BY name, report_id",
        BERICHT_SPALTEN
    ))?;
    let sk = standort_konfig_lesen();
    let gk = geraete_konfig_lesen();
    let liste: Vec<V> = rows.iter().map(|r| bericht_json(r, &sk, &gk)).collect();
    let zr: Vec<V> = ZEITRAUM_OPTIONEN
        .iter()
        .map(|(k, n)| json!({"schluessel": k, "name": n}))
        .collect();
    let ih: Vec<V> = INHALT_OPTIONEN
        .iter()
        .map(|(k, n)| json!({"schluessel": k, "name": n}))
        .collect();
    let wt: Vec<V> = (1..=7)
        .map(|i| json!({"schluessel": i, "name": WOCHENTAG_NAMEN[i]}))
        .collect();
    Ok(
        json!({"berichte": liste, "standorte": standort_empfaenger_daten(&sk)?, "geraeteListe": geraete_auswahl_daten()?, "optionen": {"zeitraeume": zr, "inhalt": ih, "wochentage": wt}}),
    )
}

/// Alle Geraete fuer die Auswahl "nur ausgewaehlte Drucker" (nur fuer Administratoren, wie alle Adressen unter /api/berichte).
/// Sortiert nach Standort und Name, mit Status, damit inaktive Geraete erkennbar sind.
fn geraete_auswahl_daten() -> R<V> {
    let mut alle: Vec<GeraetBasis> = statistik::geraete_basis_alle()?;
    alle.sort_by(|a, b| {
        util::vergleich(&a.standort, &b.standort)
            .then_with(|| util::vergleich(&a.name, &b.name))
            .then_with(|| a.id.cmp(&b.id))
    });
    Ok(V::Array(alle.iter().map(statistik::geraet_kurz).collect()))
}

pub fn laeufe(bericht_id: i64) -> R<V> {
    let rows = db::query("SELECT lauf_id AS id, gestartet, status, meldung, empfaenger, ausloeser FROM stat_report_lauf WHERE report_id = @id ORDER BY gestartet DESC, lauf_id DESC LIMIT 20", &prm! {"id" => bericht_id})?;
    Ok(V::Array(rows.into_iter().map(V::Object).collect()))
}

/// Liste aus JSON (Array oder Text) als kommagetrennter Text
fn liste_als_text(v: &V) -> String {
    match v {
        V::Array(a) => a.iter().map(util::s).collect::<Vec<_>>().join(","),
        x => util::s(x),
    }
}

/// Prueft die Eingaben der Oberflaeche und liefert eine bereinigte Fassung
fn test_bericht_eingabe(d: Option<&Map<String, V>>) -> R<BerichtDef> {
    let d = match d {
        Some(d) => d,
        None => bail!("Die Anfrage ist leer."),
    };
    let name = d.s("name").trim().to_string();
    if name.is_empty() || name.chars().count() > 150 {
        bail!("Bitte einen Namen mit bis zu 150 Zeichen eingeben.");
    }
    let wt_text = d.s("wochentag").trim().to_string();
    let wt: i64 = if util::is_match(&wt_text, r"^[+-]?\d{1,9}$") {
        wt_text.parse().unwrap_or(0)
    } else {
        0
    };
    if !(1..=7).contains(&wt) {
        bail!("Der Wochentag ist ungueltig.");
    }
    let uhr = d.s("uhrzeit").trim().to_string();
    if !uhrzeit_ok(&uhr) {
        bail!("Die Uhrzeit ist ungueltig (Format HH:MM).");
    }
    let empf = empfaenger_liste(&d.s("empfaenger"));
    if empf.is_empty() {
        bail!("Bitte mindestens einen Empfaenger eingeben.");
    }
    if empf.len() > 50 {
        bail!("Es sind hoechstens 50 Empfaenger erlaubt.");
    }
    for a in &empf {
        if !test_mailadresse(a) {
            bail!("Die E-Mail-Adresse ist ungueltig: {}", a);
        }
    }
    let zr = d.s("zeitraum");
    if !zeitraum_bekannt(&zr) {
        bail!("Der Zeitraum ist ungueltig.");
    }
    let inh_l = inhalt_liste(&liste_als_text(d.g("inhalt")));
    if inh_l.is_empty() {
        bail!("Bitte mindestens einen Inhalt auswaehlen.");
    }
    let betreff = util::ersetze(&d.s("betreff"), "[\r\n]+", " ")
        .trim()
        .to_string();
    if betreff.chars().count() > 250 {
        bail!("Der Betreff darf hoechstens 250 Zeichen lang sein.");
    }
    Ok(BerichtDef {
        name,
        aktiv: d.b("aktiv"),
        wochentag: wt,
        uhrzeit: uhr,
        empfaenger: empf.join("; "),
        betreff,
        zeitraum: zr,
        inhalt: inh_l.join(","),
        csv_anhang: d.b("csvAnhang"),
        geraete: test_geraete_eingabe(d.g("geraete"))?,
    })
}

pub fn save(d: Option<&Map<String, V>>, benutzer: &str) -> R<V> {
    let b = test_bericht_eingabe(d)?;
    let d = d.unwrap();
    let mut id: i64 = 0;
    if !d.g("id").is_null() && util::is_match(&d.s("id"), r"^[+-]?\d{1,18}$") {
        id = d.s("id").parse().unwrap_or(0);
    }
    // Kein Nachholen eines Termins, der bereits verstrichen ist
    let plan = letzter_termin(b.wochentag, &b.uhrzeit, util::jetzt())
        .map(|p| V::from(util::iso_zeit(&p)))
        .unwrap_or(V::Null);
    let mut p = prm! {"n" => b.name.clone(), "a" => b.aktiv, "w" => b.wochentag, "u" => b.uhrzeit.clone(), "e" => b.empfaenger.clone(), "b" => b.betreff.clone(), "z" => b.zeitraum.clone(), "i" => b.inhalt.clone(), "c" => b.csv_anhang, "p" => plan, "v" => benutzer};
    if id > 0 {
        p.insert("id".into(), id.into());
        db::exec("UPDATE stat_report SET name = @n, aktiv = @a, wochentag = @w, uhrzeit = @u, empfaenger = @e, betreff = @b, zeitraum = @z, inhalt = @i, csv_anhang = @c, letzter_plan = @p, geaendert_von = @v WHERE report_id = @id", &p)?;
        let ex = db::scalar_l(
            "SELECT COUNT(*) FROM stat_report WHERE report_id = @id",
            &prm! {"id" => id},
        )?;
        if ex == 0 {
            bail!("Der Bericht existiert nicht mehr.");
        }
    } else {
        id = db::scalar_l("INSERT INTO stat_report (name, aktiv, wochentag, uhrzeit, empfaenger, betreff, zeitraum, inhalt, csv_anhang, letzter_plan, geaendert_von) VALUES (@n, @a, @w, @u, @e, @b, @z, @i, @c, @p, @v) RETURNING report_id", &p)?;
    }
    // Option "zusaetzlich je Standort senden" (steht nicht in stat_report, siehe "Berichte je Standort")
    set_je_standort(id, d.b("jeStandort"), benutzer)?;
    // Auswahl "nur fuer diese Drucker" (steht ebenfalls nicht in stat_report)
    set_geraete(id, &b.geraete, benutzer)?;
    let rows = db::query(
        &format!(
            "SELECT {} FROM stat_report WHERE report_id = @id",
            BERICHT_SPALTEN
        ),
        &prm! {"id" => id},
    )?;
    let r = match rows.first() {
        Some(r) => r,
        None => bail!("Der Bericht wurde nicht gespeichert."),
    };
    // Kontrolle: der gespeicherte Inhalt muss dem entsprechen, was gesendet wurde (z. B. zu kurze Datenbankspalte)
    let gespeichert = r.s("inhalt");
    if gespeichert != b.inhalt {
        bail!("Der Inhalt wurde nicht vollstaendig gespeichert. Gesendet: {} - Gespeichert: {}. Bitte die Spalte inhalt der Tabelle stat_report pruefen (VARCHAR(250) erwartet).", b.inhalt, gespeichert);
    }
    Ok(bericht_json(
        r,
        &standort_konfig_lesen(),
        &geraete_konfig_lesen(),
    ))
}

pub fn remove(bericht_id: i64) -> R<()> {
    db::exec(
        "DELETE FROM stat_report_lauf WHERE report_id = @id",
        &prm! {"id" => bericht_id},
    )?;
    db::exec(
        "DELETE FROM stat_report WHERE report_id = @id",
        &prm! {"id" => bericht_id},
    )?;
    let _ = set_je_standort(bericht_id, false, "geloescht");
    let _ = set_geraete(bericht_id, &[], "geloescht");
    Ok(())
}

/// Vorschau aus den Eingaben der Oberflaeche, ohne zu speichern
pub fn vorschau(d: Option<&Map<String, V>>) -> R<V> {
    let b = test_bericht_eingabe(d)?;
    let d = d.unwrap();
    // Vorschau fuer einen Standort (Option "je Standort"): Parameter standort = Standortnummer
    let nr = d.s("standort").trim().to_string();
    let inh_r = if !nr.is_empty() {
        let st_name = einst::standorte_liste()?
            .iter()
            .find(|sc| sc.s("nummer") == nr)
            .map(|sc| sc.s("name"))
            .unwrap_or_default();
        if st_name.is_empty() {
            bail!("Der Standort steht nicht in der Standortliste.");
        }
        match new_bericht_inhalt_standort(&b, util::jetzt(), &nr, &st_name)? {
            Some(i) => i,
            None => bail!("Der Bericht enthaelt nur Auswertungen der Benutzer. Diese gibt es nicht je Standort."),
        }
    } else {
        new_bericht_inhalt(&b, util::jetzt())?
    };
    let namen: Vec<V> = inh_r
        .anhaenge
        .iter()
        .map(|a| V::from(a.name.clone()))
        .collect();
    Ok(json!({"betreff": inh_r.betreff, "html": inh_r.html, "anhaenge": namen}))
}

// ---------------------------- Senden und Zeitplan ----------------------------
fn kuerzen(s: &str, max: usize) -> String {
    s.chars().take(max).collect()
}

fn schreibe_lauf(
    bericht_id: i64,
    gestartet: NaiveDateTime,
    status: &str,
    meldung: &str,
    empfaenger: &str,
    ausloeser: &str,
) {
    let r = (|| -> R<()> {
        let g = util::iso_zeit(&gestartet);
        db::exec("INSERT INTO stat_report_lauf (report_id, gestartet, status, meldung, empfaenger, ausloeser) VALUES (@r, @g, @s, @m, @e, @a)", &prm! {"r" => bericht_id, "g" => g.clone(), "s" => status, "m" => meldung, "e" => empfaenger, "a" => ausloeser})?;
        db::exec("UPDATE stat_report SET letzter_lauf = @g, letzter_status = @s, letzte_meldung = @m WHERE report_id = @r", &prm! {"r" => bericht_id, "g" => g, "s" => status, "m" => meldung})?;
        db::exec(
            "DELETE FROM stat_report_lauf WHERE gestartet < @t",
            &prm! {"t" => util::iso_zeit(&(util::jetzt() - CDur::days(180)))},
        )?;
        Ok(())
    })();
    if let Err(e) = r {
        log::fehler(&format!(
            "Der Lauf von Bericht {} konnte nicht gespeichert werden: {}",
            bericht_id, e.msg
        ));
    }
}

/// Sendet einen gespeicherten Bericht. an ersetzt die Empfaenger (Test an die eigene Adresse).
pub fn senden(bericht_id: i64, ausloeser: &str, an: &str) -> R<V> {
    let rows = db::query(
        &format!(
            "SELECT {} FROM stat_report WHERE report_id = @id",
            BERICHT_SPALTEN
        ),
        &prm! {"id" => bericht_id},
    )?;
    let row = match rows.first() {
        Some(r) => r,
        None => bail!("Der Bericht existiert nicht."),
    };
    let mut b = BerichtDef::aus_zeile(row);
    b.geraete = geraete_des_berichts(bericht_id);
    let mut empf = empfaenger_liste(&b.empfaenger);
    if !an.is_empty() {
        if !test_mailadresse(an) {
            bail!("Die E-Mail-Adresse ist ungueltig.");
        }
        empf = vec![an.to_string()];
    }
    let gestartet = util::jetzt();
    let mut status = "ok".to_string();
    let mut meldung;
    let r = (|| -> R<String> {
        if empf.is_empty() {
            bail!("Der Bericht hat keine Empfaenger.");
        }
        let inh_r = new_bericht_inhalt(&b, gestartet)?;
        send_mail(
            &einst::smtp()?,
            &empf,
            &inh_r.betreff,
            &inh_r.html,
            &inh_r.text,
            &inh_r.anhaenge,
        )?;
        let mut m = format!("Gesendet an {}", empf.join(", "));
        // Zusaetzlich je Standort an die Adressen der Standorte (nicht beim Test an eine einzelne Adresse)
        if an.is_empty() && standort_konfig_lesen().berichte.contains(&bericht_id) {
            let (_ges, fehl, txt) = send_standorte(&b, gestartet)?;
            m = format!("{}. {}", m, txt);
            if fehl > 0 {
                status = "fehler".into();
            }
        }
        Ok(m)
    })();
    match r {
        Ok(m) => meldung = m,
        Err(e) => {
            status = "fehler".into();
            meldung = e.msg;
        }
    }
    meldung = kuerzen(&meldung, 900);
    let empf_text = kuerzen(&empf.join(", "), 900);
    schreibe_lauf(
        bericht_id, gestartet, &status, &meldung, &empf_text, ausloeser,
    );
    if status == "ok" {
        log::info(&format!("Bericht {} ({}): {}", bericht_id, b.name, meldung));
    } else {
        log::fehler(&format!("Bericht {} ({}): {}", bericht_id, b.name, meldung));
    }
    Ok(json!({"ok": status == "ok", "status": status, "meldung": meldung, "empfaenger": empf_text}))
}

/// Sendet einen Bericht sofort aus den Eingaben der Oberflaeche. Der Bericht muss dafuer nicht gespeichert sein und der
/// Zeitplan wird nicht beruehrt. Gehoert die Id zu einem gespeicherten Bericht, steht der Versand in dessen Verlauf.
/// Optional ersetzt "an" die Empfaenger (Test an die eigene Adresse).
pub fn send_sofort(d: Option<&Map<String, V>>, benutzer: &str) -> R<V> {
    let b = test_bericht_eingabe(d)?;
    let d = d.unwrap();
    let mut empf = empfaenger_liste(&b.empfaenger);
    let an = if d.has("an") && !d.g("an").is_null() {
        d.s("an").trim().to_string()
    } else {
        String::new()
    };
    if !an.is_empty() {
        if !test_mailadresse(&an) {
            bail!("Die E-Mail-Adresse ist ungueltig.");
        }
        empf = vec![an.clone()];
    }
    let mut id: i64 = 0;
    if d.has("id") && !d.g("id").is_null() && util::is_match(&d.s("id"), r"^[+-]?\d{1,18}$") {
        id = d.s("id").parse().unwrap_or(0);
    }
    if id > 0 {
        let ex = db::scalar_l(
            "SELECT COUNT(*) FROM stat_report WHERE report_id = @id",
            &prm! {"id" => id},
        )?;
        if ex == 0 {
            id = 0;
        }
    }
    let gestartet = util::jetzt();
    let mut status = "ok".to_string();
    let mut meldung;
    let r = (|| -> R<String> {
        let inh_r = new_bericht_inhalt(&b, gestartet)?;
        send_mail(
            &einst::smtp()?,
            &empf,
            &inh_r.betreff,
            &inh_r.html,
            &inh_r.text,
            &inh_r.anhaenge,
        )?;
        let mut m = format!("Gesendet an {}", empf.join(", "));
        if an.is_empty() && d.b("jeStandort") {
            let (_ges, fehl, txt) = send_standorte(&b, gestartet)?;
            m = format!("{}. {}", m, txt);
            if fehl > 0 {
                status = "fehler".into();
            }
        }
        Ok(m)
    })();
    match r {
        Ok(m) => meldung = m,
        Err(e) => {
            status = "fehler".into();
            meldung = e.msg;
        }
    }
    meldung = kuerzen(&meldung, 900);
    let empf_text = kuerzen(&empf.join(", "), 900);
    if id > 0 {
        schreibe_lauf(id, gestartet, &status, &meldung, &empf_text, "manuell");
    }
    if status == "ok" {
        log::info(&format!(
            "{}: Bericht '{}' sofort gesendet: {}",
            benutzer, b.name, meldung
        ));
    } else {
        log::fehler(&format!(
            "{}: Bericht '{}' sofort senden: {}",
            benutzer, b.name, meldung
        ));
    }
    Ok(json!({"ok": status == "ok", "status": status, "meldung": meldung, "empfaenger": empf_text}))
}

/// Wird regelmaessig vom Hauptprogramm aufgerufen. Jeder Termin wird nur einmal vergeben: der UPDATE auf letzter_plan
/// gelingt nur dem ersten Aufrufer, auch wenn zwei Server auf dieselbe Datenbank zeigen.
pub fn planer() {
    let jetzt = util::jetzt();
    let rows = match db::rows0(
        "SELECT report_id, name, wochentag, uhrzeit, letzter_plan FROM stat_report WHERE aktiv = 1",
    ) {
        Ok(r) => r,
        Err(e) => {
            log::fehler(&format!("Zeitplan fuer Berichte: {}", e.msg));
            return;
        }
    };
    for r in rows {
        let res = (|| -> R<()> {
            let id = util::l(&r[0]);
            let slot = match letzter_termin(util::l(&r[2]), &util::s(&r[3]), jetzt) {
                Some(s) => s,
                None => return Ok(()),
            };
            if let Some(lp) = util::zeit(&r[4]) {
                if lp >= slot {
                    return Ok(());
                }
            }
            let n = db::exec("UPDATE stat_report SET letzter_plan = @s WHERE report_id = @id AND aktiv = 1 AND (letzter_plan IS NULL OR letzter_plan < @s)", &prm! {"s" => util::iso_zeit(&slot), "id" => id})?;
            if n < 1 {
                return Ok(());
            }
            if (jetzt - slot).num_hours() > 12 {
                schreibe_lauf(
                    id,
                    jetzt,
                    "uebersprungen",
                    &format!(
                        "Der Termin {} ist verstrichen, der Server war nicht aktiv.",
                        datum_zeit(Some(slot))
                    ),
                    "",
                    "zeitplan",
                );
                log::warn(&format!(
                    "Bericht {} ({}): Termin {} uebersprungen.",
                    id,
                    util::s(&r[1]),
                    datum_zeit(Some(slot))
                ));
                return Ok(());
            }
            senden(id, "zeitplan", "")?;
            Ok(())
        })();
        if let Err(e) = res {
            log::fehler(&format!(
                "Zeitplan fuer Bericht {}: {}",
                util::s(&r[0]),
                e.msg
            ));
        }
    }
}

/// CSV-Export der Oberflaeche (Geraeteliste) fuer den gewaehlten Zeitraum. None, wenn es nichts zu exportieren gibt.
pub fn export_csv(art: &str, qs: &util::Qs) -> R<Option<MailAnhang>> {
    let z = crate::statistik::get_zeitraum(qs);
    let mut d = BerichtDaten {
        inhalt: Vec::new(),
        uebersicht: V::Null,
        material: None,
        standort_geraete: None,
        fehler: None,
        geraete: None,
        offline: None,
        benutzer: None,
        benutzer_csv: None,
        auswahl: None,
    };
    if art == "geraete" {
        d.geraete = Some(crate::statistik_daten::geraete_liste_daten(qs)?);
    }
    Ok(new_anhaenge(&d, &z).into_iter().next())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(j: i32, m: u32, t: u32, h: u32, mi: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(j, m, t)
            .unwrap()
            .and_hms_opt(h, mi, 0)
            .unwrap()
    }

    #[test]
    fn csv() {
        let b = csv_bytes(&[vec![json!("a;b"), json!("=1+1"), json!(null), json!(3)]]);
        assert_eq!(&b[..3], &[0xEF, 0xBB, 0xBF]);
        assert_eq!(
            String::from_utf8(b[3..].to_vec()).unwrap(),
            "\"a;b\";'=1+1;;3\r\n"
        );
    }

    #[test]
    fn zeitraeume() {
        // Mittwoch, 4. Maerz 2026
        let z = get_bericht_zeitraum("vorwoche", dt(2026, 3, 4, 8, 0));
        assert_eq!(util::tag_text(&z.z.von), "2026-02-23");
        assert_eq!(util::tag_text(&z.z.bis), "2026-03-01");
        assert_eq!(z.z.tage, 7);
        let m = get_bericht_zeitraum("vormonat", dt(2026, 1, 15, 8, 0));
        assert_eq!(util::tag_text(&m.z.von), "2025-12-01");
        assert_eq!(util::tag_text(&m.z.bis), "2025-12-31");
        let l = get_bericht_zeitraum("letzte30", dt(2026, 3, 4, 8, 0));
        assert_eq!(l.z.tage, 30);
        assert_eq!(util::tag_text(&l.z.bis), "2026-03-03");
    }

    #[test]
    fn termine() {
        let jetzt = dt(2026, 3, 4, 8, 0); // Mittwoch
        assert_eq!(
            letzter_termin(3, "07:30", jetzt),
            Some(dt(2026, 3, 4, 7, 30))
        );
        assert_eq!(
            letzter_termin(3, "09:00", jetzt),
            Some(dt(2026, 2, 25, 9, 0))
        );
        assert_eq!(
            naechster_termin(3, "09:00", jetzt),
            Some(dt(2026, 3, 4, 9, 0))
        );
        assert_eq!(
            naechster_termin(1, "06:00", jetzt),
            Some(dt(2026, 3, 9, 6, 0))
        );
        assert_eq!(letzter_termin(3, "25:00", jetzt), None);
    }

    #[test]
    fn zahlen() {
        assert_eq!(zahl(1234567.4), "1.234.567");
        assert_eq!(zahl(0.0), "0");
        assert_eq!(dezimal1(12.34), "12,3");
        assert_eq!(aenderung(150.0, 100.0), "&#9650; 50,0 %");
        assert_eq!(aenderung(0.0, 0.0), "-");
    }

    #[test]
    fn eingaben() {
        assert!(test_mailadresse("a.b@example.org"));
        assert!(!test_mailadresse("a b@x.de"));
        assert_eq!(
            empfaenger_liste("a@x.de; b@x.de, a@x.de"),
            vec!["a@x.de", "b@x.de"]
        );
        assert_eq!(
            inhalt_liste("kpi, unbekannt, Verlauf kpi"),
            vec!["kpi", "Verlauf"]
        );
        assert_eq!(geraete_ids(&json!([3, "2", 3, "x", -1])), vec![2, 3]);
    }
}
