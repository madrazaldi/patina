# tools/package/windows.ps1 <patina.exe> <version> <out dir>: the Windows installer.
# Signs the app and the installer when WINDOWS_CERTIFICATE (a code-signing .pfx in base64) and
# WINDOWS_CERTIFICATE_PASSWORD are in the environment; works without them.
param([string]$Binary, [string]$Version, [string]$Out)
$ErrorActionPreference = "Stop"
$root = Resolve-Path "$PSScriptRoot\..\.."
$Version = $Version.TrimStart("v")
New-Item -ItemType Directory -Force $Out | Out-Null
$work = New-Item -ItemType Directory (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid()))

function Sign($file) {
    if (-not $env:WINDOWS_CERTIFICATE) { return }
    $pfx = Join-Path $work "certificate.pfx"
    [IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:WINDOWS_CERTIFICATE))
    $tool = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\bin\*\x64\signtool.exe" | Sort-Object FullName | Select-Object -Last 1
    & $tool sign /f $pfx /p $env:WINDOWS_CERTIFICATE_PASSWORD /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $file
    if ($LASTEXITCODE) { throw "signing $file failed" }
}

$exe = Join-Path $work "patina.exe"
Copy-Item $Binary $exe
Sign $exe
$icon = Join-Path $work "patina.ico"
magick -background none "$root\assets\icon.svg" -define icon:auto-resize=256,64,48,32,16 $icon
if ($LASTEXITCODE) { throw "drawing the icon failed" }

$iscc = "${env:ProgramFiles(x86)}\Inno Setup 6\iscc.exe"
if (-not (Test-Path $iscc)) { choco install innosetup --yes --no-progress | Out-Null }
& $iscc /Qp "/DVersion=$Version" "/DBinary=$exe" "/DIcon=$icon" "/O$((Resolve-Path $Out).Path)" "$PSScriptRoot\windows.iss"
if ($LASTEXITCODE) { throw "building the installer failed" }
Sign (Join-Path $Out "Patina-$Version-x86_64-setup.exe")
Remove-Item -Recurse $work
Get-ChildItem $Out
