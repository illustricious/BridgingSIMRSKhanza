#!/bin/sh
set -eu
ROOT=$(CDPATH= cd -- "$(dirname -- "$0")/.." && pwd -P)
cd "$ROOT"
cargo build --locked --release
PACKAGE="$ROOT/dist/bridging-rust-linux-x64"
install -d "$PACKAGE"
install -m 755 target/release/bridging-rust "$PACKAGE/bridging"
install -m 644 deploy/pasang-rust.sh deploy/simrs-bridging-rust.service README.md NOTICE.md "$PACKAGE/"
install -d "$PACKAGE/docs"
install -m 644 docs/AUDIT.md "$PACKAGE/docs/"
echo "Paket: $PACKAGE"
