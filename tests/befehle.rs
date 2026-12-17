//! Aufruf des Programms ohne Datenbank: Hilfe, Version, Fehlermeldungen.

use std::process::{Command, Output};

fn ausfuehren(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_printstat"))
        .args(args)
        .output()
        .expect("Programm starten")
}

fn text(o: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    )
}

#[test]
fn version_zeigt_produkt_und_lizenz() {
    let o = ausfuehren(&["version"]);
    assert!(o.status.success());
    let t = text(&o);
    assert!(
        t.contains(&format!("PrintStat {}", env!("CARGO_PKG_VERSION"))),
        "{t}"
    );
    assert!(t.contains("bit-Systemberatung"), "{t}");
}

#[test]
fn hilfe_nennt_alle_befehle() {
    let o = ausfuehren(&["--hilfe"]);
    assert!(o.status.success());
    let t = text(&o);
    for b in [
        "run",
        "install",
        "uninstall",
        "set-zugang",
        "set-druckserver",
        "--db-server",
    ] {
        assert!(t.contains(b), "Hilfe nennt {b} nicht: {t}");
    }
}

#[test]
fn ohne_argumente_erscheint_die_hilfe() {
    let o = ausfuehren(&[]);
    assert!(o.status.success());
    assert!(text(&o).contains("Aufruf: printstat"));
}

#[test]
fn unbekannter_befehl_ist_ein_fehler() {
    let o = ausfuehren(&["gibtesnicht"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).contains("Unbekannter Befehl"));
}

#[test]
fn run_braucht_einen_datenbankserver() {
    let o = ausfuehren(&["run", "--port", "18999"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).contains("Datenbankserver"));
}

#[test]
fn ungueltiger_sslmodus_wird_abgelehnt() {
    let o = ausfuehren(&["run", "--db-server", "x", "--db-sslmode", "egal"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).contains("db-sslmode"));
}

#[test]
fn ungueltiger_port_wird_abgelehnt() {
    let o = ausfuehren(&["run", "--db-server", "x", "--port", "70000"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(text(&o).contains("--port"));
}
