#!/usr/bin/env bash
# [neon] ce-cell-launch — Unified Instant-Launch CLI for ce-os `.cell/` Laptop Capabilities
# Usage:
#   ce-cell-launch list
#   ce-cell-launch start <cell-name> [args...]
#   ce-cell-launch status <cell-name>
#   ce-cell-launch stop <cell-name>
set -euo pipefail

CELLS_DIR="${CE_CELLS_DIR:-/opt/ce-os/cells}"
if [ ! -d "$CELLS_DIR" ]; then
  SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  if [ -d "${SCRIPT_DIR}/../cells" ]; then
    CELLS_DIR="$(cd "${SCRIPT_DIR}/../cells" && pwd)"
  fi
fi

cmd="${1:-list}"
shift || true

case "$cmd" in
  list)
    python3 - "$CELLS_DIR" <<'PYEOF'
import json, os, sys
from pathlib import Path
root = Path(sys.argv[1])
out = []
if root.is_dir():
    for d in sorted(root.iterdir()):
        dna = d / ".cell" / "dna.json"
        if dna.is_file():
            try:
                j = json.loads(dna.read_text(encoding="utf-8"))
                j["dir"] = str(d)
                out.append(j)
            except Exception:
                pass
print(json.dumps({"ok": True, "cells_dir": str(root), "count": len(out), "cells": out}, indent=2))
PYEOF
    ;;
  start|run)
    name="${1:?missing cell name}"
    shift
    exec "${CELLS_DIR}/${name}/run" "$@"
    ;;
  status)
    name="${1:?missing cell name}"
    shift
    exec "${CELLS_DIR}/${name}/status" "$@"
    ;;
  stop)
    name="${1:?missing cell name}"
    shift
    exec "${CELLS_DIR}/${name}/stop" "$@"
    ;;
  *)
    echo "usage: ce-cell-launch [list | start <cell> | status <cell> | stop <cell>]" >&2
    exit 2
    ;;
esac
