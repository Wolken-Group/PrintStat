# Bauen, Testen und Veröffentlichen

[Dokumentation](README.md) · Zurück: [Sicherheit](09-sicherheit.md)

## Bauen

- **Programm:** `cargo build --release` (Rust 1.89 oder neuer). Das Ergebnis ist `target/release/printstat` (Windows: `printstat.exe`). Alle Abhängigkeiten sind reines Rust (TLS über rustls); es werden keine Systembibliotheken benötigt.
- **Windows-Installer:** `.\installer\bauen.ps1` (baut das Programm, sammelt die Lizenzen der Bibliotheken und ruft Inno Setup 6.3 oder neuer auf). Ergebnis: `dist\PrintStat-Setup-<Version>.exe`.

## Testen

`cargo test`. Der Test gegen PostgreSQL läuft nur, wenn `DS_TEST_PG_HOST` (und bei Bedarf `DS_TEST_PG_PORT`, `DS_TEST_PG_USER`, `DS_TEST_PG_PASSWORD`) gesetzt ist; ohne diese Variablen wird er übersprungen.

## Automatisierung mit GitHub Actions

Die Abläufe unter `.github/workflows` laufen auf den von GitHub bereitgestellten Runnern (`ubuntu-latest`, `windows-latest`); ein eigener Runner ist nicht nötig.

| Ablauf | Wann | Was |
| --- | --- | --- |
| `ci.yml` | bei Push auf `main` und bei Pull Requests | baut und testet unter Linux und Windows, prüft das Format (`cargo fmt`) und Clippy und baut den Installer |
| `audit.yml` | wöchentlich und bei Änderungen an den Abhängigkeiten | gleicht die Abhängigkeiten mit der Datenbank bekannter Sicherheitslücken ab (`cargo audit`) |
| `release.yml` | bei jedem Push auf `main` | veröffentlicht ein Release `v<Version>` mit Installer und ZIP-Paketen für Windows und Linux, sobald die Version in `Cargo.toml` noch kein Release hat |

Der Tag entsteht beim Veröffentlichen von selbst; die Beschreibung des Releases stammt aus dem passenden Abschnitt der [`CHANGELOG.md`](../CHANGELOG.md). Ohne neue Version passiert nichts. Ein Release lässt sich auch von Hand starten (Actions > Release > Run workflow).

**Neues Release:** Version in `Cargo.toml` (und `Cargo.lock`) erhöhen, `CHANGELOG.md` ergänzen und auf `main` pushen.

Die Update-Funktion des Servers liest diese Releases ([Update über GitHub](08-betrieb.md#update-über-github)); in der Einstellung „Repository“ muss dazu das Repository stehen, in dem die Releases veröffentlicht werden.

## Aufbau des Quelltexts

| Ordner | Inhalt |
| --- | --- |
| `src/` | Server, Abfrage der Geräte, Datenbank, Berichte, Druckserver-Erfassung, Update |
| `web/` | Oberfläche (statische Dateien `index.html`, `app.js`, Stile), im Programm eingebettet |
| `installer/` | Inno-Setup-Skript und Bauskripte für den Windows-Installer |
| `assets/` | Programmsymbol |
| `tests/` | Integrationstests |
| `schema.sql` | Tabellen der Datenbank |
| `import_geraete.txt`, `import_snmp_profile.json` | Beispiele für den Import von Geräten und SNMP-Profilen |

## Lizenz

Siehe [`LICENSE`](../LICENSE). Die Lizenzen der eingebundenen Bibliotheken liegen dem Installer und den Release-Paketen als `THIRD-PARTY-LICENSES.txt` bei.
