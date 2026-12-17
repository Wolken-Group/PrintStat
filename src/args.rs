//! Einfache Auswertung der Kommandozeile.
//! Schreibweisen: --db-server db01, --db-server=db01, -DbServer db01. Gross/Kleinschreibung, "-" und "_" zaehlen
//! nicht (also gelten --nur-lokal, -NurLokal und --nurlokal gleich). Ein Name ohne Wert ist ein Schalter.

use std::collections::HashMap;

use crate::{Err, R};

#[derive(Default)]
pub struct Argumente {
    werte: HashMap<String, Vec<String>>,
    pub rest: Vec<String>,
}

pub fn norm(name: &str) -> String {
    name.replace(['-', '_'], "").to_lowercase()
}

fn ist_zahl(t: &str) -> bool {
    t.len() > 1 && t.starts_with('-') && t.parse::<f64>().is_ok()
}

fn ist_name(t: &str) -> bool {
    t.len() > 1 && t.starts_with('-') && !ist_zahl(t)
}

impl Argumente {
    pub fn parse(args: &[String]) -> Argumente {
        let mut a = Argumente::default();
        let mut i = 0;
        while i < args.len() {
            let t = &args[i];
            if !ist_name(t) {
                a.rest.push(t.clone());
                i += 1;
                continue;
            }
            let mut name = t.trim_start_matches('-').to_string();
            let mut wert: Option<String> = None;
            if let Some(gl) = name.find('=') {
                if gl > 0 {
                    wert = Some(name[gl + 1..].to_string());
                    name.truncate(gl);
                }
            }
            let name = norm(&name);
            i += 1;
            if wert.is_none() && i < args.len() && !ist_name(&args[i]) {
                wert = Some(args[i].clone());
                i += 1;
            }
            a.werte
                .entry(name)
                .or_default()
                .push(wert.unwrap_or_default());
        }
        a
    }

    pub fn hat(&self, name: &str) -> bool {
        self.werte.contains_key(&norm(name))
    }

    /// Schalter: vorhanden und nicht "false"/"0"/"nein".
    pub fn flag(&self, name: &str) -> bool {
        match self.werte.get(&norm(name)) {
            None => false,
            Some(l) => {
                let w = l
                    .last()
                    .map(|x| x.trim().to_lowercase())
                    .unwrap_or_default();
                !(w == "false" || w == "0" || w == "nein" || w == "no")
            }
        }
    }

    pub fn text(&self, name: &str, standard: &str) -> String {
        match self.werte.get(&norm(name)) {
            None => standard.to_string(),
            Some(l) => {
                let w = l.last().cloned().unwrap_or_default();
                if w.is_empty() {
                    standard.to_string()
                } else {
                    w
                }
            }
        }
    }

    pub fn zahl(&self, name: &str, standard: i64, min: i64, max: i64) -> R<i64> {
        match self.werte.get(&norm(name)) {
            None => Ok(standard),
            Some(l) => {
                let w = l.last().map(|x| x.trim().to_string()).unwrap_or_default();
                match w.parse::<i64>() {
                    Ok(z) if z >= min && z <= max => Ok(z),
                    _ => Err(Err::user(format!(
                        "--{}: Bitte eine ganze Zahl von {} bis {} angeben.",
                        name, min, max
                    ))),
                }
            }
        }
    }

    /// Mehrfach angegeben oder durch Komma/Semikolon getrennt.
    pub fn liste(&self, name: &str) -> Vec<String> {
        let mut res = Vec::new();
        if let Some(l) = self.werte.get(&norm(name)) {
            for w in l {
                for t in w.split([',', ';']) {
                    let t = t.trim();
                    if !t.is_empty() {
                        res.push(t.to_string());
                    }
                }
            }
        }
        res
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a(l: &[&str]) -> Argumente {
        Argumente::parse(&l.iter().map(|x| x.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn schreibweisen() {
        let x = a(&["--db-server", "db01", "-DbPort=5433", "--nur-lokal"]);
        assert_eq!(x.text("dbserver", ""), "db01");
        assert_eq!(x.zahl("db-port", 5432, 1, 65535).unwrap(), 5433);
        assert!(x.flag("NurLokal"));
        assert!(!x.flag("ohne-firewall"));
    }

    #[test]
    fn zahl_ausserhalb() {
        let x = a(&["--port", "70000"]);
        assert!(x.zahl("port", 8080, 1, 65535).is_err());
    }
}
