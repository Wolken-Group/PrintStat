//! Fehlerart des Programms. Fehler mit `user = true` sind fuer den Benutzer bestimmt (Eingabepruefung, fehlende Rechte);
//! die Weboberflaeche zeigt ihren Text an. Alle anderen sind Serverfehler (500).

use std::fmt;

#[derive(Debug, Clone)]
pub struct Err {
    pub msg: String,
    pub status: u16,
    pub user: bool,
}

pub type R<T> = Result<T, Err>;

impl Err {
    pub fn user(msg: impl Into<String>) -> Err {
        Err {
            msg: msg.into(),
            status: 400,
            user: true,
        }
    }
    pub fn status(msg: impl Into<String>, status: u16) -> Err {
        Err {
            msg: msg.into(),
            status,
            user: true,
        }
    }
    pub fn other(msg: impl Into<String>) -> Err {
        Err {
            msg: msg.into(),
            status: 500,
            user: false,
        }
    }
}

impl fmt::Display for Err {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.msg)
    }
}

impl std::error::Error for Err {}

fn kette(e: &dyn std::error::Error) -> String {
    let mut teile: Vec<String> = Vec::new();
    let mut cur: Option<&dyn std::error::Error> = Some(e);
    let mut n = 0;
    while let Some(x) = cur {
        let m = x.to_string();
        let m = m.trim().to_string();
        if !m.is_empty() && !teile.contains(&m) {
            teile.push(m);
        }
        cur = x.source();
        n += 1;
        if n >= 6 {
            break;
        }
    }
    teile.join(" -> ")
}

impl From<postgres::Error> for Err {
    fn from(e: postgres::Error) -> Err {
        let mut m = kette(&e);
        if let Some(db) = e.as_db_error() {
            m = db.message().to_string();
            if let Some(d) = db.detail() {
                m.push_str(" (");
                m.push_str(d);
                m.push(')');
            }
        }
        Err::other(m)
    }
}

impl From<std::io::Error> for Err {
    fn from(e: std::io::Error) -> Err {
        Err::other(kette(&e))
    }
}

impl From<String> for Err {
    fn from(e: String) -> Err {
        Err::other(e)
    }
}

impl From<&str> for Err {
    fn from(e: &str) -> Err {
        Err::other(e)
    }
}

impl From<serde_json::Error> for Err {
    fn from(e: serde_json::Error) -> Err {
        Err::other(e.to_string())
    }
}

impl From<regex::Error> for Err {
    fn from(e: regex::Error) -> Err {
        Err::other(e.to_string())
    }
}

impl From<std::num::ParseIntError> for Err {
    fn from(e: std::num::ParseIntError) -> Err {
        Err::other(e.to_string())
    }
}

/// Kurzform fuer einen Benutzerfehler: `bail!("Text {}", x)`.
#[macro_export]
macro_rules! bail {
    ($($arg:tt)*) => { return Err($crate::error::Err::user(format!($($arg)*))) };
}
