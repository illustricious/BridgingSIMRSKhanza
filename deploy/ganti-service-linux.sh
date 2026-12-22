#!/bin/sh
# Upgrade service Rust aktif tanpa mengganti XML atau membuang jurnal.
# sudo sh ganti-service-linux.sh /path/bridging [simrs-bridging|simrs-bridging-rust]
set -eu
umask 077
fail() { echo "GAGAL: $*" >&2; exit 1; }
[ "$(id -u)" = 0 ] || fail 'jalankan dengan sudo.'
[ "$#" -ge 1 ] && [ "$#" -le 2 ] || fail 'pakai: sudo sh ganti-service-linux.sh BINARY [SERVICE]'
BINARY=$(readlink -f -- "$1")
SERVICE=${2:-simrs-bridging}
case "$SERVICE" in simrs-bridging|simrs-bridging-rust) ;; *) fail 'nama service tidak didukung.';; esac
PHASE=identifikasi-service
trap 'code=$?; if [ "$code" -ne 0 ]; then echo "GAGAL: tahap=$PHASE exit=$code; service belum diubah." >&2; fi' EXIT
for cmd in python3 systemctl runuser cp install sha256sum; do command -v "$cmd" >/dev/null || fail "$cmd belum tersedia"; done
[ -f "$BINARY" ] || fail 'binary baru tidak ditemukan.'
OTHER=simrs-bridging-rust
[ "$SERVICE" != simrs-bridging-rust ] || OTHER=simrs-bridging
if ! systemctl is-active --quiet "$SERVICE"; then
    if systemctl is-active --quiet "$OTHER"; then
        selected=$OTHER; OTHER=$SERVICE; SERVICE=$selected
        echo "Service aktif terdeteksi: $SERVICE (mengikuti service yang sedang berjalan)."
    else
        fail 'kedua service bridging tidak aktif; tidak ada proses sumber yang bisa diverifikasi.'
    fi
fi
if systemctl is-active --quiet "$OTHER"; then fail "dua service aktif ($OTHER); selesaikan konflik dahulu."; fi
PID=$(systemctl show "$SERVICE" -p MainPID --value)
USER_NAME=$(systemctl show "$SERVICE" -p User --value)
USER_NAME=${USER_NAME:-root}
STATE_DIR=$(systemctl show "$SERVICE" -p StateDirectory --value)
STAMP=$(date +%Y%m%d-%H%M%S)-$$
BACKUP=/var/backups/simrs-bridging/$STAMP
RELEASE=/opt/simrs-bridging-releases/$STAMP
DROP_DIR=/etc/systemd/system/$SERVICE.service.d
DROP=$DROP_DIR/90-bridging-upgrade.conf
WRAPPER=/usr/local/bin/simrs-bridging
[ "$SERVICE" != simrs-bridging-rust ] || WRAPPER=/usr/local/bin/bridging-rust
install -d -m 700 "$BACKUP"
# Hanya konfigurasi bridging yang dipilih; tidak menyalin seluruh environment/credential proses.
PHASE=baca-konfigurasi-proses
python3 - "$PID" "$BACKUP/env.json" "$BINARY" "$STATE_DIR" <<'PY'
import json, os, pathlib, platform, re, shlex, struct, sys
pid, output, binary, state_dir=sys.argv[1:]
raw=pathlib.Path('/proc/'+pid+'/environ').read_bytes().split(b'\0')
values=dict(x.decode().split('=',1) for x in raw if b'=' in x)
keys=['SIMRS_KHANZA_XML','SIMRS_BRIDGING_DATA','SIMRS_DB_TLS','SIMRS_DB_TLS_CA','SIMRS_DICOM_SEND_MODE','NO_COLOR']
env={k:values[k] for k in keys if k in values}
if not env.get('SIMRS_BRIDGING_DATA'):
    states=shlex.split(state_dir)
    if len(states)==1 and re.fullmatch(r'[A-Za-z0-9_.-]+',states[0]):
        env['SIMRS_BRIDGING_DATA']='/var/lib/'+states[0]
args=[a.decode() for a in pathlib.Path('/proc/'+pid+'/cmdline').read_bytes().split(b'\0') if a]
flags=args[1:]
if not flags or flags.pop(0)!='jalan':
    raise SystemExit('GAGAL: proses target bukan service Rust jalan; tidak mengubah runtime lain secara otomatis.')
run_args=['jalan']
while flags:
    option=flags.pop(0)
    if option=='--config' and flags:
        env['SIMRS_KHANZA_XML']=flags.pop(0)
    elif option.startswith('--config='):
        env['SIMRS_KHANZA_XML']=option.split('=',1)[1]
    elif option=='--modul' and flags:
        module=flags.pop(0)
        if module!='semua' and (not module or any(m not in ('satusehat','antrean','aplicare') for m in module.split(','))):
            raise SystemExit('GAGAL: opsi modul service tidak dikenal.')
        run_args+=['--modul',module]
    else:
        raise SystemExit('GAGAL: opsi service tidak didukung: '+option)
if env.get('SIMRS_KHANZA_XML') and not pathlib.Path(env['SIMRS_KHANZA_XML']).is_absolute():
    env['SIMRS_KHANZA_XML']=str((pathlib.Path('/proc/'+pid+'/cwd').resolve()/env['SIMRS_KHANZA_XML']).resolve())
for k in ('SIMRS_KHANZA_XML','SIMRS_BRIDGING_DATA'):
    p=pathlib.Path(env.get(k,''))
    if not env.get(k) or not p.is_absolute() or not p.exists():
        raise SystemExit(k+' pada service tidak berisi path absolut yang ada; upgrade dibatalkan, tidak menebak folder.')
if not pathlib.Path(env['SIMRS_KHANZA_XML']).is_file() or not pathlib.Path(env['SIMRS_BRIDGING_DATA']).is_dir():
    raise SystemExit('Jenis path XML/data tidak sesuai.')
header=pathlib.Path(binary).read_bytes()[:20]
machines={'x86_64':62,'aarch64':183}
if len(header)<20 or header[:4]!=b'\x7fELF' or header[4]!=2 or header[5]!=1 or struct.unpack('<H',header[18:20])[0]!=machines.get(platform.machine()):
    raise SystemExit('Binary bukan ELF Linux 64-bit yang sesuai arsitektur server.')
pathlib.Path(output).write_text(json.dumps(env))
pathlib.Path(output).with_name('run-args.json').write_text(json.dumps(run_args))
PY
CONFIG=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["SIMRS_KHANZA_XML"])' "$BACKUP/env.json")
DATA=$(python3 -c 'import json,sys;print(json.load(open(sys.argv[1]))["SIMRS_BRIDGING_DATA"])' "$BACKUP/env.json")
# Server masih hidup selama pemeriksaan ini. Tidak menjalankan jalan/sekali/mapping --simpan.
PHASE=validasi-binary-dan-database
install -d -m 755 "$RELEASE"
install -m 755 "$BINARY" "$RELEASE/bridging"
python3 - "$BACKUP/env.json" "$USER_NAME" "$RELEASE/bridging" <<'PY'
import json, os, subprocess, sys
env=json.load(open(sys.argv[1])); env.update(PATH='/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin',TZ='Asia/Jakarta')
base=['runuser','-u',sys.argv[2],'--','env']+[k+'='+v for k,v in env.items()]+[sys.argv[3]]
help_text=subprocess.check_output(base+['--help'],text=True,timeout=30)
if 'selesai backlog' not in help_text or 'mapping-poli' not in help_text:
    raise SystemExit('Binary tidak memuat fitur baru; upgrade dibatalkan.')
for args in (['config','cek'],['cek'],['modul']):
    subprocess.run(base+args,check=True,timeout=60)
PY
PHASE=persiapan-backup
cp -a -- "$CONFIG" "$BACKUP/database.xml"
systemctl cat "$SERVICE" > "$BACKUP/unit-before.txt"
if [ -f "$DROP" ]; then cp -a -- "$DROP" "$BACKUP/dropin-before.conf"; fi
if [ -e "$WRAPPER" ]; then cp -a -- "$WRAPPER" "$BACKUP/wrapper-before"; fi
cat > "$BACKUP/rollback.sh" <<EOF
#!/bin/sh
set -eu
systemctl stop '$SERVICE'
if [ -f '$BACKUP/dropin-before.conf' ]; then
    cp -a -- '$BACKUP/dropin-before.conf' '$DROP.restore'
    mv -Tf -- '$DROP.restore' '$DROP'
else
    rm -f -- '$DROP'
fi
if [ -e '$BACKUP/wrapper-before' ]; then
    cp -a -- '$BACKUP/wrapper-before' '$WRAPPER.restore'
    mv -Tf -- '$WRAPPER.restore' '$WRAPPER'
else
    rm -f -- '$WRAPPER'
fi
systemctl daemon-reload
systemctl start '$SERVICE'
systemctl is-active --quiet '$SERVICE'
echo 'Service lama diaktifkan. Jurnal saat ini dipertahankan; backup tidak ditimpa ke data aktif.'
EOF
chmod 700 "$BACKUP/rollback.sh"
CHANGED=0
STOPPED=0
cleanup() {
    result=$?
    trap - EXIT HUP INT TERM
    if [ "$result" -ne 0 ]; then
        echo "GAGAL: tahap=$PHASE exit=$result; backup=$BACKUP" >&2
        if [ "$CHANGED" = 1 ]; then
            echo 'Upgrade gagal, menjalankan rollback...' >&2
            sh "$BACKUP/rollback.sh" || echo "ROLLBACK GAGAL: periksa sudo journalctl -u $SERVICE dan $BACKUP" >&2
        elif [ "$STOPPED" = 1 ]; then
            systemctl start "$SERVICE" || echo 'Service lama gagal dinyalakan ulang.' >&2
        fi
    fi
    exit "$result"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
trap 'exit 129' HUP
# Setelah stop, tidak boleh ada writer service ini sebelum snapshot jurnal.
[ "$(systemctl show "$SERVICE" -p MainPID --value)" = "$PID" ] || fail 'proses service berubah selama preflight; ulangi dengan state terbaru.'
STOPPED=1
PHASE=hentikan-service-lama
systemctl stop "$SERVICE"
[ "$(systemctl show "$SERVICE" -p MainPID --value)" = 0 ] || fail 'service belum berhenti.'
[ "$(systemctl show "$SERVICE" -p Result --value)" != timeout ] || fail 'service lama timeout saat berhenti; periksa kiriman tidak pasti dahulu.'
PHASE=backup-jurnal
cp -a -- "$DATA" "$BACKUP/data-before"
install -d -m 755 "$DROP_DIR"
# Drop-in mengganti ExecStart saja; User, sandbox, EnvironmentFile dan StateDirectory lama tetap berlaku.
# XML dan data ditetapkan sama dengan proses lama sehingga default binary baru tidak mengganti lokasi.
python3 - "$BACKUP/env.json" "$RELEASE/bridging" "$BACKUP/new-dropin.conf" "$BACKUP/new-wrapper" "$USER_NAME" <<'PY'
import json, pathlib, shlex, sys
env=json.load(open(sys.argv[1])); exe=sys.argv[2]
# Escape persen agar systemd tidak menganggapnya sebagai specifier.
q=lambda s:json.dumps(s,ensure_ascii=False).replace('%','%%')
run_args=json.loads(pathlib.Path(sys.argv[1]).with_name('run-args.json').read_text())
lines=['[Service]','ExecStart=','ExecStart='+' '.join(q(a) for a in [exe]+run_args),'KillMode=mixed','TimeoutStopSec=900']
for k in ('SIMRS_KHANZA_XML','SIMRS_BRIDGING_DATA'):
    lines.append('Environment='+q(k+'='+env[k]))
pathlib.Path(sys.argv[3]).write_text('\n'.join(lines)+'\n')
args=['runuser','-u',sys.argv[5],'--','env','TZ=Asia/Jakarta']+[k+'='+v for k,v in env.items()]+[exe]
pathlib.Path(sys.argv[4]).write_text('#!/bin/sh\nexec '+shlex.join(args)+' "$@"\n')
PY
CHANGED=1
PHASE=pasang-dropin
install -m 644 "$BACKUP/new-dropin.conf" "$DROP.new"
mv -f -- "$DROP.new" "$DROP"
install -m 755 "$BACKUP/new-wrapper" "$WRAPPER.new"
mv -f -- "$WRAPPER.new" "$WRAPPER"
systemctl daemon-reload
PHASE=jalankan-service-baru
systemctl start "$SERVICE"
sleep 10
systemctl is-active --quiet "$SERVICE" || fail 'service baru tidak aktif.'
NEW_PID=$(systemctl show "$SERVICE" -p MainPID --value)
[ "$(readlink -f "/proc/$NEW_PID/exe")" = "$RELEASE/bridging" ] || fail 'proses aktif bukan binary baru.'
sha256sum "$RELEASE/bridging"
systemctl --no-pager --full --lines=0 status "$SERVICE"
CHANGED=0
STOPPED=0
echo "BERHASIL: $SERVICE memakai $RELEASE/bridging"
echo "Folder data tetap: $DATA"
echo "Backup dan rollback: $BACKUP"
echo "Rollback manual: sudo sh $BACKUP/rollback.sh"
echo "Pantau: sudo journalctl -u $SERVICE -f -o cat"
echo 'Aktifnya service bukan bukti semua payload diterima SATUSEHAT; periksa log pengiriman.'
