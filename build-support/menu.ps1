<#
Puts Shoko, and Saihai's "What's locking this?", in Windows 11's own right-click menu on this PC.

    pwsh build-support/menu.ps1             build and sign the two packages into dist\menu
    pwsh build-support/menu.ps1 -Install    trust them (Windows asks for an administrator) and install them
    pwsh build-support/menu.ps1 -Remove     undo all of it, including the trust

Windows only takes signed packages there. This makes a certificate, signs with it and deletes its private key right
away, so nobody can ever sign anything else with it. Only PCs that were told to trust it accept the packages.
#>
param([switch]$Install, [switch]$Remove)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot
$dist = "$root\dist\menu"
$home_ = "$env:LOCALAPPDATA\Programs\Shoko Menu"
$subject = 'CN=invictus-1 right-click menu'
$apps = @(
    @{ Name = 'Shoko'; Id = '7C1F0F0E-5A39-4F0B-9D57-2F6F7F0A5B01'; Icon = "$root\assets\icon" }
    @{ Name = 'Saihai'; Id = '7C1F0F0E-5A39-4F0B-9D57-2F6F7F0A5B02'; Icon = "$root\..\采配\docs\icon.png" }
)
function Invoke-Admin([string]$script) {
    # Encoded, so nothing in a path can be read as a command.
    $code = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes("`$ErrorActionPreference='Stop'; try { $script; exit 0 } catch { exit 1 }"))
    $shell = "$env:SystemRoot\System32\WindowsPowerShell\v1.0\powershell.exe"
    $run = Start-Process $shell -Verb RunAs -WindowStyle Hidden -Wait -PassThru -ArgumentList '-NoProfile', '-EncodedCommand', $code
    if ($run.ExitCode) { throw 'Windows did not accept the certificate change.' }
}
function Remove-Packages {
    foreach ($app in $apps) { Get-AppxPackage "invictus1.$($app.Name)Menu" | Remove-AppxPackage }
}

if ($Remove) {
    Remove-Packages
    $trusted = Get-ChildItem Cert:\LocalMachine\TrustedPeople | Where-Object Subject -EQ $subject
    if ($trusted) { Invoke-Admin "Get-ChildItem Cert:\LocalMachine\TrustedPeople | Where-Object Subject -EQ '$subject' | Remove-Item" }
    if (Test-Path $home_) { Get-ChildItem $home_ -File | Where-Object Name -Match '^shoko[_-]menu' | Remove-Item -Force -ErrorAction SilentlyContinue }
    'Removed.'
    return
}

if ($Install) {
    $cert = [Security.Cryptography.X509Certificates.X509Certificate2]::new("$dist\menu.cer")
    if ($cert.Subject -ne $subject) { throw 'dist\menu\menu.cer is not the one this script makes.' }
    if (-not (Test-Path "Cert:\LocalMachine\TrustedPeople\$($cert.Thumbprint)")) {
        # The certificate itself is in the command, so no file can be swapped while Windows asks.
        $bytes = [Convert]::ToBase64String($cert.RawData)
        Invoke-Admin ("`$c = New-Object Security.Cryptography.X509Certificates.X509Certificate2 (,[Convert]::FromBase64String('$bytes')); " +
            "`$s = New-Object Security.Cryptography.X509Certificates.X509Store 'TrustedPeople', 'LocalMachine'; `$s.Open('ReadWrite'); `$s.Add(`$c); `$s.Close()")
    }
    Remove-Packages
    New-Item -ItemType Directory -Force $home_ | Out-Null
    Get-ChildItem $home_ -Filter '*.old' | Remove-Item -Force -ErrorAction SilentlyContinue
    foreach ($file in 'shoko_menu.dll', 'shoko-menu-host.exe') {
        # A DLL in use can be renamed but not replaced.
        if (Test-Path "$home_\$file") { Rename-Item "$home_\$file" "$file.$([DateTime]::Now.Ticks).old" }
        Copy-Item "$dist\$file" $home_
    }
    foreach ($app in $apps) { Add-AppxPackage "$dist\$($app.Name)Menu.msix" -ExternalLocation $home_ }
    'Installed. If the menu looks the same, restart Explorer or sign out and in once.'
    return
}

$sdk = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\10.*\x64\makeappx.exe" | Sort-Object { [version]$_.Directory.Parent.Name } | Select-Object -Last 1
if (-not $sdk) { throw 'The Windows SDK is needed for makeappx and signtool.' }
Push-Location $root
try {
    $env:CARGO_ENCODED_RUSTFLAGS = "--remap-path-prefix=$env:USERPROFILE=~", '-Ctarget-feature=+crt-static' -join [char]0x1f
    cargo build --release --locked -p shoko-menu
    if ($LASTEXITCODE) { throw 'The menu did not build.' }
} finally {
    $env:CARGO_ENCODED_RUSTFLAGS = $null
    Pop-Location
}
New-Item -ItemType Directory -Force $dist | Out-Null
Copy-Item "$root\target\release\shoko_menu.dll", "$root\target\release\shoko-menu-host.exe" $dist

foreach ($app in $apps) {
    $name = $app.Name
    $files = "$dist\$name"
    New-Item -ItemType Directory -Force $files | Out-Null
    $big, $small = if (Test-Path $app.Icon -PathType Container) { "$($app.Icon)\256.png", "$($app.Icon)\48.png" } else { $app.Icon, $app.Icon }
    Copy-Item $big "$files\big.png"
    Copy-Item $small "$files\small.png"
    @"
<?xml version="1.0" encoding="utf-8"?>
<Package xmlns="http://schemas.microsoft.com/appx/manifest/foundation/windows10" xmlns:uap="http://schemas.microsoft.com/appx/manifest/uap/windows10" xmlns:uap10="http://schemas.microsoft.com/appx/manifest/uap/windows10/10" xmlns:rescap="http://schemas.microsoft.com/appx/manifest/foundation/windows10/restrictedcapabilities" xmlns:desktop4="http://schemas.microsoft.com/appx/manifest/desktop/windows10/4" xmlns:desktop5="http://schemas.microsoft.com/appx/manifest/desktop/windows10/5" xmlns:com="http://schemas.microsoft.com/appx/manifest/com/windows10" IgnorableNamespaces="uap uap10 rescap desktop4 desktop5 com">
  <Identity Name="invictus1.${name}Menu" ProcessorArchitecture="x64" Publisher="$subject" Version="1.0.0.0" />
  <Properties>
    <DisplayName>$name (right-click menu)</DisplayName>
    <PublisherDisplayName>invictus-1</PublisherDisplayName>
    <Logo>big.png</Logo>
    <uap10:AllowExternalContent>true</uap10:AllowExternalContent>
  </Properties>
  <Resources><Resource Language="en-us" /></Resources>
  <Dependencies><TargetDeviceFamily Name="Windows.Desktop" MinVersion="10.0.22000.0" MaxVersionTested="10.0.26100.0" /></Dependencies>
  <Capabilities><rescap:Capability Name="runFullTrust" /><rescap:Capability Name="unvirtualizedResources" /></Capabilities>
  <Applications>
    <Application Id="Menu" Executable="shoko-menu-host.exe" uap10:TrustLevel="mediumIL" uap10:RuntimeBehavior="win32App">
      <uap:VisualElements AppListEntry="none" DisplayName="$name" Description="$name in the right-click menu" BackgroundColor="transparent" Square150x150Logo="big.png" Square44x44Logo="small.png" />
      <Extensions>
        <desktop4:Extension Category="windows.fileExplorerContextMenus"><desktop4:FileExplorerContextMenus>
          <desktop5:ItemType Type="*"><desktop5:Verb Id="$name" Clsid="$($app.Id)" /></desktop5:ItemType>
          <desktop5:ItemType Type="Directory"><desktop5:Verb Id="$name" Clsid="$($app.Id)" /></desktop5:ItemType>
        </desktop4:FileExplorerContextMenus></desktop4:Extension>
        <com:Extension Category="windows.comServer"><com:ComServer><com:SurrogateServer DisplayName="$name right-click menu">
          <com:Class Id="$($app.Id)" Path="shoko_menu.dll" ThreadingModel="STA" />
        </com:SurrogateServer></com:ComServer></com:Extension>
      </Extensions>
    </Application>
  </Applications>
</Package>
"@ | Set-Content "$files\AppxManifest.xml" -Encoding utf8
    & $sdk pack /o /nv /d $files /p "$dist\${name}Menu.msix" | Out-Null
    if ($LASTEXITCODE) { throw "The package for $name could not be made." }
}

# It can only sign code, and cannot vouch for other certificates.
$cert = New-SelfSignedCertificate -Type Custom -Subject $subject -KeyUsage DigitalSignature -KeyExportPolicy NonExportable -NotAfter (Get-Date).AddYears(10) `
    -CertStoreLocation Cert:\CurrentUser\My -TextExtension '2.5.29.37={text}1.3.6.1.5.5.7.3.3', '2.5.29.19={text}ca=0'
try {
    foreach ($app in $apps) {
        & "$($sdk.DirectoryName)\signtool.exe" sign /q /fd SHA256 /s My /sha1 $cert.Thumbprint "$dist\$($app.Name)Menu.msix"
        if ($LASTEXITCODE) { throw 'Signing failed.' }
    }
    [IO.File]::WriteAllBytes("$dist\menu.cer", $cert.RawData)
} finally {
    Remove-Item "Cert:\CurrentUser\My\$($cert.Thumbprint)" -DeleteKey
    # Windows keeps a copy of the public half here.
    Remove-Item "Cert:\CurrentUser\CA\$($cert.Thumbprint)" -ErrorAction SilentlyContinue
}
Get-ChildItem $dist -File
