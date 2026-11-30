param([string]$Toolchain = '')
$ErrorActionPreference = 'Stop'
$crate = Split-Path -Parent $PSScriptRoot
Push-Location $crate
try {
    $cargoArgs = @()
    if ($Toolchain) { $cargoArgs += "+$Toolchain" }
    & cargo @cargoArgs build --locked --release
    if ($LASTEXITCODE -ne 0) { throw 'Build Windows gagal' }
    $package = Join-Path $crate 'dist/BridgingSIMRSKhanza-windows-x64'
    New-Item -ItemType Directory -Force $package | Out-Null
    Copy-Item target/release/bridging-rust.exe (Join-Path $package 'BridgingSIMRSKhanza.exe')
    Copy-Item README.md,WINDOWS.md,NOTICE.md $package
    New-Item -ItemType Directory -Force (Join-Path $package 'docs') | Out-Null
    Copy-Item docs/AUDIT.md (Join-Path $package 'docs/AUDIT.md')
    Write-Host "Paket: $package"
} finally { Pop-Location }
