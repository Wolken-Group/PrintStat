//! Befehle fuer Einrichtung und Betrieb: install, uninstall, set-zugang, set-druckserver.
//! Windows: geplante Aufgabe (SYSTEM) und Firewallregel. Linux: systemd-Dienst.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::time::Duration;

use crate::args::Argumente;
use crate::cfg::CFG;
use crate::server::{self, init_ordner, rechnername, stop_datei};
use crate::{bail, https, info, zugang, Err, R};

pub fn zeile(t: &str) {
    println!("{}", t);
}

pub fn warnung(t: &str) {
    println!("WARNUNG: {}", t);
}

pub fn markiert(stufe: &str, t: &str) {
    println!("[{}] {}", stufe, t);
}

/// Programm ausfuehren: (Rueckgabecode, Ausgabe aus stdout und stderr)
pub fn befehl(programm: &str, args: &[&str]) -> (i32, String) {
    match std::process::Command::new(crate::util::systemprogramm(programm))
        .args(args)
        .output()
    {
        Ok(o) => {
            let mut t = String::from_utf8_lossy(&o.stdout).to_string();
            t.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.code().unwrap_or(-1), t)
        }
        Err(e) => (
            -1,
            format!("{} konnte nicht gestartet werden: {}", programm, e),
        ),
    }
}

pub fn nur_admin() -> R<()> {
    if !https::prozess_erhoeht() {
        if cfg!(windows) {
            bail!("Dieser Befehl braucht Administratorrechte. Bitte die Eingabeaufforderung oder PowerShell \"Als Administrator ausfuehren\".");
        }
        bail!("Dieser Befehl braucht root-Rechte. Bitte mit sudo ausfuehren.");
    }
    Ok(())
}

pub fn exe_pfad() -> String {
    std::env::current_exe()
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default()
}

pub fn version() -> i32 {
    println!("{} {}", info::PRODUKT, info::VERSION);
    println!("{}", info::COPYRIGHT);
    println!("{}", info::LIZENZ_KURZ);
    0
}

#[cfg(windows)]
fn xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Argument fuer die Kommandozeile (in Anfuehrungszeichen, wenn noetig)
pub fn argument(s: &str) -> String {
    if !s.is_empty()
        && !s
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\'')
    {
        return s.to_string();
    }
    format!("\"{}\"", s.replace('"', "\\\""))
}

// ---------------------------- Dienst: Windows (Aufgabenplanung) und Linux (systemd) ----------------------------
pub struct DienstInfo {
    pub existiert: bool,
    pub laeuft: bool,
    pub konto: String,
}

#[cfg(windows)]
mod dienst {
    use super::*;

    fn ps(skript: &str) -> (i32, String) {
        befehl(
            "powershell.exe",
            &[
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                skript,
            ],
        )
    }

    pub fn info(name: &str) -> DienstInfo {
        let n = name.replace('\'', "''");
        let (_, aus) = ps(&format!("$t = Get-ScheduledTask -TaskName '{}' -ErrorAction SilentlyContinue; if ($t) {{ $t.State.ToString() + '|' + $t.Principal.UserId }}", n));
        let aus = aus.trim().to_string();
        if aus.is_empty() || !aus.contains('|') {
            return DienstInfo {
                existiert: false,
                laeuft: false,
                konto: String::new(),
            };
        }
        let (st, k) = aus.split_once('|').unwrap();
        DienstInfo {
            existiert: true,
            laeuft: st.trim().eq_ignore_ascii_case("Running"),
            konto: k.trim().to_string(),
        }
    }

    pub fn anlegen(
        name: &str,
        exe: &str,
        args: &str,
        ordner: &str,
        beschreibung: &str,
        _benutzer: &str,
    ) -> R<()> {
        let x = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n  <RegistrationInfo><Description>{}</Description></RegistrationInfo>\r\n  <Triggers><BootTrigger><Enabled>true</Enabled><Delay>PT1M</Delay></BootTrigger></Triggers>\r\n  <Principals><Principal id=\"Author\"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>\r\n  <Settings>\r\n    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n    <AllowHardTerminate>true</AllowHardTerminate>\r\n    <StartWhenAvailable>true</StartWhenAvailable>\r\n    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>\r\n    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n    <Enabled>true</Enabled>\r\n    <Hidden>false</Hidden>\r\n    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>\r\n    <RestartOnFailure><Interval>PT5M</Interval><Count>999</Count></RestartOnFailure>\r\n  </Settings>\r\n  <Actions Context=\"Author\"><Exec><Command>{}</Command><Arguments>{}</Arguments><WorkingDirectory>{}</WorkingDirectory></Exec></Actions>\r\n</Task>",
            xml(beschreibung),
            xml(exe),
            xml(args),
            xml(ordner)
        );
        let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
        for u in x.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let tmp =
            std::env::temp_dir().join(format!("printstat-aufgabe-{}.xml", std::process::id()));
        std::fs::write(&tmp, bytes).map_err(|e| {
            Err::user(format!(
                "Die Aufgabendatei konnte nicht geschrieben werden: {}",
                e
            ))
        })?;
        let (code, aus) = befehl(
            "schtasks.exe",
            &["/Create", "/TN", name, "/XML", &tmp.to_string_lossy(), "/F"],
        );
        let _ = std::fs::remove_file(&tmp);
        if code != 0 {
            bail!(
                "Die Aufgabe '{}' konnte nicht angelegt werden: {}",
                name,
                aus.trim()
            );
        }
        Ok(())
    }

    /// Einmalige Aufgabe ohne Ausloeser (nur auf Abruf, SYSTEM), die `exe` mit `args` ausfuehrt, und sie sofort starten.
    /// Sie laeuft unabhaengig von der Aufgabe des Servers, damit sie dessen Beenden ueberlebt.
    pub fn hilfsaufgabe(name: &str, exe: &str, args: &str, ordner: &str) -> R<()> {
        let x = format!(
            "<?xml version=\"1.0\" encoding=\"UTF-16\"?>\r\n<Task version=\"1.2\" xmlns=\"http://schemas.microsoft.com/windows/2004/02/mit/task\">\r\n  <RegistrationInfo><Description>{}</Description></RegistrationInfo>\r\n  <Triggers/>\r\n  <Principals><Principal id=\"Author\"><UserId>S-1-5-18</UserId><RunLevel>HighestAvailable</RunLevel></Principal></Principals>\r\n  <Settings>\r\n    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>\r\n    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>\r\n    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>\r\n    <AllowHardTerminate>true</AllowHardTerminate>\r\n    <AllowStartOnDemand>true</AllowStartOnDemand>\r\n    <Enabled>true</Enabled>\r\n    <Hidden>true</Hidden>\r\n    <ExecutionTimeLimit>PT30M</ExecutionTimeLimit>\r\n  </Settings>\r\n  <Actions Context=\"Author\"><Exec><Command>{}</Command><Arguments>{}</Arguments><WorkingDirectory>{}</WorkingDirectory></Exec></Actions>\r\n</Task>",
            xml("Einmaliger Austausch des Programms bei einem Update"),
            xml(exe),
            xml(args),
            xml(ordner)
        );
        let mut bytes: Vec<u8> = vec![0xFF, 0xFE];
        for u in x.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        let tmp =
            std::env::temp_dir().join(format!("printstat-hilfsaufgabe-{}.xml", std::process::id()));
        std::fs::write(&tmp, bytes).map_err(|e| {
            Err::user(format!(
                "Die Aufgabendatei konnte nicht geschrieben werden: {}",
                e
            ))
        })?;
        let (code, aus) = befehl(
            "schtasks.exe",
            &["/Create", "/TN", name, "/XML", &tmp.to_string_lossy(), "/F"],
        );
        let _ = std::fs::remove_file(&tmp);
        if code != 0 {
            bail!(
                "Die Aufgabe '{}' konnte nicht angelegt werden: {}",
                name,
                aus.trim()
            );
        }
        starten(name)
    }

    pub fn starten(name: &str) -> R<()> {
        let (c, a) = befehl("schtasks.exe", &["/Run", "/TN", name]);
        if c != 0 {
            bail!(
                "Die Aufgabe '{}' liess sich nicht starten: {}",
                name,
                a.trim()
            );
        }
        Ok(())
    }

    pub fn anhalten(name: &str) {
        let _ = befehl("schtasks.exe", &["/End", "/TN", name]);
    }

    pub fn entfernen(name: &str) {
        let _ = befehl("schtasks.exe", &["/Delete", "/TN", name, "/F"]);
    }

    pub fn firewall_anlegen(regel: &str, port: i64) -> bool {
        firewall_entfernen(regel);
        let (c, a) = befehl(
            "netsh.exe",
            &[
                "advfirewall",
                "firewall",
                "add",
                "rule",
                &format!("name={}", regel),
                "dir=in",
                "action=allow",
                "protocol=TCP",
                &format!("localport={}", port),
                "profile=domain,private",
            ],
        );
        if c != 0 {
            warnung(&format!(
                "Die Firewallregel '{}' konnte nicht angelegt werden: {}",
                regel,
                a.trim()
            ));
        }
        c == 0
    }

    pub fn firewall_entfernen(regel: &str) {
        let _ = befehl(
            "netsh.exe",
            &[
                "advfirewall",
                "firewall",
                "delete",
                "rule",
                &format!("name={}", regel),
            ],
        );
    }
}

#[cfg(not(windows))]
mod dienst {
    use super::*;

    fn unit_pfad(name: &str) -> String {
        format!("/etc/systemd/system/{}.service", name)
    }

    pub fn info(name: &str) -> DienstInfo {
        let p = unit_pfad(name);
        let existiert = Path::new(&p).exists();
        if !existiert {
            return DienstInfo {
                existiert: false,
                laeuft: false,
                konto: String::new(),
            };
        }
        let laeuft = befehl("systemctl", &["is-active", name]).1.trim() == "active";
        let konto = std::fs::read_to_string(&p)
            .ok()
            .and_then(|t| {
                t.lines()
                    .find_map(|l| l.strip_prefix("User=").map(|x| x.trim().to_string()))
            })
            .unwrap_or_else(|| "root".into());
        DienstInfo {
            existiert,
            laeuft,
            konto,
        }
    }

    pub fn anlegen(
        name: &str,
        exe: &str,
        args: &str,
        ordner: &str,
        beschreibung: &str,
        benutzer: &str,
    ) -> R<()> {
        let u = systemd_einheit(exe, args, ordner, beschreibung, benutzer);
        std::fs::write(unit_pfad(name), u).map_err(|e| {
            Err::user(format!(
                "Die Dienstdatei {} konnte nicht geschrieben werden: {}",
                unit_pfad(name),
                e
            ))
        })?;
        let (c, a) = befehl("systemctl", &["daemon-reload"]);
        if c != 0 {
            bail!("systemctl daemon-reload ist fehlgeschlagen: {}", a.trim());
        }
        let _ = befehl("systemctl", &["enable", name]);
        Ok(())
    }

    pub fn starten(name: &str) -> R<()> {
        let (c, a) = befehl("systemctl", &["restart", name]);
        if c != 0 {
            bail!(
                "Der Dienst '{}' liess sich nicht starten: {}",
                name,
                a.trim()
            );
        }
        Ok(())
    }

    pub fn anhalten(name: &str) {
        let _ = befehl("systemctl", &["stop", name]);
    }

    pub fn entfernen(name: &str) {
        let _ = befehl("systemctl", &["disable", name]);
        let _ = std::fs::remove_file(unit_pfad(name));
        let _ = befehl("systemctl", &["daemon-reload"]);
    }

    pub fn hilfsaufgabe(_name: &str, _exe: &str, _args: &str, _ordner: &str) -> R<()> {
        bail!("Die Hilfsaufgabe fuer das Update gibt es nur unter Windows.")
    }

    pub fn firewall_anlegen(_regel: &str, _port: i64) -> bool {
        false
    }

    pub fn firewall_entfernen(_regel: &str) {}
}

// Zugriffe fuer die Aktualisierung (update.rs)
pub fn dienst_info(name: &str) -> DienstInfo {
    dienst::info(name)
}

pub fn dienst_starten(name: &str) -> R<()> {
    dienst::starten(name)
}

pub fn dienst_entfernen(name: &str) {
    dienst::entfernen(name)
}

pub fn hilfsaufgabe_starten(name: &str, exe: &str, args: &str, ordner: &str) -> R<()> {
    dienst::hilfsaufgabe(name, exe, args, ordner)
}

/// Inhalt der systemd-Einheit. Der Dienst laeuft abgeschottet: Er darf nur in seinen eigenen Ordner schreiben (Protokolle,
/// Zertifikate, Schluessel- und Sperrdateien), das uebrige Dateisystem ist schreibgeschuetzt, neue Dateien sind nur fuer
/// das Dienstkonto lesbar (UMask), und er kann keine weiteren Rechte erlangen. Ohne --dienst-benutzer laeuft er als root,
/// behaelt dann aber nur die Rechte, die er braucht (Ports unter 1024, Zugriff auf Dateien anderer Besitzer).
#[cfg(not(windows))]
pub fn systemd_einheit(
    exe: &str,
    args: &str,
    ordner: &str,
    beschreibung: &str,
    benutzer: &str,
) -> String {
    // Pfade mit Leerzeichen in Anfuehrungszeichen setzen (systemd trennt sonst an den Leerzeichen)
    let q = |p: &str| -> String {
        if p.chars().any(|c| c.is_whitespace()) {
            format!("\"{}\"", p.replace('"', "\\\""))
        } else {
            p.to_string()
        }
    };
    let mut u = String::new();
    u.push_str(&format!(
        "[Unit]\nDescription={}\nAfter=network-online.target\nWants=network-online.target\n\n",
        beschreibung
    ));
    u.push_str(&format!(
        "[Service]\nType=simple\nWorkingDirectory={}\nExecStart={} {}\nRestart=always\nRestartSec=300\n",
        ordner,
        q(exe),
        args
    ));
    if !benutzer.is_empty() {
        u.push_str(&format!("User={}\n", benutzer));
    }
    u.push_str("\n# Absicherung\nUMask=0077\nNoNewPrivileges=true\nPrivateTmp=true\nPrivateDevices=true\nProtectSystem=strict\n");
    u.push_str(&format!("ReadWritePaths={}\n", q(ordner)));
    // Liegt das Programm im Bereich eines Benutzers, muss dieser Bereich beschreibbar bleiben
    let im_benutzerbereich = ["/home", "/root", "/run/user"]
        .iter()
        .any(|b| ordner == *b || ordner.starts_with(&format!("{}/", b)));
    if !im_benutzerbereich {
        u.push_str("ProtectHome=read-only\n");
    }
    u.push_str("ProtectKernelTunables=true\nProtectKernelModules=true\nProtectKernelLogs=true\nProtectControlGroups=true\nProtectClock=true\nProtectHostname=true\n");
    u.push_str("RestrictSUIDSGID=true\nRestrictRealtime=true\nRestrictNamespaces=true\nLockPersonality=true\nMemoryDenyWriteExecute=true\n");
    u.push_str("RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK\nSystemCallArchitectures=native\nSystemCallFilter=@system-service\nSystemCallErrorNumber=EPERM\n");
    if benutzer.is_empty() {
        u.push_str("CapabilityBoundingSet=CAP_NET_BIND_SERVICE CAP_DAC_OVERRIDE CAP_DAC_READ_SEARCH CAP_FOWNER CAP_CHOWN\n");
    } else {
        u.push_str("CapabilityBoundingSet=CAP_NET_BIND_SERVICE\nAmbientCapabilities=CAP_NET_BIND_SERVICE\n");
    }
    u.push_str("\n[Install]\nWantedBy=multi-user.target\n");
    u
}

/// Laufenden Server ueber die Stopp-Datei beenden (bis zu 30 Sekunden), sonst den Dienst hart anhalten
pub fn server_beenden(name: &str) {
    let t = dienst::info(name);
    if !t.existiert || !t.laeuft {
        return;
    }
    zeile("Der Server laeuft. Er wird beendet (bis zu 30 Sekunden) ...");
    let _ = std::fs::write(stop_datei(), "stop");
    let mut laeuft = true;
    for _ in 0..6 {
        std::thread::sleep(Duration::from_secs(5));
        laeuft = dienst::info(name).laeuft;
        if !laeuft {
            break;
        }
    }
    if laeuft {
        zeile("Der Server reagiert nicht. Der Dienst wird hart angehalten.");
        dienst::anhalten(name);
        std::thread::sleep(Duration::from_secs(2));
    }
    let _ = std::fs::remove_file(stop_datei());
}

/// Wartet, bis der Server auf dem Port antwortet.
pub fn warte_auf_server(port: i64, versuche: u32) -> bool {
    for _ in 0..versuche {
        std::thread::sleep(Duration::from_secs(5));
        if let Ok(mut s) = TcpStream::connect_timeout(
            &format!("127.0.0.1:{}", port).parse().unwrap(),
            Duration::from_secs(5),
        ) {
            let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
            let _ = s.write_all(
                b"GET /api/gesundheit HTTP/1.0\r\nHost: localhost\r\nConnection: close\r\n\r\n",
            );
            let mut t = String::new();
            let mut buf = [0u8; 512];
            if let Ok(n) = s.read(&mut buf) {
                t.push_str(&String::from_utf8_lossy(&buf[..n]));
            }
            if t.starts_with("HTTP/1.1 200") || t.starts_with("HTTP/1.0 200") {
                return true;
            }
        }
    }
    false
}

pub fn letzte_logzeilen(anzahl: usize) {
    let datei = Path::new(&CFG.log_ordner()).join(format!(
        "server_{}.log",
        chrono::Local::now().format("%Y-%m-%d")
    ));
    if let Ok(t) = std::fs::read_to_string(&datei) {
        let z: Vec<&str> = t.lines().collect();
        zeile(&format!("Letzte Zeilen aus {}:", datei.display()));
        for l in &z[z.len().saturating_sub(anzahl)..] {
            zeile(&format!("  {}", l));
        }
    }
}

fn dienst_name(a: &Argumente) -> String {
    a.text("taskname", &a.text("dienstname", "DruckerServer"))
}

// ---------------------------- set-zugang ----------------------------
/// printstat set-zugang [--credential-path ..] [--db-benutzer ..] [--task-name ..] [--neu-starten]
pub fn set_zugang(a: &Argumente) -> R<i32> {
    init_ordner();
    let cred_pfad = a.text("credentialpath", &zugang::standard_pfad().to_string_lossy());
    let name = dienst_name(a);
    let z = zugang::abfragen(
        &a.text("dbbenutzer", "drucker_server"),
        "Zugangsdaten der PostgreSQL-Datenbank (werden geschuetzt neben dem Programm gespeichert)",
    )?;
    if a.hat("dbserver") {
        let port = a.zahl("dbport", 5432, 1, 65535)? as u16;
        zeile("Pruefe die Verbindung ...");
        zugang::test_verbindung(
            &z,
            &a.text("dbserver", ""),
            port,
            &a.text("database", "drucker"),
            &server::ssl_modus(a)?,
        )
        .map_err(|e| Err::user(format!("Verbindung fehlgeschlagen: {}", e.msg)))?;
        zeile("Verbindung in Ordnung.");
    }
    zugang::schreiben(Path::new(&cred_pfad), &z.benutzer, &z.kennwort)?;
    zeile(&format!("Fertig: {} wurde angelegt.", cred_pfad));
    zeile("Hinweis: SMTP-Kennwort, Kennwort der PFX-Datei und Geraete-PINs sind an den Schluessel dieses Rechners gebunden. Wurde die Datei fuer einen anderen Rechner angelegt, diese Werte in der Weboberflaeche neu eingeben.");
    let t = dienst::info(&name);
    if a.flag("neustarten") {
        if !t.existiert {
            warnung(&format!(
                "Den Dienst '{}' gibt es nicht. Den Server bitte selbst neu starten.",
                name
            ));
        } else {
            nur_admin()?;
            server_beenden(&name);
            dienst::starten(&name)?;
            zeile(&format!("Der Dienst '{}' wurde gestartet.", name));
        }
    } else if t.existiert {
        zeile(&format!("Zum Uebernehmen den Server neu starten (Dienst '{}' beenden und starten, oder diesen Befehl mit --neu-starten ausfuehren).", name));
    }
    Ok(0)
}

// ---------------------------- install ----------------------------
/// printstat install --db-server db01 [--db-port 5432] [--db-sslmode prefer] [--database drucker] [--port 8080] [--https-port 8443]
///     [--auth Login|Keine] [--arbeiter 8] [--nur-lokal] [--db-zugang-neu] [--ohne-verbindungstest] [--ohne-firewall] [--task-name DruckerServer] [--dienst-benutzer name]
pub fn install(a: &Argumente) -> R<i32> {
    init_ordner();
    nur_admin()?;
    let db_server = a.text("dbserver", "");
    if db_server.is_empty() {
        bail!("Bitte den Datenbankserver angeben: printstat install --db-server <Server>");
    }
    let db_port = a.zahl("dbport", 5432, 1, 65535)?;
    let sslmode = server::ssl_modus(a)?;
    let database = a.text("database", "drucker");
    let port = a.zahl("port", 8080, 1, 65535)?;
    let https_port = a.zahl("httpsport", 8443, 1, 65535)?;
    let auth = if a.text("auth", "Login").eq_ignore_ascii_case("keine") {
        "Keine"
    } else {
        "Login"
    };
    let arbeiter = a.zahl("arbeiter", 8, 1, 32)?;
    let nur_lokal = a.flag("nurlokal");
    let name = dienst_name(a);
    let regel = format!("PrintStat-Server {}", name);
    let cred_pfad = a.text("credentialpath", &zugang::standard_pfad().to_string_lossy());
    let benutzer = a.text("dienstbenutzer", "");

    // Zugangsdaten
    let mut z: Option<zugang::DbZugang> = None;
    if a.flag("dbzugangneu") || !Path::new(&cred_pfad).exists() {
        zeile("Zugangsdaten der Datenbank (SELECT, INSERT, UPDATE, DELETE auf allen Tabellen, fuer die erste Einrichtung auch CREATE, siehe schema.sql):");
        let neu = zugang::abfragen(
            "drucker_server",
            &format!("PostgreSQL-Zugang fuer {}", db_server),
        )?;
        z = Some(neu);
    } else {
        zeile(&format!(
            "Vorhandene Zugangsdaten werden verwendet: {}",
            cred_pfad
        ));
        if let Ok(alt) = zugang::lesen(Path::new(&cred_pfad)) {
            z = Some(alt);
        }
    }
    if !a.flag("ohneverbindungstest") {
        if let Some(z) = &z {
            zeile(&format!("Pruefe die Verbindung zu {} ...", db_server));
            zugang::test_verbindung(z, &db_server, db_port as u16, &database, &sslmode)
                .map_err(|e| Err::user(format!("Verbindung zur Datenbank fehlgeschlagen: {}\nServer, Datenbank und Zugangsdaten (--db-zugang-neu) pruefen und sicherstellen, dass die Datenbank existiert (die Tabellen legt der Server beim ersten Start an). Zum Ueberspringen: --ohne-verbindungstest", e.msg)))?;
            zeile("Verbindung in Ordnung.");
        }
    }
    server_beenden(&name);
    if let Some(z) = &z {
        if a.flag("dbzugangneu") || !Path::new(&cred_pfad).exists() {
            zugang::schreiben(Path::new(&cred_pfad), &z.benutzer, &z.kennwort)?;
            zeile(&format!(
                "Die Zugangsdaten wurden geschuetzt in {} gespeichert.",
                cred_pfad
            ));
        }
    }

    if !a.flag("ohnefirewall") && !nur_lokal {
        if dienst::firewall_anlegen(&regel, port) {
            zeile(&format!(
                "Firewall: Port {} ist fuer die Profile Domaene und Privat geoeffnet.",
                port
            ));
        }
        if dienst::firewall_anlegen(&format!("{} HTTPS", regel), https_port) {
            zeile(&format!("Firewall: Port {} (HTTPS, wenn in den Einstellungen eingeschaltet) ist fuer die Profile Domaene und Privat geoeffnet.", https_port));
        }
    }

    let mut args = format!("run --db-server {} --db-port {} --db-sslmode {} --database {} --port {} --auth {} --arbeiter {}", argument(&db_server), db_port, sslmode, argument(&database), port, auth, arbeiter);
    if a.hat("credentialpath") {
        args.push_str(&format!(" --credential-path {}", argument(&cred_pfad)));
    }
    if nur_lokal {
        args.push_str(" --nur-lokal");
    }
    dienst::anlegen(
        &name,
        &exe_pfad(),
        &args,
        &CFG.ordner(),
        "Webserver von PrintStat mit Dashboards und Berichten",
        &benutzer,
    )?;
    zeile(&format!(
        "Der Dienst '{}' wurde angelegt{}.",
        name,
        if cfg!(windows) {
            " (Konto: NT AUTHORITY\\SYSTEM)"
        } else {
            ""
        }
    ));
    if cfg!(not(windows)) && !benutzer.is_empty() {
        warnung(&format!("Der Dienstbenutzer {} braucht Schreibrechte im Ordner {} (Protokolle, Schluesseldatei, Sperrdateien).", benutzer, CFG.ordner()));
    }
    if cfg!(not(windows)) && benutzer.is_empty() {
        warnung("Der Dienst laeuft als root (mit eingeschraenkten Rechten). Empfohlen ist ein eigenes Konto ohne Anmeldung: printstat install ... --dienst-benutzer <Name>");
    }
    dienst::starten(&name)?;
    zeile("Der Dienst wurde gestartet. Warte auf den Server ...");
    if warte_auf_server(port, 12) {
        zeile(&format!(
            "Der Server antwortet: http://{}:{}/",
            rechnername(),
            port
        ));
    } else {
        warnung("Der Server antwortet noch nicht. Protokoll pruefen:");
    }
    letzte_logzeilen(8);
    zeile("");
    zeile(&format!(
        "Beenden: Dienst '{}' stoppen oder die Datei {} anlegen. Entfernen: printstat uninstall",
        name,
        stop_datei().display()
    ));
    zeile("HTTPS: im Browser unter Einstellungen > HTTPS einrichten. Der Server bedient HTTPS selbst; ein Neustart des Dienstes uebernimmt die Einstellung.");
    zeile("PrintStat je Benutzer (nur auf dem Windows-Druckserver): zuerst \"printstat set-druckserver\" als Administrator ausfuehren (schaltet das Druckprotokoll ein), dann im Browser unter Einstellungen > Druckserver die Erfassung einschalten.");
    Ok(0)
}

// ---------------------------- uninstall ----------------------------
/// printstat uninstall [--task-name DruckerServer]
pub fn uninstall(a: &Argumente) -> R<i32> {
    init_ordner();
    nur_admin()?;
    let name = dienst_name(a);
    let regel = format!("PrintStat-Server {}", name);
    let t = dienst::info(&name);
    if t.existiert {
        server_beenden(&name);
        dienst::anhalten(&name);
        dienst::entfernen(&name);
        zeile(&format!("Der Dienst '{}' wurde entfernt.", name));
    } else {
        zeile(&format!("Den Dienst '{}' gibt es nicht.", name));
    }
    dienst::firewall_entfernen(&regel);
    dienst::firewall_entfernen(&format!("{} HTTPS", regel));
    if cfg!(windows) {
        zeile(&format!(
            "Die Firewallregeln '{}' (und HTTPS) wurden entfernt (falls vorhanden).",
            regel
        ));
    }
    zeile("Zertifikate, Dateien, Protokolle und Datenbank bleiben erhalten.");
    Ok(0)
}

// ---------------------------- set-druckserver ----------------------------
/// printstat set-druckserver [--groesse-mb 64] [--konto DOMAENE\Name] [--task-name DruckerServer] [--dokumentnamen] [--pruefen]
pub fn set_druckserver(a: &Argumente) -> R<i32> {
    init_ordner();
    if cfg!(not(windows)) {
        markiert("FEHLER", "Die Erfassung der Druckauftraege je Benutzer gibt es nur auf einem Windows-Druckserver. Dieser Befehl ist unter Linux nicht verfuegbar.");
        return Ok(1);
    }
    nur_admin()?;
    druckserver_windows(a)
}

#[cfg(not(windows))]
fn druckserver_windows(_a: &Argumente) -> R<i32> {
    Ok(1)
}

#[cfg(windows)]
fn druckserver_windows(a: &Argumente) -> R<i32> {
    let groesse_mb = a.zahl("groessemb", 64, 8, 4096)?;
    let mut konto = a.text("konto", "");
    let name = dienst_name(a);
    let dokumentnamen = a.flag("dokumentnamen");
    let pruefen = a.flag("pruefen");
    const LOG: &str = "Microsoft-Windows-PrintService/Operational";

    zeile("");
    zeile("1. Ereignisprotokoll des Druckdienstes");
    let (c, aus) = befehl("wevtutil.exe", &["gl", LOG]);
    if c != 0 {
        markiert("FEHLER", &format!("Das Protokoll {} gibt es auf diesem Rechner nicht. Der Befehl muss auf dem Windows-Druckserver laufen (Rolle Druck- und Dokumentdienste, Dienst Druckwarteschlange).", LOG));
        return Ok(1);
    }
    let wert = |schluessel: &str| -> String {
        aus.lines()
            .find_map(|l| {
                l.trim()
                    .strip_prefix(schluessel)
                    .map(|x| x.trim().to_string())
            })
            .unwrap_or_default()
    };
    let an = wert("enabled:").eq_ignore_ascii_case("true");
    let ist: i64 = wert("maxSize:").parse().unwrap_or(0);
    let soll = groesse_mb * 1_048_576;
    markiert(
        "INFO",
        &format!(
            "Zustand: {}, Hoechstgroesse {:.1} MB",
            if an { "eingeschaltet" } else { "ausgeschaltet" },
            ist as f64 / 1_048_576.0
        ),
    );
    if !an || ist < soll {
        if pruefen {
            markiert("WARN", &format!("Aenderung noetig (ohne --pruefen wuerde das Protokoll eingeschaltet und auf {} MB vergroessert).", groesse_mb));
        } else {
            let neu_groesse = ist.max(soll);
            let (c, aus2) = befehl(
                "wevtutil.exe",
                &["sl", LOG, "/e:true", &format!("/ms:{}", neu_groesse)],
            );
            if c != 0 {
                markiert(
                    "FEHLER",
                    &format!("Das Protokoll liess sich nicht einstellen: {}", aus2.trim()),
                );
                return Ok(1);
            }
            markiert(
                "OK",
                &format!(
                    "Das Protokoll ist jetzt eingeschaltet, Hoechstgroesse {:.1} MB.",
                    neu_groesse as f64 / 1_048_576.0
                ),
            );
        }
    } else {
        markiert("OK", "Das Protokoll ist eingeschaltet und gross genug.");
    }

    zeile("");
    zeile("2. Leseberechtigung des Serverkontos");
    if konto.is_empty() {
        let t = dienst::info(&name);
        if t.existiert && !t.konto.is_empty() {
            konto = t.konto;
            markiert("INFO", &format!("Konto des Dienstes {}: {}", name, konto));
        }
    }
    if konto.is_empty() {
        markiert("WARN", &format!("Das Konto des Servers wurde nicht gefunden (keinen Dienst {}). Bitte mit --konto angeben, wenn der Server nicht als SYSTEM laeuft.", name));
    } else if util::rx(r"^(NT AUTHORITY\\)?SYSTEM$").is_match(&konto) || konto == "S-1-5-18" {
        markiert(
            "OK",
            "Der Server laeuft als SYSTEM. SYSTEM darf das Protokoll lesen, es ist nichts zu tun.",
        );
    } else {
        let (_, g) = befehl("powershell.exe", &["-NoProfile", "-Command", "(New-Object System.Security.Principal.SecurityIdentifier 'S-1-5-32-573').Translate([System.Security.Principal.NTAccount]).Value"]);
        let g = g.trim().to_string();
        let gruppe = g.rsplit('\\').next().unwrap_or(&g).to_string();
        if pruefen {
            markiert(
                "INFO",
                &format!(
                    "Ohne --pruefen wuerde {} in die Gruppe {} aufgenommen.",
                    konto, gruppe
                ),
            );
        } else {
            let (code, aus3) = befehl("net.exe", &["localgroup", &gruppe, &konto, "/add"]);
            if code == 0 {
                markiert("OK", &format!("{} wurde in die Gruppe {} aufgenommen. Die Gruppenmitgliedschaft gilt fuer neue Anmeldungen: den Server danach neu starten.", konto, gruppe));
            } else if aus3.contains("1378") {
                markiert(
                    "OK",
                    &format!("{} ist schon Mitglied der Gruppe {}.", konto, gruppe),
                );
            } else {
                markiert(
                    "FEHLER",
                    &format!(
                        "{} konnte nicht in die Gruppe {} aufgenommen werden: {}",
                        konto,
                        gruppe,
                        aus3.trim().replace("\r\n", " ")
                    ),
                );
                return Ok(1);
            }
        }
    }

    zeile("");
    zeile("3. Dokumentnamen im Protokoll");
    use crate::util;
    use winreg::enums::*;
    use winreg::RegKey;
    const REG: &str = r"SOFTWARE\Policies\Microsoft\Windows NT\Printers";
    let hklm = RegKey::predef(HKEY_LOCAL_MACHINE);
    let aktuell: u32 = hklm
        .open_subkey_with_flags(REG, KEY_READ | KEY_WOW64_64KEY)
        .and_then(|k| k.get_value("ShowJobTitleInEventLogs"))
        .unwrap_or(0);
    if aktuell == 1 {
        markiert("OK", "Windows schreibt die Dokumentnamen in das Protokoll (Richtlinie \"Allow job name in event logs\" ist eingeschaltet).");
    } else {
        markiert("INFO", "Windows schreibt keine Dokumentnamen in das Protokoll (es steht \"Print Document\"). Fuer die Statistik je Benutzer ist das nicht noetig.");
        if dokumentnamen {
            if pruefen {
                markiert(
                    "INFO",
                    "Ohne --pruefen wuerde die Richtlinie eingeschaltet.",
                );
            } else {
                let (k, _) = hklm
                    .create_subkey_with_flags(REG, KEY_WRITE | KEY_WOW64_64KEY)
                    .map_err(|e| {
                        Err::user(format!(
                            "Der Registrierungsschluessel liess sich nicht anlegen: {}",
                            e
                        ))
                    })?;
                k.set_value("ShowJobTitleInEventLogs", &1u32).map_err(|e| {
                    Err::user(format!("Der Wert liess sich nicht schreiben: {}", e))
                })?;
                markiert("OK", "Die Richtlinie wurde eingeschaltet. Gegebenenfalls die Druckwarteschlange neu starten (net stop spooler, net start spooler). Eine Gruppenrichtlinie der Domaene kann den Wert wieder ueberschreiben.");
            }
        } else {
            markiert("INFO", "Mit --dokumentnamen laesst sich das einschalten. Der Server speichert die Namen nur, wenn es in der Weboberflaeche (Einstellungen > Druckserver) zusaetzlich erlaubt wird.");
        }
    }

    zeile("");
    zeile("Naechste Schritte:");
    zeile("  1. Weboberflaeche oeffnen: Einstellungen > Druckserver, \"Erfassung\" einschalten und speichern.");
    zeile("  2. Eine Testseite auf einem Drucker des Servers drucken. Nach spaetestens einer Minute erscheint sie unter Logs > Druckauftraege.");
    zeile("  3. Klaeren Sie die Erfassung mit dem Datenschutz und der Personalvertretung (personenbezogene Daten).");
    Ok(0)
}

#[cfg(all(test, not(windows)))]
mod tests {
    use super::*;

    #[test]
    fn systemd_einheit_ist_abgeschottet() {
        let u = systemd_einheit(
            "/opt/printstat/printstat",
            "run --db-server db01",
            "/opt/printstat",
            "PrintStat",
            "printstat",
        );
        for z in [
            "ExecStart=/opt/printstat/printstat run --db-server db01",
            "User=printstat",
            "UMask=0077",
            "NoNewPrivileges=true",
            "ProtectSystem=strict",
            "ReadWritePaths=/opt/printstat",
            "ProtectHome=read-only",
            "CapabilityBoundingSet=CAP_NET_BIND_SERVICE\n",
        ] {
            assert!(u.contains(z), "{z} fehlt in:\n{u}");
        }
        // Als root (ohne Dienstkonto) und im Bereich eines Benutzers
        let u = systemd_einheit("/home/x/ps/printstat", "run", "/home/x/ps", "PrintStat", "");
        assert!(!u.contains("User="));
        assert!(!u.contains("ProtectHome"));
        assert!(u.contains("CAP_DAC_OVERRIDE"));
        // Pfade mit Leerzeichen
        let u = systemd_einheit(
            "/opt/print stat/printstat",
            "run",
            "/opt/print stat",
            "PrintStat",
            "",
        );
        assert!(u.contains("ExecStart=\"/opt/print stat/printstat\" run"));
        assert!(u.contains("ReadWritePaths=\"/opt/print stat\""));
    }
}
