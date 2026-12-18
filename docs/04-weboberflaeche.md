# Weboberfläche

[Dokumentation](README.md) · Zurück: [Geräte und Abfrage](03-geraete-und-abfrage.md) · Weiter: [Anmeldung und Zugriff](05-anmeldung-und-zugriff.md)

PrintStat zeigt alles im Browser: Dashboards, Listen, Berichte und alle Einstellungen. Die Bilder in dieser Dokumentation zeigen die Oberfläche mit frei erfundenen Demodaten (Beispielstandorte, Adressen aus dem Dokumentationsbereich 192.0.2.0/24, erfundene Benutzer).

## Menü und Auswahl

Das Menü oben führt zu **Übersicht**, **Geräte**, **Material**, **Fehler**, **Benutzer** und **Logs** (diese beiden nur für Administratoren) und **Einstellungen**. Rechts stehen, falls ein Update bereitsteht, der Hinweis darauf (nur für Administratoren), der Umschalter des Farbschemas (Auto, Hell, Dunkel; Auto folgt dem Browser), der angemeldete Benutzer und „Abmelden“.

Die Seiten Übersicht, Geräte und Fehler haben oben dieselbe Auswahl:

- **Zeitraum:** Heute, Gestern, 7 Tage, 30 Tage, 90 Tage, Dieser Monat, Vormonat, Dieses Jahr oder frei von/bis. „Einzelner Tag“ zeigt genau einen Tag und blättert mit Vortag und Folgetag.
- **Standort** und **Gerät** schränken alle Zahlen der Seite ein. Benutzer mit eingeschränktem Zugriff sehen nur ihre Standorte (siehe [Zugriff je Gruppe und Standort](05-anmeldung-und-zugriff.md#zugriff-je-gruppe-und-standort)).
- „Aktualisieren“ lädt neu; „Stand“ nennt, wann die Zahlen zuletzt berechnet wurden. Die Seite aktualisiert sich außerdem von selbst.

Die Auswahl steht in der Adresse der Seite. Eine Ansicht lässt sich also als Lesezeichen speichern oder weitergeben.

## Übersicht

![Übersicht](images/uebersicht.png)

Oben stehen vier Kennzahlen: die **Seiten im Zeitraum** (mit dem Vergleich zur Vorperiode), der **Farbanteil**, die Zahl der Geräte mit **kritischem Toner** und der **Gerätestatus** als Leiste (In Ordnung, Fehler, Keine Daten, Nicht erreichbar, Inaktiv).

Darunter folgen:

- **Druckserver oder direkt am Gerät:** wie viele Seiten über den Windows-Druckserver liefen und wie viele direkt am Gerät entstanden (siehe [Druckweg](07-druckserver.md#druckweg-druckserver-oder-direkt-am-gerät)).
- **Seiten pro Tag** als Diagramm oder Tabelle, wahlweise gesamt, nach Druckweg, nach Farbe und Schwarzweiß oder nach Funktion (Kopie, Druck, Scan, Fax).
- **Durchschnitt je Wochentag**, **Seiten je Standort** und die **Geräte mit den meisten Seiten**.
- **Handlungsbedarf:** eine Liste der Hinweise, kritische zuerst, etwa Geräte ohne Daten, Fehlermeldungen und niedrige Tonerstände.

Die Oberfläche gibt es auch im dunklen Design:

<details>
<summary>Übersicht im dunklen Design</summary>

![Übersicht, dunkles Design](images/uebersicht-dunkel.png)

</details>

### Diagramme anklickbar

Jede Säule, jede Zeile einer Balkenliste und jedes Teil der Statusleiste lässt sich anklicken (oder mit Tab und Enter öffnen) und zeigt darunter die Einzelheiten: Wert, Anteil, Rang, Vergleich mit dem Durchschnitt und dem Vorwert, dazu Knöpfe wie „Nur diesen Tag anzeigen“ oder „Nur diesen Standort anzeigen“. Ein Klick auf einen Balken im Diagramm „Seiten pro Tag“ zeigt außerdem die Tage, Standorte und Geräte dahinter.

## Geräte

![Geräteliste](images/geraete.png)

Die Geräteliste zeigt je Gerät Standort, Raum, Status, **Erreichbarkeit**, die Seiten im Zeitraum (aufgeteilt nach Druckserver und direkt), den Farbanteil, den niedrigsten Tonerstand, den Zählerstand und den Zeitpunkt der letzten Daten. Das Suchfeld filtert nach Gerät, Standort, Raum und Modell, die Spaltenköpfe sortieren, und „CSV-Export“ speichert die Liste.

Ein Klick auf ein Gerät öffnet die **Geräteseite**: Name, Standort, Modell, Seriennummer und Adresse, den Freigabenamen auf dem Druckserver, die Erreichbarkeit (siehe [Erreichbarkeit](03-geraete-und-abfrage.md#erreichbarkeit-ping-und-snmp)), die Zähler im Zeitraum, die Aufteilung nach Druckweg und den Verlauf je Tag. Administratoren sehen dort außerdem die letzten Druckaufträge über den Druckserver.

![Gerätedetail](images/geraet.png)

## Material

![Material und Papier](images/material.png)

Der aktuelle Stand von Toner und Papier aller Geräte aus der jeweils letzten Abfrage. „Toner kritisch“ zählt Geräte mit höchstens 10 % Rest, „Toner niedrig“ solche mit höchstens 20 % (beide Schwellen sind unter Einstellungen > Allgemein änderbar). Je Gerät steht der Füllstand jeder Farbe, der niedrigste Wert, der Papierstatus der Fächer (z. B. „Niedrig“) und der Status des Geräts. „Nur niedrig / kritisch“ blendet alle übrigen Geräte aus.

## Fehler

![Fehler](images/fehler.png)

Die Seite listet die **aktuellen Fehlermeldungen** der Geräte (Meldung mit Schweregrad, Code und Zeitpunkt der letzten Abfrage), nennt, wie viele verschiedene Fehler im Zeitraum auftraten, und zeigt darunter, an wie vielen Geräten pro Tag Fehler gemeldet wurden. Welche Meldungen ein Gerät liefert, bestimmt der Abschnitt `Fehler` des [SNMP-Profils](03-geraete-und-abfrage.md#snmp-profile).

## Benutzer und Logs (nur Administratoren)

Auf einem Windows-Druckserver zeigt **Benutzer**, wer wie viel gedruckt hat. **Logs** zeigt das Server-Protokoll, die erfassten Druckaufträge und die Rohereignisse des Windows-Druckdienstes, jeweils live. Beides steht im Kapitel [Druckserver](07-druckserver.md).

![Benutzer](images/benutzer.png)

## Einstellungen

Einstellungen sind nur für Administratoren änderbar. Alles liegt in der Datenbank und wird im Browser gepflegt. Die Reiter:

| Reiter | Inhalt |
| --- | --- |
| Allgemein | Titel, Administratoren, Schwellen für Toner „niedrig“ (Standard 20 %) und „kritisch“ (10 %), „Offline nach (Minuten)“ (30), „Inaktiv nach (Tagen)“ (14), Standardzeitraum (30 Tage), automatische Aktualisierung (300 Sekunden), Zwischenspeicher (120 Sekunden), Hot Cache, Aufbewahrung der Protokolle (30 Tage) |
| Abfrage | Abfrage ein/aus, Intervall (5 Minuten), parallele Abfragen (8), Zeitlimit (300 Sekunden), Standard-Community (`public`) und SNMP-Version, Ping-Prüfung, Proxy für den Observium MIB Browser |
| Druckserver | Erfassung der Druckaufträge, Abrufintervall, Aufbewahrung, Ausschlussliste; Bereinigung der Druckwarteschlangen (Prüfintervall, Fristen für Fehler, Alter und hängende Aufträge) |
| Standorte | die Standortliste (auch per Import) |
| Zugriff | welche Gruppen welche Standorte sehen |
| Geräte verwalten | Geräte, Namen, Standort, Raum, Profil, Community, Drucker des Druckservers |
| SNMP-Profile | Profile bearbeiten, testen, aus Observium erzeugen |
| E-Mail (SMTP) | Mailserver für die Berichte |
| HTTPS | Zertifikat und Verhalten von HTTP |
| Anmeldung | Active Directory, Verbindung, Sitzungen |
| Berichte | Berichte, Zeitplan, Empfänger je Standort |
| Zählerzuordnung | Zähler den Kennzahlen zuordnen |
| System | Zustand des Servers, des Hot Cache und des Zwischenspeichers (mit „Zwischenspeicher leeren“) |
| Update | Prüfen und Installieren neuer Versionen |

Weiter: [Anmeldung und Zugriff](05-anmeldung-und-zugriff.md)
