#!/bin/sh
# Build cached by exact Cargo/source/resource content hash supplied by local packager.
set -eu
umask 077
PATH="$HOME/.cargo/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin:$PATH"
export PATH
ID=${1:?source hash required}
case "$ID" in *[!a-f0-9]*|'') echo 'GAGAL: hash source tidak valid'; exit 1;; esac
[ "${#ID}" = 64 ] || exit 1
python3 tools/validate-deploy.py
CACHE="$HOME/.cache/simrs-bridging-builds/$ID"
if [ -f "$CACHE/ready" ] && [ -f "$CACHE/bridging" ] && (cd "$CACHE" && sha256sum -c binary.sha256 >/dev/null 2>&1); then
    echo 'Memakai hasil build Linux yang sudah lulus tes untuk source identik.'
else
    cargo test --locked
    cargo build --locked --release
    mkdir -p "$CACHE"
    install -m 755 target/release/bridging-rust "$CACHE/bridging"
    (cd "$CACHE" && sha256sum bridging > binary.sha256)
    : > "$CACHE/ready"
fi
install -m 755 "$CACHE/bridging" ./bridging
