<#
.SYNOPSIS
  Construit Orion-Studio pour Windows x64 et le range dans dist\release\Orion-Studio-<version>-windows-x64.zip,
  le fichier que l'application sait installer elle-même (voir docs/mises-a-jour.md).

.EXAMPLE
  .\packaging\windows\orion.ps1 -Version 0.22.0
#>
param([Parameter(Mandatory)] [ValidatePattern('^\d+\.\d+\.\d+$')] [string] $Version)
$ErrorActionPreference = 'Stop'
$Root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
Set-Location $Root

function Invoke-Native([string] $What, [scriptblock] $Block) {
  Write-Output "==> $What"
  & $Block
  if ($LASTEXITCODE -ne 0) { throw "$What : code $LASTEXITCODE" }
}

# Le numéro n'est écrit dans Cargo.toml que le temps de construire.
$Clean = -not (git status --porcelain -- Cargo.toml Cargo.lock)
try {
  $env:ORION_RELEASE = '1'
  Invoke-Native 'version' { cargo xtask version set $Version }
  Invoke-Native 'construction' { cargo build --release -p orion-studio --features asio }
} finally {
  Remove-Item Env:ORION_RELEASE -ErrorAction SilentlyContinue
  if ($Clean) { git checkout --quiet -- Cargo.toml Cargo.lock }
}

$TargetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { Join-Path $Root 'target' }
$Dist = Join-Path $Root 'dist\release'
$Stage = Join-Path $Root "dist\Orion-Studio-$Version"
Remove-Item -Recurse -Force $Stage -ErrorAction SilentlyContinue
New-Item -ItemType Directory -Force -Path $Dist, $Stage | Out-Null
Copy-Item (Join-Path $TargetDir 'release\orion-studio.exe') (Join-Path $Stage 'Orion-Studio.exe')
foreach ($f in 'LICENSE-MIT', 'LICENSE-APACHE', 'NOTICE', 'ATTRIBUTION.md') { Copy-Item (Join-Path $Root $f) $Stage }

# Les bibliothèques de Visual C++, pour un PC qui ne les a pas.
$Vs = & "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe" -latest -products * -property installationPath
$Crt = Get-ChildItem (Join-Path $Vs 'VC\Redist\MSVC\*\x64\Microsoft.VC*.CRT') -Directory | Sort-Object FullName | Select-Object -Last 1
if (-not $Crt) { throw 'bibliothèques de Visual C++ introuvables' }
foreach ($f in 'vcruntime140.dll', 'vcruntime140_1.dll', 'msvcp140.dll') { Copy-Item (Join-Path $Crt.FullName $f) $Stage }

# Les plug-ins ne sont pas dans le dépôt : ils partent avec la version quand le dossier est là.
$Plugins = Join-Path $Root 'plug-ins'
if (Test-Path $Plugins) { Copy-Item -Recurse $Plugins $Stage }

$Zip = Join-Path $Dist "Orion-Studio-$Version-windows-x64.zip"
Remove-Item -Force $Zip -ErrorAction SilentlyContinue
# Pas Compress-Archive : Windows PowerShell y range les dossiers avec des barres inverses, que l'application refuse.
$Contents = (Get-ChildItem $Stage).Name
Invoke-Native 'zip' { & "$env:SystemRoot\System32\tar.exe" -a -c -f $Zip -C $Stage @Contents }
Get-Item $Zip | Format-Table Name, Length
