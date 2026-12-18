# Änderungen

## 0.18.1 (18.12.2026)

Behoben: **Active-Directory-Abgleich der Druckserver-Erfassung** brach bei einem einzelnen Fehler ab, und die Oberfläche zeigte die rohe PowerShell-Meldung.

- **Fehler je Benutzer statt je Stapel.** Meldete das Verzeichnis bei einer Suche „Der Verzeichnisdienst ist nicht verfügbar“ (Domänencontroller kurz nicht erreichbar), scheiterte der ganze Stapel von bis zu 60 Benutzern, und keiner bekam Namen. Jetzt wird jeder Benutzer einzeln abgefragt, bis zu dreimal mit einem neuen Suchobjekt (der Server sucht sich dabei einen erreichbaren Controller). Gescheiterte Benutzer werden nicht als „nicht gefunden“ gespeichert, sondern beim nächsten Abgleich erneut abgefragt. Scheitern zwei Benutzer hintereinander, bricht der Stapel ab; dann gilt wie bisher die Pause von 10 Minuten. Die Suchobjekte werden freigegeben.
- **Verständliche Meldung.** Der Hinweis im Reiter Druckserver zeigt nur noch den Text von Windows („Der Verzeichnisdienst ist nicht verfügbar.“), ohne „In Zeile:11 Zeichen:3 + …“ und ohne die Hülle der Ausnahme (`Ausnahme beim Aufrufen von "FindOne" …`), einzeilig und höchstens 300 Zeichen. Scheitern nur einzelne Benutzer, steht dort „Bei 3 von 60 Benutzern ist die Abfrage fehlgeschlagen: …“ mit dem Hinweis, dass sie erneut abgefragt werden. Die Statusabfrage `/api/druckserver/status` liefert dafür das neue Feld `adTeilweise`.

**Getestet:** Kürzung der Meldung (deutsche und englische PowerShell-Ausgabe) in einem Test; Format und Clippy unter Linux. **Nicht geprüft:** die Abfrage selbst gegen ein echtes Active Directory (nur Windows), insbesondere das Verhalten bei einem tatsächlich ausgefallenen Controller.

## 0.18 (18.12.2026)

Neu: **Bereinigung der Druckwarteschlangen** auf dem Windows-Druckserver, und **überarbeitetes Protokoll**.

- **Bereinigung** (`druckbereinigung.rs`, Einstellungen > Druckserver). Der Server prüft die Warteschlangen aller Drucker in einem festen Abstand (Standard 60 Sekunden) und entfernt Aufträge mit Fehler (Standard nach 30 Sekunden), zu alte Aufträge (nach 1 Stunde) und hängende Aufträge: Steht ein Auftrag länger als 2 Stunden da, hält der Server den Spooler an, löscht die Spooldateien dieser Aufträge und alte temporäre Dateien und startet den Spooler wieder (höchstens alle 10 Minuten). Aufträge im Status „Deleting“ sind von den ersten beiden Stufen ausgenommen. Jede Stufe lässt sich mit 0 ausschalten. **Die Bereinigung ist nach dem Update ausgeschaltet**, weil sie Aufträge unwiderruflich entfernt; sie braucht Administratorrechte (der Dienst läuft als SYSTEM). Neue Einstellungen: `druckbereinigung.aktiv`, `.intervall_sekunden`, `.fehler_sekunden`, `.alter_sekunden`, `.haengend_sekunden`. `--ohne-druckserver` schaltet sie ebenfalls ab. Der Reiter Druckserver zeigt den letzten Lauf und die Zahl der entfernten Aufträge, die Statusabfrage `/api/druckserver/status` liefert sie als `bereinigung`.
- **Protokoll der Bereinigung.** Alles steht im Server-Protokoll mit dem Präfix `Druckbereinigung:`: ein Eintrag je entferntem Auftrag (Grund, Nummer, Drucker, Benutzer, Zeit, Status; der Dokumentname nur, wenn „Dokumentnamen speichern“ eingeschaltet ist), Anhalten und Starten des Spoolers sowie Fehler. Wiederkehrende Fehler stehen nur einmal.
- **Protokoll allgemein** (`util::log`). Das Zeilenformat bleibt, Dateien und Livelog sind unverändert lesbar. Neu: Stufen als Typ (`Stufe`), Quellen mit festem Präfix (`Quelle`), einheitliche `Name=Wert`-Angaben (`felder`) und die Hilfe `Wechsel`, die Zustandsmeldungen nur beim Wechsel schreibt. Jede Zeile wird einzeilig geschrieben (Zeilenumbrüche und Steuerzeichen in Namen können keinen zweiten Eintrag vortäuschen). Der Druckserver nutzt die neuen Mittel; seine Meldungen tragen jetzt alle den Präfix `Druckserver:`.

## 0.17 (17.12.2026)

Entfernt: **Abfrage der Abteilungs-IDs und Remote UI der Canon-Geräte.** Maßgeblich für alle Berechnungen sind die SNMP-Zähler; Status, Papier, Toner und Fehlermeldungen kommen ebenfalls per SNMP.

**Achtung, Daten werden gelöscht.** Beim ersten Start nach dem Update löscht der Server endgültig alle Abteilungsdaten (Tabellen `abteilung`, `abteilungs_csv`, `abteilung_wert`, Sicht `v_abteilung_verlauf`), die Zugangsdaten der Geräte (Spalten `web_port`, `dept_id`, `pin` in `stat_geraet_quelle`, damit auch alle gespeicherten PINs) und die Einstellungen `abfrage.web_port`, `abfrage.dept_id`, `abfrage.pin`, `abfrage.csv_rohtext`, `abfrage.csv_intervall_minuten`, `abfrage.csv_aufbewahrung_tage`, `abfrage.abteilungen_modell` und `allgemein.abteilung_spalten`. Vorher eine Sicherung der Datenbank anlegen, falls die Daten noch gebraucht werden. Die Zähler, der Verbrauch und alle übrigen Auswertungen bleiben unverändert.

- **Status, Papier und Fehler per SNMP** (`snmp.rs`). Neue Abschnitte im SNMP-Profil: `Status` (hrPrinterStatus), `Papier` (prtInputTable: Fach, Format aus den Maßen, Medium, Füllstand), `Fehler` (prtAlertTable, standardmäßig nur kritische Meldungen, `NurSchwere`). Im Verbrauchsmaterial gibt die neue Spalte `KlasseSpalte` an, ob ein Behälter sich füllt (Klasse 4, z. B. Resttoner): Dann wird der freie Rest gemeldet. Die Ergebnisse haben dieselbe Form wie zuvor die der Remote UI und landen in denselben Tabellen.
- **Profile.** Das mitgelieferte Profil `canon-ir-adv` arbeitet nur noch per SNMP (Seriennummer, Modell, Name und Standort aus der Printer-MIB und der Canon-MIB). Die Vorlagen `printer-mib` und `printer-mib-standard` haben die neuen Abschnitte ebenfalls. Das Web-Modul (`"Web": "canon-remoteui"`) gibt es nicht mehr. Bestehende Profile damit stellt der Server beim Start um (`abfrage::profile_ohne_web_umstellen`): „Web“ entfällt, fehlende Abschnitte kommen aus dem eingebauten Canon-Profil, eigene Einträge bleiben unverändert. Die Profilprüfung kennt die neuen Abschnitte.
- **Gerät.** Beim Gerät entfallen Port der Remote UI, Abteilungs-ID und PIN; in den Einstellungen entfällt der Block „Remote UI (Canon, Standardwerte)“. Das Feld „Modell“ beim Gerät dient nur noch der Anzeige.
- **Oberfläche.** Entfallen sind die Seiten „Abteilungen“ und „Abteilung“ (samt Navigationspunkt), die Karte „Abteilungen dieses Geräts“, die Auswahl „Abteilungs-Spalten“ in Einstellungen > Allgemein, der CSV-Export der Abteilungen und der Berichtsinhalt „Abteilungen“ (samt CSV-Anhang). Die Adressen `/api/abteilungen`, `/api/abteilung` und `/api/export/abteilungen.csv` gibt es nicht mehr. Gespeicherte Berichte verlieren den Inhalt „Abteilungen“.
- **Datenbank.** Neuer Teil `bereinigung` in der `schema.sql`; der Server führt ihn beim Start aus, solange noch Reste da sind. Gehört die Tabelle nicht dem Datenbankbenutzer, leert er die Tabellen nur und schreibt ins Protokoll, dass der Teil einmal mit einem Administratorkonto eingespielt werden muss. Danach gibt `VACUUM FULL;` den Platz frei.
- **Erfassung.** Die Seriennummer kommt jetzt aus SNMP (`prtGeneralSerialNumber`). Weicht sie von der früheren Angabe der Remote UI ab, legt der Server für das Gerät einen neuen Eintrag an.

## 0.16 (17.12.2026)

Neu: **Erreichbarkeit der Geräte per Ping und SNMP** und **anklickbare Diagramme**.

**Erreichbarkeit.** Bisher hieß „Nicht erreichbar“ nur: Seit 30 Minuten (Einstellung „Offline nach“) kamen keine neuen Daten. Das stimmte auch, wenn das Gerät im Netz antwortete und nur die Abfrage scheiterte (Community, Profil, Zugangsdaten, Remote UI, Sperre durch eine zweite Instanz). Jetzt wird die Erreichbarkeit gemessen.

- **Ping und SNMP** (`erreichbar.rs`). Vor jeder Abfrage pingt der Server das Gerät (Programm `ping`, unter Windows `ping.exe`; Ziel nur Hostname oder IP-Adresse, nie als Option). Scheitert die Abfrage, folgt eine SNMP-Abfrage von sysUpTime und sysDescr (ein Versuch, mit den Zugangsdaten des Geräts). Ein Gerät gilt als erreichbar, wenn Ping oder SNMP antwortet; auch ein SNMP-Fehler des Geräts zählt als Antwort, nur Zeitüberschreitung und abgewiesene Verbindung nicht. Das Ergebnis steht in der Meldung der Abfrage (z. B. `... [Ping 3 ms, SNMP ohne Antwort]`), im Protokoll des Durchlaufs (`ohne Antwort auf Ping und SNMP: 3, Antwort, aber keine Daten: 2`) und je Gerät in der Datenbank. Fehlt das Programm `ping` oder das Recht dazu (Linux ohne `net.ipv4.ping_group_range`), gibt es eine einmalige Warnung, und es zählt nur SNMP.
- **Neuer Status „Keine Daten“.** Seit mehr als „Offline nach“ keine Daten, das Gerät antwortet aber: Das Problem liegt bei der Abfrage, nicht im Netz. „Nicht erreichbar“ gilt nur noch, wenn auch Ping und SNMP ausbleiben (oder die letzte Prüfung älter ist als die Zeit bis „Nicht erreichbar“, etwa weil die Abfrage steht). Übersicht (neues Feld `keineDaten` in `geraete`, eigene Zahl in der Statusleiste), Geräteliste, Geräteseite, Handlungsbedarf (Text mit dem Ergebnis der Prüfung), Berichte (Marke, Zähler, Liste mit Status) und Hot Cache kennen ihn. Wer die Prüfung ausschaltet, bekommt das bisherige Verhalten.
- **Oberfläche.** Geräteliste: Spalte „Erreichbarkeit“ (Antwortet / Keine Antwort, mit Laufzeit des Pings und „seit …“). Geräteseite: Zeile „Erreichbarkeit“. Einstellungen > Geräte verwalten: Spalte „Erreichbarkeit“. Testabfrage (Gerät und Profil): Zeile „Erreichbarkeit“ im Ergebnis. Einstellungen > Abfrage: „Vor jeder Abfrage per Ping prüfen“ und „Wartezeit der Prüfung (Millisekunden)“ (`abfrage.erreichbarkeit`, Standard an; `abfrage.erreichbarkeit_ms`, Standard 1500, erlaubt 200 bis 10000).
- **Datenbank.** Neue Spalten in `stat_geraet_quelle`: `ping_zeit`, `ping_ok`, `ping_ms`, `snmp_ok`, `unerreichbar_seit`. Neuer Teil `erweiterung` in der `schema.sql`; der Server führt ihn bei jedem Start aus (`ADD COLUMN IF NOT EXISTS`). Darf der Datenbankbenutzer die Tabelle nicht ändern, läuft der Server ohne Erreichbarkeit weiter und schreibt eine Warnung mit der Anleitung ins Protokoll.

**Anklickbare Diagramme.**

- **Säulen und Linien** ohne eigene Detailansicht (Wochentage, Uhrzeiten, Geräte mit Fehlern, Abteilung, Benutzer, Tonerverlauf): Ein Klick (oder Pfeiltasten und Enter) zeigt unter dem Diagramm den Wert je Reihe, bei gestapelten Säulen mit Anteil, dazu Anteil am Zeitraum, Rang, Vergleich mit dem Durchschnitt und mit dem Vorwert (Vortag, Vorwoche, Vormonat). Bei Zeitreihen bietet das Feld „Nur diesen Tag/diese Woche/diesen Monat anzeigen“. Das Diagramm „Seiten pro Tag/Woche/Monat“ behält seine ausführliche Ansicht aus 0.15.
- **Balkenlisten** (Standorte, Top-Geräte, Abteilungen, Benutzer, Drucker, Arbeitsplätze): Ein Klick auf eine Zeile (mit der Tastatur auf den Balken: Tab, Enter) zeigt Wert, Anteil an den gezeigten Werten, Rang, Abstand zum höchsten Wert und die Angaben der Zeile; Links in der Zeile bleiben Links. Bei Standorten gibt es „Nur diesen Standort anzeigen“, bei Geräten und Abteilungen „Öffnen“, bei geteilten Balken (Druckserver/direkt) die Aufteilung.
- **Statusleiste der Geräte** (Übersicht) und **Druckweg-Balken:** Jedes Teil (und jeder Eintrag der Legende) ist anklickbar. Die Statusleiste zeigt Bedeutung, Anteil und die betroffenen Geräte mit dem Ergebnis der Prüfung, der Druckweg-Balken Seiten, Anteil und Erklärung.
- Die Details brauchen keine zusätzliche Anfrage an den Server; nur ein Klick auf die Statusleiste ruft die Geräteliste (`/api/geraete`) ab.

**Getestet:** unter Linux mit PostgreSQL 16: alle Tests; neu die Auswertung der Ausgabe von `ping` (Windows deutsch und englisch, Linux, keine Antwort, fehlendes Recht), die Zusammenführung von Ping und SNMP, im Ende-zu-Ende-Test die Status „Keine Daten“ und „Nicht erreichbar“ samt Zählern der Übersicht, die Testabfrage mit Prüfergebnis und die Einstellungen; Update einer Datenbank ohne die neuen Spalten (werden beim Start angelegt) und eines Benutzers ohne Änderungsrecht (Warnung, Server läuft). Die Oberfläche wurde mit simulierten Klicks (jsdom) und im lokalen Chrome mit Bildschirmfotos geprüft. **Nicht geprüft:** der Ping unter Windows (nur die Auswertung von Beispielausgaben), Abfragen gegen echte Geräte, Anmeldung mit `--auth Login`.

## 0.15 (16.12.2026)

Neu: **Hot Cache**, **einzelne Tage** und **Daten hinter einem Balken**.

**Hot Cache.** Die Auswertungen der Oberfläche werden im Hintergrund vorberechnet und beim Aufruf nur noch ausgeliefert, statt bei der ersten Anfrage nach jedem Abfragelauf neu gerechnet zu werden.

- **Vorberechnete Ansichten.** Ein eigener Faden (`hotcache.rs`) berechnet nacheinander die Übersicht, die Geräteliste, die Abteilungen und die Fehler für den Standardzeitraum und die Zeiträume der Schnellauswahl (7, 30, 90 Tage, dieser und letzter Monat, dieses Jahr) sowie das Material. Er gibt der Datenbank nach jeder Berechnung Luft (halbe Rechenzeit, höchstens 2 Sekunden Pause). Für jede Zugriffsregel mit eingeschränktem Umfang kommt der Standardzeitraum dazu, damit auch eingeschränkte Benutzer sofort Antwort bekommen.
- **Weitere Ansichten.** Alles andere, was ein Benutzer aufruft (Filter, andere Zeiträume, Seite eines Geräts oder einer Abteilung, Spaltenauswahl), wird beim ersten Aufruf gerechnet, gemerkt und danach 20 Minuten nach der letzten Anfrage im Hintergrund frisch gehalten. Nach zwei Stunden ohne Anfrage wird es vergessen. Höchstens 120 solche Ansichten und 96 MB werden gehalten; verdrängt wird die am längsten nicht gefragte.
- **Frisch bleiben.** Neue Messwerte oder Druckaufträge machen die Ansichten „veraltet“: Sie werden weiter ausgeliefert, während der Hintergrundfaden sie neu rechnet (bis 6 Minuten bei 120 Sekunden Zwischenspeicher). Änderungen an Einstellungen, Stammdaten oder Zuordnungen machen sie dagegen sofort unbrauchbar; die nächste Anfrage rechnet selbst und der Faden zieht nach. Wechselt ein Gerät allein durch Zeitablauf auf „nicht erreichbar“, merkt der Faden das binnen 20 Sekunden.
- **Zugriff.** Jede Ansicht wird je Zugriffsumfang des Benutzers gespeichert; ein eingeschränkter Benutzer bekommt nie die Antwort eines anderen Umfangs. Anfragen derselben Ansicht, die gleichzeitig kommen, warten auf eine einzige Berechnung.
- **Ausfälle.** Schlägt die Berechnung einer Ansicht fehl, versucht der Faden es mit wachsendem Abstand (10 Sekunden bis 5 Minuten) erneut und schreibt eine Warnung ins Protokoll. Fällt der Faden aus, rechnet der Server wie bisher beim Aufruf. Ein Fehler (404) wird nicht gespeichert.
- **Einstellungen.** Neu: Einstellungen > Allgemein > „Hot Cache“ (Standard: an). `allgemein.cache_sekunden = 0` schaltet auch ihn ab. Einstellungen > System zeigt Zahl und Größe der Ansichten, Treffer und die letzte Auffrischung, `/api/gesundheit` enthält den Block `hotcache`. Die Antworten tragen den Kopf `X-Hot-Cache` (`treffer`, `veraltet` oder `berechnet`); ist der Hot Cache aus, fehlt er.
- Der Abfragelauf und der Druckserver leeren den Zwischenspeicher nicht mehr ganz, sondern melden nur neue Daten (`cache::clear_daten`).

**Getestet (Hot Cache):** unter Linux mit PostgreSQL 16: alle Tests, neu im Ende-zu-Ende-Test der Vergleich der Antworten mit und ohne Hot Cache sowie der Kopf `X-Hot-Cache`, Clippy ohne Hinweise. Gegen eine Datenbank mit 150 Geräten und rund 240 000 Abfragen: 25 Grundansichten stehen 3,7 Sekunden nach dem Start bereit (Debug-Programm) und werden nach etwa 1 ms ausgeliefert, eine nicht vorberechnete Ansicht braucht beim ersten Aufruf 218 ms und danach 1 ms; 18 Adressen lieferten mit und ohne Hot Cache dieselbe Antwort; während und nach Abfrageläufen kam keine Antwort langsamer als 15 ms. Nicht gegen einen Server mit Anmeldung (`--auth Login`) und Zugriffsregeln ausprobiert; dafür gibt es nur Tests der Schlüsselbildung.

**Einzelne Tage und Daten hinter einem Balken.**

- **Einzelne Tage.** Neben den Zeiträumen (7, 30, 90 Tage usw.) bieten die Schnellwahlen jetzt „Heute“ und „Gestern“. Ein einzelner Tag lässt sich auch über die Datumsfelder wählen (Von und Bis gleich) oder mit der Schaltfläche „Einzelner Tag“; im Tagesmodus blättern „‹ Vortag“ und „Folgetag ›“ durch die Tage, „Zeitraum wählen“ führt zurück zu einem Zeitraum. Liegt das Von-Datum nach dem Bis-Datum, zieht das andere Feld mit. Das Datum lässt sich nicht mehr in die Zukunft setzen.
- **Klick auf einen Balken.** Im Diagramm „Seiten pro Tag/Woche/Monat“ (Übersicht und Geräteseite) zeigt ein Klick auf einen Balken (oder auf eine Zeile der Tabellenansicht, mit der Tastatur Pfeiltasten und Enter) die dahinter zusammengefassten Daten: Summen (gesamt, Farbe, Schwarzweiß, Kopie, Druck, Scan, Fax, Druckserver/direkt/ohne Aufteilung), bei Wochen und Monaten die einzelnen Tage, die Standorte und die Geräte mit ihrem Anteil. Von dort springt man in den einzelnen Tag, auf die Geräteseite oder (für Administratoren) zu den Benutzern des Zeitraums. Die Auswahl bleibt bei der automatischen Aktualisierung und beim Wechsel der Darstellung erhalten. Bei einem einzelnen Tag steht die Aufstellung ohne Klick direkt unter dem Diagramm.
- **Neue Schnittstelle** `GET /api/seiten/detail?von=&bis=&schluessel=` (gleiche Filter wie die Übersicht). Ein Balken, den es im Zeitraum nicht gibt, beantwortet sie mit 404. Zugriffsbeschränkungen der Standorte gelten wie überall.

## 0.14 (14.12.2026)

Neu: **Update über GitHub**, **Ladeanzeige** und **Zeitprotokoll langsamer Anfragen**.

- **Update über GitHub** (Einstellungen > Update, nur Administratoren, siehe README „Update“). Der Server sucht in den Releases des Repositorys nach einer neueren Version, zeigt sie samt Hinweisen an (für Administratoren auch als „Update verfügbar“ in der Kopfzeile) und installiert sie nach Bestätigung: Paket laden (mit Fortschritt), SHA-256-Prüfsumme gegen den Wert von GitHub prüfen, Programm entpacken und mit `version` testen, austauschen und neu starten. Linux: atomarer Austausch und Neustart im selben Prozess, die bisherige Datei bleibt als `printstat.alt`. Windows: einmalige Aufgabe `PrintStatUpdate`, die den Server beendet, die Datei tauscht, ihn neu startet und bei ausbleibender Antwort die bisherige Version wiederherstellt; der Eintrag unter „Apps und Features“ wird dabei auf die neue Version gesetzt. Für private Repositories lässt sich ein GitHub-Token hinterlegen (geschützt gespeichert, nur an `api.github.com` gesendet); Repository, Proxy und die tägliche Suche sind einstellbar.
- **Ladeanzeige.** Seiten, die länger als einen Moment zum Aufbauen brauchen, zeigen einen Fortschrittsbalken am oberen Rand und ein Hinweisfeld mit Schritt und Dauer. Der Prozentwert ist eine Schätzung aus der letzten Ladezeit der Seite; schnelle Seiten und die automatische Aktualisierung zeigen nichts.
- **Zeitprotokoll.** Anfragen, die länger als eine Sekunde dauern, schreibt der Server mit ihrer Aufteilung ins Protokoll (Datenbank, Zahl der Abfragen, Treffer des Zwischenspeichers, langsamste Teile). Ab 10 Sekunden ist es eine Warnung.

## 0.13.1 (14.12.2026)

Fehlerkorrektur: **Start schlug bei Datenbanken aus Version 0.11 und älter fehl.**

- **Umstellung der Standorte:** Beim ersten Start einer Datenbank mit den früheren Namen (`stat_schule`) brach der Server mit „Funktion stat_geaendert() existiert nicht“ ab. Der Trigger der umbenannten Tabelle braucht diese Funktion; sie fehlt in Datenbanken, die nie mit dem Teil `grundlagen` der `schema.sql` angelegt wurden. Der Server legt sie jetzt vor der Umstellung an, wenn sie fehlt. Daten und Zugriffsregeln bleiben erhalten.
- **Beenden nach einem Fehler beim Start (Windows):** Das Programm endete zusätzlich mit der Meldung „The Tokio context thread-local variable has been destroyed“. Die Datenbankverbindung des Hauptfadens wird jetzt vor dem Beenden geschlossen.

## 0.13 (11.12.2026)

Neu: **Absicherung.** Diese Version ändert keine Funktion der Dashboards. Sie schließt Lücken und härtet den Server gegen Angriffe aus dem Netz und auf dem Rechner. Die README hat dazu den neuen Abschnitt „Sicherheit“.

- **Verbindungen nimmt eine eigene Schicht an** (`annahme.rs`), der HTTP-Server lauscht nur noch auf der Schleifenadresse. Bisher konnte ein einzelner Rechner den Server ohne Anmeldung lahmlegen, solange er wollte: mit wenigen Verbindungen, die den angekündigten Inhalt einer Anfrage nicht senden oder Antworten nicht abholen (jede blockierte einen Arbeitsfaden ohne Zeitlimit), oder mit einer endlosen Kopfzeile (unbegrenzter Speicher). Angefangene Anfragen ließen sich beliebig lange offenhalten. Jetzt erreicht eine Anfrage die Arbeitsfäden erst, wenn sie vollständig da ist; große Antworten sendet ein eigener Faden. Es gelten Grenzen für Verbindungen (1024 insgesamt, 256 je Adresse), TLS-Handshake (15 s), vollständige Anfrage (30 s), Leerlauf (120 s), Kopf (64 KB), Inhalt (256 KB) und nicht abgeholte Antworten. Zu große Anfragen erhalten 413 statt 500.
- **HTTPS mit aktueller TLS-Bibliothek.** Der HTTP-Server brachte für HTTPS eine alte, nicht mehr gepflegte TLS-Bibliothek mit (rustls 0.20, ring 0.16) mit einer bekannten Lücke: Eine einzelne Verbindung konnte einen Faden in eine Endlosschleife schicken (RUSTSEC-2024-0336). TLS beendet der Server jetzt selbst mit der aktuellen rustls (TLS 1.2 und 1.3). `cargo audit` meldet keine Lücke mehr; `rustls-pemfile` (nicht mehr gepflegt) ist ersetzt.
- **Anmeldung: Zertifikat des Domänencontrollers prüfen.** Bisher wurde das Zertifikat nie geprüft; ein Angreifer im Netz konnte sich als Domänencontroller ausgeben und Kennwörter mitlesen. Neue Einstellung unter Einstellungen > Anmeldung (bei neuen Installationen eingeschaltet). „Verbindung prüfen“ beurteilt das Zertifikat; beim Einschalten wird die Prüfung ausprobiert, schlägt sie fehl, wird nicht gespeichert.
- **Anmeldung: Das Kennwort muss zum gefundenen Konto gehören.** Der Server meldet sich nach der Suche mit dem gefundenen Verzeichniseintrag ein zweites Mal an. Bisher konnte eine Eingabe, die der Domänencontroller einem anderen Konto zuordnet als die anschließende Suche (Konto gleichen Namens in einer vertrauten Domäne, doppelter Anmeldename), zur Sitzung eines fremden Kontos führen. Mehrdeutige Namen werden abgelehnt. Die Tabelle der Fehlversuche hat eine feste Obergrenze.
- **Anmeldung: Zeitlimits und Obergrenze.** Verbindungsaufbau (samt TLS), Anmeldung und Suche am Domänencontroller haben je 20 Sekunden Zeit; ein Domänencontroller, der nicht antwortet, hält keinen Arbeitsfaden mehr fest. Höchstens vier Anmeldungen werden gleichzeitig geprüft (weitere erhalten kurz 503), damit eine Flut von Anmeldeversuchen die Dashboards nicht blockiert. Ändert ein Administrator die Liste „Zugelassene Gruppen“, enden Sitzungen von Konten, die nicht mehr dazugehören, sofort (bisher erst mit Ablauf der Sitzung).
- **Browser:** zusätzliche Schutzköpfe (`Cross-Origin-Opener-Policy`, `Cross-Origin-Resource-Policy`, `Permissions-Policy`, `object-src 'none'`), der Kopf `Server` nennt nicht mehr die Bibliothek. Schreibende Anfragen prüfen zusätzlich `Sec-Fetch-Site` und sind grundsätzlich Administratoren vorbehalten (nicht mehr nur über die Liste der Adressen). Die Umleitung auf HTTPS übernimmt nur gültige Rechnernamen und Pfade.
- **DNS-Rebinding:** Ein Zugriff von der Schleifenadresse gilt nur noch als „vom Server selbst“, wenn der Host-Kopf `localhost`, die Schleifenadresse oder den Rechnernamen nennt. Mit `--auth Keine` antwortet der Server nur unter IP-Adresse, `localhost` oder Rechnernamen (sonst 421). Vorher konnte eine fremde Webseite im Browser eines Benutzers am Server als Administrator auftreten bzw. im Netz die Daten lesen.
- **Dateien:** Schlüsseldatei, Zugangsdaten, hochgeladene Zertifikate und Schlüssel werden von Anfang an nur für das Serverkonto lesbar angelegt (bisher kurz mit den Vorgaberechten und erst danach eingeschränkt). Protokolle, der Ordner `zertifikate` und abgelegte Fehlerseiten der Geräte sind unter Linux nur für das Serverkonto lesbar. Der Export eines Computerzertifikats (Windows) liegt nicht mehr unter vorhersagbarem Namen im gemeinsamen Temp-Ordner.
- **Windows: Systemprogramme mit vollem Pfad.** PowerShell, `icacls`, `net`, `schtasks`, `netsh`, `wevtutil`, `hostname` und `whoami` startet der Server aus dem Systemordner. Ein gleichnamiges Programm im Programmordner oder Suchpfad wird nicht mehr als SYSTEM ausgeführt.
- **Protokoll:** Ein Eintrag ist immer eine Zeile. Zeilenumbrüche und Steuerzeichen aus Anfragen, Namen oder Meldungen fremder Systeme können keine Einträge mehr vortäuschen.
- **Abfrage der Geräte:** Der Abruf der Remote UI folgt Weiterleitungen nur noch auf dasselbe Gerät (ein Gerät konnte den Server bisher auf beliebige Adressen im Netz lenken), Antworten sind auf 16 MB begrenzt (bisher 50 MB).
- **E-Mail und CSV:** SMTP-Benutzer und Kennwort lassen sich nur noch zusammen mit STARTTLS oder SSL/TLS speichern; eine bestehende unverschlüsselte Einstellung versendet weiter und warnt im Protokoll. CSV-Zellen, die mit Tabulator oder Wagenrücklauf beginnen, werden wie Formeln entschärft.
- **Linux:** Die systemd-Einheit schottet den Dienst ab (`ProtectSystem=strict`, nur der Programmordner ist beschreibbar, `NoNewPrivileges`, `UMask=0077`, eingeschränkte Systemaufrufe und Rechte). `systemd-analyze security` bewertet sie mit 2,6 („OK“). Wirksam nach erneutem `printstat install`.
- **Datenbank:** Hinweis beim Start, wenn die Verbindung über das Netz geht und der Datenbankserver nicht geprüft wird (`--db-sslmode` unter `verify-full`).
- **CI:** Zugriffstoken nur mit Leserechten; neuer Ablauf `audit.yml` (`cargo audit` bei Änderungen der Abhängigkeiten und wöchentlich). Neu: `SECURITY.md`.

**Beim Update zu beachten**

- Bestehende Installationen: „Zertifikat des Domänencontrollers prüfen“ ist zunächst **aus** (bisheriges Verhalten), damit sich niemand aussperrt. Bitte unter Einstellungen > Anmeldung „Verbindung prüfen“ ausführen und die Prüfung einschalten.
- Verbindungen, die länger als 120 Sekunden ruhen, schließt der Server (Browser bauen sie von selbst neu auf). Mehr als 256 gleichzeitige Verbindungen von einer Adresse (z. B. hinter einem Terminalserver) verdrängen die am längsten ruhenden.
- Mit `--auth Keine` ist der Server unter einem DNS-Alias nicht mehr erreichbar, nur unter IP-Adresse, `localhost` oder Rechnernamen.
- Anfragen über 256 KB Inhalt gab es in der Oberfläche schon bisher nicht; eigene Skripte erhalten dafür jetzt 413.

**Getestet:** unter Linux mit PostgreSQL 16: alle Tests einschließlich des erweiterten Ende-zu-Ende-Tests (Schutzköpfe, fremde Herkunft, HTTPS über die neue Annahme, Dateirechte), Lasttest mit 40 gleichzeitigen Clients über HTTP und HTTPS (je 6000 Anfragen ohne Fehler) und die beschriebenen Angriffe (tropfende Köpfe, ausbleibender Inhalt, nicht abgeholte Antworten, endlose Kopfzeile, gestörter TLS-Handshake) gegen einen laufenden Server, im Vergleich mit Version 0.12 (dort antwortete der Server während des Angriffs nicht mehr bzw. sein Speicher wuchs mit jedem gesendeten Megabyte). Der Windows-Teil ist für das Windows-Ziel übersetzt und mit Clippy geprüft, aber nicht auf einem Windows-Server ausgeführt. Die Änderungen an der Anmeldung (Prüfung des Zertifikats, zweite Anmeldung mit dem Verzeichniseintrag) wurden nicht gegen ein Active Directory getestet.

## 0.12 (11.12.2026)

Neu: **Die Anwendung ist in Rust neu geschrieben und läuft unter Windows und Linux.**

- **Neuer Name: PrintStat** (bisher „Druckstatistik“). Programm `printstat`, Installer `PrintStat-Setup-<Version>.exe`, Installationsordner `C:\Program Files\PrintStat` (Vorgabe des Installers, frei wählbar), Registrierung `HKLM\SOFTWARE\bit-Systemberatung\PrintStat`, Umgebungsvariablen `PRINTSTAT_DB_BENUTZER` und `PRINTSTAT_DB_KENNWORT`, Linux-Pfad `/etc/printstat`. Aufgabenname (`DruckerServer`), Datenbank und `drucker_db.json` bleiben unverändert. Ältere Einträge dieser Datei verwenden ebenfalls die neue Schreibweise.
- **Standortliste allgemein:** Standorte (Einstellungen > Standorte, API `/api/standorte`) sind beliebige Orte, an denen Geräte stehen, etwa Gebäude, Niederlassungen oder Abteilungen. Die Standortnummer darf jetzt 1 bis 20 Zeichen haben (Buchstaben, Ziffern, Punkt, Bindestrich, Unterstrich) statt genau 6 Ziffern; vorhandene Nummern bleiben gültig. Eine Datenbank mit den früheren Namen (Tabelle `stat_schule`, Spalte `schulnummer`) wird beim ersten Start automatisch umbenannt (`stat_standort`, `standort_nr`), die Daten und die Zugriffsregeln bleiben erhalten (`schema.sql`, Teil `umstellung`).
- **Funktionsumfang wie 0.11:** Abfrage per SNMP und Canon Remote UI, Dashboards, Geräteliste, Material, Fehler, Abteilungen, Berichte (Zeitplan, Mail, CSV), Zugriff je Gruppe und Standort,
  Anmeldung über Active Directory (LDAP), Druckerzuordnung, Benutzerstatistik, Live-Protokolle, SNMP-Profile (auch aus dem Observium MIB Browser). Die Weboberfläche und die API sind unverändert
  (kleine Textanpassungen im HTTPS-Reiter und bei den Befehlen); dieselbe PostgreSQL-Datenbank läuft weiter.
- **Technik:** eine ausführbare Datei ohne Laufzeitumgebung; kein .NET Framework und kein ODBC-Treiber mehr. Direkte PostgreSQL-Verbindung mit TLS nach `--db-sslmode`.
- **HTTPS bedient der Server selbst** (Rustls). Kein http.sys, keine URL-Reservierung und keine Administratorrechte; der Befehl `set-https` entfällt. Zertifikat aus Dateien (PFX, PEM) oder unter Windows
  aus dem Computerspeicher. Eine geänderte Einstellung gilt nach einem Neustart.
- **Zugangsdaten:** `drucker_db.json` statt `drucker_db.xml`; Kennwörter sind unter Windows mit DPAPI (Computerschlüssel), sonst mit AES und `geheimnis.key` geschützt. Nach dem Umstieg einmal
  `set-zugang` ausführen und SMTP-Kennwort, PFX-Kennwort und Geräte-PINs neu eingeben.
- **Befehle:** `run`, `install`, `uninstall`, `set-zugang`, `set-druckserver`, `version`. `install` richtet unter Windows die geplante Aufgabe (SYSTEM) samt Firewallregeln ein, unter Linux eine systemd-Einheit
  (`--dienst-benutzer`). Neu: `--https-port` bei `install` (nur Firewallregel). Entfallen: `set-https`, `zugang-hilfe`, `--odbc-driver`, `--prefix`, `--alten-agent-deaktivieren`.
- **Linux:** Die Erfassung der Druckaufträge je Benutzer (Ereignisprotokoll des Druckdienstes), der Abgleich der Benutzerangaben über ADSI, lokale Administratoren als Administratorquelle und Computerzertifikate gibt es nur
  unter Windows und sind dort ausgeschaltet.
- **Automatisierung:** `set-zugang` und `install` lesen Benutzer und Kennwort der Datenbank auch aus den Umgebungsvariablen `PRINTSTAT_DB_BENUTZER` und `PRINTSTAT_DB_KENNWORT`.
- **Tests und Bau:** Tests für die Auswertung, die Abfrage-Profile, SNMP, Canon, HTTPS und Berichte sowie ein Ende-zu-Ende-Test des Servers gegen PostgreSQL (`tests/server.rs`).
  Installer (Inno Setup, `installer/`), CI und Release über GitHub Actions.
- **Getestet:** unter Linux mit PostgreSQL 16 (Server, API, Berichte, Mailversand, HTTPS). Auf Windows laufen CI und Installer über GitHub Actions; das Ereignisprotokoll, ADSI, der Computerspeicher und
  der Installer wurden nicht auf einem Windows-Server geprüft. Geräte per SNMP und Canon Remote UI wurden nicht an echter Hardware getestet.

## 0.11 (11.12.2026)

Neu: **Die Datenbank ist PostgreSQL statt MariaDB.**

- **Anbindung:** weiterhin ODBC und eine einzige Exe ohne NuGet-Pakete, jetzt mit dem Treiber psqlODBC („PostgreSQL Unicode(x64)“). Standardport 5432, neue Option `--db-sslmode`
  (`disable`, `allow`, `prefer`, `require`, `verify-ca`, `verify-full`; Standard `prefer`) für `run`, `install` und `set-https`; im Setup `/SSLMODE=`. Die Verbindungszeichenfolge setzt `UseServerSidePrepare=0`.
  Ohne Angabe sucht der Server den neuesten installierten Treiber „PostgreSQL ... Unicode“.
- **Schema (`schema.sql`, neu geschrieben):** 23 Tabellen, 7 Views, 5 Trigger. `AUTO_INCREMENT` ist `GENERATED BY DEFAULT AS IDENTITY`, `DATETIME` ist `TIMESTAMP(0)`, `ON UPDATE CURRENT_TIMESTAMP` ersetzt
  die Triggerfunktion `stat_geaendert()`. Die Teile für ältere Installationen (ALTER) und die Migration entfallen; der Server prüft, welche Tabellen fehlen, und legt das Schema nur dann an.
- **Groß-/Kleinschreibung:** Wie unter MariaDB (`utf8mb4_unicode_ci`) ignorieren Vergleiche, Joins und eindeutige Schlüssel die Schreibweise und Akzente. Dafür dient die ICU-Sortierung `ci` (nicht deterministisch,
  PostgreSQL 12 oder neuer mit ICU). Ausnahme: `abteilung.abteilungs_id` vergleicht exakt. `LIKE` geht mit solchen Sortierungen vor PostgreSQL 18 nicht; die Suche nutzt deshalb `ILIKE` mit `und-x-icu`
  (Groß-/Kleinschreibung egal, **Akzente aber unterschieden**: „mueller“ findet nicht „Müller“).
- **SQL:** `ON DUPLICATE KEY UPDATE` und `INSERT IGNORE` sind `ON CONFLICT`, `LAST_INSERT_ID` ist `RETURNING`, `DATE_FORMAT`, `HOUR`, `WEEKDAY`, `DATE_ADD` sind `to_char`, `EXTRACT`, `date_trunc`,
  `SHOW GRANTS` ist `has_table_privilege`. `OPTIMIZE TABLE` heißt jetzt `VACUUM FULL` (Hinweis in der README).
- **Setup (`PrintStat.iss`):** prüft den ODBC-Treiber „PostgreSQL Unicode“, optional `prereq\psqlodbc.msi`, Standardport 5432, Parameter `/SSLMODE=`.
- **Lizenz:** neue Datei `LICENSE` mit denselben Bedingungen wie beim xRechnung Viewer (kostenlos, auch kommerziell nutzbar, nicht verkäuflich).
- **Nicht enthalten:** keine automatische Datenübernahme aus einer bestehenden MariaDB-Datenbank. Der Server beginnt mit einer leeren PostgreSQL-Datenbank.
- **Stand der Tests:** Der Quelltext wurde mit Mono unter Linux gegen PostgreSQL 16 mit psqlODBC (unixODBC) getestet: Schema (zweimal einspielbar), Erfassung der Abfragen und Druckaufträge, Auswertungen
  (Summen gegen direktes SQL geprüft), Berichte anlegen und ändern, Einstellungen, Verdichtung und Aufbewahrung. **Nicht getestet** sind der Windows-Treiber „PostgreSQL Unicode(x64)“, die Windows-Ereignisprotokoll-Erfassung,
  das Setup-Programm (nicht übersetzt) und Active Directory.

## 0.10 (24.11.2026)

Neu: **Berichte lassen sich auf bestimmte Drucker beschränken.**

- **Berichtsdialog:** neues Feld „Geräte“ mit „Alle Geräte“ (Standard) oder „Nur ausgewählte Geräte“. Auswahlliste nach Standort gruppiert, mit Suche, „Alle an/aus“ je Standort,
  „Alle sichtbaren wählen“ und „Auswahl leeren“. Vorschau, „Jetzt senden“ und Speichern prüfen, dass bei „Nur ausgewählte Geräte“ mindestens ein Gerät gewählt ist.
  Die Berichtsliste nennt bei beschränkten Berichten die Anzahl der Geräte; die Rückfrage vor „Jetzt senden“ ebenfalls.
- **Inhalt:** Alle Teile des Berichts (Kennzahlen, Verlauf, Standorte, Top-Geräte, Abteilungen, Material, Fehler, nicht erreichbare Geräte, Druckweg, CSV-Anhänge) enthalten nur die gewählten Geräte.
  Der Berichtskopf (HTML und Text) nennt die Auswahl. Die Benutzerauswertungen zählen nur Druckaufträge über Warteschlangen, die einem gewählten Gerät zugeordnet sind.
- **Mit „je Standort“:** Standortberichte enthalten nur die gewählten Geräte des Standorts; Standorte ohne gewähltes Gerät werden übersprungen (Meldung im Verlauf).
- **Technik:** `ZugriffInfo.Geraete` (Zugriff.cs) schränkt die Sicht zusätzlich auf Geräte ein; `Statistik.GeraeteBasis`, `Zugriff.Beschraenkt` und `Zugriff.Schluessel` berücksichtigen sie,
  `Benutzer.NewBasis` filtert die Druckaufträge über die Warteschlangenzuordnung, Zwischenspeicher der Benutzerauswertung unterscheiden die Auswahl.
  Gespeichert wird die Auswahl in `stat_einstellung` (Schlüssel `bericht.geraete`), **keine Schemaänderung**, kein zusätzliches Datenbankrecht.
- **Sicherheit:** Sind alle gewählten Geräte gelöscht, wird nichts versendet (Fehler im Verlauf), nie ersatzweise ein Bericht über alle Geräte. Ungültige IDs werden beim Speichern abgelehnt, statt still wegzufallen.
- **Installationsprogramm:** neue Datei `PrintStat.iss` (Inno Setup 6.3 oder neuer) für ein Setup, das Dateien kopiert, .NET 4.8 und den ODBC-Treiber prüft, die Datenbankverbindung abfragt und die geplante Aufgabe über `PrintStat.exe install` einrichtet; Deinstallation über `uninstall`. Einzelheiten in INSTALLATION.md, Abschnitt 7. **Das Skript wurde ohne Inno-Setup-Compiler geschrieben und ist nicht übersetzt oder getestet.**
- **Kompatibel:** Bestehende Berichte behalten „Alle Geräte“. Datenbank und Einstellungen aus 0.9 werden unverändert weiterverwendet.
- **Stand:** Die Änderungen wurden ohne Compiler geschrieben (Quelltext und JavaScript auf Klammern und Querverweise geprüft, `app.js` mit `node --check`). Beim ersten Build mit `build.cmd` sind Übersetzungsfehler möglich.

## 0.9 (13.11.2026)

Neu: **Vollständige Neuimplementierung in C#** (.NET Framework 4.8, nur Bordmittel). Funktionen, Weboberfläche, Datenbank und Zeitpläne entsprechen 0.8.

- **Ein Programm:** `PrintStat.exe` ersetzt `Start-DruckerServer.ps1` und alle Dateien in `lib\`. Quelltexte in `src\` (Projektdatei `PrintStat.csproj`, Bauen mit `build.cmd`).
  Die Dateien entsprechen den früheren Bibliotheken: `Util`, `Json`, `Db`, `Standard`, `Cfg`, `Einst`, `Anmeldung`, `Web`, `Http`, `Zugriff`, `Statistik`, `StatistikDaten`, `Benutzer`,
  `Livelog`, `Sammlung`, `Druckserver`, `Druckerzuordnung`, `Speichern`, `Abfrage`, `Snmp`, `Canon`, `Observium`, `Bericht`/`BerichtHtml`, `Https`; neu: `Server` (Start und Hauptschleife),
  `Befehle`, `Betrieb`, `Args`, `Program`.
- **Eingebettete Dateien, weniger Einzeldateien:** Die Weboberfläche (`web\`), das Datenbankschema und die SNMP-Profile stecken als Ressourcen in `PrintStat.exe`
  (neu: `Ressourcen`, `Schema`). Die SQL-Dateien `schema_drucker.sql`, `schema_statistik.sql` und `migration_geraet_id.sql` sind zu **einer** Datei `schema.sql` zusammengeführt
  (Teil 1 Agent, Teil 2 Server, Teil 3 ältere Installationen, Teil 4 Migration auskommentiert); die doppelte Tabellendefinition im Programmcode entfällt, der Server liest sie
  aus der eingebetteten Datei. Der Ordner `profile\` entfällt, alle Profile stehen in `import_snmp_profile.json` (eine Datei dieses Namens neben der Exe hat Vorrang vor der
  eingebetteten). Neben der Exe liegen nur noch `schema.sql` (zum Einspielen von Hand) und `import_geraete.txt`. Änderungen an der Oberfläche brauchen einen neuen Build.
- **Befehle statt Skripte:** `install`, `uninstall`, `set-zugang`, `set-https`, `set-druckserver`, `run`, `help`, `version`. Optionen mit `--` (`--db-server`, `--nur-lokal`, `--ohne-https` ...),
  die PowerShell-Schreibweise `-DbServer` wird ebenfalls verstanden. Die geplante Aufgabe ruft `PrintStat.exe run ...` auf. Der Aufgabenplaner wird über COM angesprochen
  (unabhängig von der Windows-Sprache), Firewall und Adressreservierung über `netsh`, die Zugangsdaten für SYSTEM schreibt eine einmalige Hilfsaufgabe (`zugang-hilfe`).
- **Threads statt Runspaces:** Anfragen, Geräteabfrage und Druckerfassung laufen in Threads, jeder mit eigener Datenbankverbindung; gespeichert wird weiter nacheinander (Sperre).
- **Kompatibel:** `drucker_db.xml` im Format von `Export-Clixml`, Kennwörter `dpapi:...` und alle Tabellen bleiben lesbar. 0.8 und 0.9 dürfen nicht gleichzeitig laufen.
- **Oberfläche:** Hinweise auf PowerShell-Skripte nennen jetzt die Befehle der Exe (`set-https`, `set-druckserver`, `run --administratoren`); im HTTPS-Tab steht die Laufzeit statt der PowerShell-Version.
- **Nicht enthalten:** Windows-Dienst (die geplante Aufgabe unter SYSTEM bleibt der Weg); PEM-Dateien mit ECDSA- oder verschlüsselten Schlüsseln (PFX verwenden).
- **Stand:** Die Portierung wurde ohne Compiler und ohne Ausführungsumgebung geschrieben. Eine Prüfung der Klammern und Querverweise (Klassen, Methoden, `using`-Zeilen) ist erfolgt,
  übersetzt und getestet ist sie noch nicht. Beim ersten Build sind Übersetzungsfehler zu erwarten.

## 0.8 (13.11.2026)

Neu: Die Dashboards zeigen, **wie viele Seiten über den Windows-Druckserver gedruckt und wie viele direkt am Gerät kopiert oder gedruckt wurden**.

- **Zählweise:** Der Zähler eines Geräts zählt alles, was das Gerät ausgibt. Der Druckserver kennt nur seine eigenen Aufträge. Je Gerät und Tag gilt:
  „Über den Druckserver“ = Seiten der erfassten Druckaufträge über die zugeordneten Drucker (höchstens der Zählerstand des Tages),
  „Direkt am Gerät“ = Zählerstand abzüglich dieser Seiten (Kopien, Drucke vom USB-Stick, Direktdruck am Druckserver vorbei, Faxausdrucke).
  Seiten an Tagen vor dem ersten gespeicherten Druckauftrag erscheinen grau als „Ohne Aufteilung“ und zählen nicht in die Prozentwerte.
- **Übersicht:** neue Karte „Druckserver oder direkt am Gerät“ direkt unter den Kennzahlen (beide Werte mit Anteil, ein Balken, Hinweise zur Zählweise).
  Das Diagramm „Seiten pro Tag“ hat die neue Ansicht „Druckserver / direkt“ (gestapelte Säulen, Standardansicht, sobald Aufträge erfasst sind; auch als Tabelle).
  Die Balken der Karte „Geräte mit den meisten Seiten“ sind nach Druckweg geteilt.
- **Geräteliste:** neue Spalten „Druckserver“ und „Direkt am Gerät“ (Seiten und Anteil, sortierbar).
- **Seite eines Geräts:** dieselbe Karte und dieselbe Diagrammansicht für das einzelne Gerät. Hat das Gerät einen Kopienzähler (Kennzahl „Kopie“), nennt die Karte zusätzlich,
  wie viele der direkten Seiten Kopien sind.
- **Sonderfälle:** Geräte ohne zugeordneten Drucker auf dem Druckserver zählen ab Beginn der Erfassung vollständig als direkt (die Karte nennt ihre Anzahl).
  Meldet der Druckserver an einem Tag mehr Seiten, als der Zähler zeigt (Auftrag kurz vor Mitternacht, am Gerät angehaltener Auftrag), zählt der Rest am Folgetag mit;
  was auch dann nicht am Zähler ankommt (abgebrochen, nie abgeholt), wird nicht mitgezählt und in der Karte ausgewiesen. Aufträge über Drucker ohne Gerät werden ebenfalls genannt.
- **Datenschutz:** Die Aufteilung besteht aus Summen je Gerät und Tag ohne Benutzer und ist deshalb für alle angemeldeten Benutzer sichtbar. Die Druckaufträge
  mit Benutzer bleiben Administratoren vorbehalten.
- **Geändert (Druckweg):** `lib\Statistik.ps1` (neue Funktionen `Get-DruckwegQuellen`, `Get-GeraetTagGesamt`, `Get-Druckweg`; `/api/uebersicht`, `/api/geraete` und
  `/api/geraet/<id>` liefern zusätzlich `druckweg`), `web\app.js`, `web\style.css`.

Neu: **Mandantenfähigkeit.** Bestimmte Gruppen aus dem Active Directory sehen nur die Statistiken bestimmter Standorte, und nur diese Gruppen kommen noch auf das Dashboard.

- **Einstellungen > Zugriff (neu):** Je Gruppe (Name, `DOMÄNE\Name` oder SID; auch ein einzelnes Konto) werden die Standorte aus der Standortliste angehakt, die sie sehen darf,
  oder „Alle Standorte“ (dann auch künftige Standorte und Geräte ohne Standort). Gehört ein Konto zu mehreren Gruppen, sieht es die Standorte aller dieser Gruppen.
  Änderungen gelten sofort, auch für bereits angemeldete Benutzer.
- **Anmeldung nur für eingetragene Gruppen:** Ein Konto, auf das keine Regel passt, wird an der Loginseite abgewiesen. Fällt die letzte passende Regel weg, endet die Sitzung
  mit der nächsten Anfrage. **Administratoren** (Einstellungen > Allgemein) sehen weiterhin alles und brauchen keinen Eintrag.
  **Achtung beim Update:** Bisher durfte sich ohne die Liste „Zugelassene Gruppen“ jedes Domänenkonto anmelden. Ab 0.8 kommen Nicht-Administratoren erst wieder hinein,
  wenn ihre Gruppe unter Einstellungen > Zugriff eingetragen ist. Die Liste „Zugelassene Gruppen“ (Einstellungen > Anmeldung) wirkt weiter als zusätzliche Einschränkung.
- **Wirkung:** Der Server filtert selbst. Übersicht, Geräteliste, Geräteseite, Abteilungen, Material, Fehler, die Auswahllisten für Standort und Gerät und die CSV-Exporte
  enthalten für eingeschränkte Benutzer nur die Geräte ihrer Standorte; die Seite eines fremden Geräts gibt es für sie nicht (404). Geräte ohne Standort sehen nur
  Administratoren und Gruppen mit „Alle Standorte“. Benutzerstatistik, Druckaufträge, Protokolle und Einstellungen bleiben Administratoren vorbehalten.
- **Gruppen:** Der Server liest die Gruppen eines Kontos bei der Anmeldung (auch verschachtelte). Eine neue Mitgliedschaft im Active Directory gilt ab der nächsten Anmeldung.
- **Speicherung:** Die Regeln stehen als JSON unter dem Schlüssel `zugriff.regeln` in der vorhandenen Tabelle `stat_einstellung`. Keine neue Tabelle, keine Schemaänderung.
- **Geändert (Mandanten):** `lib\Statistik.ps1` (Regeln lesen und speichern, `Get-GeraeteBasis` und `Get-FilterIds` beachten die Sicht des Benutzers), `lib\Http.ps1`
  (Sicht je Anfrage, neue Adresse `/api/zugriff` nur für Administratoren), `lib\Anmeldung.ps1` (`Test-LoginZugelassen`), `web\app.js`, `web\style.css`.

Neu: **Administratoren unter Einstellungen > Zugriff** und **Berichte je Standort an eigene E-Mail-Adressen** (Nachtrag vom 13.11.2026).

- **Administratoren festlegen:** Die Seite Einstellungen > Zugriff hat die neue Karte „Administratoren“. Konten und Gruppen (Name, `DOMÄNE\Name` oder SID) lassen sich dort
  einzeln hinzufügen und entfernen. Es ist dieselbe Liste wie unter Einstellungen > Allgemein (`server.admins`); der Server verhindert weiterhin, dass man sich selbst aussperrt.
  Bei leerer Liste gelten wie bisher Domänen-Administratoren, lokale Administratoren des Servers und das Konto des Servers.
- **Empfänger je Standort:** Unter Einstellungen > Berichte gibt es die neue Karte „Empfänger je Standort“. Je Standort lassen sich bis zu 20 Adressen eintragen.
- **Option im Bericht:** „Zusätzlich je Standort an die Empfänger des Standorts senden“. Der Bericht geht dann wie bisher als Gesamtbericht an seine Empfänger und außerdem
  je Standort, beschränkt auf dessen Geräte, an die Adressen dieses Standorts (Betreff und Titel mit dem Namen des Standorts). Standorte ohne Adressen bekommen keinen eigenen Bericht.
  Gilt für den Zeitplan, „Jetzt senden“ und das sofortige Senden aus dem Dialog; ein Test an eine einzelne Adresse sendet nur den Gesamtbericht.
  Die Vorschau lässt sich auf einen Standort umschalten. Das Ergebnis steht im Verlauf des Berichts („Standorte: 5 gesendet“, Fehler mit Standort und Ursache).
- **Datenschutz:** Die Auswertungen der Benutzer (Druckaufträge je Konto) lassen sich nicht auf einen Standort eingrenzen und fehlen deshalb im Standortbericht.
  Ein Bericht, der nur solche Auswertungen enthält, wird je Standort nicht gesendet.
- **Speicherung:** Adressen und Option stehen als JSON unter `bericht.standorte` in `stat_einstellung`. Keine Schemaänderung.
- **Geändert:** `lib\Bericht.ps1` (neuer Abschnitt „Berichte je Standort“, `Send-Bericht`, `Send-BerichtSofort`, `Get-BerichtVorschau`, `Save-Bericht`), `lib\Http.ps1`
  (neue Adresse `PUT /api/berichte/standort`), `web\app.js`. **`lib\Bericht.ps1` und `lib\Http.ps1` sind danach erneut nicht signiert.**

Schneller: Einstellungen > Geräte verwalten (Nachtrag 13.11.2026)

- **Ursache der langen Wartezeit:** Beim Öffnen der Seite las der Server die Drucker des Windows-Druckservers per WMI (`Win32_Printer`, fragt jeden Drucker einzeln beim Spooler ab),
  löste dabei Gerätenamen im DNS auf (ohne Zeitbegrenzung), leerte danach alle Zwischenspeicher (die Spalten der Abteilungsauswertung und die Dashboards rechneten dann neu)
  und wertete alle Druckaufträge der letzten 30 Tage aus. Die Seite zeigte erst etwas an, wenn alles fertig war, und lud nach jeder Aktion alles erneut.
- **Seite erscheint sofort:** Die Geräteliste kommt jetzt nach der Geräteliste und den Einstellungen (nur Datenbankabfragen), die Drucker des Druckservers werden danach nachgeladen
  („Die Drucker werden gelesen …“). `GET /api/einstellungen?kurz=1` lässt die Spalten der Abteilungsauswertung weg.
- **Drucker schnell lesen:** Der Server liest Drucker und Anschlüsse aus der Registrierung des Spoolers (Millisekunden). Nur wenn das nicht klappt, folgt wie bisher die WMI-Klasse
  (jetzt mit Eigenschaftsliste). Dauert ein Abgleich 10 Sekunden oder länger, steht eine Warnung im Protokoll.
- **Seltener und gezielter:** Der Abgleich läuft beim Öffnen der Seite höchstens alle 5 Minuten (vorher 2) und nie doppelt gleichzeitig. Die Zwischenspeicher werden nur noch geleert,
  wenn sich Freigabenamen oder Zuordnungen wirklich geändert haben. Die Namensauflösung wartet höchstens 2 Sekunden je Name, höchstens 12 neue Namen je Abgleich, das Ergebnis
  gilt für alle Arbeiter des Servers.
- **Auftragszahlen auf Anfrage:** Die Auswertung der Druckaufträge der letzten 30 Tage (Spalte „Aufträge (30 Tage)“) lädt erst der Dialog „Drucker des Druckservers zuordnen“
  (`GET /api/druckserver/drucker` ohne `kurz=1`), das Ergebnis wird 5 Minuten gemerkt. Eine Änderung der Zuordnung lädt sie nicht mehr neu.
- **Geändert:** `lib\Druckerzuordnung.ps1`, `lib\Http.ps1`, `web\app.js`. Keine Schemaänderung. **`lib\Druckerzuordnung.ps1` ist danach nicht mehr signiert.**

Benutzerauswertung: Standorte statt Standortnummern (Nachtrag 13.11.2026)

- Die Auswahl „Alle Gruppen (Abteilungen)“ auf den Seiten Benutzer > Übersicht und Benutzerliste heißt jetzt **„Standort“ / „Alle Standorte“** und zeigt statt der Standortnummern
  die **Namen der Standorte** (Einstellungen > Standorte), sortiert nach Namen. Werte, die keine Standortnummer eines angelegten Standorts sind (Organisationseinheit, unbekannte Nummer,
  „(unbekannt)“), stehen unverändert dahinter; tragen zwei Standorte denselben Namen, steht die Nummer in Klammern dabei. Der Filter selbst arbeitet weiter mit der Nummer.
- Der Browser lädt dafür `GET /api/standorte` mit (nur Administratoren, wie die ganze Benutzerauswertung, 60 Sekunden gemerkt). Fehlt die Antwort, bleiben die Nummern stehen.
- Auch die Karte auf Benutzer > Übersicht heißt jetzt **„Standorte“** (Untertitel: „Standort laut Active Directory (Abteilung, sonst Organisationseinheit)“) und zeigt die Namen der Standorte;
  der Klick darauf filtert weiter über die Nummer.
- Ebenso die Benutzerliste: Die Spalte heißt jetzt **„Standort“** und zeigt den Namen des Standorts (Suche und Sortierung nach Name oder Nummer), das Suchfeld „Name, Konto oder Standort suchen“.
  Auch die Zeile unter den Benutzern in „Benutzer mit den meisten Seiten“ nennt den Standort mit Namen.
- **Geändert:** nur `web\app.js`. Der CSV-Export enthält weiter den Wert aus dem Active Directory (Standortnummer).

Allgemein:

- **Nicht signiert:** Geändert gegenüber 0.7 sind `lib\Statistik.ps1`, `lib\Http.ps1`, `lib\Anmeldung.ps1`, `lib\Bericht.ps1`, `lib\Druckerzuordnung.ps1` und `lib\Allgemein.ps1` (Version). Geänderte Dateien
  verlieren ihren Signaturblock und müssen vor dem Einsatz neu signiert werden. Alle übrigen Dateien sind unverändert aus 0.7.
- Versionsnummer 0.8. Nach dem Aufspielen den Server **neu starten** und die Seite im Browser neu laden (Strg+F5).

Einschränkungen: Voraussetzung für den Druckweg sind die eingeschaltete Erfassung (Einstellungen > Druckserver) und die Zuordnung der Drucker (Einstellungen > Geräte verwalten).
Die Seitenzahl eines Auftrags stammt aus dem Windows-Protokoll und kann vom Zähler abweichen (z. B. 0 Seiten bei Aufträgen, die der Client selbst aufbereitet;
solche Seiten erscheinen als direkt). CSV-Export und E-Mail-Berichte enthalten die Aufteilung nach Druckweg noch nicht.
Mandanten: E-Mail-Berichte richten sich weiter nach den Filtern des Berichts, nicht nach den Gruppen der Empfänger. Mit dem Startparameter `-Auth Keine` gibt es keine
Anmeldung und damit keine Gruppen; die Regeln wirken dann nicht. Die Gruppennamen werden beim Speichern nicht im Active Directory geprüft.
Der PowerShell-Code wurde ohne PowerShell-Umgebung geschrieben und nicht auf einem Windows-Rechner getestet; die Oberfläche wurde mit Beispieldaten im Browser geprüft.
**Die Zugriffsbeschränkung deshalb vor dem Einsatz mit einem Testkonto je Gruppe prüfen.**

## 0.7 (12.11.2026)

Neu: Die **freigegebenen Drucker des Windows-Druckservers** werden den Geräten der Geräteliste zugeordnet, und die Seite eines Geräts zeigt die **letzten Druckaufträge mit Benutzer**.

- **Zuordnung (Einstellungen > Geräte verwalten):** Der Server liest die lokal freigegebenen Drucker des Rechners, auf dem er läuft (WMI `Win32_Printer`, Anschlussadresse aus
  `Win32_TCPIPPrinterPort`), und ordnet jeden Drucker automatisch dem Gerät zu, dessen Adresse zum Anschluss passt (IP-Adresse oder Hostname, auch kurzer Hostname,
  Namensauflösung und IP-Adresse im Namen des Anschlusses wie `IP_192.0.2.2`). Die Geräteliste hat dafür die neue Spalte „Drucker auf dem Druckserver“ und eine Zeile mit dem
  Stand („x von y freigegebenen Druckern zugeordnet“).
- **Zuordnung von Hand:** Dialog „Drucker des Druckservers zuordnen …“ (alle Drucker mit Anschluss, Aufträgen der letzten 30 Tage und Auswahl des Geräts: Automatisch, kein Gerät
  oder ein Gerät der Liste; wird sofort gespeichert) und im Dialog „Gerät bearbeiten“ das Feld „Drucker auf dem Druckserver“. Eine Zuordnung von Hand ändert der Abgleich nicht.
- **Abgleich:** beim Öffnen der Geräteliste (höchstens alle 2 Minuten), im Lauf der Erfassung der Druckaufträge (alle 15 Minuten) und über „Drucker neu einlesen“.
  Nicht mehr vorhandene Drucker bleiben erhalten, solange Aufträge von ihnen gespeichert sind; Drucker, die nur aus gespeicherten Aufträgen bekannt sind, werden mit dem Anschluss
  aus dem Auftrag aufgenommen. Wird ein Gerät aus der Geräteliste gelöscht, fällt die Zuordnung auf „Automatisch“ zurück.
- **Gerätename aus der Freigabe:** Der Freigabename des zugeordneten Druckers auf dem Druckserver ist der Standardname des Geräts in allen Listen, Dashboards, Berichten und
  Exporten und ersetzt den Namen, den das Gerät selbst meldet. Ein unter Einstellungen > Geräte verwalten eingetragener Gerätename hat weiterhin Vorrang. Sind einem Gerät mehrere
  Drucker zugeordnet, zählt der alphabetisch erste Freigabename; nicht mehr vorhandene oder nicht freigegebene Drucker zählen nicht. Ohne zugeordneten Drucker bleibt der gemeldete Name.
  Die Seite des Geräts nennt Freigabe und gemeldeten Namen zusätzlich, wenn sie vom angezeigten Namen abweichen (Nachtrag vom 12.11.2026: `lib\Statistik.ps1`,
  `lib\Druckerzuordnung.ps1` und `web\app.js` geändert; die beiden PowerShell-Dateien sind neu zu signieren).
- **Seite eines Geräts:** neue Karte „Letzte Druckaufträge“ (unter dem Seitenverlauf): die letzten 50 Aufträge über die zugeordneten Drucker mit Zeit, Benutzer (Name und Konto,
  Link zur Benutzerseite), Arbeitsplatz, Seiten, Größe und, wenn eingeschaltet, Dokumentname, dazu Aufträge, Seiten und Benutzer im gewählten Zeitraum.
- **Datenschutz:** Die Karte und alle neuen Adressen (`/api/druckserver/drucker…`, `/api/druckserver/geraet…`) sind nur für Administratoren erreichbar, wie die Benutzerstatistik.
  Andere Benutzer sehen die Seite des Geräts wie bisher ohne Druckaufträge. Voraussetzung für Aufträge ist die eingeschaltete Erfassung (Einstellungen > Druckserver).
- **Neue Datei:** `lib\Druckerzuordnung.ps1`. **Neue Tabelle:** `stat_druckwarteschlange` (auch in `schema_statistik.sql`, wird beim Start angelegt, wenn der Datenbankbenutzer CREATE darf).
- **Geändert:** `Start-DruckerServer.ps1` (lädt die neue Datei), `Install-DruckerServer.ps1` (prüft sie), `lib\Allgemein.ps1` (Version), `lib\Einstellungen.ps1` (Tabelle),
  `lib\Druckserver.ps1` (Abgleich im Lauf), `lib\Http.ps1` (Adressen, Geräteliste), `web\app.js`. **Diese sechs PowerShell-Dateien und die neue Datei sind nicht signiert**
  (die Signaturblöcke der Vorversion passten nicht mehr zum Inhalt und wurden entfernt) und müssen vor dem Einsatz neu signiert werden. Alle übrigen Dateien sind unverändert aus 0.6.
- **Weniger Datenbankwachstum (Nachtrag vom 12.11.2026):** Die Abteilungs-ID-Liste (CSV) der Canon-Geräte belegte mit rund 300 Werten je Gerät und Abfrage etwa drei Viertel der
  Datenbank (Tabelle `abteilung_wert`), obwohl die Auswertung nur die letzte Liste je Gerät und Tag nutzt. Zwei neue Einstellungen unter Einstellungen > Abfrage:
  **„Abteilungs-CSV abfragen alle (Minuten)“** (Standard 60: Hat das Gerät eine Liste aus der letzten Stunde, wird sie in dieser Abfrage nicht noch einmal geholt; Zähler, Füllstände
  und Status bleiben im Takt der Abfrage; 0 = wie bisher bei jeder Abfrage) und **„Alle Abteilungs-CSV aufbewahren (Tage)“** (Standard 7: Von älteren Tagen bleibt nur die letzte
  Liste je Gerät und Tag, die übrigen werden einmal täglich in Schritten gelöscht; 0 = nie). Die Auswertung bleibt gleich, weil sie ohnehin nur die letzte Liste des Tages (der Woche, des
  Monats) liest. Die alten Daten werden beim ersten Durchlauf nach dem Neustart abgebaut. Der Platz geht erst nach `OPTIMIZE TABLE abteilung_wert;` an das System zurück (einmalig
  in HeidiSQL o. ä.; die Tabelle ist dabei kurz gesperrt, also außerhalb der Abfragezeiten). Geändert: `lib\Abfrage.ps1`, `lib\Canon.ps1`, `lib\Sammlung.ps1`,
  `lib\Einstellungen.ps1` (neue Einstellungen), `web\app.js`; **diese vier PowerShell-Dateien sind neu zu signieren.**
- Versionsnummer 0.7. Nach dem Aufspielen den Server **neu starten**.

Einschränkungen: Zugeordnet werden die Drucker des Rechners, auf dem der Server läuft. WSD-Anschlüsse nennen keine Adresse und müssen von Hand zugeordnet werden. Die Karte zeigt nur,
was über den Druckserver gedruckt wurde (keine Kopien, keine Direktdrucke am Gerät); Farbe kennt das Windows-Protokoll nicht.
Der Code wurde ohne PowerShell-Umgebung geschrieben und nicht auf einem Windows-Rechner getestet.

## 0.6, Nachtrag (11.11.2026)

- **`Install-DruckerServer.ps1` richtet die Aufgabe unter `NT AUTHORITY\SYSTEM` ein.** Die Abfrage des Windows-Kennworts entfällt. `drucker_db.xml` wird über
  `Set-DruckerZugang.ps1` unter SYSTEM angelegt (die Datei ist per DPAPI an das Konto gebunden). Eine vom Benutzerkonto angelegte Datei wird dabei ersetzt (Sicherung als `drucker_db.xml.alt`),
  SMTP-Kennwort, PFX-Kennwort und Geräte-PINs sind danach in den Einstellungen neu einzugeben. `-MitAdminrechten` hat keine Wirkung mehr. Die URL-Reservierung gilt für SYSTEM (SID).
- **Fehler behoben: „Join-Path … leere Zeichenfolge“ in `Start-DruckerServer.ps1`.** Der Ordner des Skripts kam allein aus `$PSScriptRoot`, das in den Parameter-Vorgaben
  leer sein kann, wenn das Skript nicht als Datei gestartet wird. Jetzt Rückfall auf `$PSCommandPath`, `$MyInvocation` und zuletzt das Arbeitsverzeichnis. Gilt auch für
  `Install-DruckerServer.ps1`, `Set-DruckerZugang.ps1` und `Set-DruckerHttps.ps1`.

## 0.6 (10.11.2026)

Neu: Erfassung der Druckaufträge **aller Active-Directory-Benutzer auf einem Windows-Druckserver**, eigene Auswertung, Live-Protokolle und Benutzerbericht.

- **Erfassung (Einstellungen > Druckserver):** Der Server liest die Druckaufträge aus dem Windows-Ereignisprotokoll des Druckdienstes
  (`Microsoft-Windows-PrintService/Operational`, Ereignis 307). Da Druckaufträge im Benutzerkontext laufen, steht dort das Konto jedes Benutzers. Je Auftrag werden
  Zeit, Benutzer, Rechner, Drucker, Anschluss, Seiten (einschließlich Kopien), Größe und Auftragsnummer gespeichert (Tabelle `stat_druckjob`), auf Wunsch auch der
  Dokumentname. Der Abruf läuft in einem eigenen Arbeitsstrang (Standard alle 60 Sekunden), merkt sich die zuletzt gelesene Ereignisnummer und holt nach
  einem Neustart oder Ausfall nach, soweit Windows die Einträge noch hat. Doppelte Einträge werden verhindert.
  Aus dem Active Directory werden Anzeigename, Abteilung, Position, OU und Kontostatus je Konto geholt (`stat_benutzer`, wird alle 7 Tage erneuert).
- **Auswertung (Menü „Benutzer“, nur Administratoren):** Übersicht (Kennzahlen mit Vorperiode, Verlauf, Rangliste, Gruppen nach Abteilung/OU, Drucker, Wochentag/Uhrzeit),
  Benutzerliste mit Suche und CSV-Export (ohne E-Mail-Adressen) und Detailseite je Benutzer (Verlauf, Drucker, letzte Aufträge, „Daten dieses Benutzers löschen“).
  Die Benutzerstatistik ist getrennt von den Geräte-Zählern: sie zählt Aufträge, die der Druckserver weitergegeben hat, die Gerätestatistik zählt, was die Geräte melden.
- **Live-Protokolle (Menü „Logs“, nur Administratoren):** „Server-Protokoll“ (Datei in `logs`, mit Stufenfilter und Suche), „Druckaufträge“ (neue Aufträge der Benutzer,
  mit Benutzerfilter) und „Windows-Druckdienst“ (Rohereignisse des Windows-Protokolls). Die Anzeige holt nur neue Zeilen (alle 2 bis 10 Sekunden), lässt sich anhalten (Pause/Weiter), filtern und leeren und läuft mit.
  Beim Server-Protokoll lässt sich auch eine ältere Protokolldatei ansehen (dann ohne Live-Anzeige).
- **Berichte:** neuer Inhalt „Benutzer“ (Kennzahlen, Verlauf, Top 10, Gruppen, Drucker) und neuer Anhang „Benutzer als CSV“. Die Schaltfläche „Neuer Benutzerbericht“ legt einen
  Bericht mit dieser Vorbelegung an. Bestehende Berichte müssen den Inhalt „Benutzer“ anhaken. Der Bericht richtet sich an Verantwortliche (Auswertung über alle Benutzer),
  nicht an die Benutzer selbst.
- **Datenschutz:** Die Erfassung ist nach der Installation **ausgeschaltet**. Dokumentnamen werden nicht gespeichert, solange das nicht eingeschaltet wird. Die Aufträge werden
  180 Tage aufbewahrt (einstellbar, 0 = unbegrenzt). Konten lassen sich von der Erfassung ausnehmen (Ausschlussliste mit `*`) und einzeln löschen. Benutzerseiten, Benutzer-APIs und Protokolle
  sind nur für Administratoren erreichbar. Vor dem Einschalten Datenschutz und Personalvertretung einbinden.
- **`Set-DruckerDruckserver.ps1`:** schaltet das Windows-Protokoll ein, vergrößert es (Standard 64 MB), nimmt das Konto des Servers in „Ereignisprotokollleser“ auf und zeigt/setzt
  die Richtlinie „Allow job name in event logs“. Mit `-Pruefen` nur Anzeige.
- **Start:** neuer Parameter `-OhneDruckserver` schaltet die Erfassung für einen Start aus (Notausgang). `Install-DruckerServer.ps1` kopiert und erwähnt die neuen Dateien.
- **Neue Dateien:** `lib\Druckserver.ps1`, `lib\Benutzer.ps1`, `lib\Livelog.ps1`, `Set-DruckerDruckserver.ps1`. Neue Tabellen `stat_druckjob`, `stat_benutzer` (auch in `schema_statistik.sql`,
  werden beim Start angelegt, wenn der Datenbankbenutzer CREATE darf). Neue Einstellungen `druckserver.*`.
- Versionsnummer 0.6. Nach dem Aufspielen den Server **neu starten**.

Einschränkungen: Das Windows-Protokoll kennt weder Farbe noch Schwarzweiß. Die Seitenzahl enthält Kopien und kann bei Aufträgen, die der Client selbst aufbereitet (Client-seitiges
Rendern), 0 sein; solche Aufträge zählt die Statistik als „ohne Seitenzahl“. Das Windows-Protokoll muss eingeschaltet und groß genug sein, sonst gehen Aufträge verloren, bevor der Server sie abruft.
Der Code wurde ohne PowerShell-Umgebung geschrieben und nicht auf einem Windows-Rechner getestet.

Nicht geändert: Der Mailversand (Prüfung der Adressen, ausführlichere SMTP-Fehlermeldungen) ist noch auf dem Stand 0.3.

## 0.5 (10.11.2026)

Gegenüber dem Stand des Ordners 0.4 vom selben Tag:

- **Berichte:** neuer Inhalt „Geräte je Standort (Drucke und Verbrauchsmaterial im Vergleich)“. Alle aktiven Geräte, gruppiert nach Standort, mit Seiten im
  Berichtszeitraum gegen die Vorperiode gleicher Länge (Säulengrafik, Änderung in %, Farbe/Schwarzweiß) sowie Füllstand und Verbrauch des Verbrauchsmaterials.
  Bei neuen Berichten ist der Inhalt voreingestellt; bestehende Berichte müssen ihn anhaken.
- **Berichte, Fehler behoben:** Die Auswahl „Inhalt“ wurde nicht gespeichert bzw. nicht angezeigt (verschachtelte Liste). Beim Speichern steht der gespeicherte
  Inhalt jetzt im Protokoll.
- **Geräteadresse als Link:** Die IP-Adresse eines Geräts öffnet dessen Weboberfläche (Geräteseite und Geräteliste in den Einstellungen).
- **Brother-Tonerstände:** Brother meldet den Toner in der Printer-MIB nur als -3. Profile können jetzt `VerbrauchsmaterialBlock` verwenden und den Tonerstand
  aus dem privaten Textblock `1.3.6.1.4.1.2435.2.3.9.4.2.1.5.5.8.0` lesen (Kennungen 6F, 70, 71, 72; die unteren zwei Bytes des Werts, Prozent = Wert / 100).
- **Verbrauchsmaterial:** Die Belt Unit von Brother (Typ „other“) wird als Transfereinheit geführt.
- **SNMP-Profile:** `import_snmp_profile.json` enthält jetzt zusätzlich Brother, HP JetDirect, Xerox Phaser 3330, Oki, Samsung, Toshiba e-STUDIO und ein
  Standardprofil (Printer-MIB) als Rückfall. Sie werden beim ersten Start übernommen. Auf einem bestehenden System die Profile unter
  Einstellungen > SNMP-Profile > Import aus `profile\*.json` einspielen (vorhandene gleichen Namens werden überschrieben).
- Versionsnummer 0.5.

Nicht geändert: Der Mailversand (Prüfung der Adressen, ausführlichere SMTP-Fehlermeldungen) ist noch auf dem Stand 0.3.
