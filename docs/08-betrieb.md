# Betrieb: HTTPS, Hot Cache und Update

[Dokumentation](README.md) · Zurück: [Druckserver](07-druckserver.md) · Weiter: [Sicherheit](09-sicherheit.md)

## HTTPS

Einstellungen > HTTPS: Quelle des Zertifikats wählen, entweder **Zertifikatsdateien** (PFX/P12 mit Kennwort, oder PEM-Zertifikat plus PEM-Schlüssel) oder, nur unter Windows, ein **Computerzertifikat** (Zertifikatspeicher „Lokaler Computer > Eigene Zertifikate“, nur Zertifikate mit exportierbarem privatem Schlüssel). Dateien lassen sich im Browser hochladen (Ablage im Ordner `zertifikate` neben dem Programm) oder als Pfad auf dem Server angeben. „Zertifikat prüfen“ zeigt Gültigkeit, Aussteller, Namen und Fingerabdruck, bevor gespeichert wird.

Der Server bedient HTTPS auf einem eigenen Port (Standard 8443) selbst (TLS 1.2 und TLS 1.3); es sind keine Administratorrechte und keine zusätzlichen Befehle nötig. Eine geänderte Einstellung (auch ein erneuertes Zertifikat) gilt nach einem **Neustart des Servers**.

- HTTP-Zugriff (Einstellung): auf HTTPS umleiten (307), parallel weiter anbieten oder abweisen. Der Aufruf über `http://localhost` vom Server selbst bleibt immer möglich, man sperrt sich also nicht aus.
- Klappt HTTPS nicht (Port belegt, Zertifikat unlesbar oder abgelaufen), startet der Server mit HTTP und zeigt den Grund im HTTPS-Tab.
- Notausgang: `printstat run --db-server <db> --ohne-https` ignoriert die HTTPS-Einstellungen für diesen Start.
- Der HTTPS-Port muss sich vom HTTP-Port unterscheiden.
- Private Schlüssel liegen in den hochgeladenen Dateien. Der Server legt sie so ab, dass nur sein Konto (und Administratoren) sie lesen kann; der Ordner `zertifikate` sollte ebenfalls nur dem Serverkonto offenstehen (der Installer richtet das ein).
- PEM: nur unverschlüsselte RSA-Schlüssel (PKCS#1 oder PKCS#8). Bei anderen Schlüsselarten (ECDSA, verschlüsselte Schlüssel) die Dateien mit `openssl pkcs12 -export` zu einer PFX zusammenfassen.
- Ein selbst signiertes Zertifikat verschlüsselt, Browser warnen aber, bis es auf den Arbeitsplätzen als vertrauenswürdig eingetragen ist.

## Hot Cache

Die Auswertungen der Oberfläche (Übersicht, Geräte, Fehler, Material) rechnet ein Hintergrundfaden vorab. Ein Aufruf liefert dann die fertige Antwort aus dem Speicher, auch gleich nach einem Abfragelauf. Vorberechnet wird für den Standardzeitraum und die Zeiträume der Schnellauswahl; was ein Benutzer sonst aufruft (Filter, andere Zeiträume, Geräteseiten), wird beim ersten Aufruf gerechnet und danach 20 Minuten nach der letzten Anfrage frisch gehalten.

- Neue Messwerte machen die Ansichten „veraltet“: Sie werden weiter ausgeliefert, bis die neu gerechnete Fassung bereitsteht. Änderungen an Einstellungen, Geräten, Standorten oder Zugriffsregeln gelten dagegen sofort.
- Jeder Zugriffsumfang hat seine eigenen Ansichten, ein Benutzer sieht nie die Antwort eines anderen Umfangs.
- Abschalten: Einstellungen > Allgemein > „Hot Cache“ oder `allgemein.cache_sekunden = 0`. Dann rechnet der Server wie bisher beim Aufruf.
- Der Kopf `X-Hot-Cache` der Antworten (`treffer`, `veraltet`, `berechnet`) und Einstellungen > System zeigen, ob und wie gut er arbeitet. Der Speicher liegt im Arbeitsspeicher; nach einem Neustart sind die Grundansichten nach wenigen Sekunden wieder da.

## Protokoll

Der Server schreibt sein Protokoll auf den Bildschirm und in den Ordner `logs` (`server_JJJJ-MM-TT.log`, eine Datei je Tag; die Aufbewahrung steht unter Einstellungen > Allgemein, Standard 30 Tage). Eine Zeile hat die Form

```
2026-12-18 12:00:07 [INFO] Druckbereinigung: Auftrag entfernt: Grund=Alter, Auftrag=5, Drucker="HP LaserJet", ...
```

- **Stufe:** `INFO` (normaler Ablauf), `WARN` (etwas ist nicht in Ordnung, der Betrieb läuft weiter) oder `FEHLER`. Das Menü Logs filtert danach.
- **Quelle:** Meldungen des Druckservers und der Bereinigung beginnen mit ihrem Namen (`Druckserver:`, `Druckbereinigung:`). Das Suchfeld im Menü Logs filtert danach.
- **Eine Zeile je Ereignis.** Zeilenumbrüche und Steuerzeichen in Namen (Drucker, Benutzer, Dokumente) ersetzt der Server, damit sich ein Eintrag nicht als mehrere ausgeben kann.
- **Zustandsmeldungen** (zum Beispiel „Abruf fehlgeschlagen“) stehen nur, wenn sich der Zustand ändert, nicht bei jeder Wiederholung. Das hält das Protokoll lesbar, wenn ein Fehler stundenlang andauert.
- **Angaben mit Namen=Wert:** Werte mit Leerzeichen, Komma oder Anführungszeichen stehen in Anführungszeichen.

## Update über GitHub

PrintStat aktualisiert sich aus den Releases eines GitHub-Repositorys (Einstellungen > Update, nur für Administratoren).

- **Suchen.** Der Server fragt `https://api.github.com` nach dem neuesten Release: höchstens einmal am Tag beim Öffnen der Oberfläche (abschaltbar) oder mit „Jetzt nach Updates suchen“. Gibt es eine neuere Version, erscheint für Administratoren oben „Update verfügbar“. Installiert wird nie von selbst, sondern nur nach Bestätigung.
- **Installieren.** Der Server lädt das Paket `printstat-v<Version>-<Plattform>.zip` (mit Fortschritt in Prozent), vergleicht dessen SHA-256-Prüfsumme mit dem Wert, den GitHub für den Anhang meldet (fehlt er, wird nicht installiert), entpackt nur das Programm, startet es einmal mit `version` als Test und tauscht es dann aus. Nur Windows und Linux, jeweils 64 Bit.
- **Linux.** Die Programmdatei wird atomar ersetzt, die bisherige bleibt als `printstat.alt` erhalten. Der Server fährt geordnet herunter und startet im selben Prozess mit der neuen Version neu, systemd sieht keinen Neustart. Zurück zur alten Version: `mv printstat.alt printstat` und den Dienst neu starten. Der Programmordner muss für das Dienstkonto beschreibbar sein (siehe [Als Dienst einrichten](01-installation.md#als-dienst-einrichten)).
- **Windows.** Der Server legt die einmalige Aufgabe `PrintStatUpdate` (SYSTEM) an. Sie startet die neue Programmdatei mit dem internen Befehl `update-anwenden`: Der Server wird beendet, die Datei getauscht (die bisherige bleibt als `printstat.exe.alt`) und die Aufgabe des Servers (`DruckerServer`) wieder gestartet. Antwortet der neue Server nicht innerhalb von 90 Sekunden, stellt die Hilfsaufgabe die bisherige Version wieder her. Voraussetzung ist, dass der Server als geplante Aufgabe unter SYSTEM läuft (Setup oder `printstat install`). Den Eintrag unter „Apps und Features“ (Version und Name) führt der neue Server beim Start nach, wenn die Installation vom Setup-Programm stammt.
- **Ergebnis.** Das Protokoll nennt es beim Start des neuen Servers („Aktualisierung von … auf … abgeschlossen“). Die Browserseite lädt sich nach dem Neustart selbst neu.

Einstellungen unter Einstellungen > Update:

| Einstellung | Bedeutung |
| --- | --- |
| Repository | `Besitzer/Name` des Repositorys mit den Releases (Vorgabe `Wolken-Group/PrintStat`) |
| API-Token | Nur bei einem privaten Repository nötig, mit Leserechten auf das Repository (feingranularer Token: „Contents: Read-only“, klassisch: `repo`). Mit Token ist auch das Abfragelimit von GitHub höher. |
| Proxy | Leer: Einstellung des Servers (`HTTPS_PROXY` u. a.), `direkt`: ohne Proxy, sonst `http://Server:Port` |
| Automatische Suche | einmal täglich nach Updates suchen |

Der Token wird geschützt gespeichert (wie das SMTP-Kennwort), nie an den Browser gesendet und nur an `api.github.com` übermittelt. Die Weiterleitung auf die Download-Adresse von GitHub erhält ihn nicht; Weiterleitungen auf andere Hosts als GitHub lehnt der Server ab. Verbindungen zu GitHub gehen nur über HTTPS. Greift eine Firewall in HTTPS ein (SSL-Inspektion), muss `api.github.com` davon ausgenommen werden, sonst meldet der Server ein nicht anerkanntes Zertifikat.

Die Echtheit eines Releases beruht auf der TLS-Verbindung zu GitHub und auf der Prüfsumme, die GitHub selbst meldet; Signaturen der Pakete gibt es nicht. Wer in dem Repository Releases veröffentlichen darf, kann damit Programme veröffentlichen, die Administratoren auf allen Servern installieren können: Schreibrechte auf das Repository entsprechend schützen (Zwei-Faktor-Anmeldung, wenige Personen).

Weiter: [Sicherheit](09-sicherheit.md)
