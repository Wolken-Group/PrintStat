# Windows-Druckserver: Druckaufträge je Benutzer

[Dokumentation](README.md) · Zurück: [Berichte](06-berichte.md) · Weiter: [Betrieb](08-betrieb.md)

Läuft der Server auf einem **Windows-Druckserver**, kann er zusätzlich erfassen, wer wie viel gedruckt hat. Druckaufträge laufen im Benutzerkontext; Windows protokolliert jeden fertigen Auftrag (Ereignis 307 im Protokoll `Microsoft-Windows-PrintService/Operational`) mit Konto, Rechner, Drucker, Seiten und Größe. Der Server liest dieses Protokoll, speichert die Aufträge in der Datenbank (`stat_druckjob`) und holt die Angaben der Konten (Anzeigename, Abteilung, OU) aus dem Active Directory (`stat_benutzer`). Das ist unabhängig von der Geräteabfrage: Die Geräte zählen, was sie drucken, die Benutzerstatistik zählt, was der Druckserver weitergibt.

![Benutzer](images/benutzer.png)

Nur unter Windows verfügbar sind diese Erfassung, der Abgleich mit dem Active Directory über ADSI, die lokalen Administratoren des Servers als Administratorquelle und Computerzertifikate. Unter Linux sind diese Teile ausgeschaltet; alles andere läuft gleich.

## Einrichtung (einmalig)

1. Als Administrator auf dem Druckserver `printstat set-druckserver` ausführen. Es schaltet das Protokoll ein (standardmäßig aus), vergrößert es auf 64 MB (Windows überschreibt sonst nach 1 MB die ältesten Einträge) und berechtigt das Konto des Servers (Gruppe „Ereignisprotokollleser“; SYSTEM braucht nichts). `--pruefen` zeigt nur den Zustand.
2. Server neu starten, dann Einstellungen > **Druckserver**: Erfassung einschalten, Abrufintervall (Standard 60 s) und Aufbewahrung (Standard 180 Tage) prüfen, Dienst- und Testkonten in die Ausschlussliste eintragen. Der Reiter zeigt den Zustand des Windows-Protokolls und des letzten Abrufs.
3. Menü **Benutzer** (nur Administratoren): Übersicht, Benutzerliste, Detailseite je Benutzer, CSV-Export.
4. Menü **Logs** (nur Administratoren): Server-Protokoll, erfasste Druckaufträge und Rohereignisse des Windows-Druckdienstes, jeweils live.
5. Berichte: im Reiter Berichte „Neuer Benutzerbericht“ (Inhalt „Benutzer“, Anhang „Benutzer als CSV“ möglich).

## Wichtig zu wissen

- Die Erfassung ist nach dem Einrichten **ausgeschaltet**. `--ohne-druckserver` beim Start schaltet sie (und die [Bereinigung der Druckwarteschlangen](#bereinigung-der-druckwarteschlangen)) für einen Start aus.
- Windows schreibt den **Dokumentnamen** nur ins Protokoll, wenn die Richtlinie „Allow job name in event logs“ (Computerkonfiguration > Administrative Vorlagen > Drucker; Registrierung `HKLM\SOFTWARE\Policies\Microsoft\Windows NT\Printers\ShowJobTitleInEventLogs` = 1) eingeschaltet ist (`printstat set-druckserver --dokumentnamen`). Der Server speichert Dokumentnamen außerdem nur, wenn das in Einstellungen > Druckserver ausdrücklich eingeschaltet wird.
- Das Protokoll kennt **keine Farbinformation**. Die Seitenzahl enthält Kopien. Bei Aufträgen, die der Client selbst aufbereitet, kann sie 0 sein; die Statistik führt solche Aufträge getrennt als „ohne Seitenzahl“.
- Der Server liest, was Windows noch aufbewahrt. Ist das Protokoll zu klein, gehen bei vielen Aufträgen Einträge verloren, bevor sie abgerufen werden (der Reiter Druckserver warnt bei einem sehr kleinen Protokoll).
- Das Konto des Servers braucht Leserecht auf das Protokoll (Administrator, SYSTEM oder „Ereignisprotokollleser“). Der Active-Directory-Abgleich liest Anzeigenamen mit dem Konto des Servers (gewöhnliche Leserechte reichen) und lässt sich in den Einstellungen abschalten.
- Ist das Verzeichnis kurz nicht erreichbar („Der Verzeichnisdienst ist nicht verfügbar“), fragt der Server jeden Benutzer bis zu dreimal ab und überspringt gescheiterte Benutzer; sie kommen beim nächsten Abgleich wieder dran. Scheitern zwei Benutzer hintereinander, bricht er den Stapel ab und versucht es nach 10 Minuten erneut. Der Hinweis im Reiter Druckserver nennt nur die Meldung von Windows, ohne die Stelle im Skript.

## Datenschutz

Die Statistik enthält personenbezogene Daten (Konto, Name, Druckverhalten, auf Wunsch Dokumentnamen). Sie ist nur Administratoren zugänglich (Menü, Benutzer-APIs, Protokolle, Berichte an eingetragene Empfänger), die E-Mail-Adresse steht in keinem Export, alte Aufträge werden nach der Aufbewahrungsdauer gelöscht, und ein Benutzer lässt sich auf seiner Detailseite vollständig löschen (auf Wunsch gleichzeitig von der Erfassung ausnehmen). Vor dem Einschalten Datenschutzbeauftragte und Personalvertretung einbeziehen und die Benutzer informieren; Berichte mit dem Inhalt „Benutzer“ nur an berechtigte Empfänger senden.

## Drucker des Druckservers und Geräte

Ein Druckauftrag nennt nur den Namen des Druckers auf dem Druckserver. Damit er einem Gerät der Statistik zugeordnet werden kann, liest der Server die **lokal freigegebenen Drucker** des Rechners (aus der Registrierung des Druckspoolers, ersatzweise per WMI: `Win32_Printer`, Anschlüsse aus `Win32_TCPIPPrinterPort`) und ordnet sie den Geräten der Geräteliste zu (Tabelle `stat_druckwarteschlange`):

- **Automatisch** über die Adresse des Druckeranschlusses: Sie wird mit der Adresse des Geräts (Einstellungen > Geräte verwalten) verglichen, als IP-Adresse oder Hostname (auch kurzer Hostname und Namensauflösung). Steht die Adresse nur im Namen des Anschlusses (`IP_192.0.2.2`), wird sie dort gelesen.
- **Von Hand** unter Einstellungen > **Geräte verwalten**: Schaltfläche „Drucker des Druckservers zuordnen …“ (alle Drucker mit Auswahl des Geräts) oder im Dialog „Gerät bearbeiten“ (Feld „Drucker auf dem Druckserver“). Eine Zuordnung von Hand bleibt beim Abgleich erhalten, auch „(kein Gerät)“.
- Die Geräteliste zeigt je Gerät die zugeordneten Drucker. Der Abgleich läuft beim Öffnen der Geräteliste (höchstens alle 5 Minuten, die Seite erscheint dabei sofort und lädt die Drucker nach), im Lauf der Erfassung (alle 15 Minuten) und über „Drucker neu einlesen“. Drucker, die es auf dem Druckserver nicht mehr gibt, bleiben erhalten, solange Aufträge von ihnen gespeichert sind.
- Die **Seite eines Geräts** zeigt die Karte „Letzte Druckaufträge“: Zeit, Benutzer (mit Link zur Benutzerseite), Arbeitsplatz, Seiten, Größe und, falls eingeschaltet, der Dokumentname, dazu die Summen im gewählten Zeitraum. Die Karte ist personenbezogen und deshalb **nur für Administratoren** sichtbar; der Server liefert die Daten auch nur ihnen. Sie zeigt, was über den Druckserver gedruckt wurde; Kopien und Drucke direkt am Gerät erscheinen dort nicht.

## Bereinigung der Druckwarteschlangen

Ein Auftrag mit Fehler hält die Warteschlange seines Druckers an, und manche Aufträge lassen sich nicht mehr löschen. Der Server kann die Warteschlangen aller Drucker des Druckservers deshalb regelmäßig prüfen und aufräumen. Die Bereinigung ist unabhängig von der Erfassung, **nach der Installation ausgeschaltet** und gehört zu Einstellungen > Druckserver (Karte „Bereinigung der Druckwarteschlangen“). Sie gibt es nur unter Windows.

Je Prüfung (Standard: alle 60 Sekunden) gelten drei Stufen. Jede lässt sich mit dem Wert 0 ausschalten:

| Stufe | Einstellung | Standard | Wirkung |
|---|---|---|---|
| Fehler | Aufträge mit Fehler entfernen nach | 30 Sekunden | Aufträge, deren Status „Error“ enthält (auch „Printing, Error“; so meldet Windows den Status), werden entfernt, sobald sie so lange in der Warteschlange stehen. |
| Alter | Aufträge entfernen nach | 3600 Sekunden (1 Stunde) | Aufträge, die so lange in der Warteschlange stehen, werden entfernt. Ein Auftrag, der beide Bedingungen erfüllt, wird einmal entfernt (Grund „Fehler“). |
| Hängend | Spooler zurücksetzen nach | 7200 Sekunden (2 Stunden) | Steht ein Auftrag trotz der ersten beiden Stufen so lange da (typisch: Status „Deleting“), wird der Dienst „Druckwarteschlange“ (Spooler) angehalten, die Spooldateien dieser Aufträge (`<Nummer, mindestens fünfstellig>.SPL` und `.SHD`, zum Beispiel `00012.SPL` für Auftrag 12) und alte temporäre Dateien (`*.tmp`, älter als diese Frist) im Spoolordner werden gelöscht, und der Dienst wird wieder gestartet. |

Wichtig zu wissen:

- **Entfernte Aufträge werden nicht gedruckt und lassen sich nicht wiederherstellen.** Aufträge, die schon im Status „Deleting“ stehen, überspringen die Stufen „Fehler“ und „Alter“ und kommen erst in der Stufe „Hängend“ an die Reihe.
- Während der dritten Stufe kann etwa eine halbe Minute lang niemand drucken. Der Server setzt den Spooler deshalb höchstens alle 10 Minuten zurück, startet ihn auch nach Fehlern bis zu dreimal neu und lässt einen laufenden Eingriff beim Beenden des Servers zu Ende laufen. Scheitert das Starten, steht ein Fehler im Protokoll.
- Der Spoolordner kommt aus der Registrierung (`DefaultSpoolDirectory`), sonst gilt `%SystemRoot%\System32\spool\PRINTERS`. Temporäre Dateien löscht der Server nur in einem Ordner, der `PRINTERS` heißt.
- Der Server braucht dafür die Rechte eines lokalen Administrators; als geplante Aufgabe unter dem Konto SYSTEM (wie von `printstat install` eingerichtet) genügt das. Fehlen sie, steht die Fehlermeldung von Windows im Protokoll.
- Die Bereinigung nutzt PowerShell mit dem Modul PrintManagement (`Get-PrintJob`, `Remove-PrintJob`), das auf Windows Server und Windows 10/11 mitgeliefert wird.

**Protokoll.** Jede Handlung steht im Server-Protokoll (Menü Logs, Suchwort `Druckbereinigung`), ein Eintrag je Auftrag:

```
2026-12-18 12:00:07 [INFO] Druckbereinigung: Auftrag entfernt: Grund=Fehler, Auftrag=3, Drucker="HP LaserJet", Benutzer=mueller, Eingereicht="2026-12-18 11:59:20", Status=Error
```

Dazu kommen Einträge, wenn die Bereinigung ein- oder ausgeschaltet oder ihre Fristen geändert werden, wenn der Spooler angehalten und gestartet wird, und bei Fehlern (Warteschlange nicht lesbar, Auftrag nicht entfernbar, Spooler lässt sich nicht starten). Ein Fehler, der bei jeder Prüfung wiederkehrt, steht nur beim ersten Mal und noch einmal, wenn er verschwindet. Der **Dokumentname** steht nur im Protokoll, wenn „Dokumentnamen speichern“ eingeschaltet ist. Der Reiter zeigt den letzten Lauf und die Zahl der seit dem Start entfernten Aufträge.

## Druckweg: Druckserver oder direkt am Gerät

Übersicht, Geräteliste und die Seite eines Geräts teilen die Seiten nach dem Druckweg:

- **Über den Druckserver:** Seiten der erfassten Druckaufträge über die Drucker, die dem Gerät zugeordnet sind.
- **Direkt am Gerät:** Zählerstand des Geräts abzüglich dieser Seiten, also Kopien und Drucke am Druckserver vorbei (USB-Stick, Direktdruck, Faxausdruck).
- **Ohne Aufteilung:** Seiten an Tagen vor dem ersten gespeicherten Druckauftrag. Für sie gibt es nur den Zählerstand.

Gerechnet wird je Gerät und Tag. Geräte ohne zugeordneten Drucker zählen vollständig als direkt. Meldet der Druckserver mehr Seiten, als der Zähler zeigt, zählt der Rest am Folgetag mit; was dann noch übrig ist (abgebrochene oder nicht abgeholte Aufträge), wird nicht mitgezählt und in der Karte genannt. Die Aufteilung enthält keine Benutzer und ist für alle angemeldeten Benutzer sichtbar. Voraussetzung: eingeschaltete Erfassung und zugeordnete Drucker.

Weiter: [Betrieb](08-betrieb.md)
