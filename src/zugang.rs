//! Zugangsdaten der PostgreSQL-Datenbank (Datei drucker_db.json neben dem Programm).
//! Das Kennwort steht geschuetzt in der Datei (Windows: DPAPI des Computers, sonst Schluesseldatei geheimnis.key).
//! Die Datei darf nur das Konto des Servers und Administratoren lesen.

use std::path::{Path, PathBuf};

use crate::cfg::CFG;
use crate::util;
use crate::{bail, db, json, Err, R, V};

pub const SSL_MODI: [&str; 6] = [
    "disable",
    "allow",
    "prefer",
    "require",
    "verify-ca",
    "verify-full",
];

pub struct DbZugang {
    pub benutzer: String,
    pub kennwort: String,
}

pub fn standard_pfad() -> PathBuf {
    Path::new(&CFG.ordner()).join("drucker_db.json")
}

pub fn lesen(pfad: &Path) -> R<DbZugang> {
    let t = std::fs::read_to_string(pfad).map_err(|e| {
        Err::user(format!(
            "Die Zugangsdaten in {} sind nicht lesbar: {}",
            pfad.display(),
            e
        ))
    })?;
    let j: V = serde_json::from_str(t.trim_start_matches('\u{feff}')).map_err(|_| Err::user(format!("Die Datei {} ist beschaedigt (kein gueltiges JSON). Bitte neu anlegen: printstat set-zugang", pfad.display())))?;
    let benutzer = util::s(&j["Benutzer"]);
    if benutzer.is_empty() {
        bail!(
            "In {} fehlt der Benutzername. Bitte neu anlegen: printstat set-zugang",
            pfad.display()
        );
    }
    let kennwort = util::unprotect_text(&util::s(&j["Kennwort"])).map_err(|e| Err::user(format!("Das Kennwort in {} ist nicht lesbar ({}). Die Datei gehoert zu einem anderen Rechner oder Schluessel. Bitte neu anlegen: printstat set-zugang", pfad.display(), e)))?;
    Ok(DbZugang { benutzer, kennwort })
}

pub fn schreiben(pfad: &Path, benutzer: &str, kennwort: &str) -> R<()> {
    let geschuetzt = util::protect_text(kennwort).map_err(|e| {
        Err::user(format!(
            "Das Kennwort konnte nicht geschuetzt werden: {}",
            e
        ))
    })?;
    let text = serde_json::to_string_pretty(&json!({"Benutzer": benutzer, "Kennwort": geschuetzt}))
        .map_err(|e| Err::other(e.to_string()))?;
    if let Some(o) = pfad.parent() {
        let _ = std::fs::create_dir_all(o);
    }
    // Erst eine leere Datei anlegen und die Rechte setzen, dann den Inhalt schreiben
    util::schreibe_privat(pfad, b"").map_err(|e| {
        Err::user(format!(
            "Die Datei {} konnte nicht angelegt werden: {}",
            pfad.display(),
            e
        ))
    })?;
    if !nur_konto_und_admin(pfad) {
        println!("WARNUNG: Die Zugriffsrechte der Datei {} konnten nicht eingeschraenkt werden. Bitte pruefen, dass nur das Konto des Servers und Administratoren sie lesen duerfen.", pfad.display());
    }
    util::schreibe_privat(pfad, text.as_bytes()).map_err(|e| {
        Err::user(format!(
            "Die Datei {} konnte nicht geschrieben werden: {}",
            pfad.display(),
            e
        ))
    })?;
    Ok(())
}

/// Rechte einschraenken: Linux 0600, Windows nur SYSTEM und Administratoren (das Konto des Servers ist SYSTEM)
/// und das Konto, das die Datei anlegt. Ergebnis: true, wenn die Rechte gesetzt sind.
pub fn nur_konto_und_admin(pfad: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(pfad, std::fs::Permissions::from_mode(0o600)).is_ok()
    }
    #[cfg(windows)]
    {
        let konto = std::env::var("USERNAME").unwrap_or_default();
        let mut c = std::process::Command::new(crate::util::systemprogramm("icacls.exe"));
        c.arg(pfad).args([
            "/inheritance:r",
            "/grant:r",
            "*S-1-5-18:(F)",
            "/grant:r",
            "*S-1-5-32-544:(F)",
        ]);
        if !konto.is_empty() && !konto.ends_with('$') {
            c.arg("/grant:r").arg(format!("{}:(F)", konto));
        }
        matches!(c.output(), Ok(o) if o.status.success())
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pfad;
        false
    }
}

/// Benutzer und Kennwort in der Konsole erfragen
pub fn abfragen(standard_benutzer: &str, meldung: &str) -> R<DbZugang> {
    use std::io::Write;
    // Fuer Automatisierung (Skripte, Container): Umgebungsvariablen statt Eingabe
    if let (Ok(b), Ok(k)) = (
        std::env::var("PRINTSTAT_DB_BENUTZER"),
        std::env::var("PRINTSTAT_DB_KENNWORT"),
    ) {
        if !b.trim().is_empty() && !k.is_empty() {
            return Ok(DbZugang {
                benutzer: b.trim().to_string(),
                kennwort: k,
            });
        }
    }
    println!("{}", meldung);
    print!("Benutzername [{}]: ", standard_benutzer);
    let _ = std::io::stdout().flush();
    let mut b = String::new();
    std::io::stdin()
        .read_line(&mut b)
        .map_err(|e| Err::user(e.to_string()))?;
    let mut b = b.trim().to_string();
    if b.is_empty() {
        b = standard_benutzer.to_string();
    }
    let k = kennwort_einlesen("Kennwort: ")?;
    if k.is_empty() {
        bail!("Es wurde kein Kennwort eingegeben.");
    }
    Ok(DbZugang {
        benutzer: b,
        kennwort: k,
    })
}

pub fn kennwort_einlesen(frage: &str) -> R<String> {
    rpassword::prompt_password(frage)
        .map_err(|e| Err::user(format!("Das Kennwort konnte nicht gelesen werden: {}", e)))
}

pub fn test_verbindung(
    z: &DbZugang,
    server: &str,
    port: u16,
    datenbank: &str,
    sslmode: &str,
) -> R<()> {
    let mut c = db::verbinden_mit(server, port, datenbank, &z.benutzer, &z.kennwort, sslmode)?;
    c.simple_query("SELECT 1").map_err(Err::from)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schreiben_und_lesen() {
        let ordner = std::env::temp_dir().join(format!("ds-zugang-{}", std::process::id()));
        std::fs::create_dir_all(&ordner).unwrap();
        *CFG.ordner.write().unwrap() = ordner.to_string_lossy().into_owned();
        let p = standard_pfad();
        schreiben(&p, "drucker_server", "geheim123").unwrap();
        let roh = std::fs::read_to_string(&p).unwrap();
        assert!(!roh.contains("geheim123"));
        let z = lesen(&p).unwrap();
        assert_eq!(z.benutzer, "drucker_server");
        assert_eq!(z.kennwort, "geheim123");
        std::fs::write(&p, "{").unwrap();
        assert!(lesen(&p).is_err());
        let _ = std::fs::remove_dir_all(&ordner);
    }
}
