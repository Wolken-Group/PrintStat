# Sicherheit

[Dokumentation](README.md) · Zurück: [Betrieb](08-betrieb.md) · Weiter: [Entwicklung](10-entwicklung.md)

Der Server ist für den Betrieb im internen Netz gedacht und so gebaut, dass ein einzelner Rechner im Netz ihn weder lahmlegen noch Daten oder Kennwörter abgreifen kann.

**Verbindungen.** Alle Verbindungen (HTTP und HTTPS) nimmt eine eigene Annahmeschicht entgegen; der eigentliche HTTP-Server lauscht nur auf der Schleifenadresse. TLS beendet der Server selbst mit rustls (TLS 1.2 und 1.3). Eine Anfrage erreicht die Arbeitsfäden erst, wenn sie vollständig da ist. Es gelten feste Grenzen:

| Grenze | Wert |
| --- | --- |
| Gleichzeitige Verbindungen insgesamt / je Adresse | 1024 / 256 (ruhende Verbindungen weichen zuerst) |
| TLS-Handshake | 15 Sekunden |
| Anfrage vollständig (Kopf und Inhalt) | 30 Sekunden |
| Ruhende Verbindung | 120 Sekunden |
| Kopf einer Anfrage / Inhalt | 64 KB / 256 KB |
| Antwort wird nicht abgeholt | Verbindung endet nach 60 Sekunden (zuzüglich 1 Sekunde je 4 KB) |

Wer eine Anfrage nur anfängt, sehr langsam sendet oder Antworten nicht abholt, hält damit nur seine eigene Verbindung, bis die Frist sie schließt.

**Browser.** Jede Antwort trägt Schutzköpfe (Content-Security-Policy ohne fremde Quellen und ohne eingebettete Skripte, kein Einbetten in fremde Seiten, `nosniff`, `Cross-Origin-Opener-Policy`, `Cross-Origin-Resource-Policy`, `Referrer-Policy`, `Permissions-Policy`). Schreibende Anfragen nimmt der Server nur von der eigenen Oberfläche an (eigener Kopf, Herkunft und `Sec-Fetch-Site` werden geprüft, das Cookie ist `SameSite=Strict`) und nur von Administratoren. Die Oberfläche setzt Daten ausschließlich als Text ein, nie als HTML. `Strict-Transport-Security` wird bewusst nicht gesendet: Es gälte für alle Ports des Rechnernamens und würde den HTTP-Port (Umleitung) und andere HTTP-Dienste desselben Rechners unerreichbar machen.

**Anmeldung.** Kennwörter werden nur an den Domänencontroller weitergereicht, nie gespeichert oder protokolliert. Sitzungen sind zufällige Token (256 Bit), der Server kennt nur deren Hashwert. Fehlversuche werden je Konto und je Adresse gebremst. Mit „Zertifikat des Domänencontrollers prüfen“ ist auch die Gegenstelle der Anmeldung gesichert (siehe [Anmeldung und Zugriff](05-anmeldung-und-zugriff.md#einstellungen--anmeldung)).

**Auf dem Server.** Zugangsdaten, Schlüsseldatei, private Schlüssel, Protokolle und abgelegte Fehlerseiten werden so angelegt, dass nur das Konto des Servers sie lesen kann (Linux: Rechte 0600 bzw. 0700; Windows: Rechte des Ordners, der Installer beschränkt ihn auf SYSTEM und Administratoren). Programme des Betriebssystems (PowerShell, `icacls`, `wevtutil` und andere) startet der Server unter Windows immer mit vollem Pfad aus dem Systemordner. Ein Eintrag im Protokoll ist immer genau eine Zeile; Zeilenumbrüche und Steuerzeichen aus Namen oder Meldungen fremder Systeme werden ersetzt.

**Update.** Nur Administratoren sehen und bedienen die Update-Seite. Der Server lädt nur von GitHub, nur über HTTPS und folgt Weiterleitungen nur auf Adressen von GitHub. Der Token geht nie an andere Hosts und nie an den Browser. Ein Paket wird nur installiert, wenn seine SHA-256-Prüfsumme zu dem Wert passt, den GitHub meldet, und wenn das neue Programm im Test die erwartete Version nennt. Aus dem Archiv wird ausschließlich die Programmdatei gelesen (kein Pfad aus dem Archiv wird verwendet).

**Abfrage der Geräte.** Antworten der Geräte gelten als nicht vertrauenswürdig: Antworten sind in der Größe begrenzt, und Texte der Geräte gelangen nur als Text in Oberfläche, Berichte und CSV-Dateien (Zellen, die wie Formeln beginnen, werden entschärft).

## Empfehlungen für den Betrieb

- HTTPS einrichten, HTTP umleiten oder abschalten und „Nur über HTTPS anmelden“ einschalten. Über HTTP gehen Kennwörter und Sitzungen lesbar durch das Netz.
- „Zertifikat des Domänencontrollers prüfen“ einschalten.
- Datenbank auf einem anderen Rechner: `--db-sslmode verify-full` mit einem Zertifikat, dem der Rechner vertraut. Die Vorgabe `prefer` verschlüsselt nur, wenn der Datenbankserver es anbietet, und prüft ihn nicht; der Server weist beim Start darauf hin.
- SMTP mit Benutzer und Kennwort nur mit STARTTLS oder SSL/TLS (ohne Verschlüsselung lässt sich die Kombination nicht mehr speichern).
- Linux: eigenes Dienstkonto (`--dienst-benutzer`). Windows: Installation über das Setup-Programm mit der Option „Installationsordner absichern“.
- Die Ports nur für die Netze freigeben, die das Dashboard brauchen. `--auth Keine` nie im Betrieb verwenden.
- Updates einspielen. Die Abhängigkeiten werden in der CI wöchentlich gegen die Datenbank bekannter Lücken geprüft (`cargo audit`).

## Grenzen

SNMP v1/v2c ist unverschlüsselt; die Community ist im Gerätenetz mitlesbar (Gerätenetz abtrennen, eigene Community für die Abfrage verwenden). Unter Windows sind die geschützten Werte an den Rechner gebunden, nicht an ein Konto: Wer als Administrator auf dem Server arbeitet, kann sie lesen. Gegen das Überfluten des Servers mit sehr vielen Verbindungen von vielen Adressen hilft nur die Firewall.

Sicherheitslücken bitte vertraulich melden, siehe [`SECURITY.md`](../SECURITY.md).

Weiter: [Entwicklung](10-entwicklung.md)
