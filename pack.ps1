# pack.ps1 - build a portable release and zip it.
#
# ASCII only on purpose: Windows PowerShell 5.1 reads .ps1 as ANSI.
#
# Output:
#   dist\better-taskbar-<version>\better-taskbar.exe
#   dist\better-taskbar-<version>\tbhook.dll
#   dist\better-taskbar-<version>\README.md
#   dist\better-taskbar-<version>-x64.zip
param(
    [switch]$SkipBuild
)

$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$target = 'C:\bt-target\release'

if (-not $SkipBuild) {
    & (Join-Path $root 'build.ps1') build --release
    if ($LASTEXITCODE -ne 0) { throw "cargo build --release failed ($LASTEXITCODE)" }
}

$exe = Join-Path $target 'better-taskbar.exe'
$dll = Join-Path $target 'tbhook.dll'
foreach ($f in @($exe, $dll)) {
    if (-not (Test-Path $f)) { throw "missing build artifact: $f" }
}

$version = (Get-Item $exe).VersionInfo.FileVersion
if (-not $version) { $version = '0.1.0' }
$name = "better-taskbar-$version"
$out = Join-Path $root "dist\$name"
New-Item -ItemType Directory -Force -Path $out | Out-Null

Copy-Item $exe $out -Force
Copy-Item $dll $out -Force
$readme = Join-Path $root 'README.md'
if (Test-Path $readme) { Copy-Item $readme $out -Force }
$docs = Join-Path $root 'docs'
if (Test-Path $docs) { Copy-Item $docs (Join-Path $out 'docs') -Recurse -Force }

$zip = Join-Path $root "dist\$name-x64.zip"
if (Test-Path $zip) { Remove-Item $zip -Force }
Compress-Archive -Path (Join-Path $out '*') -DestinationPath $zip -CompressionLevel Optimal

Write-Host ""
Write-Host "portable build ready:" -ForegroundColor Green
Write-Host "  folder: $out"
Write-Host ("  zip   : $zip ({0:N1} MB)" -f ((Get-Item $zip).Length / 1MB))
