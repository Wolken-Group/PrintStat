# Datenbank, Zugangsdaten und Einstellungen

[Dokumentation](README.md) · Zurück: [Installation](01-installation.md) · Weiter: [Geräte und Abfrage](03-geraete-und-abfrage.md)

## Datenbank und Rechte

Am einfachsten gehört die Datenbank dem Server-Benutzer (`CREATE DATABASE drucker OWNER drucker_server ...`): Dann legt der Server fehlende Tabellen, Views, Trigger und die Sortierung `ci` beim Start selbst an. Wer dem Server-Benutzer nur Datenrechte geben will, spielt `schema.sql` einmalig mit einem Administratorkonto ein und vergibt SELECT, INSERT, UPDATE und DELETE auf die Tabellen (Beispiele am Ende von `schema.sql`). Die Sortierung `ci` ist eine ICU-Sortierung ohne Determinismus (Groß-/Kleinschreibung egal).

Beim ersten Start übernimmt der Server:

- `import_geraete.txt` einmalig als Geräteliste (danach nur noch im Browser pflegen),
- `import_snmp_profile.json` einmalig als SNMP-Profile (im Programm eingebettet; eine gleichnamige Datei neben dem Programm oder `--profil-datei` hat Vorrang; danach: Einstellungen > SNMP-Profile).

Spätere Versionen ergänzen bestehende Tabellen um Spalten (zuletzt die Erreichbarkeit in `stat_geraet_quelle`). Der Server trägt sie bei jedem Start mit `ADD COLUMN IF NOT EXISTS` nach (Teil `erweiterung` der `schema.sql`); fehlen ihm dafür die Rechte, steht im Protokoll, was nachzuholen ist.

## Tabellen

**Messdaten** (je Abfrage eines Geräts):

| Tabelle | Inhalt |
| --- | --- |
| `geraet` | Stammdaten der Geräte (Hersteller, Seriennummer, Modell, Name) |
| `abfrage` | Kopf je Abfrage und Gerät (Zeitpunkt, Anzahl der Fehler) |
| `geraetestatus` | Status des Geräts je Abfrage |
| `fehler` | Fehlermeldungen je Abfrage |
| `papier` | Papierfächer je Abfrage |
| `verbrauchsmaterial` | Toner und anderes Verbrauchsmaterial je Abfrage |
| `zaehler_typ`, `zaehler` | Zählerarten und kumulative Zählerstände je Abfrage |

Dazu gibt es Sichten für die Auswertung (`v_letzte_abfrage`, `v_verbrauchsmaterial_aktuell`, `v_verbrauchsmaterial_verlauf`, `v_papier_aktuell`, `v_fehler_aktuell`, `v_zaehler_verlauf`).

**Tabellen des Servers:**

| Tabelle | Inhalt |
| --- | --- |
| `stat_einstellung` | alle Einstellungen (Abfrage, SNMP, Mail, Berichte, Zugriff, Update ...) |
| `stat_geraet_quelle` | die zu befragenden Geräte (Adresse, Profil, Community, Standort, Raum, Erreichbarkeit) |
| `stat_standort` | Standortliste |
| `stat_snmp_profil` | SNMP-Profile |
| `stat_zaehler_metrik`, `stat_zaehler_zuordnung` | Zuordnung der Zähler zu den Kennzahlen |
| `stat_abfrage_lauf` | Durchläufe der Geräteabfrage |
| `stat_report`, `stat_report_lauf` | Berichte und ihr Verlauf |
| `stat_druckjob` | Druckaufträge je Benutzer (Windows-Druckserver) |
| `stat_benutzer` | Active-Directory-Angaben je Konto |
| `stat_druckwarteschlange` | Drucker des Druckservers und ihre Zuordnung zu den Geräten |

Alle Einstellungen stehen in der Tabelle `stat_einstellung` und werden im Browser gepflegt.

## Zugangsdaten und geschützte Werte

Die Zugangsdaten der Datenbank liegen in `drucker_db.json` neben dem Programm. Sie, das SMTP-Kennwort, das Kennwort der PFX-Datei und der GitHub-Token für das Update sind geschützt gespeichert: unter Windows mit DPAPI (Schlüssel des Computers, auch SYSTEM kann sie lesen), sonst mit AES und der Schlüsseldatei `geheimnis.key` neben dem Programm. Die Datei `drucker_db.json` darf nur SYSTEM und Administratoren (Linux: root) lesen. Wird die Schlüsseldatei gelöscht oder ein Programmordner auf einen anderen Rechner kopiert, lassen sich die Werte nicht mehr lesen und müssen neu eingegeben werden (`printstat set-zugang`, die übrigen in der Weboberfläche). Die Anmeldeseite verwendet das Konto des Servers nicht.

Weiter: [Geräte und Abfrage](03-geraete-und-abfrage.md)
