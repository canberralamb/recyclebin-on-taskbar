# build.ps1 - local build wrapper (ASCII only on purpose: Windows PowerShell 5.1
# reads .ps1 files as ANSI, so non-ASCII comments would be mojibaked).
#
# Why this wrapper exists:
#   1. rustc on x86_64-pc-windows-gnu needs dlltool.exe AND as.exe on PATH to generate
#      the import libraries used by the windows crate (raw-dylib). rustup's self-contained
#      folder ships dlltool but no as.exe.
#   2. This repo lives under a path containing Chinese characters; mingw's ld cannot handle
#      non-UTF-8 paths, so the target dir must be an ASCII path (see .cargo/config.toml).
#
# Usage:
#   .\build.ps1                      # cargo build
#   .\build.ps1 build --release      # cargo build --release
#   .\build.ps1 run -p recyclebin-on-taskbar
param()

$ErrorActionPreference = 'Stop'

$mingw = 'C:\Users\ASUS\AppData\Local\Microsoft\WinGet\Packages\BrechtSanders.WinLibs.POSIX.UCRT_Microsoft.Winget.Source_8wekyb3d8bbwe\mingw64\bin'
if (-not (Test-Path (Join-Path $mingw 'dlltool.exe'))) {
    Write-Warning "WinLibs mingw64 not found at $mingw - run: winget install BrechtSanders.WinLibs.POSIX.UCRT"
}

$env:Path = "$mingw;$env:USERPROFILE\.cargo\bin;$env:Path"
$env:CARGO_TARGET_DIR = 'C:\bt-target'

[string[]]$cargoArgs = @(if ($args.Count -gt 0) { $args } else { @('build') })

Write-Host ("cargo " + ($cargoArgs -join ' ')) -ForegroundColor Cyan
Push-Location $PSScriptRoot
try {
    & cargo @cargoArgs
    exit $LASTEXITCODE
}
finally {
    Pop-Location
}