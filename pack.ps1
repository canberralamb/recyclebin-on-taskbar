# pack.ps1 - build a portable release and zip it.
#
# ASCII only on purpose: Windows PowerShell 5.1 reads .ps1 as ANSI.
#
# Output:
#   dist\recyclebin-on-taskbar-<version>\recyclebin-on-taskbar.exe
#   dist\recyclebin-on-taskbar-<version>\README.md
#   dist\recyclebin-on-taskbar-<version>-x64.zip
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

$exe = Join-Path $target 'recyclebin-on-taskbar.exe'

foreach ($f in @($exe)) {
    if (-not (Test-Path $f)) { throw "missing build artifact: $f" }
}

$version = (Get-Item $exe).VersionInfo.FileVersion
if (-not $version) {
    # No embedded version resource: read it from the crate manifest instead.
    $cargoToml = Join-Path $root 'app\Cargo.toml'
    $m = Select-String -Path $cargoToml -Pattern '^\s*version\s*=\s*"([^"]+)"' | Select-Object -First 1
    if ($m) { $version = $m.Matches[0].Groups[1].Value }
}
if (-not $version) { $version = '0.1.3' }
$name = "recyclebin-on-taskbar-$version"
$out = Join-Path $root "dist\$name"
if (Test-Path $out) { Remove-Item $out -Recurse -Force }
New-Item -ItemType Directory -Force -Path $out | Out-Null

Copy-Item $exe $out -Force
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
