# Anmeldung und Zugriff

[Dokumentation](README.md) · Zurück: [Weboberfläche](04-weboberflaeche.md) · Weiter: [Berichte](06-berichte.md)

## Anmeldung mit Active Directory

Wer die Seite aufruft, sieht zuerst eine **Anmeldeseite**. Der Server prüft Benutzername und Kennwort beim Domänencontroller und führt danach eine Sitzung (Cookie `DSSitzung`, nur für diese Seite, `HttpOnly`, `SameSite=Strict`, bei HTTPS zusätzlich `Secure`). Im Browser werden **weder NTLM noch Kerberos** verwendet; ein SPN und Browsereinstellungen (Zone „Lokales Intranet“) sind nicht nötig. Der Server kann unter jedem Konto laufen, auch als SYSTEM oder mit einem lokalen Konto, und muss nur einen Domänencontroller erreichen (TCP 389, bei LDAPS 636). Die Anmeldung läuft über LDAP und funktioniert auch auf einem Linux-Server; dort Domäne und Domänencontroller unter Einstellungen > Anmeldung eintragen.

Technik: Der Server meldet sich mit Name und Kennwort des Benutzers per LDAP am Domänencontroller an (das prüft das Kennwort) und liest über dieselbe Verbindung das Konto und dessen Gruppen (`tokenGroups`, also einschließlich verschachtelter Gruppen). Danach meldet er sich mit dem gefundenen Verzeichniseintrag und demselben Kennwort ein zweites Mal an: Die Sitzung gehört damit immer dem Konto, zu dem das Kennwort passt, auch wenn ein Anmeldename im Verzeichnis mehrdeutig ist (gleicher Name in einer vertrauten Domäne, doppelter Anmeldename). Ist ein Name nicht eindeutig, wird die Anmeldung abgelehnt. Das Konto des Servers braucht dafür keine Rechte im Verzeichnis. Ist der Server kein Mitglied der Domäne, die Domäne unter Einstellungen > Anmeldung eintragen.

Erlaubt sind die Eingaben `name`, `DOMÄNE\name` und `name@domäne.example`. Es melden sich nur Konten der eingestellten Domäne an. Gesperrte oder deaktivierte Konten und falsche Kennwörter erhalten dieselbe Meldung („Benutzername oder Kennwort ist falsch.“).

### Einstellungen > Anmeldung

Nur für Administratoren.

- **Domäne** und **Domänencontroller**: leer = die Domäne des Servers und ein automatisch gefundener Domänencontroller. „Verbindung prüfen“ testet das.
- **Verbindung**: „signiert und verschlüsselt“ (Standard, Port 389 mit StartTLS, das Kennwort wird nicht im Klartext übertragen) oder **LDAPS** (Port 636). Beide Wege setzen ein Zertifikat auf dem Domänencontroller voraus.
- **Zertifikat des Domänencontrollers prüfen** (empfohlen, bei neuen Installationen eingeschaltet): Der Server meldet sich nur an einem Domänencontroller an, dessen Zertifikat von einer Zertifizierungsstelle aus dem Zertifikatsspeicher des Rechners stammt und auf den Namen des Ziels ausgestellt ist. Ohne die Prüfung ist die Verbindung zwar verschlüsselt, ein Angreifer im Netz könnte sich aber als Domänencontroller ausgeben und Kennwörter mitlesen. Steht im Zertifikat nur der Name des Domänencontrollers (nicht der Domäne), unter „Domänencontroller“ dessen vollständigen Namen eintragen. „Verbindung prüfen“ zeigt, ob das Zertifikat anerkannt wird; beim Speichern wird die Prüfung ausprobiert, und schlägt sie fehl, bleibt die Einstellung unverändert (niemand sperrt sich aus). Installationen, die von einer älteren Version kommen, behalten zunächst das bisherige Verhalten ohne Prüfung; der Server weist beim Start und in den Einstellungen darauf hin.
- **Zugelassene Gruppen**: leer = jedes aktive Konto der Domäne darf Dashboards ansehen. Mit Einträgen (Name, `DOMÄNE\Name` oder SID, eine je Zeile) nur deren Mitglieder (verschachtelte Sicherheitsgruppen zählen mit). Administratoren dürfen sich immer anmelden. Lässt sich die Gruppenliste eines Kontos nicht lesen, wird der Zugang verweigert.
- **Abmeldung nach Inaktivität** (Standard 60 Minuten) und **längste Sitzungsdauer** (Standard 12 Stunden). Die automatische Aktualisierung der Dashboards hält eine Sitzung nicht offen. Sitzungen liegen nur im Speicher und enden mit einem Neustart des Servers.
- **Nur über HTTPS anmelden**: Anmeldungen über HTTP werden abgelehnt, außer direkt auf dem Server (`localhost`). Erst einschalten, wenn die HTTPS-Adresse getestet ist. Über HTTP wird das Kennwort sonst im Netz lesbar übertragen; die Anmeldeseite warnt davor.

**Schutz vor Raten:** Fünf falsche Kennwörter für ein Konto oder zwanzig von einer Adresse innerhalb von zehn Minuten sperren die Anmeldung für fünf Minuten (HTTP 429); außerdem dauert jede falsche Anmeldung etwas länger. Die Kontosperrungsrichtlinie der Domäne zählt falsche Kennwörter ebenfalls. Jede Anmeldung und jede Sperre steht im Protokoll (`logs`), Kennwörter nie.

`--auth Keine` schaltet die Anmeldung ab (nur zum Testen; Administrator ist dann nur, wer vom Server selbst über `localhost` zugreift). Der Server antwortet in dieser Betriebsart nur unter seiner IP-Adresse, `localhost` oder seinem Rechnernamen, nicht unter fremden Namen.

## Administratoren

Einstellungen ändern dürfen die Konten und Gruppen aus der Liste „Administratoren“ (Einstellungen > Allgemein, identisch mit der Liste unter Einstellungen > Zugriff). Ist die Liste leer, sind es Domänen- und Organisations-Administratoren, lokale Administratoren des Servers (auch bei einem Browser ohne erhöhte Rechte) und das Konto, unter dem der Server läuft. Wer ausgesperrt ist, startet den Server einmalig mit `--administratoren "DOMAENE\Konto"` (`printstat run ...`); die Liste wird dabei gespeichert.

## Zugriff je Gruppe und Standort

Unter **Einstellungen > Zugriff** wird festgelegt, welche Gruppen aus dem Active Directory die Statistiken welcher Standorte sehen.

- Je Gruppe (Name, `DOMÄNE\Name` oder SID; auch ein einzelnes Konto) die Standorte anhaken oder „Alle Standorte“ wählen.
- **Nur eingetragene Gruppen können sich anmelden.** Administratoren sehen immer alles und brauchen keinen Eintrag.
- Eingeschränkte Benutzer sehen in allen Dashboards, Listen, Auswahllisten und CSV-Exporten nur die Geräte ihrer Standorte. Der Server filtert die Daten, nicht die Oberfläche.
- Mehrere Gruppen eines Kontos addieren sich. Geräte ohne Standort sehen nur Administratoren und Gruppen mit „Alle Standorte“.
- Die Gruppen liest der Server bei der Anmeldung; eine neue Mitgliedschaft gilt ab der nächsten Anmeldung. Änderungen an den Regeln gelten sofort.
- Die Liste „Zugelassene Gruppen“ unter Einstellungen > Anmeldung ist eine zusätzliche Einschränkung und kann leer bleiben.
- Die Regeln liegen in der Datenbank (`stat_einstellung`, Schlüssel `zugriff.regeln`).

Weiter: [Berichte](06-berichte.md)
