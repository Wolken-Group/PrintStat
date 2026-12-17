//! Gemeinsamer Zustand des Servers. Alle Faeden greifen hierauf zu.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, RwLock};
use std::time::Instant;

use crate::V;

#[derive(Clone)]
pub struct Verbindung {
    pub server: String,
    pub port: u16,
    pub database: String,
    pub benutzer: String,
    pub kennwort: String,
    pub sslmode: String, // disable, allow, prefer, require, verify-ca, verify-full
}

impl Default for Verbindung {
    fn default() -> Self {
        Verbindung {
            server: String::new(),
            port: 5432,
            database: "drucker".into(),
            benutzer: String::new(),
            kennwort: String::new(),
            sslmode: "prefer".into(),
        }
    }
}

pub struct Cfg {
    pub verbindung: RwLock<Verbindung>,
    pub ordner: RwLock<String>,
    pub log_ordner: RwLock<String>,
    pub cert_ordner: RwLock<String>,
    pub auth: RwLock<String>,
    pub port: AtomicI64,
    pub stop: AtomicBool,
    pub start: Instant,
    pub db_sperre: Mutex<()>,
}

pub static CFG: std::sync::LazyLock<Cfg> = std::sync::LazyLock::new(|| Cfg {
    verbindung: RwLock::new(Verbindung::default()),
    ordner: RwLock::new(String::new()),
    log_ordner: RwLock::new(String::new()),
    cert_ordner: RwLock::new(String::new()),
    auth: RwLock::new("Login".into()),
    port: AtomicI64::new(0),
    stop: AtomicBool::new(false),
    start: Instant::now(),
    db_sperre: Mutex::new(()),
});

impl Cfg {
    pub fn ordner(&self) -> String {
        self.ordner.read().unwrap().clone()
    }
    pub fn log_ordner(&self) -> String {
        self.log_ordner.read().unwrap().clone()
    }
    pub fn cert_ordner(&self) -> String {
        self.cert_ordner.read().unwrap().clone()
    }
    pub fn auth(&self) -> String {
        self.auth.read().unwrap().clone()
    }
    pub fn port(&self) -> i64 {
        self.port.load(Ordering::Relaxed)
    }
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
    pub fn verbindung(&self) -> Verbindung {
        self.verbindung.read().unwrap().clone()
    }
}

/// Gemeinsamer Zustand mit Schluesseln ohne Beachtung der Schreibweise (wie eine synchronisierte Hashtable).
#[derive(Default)]
pub struct Shared {
    d: Mutex<HashMap<String, V>>,
}

impl Shared {
    pub fn new() -> Shared {
        Shared::default()
    }
    pub fn get(&self, k: &str) -> V {
        self.d
            .lock()
            .unwrap()
            .get(&k.to_lowercase())
            .cloned()
            .unwrap_or(V::Null)
    }
    pub fn set(&self, k: &str, v: V) {
        self.d.lock().unwrap().insert(k.to_lowercase(), v);
    }
    pub fn has(&self, k: &str) -> bool {
        self.d.lock().unwrap().contains_key(&k.to_lowercase())
    }
    pub fn remove(&self, k: &str) {
        self.d.lock().unwrap().remove(&k.to_lowercase());
    }
    pub fn clear(&self) {
        self.d.lock().unwrap().clear();
    }
    pub fn s(&self, k: &str) -> String {
        crate::util::s(&self.get(k))
    }
    pub fn l(&self, k: &str) -> i64 {
        crate::util::l(&self.get(k))
    }
    pub fn b(&self, k: &str) -> bool {
        crate::util::b(&self.get(k))
    }
}
