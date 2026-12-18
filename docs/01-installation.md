# Installation und Betrieb

[Dokumentation](README.md) · Weiter: [Datenbank](02-datenbank.md)

## Voraussetzungen

- **PostgreSQL 12 oder neuer** mit ICU-Unterstützung (getestet mit 16). Eine Datenbank, z. B. `drucker`, und ein Benutzer dafür (siehe [Datenbank und Rechte](02-datenbank.md#datenbank-und-rechte)). PostgreSQL gehört nicht zum Lieferumfang.
- Windows 10 / Windows Server 2016 oder neuer (64 Bit) oder ein aktuelles Linux (x86_64).
- Netzzugriff vom Server auf die Drucker (SNMP, UDP-Port 161) und auf die Datenbank.

## Windows: Setup-Programm

`PrintStat-Setup-<Version>.exe` aus den [Releases](../../../releases) als Administrator ausführen. Das Setup

- installiert nach `C:\Program Files\PrintStat` (der Ordner ist wählbar),
- fragt Datenbankserver, Port, Datenbankname und den Port der Weboberfläche ab,
- sichert den Ordner (nur SYSTEM und Administratoren haben Zugriff),
- richtet den Server als geplante Aufgabe `DruckerServer` unter `NT AUTHORITY\SYSTEM` ein (Start mit Windows, Neustart nach Absturz) und legt Firewallregeln für HTTP und HTTPS an.

Benutzer und Kennwort der Datenbank werden in einem Konsolenfenster abgefragt und geschützt gespeichert; sie stehen nie auf einer Kommandozeile. Beim Entfernen werden Aufgabe und Firewallregeln gelöscht, die Datenbank bleibt immer erhalten.

### Stille Installation

    PrintStat-Setup-<Version>.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DBSERVER=db01 [/DBPORT=5432] [/DATABASE=drucker] [/SSLMODE=prefer]
        [/WEBPORT=8080] [/NURLOKAL=1] [/OHNEFIREWALL=1] [/DBZUGANGNEU=1] [/OHNEVERBINDUNGSTEST=1] [/DIR="C:\Program Files\PrintStat"]

Ohne Aufgabe einzurichten: `/MERGETASKS="!einrichten"`. Fehlt noch die Datei `drucker_db.json`, wird die Aufgabe in einer stillen Installation nicht eingerichtet; danach als Administrator `printstat.exe install --db-server <Server>` ausführen. Bei einem Update läuft alles still.

## Windows und Linux: Programmdatei

Die ZIP-Pakete der [Releases](../../../releases) (`printstat-v<Version>-windows-x64.zip`, `printstat-v<Version>-linux-x64.zip`) enthalten das Programm, `schema.sql`, `import_geraete.txt`, README, Changelog, Lizenz und die Lizenzen der eingebundenen Bibliotheken. Programm in einen eigenen Ordner entpacken (Linux z. B. `/opt/printstat`). Dort legt der Server `drucker_db.json`, `geheimnis.key`, `logs` und `zertifikate` ab.

    printstat run --db-server <datenbankserver>

Beim ersten Start fragt das Programm Benutzer und Kennwort der Datenbank ab. Danach im Browser `http://<servername>:8080/` öffnen (Einstellungen > Abfrage / Geräte verwalten / SNMP-Profile). Beenden: Strg+C oder die Datei `server.stop` neben dem Programm anlegen.

### Als Dienst einrichten

Als Administrator bzw. root:

    printstat install --db-server <datenbankserver>

- **Windows:** geplante Aufgabe `DruckerServer` unter `NT AUTHORITY\SYSTEM`, Start mit Windows, Neustart nach Absturz, Firewallregeln für den HTTP- und den HTTPS-Port.
- **Linux:** systemd-Einheit `DruckerServer.service` (Neustart nach Absturz). Mit `--dienst-benutzer <name>` läuft sie unter einem eigenen Konto, das im Programmordner schreiben können muss (empfohlen; ohne die Angabe läuft der Dienst als root mit eingeschränkten Rechten). Die Einheit schottet den Dienst ab: Er darf nur in den Programmordner schreiben, das übrige Dateisystem ist schreibgeschützt, neue Dateien sind nur für das Dienstkonto lesbar. Eine Firewall ist selbst einzurichten.

`printstat uninstall` entfernt den Dienst und die Firewallregeln; die Datenbank bleibt erhalten.

## Befehle und Optionen

`printstat --hilfe` listet alles. Befehle: `run` (Standard, wenn nur Optionen angegeben sind), `install`, `uninstall`, `set-zugang`, `set-druckserver` (nur Windows), `version`. Der Befehl `update-anwenden` ist intern und gehört zum [Update](08-betrieb.md#update-über-github).

| Option | Bedeutung |
| --- | --- |
| `--db-server <Name>` | PostgreSQL-Server (erforderlich) |
| `--db-port <Zahl>` | Port der Datenbank (Vorgabe 5432) |
| `--db-sslmode <Modus>` | `disable`, `allow`, `prefer` (Vorgabe), `require`, `verify-ca`, `verify-full` |
| `--database <Name>` | Datenbankname (Vorgabe `drucker`) |
| `--credential-path <Pfad>` | Datei mit den Zugangsdaten (Vorgabe `drucker_db.json` neben dem Programm) |
| `--port <Zahl>` | HTTP-Port (Vorgabe: Einstellung `server.port`, sonst 8080) |
| `--https-port <Zahl>` | nur `install`: HTTPS-Port für die Firewallregel (Vorgabe 8443) |
| `--auth Login\|Keine` | Anmeldung über die Loginseite (Vorgabe) oder keine (nur für Tests) |
| `--arbeiter <1-32>` | Anzahl der Arbeitsfäden (Vorgabe 8) |
| `--nur-lokal` | nur auf diesem Rechner erreichbar |
| `--ohne-https` | HTTPS für diesen Start nicht anbieten |
| `--ohne-abfrage` | keine automatische Abfrage der Drucker |
| `--ohne-druckserver` | keine Erfassung und keine Bereinigung der Druckaufträge |
| `--geraete-datei <Pfad>` | Geräteliste, die beim Start einmalig importiert wird |
| `--profil-datei <Pfad>` | SNMP-Profile, die beim Start importiert werden |
| `--administratoren <Liste>` | Konten oder Gruppen (`DOMAENE\Name`), durch Komma getrennt |

Weitere Optionen von `install`: `--db-zugang-neu`, `--ohne-verbindungstest`, `--ohne-firewall`, `--task-name <Name>`, `--dienst-benutzer <Name>` (Linux). Optionen von `set-druckserver`: `--groesse-mb <Zahl>`, `--konto <DOMAENE\Name>`, `--dokumentnamen`, `--pruefen`.

`set-zugang` und `install` lesen Benutzer und Kennwort der Datenbank auch aus den Umgebungsvariablen `PRINTSTAT_DB_BENUTZER` und `PRINTSTAT_DB_KENNWORT` (für Automatisierung).

Bricht der Start ab, steht die Ursache im Protokoll (Ordner `logs`) und in der Ausgabe.

Weiter: [Datenbank](02-datenbank.md)
