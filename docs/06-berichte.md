# Berichte

[Dokumentation](README.md) · Zurück: [Anmeldung und Zugriff](05-anmeldung-und-zugriff.md) · Weiter: [Druckserver](07-druckserver.md)

Berichte lassen sich zeitgesteuert per E-Mail versenden (Einstellungen > **Berichte**, Wochentag und Uhrzeit) oder sofort: in der Berichtsliste mit „Jetzt senden“ (gespeicherter Bericht, Eintrag im Verlauf) oder im Berichtsdialog mit „Jetzt senden“ (auch für einen noch nicht gespeicherten Bericht, der Zeitplan bleibt unberührt). Die **Vorschau** im Berichtsdialog zeigt die Mail vor dem Senden. Bei einem Bericht lassen sich Zeitraum, Inhalt (z. B. Kennzahlen, Verlauf, Geräte, Material, Fehler, nicht erreichbare Geräte) und CSV-Anhänge wählen.

Hier die Vorschau eines Wochenberichts mit Demodaten:

<img src="images/bericht.png" alt="Vorschau eines Wochenberichts" width="480">

## E-Mail-Versand

Unter Einstellungen > **E-Mail (SMTP)** stehen Mailserver, Port, Verschlüsselung, Absender und Zugangsdaten (SMTP mit Benutzer und Kennwort nur mit STARTTLS oder SSL/TLS; ohne Verschlüsselung lässt sich die Kombination nicht speichern). Mit einer Testnachricht lässt sich der Versand prüfen.

**HELO/EHLO:** Hier lässt sich der Name eintragen, mit dem sich der Server beim Mailserver meldet (z. B. `drucker.example.org`; Buchstaben ohne Umlaute, Ziffern, Punkt, Bindestrich oder eine IP in eckigen Klammern). Leer bleibt der Computername. Die Testnachricht nennt den verwendeten HELO-Namen.

## Berichte je Standort

Unter **Einstellungen > Berichte > Empfänger je Standort** lassen sich je Standort zusätzliche E-Mail-Adressen eintragen. Ein Bericht mit der Option „Zusätzlich je Standort an die Empfänger des Standorts senden“ geht als Gesamtbericht an seine Empfänger und außerdem je Standort, nur mit den Geräten dieses Standorts, an die dort eingetragenen Adressen. Auswertungen der Benutzer sind in den Standortberichten nicht enthalten. Die Vorschau im Berichtsdialog lässt sich auf einen Standort umschalten; der Verlauf des Berichts nennt, an wie viele Standorte gesendet wurde.

## Berichte nur für ausgewählte Geräte

Im Berichtsdialog (**Einstellungen > Berichte > Bearbeiten**) legt das Feld **Geräte** fest, für welche Drucker der Bericht gilt: „Alle Geräte“ (Standard) oder „Nur ausgewählte Geräte“. Die Auswahl erfolgt in einer nach Standort gruppierten Liste mit Suche und „Alle an/aus“ je Standort. Ein Bericht mit Auswahl enthält ausschließlich diese Geräte: Kennzahlen, Verlauf, Standorte, Top-Geräte, Verbrauchsmaterial, Fehler, nicht erreichbare Geräte, Druckweg und die CSV-Anhänge. Der Berichtskopf nennt die Auswahl.

- **Auswertungen der Benutzer** zählen nur Druckaufträge über Warteschlangen des Druckservers, die einem der gewählten Geräte zugeordnet sind (Einstellungen > Geräte verwalten > „Drucker des Druckservers zuordnen …“). Aufträge über nicht zugeordnete Drucker fehlen in einem Bericht mit Auswahl.
- **Zusammen mit „je Standort“:** Die Standortberichte enthalten dann nur die gewählten Geräte des jeweiligen Standorts. Standorte ohne eines dieser Geräte bekommen keinen Bericht (der Verlauf nennt, wie viele übersprungen wurden).
- **Gespeichert** wird die Auswahl als JSON in der Einstellung `bericht.geraete` (Tabelle `stat_einstellung`, Schlüssel = Berichts-ID, Werte = `geraet_id`). Es ist kein zusätzliches Datenbankrecht nötig. Wird ein Bericht gelöscht, entfällt auch seine Auswahl.
- **Gelöschte Geräte:** Sind alle gewählten Geräte nicht mehr vorhanden, wird der Bericht nicht versendet (Fehler im Verlauf), er geht nie ersatzweise an alle Geräte. Sind nur einzelne weggefallen, zeigt der Dialog einen Hinweis, und die Auswahl wird beim Speichern bereinigt.

## Benutzerberichte

Ein eigener Berichtstyp „Neuer Benutzerbericht“ (Inhalt „Benutzer“, Anhang „Benutzer als CSV“ möglich) wertet die Druckaufträge je Benutzer aus, siehe [Druckserver](07-druckserver.md). Berichte mit dem Inhalt „Benutzer“ nur an berechtigte Empfänger senden.

Weiter: [Druckserver](07-druckserver.md)
