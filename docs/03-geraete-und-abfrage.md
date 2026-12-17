# Geräte, Standorte und Abfrage

[Dokumentation](README.md) · Zurück: [Datenbank](02-datenbank.md) · Weiter: [Weboberfläche](04-weboberflaeche.md)

PrintStat fragt die Drucker per **SNMP** ab (Version 1 oder 2c). Was ausgelesen wird, bestimmt ein **SNMP-Profil**: Seriennummer, Modell, Name, Zähler, Status, Papier, Fehlermeldungen und Verbrauchsmaterial. Maßgeblich für alle Berechnungen sind die SNMP-Zähler.

## Geräte und Standorte

Geräte pflegt man im Browser unter Einstellungen > **Geräte verwalten**. Beim allerersten Start wird außerdem `import_geraete.txt` einmalig als Geräteliste übernommen (eine IP-Adresse oder ein Hostname je Zeile, optional mit Profil und Community; Format siehe Kommentar in der Datei).

- **Gerätename:** Unter Einstellungen > Geräte verwalten lässt sich je Gerät ein eigener Name eintragen. Er hat Vorrang vor dem Namen, den das Gerät selbst meldet, und erscheint in allen Listen, Dashboards, Berichten, Mails und Exporten. Ohne eigenen Namen gilt der Freigabename des zugeordneten Druckers auf dem Druckserver (bei mehreren Druckern der alphabetisch erste), sonst der vom Gerät gemeldete Name. Zusammen mit dem Namen werden immer Standort und Raum gezeigt.
- **Modell:** Der Server liest das Modell bei jeder Abfrage vom Gerät (SNMP-Profil, Feld Geraet/Modell) und speichert es. Ein im Gerätedialog eingetragenes Modell dient nur der Anzeige in der Geräteliste.
- **Standort** eines Geräts ist ein Eintrag aus der Standortliste (Einstellungen > Standorte), z. B. ein Gebäude, eine Niederlassung oder eine Abteilung. Anker ist die Standortnummer (bis zu 20 Zeichen: Buchstaben, Ziffern, Punkt, Bindestrich, Unterstrich), der Name darf sich ändern. Die Liste lässt sich per Import füllen (eine Zeile je Standort: `Nummer;Name`). Der Standort wird je Gerät unter Einstellungen > Geräte verwalten gewählt (einzeln oder per Sammelaktion), dort steht auch das Freitextfeld „Raum“. Geräte ohne Standort erscheinen unter „(ohne Standort)“. Ein Standort lässt sich nur löschen, wenn ihm kein Gerät mehr zugeordnet ist.
- **Geräteadresse:** Die IP-Adresse eines Geräts ist in der Oberfläche ein Link auf dessen Weboberfläche (neuer Tab).

## Zählerzuordnung

Die Geräte liefern kumulative Zählerstände. Die Seitenzahl eines Zeitraums ist die Differenz der Stände, Rücksetzungen werden nicht mitgezählt. Unter Einstellungen > **Zählerzuordnung** wird jedem Zähler zugeordnet, in welche Kennzahl er einfließt:

| Kennzahl | Bedeutung |
| --- | --- |
| Gesamt | alle Seiten |
| Farbe, Schwarzweiß | Farb- und Schwarzweißseiten |
| Kopie, Druck | Kopien und Drucke |
| Scan/Senden, Fax | Scan- und Faxvorgänge |

Für „Gesamt“ genau einen Zähler wählen, der alle Seiten zählt (nicht zusätzlich Farbe und Schwarzweiß). Mehrere Zähler derselben Kennzahl werden addiert. Neue Zähler schlägt der Server automatisch vor (je Hersteller ein reiner „Gesamt“-Zähler); mit „Vorschlag“ markierte Zähler sollten einmal geprüft werden. Solange keine Zähler der Kennzahl „Gesamt“ zugeordnet sind, zeigt die Oberfläche keine Seitenzahlen und weist darauf hin.

## Erreichbarkeit (Ping und SNMP)

Vor jeder Abfrage pingt der Server das Gerät. Antwortet es auf die Abfrage nicht, fragt er zusätzlich per SNMP (sysUpTime und sysDescr, Port 161). Das Ergebnis steht je Gerät in der Geräteliste (Spalte „Erreichbarkeit“), auf der Geräteseite, unter Einstellungen > Geräte verwalten und in der Meldung einer fehlgeschlagenen Abfrage (z. B. `[Ping 3 ms, SNMP antwortet]`).

- **Nicht erreichbar:** Seit mehr als „Offline nach (Minuten)“ (Einstellungen > Allgemein, Standard 30) keine Daten, **und** weder Ping noch SNMP haben in dieser Zeit geantwortet (Gerät aus, Netzwerk, Firewall).
- **Keine Daten:** Seit dieser Zeit keine Daten, das Gerät antwortet aber auf Ping oder SNMP. Das Problem liegt dann bei der Abfrage (Community, Freigabe, SNMP-Profil), nicht im Netz. Die Übersicht zählt diese Geräte getrennt, der Handlungsbedarf und die Berichte nennen das Ergebnis der Prüfung.
- Ein Gerät gilt als erreichbar, wenn Ping **oder** SNMP antwortet. Blockiert ein Netz ICMP, genügt SNMP.
- **Einstellungen** (Einstellungen > Abfrage): „Vor jeder Abfrage per Ping prüfen“ (`abfrage.erreichbarkeit`, Standard an) und die Wartezeit der Prüfung (`abfrage.erreichbarkeit_ms`, Standard 1500 ms). Ausgeschaltet bleibt es beim bisherigen Verhalten (nur das Alter der letzten Daten).
- **Der Ping läuft über das Programm `ping` des Rechners** (Windows: `ping.exe`). Unter Linux muss das Paket (`iputils-ping`) installiert sein, und der Kernel muss dem Dienstkonto ICMP-Pings ohne Administratorrechte erlauben (`net.ipv4.ping_group_range`, auf den meisten Distributionen schon so eingestellt; die vom Server angelegte systemd-Einheit schließt Programme mit erhöhten Rechten aus). Fehlt `ping` oder das Recht dafür, schreibt der Server einmal eine Warnung ins Protokoll und prüft nur noch per SNMP.
- **Datenbank:** Die Ergebnisse stehen in Spalten von `stat_geraet_quelle` (`ping_zeit`, `ping_ok`, `ping_ms`, `snmp_ok`, `unerreichbar_seit`). Der Server trägt sie beim Start nach (Teil `erweiterung` der `schema.sql`). Gehört die Tabelle nicht dem Datenbankbenutzer des Servers, muss dieser Teil einmal mit einem Administratorkonto eingespielt werden; bis dahin läuft alles wie bisher, nur ohne Erreichbarkeit.

## SNMP-Profile

Ein Profil beschreibt, welche OIDs ein Gerät liefert. Mitgeliefert sind (in `import_snmp_profile.json`) Profile für Canon imageRUNNER ADVANCE (`canon-ir-adv`), Brother, HP (JetDirect), Xerox Phaser 3330, Oki, Samsung und Toshiba e-STUDIO, dazu die Vorlage `printer-mib` und das Rückfallprofil `printer-mib-standard` für alle Geräte mit Standard-Printer-MIB (RFC 3805). Welches Profil zu einem Gerät passt, erkennt der Server an Hersteller (sysObjectID) und sysDescr; ein Profil lässt sich je Gerät auch fest wählen. Verwaltet werden die Profile unter Einstellungen > **SNMP-Profile** (Editor mit Test gegen ein Gerät).

Ein Profil kann folgende Abschnitte enthalten: `Geraet` (Seriennummer, Modell, Name, Standort), Zähler (Tabellen oder Einzelwerte), `Status` (hrPrinterStatus), `Papier` (prtInputTable: Fach, Format, Medium, Füllstand), `Fehler` (prtAlertTable, standardmäßig nur der Schweregrad „kritisch“) und `Verbrauchsmaterial` (Toner u. a.).

### SNMP-Profile aus dem Observium MIB Browser

Fehlt für ein Gerät ein SNMP-Profil, lässt sich eines aus einer MIB des [Observium MIB Browsers](https://mibs.observium.org/all) erzeugen: Einstellungen > SNMP-Profile > **Aus Observium …**.

1. MIB wählen: über die Suche (Name, Hersteller, Kurzbeschreibung), durch Eingabe des MIB-Namens oder der Adresse der MIB-Seite (z. B. `CANON-MIB` oder `https://mibs.observium.org/mib/Printer-MIB/`). Geräte, bei denen die automatische Profilwahl nichts gefunden hat („Kein Profil passt …“), erscheinen oben mit einem Suchbegriff aus ihrer sysDescr und der Herstellerkennung (sysObjectID) für die automatische Erkennung.
2. Der **Server** lädt die MIB-Seite und liest die Objekte (Name, Syntax, OID). Er erkennt Skalare, Tabellen und Spalten und schlägt nach den Objektnamen vor: Seriennummer, Modell, Gerätename, Standort, Zähler (Haupt oder Senden/Scan) und Verbrauchsmaterial-Tabellen. Die Vorbelegung ist ein Vorschlag; Verwendung und OID lassen sich ändern, weitere Objekte findet der Filter.
3. „Im Profil-Editor öffnen“ zeigt das erzeugte Profil zum Prüfen, Ändern und Testen mit einem Gerät; „Direkt speichern“ legt es sofort an (am Ende der Liste, frühere Profile gehen bei der Erkennung vor).

**Tonerstände in einem Textblock (z. B. Brother):** Melden Geräte den Toner in der Printer-MIB nur als -3, kann ein Profil zusätzlich `VerbrauchsmaterialBlock` enthalten: die OID eines OCTET STRINGs aus Einträgen „Kennung 01 04 Wert“ (4 Byte, Ende FF) und je Kennung `Id` (Hex, z. B. `6F`), `Art`, `Farbe` und `Teiler` (Prozent = Wert / Teiler; gelesen werden die unteren 2 Bytes des Werts). Beispiel: das Profil `brother-laser` in `import_snmp_profile.json`.

Hinweise:

- OIDs von Einzelwerten enden auf `.0`. Bei Tabellenspalten ist der Zeilenindex ein Standardwert (`.1`, bei der Printer-MIB `.1.1`) und kann je Gerät abweichen; ein Test am Gerät im Profil-Editor zeigt, ob Werte ankommen. Zusätzlich trägt der Server als letzte Rückfälle sysDescr (Modell), sysName, sysLocation und die Seriennummer der Printer-MIB ein.
- Der Server braucht Zugriff auf `https://mibs.observium.org` (nur Lesen, nur `/all` und `/mib/<Name>/`). Hinter einem Proxy unter Einstellungen > Abfrage > „SNMP-Profile aus Observium“ den Proxy eintragen (leer = Einstellung des Servers, `direkt` = ohne Proxy).
- Ohne Internetzugang des Servers: im Dialog unter „Server erreicht Observium nicht?“ den Text der MIB-Seite (Tabelle „Objects“) einfügen.
- Observium zeigt nur die MIB-Definition. Welche Objekte ein Gerät wirklich liefert, zeigt erst der Test (oder ein SNMP-Walk).

## Update von Version 0.16 und älter

Version 0.17 hat die Abfrage der Abteilungs-IDs und der Remote UI der Canon-Geräte **entfernt**. Beim ersten Start nach dem Update löscht der Server dabei **endgültig** alle Abteilungsdaten (Tabellen, Spalten und Einstellungen dazu). Vorher eine Sicherung der Datenbank anlegen, falls die Daten noch gebraucht werden. SNMP-Profile mit dem früheren Web-Modul stellt der Server beim Start um; die Seriennummer kommt jetzt aus SNMP, und weicht sie von der früheren Angabe ab, legt PrintStat ein neues Gerät an. Alle Einzelheiten stehen im [Changelog](../CHANGELOG.md#017-17122026).

Weiter: [Weboberfläche](04-weboberflaeche.md)
