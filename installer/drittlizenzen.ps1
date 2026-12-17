<#
.SYNOPSIS
    Sammelt die Lizenztexte aller eingebundenen Bibliotheken in dist/THIRD-PARTY-LICENSES.txt.
.EXAMPLE
    .\installer\drittlizenzen.ps1
.EXAMPLE
    ./installer/drittlizenzen.ps1 x86_64-unknown-linux-gnu
#>
param(
    [string]$Zielplattform = "x86_64-pc-windows-msvc"
)

$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot -Parent

# cargo liefert UTF-8; Windows PowerShell würde sonst mit der OEM-Codepage lesen.
$kodierung = [Console]::OutputEncoding
Push-Location $root
try {
    [Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
    $json = cargo metadata --format-version 1 --locked --filter-platform $Zielplattform
    if ($LASTEXITCODE -ne 0) { throw "cargo metadata: Abbruch mit Fehlercode $LASTEXITCODE" }
}
finally {
    [Console]::OutputEncoding = $kodierung
    Pop-Location
}
$meta = $json | ConvertFrom-Json

# Nur, was im Programm landet: normale Abhängigkeiten, keine Test- oder Build-Hilfen.
$knoten = @{}
foreach ($n in $meta.resolve.nodes) { $knoten[$n.id] = $n }
$benutzt = New-Object 'System.Collections.Generic.HashSet[string]'
$offen = New-Object System.Collections.Stack
$offen.Push($meta.resolve.root)
while ($offen.Count -gt 0) {
    foreach ($dep in $knoten[$offen.Pop()].deps) {
        $normal = $dep.dep_kinds | Where-Object { $null -eq $_.kind }
        if ($normal -and $benutzt.Add($dep.pkg)) { $offen.Push($dep.pkg) }
    }
}

$ausgabe = New-Object System.Text.StringBuilder
[void]$ausgabe.Append("Lizenzen der in PrintStat enthaltenen Bestandteile Dritter`n")

function Add-Abschnitt([string]$Titel, [string]$Text) {
    $linie = "=" * 78
    [void]$ausgabe.Append("`n$linie`n$Titel`n$linie`n$($Text.Trim())`n")
}

# Liest eine Datei als UTF-8 mit einheitlichen Zeilenenden.
function Read-Lizenz([string]$Pfad) {
    ([IO.File]::ReadAllText($Pfad) -replace "`r`n?", "`n").Trim()
}

$pakete = $meta.packages | Where-Object { $benutzt.Contains($_.id) } | Sort-Object name, version
foreach ($p in $pakete) {
    $dateien = Get-ChildItem -LiteralPath (Split-Path $p.manifest_path -Parent) -File |
        Where-Object { $_.Name -match '^(LICENSE|LICENCE|COPYING|NOTICE)' } |
        Sort-Object Name
    $text = @($dateien | ForEach-Object { Read-Lizenz $_.FullName }) -join "`n`n"
    if (-not $text) {
        $autoren = $p.authors -join ", "
        if (-not $autoren) { $autoren = "siehe Projektseite" }
        $seite = if ($p.repository) { $p.repository } else { "-" }
        $text = "Autoren: $autoren`nProjektseite: $seite"
    }
    $lizenz = if ($p.license) { $p.license } else { "siehe Text" }
    Add-Abschnitt "$($p.name) $($p.version) ($lizenz)" $text
}

$dist = Join-Path $root "dist"
New-Item -ItemType Directory -Force $dist | Out-Null
# UTF-8 mit BOM und den Zeilenenden des Systems
[IO.File]::WriteAllText(
    (Join-Path $dist "THIRD-PARTY-LICENSES.txt"),
    $ausgabe.ToString().Replace("`n", [Environment]::NewLine),
    (New-Object System.Text.UTF8Encoding $true))
Write-Host "$($benutzt.Count) Bibliotheken -> dist/THIRD-PARTY-LICENSES.txt"
