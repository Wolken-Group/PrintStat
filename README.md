# PrintStat

PrintStat wertet den Druck in Netzwerken aus: Es fragt die Drucker per SNMP ab, speichert die Werte in einer PostgreSQL-Datenbank und zeigt Dashboards, Berichte und alle Einstellungen im Browser. Ein Programm in Rust, eine einzige Datei ohne Laufzeitumgebung, für **Windows und Linux**.

![Übersicht](docs/images/uebersicht.png)

## Die wichtigsten Funktionen

- **Geräteabfrage per SNMP** mit konfigurierbaren Profilen: Status, Toner und Verbrauchsmaterial, Papier, Zähler und Fehlermeldungen. Die SNMP-Zähler sind die Grundlage aller Auswertungen.
- **Dashboards und Listen** je Gerät, Standort und Zeitraum mit CSV-Export. Jedes Diagramm ist anklickbar und zeigt die Daten dahinter.
- **Material und Fehler im Blick:** niedrige Tonerstände, Papier und Fehlermeldungen aller Geräte auf einer Seite.
- **Berichte per E-Mail** nach Zeitplan oder sofort, auch je Standort und für ausgewählte Geräte.
- **Druckaufträge je Benutzer** auf einem Windows-Druckserver, mit Abgleich gegen das Active Directory.
- **Anmeldung über Active Directory** mit Zugriff je Gruppe und Standort.
- **HTTPS** direkt im Server, **Update über GitHub** nach Bestätigung, alle Einstellungen im Browser.

|  |  |
| --- | --- |
| ![Geräteliste](docs/images/geraete.png) | ![Material und Papier](docs/images/material.png) |
| Geräte mit Standort, Status, Verbrauch und Toner | Material und Papier mit Warnung bei niedrigem Tonerstand |

**Bericht** per E-Mail, hier die Vorschau eines Wochenberichts:

<img src="docs/images/bericht.png" alt="Vorschau eines Wochenberichts" width="480">

Die Bilder zeigen frei erfundene Demodaten. Die Oberfläche folgt automatisch der Hell-/Dunkel-Einstellung des Browsers.

## Schnellstart

Voraussetzung: **PostgreSQL 12 oder neuer** mit ICU-Unterstützung, Windows 10 / Server 2016 oder neuer (64 Bit) oder ein aktuelles Linux (x86_64).

**Windows:** `PrintStat-Setup-<Version>.exe` aus den [Releases](../../releases) als Administrator ausführen. Das Setup richtet den Server als geplante Aufgabe ein und fragt Datenbankserver und Zugangsdaten ab.

**Linux oder ohne Setup:** ZIP-Paket aus den [Releases](../../releases) entpacken und starten:

    printstat run --db-server <datenbankserver>

Danach im Browser `http://<servername>:8080/` öffnen. Geräte, SNMP-Profile, Berichte, Anmeldung und alle weiteren Einstellungen werden dort gepflegt.

## Dokumentation

Die ausführliche [Dokumentation](docs/README.md) beschreibt alles Weitere:

- [Installation und Betrieb](docs/01-installation.md) · [Datenbank](docs/02-datenbank.md) · [Geräte und Abfrage](docs/03-geraete-und-abfrage.md)
- [Weboberfläche](docs/04-weboberflaeche.md) · [Anmeldung und Zugriff](docs/05-anmeldung-und-zugriff.md) · [Berichte](docs/06-berichte.md)
- [Windows-Druckserver](docs/07-druckserver.md) · [Betrieb: HTTPS, Hot Cache, Update](docs/08-betrieb.md) · [Sicherheit](docs/09-sicherheit.md) · [Entwicklung](docs/10-entwicklung.md)

Neuerungen stehen im [CHANGELOG](CHANGELOG.md), Hinweise zu Sicherheitslücken in [SECURITY](SECURITY.md).

## Lizenz

Copyright © 2026 Phillip Steffenhagen | bit-Systemberatung

Die Software ist **kostenlos nutzbar, auch kommerziell**, darf aber **nicht verkauft** werden. Verbindlich ist der Text in [`LICENSE`](LICENSE). Das ist keine Open-Source-Lizenz im Sinne der OSI, weil der Verkauf ausgeschlossen ist. PostgreSQL wird nicht mitgeliefert und steht unter eigener Lizenz.
