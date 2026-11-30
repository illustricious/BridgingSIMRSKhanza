#!/bin/sh
# Install or update the standalone Rust SIMRS bridging service.
# First install: sudo sh pasang-rust.sh /path/to/setting/database.xml
# Update:        sudo sh pasang-rust.sh
set -eu

fail() { echo "GAGAL: $*" >&2; exit 1; }
[ "$(id -u)" -eq 0 ] || fail "jalankan dengan sudo."
[ "$#" -le 1 ] || fail "pemakaian: sudo sh pasang-rust.sh [database.xml]"

SCRIPT_DIR=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
APP_DIR=/opt/simrs-bridging-rust
DATA_DIR=/var/lib/simrs-bridging-rust
CONFIG_DIR=/etc/simrs-bridging-rust
CONFIG_FILE=$CONFIG_DIR/database.xml
UNIT_FILE=/etc/systemd/system/simrs-bridging-rust.service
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
[ -f "$SCRIPT_DIR/simrs-bridging-rust.service" ] || fail "unit systemd tidak ada di $SCRIPT_DIR."
command -v systemctl >/dev/null 2>&1 || fail "systemd tidak ditemukan."
command -v mariadb >/dev/null 2>&1 || fail "klien MariaDB 'mariadb' harus tersedia di PATH."
command -v sudo >/dev/null 2>&1 || fail "sudo harus tersedia untuk menjalankan pemeriksaan sebagai akun service."

XML_SOURCE=
if [ "$#" -eq 1 ]; then
    [ -f "$1" ] || fail "database.xml tidak ditemukan: $1"
    XML_SOURCE=$(readlink -f -- "$1")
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
    fail "pemasangan pertama memerlukan database.xml: sudo sh pasang-rust.sh /path/database.xml"
fi

# Extra settings shared with the service, e.g. SIMRS_DB_TLS.
[ ! -r /etc/default/simrs-bridging-rust ] || . /etc/default/simrs-bridging-rust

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

install -m 644 "$SCRIPT_DIR/simrs-bridging-rust.service" "$UNIT_FILE.new"
mv -f "$UNIT_FILE.new" "$UNIT_FILE"

cat > /usr/local/bin/bridging-rust <<'EOF'
#!/bin/sh
[ ! -r /etc/default/simrs-bridging-rust ] || . /etc/default/simrs-bridging-rust
exec sudo -u bridging env \
  SIMRS_DB_TLS="${SIMRS_DB_TLS:-}" \
  SIMRS_DB_TLS_CA="${SIMRS_DB_TLS_CA:-}" \
  SIMRS_DICOM_SEND_MODE="${SIMRS_DICOM_SEND_MODE:-direct}" \
  SIMRS_KHANZA_XML=/etc/simrs-bridging-rust/database.xml \
  SIMRS_BRIDGING_DATA=/var/lib/simrs-bridging-rust \
  TZ=Asia/Jakarta \
  /opt/simrs-bridging-rust/bridging "$@"
EOF
chmod 755 /usr/local/bin/bridging-rust

systemctl daemon-reload
if systemctl is-active --quiet simrs-bridging-rust; then
    systemctl restart simrs-bridging-rust
    echo "Binary Rust diperbarui; service dimulai ulang. Pantau: sudo journalctl -u simrs-bridging-rust -f"
else
    echo "Rust bridge terpasang dan pemeriksaan database berhasil. Service belum dinyalakan."
    if [ -d /var/lib/simrs-bridging ]; then
        echo "Bridging lama (.NET) ada di komputer ini. Saat cutover terjadwal, jalankan berurutan:"
        echo "  1. sudo systemctl disable --now simrs-bridging"
        echo "  2. sudo bridging-rust pindah-riwayat /var/lib/simrs-bridging"
        echo "  3. sudo bridging-rust modul nyalakan NAMA   (untuk modul selain SATUSEHAT)"
        echo "  4. sudo systemctl enable --now simrs-bridging-rust"
    else
        echo "Atur modul bila perlu, lalu jalankan: sudo systemctl enable --now simrs-bridging-rust"
    fi
fi
echo
/usr/local/bin/bridging-rust modul || echo "Pengaturan modul tidak terbaca."
if [ -n "$XML_SOURCE" ]; then
    echo "database.xml disalin ke $CONFIG_FILE dengan izin terbatas; hapus salinan sumber jika sudah tidak diperlukan."
fi
