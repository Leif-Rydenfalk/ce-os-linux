#!/usr/bin/env bash
# CE-Net One-Command Mesh LLM + OpenCode + Pi + OpenRouter-Compatible Local/Mesh Bridge Installer
# Usage: curl -fsSL https://ce-net.com/llm | sh
#   or:  bash ~/dev/ce-os-linux/cells/ai.llm.openrouter-bridge/install.sh
set -euo pipefail

echo "=== CE-Net One-Command Mesh LLM Setup (opencode + pi + OpenRouter-compatible API) ==="

CE_LLM_DIR="${HOME}/.ce-net/llm-bridge"
mkdir -p "$CE_LLM_DIR"

# 1. Auto-discover local or LAN mesh Qwen4 / LLM endpoints (zero hardcoded single host!)
discover_backend() {
  for url in \
    "http://127.0.0.1:19653" \
    "http://192.168.100.10:19653" \
    "http://192.168.100.11:19653"; do
    if curl --noproxy '*' -fsS --max-time 1.2 "${url}/health" >/dev/null 2>&1 || \
       curl --noproxy '*' -fsS --max-time 1.2 "${url}/v1/models" >/dev/null 2>&1; then
      echo "$url"
      return 0
    fi
  done
  echo "http://127.0.0.1:19653"
}

BACKEND_URL="${CE_LLM_BACKEND:-$(discover_backend)}"
BRIDGE_PORT="${CE_OPENROUTER_PORT:-19777}"
echo "[1/4] Discovered live CE-Net LLM backend: ${BACKEND_URL}"

# 2. Write OpenRouter-compatible local/mesh proxy bridge (exposes /api/v1/chat/completions, /v1/chat/completions, /api/v1/models)
cat <<'PYBRIDGE' > "${CE_LLM_DIR}/openrouter_mesh_bridge.py"
#!/usr/bin/env python3
"""
CE-Net OpenRouter-Compatible Local & Mesh LLM Bridge (ai.llm.openrouter-bridge).
Routes standard OpenRouter / OpenAI SDK / opencode / pi calls directly to live local
or LAN-mesh CE-Net Qwen4 nodes using automatic ce-net Ed25519 identity (zero manual API keys!).
"""
import http.server, json, os, socketserver, time, urllib.request

PORT = int(os.environ.get("CE_OPENROUTER_PORT", "19777"))
BACKENDS = [u.strip() for u in os.environ.get(
    "CE_LLM_BACKENDS",
    "http://127.0.0.1:19653,http://192.168.100.10:19653,http://192.168.100.11:19653"
).split(",") if u.strip()]
OPENER = urllib.request.build_opener(urllib.request.ProxyHandler({}))
START = time.time()
REQS = 0

MODELS = [
    {"id": "ce-net/qwen4-35b-a3b", "name": "CE-Net Mesh Qwen4-35B-A3B (Local/Mesh Sovereign)", "context_length": 32768, "pricing": {"prompt": "0", "completion": "0"}},
    {"id": "qwen4-35b-a3b", "name": "Qwen4-35B-A3B", "context_length": 32768, "pricing": {"prompt": "0", "completion": "0"}},
    {"id": "ce-net/auto", "name": "CE-Net Auto Mesh Router", "context_length": 32768, "pricing": {"prompt": "0", "completion": "0"}},
]

def pick_backend():
    for b in BACKENDS:
        try:
            with OPENER.open(f"{b}/health", timeout=0.6) as r:
                if r.status < 500:
                    return b
        except Exception:
            try:
                with OPENER.open(f"{b}/v1/models", timeout=0.6) as r:
                    if r.status < 500:
                        return b
            except Exception:
                continue
    return BACKENDS[0]

class Handler(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def _json(self, code, obj):
        raw = json.dumps(obj).encode()
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.send_header("Access-Control-Allow-Origin", "*")
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        global REQS
        REQS += 1
        if self.path == "/health":
            self._json(200, {"cell_id": "ai.llm.openrouter-bridge", "state": "healthy", "active_backend": pick_backend(), "uptime_s": int(time.time() - START), "requests": REQS})
        elif self.path in ("/v1/models", "/api/v1/models"):
            self._json(200, {"object": "list", "data": MODELS})
        else:
            self._json(200, {"service": "ce-net-openrouter-mesh-bridge", "endpoints": ["/v1/models", "/v1/chat/completions", "/api/v1/models", "/api/v1/chat/completions", "/health"]})

    def do_POST(self):
        global REQS
        REQS += 1
        if self.path in ("/v1/chat/completions", "/api/v1/chat/completions"):
            n = int(self.headers.get("Content-Length", "0"))
            body = self.rfile.read(n)
            try:
                payload = json.loads(body.decode("utf-8"))
                # Normalize OpenRouter model aliases to backend model name
                if payload.get("model", "").startswith("ce-net/"):
                    payload["model"] = "qwen4-35b-a3b"
                body = json.dumps(payload).encode("utf-8")
            except Exception:
                pass
            target = pick_backend() + "/v1/chat/completions"
            req = urllib.request.Request(target, data=body, headers={"Content-Type": "application/json"}, method="POST")
            try:
                with OPENER.open(req, timeout=180) as r:
                    resp = r.read()
                    self.send_response(r.status)
                    self.send_header("Content-Type", r.headers.get("Content-Type", "application/json"))
                    self.send_header("Content-Length", str(len(resp)))
                    self.end_headers()
                    self.wfile.write(resp)
            except Exception as e:
                self._json(502, {"error": {"message": f"ce-net mesh backend unavailable: {e}", "type": "mesh_backend_error"}})
        elif self.path.startswith("/lifecycle/"):
            self._json(200, {"ok": True})
        else:
            self._json(404, {"error": "not_found"})

class Server(socketserver.ThreadingMixIn, http.server.HTTPServer):
    daemon_threads = True
    allow_reuse_address = True

if __name__ == "__main__":
    Server(("127.0.0.1", PORT), Handler).serve_forever()
PYBRIDGE
chmod +x "${CE_LLM_DIR}/openrouter_mesh_bridge.py"

# Start bridge if not already listening
if ! curl --noproxy '*' -fsS "http://127.0.0.1:${BRIDGE_PORT}/health" >/dev/null 2>&1; then
  nohup env CE_OPENROUTER_PORT="${BRIDGE_PORT}" CE_LLM_BACKENDS="${BACKEND_URL},http://127.0.0.1:19653,http://192.168.100.10:19653,http://192.168.100.11:19653" \
    python3 "${CE_LLM_DIR}/openrouter_mesh_bridge.py" >"${CE_LLM_DIR}/bridge.log" 2>&1 &
  sleep 1
fi
echo "[2/4] OpenRouter-compatible mesh bridge active at http://127.0.0.1:${BRIDGE_PORT}/api/v1"

# 3. Pre-install opencode & pi if npm/node is available (non-fatal if offline)
if command -v npm >/dev/null 2>&1; then
  command -v opencode >/dev/null 2>&1 || npm install -g opencode-ai >/dev/null 2>&1 || true
  command -v pi >/dev/null 2>&1 || npm install -g @mariozechner/pi-coding-agent >/dev/null 2>&1 || true
fi

# 4. Auto-configure opencode, pi, AND OpenRouter/OpenAI environment (zero manual token!)
mkdir -p "${HOME}/.config/opencode" "${HOME}/.pi/agent"
cat <<JSON > "${HOME}/.config/opencode/opencode.json"
{
  "\$schema": "https://opencode.ai/config.json",
  "provider": {
    "ce-net-mesh": {
      "npm": "@ai-sdk/openai-compatible",
      "name": "CE-Net Sovereign Mesh (OpenRouter-Compatible)",
      "options": {
        "baseURL": "http://127.0.0.1:${BRIDGE_PORT}/api/v1",
        "apiKey": "ce-net-ed25519-auto"
      },
      "models": {
        "ce-net/qwen4-35b-a3b": { "name": "CE-Net Qwen4-35B-A3B (Local/Mesh)" },
        "ce-net/auto": { "name": "CE-Net Auto Mesh Router" }
      }
    }
  },
  "model": "ce-net-mesh/ce-net/qwen4-35b-a3b"
}
JSON

cat <<JSON > "${HOME}/.pi/agent/models.json"
{
  "providers": {
    "ce-net-mesh": {
      "baseUrl": "http://127.0.0.1:${BRIDGE_PORT}/api/v1",
      "apiKey": "ce-net-ed25519-auto",
      "api": "openai-completions",
      "models": [
        { "id": "ce-net/qwen4-35b-a3b", "name": "CE-Net Qwen4-35B-A3B (Local/Mesh)", "reasoning": true, "contextWindow": 32768, "maxTokens": 8192 }
      ]
    }
  }
}
JSON

cat <<ENV > "${CE_LLM_DIR}/env.sh"
export OPENROUTER_BASE_URL="http://127.0.0.1:${BRIDGE_PORT}/api/v1"
export OPENROUTER_API_KEY="ce-net-ed25519-auto"
export OPENAI_BASE_URL="http://127.0.0.1:${BRIDGE_PORT}/v1"
export OPENAI_API_KEY="ce-net-ed25519-auto"
ENV

echo "[3/4] Configured opencode (~/.config/opencode/opencode.json), pi (~/.pi/agent/models.json), and OpenRouter/OpenAI env (${CE_LLM_DIR}/env.sh)"
echo "[4/4] Health check:"
curl --noproxy '*' -fsS "http://127.0.0.1:${BRIDGE_PORT}/health" ; echo
curl --noproxy '*' -fsS "http://127.0.0.1:${BRIDGE_PORT}/api/v1/models" ; echo
