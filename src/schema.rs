//! Datenbankschema: die eingebettete Datei schema.sql (dieselbe Datei liegt zum Einspielen von Hand im Projektordner) in Teile und
//! einzelne Anweisungen zerlegt. Der Server legt damit fehlende Tabellen an. Die Teile sind in der Datei mit Zeilen der Form
//! "-- @@TEIL name" markiert: grundlagen (Collation, Trigger-Funktion), agent (Tabellen und Views des Agenten), statistik (stat_*),
//! umstellung (Umbenennung aelterer Datenbanken), erweiterung (spaeter ergaenzte Spalten),
//! bereinigung (Abteilungsdaten und Zugangsdaten der frueheren Remote-UI-Abfrage loeschen), beispiele (nur Kommentar, wird nie
//! ausgefuehrt).

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::einst::sql_anweisungen;
use crate::util;
use crate::{Err, R};

pub const SCHEMA_SQL: &str = include_str!("../schema.sql");
pub const SNMP_PROFILE: &str = include_str!("../import_snmp_profile.json");
pub const GERAETE_VORLAGE: &str = include_str!("../import_geraete.txt");

static TEILE: OnceLock<HashMap<String, Vec<String>>> = OnceLock::new();

/// Text an den Marken "-- @@TEIL name" teilen und jeden Teil in Anweisungen zerlegen.
pub fn zerlegen(text: &str) -> HashMap<String, Vec<String>> {
    let teil_rx = util::rx(r"^\s*--\s*@@TEIL\s+(\w+)\s*$");
    let mut roh: HashMap<String, String> = HashMap::new();
    let mut aktuell: Option<String> = None;
    for z in util::zeilen(text) {
        if let Some(m) = teil_rx.captures(&z) {
            let n = m[1].to_lowercase();
            roh.entry(n.clone()).or_default();
            aktuell = Some(n);
            continue;
        }
        if let Some(a) = &aktuell {
            let e = roh.get_mut(a).unwrap();
            e.push_str(&z);
            e.push('\n');
        }
    }
    roh.into_iter()
        .map(|(k, v)| (k, sql_anweisungen(&v)))
        .collect()
}

fn alle() -> &'static HashMap<String, Vec<String>> {
    TEILE.get_or_init(|| zerlegen(SCHEMA_SQL))
}

fn teil(name: &str) -> R<Vec<String>> {
    alle()
        .get(name)
        .cloned()
        .ok_or_else(|| Err::other(format!("In schema.sql fehlt der Teil '{}'.", name)))
}

/// Collation und Trigger-Funktion, von beiden Teilen gebraucht.
pub fn grundlagen() -> R<Vec<String>> {
    teil("grundlagen")
}

/// Tabellen und Views des Agenten.
pub fn agent() -> R<Vec<String>> {
    let mut l = grundlagen()?;
    l.extend(teil("agent")?);
    Ok(l)
}

/// Tabellen des Statistik-Servers (stat_*) samt Triggern.
pub fn statistik() -> R<Vec<String>> {
    let mut l = grundlagen()?;
    l.extend(teil("statistik")?);
    Ok(l)
}

/// Einmalige Umbenennung der Standort-Objekte in Datenbanken aelterer Staende (ein einziges DO-Statement, laeuft atomar).
pub fn umstellung() -> R<Vec<String>> {
    teil("umstellung")
}

/// Spalten, die bestehenden stat_*-Tabellen spaeter hinzugefuegt wurden (ADD COLUMN IF NOT EXISTS, mehrfach ausfuehrbar).
pub fn erweiterung() -> R<Vec<String>> {
    teil("erweiterung")
}

/// Loescht die Abteilungsdaten und die Zugangsdaten der frueheren Remote-UI-Abfrage (mehrfach ausfuehrbar).
pub fn bereinigung() -> R<Vec<String>> {
    teil("bereinigung")
}

/// Namen der Tabellen, die eine Liste von Anweisungen anlegt.
pub fn tabellen(anweisungen: &[String]) -> Vec<String> {
    let r = util::rx(r"^\s*CREATE\s+TABLE(\s+IF\s+NOT\s+EXISTS)?\s+(\w+)");
    anweisungen
        .iter()
        .filter_map(|a| r.captures(a).map(|m| m[2].to_string()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn teile_vorhanden() {
        let a = agent().unwrap();
        let s = statistik().unwrap();
        assert!(tabellen(&a).contains(&"geraet".to_string()));
        assert!(tabellen(&s).contains(&"stat_einstellung".to_string()));
        assert!(
            !alle()
                .get("beispiele")
                .map(|x| !x.is_empty())
                .unwrap_or(false),
            "Beispiele sind nur Kommentar"
        );
    }
}
