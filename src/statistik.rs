//! Auswertungen fuer die Dashboards, Teil 1: Zeitraum, Geraeteliste, aktuelle Werte, Verbrauch, Druckweg.
//! Gelesen werden die Tabellen des Agents (geraet, abfrage, zaehler, zaehler_typ, verbrauchsmaterial, papier, fehler,
//! geraetestatus) sowie die Zuordnung stat_zaehler_metrik.
//!
//! Zaehlerstaende sind kumulativ. Der Verbrauch eines Zeitraums ist die Summe der Tagesdifferenzen: je Tag und Geraet
//! zaehlt der letzte Stand des Tages. Ein Stand, der kleiner wird (Reset), zaehlt nicht als Verbrauch.

use std::collections::{HashMap, HashSet};

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime};

use crate::erreichbar;
use crate::standard::METRIK_NAMEN;
use crate::util::{self, cache, Qs};
use crate::{anmeldung, db, einst, json, prm, zugriff, Map, R, V};

#[derive(Clone, Debug)]
pub struct Zeitraum {
    pub von: NaiveDate,
    pub bis: NaiveDate,
    pub bis_exkl: NaiveDate,
    pub tage: i64,
    pub raster: String,
}

#[derive(Clone, Default, Debug)]
pub struct GeraetBasis {
    pub id: i64,
    pub hersteller: String,
    pub seriennummer: String,
    pub modell: String,
    pub modell_erfasst: String,
    pub name: String,
    pub name_gemeldet: String,
    pub name_freigabe: String,
    pub standort: String,
    pub standort_nr: String,
    pub raum: String,
    pub standort_geraet: String,
    pub ip: String,
    pub url: String,
    pub ort: String,
    pub anzeige: String,
    pub zuletzt: Option<NaiveDateTime>,
    pub abfrage_id: Option<i64>,
    pub fehler_anzahl: i64,
    /// Ergebnis der letzten Erreichbarkeitspruefung (erreichbar.rs); None = nicht geprueft oder Spalten fehlen
    pub ping_ok: Option<bool>,
    pub ping_ms: Option<i64>,
    pub ping_zeit: Option<NaiveDateTime>,
    pub snmp_ok: Option<bool>,
    pub unerreichbar_seit: Option<NaiveDateTime>,
}

impl GeraetBasis {
    /// Antwortet das Geraet laut letzter Pruefung (Ping oder SNMP)? None, wenn es keine Pruefung gibt.
    pub fn erreichbar(&self) -> Option<bool> {
        match (self.ping_ok, self.snmp_ok) {
            (Some(true), _) | (_, Some(true)) => Some(true),
            (None, None) => None,
            _ => Some(false),
        }
    }

    /// Die letzte Pruefung ist nicht aelter als die Zeit bis "Nicht erreichbar" (sonst sagt sie nichts mehr ueber jetzt)
    pub fn pruefung_aktuell(&self) -> bool {
        match self.ping_zeit {
            Some(z) => {
                (util::jetzt() - z).num_seconds() as f64 / 60.0
                    <= einst::get_int("allgemein.offline_minuten", 30) as f64
            }
            None => false,
        }
    }

    /// Kurztext zur Pruefung, z. B. "Ping 3 ms" oder "Ping und SNMP ohne Antwort"; leer ohne Pruefung
    pub fn pruefung_text(&self) -> String {
        let ping = match (self.ping_ok, self.ping_ms) {
            (Some(true), Some(ms)) => Some(format!("Ping {} ms", ms)),
            (Some(true), None) => Some("Ping ok".to_string()),
            (Some(false), _) => Some("Ping ohne Antwort".to_string()),
            _ => None,
        };
        let snmp = match self.snmp_ok {
            Some(true) => Some("SNMP antwortet".to_string()),
            Some(false) => Some("SNMP ohne Antwort".to_string()),
            None => None,
        };
        match (self.ping_ok, self.snmp_ok) {
            (Some(false), Some(false)) => "Ping und SNMP ohne Antwort".to_string(),
            _ => [ping, snmp]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(", "),
        }
    }
}

#[derive(Clone, Default)]
pub struct MatEintrag {
    pub art: String,
    pub farbe: String,
    pub prozent: Option<i64>,
}

impl MatEintrag {
    pub fn json(&self) -> V {
        json!({"art": self.art, "farbe": self.farbe, "prozent": self.prozent})
    }
}

#[derive(Clone, Default)]
pub struct PapierEintrag {
    pub quelle: String,
    pub format: String,
    pub typ: String,
    pub fuellstand: String,
    pub status: String,
    pub stufe: Option<i64>,
}

impl PapierEintrag {
    pub fn json(&self) -> V {
        json!({"quelle": self.quelle, "format": self.format, "typ": self.typ, "stufe": self.stufe, "fuellstand": self.fuellstand, "status": self.status})
    }
}

#[derive(Clone, Default)]
pub struct FehlerEintrag {
    pub code: String,
    pub meldung: String,
    pub detail: String,
}

impl FehlerEintrag {
    pub fn json(&self) -> V {
        json!({"code": self.code, "meldung": self.meldung, "detail": self.detail})
    }
}

type Reihen = HashMap<String, HashMap<String, f64>>;

#[derive(Clone, Default)]
pub struct Verbrauch {
    /// Kennzahl -> Tag -> Wert
    pub pro_tag: Reihen,
    /// Geraete-ID -> Kennzahl -> Wert
    pub pro_geraet: Reihen,
    /// Geraete-ID -> Kennzahl -> Tag -> Wert
    pub pro_geraet_tag: HashMap<String, Reihen>,
}

#[derive(Clone)]
pub struct Bucket {
    pub schluessel: String,
    pub tage: Vec<String>,
}

#[derive(Clone, Default)]
pub struct DruckwegQuellen {
    pub ok: bool,
    pub meldung: String,
    pub jobs: Reihen,
    pub mit: HashSet<String>,
    pub ab: Option<NaiveDate>,
    pub ohne_geraet: f64,
}

pub struct DruckwegErgebnis {
    pub json: V,
    pub pro_geraet: HashMap<String, V>,
    /// Geraete-ID -> (Nummer des Tages ab dem ersten Tag des Zeitraums, server, direkt, offen) fuer die Tage mit Seiten.
    /// Daraus entsteht die Aufteilung hinter einem einzelnen Balken (siehe seiten_detail_daten).
    pub pro_geraet_tag: HashMap<String, Vec<(usize, f64, f64, f64)>>,
}

// ---------------------------- Hilfen ----------------------------
pub fn get(d: Option<&HashMap<String, f64>>, k: &str) -> f64 {
    d.and_then(|m| m.get(k)).copied().unwrap_or(0.0)
}

pub fn add_to(d: &mut HashMap<String, f64>, k: &str, v: f64) {
    *d.entry(k.to_string()).or_insert(0.0) += v;
}

fn sub<'a>(d: &'a mut Reihen, k: &str) -> &'a mut HashMap<String, f64> {
    d.entry(k.to_string()).or_default()
}

pub fn metrik_schluessel() -> Vec<&'static str> {
    METRIK_NAMEN.iter().map(|m| m.0).collect()
}

pub fn runde0(v: f64) -> V {
    util::zahl(v.round_ties_even())
}

pub fn tag(d: &NaiveDate) -> String {
    util::tag_text(d)
}

fn mitternacht(d: &NaiveDate) -> V {
    V::String(format!("{} 00:00:00", d.format("%Y-%m-%d")))
}

// ---------------------------- Zeitraum und Filter ----------------------------
pub fn parse_tag(t: &str) -> Option<NaiveDate> {
    NaiveDate::parse_from_str(t.trim(), "%Y-%m-%d").ok()
}

pub fn get_zeitraum(qs: &Qs) -> Zeitraum {
    let heute = util::heute();
    let mut std = einst::get_int("allgemein.standard_tage", 30);
    if std < 1 {
        std = 30;
    }
    let mut von = parse_tag(&qs.s("von"));
    let mut bis = parse_tag(&qs.s("bis"));
    if bis.is_none() {
        bis = Some(heute);
    }
    if von.is_none() {
        von = Some(bis.unwrap() - Duration::days(std - 1));
    }
    let (mut v, mut b) = (von.unwrap(), bis.unwrap());
    if v > b {
        std::mem::swap(&mut v, &mut b);
    }
    if b > heute {
        b = heute;
    }
    if v > b {
        v = b;
    }
    if (b - v).num_days() > 800 {
        v = b - Duration::days(800);
    }
    let tage = (b - v).num_days() + 1;
    let raster = if tage > 400 {
        "monat"
    } else if tage > 92 {
        "woche"
    } else {
        "tag"
    };
    Zeitraum {
        von: v,
        bis: b,
        bis_exkl: b + Duration::days(1),
        tage,
        raster: raster.into(),
    }
}

pub fn zeitraum_json(z: &Zeitraum) -> V {
    json!({"von": tag(&z.von), "bis": tag(&z.bis), "tage": z.tage, "raster": z.raster})
}

/// Geraete- und Standortfilter aus dem Query-String. None = alle Geraete, sonst die IDs (nie leer).
/// Der Standortfilter enthaelt die Standortnummer (oder __leer__ fuer Geraete ohne Standort).
pub fn filter_ids(qs: &Qs) -> R<Option<Vec<i64>>> {
    let geraet = qs.s("geraet");
    let standort = qs.s("standort");
    // Ohne Filter: alle Geraete. Bei einer auf Standorte beschraenkten Sicht stattdessen die freigegebenen Geraete.
    if geraet.is_empty() && standort.is_empty() && !zugriff::beschraenkt() {
        return Ok(None);
    }
    let mut ids = Vec::new();
    for g in geraete_basis()? {
        if !geraet.is_empty() && g.id.to_string() != geraet {
            continue;
        }
        if !standort.is_empty() {
            if standort == "__leer__" {
                if !g.standort_nr.is_empty() {
                    continue;
                }
            } else if g.standort_nr != standort {
                continue;
            }
        }
        ids.push(g.id);
    }
    if ids.is_empty() {
        ids.push(-1);
    }
    Ok(Some(ids))
}

pub fn in_filter(ids: &Option<Vec<i64>>, geraet_id: i64) -> bool {
    match ids {
        None => true,
        Some(l) => l.contains(&geraet_id),
    }
}

// ---------------------------- Geraete ----------------------------
/// Geraete, die die laufende Anfrage sehen darf: alle, oder bei einer beschraenkten Sicht nur die der freigegebenen Standorte
/// (Geraete ohne Standort gehoeren dann nicht dazu). Ist die Sicht zusaetzlich auf bestimmte Geraete eingegrenzt (Bericht nur
/// fuer ausgewaehlte Drucker), bleiben nur diese Geraete uebrig.
pub fn geraete_basis() -> R<Vec<GeraetBasis>> {
    let alle = geraete_basis_alle()?;
    if !zugriff::beschraenkt() {
        return Ok(alle);
    }
    let z = anmeldung::req_zugriff().unwrap_or_default();
    Ok(alle
        .into_iter()
        .filter(|g| {
            if !z.alle && !(!g.standort_nr.is_empty() && z.standorte.contains(&g.standort_nr)) {
                return false;
            }
            if let Some(ge) = &z.geraete {
                if !ge.contains(&g.id) {
                    return false;
                }
            }
            true
        })
        .collect())
}

/// Abfrage der Geraete; mit den Spalten der Erreichbarkeit, wenn es sie gibt (erreichbar::spalten_einrichten)
fn sql_geraete() -> String {
    let (spalten, innen) = if erreichbar::spalten_da() {
        (
            ", zq.ping_ok, zq.ping_ms, zq.ping_zeit, zq.snmp_ok, zq.unerreichbar_seit",
            ", MAX(ping_ok) AS ping_ok, MIN(ping_ms) AS ping_ms, MAX(ping_zeit) AS ping_zeit, MAX(snmp_ok) AS snmp_ok, MIN(unerreichbar_seit) AS unerreichbar_seit",
        )
    } else {
        ("", "")
    };
    format!("SELECT g.geraet_id, g.hersteller, g.seriennummer, g.modell, g.name, g.produkt, g.standort, g.base_url, a.abfragezeitpunkt, a.abfrage_id, a.fehler_anzahl, zq.standort_nr, zq.raum, sc.name, zq.bezeichnung, zq.modell{} FROM geraet g LEFT JOIN abfrage a ON a.abfrage_id = (SELECT x.abfrage_id FROM abfrage x WHERE x.geraet_id = g.geraet_id ORDER BY x.abfragezeitpunkt DESC LIMIT 1) LEFT JOIN (SELECT geraet_id, MIN(standort_nr) AS standort_nr, MIN(raum) AS raum, MIN(NULLIF(bezeichnung, '')) AS bezeichnung, MIN(NULLIF(modell, '')) AS modell{} FROM stat_geraet_quelle WHERE geraet_id IS NOT NULL GROUP BY geraet_id) zq ON zq.geraet_id = g.geraet_id LEFT JOIN stat_standort sc ON sc.standort_nr = zq.standort_nr ORDER BY g.name, g.seriennummer", spalten, innen)
}

/// Alle Geraete mit dem Stand der letzten Abfrage (30 s zwischengespeichert), ohne Ruecksicht auf die Sicht des Benutzers.
/// Nur fuer Zwischenspeicher, die fuer alle Benutzer gelten; Ausgaben gehen immer ueber geraete_basis.
pub fn geraete_basis_alle() -> R<Vec<GeraetBasis>> {
    cache::get_r("geraete_basis", 30, || {
        let rows = db::rows0(&sql_geraete())?;
        // Freigabename des zugeordneten Druckers auf dem Windows-Druckserver je Geraet. Nur vorhandene,
        // freigegebene Drucker; bei mehreren der alphabetisch erste. Fehlt die Tabelle, bleibt es beim bisherigen Namen.
        let mut freigaben: HashMap<String, String> = HashMap::new();
        if let Ok(fr) = db::rows0("SELECT q.geraet_id, MIN(w.freigabe) FROM stat_druckwarteschlange w JOIN stat_geraet_quelle q ON q.quelle_id = w.quelle_id WHERE q.geraet_id IS NOT NULL AND w.vorhanden = 1 AND w.freigabe IS NOT NULL AND w.freigabe <> '' GROUP BY q.geraet_id") {
            for r in fr {
                freigaben.insert(util::l(&r[0]).to_string(), util::s(&r[1]).trim().to_string());
            }
        }
        let mut liste = Vec::new();
        for r in rows {
            let name = util::s(&r[4]);
            let mut modell = util::s(&r[3]);
            let ser = util::s(&r[2]);
            let base_url = util::s(&r[7]);
            let mut ip = String::new();
            if let Some(m) = util::rx("//([^:/]+)").captures(&base_url) {
                ip = m[1].to_string();
            }
            // Adresse der Weboberflaeche: eine gespeicherte http-Adresse (aelterer Stand, noch mit Port), sonst http://Adresse/
            let mut url = String::new();
            if let Some(m) =
                util::rx("^(https?)://([A-Za-z0-9._-]+)(:[0-9]{1,5})?").captures(&base_url)
            {
                url = format!(
                    "{}://{}{}/",
                    m[1].to_lowercase(),
                    &m[2],
                    m.get(3).map(|x| x.as_str()).unwrap_or("")
                );
            } else if util::is_match(&ip, "^[A-Za-z0-9._-]+$") {
                url = format!("http://{}/", ip);
            }
            // Geraetename, in dieser Reihenfolge: der unter Einstellungen > Geraete verwalten eingetragene Name, sonst der
            // Freigabename des zugeordneten Druckers auf dem Windows-Druckserver, sonst der Name, den das Geraet meldet
            let mut anzeige = name.clone();
            if anzeige.is_empty() {
                anzeige = modell.clone();
            }
            if anzeige.is_empty() {
                anzeige = ser.clone();
            }
            if anzeige.is_empty() {
                anzeige = ip.clone();
            }
            let name_gemeldet = anzeige.clone();
            let name_freigabe = freigaben
                .get(&util::l(&r[0]).to_string())
                .cloned()
                .unwrap_or_default();
            if !name_freigabe.is_empty() {
                anzeige = name_freigabe.clone();
            }
            let name_eigen = util::s(&r[14]);
            if !name_eigen.is_empty() {
                anzeige = name_eigen;
            }
            // Modell: ein eingetragenes Modell hat Vorrang vor dem erfassten
            let modell_erfasst = modell.clone();
            let modell_eigen = util::s(&r[15]);
            if !modell_eigen.is_empty() {
                modell = modell_eigen;
            }
            let zuletzt = util::zeit(&r[8]);
            let aid = if r[9].is_null() {
                None
            } else {
                Some(util::l(&r[9]))
            };
            let fa = util::l(&r[10]);
            // Standort aus der Standortliste (Anker Standortnummer). Der Ort, den das Geraet selbst meldet, wird nicht benutzt.
            let st_nr = util::s(&r[11]);
            let mut st_name = String::new();
            if !st_nr.is_empty() {
                st_name = util::s(&r[13]);
                if st_name.is_empty() {
                    st_name = st_nr.clone();
                }
            }
            let raum = util::s(&r[12]);
            // Spalten der Erreichbarkeit (16 bis 20), nur wenn sie abgefragt wurden
            let ping = r.len() > 20;
            let ja_nein = |v: &V| -> Option<bool> {
                if v.is_null() {
                    None
                } else {
                    Some(util::l(v) != 0)
                }
            };
            liste.push(GeraetBasis {
                id: util::l(&r[0]),
                hersteller: util::s(&r[1]),
                seriennummer: ser,
                modell,
                modell_erfasst,
                name: anzeige.clone(),
                name_gemeldet,
                name_freigabe,
                standort: st_name.clone(),
                standort_nr: st_nr,
                raum: raum.clone(),
                standort_geraet: util::s(&r[6]),
                ip,
                url,
                ort: ort_text(&st_name, &raum),
                anzeige: geraet_anzeige(&anzeige, &st_name, &raum),
                zuletzt,
                abfrage_id: aid,
                fehler_anzahl: fa,
                ping_ok: if ping { ja_nein(&r[16]) } else { None },
                ping_ms: if ping && !r[17].is_null() {
                    Some(util::l(&r[17]))
                } else {
                    None
                },
                ping_zeit: if ping { util::zeit(&r[18]) } else { None },
                snmp_ok: if ping { ja_nein(&r[19]) } else { None },
                unerreichbar_seit: if ping { util::zeit(&r[20]) } else { None },
            });
        }
        Ok(liste)
    })
}

/// Standort und Raum als ein Text, z. B. fuer Berichte: "Standortname, Raum 204"
pub fn ort_text(standort: &str, raum: &str) -> String {
    let mut t = standort.to_string();
    if !raum.is_empty() {
        if !t.is_empty() {
            t = format!("{}, Raum {}", t, raum);
        } else {
            t = format!("Raum {}", raum);
        }
    }
    t
}

/// Geraetename mit Standort und Raum in einem Text: "Sekretariat (Musterstandort, Raum 204)"
pub fn geraet_anzeige(name: &str, standort: &str, raum: &str) -> String {
    let ort = ort_text(standort, raum);
    if !ort.is_empty() {
        format!("{} ({})", name, ort)
    } else {
        name.to_string()
    }
}

/// ok | fehler | keine_daten | offline | inaktiv
/// "offline" (Nicht erreichbar): seit mehr als der eingestellten Zeit keine Daten, und Ping und SNMP antworten auch nicht
/// (oder es gibt keine aktuelle Pruefung). "keine_daten": seit der Zeit keine Daten, das Geraet antwortet aber; das Problem
/// liegt dann bei der Abfrage (Community, Freigabe, Profil), nicht im Netz.
pub fn geraet_status(g: &GeraetBasis) -> &'static str {
    let z = match g.zuletzt {
        Some(z) => z,
        None => return "inaktiv",
    };
    let min = (util::jetzt() - z).num_seconds() as f64 / 60.0;
    let inaktiv = (einst::get_int("allgemein.inaktiv_tage", 14) * 1440) as f64;
    if min > inaktiv {
        return "inaktiv";
    }
    if min > einst::get_int("allgemein.offline_minuten", 30) as f64 {
        if g.pruefung_aktuell() && g.erreichbar() == Some(true) {
            return "keine_daten";
        }
        return "offline";
    }
    if g.fehler_anzahl > 0 {
        return "fehler";
    }
    "ok"
}

/// Ergebnis der Erreichbarkeitspruefung fuer die Oberflaeche; null, wenn es noch keine gibt
pub fn erreichbarkeit_json(g: &GeraetBasis) -> V {
    let b = |x: Option<bool>| x.map(V::from).unwrap_or(V::Null);
    if g.ping_zeit.is_none() && g.ping_ok.is_none() && g.snmp_ok.is_none() {
        return V::Null;
    }
    json!({
        "erreichbar": b(g.erreichbar()),
        "pingOk": b(g.ping_ok),
        "pingMs": g.ping_ms,
        "snmpOk": b(g.snmp_ok),
        "geprueft": g.ping_zeit.map(|z| util::iso_zeit(&z)),
        "aktuell": g.pruefung_aktuell(),
        "unerreichbarSeit": g.unerreichbar_seit.map(|z| util::iso_zeit(&z)),
        "text": g.pruefung_text()
    })
}

pub fn geraet_kurz(g: &GeraetBasis) -> V {
    json!({
        "id": g.id,
        "name": g.name,
        "nameGemeldet": g.name_gemeldet,
        "nameFreigabe": g.name_freigabe,
        "anzeige": g.anzeige,
        "hersteller": g.hersteller,
        "modell": g.modell,
        "modellErfasst": g.modell_erfasst,
        "seriennummer": g.seriennummer,
        "standort": g.standort,
        "standortNr": g.standort_nr,
        "raum": g.raum,
        "ort": g.ort,
        "ip": g.ip,
        "url": g.url,
        "zuletzt": g.zuletzt.map(|z| util::iso_zeit(&z)),
        "status": geraet_status(g),
        "fehlerAnzahl": g.fehler_anzahl,
        "erreichbarkeit": erreichbarkeit_json(g)
    })
}

pub fn find_geraet(id: i64) -> R<Option<GeraetBasis>> {
    Ok(geraete_basis()?.into_iter().find(|g| g.id == id))
}

/// Letzte Abfrage je Geraet (als Geraeteeintraege der Basisliste), optional gefiltert. Liest alle Geraete, weil die Ergebnisse
/// in gemeinsamen Zwischenspeichern landen (Toner, Papier, Fehler, Zaehler); die Ausgabe filtert dort geraete_basis.
pub fn aktuelle_abfragen(ids: &Option<Vec<i64>>) -> R<Vec<GeraetBasis>> {
    Ok(geraete_basis_alle()?
        .into_iter()
        .filter(|g| g.abfrage_id.is_some() && in_filter(ids, g.id))
        .collect())
}

pub fn abfrage_id_liste(ids: &Option<Vec<i64>>) -> R<String> {
    Ok(util::id_liste(
        aktuelle_abfragen(ids)?.iter().filter_map(|g| g.abfrage_id),
    ))
}

// ---------------------------- Aktuelle Werte (letzte Abfrage je Geraet) ----------------------------
fn null_int(v: &V) -> Option<i64> {
    if v.is_null() {
        None
    } else {
        Some(util::l(v))
    }
}

/// Verbrauchsmaterial: Geraete-ID (Text) -> Liste
pub fn toner_aktuell() -> R<HashMap<String, Vec<MatEintrag>>> {
    cache::get_r("toner_aktuell", 30, || {
        let mut h: HashMap<String, Vec<MatEintrag>> = HashMap::new();
        let liste = abfrage_id_liste(&None)?;
        if liste != "-1" {
            let rows = db::rows0(&format!("SELECT v.geraet_id, v.art, v.farbe, v.prozent_rest FROM verbrauchsmaterial v WHERE v.abfrage_id IN ({}) ORDER BY v.geraet_id, v.pos", liste))?;
            for r in rows {
                h.entry(util::l(&r[0]).to_string())
                    .or_default()
                    .push(MatEintrag {
                        art: util::s(&r[1]),
                        farbe: util::s(&r[2]),
                        prozent: null_int(&r[3]),
                    });
            }
        }
        Ok(h)
    })
}

/// Verbrauchsmaterial je Geraet zu einem Zeitpunkt: letzte Abfrage vor dem Zeitpunkt (hoechstens 45 Tage davor).
/// Geraete ohne Abfrage in diesem Fenster fehlen.
pub fn material_stand(zeitpunkt: NaiveDateTime) -> R<HashMap<String, Vec<MatEintrag>>> {
    let ttl = einst::get_int("allgemein.cache_sekunden", 120);
    cache::get_r(
        &format!("matstand|{}", zeitpunkt.format("%Y%m%d%H%M%S")),
        ttl,
        || {
            const SQL: &str = "SELECT v.geraet_id, v.art, v.farbe, v.prozent_rest FROM (SELECT MAX(a.abfrage_id) AS aid FROM abfrage a WHERE a.abfragezeitpunkt >= @lb AND a.abfragezeitpunkt < @t GROUP BY a.geraet_id) m JOIN verbrauchsmaterial v ON v.abfrage_id = m.aid ORDER BY v.geraet_id, v.pos";
            let rows = db::rows(
                SQL,
                &prm! {"t" => util::iso_zeit(&zeitpunkt), "lb" => util::iso_zeit(&(zeitpunkt - Duration::days(45)))},
            )?;
            let mut h: HashMap<String, Vec<MatEintrag>> = HashMap::new();
            for r in rows {
                h.entry(util::l(&r[0]).to_string())
                    .or_default()
                    .push(MatEintrag {
                        art: util::s(&r[1]),
                        farbe: util::s(&r[2]),
                        prozent: null_int(&r[3]),
                    });
            }
            Ok(h)
        },
    )
}

/// Kleinster bekannter Tonerstand eines Geraets oder None
pub fn toner_min(eintraege: Option<&Vec<MatEintrag>>) -> Option<i64> {
    let mut min: Option<i64> = None;
    for e in eintraege? {
        if !e.art.eq_ignore_ascii_case("Toner") {
            continue;
        }
        match e.prozent {
            Some(p) if p >= 0 && min.map(|m| p < m).unwrap_or(true) => {
                min = Some(p);
            }
            _ => {}
        }
    }
    min
}

/// Papier: Geraete-ID (Text) -> Liste
pub fn papier_aktuell() -> R<HashMap<String, Vec<PapierEintrag>>> {
    cache::get_r("papier_aktuell", 30, || {
        let mut h: HashMap<String, Vec<PapierEintrag>> = HashMap::new();
        let zuordnung: HashMap<String, String> = aktuelle_abfragen(&None)?
            .iter()
            .map(|g| (g.abfrage_id.unwrap().to_string(), g.id.to_string()))
            .collect();
        let liste = abfrage_id_liste(&None)?;
        if liste != "-1" {
            let rows = db::rows0(&format!("SELECT p.abfrage_id, p.quelle, p.papierformat, p.papiertyp, p.stufe, p.fuellstand, p.fuellstatus FROM papier p WHERE p.abfrage_id IN ({}) ORDER BY p.abfrage_id, p.pos", liste))?;
            for r in rows {
                let gk = match zuordnung.get(&util::l(&r[0]).to_string()) {
                    Some(g) if !g.is_empty() => g.clone(),
                    _ => continue,
                };
                h.entry(gk).or_default().push(PapierEintrag {
                    quelle: util::s(&r[1]),
                    format: util::s(&r[2]),
                    typ: util::s(&r[3]),
                    stufe: null_int(&r[4]),
                    fuellstand: util::s(&r[5]),
                    status: util::s(&r[6]),
                });
            }
        }
        Ok(h)
    })
}

/// Aktuelle Fehler: Geraete-ID (Text) -> Liste
pub fn fehler_aktuell() -> R<HashMap<String, Vec<FehlerEintrag>>> {
    cache::get_r("fehler_aktuell", 30, || {
        let mut h: HashMap<String, Vec<FehlerEintrag>> = HashMap::new();
        let mut zuordnung: HashMap<String, String> = HashMap::new();
        let mut teile: Vec<i64> = Vec::new();
        for g in aktuelle_abfragen(&None)? {
            if g.fehler_anzahl > 0 {
                zuordnung.insert(g.abfrage_id.unwrap().to_string(), g.id.to_string());
                teile.push(g.abfrage_id.unwrap());
            }
        }
        if !teile.is_empty() {
            let rows = db::rows0(&format!("SELECT f.abfrage_id, f.fehlercode, f.meldung, f.detail FROM fehler f WHERE f.abfrage_id IN ({}) ORDER BY f.abfrage_id", util::id_liste(teile)))?;
            for r in rows {
                let gk = match zuordnung.get(&util::l(&r[0]).to_string()) {
                    Some(g) if !g.is_empty() => g.clone(),
                    _ => continue,
                };
                h.entry(gk).or_default().push(FehlerEintrag {
                    code: util::s(&r[1]),
                    meldung: util::s(&r[2]),
                    detail: util::s(&r[3]),
                });
            }
        }
        Ok(h)
    })
}

/// Aktuelle Zaehlerstaende je Geraet und Kennzahl: Geraete-ID (Text) -> (Kennzahl -> Wert)
pub fn zaehler_aktuell() -> R<Reihen> {
    cache::get_r("zaehler_aktuell", 30, || {
        let mut h: Reihen = HashMap::new();
        let liste = abfrage_id_liste(&None)?;
        if liste != "-1" {
            let rows = db::rows0(&format!("SELECT z.geraet_id, m.metrik, SUM(z.anzahl) FROM zaehler z JOIN stat_zaehler_metrik m ON m.zaehlertyp_id = z.zaehlertyp_id WHERE z.abfrage_id IN ({}) GROUP BY z.geraet_id, m.metrik", liste))?;
            for r in rows {
                sub(&mut h, &util::l(&r[0]).to_string()).insert(util::s(&r[1]), util::d(&r[2]));
            }
        }
        Ok(h)
    })
}

// ---------------------------- Verbrauch (Zaehler) ----------------------------
/// SQL fuer die Stuetzpunkte: je Geraet und Zeitabschnitt die letzte Abfrage im Zeitraum (Schluessel = Tag, Montag der Woche
/// oder Monatserster), dazu '0000-00-00' = letzte Abfrage vor dem Zeitraum (Wochenfrist) und '0000-00-01' = erste Abfrage im
/// Zeitraum. Parameter im SQL: @von, @bis, @lb (Beginn der Rueckschau).
pub fn stuetzpunkt_sql(raster: &str, ids: &Option<Vec<i64>>) -> String {
    let key_expr = match raster {
        "woche" => "to_char(date_trunc('week', a.abfragezeitpunkt), 'YYYY-MM-DD')",
        "monat" => "to_char(date_trunc('month', a.abfragezeitpunkt), 'YYYY-MM-DD')",
        _ => "to_char(a.abfragezeitpunkt, 'YYYY-MM-DD')",
    };
    let flt = match ids {
        Some(l) => format!(
            " AND a.geraet_id IN ({})",
            util::id_liste(l.iter().copied())
        ),
        None => String::new(),
    };
    let s1 = format!("SELECT a.geraet_id AS geraet_id, {} AS k, MAX(a.abfrage_id) AS aid FROM abfrage a WHERE a.abfragezeitpunkt >= @von AND a.abfragezeitpunkt < @bis{} GROUP BY a.geraet_id, k", key_expr, flt);
    let s2 = format!("SELECT a.geraet_id, '0000-00-00', MAX(a.abfrage_id) FROM abfrage a WHERE a.abfragezeitpunkt >= @lb AND a.abfragezeitpunkt < @von{} GROUP BY a.geraet_id", flt);
    let s3 = format!("SELECT a.geraet_id, '0000-00-01', MIN(a.abfrage_id) FROM abfrage a WHERE a.abfragezeitpunkt >= @von AND a.abfragezeitpunkt < @bis{} GROUP BY a.geraet_id", flt);
    format!("{} UNION ALL {} UNION ALL {}", s1, s2, s3)
}

fn montag(d: NaiveDate) -> NaiveDate {
    d - Duration::days(d.weekday().num_days_from_monday() as i64)
}

/// Kleinster Schluessel, der im Zeitraum zaehlt (Tag, Montag der Woche, Monatserster)
pub fn min_schluessel(von: NaiveDate, raster: &str) -> String {
    match raster {
        "woche" => tag(&montag(von)),
        "monat" => format!("{}-01", von.format("%Y-%m")),
        _ => tag(&von),
    }
}

/// Verbrauch je Tag, Kennzahl und Geraet
pub fn get_verbrauch(von: NaiveDate, bis_exkl: NaiveDate, ids: &Option<Vec<i64>>) -> R<Verbrauch> {
    let id_key = match ids {
        Some(l) => util::id_liste(l.iter().copied()),
        None => "alle".into(),
    };
    let cache_key = format!("verbrauch|{}|{}|{}", tag(&von), tag(&bis_exkl), id_key);
    let ttl = einst::get_int("allgemein.cache_sekunden", 120);
    cache::get_r(&cache_key, ttl, || {
        let punkte = stuetzpunkt_sql("tag", ids);
        let sql = format!("SELECT d.geraet_id, d.k, m.metrik, SUM(z.anzahl) AS wert FROM ({}) d JOIN zaehler z ON z.abfrage_id = d.aid JOIN stat_zaehler_metrik m ON m.zaehlertyp_id = z.zaehlertyp_id GROUP BY d.geraet_id, d.k, m.metrik ORDER BY d.geraet_id, m.metrik, d.k", punkte);
        let rows = db::rows(
            &sql,
            &prm! {"von" => mitternacht(&von), "bis" => mitternacht(&bis_exkl), "lb" => mitternacht(&(von - Duration::days(7)))},
        )?;
        let min_key = tag(&von);
        let mut v = Verbrauch::default();
        let mut pg: Option<i64> = None;
        let mut pm: Option<String> = None;
        let mut pw: Option<f64> = None;
        let mut hat_prev = false;
        for r in &rows {
            let g = util::l(&r[0]);
            let k = util::s(&r[1]);
            let m = util::s(&r[2]);
            let w = util::d(&r[3]);
            if pg != Some(g)
                || pm
                    .as_deref()
                    .map(|x| !x.eq_ignore_ascii_case(&m))
                    .unwrap_or(true)
            {
                pg = Some(g);
                pm = Some(m.clone());
                pw = None;
                hat_prev = false;
            }
            if k == "0000-00-00" {
                hat_prev = true;
                pw = Some(w);
                continue;
            }
            if k == "0000-00-01" {
                if !hat_prev {
                    pw = Some(w);
                }
                continue;
            }
            if let Some(prev) = pw {
                let mut d = w - prev;
                if d < 0.0 {
                    d = 0.0;
                }
                if k.as_str() >= min_key.as_str() && d > 0.0 {
                    add_to(sub(&mut v.pro_tag, &m), &k, d);
                    let gk = g.to_string();
                    add_to(sub(&mut v.pro_geraet, &gk), &m, d);
                    let gt = v.pro_geraet_tag.entry(gk).or_default();
                    add_to(sub(gt, &m), &k, d);
                }
            }
            pw = Some(w);
        }
        // Kennzahlen ohne Verbrauch trotzdem fuehren (0), damit Reihen vollstaendig sind
        for r in &rows {
            let m = util::s(&r[2]);
            sub(&mut v.pro_tag, &m);
            let pgd = sub(&mut v.pro_geraet, &util::l(&r[0]).to_string());
            pgd.entry(m).or_insert(0.0);
        }
        Ok(v)
    })
}

/// Kennzahl -> Summe ueber alle Tage
pub fn metrik_summen_aus_tagen(pro_tag: &Reihen) -> HashMap<String, f64> {
    pro_tag
        .iter()
        .map(|(k, v)| (k.clone(), v.values().sum()))
        .collect()
}

/// Kennzahl -> Wert in feste Reihenfolge bringen, runden, Gesamt aus Farbe + SW ergaenzen
pub fn metrik_summen(h: &HashMap<String, f64>) -> V {
    let mut o: Vec<(String, f64)> = Vec::new();
    for m in metrik_schluessel() {
        if let Some(v) = h.get(m) {
            o.push((m.to_string(), v.round_ties_even()));
        }
    }
    let wert = |o: &Vec<(String, f64)>, k: &str| o.iter().find(|x| x.0 == k).map(|x| x.1);
    if wert(&o, "gesamt").is_none() && (wert(&o, "farbe").is_some() || wert(&o, "sw").is_some()) {
        let g = wert(&o, "farbe").unwrap_or(0.0) + wert(&o, "sw").unwrap_or(0.0);
        o.insert(0, ("gesamt".into(), g));
    }
    let mut m = Map::new();
    for (k, v) in o {
        m.insert(k, util::zahl(v));
    }
    V::Object(m)
}

pub fn buckets(von: NaiveDate, bis: NaiveDate, raster: &str) -> Vec<Bucket> {
    let mut liste: Vec<Bucket> = Vec::new();
    let mut idx: HashMap<String, usize> = HashMap::new();
    let mut d = von;
    while d <= bis {
        let t = tag(&d);
        let key = match raster {
            "woche" => tag(&montag(d)),
            "monat" => format!("{}-01", d.format("%Y-%m")),
            _ => t.clone(),
        };
        let i = *idx.entry(key.clone()).or_insert_with(|| {
            liste.push(Bucket {
                schluessel: key.clone(),
                tage: Vec::new(),
            });
            liste.len() - 1
        });
        liste[i].tage.push(t);
        d += Duration::days(1);
    }
    liste
}

/// Zeitreihe je Kennzahl in Zeitabschnitten (Tag, Woche, Monat)
pub fn new_reihe(verbrauch: &Verbrauch, von: NaiveDate, bis: NaiveDate, raster: &str) -> V {
    let bs = buckets(von, bis, raster);
    let schl: Vec<V> = bs.iter().map(|b| V::String(b.schluessel.clone())).collect();
    let mut serien: Vec<(String, Vec<f64>)> = Vec::new();
    for m in metrik_schluessel() {
        let tage = match verbrauch.pro_tag.get(m) {
            Some(t) => t,
            None => continue,
        };
        let vals: Vec<f64> = bs
            .iter()
            .map(|b| {
                b.tage
                    .iter()
                    .map(|t| get(Some(tage), t))
                    .sum::<f64>()
                    .round_ties_even()
            })
            .collect();
        serien.push((m.to_string(), vals));
    }
    let hat = |s: &Vec<(String, Vec<f64>)>, k: &str| s.iter().position(|x| x.0 == k);
    if hat(&serien, "gesamt").is_none()
        && (hat(&serien, "farbe").is_some() || hat(&serien, "sw").is_some())
    {
        let mut vals = vec![0.0; schl.len()];
        for k in ["farbe", "sw"] {
            if let Some(p) = hat(&serien, k) {
                for (i, v) in serien[p].1.iter().enumerate() {
                    vals[i] += v;
                }
            }
        }
        serien.insert(0, ("gesamt".into(), vals));
    }
    let mut so = Map::new();
    for (k, v) in serien {
        so.insert(k, V::Array(v.into_iter().map(util::zahl).collect()));
    }
    json!({"schluessel": schl, "serien": so})
}

/// Seiten gesamt eines Tages (Gesamt, sonst Farbe + SW)
pub fn tages_gesamt(v: &Verbrauch, t: &str) -> f64 {
    let pt = &v.pro_tag;
    if let Some(g) = pt.get("gesamt") {
        return get(Some(g), t);
    }
    get(pt.get("farbe"), t) + get(pt.get("sw"), t)
}

/// Durchschnitt je Wochentag (Mo..So) ueber die Tage des Zeitraums
pub fn wochentage(v: &Verbrauch, von: NaiveDate, bis: NaiveDate) -> V {
    let namen = ["So", "Mo", "Di", "Mi", "Do", "Fr", "Sa"];
    let mut summe = [0.0f64; 7];
    let mut anzahl = [0i32; 7];
    let mut d = von;
    while d <= bis {
        let w = d.weekday().num_days_from_sunday() as usize;
        summe[w] += tages_gesamt(v, &tag(&d));
        anzahl[w] += 1;
        d += Duration::days(1);
    }
    let mut liste = Vec::new();
    for w in [1usize, 2, 3, 4, 5, 6, 0] {
        let schnitt = if anzahl[w] > 0 {
            (summe[w] / anzahl[w] as f64).round_ties_even()
        } else {
            0.0
        };
        liste.push(json!({"name": namen[w], "wert": util::zahl(schnitt)}));
    }
    V::Array(liste)
}

// ---------------------------- Handlungsbedarf ----------------------------
fn kopf(g: &GeraetBasis) -> Map<String, V> {
    let mut m = Map::new();
    m.insert("geraetId".into(), json!(g.id));
    m.insert("geraet".into(), json!(g.name));
    m.insert("standort".into(), json!(g.standort));
    m.insert("standortNr".into(), json!(g.standort_nr));
    m.insert("raum".into(), json!(g.raum));
    m
}

pub fn handlungsbedarf(ids: &Option<Vec<i64>>) -> R<Vec<V>> {
    let mut krit: Vec<V> = Vec::new();
    let mut warn: Vec<V> = Vec::new();
    let t_warn = einst::get_int("allgemein.toner_warn", 20);
    let t_krit = einst::get_int("allgemein.toner_kritisch", 10);
    let toner = toner_aktuell()?;
    let papier = papier_aktuell()?;
    let fehler = fehler_aktuell()?;
    for g in geraete_basis()? {
        if !in_filter(ids, g.id) {
            continue;
        }
        let st = geraet_status(&g);
        if st == "inaktiv" {
            continue;
        }
        let gk = g.id.to_string();
        if st == "offline" || st == "keine_daten" {
            let mut e = kopf(&g);
            e.insert("stufe".into(), "kritisch".into());
            e.insert("typ".into(), st.into());
            let seit = g
                .zuletzt
                .map(|z| z.format("%d.%m.%Y %H:%M").to_string())
                .unwrap_or_default();
            let mut text = format!("Keine Daten seit {}", seit);
            // Was die Pruefung ergab: Ping/SNMP antworten (Abfrage scheitert) oder nicht (Netz, Strom, Geraet aus)
            let pt = if g.pruefung_aktuell() {
                g.pruefung_text()
            } else {
                String::new()
            };
            if !pt.is_empty() {
                text = format!("{} ({})", text, pt);
            }
            e.insert("text".into(), text.into());
            krit.push(V::Object(e));
            continue;
        }
        if let Some(fl) = fehler.get(&gk) {
            for f in fl {
                let mut e = kopf(&g);
                e.insert("stufe".into(), "kritisch".into());
                e.insert("typ".into(), "fehler".into());
                let t = if f.meldung.is_empty() {
                    format!("Fehlercode {}", f.code)
                } else {
                    f.meldung.clone()
                };
                e.insert("text".into(), t.into());
                krit.push(V::Object(e));
            }
        }
        if let Some(tl) = toner.get(&gk) {
            for t in tl {
                let p = match t.prozent {
                    Some(p) if t.art.eq_ignore_ascii_case("Toner") && p >= 0 => p,
                    _ => continue,
                };
                if p <= t_warn {
                    let mut e = kopf(&g);
                    e.insert("typ".into(), "toner".into());
                    let kritisch = p <= t_krit;
                    e.insert(
                        "stufe".into(),
                        if kritisch { "kritisch" } else { "warnung" }.into(),
                    );
                    e.insert(
                        "text".into(),
                        format!("Toner {} {} %", t.farbe, p)
                            .replace("  ", " ")
                            .into(),
                    );
                    if kritisch {
                        krit.push(V::Object(e));
                    } else {
                        warn.push(V::Object(e));
                    }
                }
            }
        }
        if let Some(pl) = papier.get(&gk) {
            for p in pl {
                if util::is_match(&p.status, "leer|empty") {
                    let mut e = kopf(&g);
                    e.insert("stufe".into(), "warnung".into());
                    e.insert("typ".into(), "papier".into());
                    e.insert(
                        "text".into(),
                        format!("Papier leer: {} {}", p.quelle, p.format).into(),
                    );
                    warn.push(V::Object(e));
                }
            }
        }
    }
    let mut alle = krit;
    alle.extend(warn);
    alle.truncate(60);
    Ok(alle)
}

// ---------------------------- Druckweg: ueber den Druckserver oder direkt am Geraet ----------------------------
// Der Zaehler eines Geraets zaehlt alles, was das Geraet ausgibt: Drucke ueber den Windows-Druckserver, Kopien und Drucke,
// die am Druckserver vorbei laufen (USB-Stick, Direktdruck vom Rechner, Faxausdruck, Berichte des Geraets). Der Druckserver
// kennt nur seine eigenen Auftraege (stat_druckjob). Die Aufteilung je Geraet und Tag:
//   ueber den Druckserver = Seiten der Druckauftraege ueber die zugeordneten Drucker, hoechstens der Zaehlerstand des Tages
//   direkt am Geraet      = Zaehlerstand des Tages abzueglich dieser Seiten
//   ohne Aufteilung       = Seiten an Tagen vor dem ersten gespeicherten Druckauftrag
// Meldet der Druckserver an einem Tag mehr Seiten, als der Zaehler zeigt, zaehlt der Rest am Folgetag mit. Was auch dann
// nicht am Zaehler ankommt, verfaellt und wird als "verfallen" ausgewiesen.
pub fn get_druckweg_quellen(von: NaiveDate, bis_exkl: NaiveDate) -> DruckwegQuellen {
    let cache_key = format!("druckweg|{}|{}", tag(&von), tag(&bis_exkl));
    let ttl = einst::get_int("allgemein.cache_sekunden", 120);
    cache::get(&cache_key, ttl, || {
        let mut erg = DruckwegQuellen {
            ok: true,
            ..Default::default()
        };
        let res: R<()> = (|| {
            let ab = db::scalar("SELECT MIN(zeit) FROM stat_druckjob", &prm!())?;
            if let Some(z) = util::zeit(&ab) {
                erg.ab = Some(z.date());
            }
            for r in db::rows0("SELECT DISTINCT q.geraet_id FROM stat_druckwarteschlange w JOIN stat_geraet_quelle q ON q.quelle_id = w.quelle_id WHERE q.geraet_id IS NOT NULL")? {
                erg.mit.insert(util::l(&r[0]).to_string());
            }
            if erg.ab.is_some() {
                let p = prm! {"von" => mitternacht(&von), "bis" => mitternacht(&bis_exkl)};
                for r in db::rows("SELECT q.geraet_id, to_char(j.zeit, 'YYYY-MM-DD') AS tag, SUM(j.seiten) FROM stat_druckjob j JOIN stat_druckwarteschlange w ON w.quelle = j.quelle AND w.drucker = j.drucker JOIN stat_geraet_quelle q ON q.quelle_id = w.quelle_id WHERE q.geraet_id IS NOT NULL AND j.zeit >= @von AND j.zeit < @bis GROUP BY q.geraet_id, tag", &p)? {
                    sub(&mut erg.jobs, &util::l(&r[0]).to_string()).insert(util::s(&r[1]), util::d(&r[2]));
                }
                // Auftraege ueber Drucker, die keinem Geraet zugeordnet sind (erscheinen in keiner Aufteilung)
                let og = db::scalar("SELECT COALESCE(SUM(j.seiten), 0) FROM stat_druckjob j LEFT JOIN stat_druckwarteschlange w ON w.quelle = j.quelle AND w.drucker = j.drucker LEFT JOIN stat_geraet_quelle q ON q.quelle_id = w.quelle_id WHERE j.zeit >= @von AND j.zeit < @bis AND q.geraet_id IS NULL", &p)?;
                erg.ohne_geraet = util::d(&og);
            }
            Ok(())
        })();
        if let Err(e) = res {
            erg.ok = false;
            erg.meldung = e.msg;
        }
        erg
    })
}

/// Seiten gesamt eines Geraets an einem Tag (Gesamt, sonst Farbe + SW)
pub fn geraet_tag_gesamt(v: &Verbrauch, gk: &str, t: &str) -> f64 {
    let gt = match v.pro_geraet_tag.get(gk) {
        Some(g) => g,
        None => return 0.0,
    };
    if let Some(g) = gt.get("gesamt") {
        return get(Some(g), t);
    }
    get(gt.get("farbe"), t) + get(gt.get("sw"), t)
}

/// Aufteilung der Seiten im Zeitraum. Ergebnis: json = Daten fuer die Oberflaeche; pro_geraet = Geraete-ID -> Aufteilung
///   verfuegbar  true, wenn im Zeitraum Druckauftraege erfasst sind (sonst zeigt die Oberflaeche nur einen Hinweis)
///   summen      server, direkt, offen (ohne Aufteilung), gemeldet (laut Druckserver), verfallen (nicht am Zaehler angekommen)
///   reihe       schluessel und je Abschnitt server, direkt, offen (gleiche Abschnitte wie new_reihe)
pub fn druckweg(
    verbrauch: &Verbrauch,
    z: &Zeitraum,
    ids: &Option<Vec<i64>>,
) -> R<DruckwegErgebnis> {
    let mut json_o = json!({
        "verfuegbar": false,
        "meldung": "",
        "erfassung": einst::get_bool("druckserver.aktiv"),
        "erfasstAb": null,
        "summen": {"server": 0, "direkt": 0, "offen": 0, "gemeldet": 0, "verfallen": 0},
        "reihe": null,
        "geraeteMit": 0,
        "geraeteOhne": 0,
        "ohneGeraet": 0
    });
    let mut erg = DruckwegErgebnis {
        json: V::Null,
        pro_geraet: HashMap::new(),
        pro_geraet_tag: HashMap::new(),
    };
    let q = get_druckweg_quellen(z.von, z.bis_exkl);
    if !q.ok {
        json_o["meldung"] = q.meldung.into();
        erg.json = json_o;
        return Ok(erg);
    }
    let mut ab_tag: Option<String> = None;
    if let Some(ab) = q.ab {
        ab_tag = Some(tag(&ab));
        json_o["erfasstAb"] = tag(&ab).into();
        json_o["verfuegbar"] = (ab <= z.bis).into();
    }
    if ids.is_none() {
        json_o["ohneGeraet"] = runde0(q.ohne_geraet);
    }
    let mut tage: Vec<String> = Vec::new();
    let mut d = z.von;
    while d <= z.bis {
        tage.push(tag(&d));
        d += Duration::days(1);
    }
    let mut tag_server: HashMap<String, f64> = HashMap::new();
    let mut tag_direkt: HashMap<String, f64> = HashMap::new();
    let mut tag_offen: HashMap<String, f64> = HashMap::new();
    let (mut s_server, mut s_direkt, mut s_offen, mut s_gemeldet, mut s_verfallen) =
        (0.0, 0.0, 0.0, 0.0, 0.0);
    let (mut n_mit, mut n_ohne) = (0, 0);

    for g in geraete_basis()? {
        if !in_filter(ids, g.id) {
            continue;
        }
        let gk = g.id.to_string();
        let mit = q.mit.contains(&gk);
        let jobs = q.jobs.get(&gk);
        let (mut g_server, mut g_direkt, mut g_offen, mut rest) = (0.0f64, 0.0f64, 0.0f64, 0.0f64);
        let mut g_tage: Vec<(usize, f64, f64, f64)> = Vec::new();
        for (ti, t) in tage.iter().enumerate() {
            let seiten = geraet_tag_gesamt(verbrauch, &gk, t);
            if ab_tag.is_none() || t.as_str() < ab_tag.as_deref().unwrap() {
                if seiten > 0.0 {
                    g_offen += seiten;
                    add_to(&mut tag_offen, t, seiten);
                    g_tage.push((ti, 0.0, 0.0, seiten));
                }
                continue;
            }
            let job = jobs.and_then(|j| j.get(t)).copied().unwrap_or(0.0);
            s_gemeldet += job;
            let offen_job = job + rest;
            let sv = offen_job.min(seiten);
            let dir = seiten - sv;
            let uebrig = offen_job - sv;
            // Nur die Auftraege von heute duerfen morgen noch zaehlen, aeltere Reste verfallen
            rest = job.min(uebrig);
            s_verfallen += uebrig - rest;
            if sv > 0.0 {
                g_server += sv;
                add_to(&mut tag_server, t, sv);
            }
            if dir > 0.0 {
                g_direkt += dir;
                add_to(&mut tag_direkt, t, dir);
            }
            if sv > 0.0 || dir > 0.0 {
                g_tage.push((ti, sv, dir, 0.0));
            }
        }
        s_verfallen += rest;
        s_server += g_server;
        s_direkt += g_direkt;
        s_offen += g_offen;
        if g_server + g_direkt > 0.0 {
            if mit {
                n_mit += 1;
            } else {
                n_ohne += 1;
            }
        }
        if !g_tage.is_empty() {
            erg.pro_geraet_tag.insert(gk.clone(), g_tage);
        }
        erg.pro_geraet.insert(gk, json!({"server": runde0(g_server), "direkt": runde0(g_direkt), "offen": runde0(g_offen), "zugeordnet": mit}));
    }

    let (mut schl, mut rs, mut rd, mut ro) = (vec![], vec![], vec![], vec![]);
    for b in buckets(z.von, z.bis, &z.raster) {
        schl.push(V::String(b.schluessel.clone()));
        let (mut a, mut c, mut o) = (0.0, 0.0, 0.0);
        for t in &b.tage {
            a += tag_server.get(t).copied().unwrap_or(0.0);
            c += tag_direkt.get(t).copied().unwrap_or(0.0);
            o += tag_offen.get(t).copied().unwrap_or(0.0);
        }
        rs.push(runde0(a));
        rd.push(runde0(c));
        ro.push(runde0(o));
    }
    json_o["summen"] = json!({"server": runde0(s_server), "direkt": runde0(s_direkt), "offen": runde0(s_offen), "gemeldet": runde0(s_gemeldet), "verfallen": runde0(s_verfallen)});
    json_o["reihe"] = json!({"schluessel": schl, "server": rs, "direkt": rd, "offen": ro});
    json_o["geraeteMit"] = n_mit.into();
    json_o["geraeteOhne"] = n_ohne.into();
    erg.json = json_o;
    Ok(erg)
}

pub fn meta_grunddaten() -> R<V> {
    cache::get_r(&format!("meta|{}", zugriff::schluessel()), 30, || {
        let mut stand: HashMap<String, String> = HashMap::new();
        let mut geraete = Vec::new();
        let mut ohne = false;
        for g in geraete_basis()? {
            if !g.standort_nr.is_empty() {
                stand.insert(g.standort_nr.clone(), g.standort.clone());
            } else {
                ohne = true;
            }
            geraete.push(json!({"id": g.id, "name": g.name, "standort": g.standort, "standortNr": g.standort_nr, "raum": g.raum, "anzeige": g.anzeige}));
        }
        let mut sortiert: Vec<(String, String)> = stand.into_iter().collect();
        sortiert
            .sort_by(|a, b| util::vergleich(&a.1, &b.1).then_with(|| util::vergleich(&a.0, &b.0)));
        let namen: Vec<V> = sortiert
            .into_iter()
            .map(|(k, v)| json!({"nummer": k, "name": v}))
            .collect();
        let n = db::scalar_l("SELECT COUNT(*) FROM stat_zaehler_metrik", &prm!())?;
        Ok(
            json!({"standorte": namen, "ohneStandort": ohne, "geraete": geraete, "zuordnungVorhanden": n > 0}),
        )
    })
}
