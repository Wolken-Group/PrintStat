//! PrintStat: Webserver, Abfrage der Drucker, Erfassung der Druckauftraege und Berichte in einem Programm.
//! Die Datenbank ist PostgreSQL (direkt, ohne ODBC).

// Stilhinweise von clippy, die bei dieser Art Code (Datensätze als JSON-Objekte, Schleifen über parallele Listen) die Lesbarkeit eher senken:
#![allow(
    clippy::field_reassign_with_default,
    clippy::type_complexity,
    clippy::needless_range_loop,
    clippy::while_let_loop,
    clippy::unnecessary_sort_by
)]

pub mod abfrage;
pub mod anmeldung;
pub mod annahme;
pub mod args;
pub mod befehle;
pub mod benutzer;
pub mod bericht;
pub mod cfg;
pub mod db;
pub mod druckbereinigung;
pub mod druckerzuordnung;
pub mod druckserver;
pub mod einst;
pub mod erreichbar;
pub mod error;
pub mod hotcache;
pub mod http;
pub mod https;
pub mod info;
pub mod livelog;
pub mod observium;
pub mod sammlung;
pub mod schema;
pub mod server;
pub mod snmp;
pub mod speichern;
pub mod standard;
pub mod statistik;
pub mod statistik_daten;
pub mod update;
pub mod util;
pub mod web;
pub mod zeit;
pub mod zugang;
pub mod zugriff;

pub use error::{Err, R};
pub use serde_json::{json, Map, Value as V};

/// Parameter fuer die Datenbank: `prm!{"id" => 5, "name" => "x"}`.
#[macro_export]
macro_rules! prm {
    () => { $crate::Map::<String, $crate::V>::new() };
    ($($k:expr => $v:expr),+ $(,)?) => {{
        let mut m = $crate::Map::<String, $crate::V>::new();
        $( m.insert($k.to_string(), $crate::V::from($v)); )+
        m
    }};
}
