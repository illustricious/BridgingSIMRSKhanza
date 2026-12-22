#!/bin/sh
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$ROOT"
cargo build --locked --release
PACKAGE="$ROOT/dist/simrs-bridging-linux-x64"
install -d "$PACKAGE"
install -m 755 target/release/bridging-rust "$PACKAGE/bridging"
install -m 644 deploy/pasang-rust.sh deploy/simrs-bridging.service README.md NOTICE.md "$PACKAGE/"
install -m 644 deploy/ganti-service-linux.sh "$PACKAGE/"
install -d "$PACKAGE/docs"
install -m 644 docs/AUDIT.md "$PACKAGE/docs/"
install -m 644 docs/FITUR-2026-12-02.md docs/HANDOVER-2026-12-02.md "$PACKAGE/docs/"
install -m 644 docs/DEPLOY-LINUX-2026-12-03.md docs/PERUBAHAN-2026-12-08.md "$PACKAGE/docs/"
echo "Paket: $PACKAGE"
