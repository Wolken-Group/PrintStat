# Baut Programm und Installer unter Windows. Benötigt Rust und Inno Setup 6.3+.
$ErrorActionPreference = "Stop"
Set-Location (Split-Path $PSScriptRoot -Parent)

function Pruefen { if ($LASTEXITCODE -ne 0) { throw "Abbruch mit Fehlercode $LASTEXITCODE" } }

cargo build --release --locked; Pruefen
& "$PSScriptRoot\drittlizenzen.ps1"

$ordner = @($env:ProgramFiles, ${env:ProgramFiles(x86)}, "$env:LOCALAPPDATA\Programs")
$iscc = $ordner | ForEach-Object { Get-ChildItem "$_\Inno Setup *\ISCC.exe" -ErrorAction SilentlyContinue } |
    Sort-Object FullName -Descending | Select-Object -First 1
if (-not $iscc) { throw "ISCC.exe nicht gefunden - bitte Inno Setup installieren." }
& $iscc.FullName installer\printstat.iss; Pruefen
