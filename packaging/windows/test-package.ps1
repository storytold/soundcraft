param(
  [string] $PackagingRoot = $PSScriptRoot
)
$ErrorActionPreference = 'Stop'

$signingNames = @(
  'APPLE_CERTIFICATE', 'APPLE_CERTIFICATE_PASSWORD', 'KEYCHAIN_PASSWORD',
  'APPLE_ID', 'APPLE_PASSWORD', 'APPLE_TEAM_ID', 'MACOS_SIGN_IDENTITY', 'MACOS_KEYCHAIN',
  'WINDOWS_CERTIFICATE', 'WINDOWS_CERTIFICATE_PASSWORD', 'AZURE_TENANT_ID', 'AZURE_CLIENT_ID',
  'AZURE_CLIENT_SECRET', 'AZURE_SIGNING_ENDPOINT', 'AZURE_SIGNING_ACCOUNT', 'AZURE_CERT_PROFILE',
  'LINUX_SIGNING_KEY'
)
$fixtureNames = $signingNames + @('DIST', 'CARGO_TARGET_DIR')
function Assert-PackagePolicy([bool] $Value, [string] $Message) { if (-not $Value) { throw $Message } }

$saved = @{}
foreach ($name in $fixtureNames) { $saved[$name] = [Environment]::GetEnvironmentVariable($name) }
$root = Join-Path ([IO.Path]::GetTempPath()) ('soundcraft-package-test-' + [Guid]::NewGuid().ToString('N'))
New-Item -ItemType Directory -Path $root | Out-Null
$global:SoundCraftPackageSigningNames = $signingNames
$global:SoundCraftPackageCargoEnv = $null
function global:cargo {
  $snapshot = @{}
  foreach ($name in $global:SoundCraftPackageSigningNames) {
    $snapshot[$name] = [Environment]::GetEnvironmentVariable($name)
  }
  $global:SoundCraftPackageCargoEnv = $snapshot
  throw 'FIXTURE_COMPILER_BOUNDARY'
}

try {
  foreach ($name in $signingNames) { [Environment]::SetEnvironmentVariable($name, 'generated-fixture-not-a-secret') }
  [Environment]::SetEnvironmentVariable('DIST', (Join-Path $root 'dist'))
  [Environment]::SetEnvironmentVariable('CARGO_TARGET_DIR', (Join-Path $root 'target'))

  $errorText = ''
  try {
    & (Join-Path $PackagingRoot 'package.ps1') -Arch x64 | Out-Null
  } catch {
    $errorText = $_.Exception.Message
  }
  Assert-PackagePolicy ($errorText.Contains('FIXTURE_COMPILER_BOUNDARY')) "expected the fixture compiler boundary; got: $errorText"
  Assert-PackagePolicy ($null -ne $global:SoundCraftPackageCargoEnv) 'the build did not reach the fixture compiler boundary'
  $exposed = @($signingNames | Where-Object { -not [string]::IsNullOrEmpty($global:SoundCraftPackageCargoEnv[$_]) })
  Assert-PackagePolicy ($exposed.Count -eq 0) ('signing names visible to cargo: ' + ($exposed -join ', '))
  $notRestored = @($signingNames | Where-Object { [Environment]::GetEnvironmentVariable($_) -cne 'generated-fixture-not-a-secret' })
  Assert-PackagePolicy ($notRestored.Count -eq 0) ('signing names not restored for the signing step: ' + ($notRestored -join ', '))
  Write-Output 'PASS: stable-cargo-build-inherits-no-signing-material'
} finally {
  Remove-Item Function:\cargo -ErrorAction SilentlyContinue
  foreach ($name in $fixtureNames) { [Environment]::SetEnvironmentVariable($name, $saved[$name]) }
  Remove-Item -LiteralPath $root -Recurse -Force -ErrorAction SilentlyContinue
}
