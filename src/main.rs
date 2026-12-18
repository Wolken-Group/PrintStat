use printstat::args::Argumente;
use printstat::{befehle, info, server, update, Err};

fn hilfe() {
    println!(
        "{produkt} {version}\n{copyright}\n\n\
Aufruf: printstat <Befehl> [Optionen]\n\n\
Befehle:\n\
  run              Server im Vordergrund starten (Standard, wenn nur Optionen angegeben sind)\n\
  install          Server als Dienst einrichten (Windows: geplante Aufgabe als SYSTEM, Linux: systemd) und starten\n\
  uninstall        Dienst und Firewallregeln entfernen\n\
  set-zugang       Zugangsdaten der Datenbank neu eingeben und geschuetzt speichern\n\
  set-druckserver  Windows-Druckserver fuer die Erfassung je Benutzer vorbereiten (nur Windows)\n\
  version          Version und Lizenz anzeigen\n\
  update-anwenden  (intern) Austausch des Programms bei einem Update; wird vom Server gestartet (Windows)\n\n\
Optionen fuer run und install:\n\
  --db-server <Name>        PostgreSQL-Server (erforderlich)\n\
  --db-port <Zahl>          Port der Datenbank (Vorgabe 5432)\n\
  --db-sslmode <Modus>      disable, allow, prefer (Vorgabe), require, verify-ca oder verify-full\n\
  --database <Name>         Datenbankname (Vorgabe drucker)\n\
  --credential-path <Pfad>  Datei mit den Zugangsdaten (Vorgabe drucker_db.json neben dem Programm)\n\
  --port <Zahl>             HTTP-Port (Vorgabe: Einstellung server.port, sonst 8080)\n\
  --https-port <Zahl>       nur install: HTTPS-Port fuer die Firewallregel (Vorgabe 8443)\n\
  --auth Login|Keine        Anmeldung ueber die Loginseite (Vorgabe) oder keine (nur Tests)\n\
  --arbeiter <1-32>         Anzahl der Arbeitsfaeden (Vorgabe 8)\n\
  --nur-lokal               nur auf diesem Rechner erreichbar\n\
  --ohne-https              HTTPS auch dann nicht anbieten, wenn es eingestellt ist\n\
  --ohne-abfrage            keine automatische Abfrage der Drucker\n\
  --ohne-druckserver        keine Erfassung und keine Bereinigung der Druckauftraege (Windows-Druckserver)\n\
  --geraete-datei <Pfad>    Geraeteliste, die beim Start einmalig importiert wird\n\
  --profil-datei <Pfad>     SNMP-Profile, die beim Start importiert werden\n\
  --administratoren <Liste> Konten oder Gruppen (DOMAENE\\Name), durch Komma getrennt\n\n\
Weitere Optionen von install: --db-zugang-neu, --ohne-verbindungstest, --ohne-firewall, --task-name <Name>, --dienst-benutzer <Name> (Linux)\n\
Optionen von set-druckserver: --groesse-mb <Zahl>, --konto <DOMAENE\\Name>, --dokumentnamen, --pruefen\n\n\
Beenden: Strg+C oder die Datei server.stop neben dem Programm anlegen.",
        produkt = info::PRODUKT,
        version = info::VERSION,
        copyright = info::COPYRIGHT
    );
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let befehl = match args.first() {
        None => {
            hilfe();
            std::process::exit(0);
        }
        Some(f) if f.starts_with('-') => "run".to_string(),
        Some(_) => args.remove(0).to_lowercase(),
    };
    if matches!(
        befehl.as_str(),
        "--hilfe" | "help" | "hilfe" | "-h" | "--help" | "-?"
    ) || args
        .iter()
        .any(|a| matches!(a.as_str(), "--hilfe" | "--help" | "-h" | "-?"))
    {
        hilfe();
        return;
    }
    server::init_ordner();
    let a = Argumente::parse(&args);
    let r: Result<i32, Err> = match befehl.as_str() {
        "run" => server::ServerOptionen::aus_argumenten(&a).and_then(|o| server::run(o).map(|_| 0)),
        "install" => befehle::install(&a),
        "uninstall" => befehle::uninstall(&a),
        "set-zugang" | "setzugang" => befehle::set_zugang(&a),
        "set-druckserver" | "setdruckserver" => befehle::set_druckserver(&a),
        "version" | "--version" => Ok(befehle::version()),
        "update-anwenden" => update::anwenden_helfer(&a),
        andere => Err(Err::user(format!(
            "Unbekannter Befehl '{}'. Hilfe: printstat --hilfe",
            andere
        ))),
    };
    // Die Datenbankverbindung dieses Fadens vor dem Beenden schliessen: Sonst gibt sie erst die Aufraeumroutine der
    // Thread-Variablen frei, wenn der Kontext von Tokio (im Treiber postgres) schon zerstoert ist, und das Programm
    // endet mit einer Panik ("The Tokio context thread-local variable has been destroyed").
    printstat::db::close();
    // Update unter Linux: Das neue Programm ersetzt diesen Prozess (kehrt nur bei einem Fehler zurueck)
    update::neustart_falls_geplant();
    match r {
        Ok(c) => std::process::exit(c),
        Err(e) => {
            eprintln!("FEHLER: {}", e.msg);
            std::process::exit(1);
        }
    }
}
