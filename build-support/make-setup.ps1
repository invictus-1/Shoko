# Builds dist\Shoko-Setup.exe.
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
Push-Location $root
try {
    # Otherwise the exes contain the name of whoever built them.
    # The second part builds in Microsoft's C runtime, which a fresh Windows does not have.
    $env:RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~ -Ctarget-feature=+crt-static"
    cargo build --release --locked -p shoko-app
    if ($LASTEXITCODE) { throw 'The app did not build.' }
    $env:SHOKO_PAYLOAD = "$root\target\release\shoko-app.exe"
    cargo build --release --locked -p shoko-setup
    if ($LASTEXITCODE) { throw 'The setup did not build.' }
    foreach ($exe in 'shoko-app', 'shoko-setup') {
        $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes("$root/target/release/$exe.exe"))
        if ($text -match '(?i)vcruntime140|api-ms-win-crt') { throw "$exe needs the Visual C++ runtime." }
        if ($text.Contains($env:USERPROFILE)) { throw "$exe contains $env:USERPROFILE." }
    }
    New-Item -ItemType Directory -Force dist | Out-Null
    Copy-Item target\release\shoko-setup.exe dist\Shoko-Setup.exe
    # The signature names the file it was made for, so that name has the version in it.
    $version = (cargo metadata --no-deps --format-version 1 | ConvertFrom-Json).packages.Where({ $_.name -eq 'shoko-app' }).version
    Copy-Item dist\Shoko-Setup.exe "dist\Shoko-Setup-$version.exe"
    # The old signature doesn't fit any more.
    if (Test-Path dist\Shoko-Setup.exe.sig) { Move-Item dist\Shoko-Setup.exe.sig dist\old.sig -Force }
    "Now sign dist\Shoko-Setup-$version.exe with the suite's key and rename the .sig to Shoko-Setup.exe.sig."
    'Then check it: cargo test --release --locked -p shoko-app own_setup -- --ignored'
    Get-Item dist\Shoko-Setup.exe*
} finally {
    $env:SHOKO_PAYLOAD = $null
    $env:RUSTFLAGS = $null
    Pop-Location
}
