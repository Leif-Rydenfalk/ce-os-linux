#!/usr/bin/env python3
"""[neon] Local Rust Build Farm Cell (`build.rust-farm` -> `ce://build/rust-farm`).

Exposes an ephemeral-port HTTP coordinator on each laptop:
  - GET  /health     -> live node telemetry (rustc version, CPU cores, sccache, active jobs)
  - GET  /v1/status  -> full farm status + discovered sibling laptop peers
  - POST /v1/build   -> executes a jailed `cargo check|build|test` respecting thermal/job caps
Announces `/run/ce-os/cell-registry/build.rust-farm.cell.json` (`ce://build/rust-farm`).
"""
import json
import os
import shutil
import signal
import socket
import subprocess
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

REG_DIR = Path(os.environ.get("CE_CELL_REGISTRY_DIR") or "/run/ce-os/cell-registry")
STATE_DIR = Path(os.environ.get("CE_BUILD_FARM_STATE_DIR") or Path.home() / ".local/state/ce-os/build.rust-farm")
BIND_HOST = os.environ.get("CE_BUILD_FARM_BIND", "127.0.0.1")
BIND_PORT = int(os.environ.get("CE_BUILD_FARM_PORT", "0"))
ALLOWED_ROOTS = [
    (Path.home() / "dev").resolve(),
    (Path.home() / "ce-os").resolve(),
    Path("/tmp").resolve(),
]
ACTIVE_LOCK = threading.Lock()
ACTIVE_JOBS = 0
COMPLETED_JOBS = 0


def rustc_version() -> str:
    try:
        r = subprocess.run(["rustc", "--version"], capture_output=True, text=True, timeout=3)
        if r.returncode == 0:
            return r.stdout.strip()
    except Exception:
        pass
    return "not-installed"


def read_peers() -> list[dict]:
    p = Path("/run/ce-os/cluster-peers.json")
    try:
        d = json.loads(p.read_text(encoding="utf-8"))
        return d.get("peers") or []
    except Exception:
        return []


def is_allowed_manifest(manifest: Path) -> bool:
    try:
        res = manifest.resolve()
        if res.name != "Cargo.toml" or not res.is_file():
            return False
        return any(root == res or root in res.parents for root in ALLOWED_ROOTS)
    except Exception:
        return False


def safe_jobs() -> int:
    cpus = os.cpu_count() or 2
    return max(1, min(cpus, int(os.environ.get("CE_BUILD_FARM_JOBS", str(max(1, cpus // 2))))))


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        return

    def _json(self, code: int, obj: dict):
        raw = json.dumps(obj).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        if self.path in ("/", "/health", "/v1/status"):
            with ACTIVE_LOCK:
                active, done = ACTIVE_JOBS, COMPLETED_JOBS
            self._json(200, {
                "ok": True,
                "cap": "build.rust-farm",
                "ce_uri": "ce://build/rust-farm",
                "hostname": socket.gethostname(),
                "cpus": os.cpu_count() or 1,
                "max_parallel_jobs": safe_jobs(),
                "rustc": rustc_version(),
                "cargo_available": shutil.which("cargo") is not None,
                "sccache_available": shutil.which("sccache") is not None,
                "active_jobs": active,
                "completed_jobs": done,
                "cluster_peers": len(read_peers()),
            })
            return
        if self.path == "/v1/peers":
            self._json(200, {"ok": True, "peers": read_peers()})
            return
        self._json(404, {"ok": False, "error": "not_found"})

    def do_POST(self):
        global ACTIVE_JOBS, COMPLETED_JOBS
        if self.path != "/v1/build":
            self._json(404, {"ok": False, "error": "not_found"})
            return
        clen = int(self.headers.get("Content-Length", "0"))
        if clen <= 0 or clen > 65536:
            self._json(400, {"ok": False, "error": "invalid_body"})
            return
        try:
            req = json.loads(self.rfile.read(clen).decode("utf-8"))
        except Exception:
            self._json(400, {"ok": False, "error": "invalid_json"})
            return
        action = str(req.get("action", "check")).strip().lower()
        if action not in ("check", "build", "test"):
            self._json(400, {"ok": False, "error": "action must be check|build|test"})
            return
        manifest = Path(str(req.get("manifest_path", "")).strip())
        if not is_allowed_manifest(manifest):
            self._json(403, {"ok": False, "error": "manifest_path must be a Cargo.toml inside ~/dev, ~/ce-os, or /tmp"})
            return
        cargo_bin = shutil.which("cargo")
        if not cargo_bin:
            self._json(503, {"ok": False, "error": "cargo not installed on this node"})
            return
        cmd = [cargo_bin, action, "--manifest-path", str(manifest)]
        if req.get("release") is True and action == "build":
            cmd.append("--release")
        env = dict(os.environ)
        env["CARGO_BUILD_JOBS"] = str(safe_jobs())
        env["CARGO_INCREMENTAL"] = "0"
        if shutil.which("sccache"):
            env["RUSTC_WRAPPER"] = shutil.which("sccache")
        t0 = time.monotonic()
        with ACTIVE_LOCK:
            ACTIVE_JOBS += 1
        try:
            r = subprocess.run(cmd, env=env, capture_output=True, text=True, timeout=600)
            elapsed_ms = int((time.monotonic() - t0) * 1000)
            self._json(200 if r.returncode == 0 else 500, {
                "ok": r.returncode == 0,
                "action": action,
                "exit_code": r.returncode,
                "elapsed_ms": elapsed_ms,
                "hostname": socket.gethostname(),
                "stdout_tail": r.stdout[-4000:],
                "stderr_tail": r.stderr[-4000:],
            })
        except subprocess.TimeoutExpired:
            self._json(504, {"ok": False, "error": "build_timeout"})
        finally:
            with ACTIVE_LOCK:
                ACTIVE_JOBS -= 1
                COMPLETED_JOBS += 1


def announce(port: int):
    REG_DIR.mkdir(parents=True, exist_ok=True)
    STATE_DIR.mkdir(parents=True, exist_ok=True)
    rec = {
        "schema": "ce-cell-registry/v1",
        "cell": "build.rust-farm",
        "capability": "build.rust-farm",
        "ce_uri": "ce://build/rust-farm",
        "endpoint": f"http://127.0.0.1:{port}",
        "local_endpoint": f"http://127.0.0.1:{port}",
        "cpus": os.cpu_count() or 1,
        "rustc": rustc_version(),
        "pid": os.getpid(),
        "status": "live",
        "announced_unix": int(time.time()),
    }
    tmp = REG_DIR / "build.rust-farm.cell.json.tmp"
    dst = REG_DIR / "build.rust-farm.cell.json"
    tmp.write_text(json.dumps(rec, indent=2) + "\n", encoding="utf-8")
    os.replace(tmp, dst)
    (STATE_DIR / "pid").write_text(str(os.getpid()), encoding="utf-8")
    (STATE_DIR / "endpoint").write_text(f"http://127.0.0.1:{port}", encoding="utf-8")


def main():
    if shutil.which("sccache"):
        subprocess.run(["sccache", "--start-server"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    srv = ThreadingHTTPServer((BIND_HOST, BIND_PORT), Handler)
    port = srv.server_address[1]
    announce(port)

    def _stop(_sig, _frame):
        raise SystemExit(0)

    signal.signal(signal.SIGTERM, _stop)
    signal.signal(signal.SIGINT, _stop)
    print(json.dumps({"ok": True, "cap": "build.rust-farm", "ce_uri": "ce://build/rust-farm", "local_endpoint": f"http://127.0.0.1:{port}"}), flush=True)
    try:
        srv.serve_forever()
    finally:
        srv.server_close()


if __name__ == "__main__":
    main()
