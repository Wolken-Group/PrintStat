# PrintStat – Dokumentation

PrintStat fragt Drucker per SNMP ab, speichert die Werte in PostgreSQL und zeigt Dashboards, Berichte und alle Einstellungen im Browser. Diese Dokumentation beschreibt Installation, Betrieb und alle Funktionen. Einen kurzen Überblick gibt die [README](../README.md).

| Kapitel | Inhalt |
| --- | --- |
| [1. Installation und Betrieb](01-installation.md) | Voraussetzungen, Windows-Setup, stille Installation, Programmdatei, Dienst, Befehle und Optionen |
| [2. Datenbank](02-datenbank.md) | Datenbank und Rechte, Tabellen, Zugangsdaten und geschützte Werte |
| [3. Geräte und Abfrage](03-geraete-und-abfrage.md) | Geräte und Standorte, Zähler, Erreichbarkeit, SNMP-Profile, Observium |
| [4. Weboberfläche](04-weboberflaeche.md) | Übersicht, Geräte, Material, Fehler, Benutzer, Einstellungen |
| [5. Anmeldung und Zugriff](05-anmeldung-und-zugriff.md) | Active Directory, Administratoren, Zugriff je Gruppe und Standort |
| [6. Berichte](06-berichte.md) | E-Mail-Versand, Berichte je Standort und für ausgewählte Geräte |
| [7. Windows-Druckserver](07-druckserver.md) | Druckaufträge je Benutzer, Zuordnung der Drucker, Druckweg, Datenschutz |
| [8. Betrieb](08-betrieb.md) | HTTPS, Hot Cache, Update über GitHub |
| [9. Sicherheit](09-sicherheit.md) | Grenzen und Schutzmaßnahmen des Servers, Empfehlungen |
| [10. Entwicklung](10-entwicklung.md) | Bauen, Testen, Installer, GitHub Actions, Releases |

Weitere Dateien: [CHANGELOG](../CHANGELOG.md) · [LICENSE](../LICENSE) · [SECURITY](../SECURITY.md)

## Schnellstart

1. PostgreSQL 12 oder neuer bereitstellen und Datenbank samt Benutzer anlegen ([Datenbank](02-datenbank.md)).
2. Windows: `PrintStat-Setup-<Version>.exe` aus den [Releases](../../../releases) ausführen. Linux oder ohne Setup: ZIP-Paket entpacken und `printstat run --db-server <datenbankserver>` starten ([Installation](01-installation.md)).
3. Im Browser `http://<servername>:8080/` öffnen, unter Einstellungen die Geräte eintragen oder importieren ([Geräte und Abfrage](03-geraete-und-abfrage.md)).
4. Anmeldung, HTTPS und Berichte einrichten ([Anmeldung](05-anmeldung-und-zugriff.md), [Betrieb](08-betrieb.md), [Berichte](06-berichte.md)).

Die Abbildungen in dieser Dokumentation zeigen frei erfundene Demodaten.
