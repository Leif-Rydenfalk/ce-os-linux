#!/usr/bin/env bash
# [neon] ce-kindly-tmux — Unrestricted opencode + Local Qwen4-35B + OpenRouter Bridge + tmux + ai.agents Harness
# Launches an unrestricted opencode session inside tmux, connected to `ce-openrouter-bridge`
# (local Qwen4-35B first -> OpenRouter qwen/qwen4-35b-a3b fallback, API key kept strictly in bridge).
#
# Usage:
#   ce-kindly-tmux start [session-name] [--cwd <dir>] [--bridge-port 18435] [--prompt "<text>"]
#   ce-kindly-tmux status [session-name]
#   ce-kindly-tmux logs [session-name] [lines]
#   ce-kindly-tmux stop [session-name]
set -euo pipefail

CMD="${1:-status}"
shift || true

SESSION="kindly-opencode"
if [ $# -gt 0 ] && [[ "$1" != --* ]]; then
  SESSION="$1"
  shift
fi

WORK_DIR="${PWD}"
BRIDGE_PORT="${CE_BRIDGE_PORT:-18435}"
PROMPT=""
LOG_LINES="80"

while [ $# -gt 0 ]; do
  case "$1" in
    --cwd) WORK_DIR="${2:?missing cwd}"; shift 2 ;;
    --bridge-port) BRIDGE_PORT="${2:?missing port}"; shift 2 ;;
    --prompt) PROMPT="${2:-}"; shift 2 ;;
    [0-9]*) LOG_LINES="$1"; shift ;;
    *) shift ;;
  esac
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BRIDGE_BIN="${CE_OPENROUTER_BRIDGE_BIN:-$(command -v ce-openrouter-bridge || echo /usr/local/bin/ce-openrouter-bridge)}"
OPENCODE_BIN="${OPENCODE_BIN:-$(command -v opencode || echo "$HOME/.local/bin/opencode")}"
STATE_DIR="${CE_KINDLY_STATE_DIR:-/dev/shm/ce-kindly-tmux}"
mkdir -p "$STATE_DIR"

ensure_bridge() {
  if curl -fsS "http://127.0.0.1:${BRIDGE_PORT}/health" >/dev/null 2>&1; then
    return 0
  fi
  if [ ! -x "$BRIDGE_BIN" ]; then
    echo "[ce-kindly-tmux] ERROR: ce-openrouter-bridge not found at $BRIDGE_BIN" >&2
    return 1
  fi
  nohup "$BRIDGE_BIN" serve --bind "127.0.0.1:${BRIDGE_PORT}" >"${STATE_DIR}/bridge-${BRIDGE_PORT}.log" 2>&1 &
  echo $! > "${STATE_DIR}/bridge-${BRIDGE_PORT}.pid"
  for _ in $(seq 1 30); do
    if curl -fsS "http://127.0.0.1:${BRIDGE_PORT}/health" >/dev/null 2>&1; then
      return 0
    fi
    sleep 0.2
  done
  echo "[ce-kindly-tmux] ERROR: ce-openrouter-bridge failed to become healthy on :${BRIDGE_PORT}" >&2
  return 1
}

write_unrestricted_opencode_cfg() {
  local cfg_path="$1"
  cat > "$cfg_path" <<EOF
{
  "\$schema": "https://opencode.ai/config.json",
  "permission": "allow",
  "model": "ce-qwen4/qwen4-35b-a3b",
  "provider": {
    "ce-qwen4": {
      "npm": "@ai-sdk/openai-compatible",
      "name": "ce-os Qwen4-35B Local + OpenRouter Bridge",
      "options": {
        "baseURL": "http://127.0.0.1:${BRIDGE_PORT}/v1",
        "apiKey": "ce-local-bridge-no-secret"
      },
      "models": {
        "qwen4-35b-a3b": {
          "name": "Qwen4 35B A3B (Local -> OpenRouter Bridge)",
          "tool_call": true,
          "limit": {
            "context": 131072,
            "output": 16384
          }
        }
      }
    }
  }
}
EOF
}

case "$CMD" in
  start)
    ensure_bridge
    CFG_FILE="${STATE_DIR}/opencode-${SESSION}.json"
    write_unrestricted_opencode_cfg "$CFG_FILE"
    LOG_FILE="${STATE_DIR}/${SESSION}.log"

    # Register metadata for ai.agents / Kindly discovery
    cat > "${STATE_DIR}/${SESSION}.agent.json" <<EOF
{
  "session": "${SESSION}",
  "harness": "opencode-unrestricted-tmux",
  "identity": "Kindly (AI / Foreman — never Leif)",
  "model": "ce-qwen4/qwen4-35b-a3b",
  "bridge_uri": "ce://llm/openrouter-bridge",
  "cwd": "${WORK_DIR}",
  "log_file": "${LOG_FILE}",
  "started_unix": $(date -u +%s)
}
EOF

    tmux kill-session -t "$SESSION" 2>/dev/null || true
    if [ -n "$PROMPT" ]; then
      PROMPT_FILE="${STATE_DIR}/${SESSION}.prompt.txt"
      printf '%s' "$PROMPT" > "$PROMPT_FILE"
      tmux new-session -d -s "$SESSION" -c "$WORK_DIR" \
        "bash -c 'set -o pipefail; OPENCODE_CONFIG=\"${CFG_FILE}\" \"${OPENCODE_BIN}\" run --model ce-qwen4/qwen4-35b-a3b \"\$(cat \"${PROMPT_FILE}\")\" 2>&1 | tee \"${LOG_FILE}\"; rc=\${PIPESTATUS[0]}; echo __CE_OPENCODE_DONE__=\${rc} >> \"${LOG_FILE}\"'"
    else
      tmux new-session -d -s "$SESSION" -c "$WORK_DIR" \
        "OPENCODE_CONFIG='${CFG_FILE}' '${OPENCODE_BIN}' --model ce-qwen4/qwen4-35b-a3b"
    fi
    echo "[ce-kindly-tmux] started tmux session '${SESSION}' (unrestricted opencode -> ce://llm/openrouter-bridge :${BRIDGE_PORT}, log=${LOG_FILE})"
    ;;
  status)
    tmux has-session -t "$SESSION" 2>/dev/null && echo "running: ${SESSION}" || echo "stopped: ${SESSION}"
    [ -f "${STATE_DIR}/${SESSION}.agent.json" ] && cat "${STATE_DIR}/${SESSION}.agent.json"
    ;;
  logs)
    LINES="${LOG_LINES:-80}"
    if tmux has-session -t "$SESSION" 2>/dev/null; then
      tmux capture-pane -t "$SESSION" -p -S "-${LINES}"
    elif [ -f "${STATE_DIR}/${SESSION}.log" ]; then
      tail -n "$LINES" "${STATE_DIR}/${SESSION}.log"
    else
      echo "[ce-kindly-tmux] no logs for ${SESSION}" >&2
      exit 1
    fi
    ;;
  stop)
    tmux kill-session -t "$SESSION" 2>/dev/null || true
    echo "[ce-kindly-tmux] stopped ${SESSION}"
    ;;
  *)
    echo "Usage: ce-kindly-tmux [start|status|logs|stop] [session]" >&2
    exit 2
    ;;
esac
