//! Ende-zu-Ende-Test: echter Server gegen eine echte PostgreSQL-Datenbank.
//!
//! Läuft nur, wenn die Verbindung zu einem PostgreSQL-Server angegeben ist (sonst wird der Test übersprungen):
//!   DS_TEST_PG_HOST (Name, IP oder Socket-Ordner), DS_TEST_PG_PORT (Standard 5432), DS_TEST_PG_USER (Standard postgres),
//!   DS_TEST_PG_PASSWORD (Standard leer). Der Benutzer braucht das Recht, Datenbanken anzulegen.
//! Der Test legt eine eigene Datenbank an und löscht sie am Ende wieder.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

struct Pg {
    host: String,
    port: u16,
    user: String,
    password: String,
}

fn pg() -> Option<Pg> {
    let host = std::env::var("DS_TEST_PG_HOST")
        .ok()
        .filter(|h| !h.is_empty())?;
    Some(Pg {
        host,
        port: std::env::var("DS_TEST_PG_PORT")
            .ok()
            .and_then(|p| p.parse().ok())
            .unwrap_or(5432),
        user: std::env::var("DS_TEST_PG_USER").unwrap_or_else(|_| "postgres".into()),
        password: std::env::var("DS_TEST_PG_PASSWORD").unwrap_or_default(),
    })
}

fn admin(p: &Pg) -> postgres::Client {
    let mut c = postgres::Config::new();
    c.host(&p.host)
        .port(p.port)
        .user(&p.user)
        .dbname("postgres");
    if !p.password.is_empty() {
        c.password(&p.password);
    }
    c.connect(postgres::NoTls)
        .expect("Verbindung zu PostgreSQL")
}

fn freier_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Einfache HTTP-Anfrage (HTTP/1.0). Ergebnis: Statuscode und Text.
fn http(port: u16, methode: &str, pfad: &str, body: Option<&str>) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("verbinden");
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let b = body.unwrap_or("");
    let anfrage = format!("{methode} {pfad} HTTP/1.0\r\nHost: localhost\r\nX-DS-Anfrage: 1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{b}", b.len());
    s.write_all(anfrage.as_bytes()).unwrap();
    let mut roh = Vec::new();
    s.read_to_end(&mut roh).unwrap();
    let t = String::from_utf8_lossy(&roh).to_string();
    let status = t
        .split_whitespace()
        .nth(1)
        .and_then(|x| x.parse().ok())
        .unwrap_or(0);
    let body = t
        .split_once("\r\n\r\n")
        .map(|x| x.1.to_string())
        .unwrap_or_default();
    (status, body)
}

/// Rohe Anfrage senden, ganze Antwort (Kopf und Inhalt) als Text.
fn roh_anfrage(port: u16, anfrage: &str) -> String {
    let mut s = TcpStream::connect(("127.0.0.1", port)).expect("verbinden");
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    s.write_all(anfrage.as_bytes()).unwrap();
    let mut antwort = Vec::new();
    let _ = s.read_to_end(&mut antwort);
    String::from_utf8_lossy(&antwort).to_string()
}

/// Nimmt im Test jedes Zertifikat an (der Server zeigt ein selbst signiertes).
#[derive(Debug)]
struct JedesZertifikat(std::sync::Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for JedesZertifikat {
    fn verify_server_cert(
        &self,
        _e: &rustls::pki_types::CertificateDer<'_>,
        _i: &[rustls::pki_types::CertificateDer<'_>],
        _n: &rustls::pki_types::ServerName<'_>,
        _o: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// Anfrage ueber HTTPS. Ergebnis: ganze Antwort als Text.
fn https(port: u16, anfrage: &str) -> String {
    let prov = printstat::db::crypto_provider();
    let cfg = rustls::ClientConfig::builder_with_provider(prov.clone())
        .with_safe_default_protocol_versions()
        .unwrap()
        .dangerous()
        .with_custom_certificate_verifier(std::sync::Arc::new(JedesZertifikat(prov)))
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let c = rustls::ClientConnection::new(std::sync::Arc::new(cfg), name).unwrap();
    let s = TcpStream::connect(("127.0.0.1", port)).expect("HTTPS verbinden");
    s.set_read_timeout(Some(Duration::from_secs(30))).unwrap();
    let mut tls = rustls::StreamOwned::new(c, s);
    tls.write_all(anfrage.as_bytes()).unwrap();
    let mut antwort = Vec::new();
    let _ = tls.read_to_end(&mut antwort);
    String::from_utf8_lossy(&antwort).to_string()
}

fn warte_auf_port(port: u16, kind: &mut Child, ordner: &std::path::Path) {
    let ende = Instant::now() + Duration::from_secs(60);
    loop {
        if TcpStream::connect(("127.0.0.1", port)).is_ok() {
            return;
        }
        let ausgabe = || {
            std::fs::read_to_string(ordner.join("ausgabe.txt")).unwrap_or_default()
                + &std::fs::read_to_string(ordner.join("fehler.txt")).unwrap_or_default()
        };
        if let Some(c) = kind.try_wait().unwrap() {
            panic!("Der Server wurde sofort beendet ({c}): {}", ausgabe());
        }
        assert!(
            Instant::now() < ende,
            "Der Server ist nicht gestartet: {}",
            ausgabe()
        );
        std::thread::sleep(Duration::from_millis(300));
    }
}

fn beenden(kind: &mut Child, ordner: &std::path::Path) {
    std::fs::write(ordner.join("server.stop"), "stop").unwrap();
    let ende = Instant::now() + Duration::from_secs(30);
    let code = loop {
        if let Some(c) = kind.try_wait().unwrap() {
            break c;
        }
        assert!(Instant::now() < ende, "Der Server wurde nicht beendet");
        std::thread::sleep(Duration::from_millis(200));
    };
    assert!(code.success(), "Beendet mit {code}");
}

struct Instanz {
    ordner: PathBuf,
    kind: Option<Child>,
}

impl Drop for Instanz {
    fn drop(&mut self) {
        if let Some(mut k) = self.kind.take() {
            let _ = k.kill();
            let _ = k.wait();
        }
        let _ = std::fs::remove_dir_all(&self.ordner);
    }
}

#[test]
fn server_gegen_postgresql() {
    let Some(p) = pg() else {
        eprintln!("DS_TEST_PG_HOST ist nicht gesetzt: Test übersprungen.");
        return;
    };
    let dbname = format!("ds_test_{}", std::process::id());
    let mut a = admin(&p);
    a.batch_execute(&format!("DROP DATABASE IF EXISTS {dbname}"))
        .unwrap();
    a.batch_execute(&format!("CREATE DATABASE {dbname}"))
        .unwrap();

    // Das Programm legt Protokolle und Zugangsdaten neben der Exe ab: in einem eigenen Ordner arbeiten.
    let ordner = std::env::temp_dir().join(format!("printstat-test-{}", std::process::id()));
    std::fs::create_dir_all(&ordner).unwrap();
    let exe = ordner.join(if cfg!(windows) {
        "printstat.exe"
    } else {
        "printstat"
    });
    std::fs::copy(env!("CARGO_BIN_EXE_printstat"), &exe).unwrap();
    let mut inst = Instanz {
        ordner: ordner.clone(),
        kind: None,
    };

    let db_args = [
        "--db-server",
        p.host.as_str(),
        "--db-port",
        &p.port.to_string(),
        "--database",
        dbname.as_str(),
        "--db-sslmode",
        "disable",
    ];
    let o = Command::new(&exe)
        .arg("set-zugang")
        .args(db_args)
        .env("PRINTSTAT_DB_BENUTZER", &p.user)
        .env(
            "PRINTSTAT_DB_KENNWORT",
            if p.password.is_empty() {
                "x"
            } else {
                &p.password
            },
        )
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "set-zugang: {}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    // Nur das Feld "Kennwort" pruefen: Der Benutzername steht bewusst im Klartext in der Datei und kann
    // (wie in der CI mit postgres/postgres) genauso lauten wie das Kennwort.
    let cred = std::fs::read_to_string(ordner.join("drucker_db.json")).unwrap();
    let cred: serde_json::Value =
        serde_json::from_str(cred.trim_start_matches('\u{feff}')).unwrap();
    let gespeichert = cred["Kennwort"].as_str().unwrap_or("");
    assert!(!gespeichert.is_empty(), "das Kennwort fehlt in der Datei");
    assert!(
        p.password.is_empty() || !gespeichert.contains(&p.password),
        "das Kennwort steht im Klartext in der Datei"
    );

    let port = freier_port();
    inst.kind = Some(
        Command::new(&exe)
            .arg("run")
            .args(db_args)
            .args([
                "--port",
                &port.to_string(),
                "--auth",
                "Keine",
                "--ohne-abfrage",
                "--nur-lokal",
            ])
            .stdout(std::fs::File::create(ordner.join("ausgabe.txt")).unwrap())
            .stderr(std::fs::File::create(ordner.join("fehler.txt")).unwrap())
            .spawn()
            .unwrap(),
    );
    warte_auf_port(port, inst.kind.as_mut().unwrap(), &ordner);

    let (s, t) = http(port, "GET", "/api/gesundheit", None);
    assert_eq!(s, 200, "{t}");
    assert!(t.contains("\"ok\":true"));
    let (s, t) = http(port, "GET", "/", None);
    assert_eq!(s, 200);
    assert!(t.contains("<html"));
    let (s, t) = http(port, "GET", "/api/gibtesnicht", None);
    assert_eq!(s, 404, "{t}");

    // Ohne Anfragekopf werden Änderungen abgelehnt (Schutz vor fremden Seiten)
    let mut roh = TcpStream::connect(("127.0.0.1", port)).unwrap();
    roh.write_all(b"POST /api/cache/leeren HTTP/1.0\r\nContent-Length: 2\r\n\r\n{}")
        .unwrap();
    let mut antwort = String::new();
    roh.read_to_string(&mut antwort).unwrap();
    assert!(antwort.contains(" 403 "), "{antwort}");

    for pfad in [
        "/api/meta",
        "/api/einstellungen",
        "/api/uebersicht",
        "/api/geraete",
        "/api/material",
        "/api/fehler",
        "/api/abfrage/geraete",
        "/api/abfrage/profile",
        "/api/berichte",
        "/api/https",
        "/api/export/geraete.csv",
    ] {
        let (s, t) = http(port, "GET", pfad, None);
        assert_eq!(s, 200, "{pfad}: {t}");
    }

    // Hot Cache: Antworten stimmen mit und ohne Zwischenspeicher ueberein, der zweite Aufruf kommt aus dem Speicher
    let kopf = |t: &str| -> String {
        t.lines()
            .find_map(|z| z.strip_prefix("X-Hot-Cache: "))
            .unwrap_or("")
            .trim()
            .to_string()
    };
    let hol = |pfad: &str| -> (String, String) {
        let t = roh_anfrage(
            port,
            &format!("GET {pfad} HTTP/1.0\r\nHost: localhost\r\nX-DS-Anfrage: 1\r\n\r\n"),
        );
        assert!(
            t.starts_with("HTTP/1.0 200") || t.starts_with("HTTP/1.1 200"),
            "{pfad}: {t}"
        );
        let inhalt = t
            .split_once("\r\n\r\n")
            .map(|x| x.1)
            .unwrap_or("")
            .to_string();
        (kopf(&t), inhalt)
    };
    let hot_pfade = [
        "/api/uebersicht",
        "/api/geraete",
        "/api/material",
        "/api/fehler",
    ];
    let mut mit_cache = Vec::new();
    for pfad in hot_pfade {
        let (wie1, inhalt1) = hol(pfad);
        assert!(
            ["treffer", "berechnet", "veraltet"].contains(&wie1.as_str()),
            "{pfad}: {wie1}"
        );
        let (wie2, inhalt2) = hol(pfad);
        assert_eq!(wie2, "treffer", "{pfad}");
        assert_eq!(inhalt1, inhalt2, "{pfad}");
        mit_cache.push(inhalt2);
    }
    let (_, t) = http(port, "GET", "/api/gesundheit", None);
    assert!(t.contains("\"hotcache\""), "{t}");
    let (s, t) = http(
        port,
        "PUT",
        "/api/einstellungen",
        Some(r#"{"werte":{"allgemein.hotcache":"0"}}"#),
    );
    assert_eq!(s, 200, "{t}");
    for (pfad, erwartet) in hot_pfade.iter().zip(&mit_cache) {
        let (wie, inhalt) = hol(pfad);
        assert_eq!(wie, "", "{pfad}: ohne Hot Cache darf kein Kopf kommen");
        assert_eq!(
            &inhalt, erwartet,
            "{pfad}: Antwort weicht ohne Hot Cache ab"
        );
    }
    let (s, t) = http(
        port,
        "PUT",
        "/api/einstellungen",
        Some(r#"{"werte":{"allgemein.hotcache":"1"}}"#),
    );
    assert_eq!(s, 200, "{t}");
    let (s, _) = http(port, "GET", "/api/geraet/987654321", None);
    assert_eq!(s, 404);

    // Schreiben und wieder lesen
    let (s, t) = http(
        port,
        "POST",
        "/api/standorte",
        Some(r#"{"nummer":"123456","name":"Teststandort","neu":true}"#),
    );
    assert_eq!(s, 200, "{t}");
    let (_, t) = http(port, "GET", "/api/standorte", None);
    assert!(t.contains("Teststandort"), "{t}");
    let (s, t) = http(
        port,
        "POST",
        "/api/abfrage/geraete/import",
        Some(r#"{"text":"192.0.2.11 printer-mib public\n192.0.2.12 printer-mib public"}"#),
    );
    assert_eq!(s, 200, "{t}");
    assert!(t.contains("\"neu\":2"), "{t}");
    let (_, t) = http(port, "GET", "/api/abfrage/geraete", None);
    assert!(t.contains("192.0.2.11") && t.contains("192.0.2.12"), "{t}");
    let (s, t) = http(
        port,
        "PUT",
        "/api/einstellungen",
        Some(r#"{"werte":{"allgemein.titel":"Testtitel"}}"#),
    );
    assert_eq!(s, 200, "{t}");
    let (_, t) = http(port, "GET", "/api/meta", None);
    assert!(t.contains("Testtitel"), "{t}");
    let (s, t) = http(port, "POST", "/api/abfrage/jetzt", Some("{}"));
    assert_eq!(s, 409, "Mit --ohne-abfrage darf kein Lauf starten: {t}");

    // Bereinigung der Druckwarteschlangen: Einstellungen werden geprueft und gespeichert, der Status nennt sie
    let (s, t) = http(port, "GET", "/api/druckserver/status", None);
    assert_eq!(s, 200, "{t}");
    let status: serde_json::Value = serde_json::from_str(&t).unwrap();
    assert_eq!(status["bereinigung"]["aktiv"], false, "{t}");
    assert_eq!(status["bereinigung"]["nurWindows"], !cfg!(windows), "{t}");
    assert_eq!(status["bereinigung"]["seitStart"]["spooler"], 0, "{t}");
    let (s, t) = http(
        port,
        "PUT",
        "/api/einstellungen",
        Some(
            r#"{"werte":{"druckbereinigung.aktiv":"1","druckbereinigung.alter_sekunden":"1800","druckbereinigung.haengend_sekunden":"0"}}"#,
        ),
    );
    assert_eq!(s, 200, "{t}");
    let (_, t) = http(port, "GET", "/api/einstellungen", None);
    let werte: serde_json::Value = serde_json::from_str(&t).unwrap();
    assert_eq!(werte["werte"]["druckbereinigung.aktiv"], "1", "{t}");
    assert_eq!(
        werte["werte"]["druckbereinigung.alter_sekunden"], "1800",
        "{t}"
    );
    assert_eq!(
        werte["werte"]["druckbereinigung.fehler_sekunden"], "30",
        "Standardwert: {t}"
    );
    let (s, _) = http(
        port,
        "PUT",
        "/api/einstellungen",
        Some(r#"{"werte":{"druckbereinigung.alter_sekunden":"5"}}"#),
    );
    assert!(
        (400..500).contains(&s),
        "zu kurze Frist wird abgelehnt: {s}"
    );
    let (_, t) = http(port, "GET", "/api/druckserver/status", None);
    assert!(t.contains("\"aktiv\":true"), "{t}");

    // ---------------- Daten hinter einem Balken ----------------
    // Ein Geraet mit drei Tagesstaenden: vorgestern 1000, gestern 1100, heute 1250 (Verbrauch gestern 100, heute 150)
    let mut cfg = postgres::Config::new();
    cfg.host(&p.host).port(p.port).user(&p.user).dbname(&dbname);
    if !p.password.is_empty() {
        cfg.password(&p.password);
    }
    let mut seed = cfg
        .connect(postgres::NoTls)
        .expect("Verbindung zur Testdatenbank");
    // Die heutige Abfrage von 901 ist von jetzt (nicht fest 12:00): sonst gilt das Geraet je nach Tageszeit als
    // "Nicht erreichbar" (mehr als 30 Minuten ohne Daten), und die Zaehler der Uebersicht stimmen nur vormittags
    seed.batch_execute(
        "INSERT INTO geraet (geraet_id, hersteller, seriennummer, name) OVERRIDING SYSTEM VALUE VALUES (901, 'Test', 'SN-T1', 'Testgeraet');
         INSERT INTO zaehler_typ (zaehlertyp_id, hersteller, kennung, name) OVERRIDING SYSTEM VALUE VALUES (901, 'Test', 'gesamt', 'Gesamt');
         INSERT INTO stat_zaehler_metrik (zaehlertyp_id, metrik) VALUES (901, 'gesamt');
         WITH a AS (INSERT INTO abfrage (geraet_id, abfragezeitpunkt) SELECT 901, CASE WHEN n = 0 THEN LOCALTIMESTAMP(0) ELSE current_date - n + time '12:00' END FROM generate_series(0, 2) n RETURNING abfrage_id, abfragezeitpunkt)
         INSERT INTO zaehler (abfrage_id, geraet_id, gruppe, pos, zaehlertyp_id, anzahl)
         SELECT abfrage_id, 901, 'haupt', 1, 901, CASE (current_date - abfragezeitpunkt::date) WHEN 2 THEN 1000 WHEN 1 THEN 1100 ELSE 1250 END FROM a;",
    )
    .unwrap();
    let tage = seed
        .query_one("SELECT to_char(current_date - 2, 'YYYY-MM-DD'), to_char(current_date - 1, 'YYYY-MM-DD'), to_char(current_date, 'YYYY-MM-DD')", &[])
        .unwrap();
    let (vorgestern, gestern, heute): (String, String, String) =
        (tage.get(0), tage.get(1), tage.get(2));
    // Die Geraeteliste ist kurz zwischengespeichert: erst leeren
    let (s, t) = http(port, "POST", "/api/cache/leeren", Some("{}"));
    assert_eq!(s, 200, "{t}");
    let json = |t: &str| -> serde_json::Value { serde_json::from_str(t).expect("JSON") };
    let (s, t) = http(
        port,
        "GET",
        &format!("/api/uebersicht?von={vorgestern}&bis={heute}"),
        None,
    );
    assert_eq!(s, 200, "{t}");
    let u = json(&t);
    assert_eq!(
        u["reihe"]["schluessel"],
        serde_json::json!([vorgestern, gestern, heute]),
        "{t}"
    );
    assert_eq!(
        u["reihe"]["serien"]["gesamt"],
        serde_json::json!([0, 100, 150]),
        "{t}"
    );
    // Jeder Balken: Summe, Tag, Geraet
    for (tag, erwartet) in [(&gestern, 100), (&heute, 150)] {
        let (s, t) = http(
            port,
            "GET",
            &format!("/api/seiten/detail?von={vorgestern}&bis={heute}&schluessel={tag}"),
            None,
        );
        assert_eq!(s, 200, "{t}");
        let d = json(&t);
        assert_eq!(d["summen"]["gesamt"], erwartet, "{t}");
        assert_eq!(d["abschnitt"]["schluessel"], tag.as_str(), "{t}");
        assert_eq!(d["abschnitt"]["tage"], 1, "{t}");
        assert_eq!(d["tage"].as_array().unwrap().len(), 1, "{t}");
        assert_eq!(d["tage"][0]["summen"]["gesamt"], erwartet, "{t}");
        assert_eq!(d["geraete"].as_array().unwrap().len(), 1, "{t}");
        assert_eq!(d["geraete"][0]["id"], 901, "{t}");
        assert_eq!(d["geraete"][0]["summen"]["gesamt"], erwartet, "{t}");
    }
    // Ein Tag ohne Verbrauch hat ein leeres Detail, ein einzelner Tag als Zeitraum ebenso einen Balken
    let (s, t) = http(
        port,
        "GET",
        &format!("/api/seiten/detail?von={vorgestern}&bis={heute}&schluessel={vorgestern}"),
        None,
    );
    assert_eq!(s, 200, "{t}");
    assert_eq!(json(&t)["geraete"].as_array().unwrap().len(), 0, "{t}");
    let (s, t) = http(
        port,
        "GET",
        &format!("/api/seiten/detail?von={gestern}&bis={gestern}&schluessel={gestern}"),
        None,
    );
    assert_eq!(s, 200, "{t}");
    assert_eq!(json(&t)["summen"]["gesamt"], 100, "{t}");
    // Den Balken gibt es nicht: ausserhalb des Zeitraums, leer oder kein Datum
    for schluessel in [
        "2020-01-01",
        "",
        "kein-datum",
        "%27%3B%20DROP%20TABLE%20geraet%3B--",
    ] {
        let (s, t) = http(
            port,
            "GET",
            &format!("/api/seiten/detail?von={vorgestern}&bis={heute}&schluessel={schluessel}"),
            None,
        );
        assert_eq!(s, 404, "{schluessel}: {t}");
    }
    // ---------------- Erreichbarkeit (Ping, SNMP) ----------------
    // Die Spalten der Pruefung sind angelegt (neue Datenbank: mit der Tabelle, aeltere: beim Start nachgetragen)
    let n: i64 = seed
        .query_one("SELECT COUNT(*) FROM information_schema.columns WHERE table_name = 'stat_geraet_quelle' AND column_name IN ('ping_zeit', 'ping_ok', 'ping_ms', 'snmp_ok', 'unerreichbar_seit')", &[])
        .unwrap()
        .get(0);
    assert_eq!(n, 5);
    let (_, t) = http(port, "GET", "/api/abfrage/geraete", None);
    assert!(
        t.contains("\"pingOk\":null") && t.contains("\"snmpOk\":null"),
        "{t}"
    );
    // Drei Geraete, deren letzte Daten zwei Stunden alt sind (mehr als die 30 Minuten bis "Nicht erreichbar"):
    // 902 antwortet auf den Ping, 903 weder auf Ping noch auf SNMP, 904 antwortete nur per SNMP, aber die Pruefung ist uralt
    seed.batch_execute(
        "INSERT INTO geraet (geraet_id, hersteller, seriennummer, name) OVERRIDING SYSTEM VALUE VALUES (902, 'Test', 'SN-T2', 'Antwortet'), (903, 'Test', 'SN-T3', 'Schweigt'), (904, 'Test', 'SN-T4', 'Alte Pruefung');
         INSERT INTO abfrage (geraet_id, abfragezeitpunkt) SELECT g, LOCALTIMESTAMP(0) - interval '2 hours' FROM generate_series(902, 904) g;
         INSERT INTO stat_geraet_quelle (ziel, aktiv, geraet_id, ping_zeit, ping_ok, ping_ms, snmp_ok, unerreichbar_seit) VALUES
           ('192.0.2.92', 1, 902, LOCALTIMESTAMP(0), 1, 3, NULL, NULL),
           ('192.0.2.93', 1, 903, LOCALTIMESTAMP(0), 0, NULL, 0, LOCALTIMESTAMP(0) - interval '1 hour'),
           ('192.0.2.94', 1, 904, LOCALTIMESTAMP(0) - interval '3 hours', 0, NULL, 1, NULL);",
    )
    .unwrap();
    let (s, t) = http(port, "POST", "/api/cache/leeren", Some("{}"));
    assert_eq!(s, 200, "{t}");
    let (s, t) = http(
        port,
        "GET",
        &format!("/api/geraete?von={vorgestern}&bis={heute}"),
        None,
    );
    assert_eq!(s, 200, "{t}");
    let d = json(&t);
    let status = |id: i64| -> (String, serde_json::Value) {
        let g = d["geraete"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["id"] == id)
            .unwrap_or_else(|| panic!("Geraet {id} fehlt: {t}"));
        (
            g["status"].as_str().unwrap().to_string(),
            g["erreichbarkeit"].clone(),
        )
    };
    // Antwortet, liefert aber keine Daten: "Keine Daten", nicht "Nicht erreichbar"
    let (st, e) = status(902);
    assert_eq!(st, "keine_daten", "{t}");
    assert_eq!(e["erreichbar"], true, "{t}");
    assert_eq!(e["pingMs"], 3, "{t}");
    assert_eq!(e["text"], "Ping 3 ms", "{t}");
    // Weder Ping noch SNMP: nicht erreichbar, mit Beginn der Stoerung
    let (st, e) = status(903);
    assert_eq!(st, "offline", "{t}");
    assert_eq!(e["erreichbar"], false, "{t}");
    assert_eq!(e["text"], "Ping und SNMP ohne Antwort", "{t}");
    assert!(e["unerreichbarSeit"].is_string(), "{t}");
    // Eine drei Stunden alte Pruefung sagt nichts ueber jetzt: wie ohne Pruefung nicht erreichbar
    let (st, _) = status(904);
    assert_eq!(st, "offline", "{t}");
    // Die Zaehler der Uebersicht
    let (s, t) = http(
        port,
        "GET",
        &format!("/api/uebersicht?von={vorgestern}&bis={heute}"),
        None,
    );
    assert_eq!(s, 200, "{t}");
    let g = &json(&t)["geraete"];
    assert_eq!(g["keineDaten"], 1, "{t}");
    assert_eq!(g["offline"], 2, "{t}");
    // Testabfrage gegen den eigenen Rechner: dort laeuft kein SNMP-Agent, die Meldung nennt aber das Ergebnis der Pruefung
    let (s, t) = http(
        port,
        "POST",
        "/api/abfrage/test",
        Some(r#"{"ziel":"127.0.0.1","community":"public","snmpVersion":"2c"}"#),
    );
    assert_eq!(s, 200, "{t}");
    let d = json(&t);
    assert_eq!(d["ok"], false, "{t}");
    assert!(d["erreichbarkeit"].is_object(), "{t}");
    assert_eq!(d["erreichbarkeit"]["snmpOk"], false, "{t}");
    assert!(
        d["meldung"].as_str().unwrap().contains("SNMP ohne Antwort"),
        "{t}"
    );
    // Eingeschaltet: die Pruefung laesst sich in den Einstellungen abschalten, die Testabfrage zeigt dann nichts mehr
    let (s, t) = http(
        port,
        "PUT",
        "/api/einstellungen",
        Some(r#"{"werte":{"abfrage.erreichbarkeit":"0"}}"#),
    );
    assert_eq!(s, 200, "{t}");
    let (s, t) = http(
        port,
        "POST",
        "/api/abfrage/test",
        Some(r#"{"ziel":"127.0.0.1","community":"public","snmpVersion":"2c"}"#),
    );
    assert_eq!(s, 200, "{t}");
    assert!(json(&t).get("erreichbarkeit").is_none(), "{t}");
    let (s, t) = http(
        port,
        "PUT",
        "/api/einstellungen",
        Some(r#"{"werte":{"abfrage.erreichbarkeit":"1","abfrage.erreichbarkeit_ms":"50"}}"#),
    );
    assert_eq!(s, 400, "Wartezeit unter 200 ms: {t}");
    seed.batch_execute("DELETE FROM stat_geraet_quelle WHERE geraet_id IN (902, 903, 904); DELETE FROM geraet WHERE geraet_id IN (902, 903, 904);")
        .unwrap();
    // Testdaten wieder entfernen
    seed.batch_execute("DELETE FROM geraet WHERE geraet_id = 901; DELETE FROM stat_zaehler_metrik WHERE zaehlertyp_id = 901; DELETE FROM zaehler_typ WHERE zaehlertyp_id = 901;")
        .unwrap();
    drop(seed);
    let (s, t) = http(port, "POST", "/api/cache/leeren", Some("{}"));
    assert_eq!(s, 200, "{t}");

    // ---------------- Update (GitHub) ----------------
    // Zuerst die automatische Suche ausschalten: Der Test soll nicht ins Netz gehen
    let (s, t) = http(
        port,
        "PUT",
        "/api/update",
        Some(r#"{"repo":"a b","auto":false}"#),
    );
    assert_eq!(s, 400, "ungültiges Repository: {t}");
    let (s, t) = http(
        port,
        "PUT",
        "/api/update",
        Some(r#"{"repo":"Wolken-Group/PrintStat","auto":false,"token":"abc def"}"#),
    );
    assert_eq!(s, 400, "ungültiger Token: {t}");
    let (s, t) = http(
        port,
        "PUT",
        "/api/update",
        Some(
            r#"{"repo":"Wolken-Group/PrintStat","proxy":"direkt","auto":false,"token":"ghp_geheim123"}"#,
        ),
    );
    assert_eq!(s, 200, "{t}");
    assert!(
        t.contains("\"tokenGesetzt\":true") && t.contains("\"auto\":false"),
        "{t}"
    );
    for pfad in ["/api/update", "/api/einstellungen", "/api/meta"] {
        let (s, t) = http(port, "GET", pfad, None);
        assert_eq!(s, 200, "{pfad}: {t}");
        assert!(
            !t.contains("ghp_geheim123"),
            "Der Token darf nie an den Browser gehen ({pfad}): {t}"
        );
    }
    let (_, t) = http(port, "GET", "/api/update", None);
    assert!(
        t.contains("\"version\"") && t.contains("\"verfuegbar\":false"),
        "{t}"
    );
    // Gespeichert ist der Token geschützt, nicht im Klartext
    let mut cfg = postgres::Config::new();
    cfg.host(&p.host).port(p.port).user(&p.user).dbname(&dbname);
    if !p.password.is_empty() {
        cfg.password(&p.password);
    }
    let mut dbc = cfg
        .connect(postgres::NoTls)
        .expect("Verbindung zur Testdatenbank");
    let wert: String = dbc
        .query_one(
            "SELECT wert FROM stat_einstellung WHERE schluessel = 'intern.update_token'",
            &[],
        )
        .unwrap()
        .get(0);
    assert!(
        !wert.is_empty() && !wert.contains("ghp_geheim123"),
        "Der Token steht im Klartext in der Datenbank"
    );
    drop(dbc);
    // Ohne gefundenes Update lässt sich nichts installieren
    let (s, t) = http(port, "POST", "/api/update/installieren", Some("{}"));
    assert_eq!(s, 400, "{t}");
    let (s, t) = http(
        port,
        "PUT",
        "/api/update",
        Some(r#"{"repo":"","proxy":"","auto":false,"tokenLoeschen":true}"#),
    );
    assert_eq!(s, 200, "{t}");
    assert!(t.contains("\"tokenGesetzt\":false"), "{t}");
    let (s, _) = http(port, "GET", "/api/update/gibtesnicht", None);
    assert_eq!(s, 404);

    // ---------------- Absicherung ----------------
    // Jede Antwort trägt die Sicherheitsköpfe
    let t = roh_anfrage(port, "GET / HTTP/1.0\r\nHost: localhost\r\n\r\n");
    for kopf in [
        "X-Content-Type-Options: nosniff",
        "X-Frame-Options: DENY",
        "Content-Security-Policy: default-src 'self'",
        "Cross-Origin-Opener-Policy: same-origin",
        "Cross-Origin-Resource-Policy: same-origin",
        "Referrer-Policy: no-referrer",
    ] {
        assert!(t.contains(kopf), "{kopf} fehlt: {t}");
    }
    // Ohne Anmeldung antwortet der Server nicht unter einem fremden Namen (DNS-Rebinding)
    let t = roh_anfrage(
        port,
        "GET /api/meta HTTP/1.0\r\nHost: boese.example\r\n\r\n",
    );
    assert!(
        t.starts_with("HTTP/1.1 421") || t.starts_with("HTTP/1.0 421"),
        "{t}"
    );
    // Schreibende Anfrage, die der Browser als fremd kennzeichnet, trotz des eigenen Kopfs
    let t = roh_anfrage(port, "POST /api/cache/leeren HTTP/1.0\r\nHost: localhost\r\nX-DS-Anfrage: 1\r\nSec-Fetch-Site: cross-site\r\nContent-Length: 2\r\n\r\n{}");
    assert!(t.contains(" 403 "), "{t}");
    // ... und mit fremder Herkunft
    let t = roh_anfrage(port, "POST /api/cache/leeren HTTP/1.0\r\nHost: localhost\r\nX-DS-Anfrage: 1\r\nOrigin: http://boese.example\r\nContent-Length: 2\r\n\r\n{}");
    assert!(t.contains(" 403 "), "{t}");
    // Zu großer Inhalt wird abgelehnt, bevor er gelesen wird
    let t = roh_anfrage(port, "PUT /api/einstellungen HTTP/1.0\r\nHost: localhost\r\nX-DS-Anfrage: 1\r\nContent-Type: application/json\r\nContent-Length: 400000\r\n\r\n{");
    assert!(t.contains(" 413 "), "{t}");
    // Zeilenumbrüche im Pfad erzeugen keine eigenen Protokollzeilen
    let _ = roh_anfrage(
        port,
        "GET /api/x%0d%0a2026-01-01%2000:00:00%20[INFO]%20Gefälscht HTTP/1.0\r\nHost: localhost\r\n\r\n",
    );

    // ---------------- HTTPS: Zertifikat hochladen, einschalten, neu starten ----------------
    use base64::Engine;
    let ck = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
    let b64 = |t: String| base64::engine::general_purpose::STANDARD.encode(t.as_bytes());
    let (s, t) = http(
        port,
        "POST",
        "/api/https/datei",
        Some(&format!(
            r#"{{"art":"zertifikat","daten":"{}"}}"#,
            b64(ck.cert.pem())
        )),
    );
    assert_eq!(s, 200, "{t}");
    let (s, t) = http(
        port,
        "POST",
        "/api/https/datei",
        Some(&format!(
            r#"{{"art":"schluessel","daten":"{}"}}"#,
            b64(ck.signing_key.serialize_pem())
        )),
    );
    assert_eq!(s, 200, "{t}");
    let zert_pfad = ordner.join("zertifikate").join("server.pem");
    let key_pfad = ordner.join("zertifikate").join("server.key");
    assert!(zert_pfad.is_file() && key_pfad.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let modus = std::fs::metadata(&key_pfad).unwrap().permissions().mode() & 0o777;
        assert_eq!(modus, 0o600, "der private Schlüssel ist für andere lesbar");
        let modus = std::fs::metadata(ordner.join("drucker_db.json"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(modus, 0o600, "die Zugangsdaten sind für andere lesbar");
    }
    let https_port = freier_port();
    let einst = serde_json::json!({
        "modus": "datei", "port": https_port, "http": "parallel", "fingerabdruck": "", "dateiTyp": "pem",
        "pfxDatei": "", "pemZertifikat": zert_pfad.to_string_lossy(), "pemSchluessel": key_pfad.to_string_lossy()
    });
    let (s, t) = http(port, "PUT", "/api/https", Some(&einst.to_string()));
    assert_eq!(s, 200, "{t}");

    beenden(inst.kind.as_mut().unwrap(), &ordner);
    inst.kind = Some(
        Command::new(&exe)
            .arg("run")
            .args(db_args)
            .args([
                "--port",
                &port.to_string(),
                "--auth",
                "Keine",
                "--ohne-abfrage",
                "--nur-lokal",
            ])
            .stdout(std::fs::File::create(ordner.join("ausgabe.txt")).unwrap())
            .stderr(std::fs::File::create(ordner.join("fehler.txt")).unwrap())
            .spawn()
            .unwrap(),
    );
    warte_auf_port(port, inst.kind.as_mut().unwrap(), &ordner);
    warte_auf_port(https_port, inst.kind.as_mut().unwrap(), &ordner);

    let t = https(
        https_port,
        "GET /api/gesundheit HTTP/1.0\r\nHost: localhost\r\n\r\n",
    );
    assert!(t.contains(" 200 ") && t.contains("\"https\":true"), "{t}");
    // Die Oberfläche (rund 200 KB) kommt vollständig an
    let t = https(
        https_port,
        "GET /app.js HTTP/1.0\r\nHost: localhost\r\n\r\n",
    );
    assert!(
        t.contains(" 200 ") && t.trim_end().ends_with("})();"),
        "app.js unvollständig ({} Zeichen)",
        t.len()
    );
    // Schreiben über HTTPS
    let t = https(https_port, "POST /api/cache/leeren HTTP/1.0\r\nHost: localhost\r\nX-DS-Anfrage: 1\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}");
    assert!(t.contains(" 200 "), "{t}");
    // HTTP läuft daneben weiter
    let (s, t) = http(port, "GET", "/api/gesundheit", None);
    assert_eq!(s, 200, "{t}");
    // Klartext am HTTPS-Port erreicht den Server nicht
    let t = roh_anfrage(
        https_port,
        "GET /api/gesundheit HTTP/1.0\r\nHost: localhost\r\n\r\n",
    );
    assert!(!t.contains("\"ok\":true"), "{t}");

    // Das Protokoll enthält keine untergeschobene Zeile
    let logs = std::fs::read_dir(ordner.join("logs"))
        .unwrap()
        .flatten()
        .map(|e| std::fs::read_to_string(e.path()).unwrap_or_default())
        .collect::<String>();
    assert!(
        !logs
            .lines()
            .any(|z| z.starts_with("2026-01-01 00:00:00 [INFO] Gef")),
        "untergeschobene Protokollzeile"
    );

    // Sauber beenden über die Stopp-Datei
    beenden(inst.kind.as_mut().unwrap(), &ordner);
    inst.kind = None;
    drop(inst);
    a.batch_execute(&format!("DROP DATABASE IF EXISTS {dbname}"))
        .unwrap();
}
