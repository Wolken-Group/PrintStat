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

- Die Erfassung ist nach dem Einrichten **ausgeschaltet**. `--ohne-druckserver` beim Start schaltet sie für einen Start aus.
- Windows schreibt den **Dokumentnamen** nur ins Protokoll, wenn die Richtlinie „Allow job name in event logs“ (Computerkonfiguration > Administrative Vorlagen > Drucker; Registrierung `HKLM\SOFTWARE\Policies\Microsoft\Windows NT\Printers\ShowJobTitleInEventLogs` = 1) eingeschaltet ist (`printstat set-druckserver --dokumentnamen`). Der Server speichert Dokumentnamen außerdem nur, wenn das in Einstellungen > Druckserver ausdrücklich eingeschaltet wird.
- Das Protokoll kennt **keine Farbinformation**. Die Seitenzahl enthält Kopien. Bei Aufträgen, die der Client selbst aufbereitet, kann sie 0 sein; die Statistik führt solche Aufträge getrennt als „ohne Seitenzahl“.
- Der Server liest, was Windows noch aufbewahrt. Ist das Protokoll zu klein, gehen bei vielen Aufträgen Einträge verloren, bevor sie abgerufen werden (der Reiter Druckserver warnt bei einem sehr kleinen Protokoll).
- Das Konto des Servers braucht Leserecht auf das Protokoll (Administrator, SYSTEM oder „Ereignisprotokollleser“). Der Active-Directory-Abgleich liest Anzeigenamen mit dem Konto des Servers (gewöhnliche Leserechte reichen) und lässt sich in den Einstellungen abschalten.

## Datenschutz

Die Statistik enthält personenbezogene Daten (Konto, Name, Druckverhalten, auf Wunsch Dokumentnamen). Sie ist nur Administratoren zugänglich (Menü, Benutzer-APIs, Protokolle, Berichte an eingetragene Empfänger), die E-Mail-Adresse steht in keinem Export, alte Aufträge werden nach der Aufbewahrungsdauer gelöscht, und ein Benutzer lässt sich auf seiner Detailseite vollständig löschen (auf Wunsch gleichzeitig von der Erfassung ausnehmen). Vor dem Einschalten Datenschutzbeauftragte und Personalvertretung einbeziehen und die Benutzer informieren; Berichte mit dem Inhalt „Benutzer“ nur an berechtigte Empfänger senden.

## Drucker des Druckservers und Geräte

Ein Druckauftrag nennt nur den Namen des Druckers auf dem Druckserver. Damit er einem Gerät der Statistik zugeordnet werden kann, liest der Server die **lokal freigegebenen Drucker** des Rechners (aus der Registrierung des Druckspoolers, ersatzweise per WMI: `Win32_Printer`, Anschlüsse aus `Win32_TCPIPPrinterPort`) und ordnet sie den Geräten der Geräteliste zu (Tabelle `stat_druckwarteschlange`):

- **Automatisch** über die Adresse des Druckeranschlusses: Sie wird mit der Adresse des Geräts (Einstellungen > Geräte verwalten) verglichen, als IP-Adresse oder Hostname (auch kurzer Hostname und Namensauflösung). Steht die Adresse nur im Namen des Anschlusses (`IP_192.0.2.2`), wird sie dort gelesen.
- **Von Hand** unter Einstellungen > **Geräte verwalten**: Schaltfläche „Drucker des Druckservers zuordnen …“ (alle Drucker mit Auswahl des Geräts) oder im Dialog „Gerät bearbeiten“ (Feld „Drucker auf dem Druckserver“). Eine Zuordnung von Hand bleibt beim Abgleich erhalten, auch „(kein Gerät)“.
- Die Geräteliste zeigt je Gerät die zugeordneten Drucker. Der Abgleich läuft beim Öffnen der Geräteliste (höchstens alle 5 Minuten, die Seite erscheint dabei sofort und lädt die Drucker nach), im Lauf der Erfassung (alle 15 Minuten) und über „Drucker neu einlesen“. Drucker, die es auf dem Druckserver nicht mehr gibt, bleiben erhalten, solange Aufträge von ihnen gespeichert sind.
- Die **Seite eines Geräts** zeigt die Karte „Letzte Druckaufträge“: Zeit, Benutzer (mit Link zur Benutzerseite), Arbeitsplatz, Seiten, Größe und, falls eingeschaltet, der Dokumentname, dazu die Summen im gewählten Zeitraum. Die Karte ist personenbezogen und deshalb **nur für Administratoren** sichtbar; der Server liefert die Daten auch nur ihnen. Sie zeigt, was über den Druckserver gedruckt wurde; Kopien und Drucke direkt am Gerät erscheinen dort nicht.

## Druckweg: Druckserver oder direkt am Gerät

Übersicht, Geräteliste und die Seite eines Geräts teilen die Seiten nach dem Druckweg:

- **Über den Druckserver:** Seiten der erfassten Druckaufträge über die Drucker, die dem Gerät zugeordnet sind.
- **Direkt am Gerät:** Zählerstand des Geräts abzüglich dieser Seiten, also Kopien und Drucke am Druckserver vorbei (USB-Stick, Direktdruck, Faxausdruck).
- **Ohne Aufteilung:** Seiten an Tagen vor dem ersten gespeicherten Druckauftrag. Für sie gibt es nur den Zählerstand.

Gerechnet wird je Gerät und Tag. Geräte ohne zugeordneten Drucker zählen vollständig als direkt. Meldet der Druckserver mehr Seiten, als der Zähler zeigt, zählt der Rest am Folgetag mit; was dann noch übrig ist (abgebrochene oder nicht abgeholte Aufträge), wird nicht mitgezählt und in der Karte genannt. Die Aufteilung enthält keine Benutzer und ist für alle angemeldeten Benutzer sichtbar. Voraussetzung: eingeschaltete Erfassung und zugeordnete Drucker.

Weiter: [Betrieb](08-betrieb.md)
