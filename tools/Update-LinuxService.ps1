# Kirim SOURCE lokal terbaru, build/test native di server, kemudian ganti service aktif.
# .\tools\Update-LinuxService.ps1 -ServerHost IP_SERVER -UserSsh USER
param(
    [Parameter(Mandatory=$true)]
    [ValidatePattern('^[A-Za-z0-9][A-Za-z0-9.-]*$')]
    [string]$ServerHost,
    [Parameter(Mandatory=$true)]
    [ValidatePattern('^[A-Za-z_][A-Za-z0-9_-]*$')]
    [string]$UserSsh,
    [ValidateRange(1,65535)][int]$Port=22,
    [ValidateSet('simrs-bridging','simrs-bridging-rust')]
    [string]$ServiceName='simrs-bridging',
    [switch]$CheckOnly
)
$ErrorActionPreference='Stop'
foreach($name in 'tar.exe','scp.exe','ssh.exe') {
    if(-not (Get-Command $name -ErrorAction SilentlyContinue)){throw "$name tidak ditemukan; pasang OpenSSH Client/tar Windows."}
}
$crate=Split-Path -Parent $PSScriptRoot
$tag='bridging-upgrade-'+[guid]::NewGuid().ToString('N')
$logDir=Join-Path $crate 'deploy-logs'
New-Item -ItemType Directory -Force $logDir | Out-Null
$log=Join-Path $logDir "$tag.log"
Write-Host "Log otomatis: $log"
function Invoke-Logged([string]$Program,[string[]]$NativeArguments,[string]$Label) {
    $oldPreference=$ErrorActionPreference
    $exitCode=1
    try {
        $ErrorActionPreference='Continue'
        & $Program @NativeArguments 2>&1 | ForEach-Object {
            $line=$_.ToString()
            [IO.File]::AppendAllText($log,$line+[Environment]::NewLine)
            Write-Host $line
        }
        $exitCode=$LASTEXITCODE
    } finally { $ErrorActionPreference=$oldPreference }
    if($exitCode -ne 0) {
        $reasons=@(Get-Content -LiteralPath $log -Tail 100 | Where-Object {$_ -match 'GAGAL|HILANG|Error:|Exception:|Permission denied|SystemExit|error:'} | Select-Object -Last 8)
        throw "$Label gagal (exit $exitCode).`n$($reasons -join "`n")`nOutput lengkap sudah disimpan otomatis: $log"
    }
}
$stage=Join-Path $env:TEMP $tag
New-Item -ItemType Directory -Force $stage | Out-Null
# Allowlist: tanpa .git, database.xml, dist/target, dump SQL atau jurnal runtime.
foreach($folder in 'src','resources','deploy','tools') {
    Copy-Item -LiteralPath (Join-Path $crate $folder) -Destination $stage -Recurse
}
foreach($file in 'Cargo.toml','Cargo.lock','README.md','WINDOWS.md','NOTICE.md') {
    Copy-Item -LiteralPath (Join-Path $crate $file) -Destination $stage
}
New-Item -ItemType Directory -Force (Join-Path $stage 'docs') | Out-Null
foreach($file in 'AUDIT.md','FITUR-2026-12-02.md','HANDOVER-2026-12-02.md','DEPLOY-LINUX-2026-12-03.md','PERUBAHAN-2026-12-08.md') {
    Copy-Item -LiteralPath (Join-Path $crate "docs/$file") -Destination (Join-Path $stage 'docs')
}
$forbidden=@(Get-ChildItem -LiteralPath $stage -Recurse -File | Where-Object {
    $_.Name -eq 'database.xml' -or $_.Name -like 'riwayat-*.jsonl' -or $_.Extension -in '.exe','.dll','.pem','.pfx','.key'
})
# Fixture sintetis yang kebetulan bernama riwayat-* tidak dibundel otomatis; periksa source jika guard menolak.
if($forbidden.Count){throw 'Bundle mengandung XML/jurnal/binary/kunci; periksa source sebelum deploy.'}
$archive=Join-Path $env:TEMP "$tag.tar.gz"
& tar.exe -czf $archive -C $stage .
if($LASTEXITCODE -ne 0){throw 'Pembuatan bundle source gagal.'}
$remote="${UserSsh}@${ServerHost}"
$remoteDir="/tmp/$tag"
$hashLines=@()
foreach($folder in 'src','resources') {
    $base=Join-Path $stage $folder
    foreach($file in (Get-ChildItem -LiteralPath $base -File -Recurse | Sort-Object FullName)) {
        $relative=$file.FullName.Substring($stage.Length).Replace('\','/')
        $hashLines+="$relative $((Get-FileHash -LiteralPath $file.FullName -Algorithm SHA256).Hash)"
    }
}
foreach($name in 'Cargo.toml','Cargo.lock'){$hashLines+="$name $((Get-FileHash -LiteralPath (Join-Path $stage $name) -Algorithm SHA256).Hash)"}
$sha=[Security.Cryptography.SHA256]::Create()
try{$sourceId=([BitConverter]::ToString($sha.ComputeHash([Text.Encoding]::UTF8.GetBytes(($hashLines -join "`n"))))).Replace('-','').ToLowerInvariant()}finally{$sha.Dispose()}
function Invoke-Remote([string]$Command) {
    Invoke-Logged 'ssh.exe' @('-p',"$Port",'--',$remote,"export PATH=`"`$HOME/.cargo/bin:`$PATH`"; $Command") 'Perintah server'
}
Write-Host 'Memeriksa toolchain server; service lama tetap berjalan selama build.'
Invoke-Remote "umask 077; mkdir '$remoteDir'"
& scp.exe -P $Port -- (Join-Path $crate 'deploy/preflight-linux.sh') "${remote}:$remoteDir/preflight-linux.sh"
if($LASTEXITCODE -ne 0){throw 'SCP preflight gagal; service lama belum diganti.'}
# Script file menghindari perubahan quoting $HOME/$PATH oleh OpenSSH Windows.
Invoke-Remote "sh '$remoteDir/preflight-linux.sh'"
if($CheckOnly){Write-Host 'Pemeriksaan selesai; tidak melakukan build atau mengganti service.';return}
Write-Host "Mengirim source terbaru ke $remote"
& scp.exe -P $Port -- $archive "${remote}:$remoteDir/source.tar.gz"
if($LASTEXITCODE -ne 0){throw 'SCP gagal; service lama belum diganti.'}
# Linux build dari bundle ini; tidak memakai release GitHub/binary lama atau executable Windows.
$build="set -eu; cd '$remoteDir'; tar -xzf source.tar.gz; sh deploy/build-linux.sh '$sourceId'"
Invoke-Remote $build
Write-Host 'Build/test Linux selesai. Mengganti service; sudo dapat meminta password di terminal.'
# -t diperlukan untuk prompt sudo. Host key dan password tetap ditangani OpenSSH normal.
# Sudo lewat terminal langsung agar prompt tanpa newline tetap terlihat dan bisa dijawab.
& ssh.exe -tt -p $Port -- $remote "sudo bash '$remoteDir/deploy/run-upgrade-logged.sh' '$remoteDir/deploy/ganti-service-linux.sh' '$remoteDir/bridging' '$ServiceName' '$remoteDir/upgrade.log'"
$installCode=$LASTEXITCODE
try { Invoke-Logged 'ssh.exe' @('-p',"$Port",'--',$remote,"cat '$remoteDir/upgrade.log'") 'Pengambilan log otomatis' }
catch { Write-Warning $_.Exception.Message }
if($installCode -ne 0) {
    $reasons=@(Get-Content -LiteralPath $log -Tail 100 | Where-Object {$_ -match 'GAGAL|Error:|Exception:|Permission denied|SystemExit'} | Select-Object -Last 8)
    throw "Penggantian service gagal (exit $installCode).`n$($reasons -join "`n")`nLog lengkap sudah diambil otomatis: $log"
}
Write-Host 'Selesai. Nama unit aktif dan perintah journalctl yang benar dicetak oleh installer Linux di atas.'
Write-Host "Bundle build tetap ada di $remoteDir; backup path dicetak oleh installer."
