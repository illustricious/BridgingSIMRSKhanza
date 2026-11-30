# Menjalankan semua tes Rust, termasuk yang memerlukan database, pada MariaDB sementara
# berisi skema Khanza dan data buatan. Hanya loopback; tidak menyentuh server asli.
# Server uji tanpa TLS di 127.0.0.2, supaya client memperlakukannya seperti server jauh.
# Perlu MariaDB portabel (-MariaDb = folder bin) dan skema Khanza (-Skema = sik.sql).
param([int]$Port = 33192,
    [string]$MariaDb = "$env:TEMP\simrs-mariadb\mariadb-11.4.8-winx64\bin",
    [string]$Skema = (Join-Path $PSScriptRoot '..\..\..\..\simrs-khanza\sik.sql'),
    [string]$Toolchain = 'stable-x86_64-pc-windows-gnullvm')
$ErrorActionPreference = 'Stop'
$crate = Split-Path -Parent $PSScriptRoot
$schema = (Resolve-Path -LiteralPath $Skema).Path
$work = Join-Path $env:TEMP ('simrs-uji-rust-' + [guid]::NewGuid().ToString('N').Substring(0, 8))
New-Item -ItemType Directory -Force $work | Out-Null
$client = "`"$MariaDb\mariadb.exe`" --no-defaults --skip-ssl --host=127.0.0.2 --port=$Port --user=root"

# Nilai database.xml disandikan seperti Khanza.
function Protect-Value([string]$Value) {
    $aes = [Security.Cryptography.Aes]::Create()
    $aes.Key = [Text.Encoding]::ASCII.GetBytes('Bar12345Bar12345')
    $aes.IV = [Text.Encoding]::ASCII.GetBytes('sayangsamakhanza')
    $bytes = [Text.Encoding]::UTF8.GetBytes($Value)
    [Convert]::ToBase64String($aes.CreateEncryptor().TransformFinalBlock($bytes, 0, $bytes.Length))
}
function Invoke-Db([string]$Sql) {
    $file = Join-Path $work 'q.sql'
    [IO.File]::WriteAllText($file, $Sql, (New-Object Text.UTF8Encoding $false))
    cmd /c "$client < `"$file`""
    if ($LASTEXITCODE -ne 0) { throw 'SQL gagal' }
}

$listener = [Net.Sockets.TcpListener]::new([Net.IPAddress]::Parse('127.0.0.2'), $Port); $listener.Start(); $listener.Stop()
& "$MariaDb\mariadb-install-db.exe" "--datadir=$work\db" | Out-Null
$server = Start-Process "$MariaDb\mariadbd.exe" -ArgumentList "--no-defaults", "--datadir=`"$work\db`"", "--port=$Port", "--bind-address=127.0.0.2", "--skip-ssl", "--console" -PassThru -WindowStyle Hidden -RedirectStandardError "$work\server.log"
$oldPath = $env:PATH
try {
    $ready = $false
    foreach ($i in 1..60) {
        cmd /c "$client -e `"select 1`" >nul 2>&1"
        if ($LASTEXITCODE -eq 0) { $ready = $true; break }
        Start-Sleep -Milliseconds 500
    }
    if (-not $ready) { throw 'server uji tidak hidup' }
    Invoke-Db "CREATE DATABASE sik_uji; CREATE USER 'uji'@'%' IDENTIFIED BY 'uji-lokal'; GRANT ALL ON sik_uji.* TO 'uji'@'%';"
    cmd /c "$client --force sik_uji < `"$schema`" 2>`"$work\impor.log`""
    # Data uji tidak melengkapi seluruh tabel induk.
    Invoke-Db 'SET GLOBAL foreign_key_checks=0;'

    $entries = @{ HOST = '127.0.0.2'; PORT = "$Port"; DATABASE = 'sik_uji'; USER = 'uji'; PAS = 'uji-lokal' }
    $xml = "<properties>" + (($entries.GetEnumerator() | ForEach-Object { "<entry key=`"$($_.Key)`">$(Protect-Value $_.Value)</entry>" }) -join '') + "</properties>"
    [IO.File]::WriteAllText("$work\database.xml", $xml, (New-Object Text.UTF8Encoding $false))
    $env:SIMRS_TEST_XML = "$work\database.xml"
    $env:PATH = "$MariaDb;$env:PATH"
    # Keluaran stderr Cargo bukan galat, juga saat dialihkan ke berkas.
    $ErrorActionPreference = 'Continue'
    cargo "+$Toolchain" test --locked --manifest-path "$crate\Cargo.toml" -- --include-ignored
    $ErrorActionPreference = 'Stop'
    if ($LASTEXITCODE -ne 0) { throw 'tes gagal' }
}
finally {
    $env:PATH = $oldPath
    Remove-Item Env:\SIMRS_TEST_XML -ErrorAction SilentlyContinue
    Stop-Process -Id $server.Id -Force -Confirm:$false -ErrorAction SilentlyContinue
    $server.WaitForExit()
    # Hanya folder sementara yang dibuat skrip ini.
    # Remove-Item PowerShell 5.1 gagal pada nama pendek seperti PCIT~1.
    try { [IO.Directory]::Delete($work, $true) } catch { Write-Warning "Folder sementara tertinggal: $work" }
}
