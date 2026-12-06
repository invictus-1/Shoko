# Builds dist\Shoko-Setup.exe.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Push-Location $root
try {
    cargo build --release --locked -p shoko-app
    if ($LASTEXITCODE) { throw 'The app did not build.' }
    $env:SHOKO_PAYLOAD = "$root\target\release\shoko-app.exe"
    cargo build --release --locked -p shoko-setup
    if ($LASTEXITCODE) { throw 'The setup did not build.' }
    New-Item -ItemType Directory -Force dist | Out-Null
    Copy-Item target\release\shoko-setup.exe dist\Shoko-Setup.exe
    Get-Item dist\Shoko-Setup.exe
} finally {
    $env:SHOKO_PAYLOAD = $null
    Pop-Location
}
