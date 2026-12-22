#!/bin/sh
# Read-only diagnostics; does not install packages or stop services.
set -u
PATH="$HOME/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH"
export PATH
missing=0
printf '\n=== Pemeriksaan server Linux ===\n'
printf 'User: %s\n' "$(id -un)"
printf 'Arsitektur: %s\n' "$(uname -m)"
for tool in cargo rustc cc python3 sudo systemctl mariadb runuser tar sha256sum readlink install cp mv sleep date bash tee; do
    if command -v "$tool" >/dev/null 2>&1; then
        printf 'OK     %-12s %s\n' "$tool" "$(command -v "$tool")"
    else
        printf 'HILANG %s\n' "$tool"
        missing=1
    fi
done
if command -v cargo >/dev/null 2>&1; then
    if ! cargo --version; then
        echo 'GAGAL: cargo ditemukan tetapi toolchain belum bisa dijalankan.'
        echo 'Jika memakai rustup: rustup toolchain install stable'
        missing=1
    fi
fi
if command -v rustc >/dev/null 2>&1; then
    if ! rustc --version; then
        echo 'GAGAL: rustc ditemukan tetapi toolchain belum bisa dijalankan.'
        missing=1
    fi
fi
if ! command -v cargo >/dev/null 2>&1 || ! command -v rustc >/dev/null 2>&1; then
    echo 'TINDAKAN: Rust/Cargo perlu dipasang untuk akun SSH ini; binary bridging lama tidak memerlukan compiler untuk berjalan.'
    echo 'Panduan resmi: https://www.rust-lang.org/tools/install'
fi
if ! command -v cc >/dev/null 2>&1; then
    echo 'TINDAKAN Linux Mint/Ubuntu: sudo apt-get update && sudo apt-get install build-essential'
fi
if ! command -v mariadb >/dev/null 2>&1; then
    echo 'TINDAKAN Linux Mint/Ubuntu: sudo apt-get install mariadb-client'
fi
if [ ! -d /run/systemd/system ]; then
    echo 'GAGAL: systemd tidak terdeteksi sebagai service manager aktif.'
    missing=1
fi
if [ "$missing" -ne 0 ]; then
    echo 'PREFLIGHT GAGAL. Belum ada service yang dihentikan atau diganti.'
    exit 1
fi
echo 'PREFLIGHT LULUS. Tool tersedia; kompatibilitas source diperiksa berikutnya lewat cargo test/build.'
