param()
$ErrorActionPreference = 'Stop'
$crate = Split-Path -Parent $PSScriptRoot
Push-Location $crate
try {
    gh auth status
    if ($LASTEXITCODE -ne 0) { throw 'GitHub CLI belum dapat mengakses akun. Periksa jaringan/login dari terminal biasa.' }
    gh repo create illustricious/BridgingSIMRSKhanza --public --source . --remote origin --push --description 'Rust bridge for SIMRS Khanza: SATUSEHAT, BPJS Antrean/Mobile JKN, Aplicare and Orthanc; Windows executable and Linux systemd.'
    if ($LASTEXITCODE -ne 0) { throw 'Publikasi gagal. Periksa apakah repository sudah dibuat sebelum mencoba ulang.' }
} finally { Pop-Location }
