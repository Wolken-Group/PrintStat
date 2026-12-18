//! Start und Betrieb des Servers: Datenbankverbindung, Schema, Listener (HTTP und HTTPS), Arbeitsfaeden, Hauptschleife.

use std::io::IsTerminal;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::args::Argumente;
use crate::cfg::{Verbindung, CFG};
use crate::https::HTTPS;
use crate::util::log;
use crate::web::Ctx;
use crate::{
    abfrage, annahme, bericht, db, druckbereinigung, druckserver, einst, hotcache, http, https,
    info, sammlung, util, zugang, Err, R, V,
};

pub struct ServerOptionen {
    pub db_server: String,
    pub db_port: u16,
    pub db_sslmode: String,
    pub database: String,
    pub credential_path: String,
    pub port: i64,
    pub auth: String,
    pub arbeiter: usize,
    pub nur_lokal: bool,
    pub ohne_https: bool,
    pub geraete_datei: String,
    pub profil_datei: String,
    pub ohne_abfrage: bool,
    pub ohne_druckserver: bool,
    pub administratoren: Vec<String>,
}

pub fn ssl_modus(a: &Argumente) -> R<String> {
    let m = a.text("dbsslmode", "prefer").to_lowercase();
    if !zugang::SSL_MODI.contains(&m.as_str()) {
        return Err(Err::user(format!(
            "--db-sslmode: erlaubt sind {}.",
            zugang::SSL_MODI.join(", ")
        )));
    }
    Ok(m)
}

impl ServerOptionen {
    pub fn aus_argumenten(a: &Argumente) -> R<ServerOptionen> {
        let db_server = a.text("dbserver", "");
        if db_server.is_empty() {
            return Err(Err::user("Bitte den Datenbankserver angeben: --db-server <Server> (siehe: printstat --hilfe)."));
        }
        let auth = a.text("auth", "Login");
        let auth = match auth.to_lowercase().as_str() {
            "keine" => "Keine".to_string(),
            // frühere Werte der C#-Fassung: wie Login behandeln, damit bestehende Aufgaben weiterlaufen
            "login" | "kerberos" | "negotiate" | "ntlm" => "Login".to_string(),
            _ => return Err(Err::user("--auth: erlaubt sind Login und Keine.")),
        };
        Ok(ServerOptionen {
            db_server,
            db_port: a.zahl("dbport", 5432, 1, 65535)? as u16,
            db_sslmode: ssl_modus(a)?,
            database: a.text("database", "drucker"),
            credential_path: a.text("credentialpath", &zugang::standard_pfad().to_string_lossy()),
            port: a.zahl("port", 0, 0, 65535)?,
            auth,
            arbeiter: a.zahl("arbeiter", 8, 1, 32)? as usize,
            nur_lokal: a.flag("nurlokal"),
            ohne_https: a.flag("ohnehttps"),
            geraete_datei: a.text("geraetedatei", ""),
            profil_datei: a.text("profildatei", ""),
            ohne_abfrage: a.flag("ohneabfrage"),
            ohne_druckserver: a.flag("ohnedruckserver"),
            administratoren: a.liste("administratoren"),
        })
    }
}

/// Ordner des Programms: Protokolle, Zertifikate, Sperr- und Stopp-Datei liegen daneben.
pub fn init_ordner() {
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|x| x.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."));
    let o = exe.to_string_lossy().to_string();
    *CFG.ordner.write().unwrap() = o.clone();
    *CFG.log_ordner.write().unwrap() = exe.join("logs").to_string_lossy().to_string();
    *CFG.cert_ordner.write().unwrap() = exe.join("zertifikate").to_string_lossy().to_string();
}

pub fn stop_datei() -> PathBuf {
    Path::new(&CFG.ordner()).join("server.stop")
}

pub fn rechnername() -> String {
    for k in ["COMPUTERNAME", "HOSTNAME"] {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() {
                return v.trim().to_string();
            }
        }
    }
    if let Ok(t) = std::fs::read_to_string("/etc/hostname") {
        if !t.trim().is_empty() {
            return t.trim().to_string();
        }
    }
    std::process::Command::new(crate::util::systemprogramm("hostname"))
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "localhost".into())
}

pub fn konto_name() -> String {
    let mut u = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_default();
    if u.is_empty() {
        u = std::process::Command::new(crate::util::systemprogramm("whoami"))
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
    }
    let d = std::env::var("USERDOMAIN").unwrap_or_default();
    if !d.is_empty() && !u.is_empty() {
        format!("{}\\{}", d, u)
    } else if u.is_empty() {
        "unbekannt".into()
    } else {
        u
    }
}

/// Zugangsdaten lesen (oder beim ersten Start in der Konsole erfragen), Verbindung aufbauen und pruefen
pub fn db_verbinden(
    server: &str,
    port: u16,
    database: &str,
    cred_pfad: &str,
    sslmode: &str,
    abfragen_erlaubt: bool,
) -> R<()> {
    let pfad = Path::new(cred_pfad);
    let z = if pfad.exists() {
        zugang::lesen(pfad)?
    } else if abfragen_erlaubt && std::io::stdin().is_terminal() {
        let z = zugang::abfragen("drucker_server", &format!("Die Zugangsdaten zur Datenbank {} auf {} fehlen. Sie werden jetzt abgefragt und geschuetzt in {} abgelegt.", database, server, cred_pfad))?;
        zugang::test_verbindung(&z, server, port, database, sslmode).map_err(|e| {
            Err::user(format!(
                "Die Anmeldung an der Datenbank ist fehlgeschlagen: {}",
                e.msg
            ))
        })?;
        zugang::schreiben(pfad, &z.benutzer, &z.kennwort)?;
        log::info(&format!(
            "Die Zugangsdaten wurden in {} gespeichert.",
            cred_pfad
        ));
        z
    } else {
        return Err(Err::user(format!(
            "Die Zugangsdaten {} fehlen. Bitte anlegen: printstat set-zugang --db-server {} ...",
            cred_pfad, server
        )));
    };
    *CFG.verbindung.write().unwrap() = Verbindung {
        server: server.into(),
        port,
        database: database.into(),
        benutzer: z.benutzer.clone(),
        kennwort: z.kennwort.clone(),
        sslmode: sslmode.into(),
    };
    db::scalar_l0("SELECT 1").map_err(|e| {
        Err::user(format!(
            "Die Verbindung zur Datenbank {} auf {} ist fehlgeschlagen: {}",
            database, server, e.msg
        ))
    })?;
    Ok(())
}

/// Hinweis im Protokoll, wenn die Verbindung zur Datenbank ueber das Netz geht und der Server nicht geprueft wird
/// (--db-sslmode disable, allow, prefer, require): Dann sind Mitlesen oder ein untergeschobener Datenbankserver moeglich.
fn db_tls_hinweis(server: &str, sslmode: &str) {
    let s = server.trim().to_lowercase();
    let lokal = s == "localhost"
        || s.starts_with('/')
        || s.parse::<std::net::IpAddr>()
            .map(|ip| ip.is_loopback())
            .unwrap_or(false);
    if lokal || sslmode == "verify-ca" || sslmode == "verify-full" {
        return;
    }
    let was = match sslmode {
        "disable" => "ist unverschluesselt",
        "require" => "ist verschluesselt, das Zertifikat des Datenbankservers wird aber nicht geprueft",
        _ => "wird nur verschluesselt, wenn der Datenbankserver es anbietet, und sein Zertifikat wird nicht geprueft",
    };
    log::warn(&format!("Datenbank: Die Verbindung zu {} {} (--db-sslmode {}). Empfohlen ist --db-sslmode verify-full mit einem Zertifikat, dem dieser Rechner vertraut.", server, was, sslmode));
}

/// Sperrdatei je Port: verhindert, dass zwei Server denselben Port bedienen.
fn instanz_sperre(port: i64) -> R<std::fs::File> {
    let pfad = Path::new(&CFG.ordner()).join(format!("server_{}.lock", port));
    let f = std::fs::File::options()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(&pfad)
        .map_err(|e| {
            Err::user(format!(
                "Die Sperrdatei {} ist nicht benutzbar: {}",
                pfad.display(),
                e
            ))
        })?;
    if f.try_lock().is_err() {
        return Err(Err::user(format!(
            "Auf Port {} laeuft bereits ein PrintStat-Server.",
            port
        )));
    }
    Ok(f)
}

/// Der HTTP-Server selbst lauscht nur auf der Schleifenadresse (freier Port). Von aussen erreichbar sind die
/// Annahmestellen (annahme.rs); sie reichen die Verbindungen der Clients hierher durch.
fn innerer_server() -> Result<(Arc<tiny_http::Server>, std::net::SocketAddr), String> {
    let srv = tiny_http::Server::http("127.0.0.1:0").map_err(|e| e.to_string())?;
    let adresse = srv
        .server_addr()
        .to_ip()
        .ok_or("Der innere HTTP-Server hat keine Adresse.")?;
    Ok((Arc::new(srv), adresse))
}

fn arbeiter_starten(nr: usize, srv: Arc<tiny_http::Server>) -> JoinHandle<()> {
    std::thread::Builder::new()
        .name(format!("arbeiter-{}", nr))
        .spawn(move || {
            while !CFG.stopped() {
                match srv.recv_timeout(Duration::from_millis(500)) {
                    Ok(Some(req)) => {
                        // Anfragen, die nicht ueber die Annahme kamen, weist Ctx::neu ab
                        let Some(ctx) = Ctx::neu(req) else {
                            continue;
                        };
                        if let Err(p) =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                http::anfrage(ctx)
                            }))
                        {
                            let t = p
                                .downcast_ref::<&str>()
                                .map(|x| x.to_string())
                                .or_else(|| p.downcast_ref::<String>().cloned())
                                .unwrap_or_else(|| "unbekannt".into());
                            log::fehler(&format!("Unerwarteter Fehler in einer Anfrage: {}", t));
                            db::close();
                        }
                    }
                    Ok(None) => {}
                    Err(e) => {
                        if !CFG.stopped() {
                            log::warn(&format!("Der Listener meldet einen Fehler: {}", e));
                            std::thread::sleep(Duration::from_millis(200));
                        }
                    }
                }
            }
            db::close();
        })
        .expect("Arbeitsfaden")
}

pub fn run(o: ServerOptionen) -> R<()> {
    init_ordner();
    let _ = std::fs::remove_file(stop_datei());
    util::ordner_privat_anlegen(Path::new(&CFG.log_ordner()));
    CFG.stop.store(false, Ordering::SeqCst);
    let _ = ctrlc::set_handler(|| {
        CFG.stop.store(true, Ordering::SeqCst);
    });

    log::info(&format!(
        "{} {} startet (Konto {}).",
        info::PRODUKT,
        info::VERSION,
        konto_name()
    ));
    crate::update::beim_start();
    log::info(&format!(
        "Datenbank: {} auf {}:{}",
        o.database, o.db_server, o.db_port
    ));
    if o.auth == "Keine" {
        log::warn("Anmeldung ist AUS (--auth Keine): Jeder, der die Adresse erreicht, hat Administratorrechte. Nur fuer Tests verwenden.");
    }
    *CFG.auth.write().unwrap() = o.auth.clone();

    db_verbinden(
        &o.db_server,
        o.db_port,
        &o.database,
        &o.credential_path,
        &o.db_sslmode,
        true,
    )?;
    let fehlend = einst::fehlende_quell_tabellen()?;
    if !fehlend.is_empty() {
        log::info(&format!(
            "Fehlende Tabellen ({}) werden angelegt.",
            fehlend.join(", ")
        ));
        einst::init_agent_schema()?;
        let noch = einst::fehlende_quell_tabellen()?;
        if !noch.is_empty() {
            return Err(Err::user(format!("Diese Tabellen fehlen weiterhin: {}. Bitte schema.sql mit einem Administratorkonto einspielen.", noch.join(", "))));
        }
    }
    einst::init_stat_schema()?;
    if !o.administratoren.is_empty() {
        einst::set(
            "server.admins",
            &o.administratoren.join("\n"),
            "Startparameter",
        )?;
    }
    if let Some(h) = einst::schreibrechte_hinweis() {
        log::warn(&h);
    }
    if o.auth == "Login" && !einst::get_bool("login.zertifikat_pruefen") {
        log::warn("Anmeldung: Das Zertifikat des Domaenencontrollers wird nicht geprueft. Ein Angreifer im Netz koennte sich als Domaenencontroller ausgeben und Kennwoerter mitlesen. Einstellungen > Anmeldung: Verbindung pruefen und \"Zertifikat des Domaenencontrollers pruefen\" einschalten.");
    }
    db_tls_hinweis(&o.db_server, &o.db_sslmode);
    abfrage::init_abfrage_daten(&o.geraete_datei, &o.profil_datei)?;
    if let Err(e) = abfrage::profile_ohne_web_umstellen() {
        log::warn(&format!(
            "Die SNMP-Profile konnten nicht auf reines SNMP umgestellt werden: {}",
            e.msg
        ));
    }
    if let Err(e) = einst::update_zaehler_vorschlaege() {
        log::warn(&format!(
            "Die Zaehlervorschlaege konnten nicht aktualisiert werden: {}",
            e.msg
        ));
    }
    log::alte_loeschen(einst::get_int("allgemein.log_tage", 30));

    let port = if o.port > 0 {
        o.port
    } else {
        einst::get_int("server.port", 8080)
    };
    if !(1..=65535).contains(&port) {
        return Err(Err::user(format!("Der Port {} ist ungueltig.", port)));
    }
    CFG.port.store(port, Ordering::SeqCst);
    let _sperre = instanz_sperre(port)?;

    // HTTPS vorbereiten
    https::init("");
    if o.ohne_https {
        HTTPS.set("Abgeschaltet", V::from("Mit --ohne-https gestartet."));
    }
    let ip = if o.nur_lokal { "127.0.0.1" } else { "0.0.0.0" };
    let (srv, innen) = innerer_server()
        .map_err(|e| Err::user(format!("Der HTTP-Server laesst sich nicht starten: {}", e)))?;
    annahme::starten(
        &format!("{}:{}", ip, port),
        None,
        innen,
        annahme::Grenzen::default(),
    )
    .map_err(|e| {
        Err::user(format!(
            "Der Port {} laesst sich nicht oeffnen: {}",
            port, e
        ))
    })?;
    let mut https_laeuft = false;
    let mut https_port = 0;
    if !o.ohne_https && HTTPS.b("Gewuenscht") && HTTPS.b("Bereit") {
        https_port = HTTPS.l("Port");
        match https::tls_fuer_zugriff() {
            Some(konfig) => match annahme::starten(
                &format!("{}:{}", ip, https_port),
                Some(konfig),
                innen,
                annahme::Grenzen::default(),
            ) {
                Ok(_) => {
                    https_laeuft = true;
                    HTTPS.set("PrefixAktiv", V::from(true));
                    HTTPS.set("Aktiv", V::from(true));
                }
                Err(e) => {
                    let t = format!(
                        "Der HTTPS-Port {} laesst sich nicht oeffnen: {}",
                        https_port, e
                    );
                    log::warn(&format!("{} Der Server laeuft nur mit HTTP.", t));
                    HTTPS.set("Fehler", V::from(t));
                }
            },
            None => log::warn("HTTPS: kein Zertifikat geladen. Der Server laeuft nur mit HTTP."),
        }
    }
    let rn = rechnername();
    log::info(&format!(
        "Lauscht auf http://{}:{}/{}",
        ip,
        port,
        if https_laeuft {
            format!(" und https://{}:{}/", ip, https_port)
        } else {
            String::new()
        }
    ));
    log::info(&format!(
        "Oeffnen im Browser: {}://{}:{}/",
        if https_laeuft && o.nur_lokal {
            "https"
        } else {
            "http"
        },
        if o.nur_lokal {
            "localhost".to_string()
        } else {
            rn
        },
        if https_laeuft && o.nur_lokal {
            https_port
        } else {
            port
        }
    ));

    // Arbeitsfaeden (HTTP und HTTPS teilen sich den HTTP-Server; mit HTTPS gibt es entsprechend mehr)
    let anzahl = if https_laeuft {
        o.arbeiter + o.arbeiter.div_ceil(2).max(2)
    } else {
        o.arbeiter
    };
    let mut faeden: Vec<(JoinHandle<()>, usize)> = Vec::new();
    for i in 0..anzahl {
        faeden.push((arbeiter_starten(i, srv.clone()), i));
    }
    sammlung::init(o.ohne_abfrage);
    druckserver::init(o.ohne_druckserver);
    druckbereinigung::init(o.ohne_druckserver);
    hotcache::starten();
    println!(
        "Beenden: Strg+C oder die Datei {} anlegen.",
        stop_datei().display()
    );

    // Hauptschleife, einmal je Sekunde
    let mut neustarts = 0;
    let mut letzte_aufraeum = util::heute();
    let mut naechster_plan = Instant::now() + Duration::from_secs(20);
    while !CFG.stopped() {
        std::thread::sleep(Duration::from_secs(1));
        if stop_datei().exists() {
            log::info("Die Stopp-Datei wurde gefunden. Der Server wird beendet.");
            CFG.stop.store(true, Ordering::SeqCst);
            break;
        }
        for f in faeden.iter_mut() {
            if f.0.is_finished() && !CFG.stopped() {
                neustarts += 1;
                if neustarts > 50 {
                    log::fehler(
                        "Die Arbeitsfaeden sind zu oft ausgefallen. Der Server wird beendet.",
                    );
                    CFG.stop.store(true, Ordering::SeqCst);
                    break;
                }
                log::warn("Ein Arbeitsfaden ist ausgefallen und wird neu gestartet.");
                f.0 = arbeiter_starten(f.1, srv.clone());
            }
        }
        let t = std::panic::catch_unwind(|| {
            sammlung::takt();
            druckserver::takt();
            druckbereinigung::takt();
        });
        if t.is_err() {
            log::fehler(
                "Fehler in der Hintergrundarbeit (Abfrage, Druckserver oder Druckbereinigung).",
            );
            db::close();
        }
        let heute = util::heute();
        if heute != letzte_aufraeum {
            letzte_aufraeum = heute;
            log::alte_loeschen(einst::get_int("allgemein.log_tage", 30));
        }
        if Instant::now() >= naechster_plan {
            naechster_plan = Instant::now() + Duration::from_secs(30);
            if std::panic::catch_unwind(bericht::planer).is_err() {
                log::fehler("Fehler im Berichtsplaner.");
                db::close();
            }
        }
    }

    // Ende
    CFG.stop.store(true, Ordering::SeqCst);
    log::info("Der Server wird beendet ...");
    let frist = Instant::now() + Duration::from_secs(10);
    for f in faeden {
        while !f.0.is_finished() && Instant::now() < frist {
            std::thread::sleep(Duration::from_millis(100));
        }
        if f.0.is_finished() {
            let _ = f.0.join();
        }
    }
    annahme::alle_schliessen();
    hotcache::stop();
    sammlung::stop();
    druckbereinigung::stop();
    druckserver::stop();
    db::close();
    drop(srv);
    let _ = std::fs::remove_file(stop_datei());
    log::info("Server beendet.");
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn hinweis_zur_datenbankverbindung() {
        // Nur ein Rauchtest: Die Funktion darf bei keiner Kombination scheitern
        for server in [
            "localhost",
            "127.0.0.1",
            "/var/run/postgresql",
            "db01.example",
        ] {
            for modus in [
                "disable",
                "allow",
                "prefer",
                "require",
                "verify-ca",
                "verify-full",
            ] {
                super::db_tls_hinweis(server, modus);
            }
        }
    }
}
