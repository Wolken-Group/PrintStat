//! Mandanten: Zugriff je AD-Gruppe und Standort.
//!
//! Wer kein Administrator ist, sieht nur die Standorte, die seinen Gruppen freigegeben sind. Die Regeln stehen als
//! JSON in der Einstellung zugriff.regeln (Tabelle stat_einstellung) und werden unter Einstellungen > Zugriff gepflegt:
//!   [ { "gruppe": "Name, DOMAENE\\Name oder SID einer Gruppe (auch eines Kontos)", "alle": false, "standorte": ["1001", ...] } ]
//! "alle" gibt alle Standorte frei, auch Geraete ohne Standort. Ein Konto, auf das keine Regel passt, darf sich nicht anmelden
//! und bekommt keine Daten. Administratoren sehen immer alles.

use std::collections::HashSet;

use crate::anmeldung::{self, Sitzung};
use crate::util::{self, cache, log, Jx};
use crate::{bail, db, einst, json, prm, Map, R, V};

#[derive(Clone, Default)]
pub struct ZugriffRegel {
    pub gruppe: String,
    pub alle: bool,
    pub standorte: Vec<String>,
}

#[derive(Clone, Default)]
pub struct ZugriffInfo {
    pub alle: bool,
    pub standorte: HashSet<String>,
    pub regeln: usize,
    /// Zusaetzliche Einschraenkung auf bestimmte Geraete (Berichte nur fuer ausgewaehlte Drucker). None = keine Einschraenkung.
    /// Gilt zusaetzlich zu den Standorten: ein Geraet muss beides erfuellen.
    pub geraete: Option<HashSet<i64>>,
}

fn liste_aus(v: Option<&V>) -> Vec<V> {
    match v {
        Some(V::Array(a)) => a.clone(),
        Some(V::Null) | None => vec![],
        Some(x) => vec![x.clone()],
    }
}

fn standort_nr(n: &str) -> bool {
    einst::test_standort_nr(n)
}

/// Regeln aus der Datenbank (15 s zwischengespeichert). Bei einem Lesefehler gibt es keine Regeln (kein Zugriff).
pub fn regeln() -> Vec<ZugriffRegel> {
    cache::get("zugriff_regeln", 15, || {
        let mut liste = Vec::new();
        let text = match db::scalar_s(
            "SELECT wert FROM stat_einstellung WHERE schluessel = @k",
            &prm! {"k" => "zugriff.regeln"},
        ) {
            Ok(t) => t,
            Err(e) => {
                log::fehler(&format!(
                    "Zugriff: Die Regeln konnten nicht gelesen werden: {}",
                    e.msg
                ));
                String::new()
            }
        };
        if !text.trim().is_empty() {
            match serde_json::from_str::<V>(&text) {
                Ok(roh) => {
                    let elemente = match roh {
                        V::Array(a) => a,
                        V::Null => vec![],
                        x => vec![x],
                    };
                    for e in elemente {
                        let r = match e.as_object() {
                            Some(r) => r,
                            None => continue,
                        };
                        let gruppe = r.s("gruppe").trim().to_string();
                        if gruppe.is_empty() {
                            continue;
                        }
                        let mut regel = ZugriffRegel {
                            gruppe,
                            alle: r.b("alle"),
                            standorte: vec![],
                        };
                        for n in liste_aus(Some(r.g("standorte"))) {
                            let nr = util::s(&n).trim().to_string();
                            if standort_nr(&nr) && !regel.standorte.contains(&nr) {
                                regel.standorte.push(nr);
                            }
                        }
                        liste.push(regel);
                    }
                }
                Err(e) => log::fehler(&format!(
                    "Zugriff: Die gespeicherten Regeln sind nicht lesbar: {}",
                    e
                )),
            }
        }
        liste
    })
}

/// Freigegebene Standorte einer Sitzung: Vereinigung aller Regeln, deren Gruppe (oder Konto) zum Benutzer gehoert.
pub fn fuer_sitzung(sitz: Option<&Sitzung>) -> ZugriffInfo {
    let mut z = ZugriffInfo::default();
    let sitz = match sitz {
        Some(s) => s,
        None => return z,
    };
    for r in regeln() {
        if !anmeldung::test_eintrag(sitz, &r.gruppe) {
            continue;
        }
        z.regeln += 1;
        if r.alle {
            z.alle = true;
        }
        for n in r.standorte {
            z.standorte.insert(n);
        }
    }
    z
}

/// Ist die laufende Anfrage auf bestimmte Standorte oder Geraete beschraenkt?
pub fn beschraenkt() -> bool {
    ist_beschraenkt(anmeldung::req_zugriff().as_ref())
}

/// Ist eine Sicht auf Standorte oder Geraete beschraenkt?
pub fn ist_beschraenkt(z: Option<&ZugriffInfo>) -> bool {
    match z {
        Some(z) => !z.alle || z.geraete.is_some(),
        None => false,
    }
}

/// Kennung der gewaehlten Geraete (leer, wenn die Sicht nicht auf Geraete beschraenkt ist), z. B. fuer Zwischenspeicher.
pub fn geraete_schluessel() -> String {
    geraete_schluessel_fuer(anmeldung::req_zugriff().as_ref())
}

pub fn geraete_schluessel_fuer(z: Option<&ZugriffInfo>) -> String {
    match z.and_then(|z| z.geraete.as_ref()) {
        Some(g) => {
            let mut ids: Vec<i64> = g.iter().copied().collect();
            ids.sort();
            format!(
                "g:{}",
                ids.iter()
                    .map(|i| i.to_string())
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        None => String::new(),
    }
}

/// Kennung der Sicht fuer Zwischenspeicher, die von der Geraeteliste abhaengen.
pub fn schluessel() -> String {
    schluessel_fuer(anmeldung::req_zugriff().as_ref())
}

/// Wie `schluessel`, aber fuer eine gegebene Sicht (der Hot Cache rechnet im Hintergrund fuer gemerkte Sichten).
pub fn schluessel_fuer(z: Option<&ZugriffInfo>) -> String {
    if !ist_beschraenkt(z) {
        return "alle".into();
    }
    let z = z.cloned().unwrap_or_default();
    let mut r = "alle".to_string();
    if !z.alle {
        let mut s: Vec<String> = z.standorte.iter().cloned().collect();
        s.sort_by(|a, b| util::vergleich(a, b));
        r = format!("m:{}", s.join(","));
    }
    let g = geraete_schluessel_fuer(Some(&z));
    if !g.is_empty() {
        r = format!("{}|{}", r, g);
    }
    r
}

/// Regeln fuer die Oberflaeche (Einstellungen > Zugriff).
pub fn daten() -> R<V> {
    let regeln: Vec<V> = self::regeln()
        .into_iter()
        .map(|r| json!({"gruppe": r.gruppe, "alle": r.alle, "standorte": r.standorte}))
        .collect();
    let k = anmeldung::konfig();
    Ok(
        json!({"regeln": regeln, "standorte": einst::standorte_liste()?, "loginGruppen": k.gruppen, "auth": crate::cfg::CFG.auth()}),
    )
}

/// Regeln pruefen und speichern. Body: { regeln: [ { gruppe, alle, standorte: [...] } ] }. Ergebnis: Anzahl der Regeln.
pub fn save_regeln(body: Option<&Map<String, V>>, von: &str) -> R<usize> {
    let body = match body {
        Some(b) => b,
        None => bail!("Die Anfrage ist leer."),
    };
    let ein = liste_aus(Some(body.g("regeln")));
    if ein.len() > 500 {
        bail!("Es sind hoechstens 500 Regeln moeglich.");
    }
    let bekannt: HashSet<String> = einst::standorte_liste()?
        .iter()
        .map(|s| s.s("nummer"))
        .collect();
    let mut gesehen: HashSet<String> = HashSet::new();
    let mut liste: Vec<V> = Vec::new();
    for e in ein {
        let r = match e.as_object() {
            Some(r) => r,
            None => continue,
        };
        let gruppe = r.s("gruppe").trim().to_string();
        if gruppe.is_empty() {
            bail!("Jede Regel braucht eine Gruppe.");
        }
        if gruppe.chars().count() > 200 {
            bail!("Der Name einer Gruppe ist zu lang (hoechstens 200 Zeichen).");
        }
        if util::is_match(&gruppe, r"[\x00-\x1f]") {
            bail!("Der Name einer Gruppe enthaelt unzulaessige Zeichen.");
        }
        let gk = gruppe.to_lowercase();
        if !gesehen.insert(gk) {
            bail!("Die Gruppe {} kommt mehrfach vor. Bitte die Standorte in einer Regel zusammenfassen.", gruppe);
        }
        let alle = r.b("alle");
        let mut standorte: Vec<String> = Vec::new();
        if !alle {
            for n in liste_aus(Some(r.g("standorte"))) {
                let nr = util::s(&n).trim().to_string();
                if nr.is_empty() {
                    continue;
                }
                if !standort_nr(&nr) {
                    bail!("Ungueltige Standortnummer in der Regel fuer {}.", gruppe);
                }
                if !bekannt.contains(&nr) {
                    bail!(
                        "Der Standort {} steht nicht in der Standortliste (Regel fuer {}).",
                        nr,
                        gruppe
                    );
                }
                if !standorte.contains(&nr) {
                    standorte.push(nr);
                }
            }
            if standorte.is_empty() {
                bail!("Die Regel fuer {} nennt keinen Standort.", gruppe);
            }
        }
        liste.push(json!({"gruppe": gruppe, "alle": alle, "standorte": standorte}));
    }
    let n = liste.len();
    let text = serde_json::to_string(&V::Array(liste))?;
    db::exec(
        "INSERT INTO stat_einstellung (schluessel, wert, geaendert_von) VALUES (@k, @w, @v) ON CONFLICT (schluessel) DO UPDATE SET wert = EXCLUDED.wert, geaendert_von = EXCLUDED.geaendert_von",
        &prm! {"k" => "zugriff.regeln", "w" => text, "v" => von},
    )?;
    cache::clear();
    Ok(n)
}
