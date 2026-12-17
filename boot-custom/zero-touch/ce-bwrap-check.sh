#!/usr/bin/env bash
# [neon] author: neon — Wave-1 RT-6 bubblewrap (bwrap) availability & userns verification hook
# Checks /usr/bin/bwrap functionality on boot and records honest status to /run/ce-os/bwrap-status.json.
set -euo pipefail

RUN_DIR="${CE_OS_RUN_DIR:-/run/ce-os}"
STATUS_FILE="${RUN_DIR}/bwrap-status.json"
mkdir -p "$RUN_DIR"

BWRAP_PATH="$(command -v bwrap 2>/dev/null || true)"
if [ -z "$BWRAP_PATH" ] && [ -x /usr/bin/bwrap ]; then
  BWRAP_PATH="/usr/bin/bwrap"
fi

AVAILABLE="false"
USERNS_OK="false"
VERSION=""
REASON="bwrap binary not found in rootfs"

if [ -n "$BWRAP_PATH" ] && [ -x "$BWRAP_PATH" ]; then
  VERSION="$("$BWRAP_PATH" --version 2>/dev/null | head -n1 | tr -d '\r"' || true)"
  if "$BWRAP_PATH" --unshare-ipc --unshare-pid --die-with-parent --ro-bind / / -- /bin/true >/dev/null 2>&1; then
    AVAILABLE="true"
    USERNS_OK="true"
    REASON="bwrap namespace isolation verified"
  else
    AVAILABLE="true"
    USERNS_OK="false"
    REASON="bwrap binary present but unprivileged userns probe failed"
  fi
fi

TS="$(date -u +%s)"
TMP="${STATUS_FILE}.tmp"
cat > "$TMP" <<EOF
{
  "schema": "ce.bwrap.status/v1",
  "available": ${AVAILABLE},
  "userns_ok": ${USERNS_OK},
  "path": "${BWRAP_PATH}",
  "version": "${VERSION}",
  "reason": "${REASON}",
  "checked_unix": ${TS},
  "author": "neon"
}
EOF
mv -f "$TMP" "$STATUS_FILE"
printf '[ce-bwrap-check | neon] available=%s userns_ok=%s version="%s" (%s)\n' "$AVAILABLE" "$USERNS_OK" "$VERSION" "$REASON"
