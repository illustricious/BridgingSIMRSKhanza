#!/bin/bash
# sudo prompt belongs to the outer SSH terminal, never to a redirected Windows pipe.
set -euo pipefail
umask 077
script=$1
binary=$2
service=$3
log=$4
: > "$log"
chmod 600 "$log"
if [ -n "${SUDO_UID:-}" ] && [ -n "${SUDO_GID:-}" ]; then
    chown "$SUDO_UID:$SUDO_GID" "$log"
fi
sh "$script" "$binary" "$service" 2>&1 | tee "$log"
