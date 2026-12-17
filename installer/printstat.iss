; PrintStat - Installer fuer Windows (Inno Setup 6.3 oder neuer, auch Inno Setup 7)
; Copyright (c) 2026 Phillip Steffenhagen / bit-Systemberatung.
;
; Bauen:  .\installer\bauen.ps1      (cargo build --release, Lizenzen sammeln, ISCC aufrufen)
;   oder: cargo build --release ; .\installer\drittlizenzen.ps1 ; ISCC.exe installer\printstat.iss
; Ergebnis: dist\PrintStat-Setup-<Version>.exe
;
; Was das Setup tut:
;   - kopiert printstat.exe, schema.sql und die Dokumentation in den Installationsordner (Vorgabe C:\Program Files\PrintStat),
;   - fragt Datenbankserver, Port, Datenbankname und Port der Weboberflaeche ab,
;   - sichert den Ordner ab (nur SYSTEM und Administratoren), weil das Programm als SYSTEM laeuft,
;   - richtet den Server ueber "printstat.exe install" als geplante Aufgabe "DruckerServer" ein (NT AUTHORITY\SYSTEM,
;     startet mit Windows; es ist kein Windows-Dienst im Sinne der Diensteverwaltung),
;   - beim Entfernen: "printstat.exe uninstall" (Aufgabe und Firewallregeln). Die Datenbank bleibt immer erhalten.
;
; Stille Installation (Parameter, Zugangsdaten werden nie auf der Kommandozeile uebergeben):
;   PrintStat-Setup-<Version>.exe /VERYSILENT /SUPPRESSMSGBOXES /NORESTART /DBSERVER=db01 [/DBPORT=5432] [/DATABASE=drucker] [/SSLMODE=prefer]
;       [/WEBPORT=8080] [/NURLOKAL=1] [/OHNEFIREWALL=1] [/DBZUGANGNEU=1] [/OHNEVERBINDUNGSTEST=1] [/DIR="C:\Program Files\PrintStat"]
;   Ohne Aufgabe einrichten: /MERGETASKS="!einrichten". Ohne vorhandene Datei drucker_db.json wird die Aufgabe in einer stillen
;   Installation NICHT eingerichtet (die Zugangsdaten muessen in einem Konsolenfenster eingegeben werden); danach als Administrator
;   "printstat.exe install --db-server <Server>" ausfuehren. Bei einem Update (drucker_db.json vorhanden) laeuft alles still.

#if Ver < EncodeVer(6, 3, 0)
  #error Dieses Skript braucht Inno Setup 6.3 oder neuer (ArchitecturesAllowed=x64compatible).
#endif

#define AppName "PrintStat"
#define AppExe "printstat.exe"
#define AppPublisher "Phillip Steffenhagen | bit-Systemberatung"
#define ExePath "..\target\release\" + AppExe
; Die Version stammt aus der gebauten .exe und damit aus Cargo.toml.
#define AppVersion GetStringFileInfo(ExePath, "ProductVersion")
#if AppVersion == ""
  #error Keine Versionsangabe in der .exe gefunden. Zuerst "cargo build --release" ausfuehren.
#endif
#define TaskName "DruckerServer"

[Setup]
AppId={{48D5154C-C7E0-47C0-A1D6-5AC69A1D6044}
AppName={#AppName}
AppVersion={#AppVersion}
AppVerName={#AppName} {#AppVersion}
AppPublisher={#AppPublisher}
AppCopyright=Copyright (c) 2026 {#AppPublisher}
VersionInfoVersion={#AppVersion}
VersionInfoProductName={#AppName}
VersionInfoCompany=bit-Systemberatung
DefaultDirName={autopf}\PrintStat
DisableProgramGroupPage=yes
LicenseFile=..\LICENSE
SetupIconFile=..\assets\printstat.ico
PrivilegesRequired=admin
ArchitecturesAllowed=x64compatible
ArchitecturesInstallIn64BitMode=x64compatible
MinVersion=10.0.14393
OutputDir=..\dist
OutputBaseFilename=PrintStat-Setup-{#AppVersion}
Compression=lzma2/max
SolidCompression=yes
WizardStyle=modern
UninstallDisplayName={#AppName} {#AppVersion}
UninstallDisplayIcon={app}\{#AppExe}
CloseApplications=no
RestartApplications=no
SetupLogging=yes

[Languages]
Name: "de"; MessagesFile: "compiler:Languages\German.isl"

[Tasks]
Name: "einrichten"; Description: "Server als geplante Aufgabe {#TaskName} einrichten und starten (läuft als NT AUTHORITY\SYSTEM)"; GroupDescription: "Einrichtung:"
Name: "absichern"; Description: "Installationsordner absichern (nur SYSTEM und Administratoren dürfen zugreifen)"; GroupDescription: "Einrichtung:"

[Dirs]
Name: "{app}\logs"
Name: "{app}\zertifikate"
Name: "{app}\doc"

[Files]
Source: "{#ExePath}"; DestDir: "{app}"; Flags: ignoreversion
Source: "..\schema.sql"; DestDir: "{app}"; Flags: ignoreversion
; Geraeteliste: nur beim ersten Mal anlegen, danach nie ueberschreiben oder entfernen (wird von Hand bearbeitet)
Source: "..\import_geraete.txt"; DestDir: "{app}"; Flags: onlyifdoesntexist uninsneveruninstall
Source: "..\README.md"; DestDir: "{app}\doc"; Flags: ignoreversion
Source: "..\CHANGELOG.md"; DestDir: "{app}\doc"; Flags: ignoreversion
Source: "..\LICENSE"; DestDir: "{app}\doc"; DestName: "LICENSE.txt"; Flags: ignoreversion
Source: "..\dist\THIRD-PARTY-LICENSES.txt"; DestDir: "{app}\doc"; Flags: ignoreversion

[Registry]
; Merkt sich die Eingaben fuer Updates und fuer die Deinstallation (Port, Aufgabenname)
Root: HKLM; Subkey: "Software\bit-Systemberatung"; Flags: uninsdeletekeyifempty
Root: HKLM; Subkey: "Software\bit-Systemberatung\PrintStat"; Flags: uninsdeletekey
Root: HKLM; Subkey: "Software\bit-Systemberatung\PrintStat"; ValueType: string; ValueName: "InstallDir"; ValueData: "{app}"
Root: HKLM; Subkey: "Software\bit-Systemberatung\PrintStat"; ValueType: string; ValueName: "Version"; ValueData: "{#AppVersion}"
Root: HKLM; Subkey: "Software\bit-Systemberatung\PrintStat"; ValueType: string; ValueName: "TaskName"; ValueData: "{#TaskName}"; Check: EinrichtenGewaehlt
Root: HKLM; Subkey: "Software\bit-Systemberatung\PrintStat"; ValueType: string; ValueName: "DbServer"; ValueData: "{code:Wert|DbServer}"; Check: EinrichtenGewaehlt
Root: HKLM; Subkey: "Software\bit-Systemberatung\PrintStat"; ValueType: string; ValueName: "DbPort"; ValueData: "{code:Wert|DbPort}"; Check: EinrichtenGewaehlt
Root: HKLM; Subkey: "Software\bit-Systemberatung\PrintStat"; ValueType: string; ValueName: "Database"; ValueData: "{code:Wert|Database}"; Check: EinrichtenGewaehlt
Root: HKLM; Subkey: "Software\bit-Systemberatung\PrintStat"; ValueType: string; ValueName: "SslMode"; ValueData: "{code:Wert|SslMode}"; Check: EinrichtenGewaehlt
Root: HKLM; Subkey: "Software\bit-Systemberatung\PrintStat"; ValueType: string; ValueName: "WebPort"; ValueData: "{code:Wert|WebPort}"; Check: EinrichtenGewaehlt
Root: HKLM; Subkey: "Software\bit-Systemberatung\PrintStat"; ValueType: string; ValueName: "NurLokal"; ValueData: "{code:Wert|NurLokal}"; Check: EinrichtenGewaehlt

[Run]
Filename: "http://localhost:{code:Wert|WebPort}/"; Description: "Weboberfläche im Browser öffnen"; Flags: postinstall shellexec skipifsilent nowait; Check: EinrichtungErfolgreich

[Code]
function GetDriveType(lpRootPathName: String): Integer; external 'GetDriveTypeW@kernel32.dll stdcall';

const
  RegSchluessel = 'Software\bit-Systemberatung\PrintStat';
  AufgabenName = '{#TaskName}';
  ErlaubtHost = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789.-_';
  ErlaubtDb = 'abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-$';
  Ziffern = '0123456789';
  TaskLaeuft = 4;   // TASK_STATE_RUNNING der Aufgabenplanung
  NL = #13#10;

var
  DbSeite: TInputQueryWizardPage;
  OptSeite: TInputOptionWizardPage;
  EinrichtungOk: Boolean;
  ServerLief: Boolean;   // der Server lief vor dem Update und wurde dafuer angehalten
  VDbServer, VDbPort, VDatabase, VWebPort, VSslMode: String;

// ---------------------------------------------------------------- Hilfsfunktionen

function ZeichenErlaubt(const S, Erlaubt: String): Boolean;
var
  i: Integer;
begin
  Result := Length(S) > 0;
  for i := 1 to Length(S) do
  begin
    if Pos(Copy(S, i, 1), Erlaubt) = 0 then
    begin
      Result := False;
      Exit;
    end;
  end;
end;

function PortGueltig(const S: String): Boolean;
var
  n: Integer;
begin
  Result := False;
  if (Length(S) > 5) or (not ZeichenErlaubt(S, Ziffern)) then Exit;
  n := StrToIntDef(S, -1);
  Result := (n >= 1) and (n <= 65535);
end;

// Kommandozeilenparameter /NAME=Wert (Gross-/Kleinschreibung egal)
function CmdWert(const Name, Vorgabe: String): String;
var
  i: Integer;
  P, Vorsatz: String;
begin
  Result := Vorgabe;
  Vorsatz := '/' + Uppercase(Name) + '=';
  for i := 1 to ParamCount do
  begin
    P := ParamStr(i);
    if CompareText(Copy(P, 1, Length(Vorsatz)), Vorsatz) = 0 then
    begin
      Result := Trim(Copy(P, Length(Vorsatz) + 1, Length(P)));
      Exit;
    end;
  end;
end;

function RegWert(const Name, Vorgabe: String): String;
var
  S: String;
begin
  if RegQueryStringValue(HKLM, RegSchluessel, Name, S) then Result := S
  else Result := Vorgabe;
end;

function EinrichtenGewaehlt: Boolean;
begin
  Result := WizardIsTaskSelected('einrichten');
end;

function EinrichtungErfolgreich: Boolean;
begin
  Result := EinrichtungOk;
end;

// Werte fuer {code:Wert|Name} in [Registry] und [Run]
function Wert(Param: String): String;
begin
  Result := '';
  if Param = 'DbServer' then Result := VDbServer
  else if Param = 'DbPort' then Result := VDbPort
  else if Param = 'Database' then Result := VDatabase
  else if Param = 'WebPort' then Result := VWebPort
  else if Param = 'SslMode' then Result := VSslMode
  else if Param = 'NurLokal' then
  begin
    if OptSeite.Values[0] then Result := '1' else Result := '0';
  end;
end;

procedure WerteLesen;
begin
  VDbServer := Trim(DbSeite.Values[0]);
  VDbPort := Trim(DbSeite.Values[1]);
  VDatabase := Trim(DbSeite.Values[2]);
  VWebPort := Trim(DbSeite.Values[3]);
  VSslMode := Lowercase(Trim(CmdWert('SSLMODE', RegWert('SslMode', 'prefer'))));
  if VSslMode = '' then VSslMode := 'prefer';
end;

function SslModusGueltig(const S: String): Boolean;
begin
  Result := (S = 'disable') or (S = 'allow') or (S = 'prefer') or (S = 'require') or (S = 'verify-ca') or (S = 'verify-full');
end;

function DbWerteFehler: String;
begin
  Result := '';
  if not ZeichenErlaubt(VDbServer, ErlaubtHost) then
    Result := 'Bitte den Datenbankserver als Namen oder IP-Adresse eingeben (erlaubt sind Buchstaben, Ziffern, Punkt, Bindestrich und Unterstrich).'
  else if not PortGueltig(VDbPort) then
    Result := 'Der Port der Datenbank muss eine Zahl von 1 bis 65535 sein.'
  else if not ZeichenErlaubt(VDatabase, ErlaubtDb) then
    Result := 'Der Name der Datenbank darf nur Buchstaben, Ziffern, Unterstrich, Bindestrich und Dollarzeichen enthalten.'
  else if not PortGueltig(VWebPort) then
    Result := 'Der Port der Weboberfläche muss eine Zahl von 1 bis 65535 sein.'
  else if not SslModusGueltig(VSslMode) then
    Result := 'Der SSL-Modus der Datenbank (/SSLMODE) muss disable, allow, prefer, require, verify-ca oder verify-full sein.';
end;

// Der Ordner muss lokal sein (SYSTEM muss dort schreiben koennen) und kommt unveraendert in Batchdatei und Kommandozeilen
function OrdnerFehler(const Dir: String): String;
var
  Laufwerk: String;
  i: Integer;
  Schlecht: Boolean;
begin
  Result := '';
  Laufwerk := ExtractFileDrive(Dir);
  if (Length(Laufwerk) <> 2) or (Copy(Laufwerk, 2, 1) <> ':') then
    Result := 'Bitte einen Ordner auf einem lokalen Laufwerk wählen (kein Netzpfad). Der Server läuft als SYSTEM und muss dort schreiben können.'
  else if GetDriveType(Laufwerk + '\') <> 3 then
    Result := 'Das Laufwerk ' + Laufwerk + ' ist kein lokales festes Laufwerk. Bitte einen Ordner auf einer lokalen Festplatte wählen.'
  else if CompareText(AddBackslash(Laufwerk), AddBackslash(Dir)) = 0 then
    Result := 'Bitte einen Unterordner wählen, nicht das Stammverzeichnis des Laufwerks.'
  else
  begin
    Schlecht := False;
    for i := 1 to Length(Dir) do
    begin
      if (Ord(Dir[i]) < 32) or (Ord(Dir[i]) > 126) or (Pos(Copy(Dir, i, 1), '%"&^!|<>;,=') > 0) then Schlecht := True;
    end;
    if Schlecht then
      Result := 'Der Ordnername darf nur einfache Zeichen (ohne Umlaute) enthalten und keines von % " & ^ ! | < > ; , =';
  end;
end;

// ---------------------------------------------------------------- Aufgabenplanung (COM, sprachunabhaengig)

// -1: Aufgabe nicht vorhanden oder nicht lesbar, sonst TASK_STATE (4 = laeuft)
function TaskZustand(const Name: String): Integer;
var
  Dienst, Ordner, Aufgabe: Variant;
begin
  Result := -1;
  try
    Dienst := CreateOleObject('Schedule.Service');
    Dienst.Connect();
    Ordner := Dienst.GetFolder('\');
    Aufgabe := Ordner.GetTask(Name);
    Result := Aufgabe.State;
  except
    Result := -1;
  end;
end;

procedure TaskHartAnhalten(const Name: String);
var
  Dienst, Ordner, Aufgabe: Variant;
begin
  try
    Dienst := CreateOleObject('Schedule.Service');
    Dienst.Connect();
    Ordner := Dienst.GetFolder('\');
    Aufgabe := Ordner.GetTask(Name);
    Aufgabe.Stop(0);
  except
    Log('Die Aufgabe ' + Name + ' liess sich nicht hart anhalten: ' + GetExceptionMessage);
  end;
end;

procedure TaskStarten(const Name: String);
var
  Dienst, Ordner, Aufgabe: Variant;
begin
  try
    Dienst := CreateOleObject('Schedule.Service');
    Dienst.Connect();
    Ordner := Dienst.GetFolder('\');
    Aufgabe := Ordner.GetTask(Name);
    Aufgabe.Run('');
  except
    Log('Die Aufgabe ' + Name + ' liess sich nicht starten: ' + GetExceptionMessage);
  end;
end;

// Laufenden Server ueber die Stopp-Datei beenden (wie "install"/"uninstall" der Exe), nach 40 Sekunden hart anhalten.
// Die Stopp-Datei muss neben der laufenden Exe liegen; das ist der bisherige Installationsordner.
procedure ServerAnhalten(const Name, NeuerOrdner: String);
var
  AlterOrdner, Stopp1, Stopp2: String;
  i: Integer;
begin
  if TaskZustand(Name) <> TaskLaeuft then Exit;
  AlterOrdner := RegWert('InstallDir', NeuerOrdner);
  Stopp1 := AddBackslash(AlterOrdner) + 'server.stop';
  Stopp2 := AddBackslash(NeuerOrdner) + 'server.stop';
  ServerLief := True;
  Log('Der Server läuft und wird beendet.');
  if DirExists(AlterOrdner) then SaveStringToFile(Stopp1, 'stop', False);
  if (CompareText(Stopp1, Stopp2) <> 0) and DirExists(NeuerOrdner) then SaveStringToFile(Stopp2, 'stop', False);
  for i := 1 to 40 do
  begin
    Sleep(1000);
    if TaskZustand(Name) <> TaskLaeuft then Break;
  end;
  if TaskZustand(Name) = TaskLaeuft then
  begin
    Log('Der Server reagiert nicht auf die Stopp-Datei, die Aufgabe wird hart angehalten.');
    TaskHartAnhalten(Name);
    Sleep(2000);
  end;
  DeleteFile(Stopp1);
  DeleteFile(Stopp2);
end;

// ---------------------------------------------------------------- Einrichtung nach dem Kopieren

procedure OrdnerAbsichern(const Dir: String);
var
  rc: Integer;
begin
  // SYSTEM (S-1-5-18) und Administratoren (S-1-5-32-544): Vollzugriff, vererbt. Alles andere (auch Benutzer) wird entfernt.
  if Exec(ExpandConstant('{sys}\icacls.exe'),
       '"' + RemoveBackslash(Dir) + '" /inheritance:r /grant:r *S-1-5-18:(OI)(CI)F *S-1-5-32-544:(OI)(CI)F', '',
       SW_HIDE, ewWaitUntilTerminated, rc) then
  begin
    if rc <> 0 then Log('icacls meldete Code ' + IntToStr(rc) + ', der Ordner wurde evtl. nicht vollständig abgesichert.');
  end
  else
    Log('icacls konnte nicht gestartet werden, der Ordner wurde nicht abgesichert.');
end;

function InstallBefehl(const Exe: String): String;
begin
  Result := '"' + Exe + '" install --db-server "' + VDbServer + '" --db-port ' + IntToStr(StrToInt(VDbPort)) +
    ' --database "' + VDatabase + '" --port ' + IntToStr(StrToInt(VWebPort));
  if VSslMode <> 'prefer' then Result := Result + ' --db-sslmode ' + VSslMode;
  if OptSeite.Values[0] then Result := Result + ' --nur-lokal';
  if OptSeite.Values[1] then Result := Result + ' --ohne-firewall';
  if OptSeite.Values[2] then Result := Result + ' --db-zugang-neu';
  if OptSeite.Values[3] then Result := Result + ' --ohne-verbindungstest';
end;

// Ruft "printstat.exe install" ueber eine kleine Batchdatei auf. Die Exe fragt Benutzer und Kennwort der Datenbank in
// einem Konsolenfenster ab; das Kennwort steht nie auf einer Kommandozeile. Das Fenster bleibt am Ende offen (pause),
// damit Meldungen lesbar bleiben. In einer stillen Installation laeuft alles verborgen, die Ausgabe geht in logs\setup_einrichtung.log.
procedure EinrichtungAusfuehren;
var
  App, Exe, Bat, Text, Befehl, LogDatei: String;
  rc, Anzeige: Integer;
  Still, ZugangNoetig: Boolean;
begin
  EinrichtungOk := False;
  App := RemoveBackslash(ExpandConstant('{app}'));
  Exe := AddBackslash(App) + 'printstat.exe';
  Still := WizardSilent;
  ZugangNoetig := (not FileExists(AddBackslash(App) + 'drucker_db.json')) or OptSeite.Values[2];

  if Still and ZugangNoetig then
  begin
    Log('Stille Installation ohne vorhandene Zugangsdaten: die Aufgabe wird nicht eingerichtet. Danach als Administrator ausführen: printstat.exe install --db-server ' + VDbServer);
    Exit;
  end;
  if (not Still) and ZugangNoetig then
    MsgBox('Gleich öffnet sich ein Konsolenfenster. Dort bitte Benutzername und Kennwort des Datenbankkontos eingeben ' +
      '(Rechte: SELECT, INSERT, UPDATE und DELETE auf der Datenbank, für die erste Einrichtung zusätzlich CREATE). ' +
      'Das Kennwort wird nicht angezeigt und nur für das Konto SYSTEM verschlüsselt gespeichert.', mbInformation, MB_OK);

  Befehl := InstallBefehl(Exe);
  if Still then
  begin
    LogDatei := AddBackslash(App) + 'logs\setup_einrichtung.log';
    Befehl := Befehl + ' >> "' + LogDatei + '" 2>&1';
  end;

  Text := '@echo off' + NL +
    'title PrintStat - Einrichtung' + NL +
    'cd /d "' + App + '"' + NL +
    Befehl + NL +
    'set RC=%ERRORLEVEL%' + NL;
  if not Still then
    Text := Text + 'echo.' + NL +
      'if "%RC%"=="0" (echo Die Einrichtung ist abgeschlossen.) else (echo Die Einrichtung ist fehlgeschlagen, Code %RC%.)' + NL +
      'echo.' + NL +
      'pause' + NL;
  Text := Text + 'exit /b %RC%' + NL;

  Bat := ExpandConstant('{tmp}\printstat_einrichtung.cmd');
  if not SaveStringToFile(Bat, Text, False) then
  begin
    Log('Die Hilfsdatei ' + Bat + ' konnte nicht geschrieben werden.');
    Exit;
  end;

  if Still then Anzeige := SW_HIDE else Anzeige := SW_SHOWNORMAL;
  if not Exec(ExpandConstant('{cmd}'), '/S /C ""' + Bat + '""', App, Anzeige, ewWaitUntilTerminated, rc) then rc := -1;
  DeleteFile(Bat);
  EinrichtungOk := (rc = 0);
  Log('Einrichtung der Aufgabe beendet, Code ' + IntToStr(rc));

  if (not EinrichtungOk) and (not Still) then
    MsgBox('Die Dateien sind installiert, aber die Einrichtung der Aufgabe ist fehlgeschlagen (Code ' + IntToStr(rc) + ').' + NL + NL +
      'Die Meldungen standen im Konsolenfenster. Zum Wiederholen als Administrator im Ordner ' + App + ' ausführen:' + NL +
      'printstat.exe install --db-server ' + VDbServer, mbError, MB_OK);
end;

// ---------------------------------------------------------------- Ablauf des Assistenten

function InitializeSetup: Boolean;
begin
  Result := True;
end;

procedure InitializeWizard;
begin
  DbSeite := CreateInputQueryPage(wpSelectTasks, 'Datenbank und Weboberfläche',
    'Wo liegt die PostgreSQL-Datenbank, und unter welchem Port soll die Weboberfläche erreichbar sein?',
    'Benutzername und Kennwort der Datenbank fragt die Einrichtung danach in einem Konsolenfenster ab.');
  DbSeite.Add('Datenbankserver (Name oder IP-Adresse):', False);
  DbSeite.Add('Port der Datenbank:', False);
  DbSeite.Add('Name der Datenbank:', False);
  DbSeite.Add('Port der Weboberfläche (HTTP):', False);
  DbSeite.Values[0] := CmdWert('DBSERVER', RegWert('DbServer', ''));
  DbSeite.Values[1] := CmdWert('DBPORT', RegWert('DbPort', '5432'));
  DbSeite.Values[2] := CmdWert('DATABASE', RegWert('Database', 'drucker'));
  DbSeite.Values[3] := CmdWert('WEBPORT', RegWert('WebPort', '8080'));

  OptSeite := CreateInputOptionPage(DbSeite.ID, 'Weitere Optionen', 'Betrieb des Servers',
    'Zutreffendes auswählen (die Voreinstellung passt für die meisten Installationen):', False, False);
  OptSeite.Add('Nur lokal erreichbar (nur http://localhost, keine URL-Reservierung und keine Firewallregel)');
  OptSeite.Add('Keine Windows-Firewallregel anlegen');
  OptSeite.Add('Datenbank-Zugangsdaten neu eingeben (auch wenn schon welche gespeichert sind)');
  OptSeite.Add('Verbindungstest zur Datenbank überspringen');
  OptSeite.Values[0] := CmdWert('NURLOKAL', RegWert('NurLokal', '0')) = '1';
  OptSeite.Values[1] := CmdWert('OHNEFIREWALL', '0') = '1';
  OptSeite.Values[2] := CmdWert('DBZUGANGNEU', '0') = '1';
  OptSeite.Values[3] := CmdWert('OHNEVERBINDUNGSTEST', '0') = '1';
  WerteLesen;
end;

function ShouldSkipPage(PageID: Integer): Boolean;
begin
  Result := False;
  if (PageID = DbSeite.ID) or (PageID = OptSeite.ID) then
    Result := not WizardIsTaskSelected('einrichten');
end;

function NextButtonClick(CurPageID: Integer): Boolean;
var
  Fehler: String;
begin
  Result := True;
  if CurPageID = wpSelectDir then
  begin
    Fehler := OrdnerFehler(WizardDirValue);
    if Fehler <> '' then
    begin
      MsgBox(Fehler, mbError, MB_OK);
      Result := False;
    end;
  end
  else if CurPageID = DbSeite.ID then
  begin
    WerteLesen;
    Fehler := DbWerteFehler;
    if Fehler <> '' then
    begin
      MsgBox(Fehler, mbError, MB_OK);
      Result := False;
    end;
  end;
end;

// Vor dem Kopieren: Eingaben pruefen (auch in der stillen Installation) und einen laufenden Server beenden
function PrepareToInstall(var NeedsRestart: Boolean): String;
begin
  Result := OrdnerFehler(WizardDirValue);
  if Result <> '' then Exit;
  WerteLesen;
  if WizardIsTaskSelected('einrichten') then
  begin
    Result := DbWerteFehler;
    if Result <> '' then Exit;
  end;
  ServerAnhalten(AufgabenName, RemoveBackslash(WizardDirValue));
end;

procedure CurStepChanged(CurStep: TSetupStep);
begin
  if CurStep = ssPostInstall then
  begin
    if WizardIsTaskSelected('absichern') then OrdnerAbsichern(ExpandConstant('{app}'));
    if WizardIsTaskSelected('einrichten') then
    begin
      EinrichtungAusfuehren;
    end;
    // Lief der Server vor dem Update und hat die Einrichtung ihn nicht neu gestartet, jetzt wieder starten
    if ServerLief and (not EinrichtungOk) then
    begin
      Log('Der Server wird wieder gestartet.');
      TaskStarten(AufgabenName);
    end;
  end;
end;

// ---------------------------------------------------------------- Deinstallation

procedure AufgabeEntfernen;
var
  App, Exe, Port: String;
  rc: Integer;
  ExeLief: Boolean;
begin
  App := RemoveBackslash(ExpandConstant('{app}'));
  Exe := AddBackslash(App) + 'printstat.exe';
  Port := RegWert('WebPort', '8080');
  if not PortGueltig(Port) then Port := '8080';
  ExeLief := False;
  if FileExists(Exe) then
  begin
    // beendet den Server, entfernt Aufgabe, URL-Reservierungen, Firewallregeln und die HTTPS-Bindung
    if Exec(Exe, 'uninstall --port ' + Port + ' --task-name "' + AufgabenName + '"', App, SW_HIDE, ewWaitUntilTerminated, rc) then
    begin
      ExeLief := (rc = 0);
      Log('printstat.exe uninstall beendet, Code ' + IntToStr(rc));
    end;
  end;
  // Rueckfall, falls die Exe fehlt oder fehlschlug: Server anhalten und Aufgabe selbst entfernen
  if (not ExeLief) and (TaskZustand(AufgabenName) <> -1) then
  begin
    ServerAnhalten(AufgabenName, App);
    Exec(ExpandConstant('{sys}\schtasks.exe'), '/Delete /TN "' + AufgabenName + '" /F', '', SW_HIDE, ewWaitUntilTerminated, rc);
    Log('Aufgabe über schtasks entfernt, Code ' + IntToStr(rc));
  end;
end;

procedure DatenLoeschenFragen;
var
  App: String;
begin
  if UninstallSilent then Exit;
  App := RemoveBackslash(ExpandConstant('{app}'));
  if not DirExists(App) then Exit;
  if MsgBox('Sollen auch die gespeicherten Datenbank-Zugangsdaten (drucker_db.json, geheimnis.key), die Protokolle (logs), die Zertifikatsdateien (zertifikate) ' +
       'und die Geräteliste (import_geraete.txt) im Ordner ' + App + ' gelöscht werden?' + NL + NL +
       'Die Datenbank selbst bleibt in jedem Fall erhalten.', mbConfirmation, MB_YESNO or MB_DEFBUTTON2) = IDYES then
  begin
    DelTree(AddBackslash(App) + 'logs', True, True, True);
    DelTree(AddBackslash(App) + 'zertifikate', True, True, True);
    DeleteFile(AddBackslash(App) + 'drucker_db.json');
    DeleteFile(AddBackslash(App) + 'geheimnis.key');
    DeleteFile(AddBackslash(App) + 'import_geraete.txt');
    DeleteFile(AddBackslash(App) + 'server.stop');
    DeleteFile(AddBackslash(App) + 'abfrage.lock');
    DeleteFile(AddBackslash(App) + 'server_8080.lock');
    RemoveDir(App);
  end;
end;

procedure CurUninstallStepChanged(CurUninstallStep: TUninstallStep);
begin
  if CurUninstallStep = usUninstall then AufgabeEntfernen
  else if CurUninstallStep = usPostUninstall then DatenLoeschenFragen;
end;
