#!/bin/sh
# Install or update the standalone Rust SIMRS bridging service.
# First install: sudo sh pasang-rust.sh /path/to/setting/database.xml
# Update:        sudo sh pasang-rust.sh
# Service langsung di-enable dan dinyalakan (ikut nyala saat server boot).
# Pasang tanpa menyalakan: sudo SIMRS_PASANG_SAJA=1 sh pasang-rust.sh ...
set -eu

fail() { echo "GAGAL: $*" >&2; exit 1; }
[ "$(id -u)" -eq 0 ] || fail "jalankan dengan sudo."
[ "$#" -le 1 ] || fail "pemakaian: sudo sh pasang-rust.sh [database.xml]"

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
APP_DIR=/opt/simrs-bridging
DATA_DIR=/var/lib/simrs-bridging-baru
CONFIG_DIR=/etc/simrs-bridging
CONFIG_FILE=$CONFIG_DIR/database.xml
UNIT_FILE=/etc/systemd/system/simrs-bridging.service
STAGED_CONFIG=
CANDIDATE_CONFIG=

cleanup() {
    [ -z "$STAGED_CONFIG" ] || rm -f -- "$STAGED_CONFIG"
}
trap cleanup EXIT
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

[ -f "$SCRIPT_DIR/bridging" ] || fail "binary Rust 'bridging' tidak ada di $SCRIPT_DIR."
[ -f "$SCRIPT_DIR/simrs-bridging.service" ] || fail "unit systemd tidak ada di $SCRIPT_DIR."
command -v systemctl >/dev/null 2>&1 || fail "systemd tidak ditemukan."
command -v mariadb >/dev/null 2>&1 || fail "klien MariaDB 'mariadb' harus tersedia di PATH."
command -v sudo >/dev/null 2>&1 || fail "sudo harus tersedia untuk menjalankan pemeriksaan sebagai akun service."

if systemctl is-active --quiet simrs-bridging-rust; then
    fail "hentikan simrs-bridging-rust sebelum memasang service baru."
fi
if systemctl is-active --quiet simrs-bridging &&
   ! systemctl show simrs-bridging -p ExecStart --value | grep -Fq '/opt/simrs-bridging/bridging'; then
    fail "service simrs-bridging lama masih aktif; hentikan sebelum memasang service baru."
fi

XML_SOURCE=
if [ "$#" -eq 1 ]; then
    [ -f "$1" ] || fail "database.xml tidak ditemukan: $1"
    XML_SOURCE=$(readlink -f -- "$1")
elif [ ! -f "$CONFIG_FILE" ] && [ -f "$SCRIPT_DIR/database.xml" ]; then
    XML_SOURCE=$(readlink -f -- "$SCRIPT_DIR/database.xml")
fi

getent group bridging >/dev/null 2>&1 || groupadd --system bridging
if ! id bridging >/dev/null 2>&1; then
    useradd --system --gid bridging --home-dir "$DATA_DIR" --no-create-home --shell /usr/sbin/nologin bridging
fi
id -nG bridging | tr ' ' '\n' | grep -qx bridging || usermod -a -G bridging bridging

install -d -m 755 "$APP_DIR"
install -d -m 700 -o bridging -g bridging "$DATA_DIR"
install -d -m 750 -o root -g bridging "$CONFIG_DIR"

if [ -n "$XML_SOURCE" ]; then
    STAGED_CONFIG=$CONFIG_DIR/database.xml.new.$$
    install -m 640 -o root -g bridging "$XML_SOURCE" "$STAGED_CONFIG"
    CANDIDATE_CONFIG=$STAGED_CONFIG
elif [ -f "$CONFIG_FILE" ]; then
    CANDIDATE_CONFIG=$CONFIG_FILE
else
    fail "letakkan database.xml di folder skrip atau berikan path: sudo sh pasang-rust.sh /path/database.xml"
fi

# Pengaturan tambahan service. Dibuat sekali dengan bawaan aman; tidak ditimpa saat update.
if [ ! -e /etc/default/simrs-bridging ]; then
    cat > /etc/default/simrs-bridging <<'EOF'
# Pengaturan SIMRS bridging (dibaca systemd dan perintah simrs-bridging).
# Lihat docs/PERUBAHAN-2026-12-08.md untuk daftar lengkap.
# Satu proses mariadb per query (sesi tetap masih uji coba).
SIMRS_DB_SESI=0
# Batas bawah tanggal sapuan semua riwayat, mis. 2025-01-01. Kosong = semua.
#SIMRS_SAPUAN_MULAI=
EOF
    chmod 644 /etc/default/simrs-bridging
fi
# Extra settings shared with the service, e.g. SIMRS_DB_TLS.
[ ! -r /etc/default/simrs-bridging ] || . /etc/default/simrs-bridging

# Validate the candidate XML and database connection before replacing a working config or restarting.
check() {
    sudo -u bridging env SIMRS_BRIDGING_DATA="$DATA_DIR" \
        SIMRS_DB_TLS="${SIMRS_DB_TLS:-}" SIMRS_DB_TLS_CA="${SIMRS_DB_TLS_CA:-}" \
        "$SCRIPT_DIR/bridging" --config "$CANDIDATE_CONFIG" "$@"
}
check config cek || fail "database.xml tidak valid. Konfigurasi lama tetap dipakai."
check cek || fail "koneksi database gagal. Konfigurasi lama tetap dipakai."

if [ -n "$XML_SOURCE" ]; then
    mv -f "$STAGED_CONFIG" "$CONFIG_FILE"
    STAGED_CONFIG=
    chown root:bridging "$CONFIG_FILE"
    chmod 640 "$CONFIG_FILE"
fi

# Install the executable atomically so a running service never sees a partial copy.
install -m 755 "$SCRIPT_DIR/bridging" "$APP_DIR/bridging.new"
mv -f "$APP_DIR/bridging.new" "$APP_DIR/bridging"

install -m 644 "$SCRIPT_DIR/simrs-bridging.service" "$UNIT_FILE.new"
mv -f "$UNIT_FILE.new" "$UNIT_FILE"

cat > /usr/local/bin/simrs-bridging <<'EOF'
#!/bin/sh
[ ! -r /etc/default/simrs-bridging ] || . /etc/default/simrs-bridging
exec sudo -u bridging env \
  SIMRS_DB_TLS="${SIMRS_DB_TLS:-}" \
  SIMRS_DB_TLS_CA="${SIMRS_DB_TLS_CA:-}" \
  SIMRS_DICOM_SEND_MODE="${SIMRS_DICOM_SEND_MODE:-direct}" \
  SIMRS_KHANZA_XML=/etc/simrs-bridging/database.xml \
  SIMRS_BRIDGING_DATA=/var/lib/simrs-bridging-baru \
  TZ=Asia/Jakarta \
  /opt/simrs-bridging/bridging "$@"
EOF
chmod 755 /usr/local/bin/simrs-bridging

systemctl daemon-reload
if [ "${SIMRS_PASANG_SAJA:-0}" = 1 ]; then
    echo "Rust bridge terpasang dan pemeriksaan database berhasil. Service belum dinyalakan (SIMRS_PASANG_SAJA=1)."
    echo "Nyalakan: sudo systemctl enable --now simrs-bridging"
else
    systemctl enable simrs-bridging >/dev/null
    if systemctl is-active --quiet simrs-bridging; then
        systemctl restart simrs-bridging
        echo "Binary Rust diperbarui; service dimulai ulang."
    else
        systemctl start simrs-bridging
        echo "Rust bridge terpasang, di-enable, dan dinyalakan."
    fi
    sleep 5
    if ! systemctl is-active --quiet simrs-bridging; then
        journalctl -u simrs-bridging -n 30 --no-pager -o cat >&2 || true
        fail "service tidak aktif setelah dinyalakan; lihat log di atas."
    fi
    echo "Service aktif dan ikut nyala saat boot. Pantau: sudo journalctl -u simrs-bridging -f -o cat"
fi
echo
/usr/local/bin/simrs-bridging modul || echo "Pengaturan modul tidak terbaca."
if [ -n "$XML_SOURCE" ]; then
    echo "database.xml disalin ke $CONFIG_FILE dengan izin terbatas; hapus salinan sumber jika sudah tidak diperlukan."
fi
