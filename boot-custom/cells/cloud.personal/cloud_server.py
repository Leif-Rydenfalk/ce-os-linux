#!/usr/bin/env python3
"""[neon] Zero-dependency Free Personal Cloud server for ce-os (`cloud.personal` -> `ce://cloud/personal`).

Binds an ephemeral port (`0.0.0.0:0` or `127.0.0.1:0`), announces `/run/ce-os/cell-registry/cloud.personal.cell.json`,
and serves a Light-Theme-default (+ Dark toggle synced with ~/.config/ce-os/theme.json) Personal Cloud UI
for uploading/downloading files, browsing photos, and taking Markdown notes in `~/PersonalCloud/`.
"""
import html
import json
import mimetypes
import os
import signal
import socket
import sys
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from urllib.parse import parse_qs, unquote, urlparse

DATA_DIR = Path(os.environ.get("CE_PERSONAL_CLOUD_DIR") or Path.home() / "PersonalCloud")
REG_DIR = Path(os.environ.get("CE_CELL_REGISTRY_DIR") or "/run/ce-os/cell-registry")
STATE_DIR = Path(os.environ.get("CE_CLOUD_STATE_DIR") or Path.home() / ".local/state/ce-os/cloud.personal")
BIND_HOST = os.environ.get("CE_CLOUD_BIND", "127.0.0.1")
BIND_PORT = int(os.environ.get("CE_CLOUD_PORT", "0"))
MAX_UPLOAD_BYTES = 100 * 1024 * 1024


def safe_rel(raw: str) -> Path:
    parts = [p for p in unquote(raw).split("/") if p not in ("", ".", "..")]
    target = (DATA_DIR / Path(*parts)).resolve() if parts else DATA_DIR.resolve()
    root = DATA_DIR.resolve()
    if target != root and root not in target.parents:
        raise ValueError("path traversal blocked")
    return target


def read_theme_mode() -> str:
    for p in (Path.home() / ".config/ce-os/theme.json", Path("/etc/ce-os/theme.json")):
        try:
            d = json.loads(p.read_text(encoding="utf-8"))
            if str(d.get("mode", "")).lower() == "dark":
                return "dark"
        except Exception:
            pass
    return "light"


def render_ui(theme_mode: str, files: list[dict], notes: list[dict]) -> bytes:
    is_dark = theme_mode == "dark"
    bg = "#080a09" if is_dark else "#f6f8f5"
    card = "#141815" if is_dark else "#ffffff"
    bdr = "#242d26" if is_dark else "#d4dcd1"
    ink = "#f2f5f0" if is_dark else "#141915"
    dim = "#96a297" if is_dark else "#5a665b"
    acc = "#f5a524" if is_dark else "#ba6c06"
    ok = "#5ed187" if is_dark else "#188644"
    rows = "".join(
        f'<tr><td><a href="/files/{html.escape(f["name"])}">{html.escape(f["name"])}</a></td>'
        f'<td>{f["size"]} B</td><td>{html.escape(f["kind"])}</td></tr>'
        for f in files
    ) or '<tr><td colspan="3" style="color:var(--dim)">No files yet — drop or upload your first file above.</td></tr>'
    note_cards = "".join(
        f'<div class="note"><b>{html.escape(n["name"])}</b><pre>{html.escape(n["preview"])}</pre></div>'
        for n in notes
    ) or '<div style="color:var(--dim)">No notes yet.</div>'
    page = f"""<!doctype html>
<html lang="en"><head><meta charset="utf-8"/><meta name="viewport" content="width=device-width,initial-scale=1"/>
<title>Free Personal Cloud · ce://cloud/personal</title>
<style>
:root{{--bg:{bg};--card:{card};--b:{bdr};--ink:{ink};--dim:{dim};--acc:{acc};--ok:{ok};}}
*{{box-sizing:border-box;font-family:system-ui,-apple-system,sans-serif;}}
body{{margin:0;background:var(--bg);color:var(--ink);padding:24px;max-width:980px;margin:0 auto;}}
header{{display:flex;justify-content:space-between;align-items:center;border-bottom:1px solid var(--b);padding-bottom:14px;margin-bottom:18px;flex-wrap:wrap;gap:10px;}}
.pill{{padding:4px 10px;border-radius:99px;border:1px solid var(--ok);color:var(--ok);font-size:12px;font-weight:700;}}
.grid{{display:grid;grid-template-columns:repeat(auto-fit,minmax(300px,1fr));gap:14px;margin-bottom:18px;}}
.card{{background:var(--card);border:1px solid var(--b);border-radius:10px;padding:16px;}}
input,textarea,button{{padding:8px 10px;border-radius:6px;border:1px solid var(--b);background:var(--bg);color:var(--ink);font-size:13px;}}
button{{background:var(--acc);color:#fff;border:none;font-weight:700;cursor:pointer;}}
table{{width:100%;border-collapse:collapse;}}
th,td{{text-align:left;padding:8px;border-bottom:1px solid var(--b);font-size:13px;}}
a{{color:var(--acc);text-decoration:none;}}
.note{{border:1px solid var(--b);border-radius:8px;padding:10px;margin-top:8px;}}
pre{{white-space:pre-wrap;margin:6px 0 0;font-size:12px;color:var(--dim);}}
</style></head><body>
<header>
  <div><h1 style="margin:0;font-size:22px;color:var(--acc)">Free Personal Cloud</h1>
  <div style="color:var(--dim);font-size:13px">Self-hosted on your ce-os laptops · <code>ce://cloud/personal</code> · Synced via <code>ce://sync/peer</code></div></div>
  <span class="pill">OPEN SOURCE · ZERO MONTHLY FEES</span>
</header>
<div class="grid">
  <div class="card">
    <h3 style="margin-top:0">Upload File</h3>
    <div style="display:flex;gap:8px;flex-wrap:wrap">
      <input id="f" type="file"/><button onclick="uploadFile()">Upload</button>
    </div>
    <div id="ust" style="margin-top:8px;font-size:12px;color:var(--dim)"></div>
  </div>
  <div class="card">
    <h3 style="margin-top:0">Quick Private Note</h3>
    <div style="display:flex;flex-direction:column;gap:8px">
      <input id="nt" placeholder="Note title (e.g. solar-ideas)"/>
      <textarea id="nb" rows="2" placeholder="Write private note stored locally in ~/PersonalCloud/notes/..."></textarea>
      <button onclick="saveNote()">Save Note</button>
    </div>
  </div>
</div>
<div class="card" style="margin-bottom:14px">
  <h3 style="margin-top:0">Your Cloud Files</h3>
  <table><thead><tr><th>Name</th><th>Size</th><th>Type</th></tr></thead><tbody>{rows}</tbody></table>
</div>
<div class="card"><h3 style="margin-top:0">Private Notes</h3>{note_cards}</div>
<script>
async function uploadFile(){{
  const inp=document.getElementById('f'); if(!inp.files.length) return;
  const file=inp.files[0]; const buf=await file.arrayBuffer();
  const r=await fetch('/api/upload?name='+encodeURIComponent(file.name),{{method:'POST',body:buf}});
  document.getElementById('ust').textContent=r.ok?'Uploaded '+file.name:'Upload failed';
  if(r.ok) location.reload();
}}
async function saveNote(){{
  const title=document.getElementById('nt').value.trim(); const body=document.getElementById('nb').value;
  if(!title) return;
  const r=await fetch('/api/notes',{{method:'POST',headers:{{'Content-Type':'application/json'}},body:JSON.stringify({{title,body}})}});
  if(r.ok) location.reload();
}}
</script></body></html>"""
    return page.encode("utf-8")


class Handler(BaseHTTPRequestHandler):
    def log_message(self, fmt, *args):
        return

    def _send_json(self, code: int, obj: dict):
        raw = json.dumps(obj).encode("utf-8")
        self.send_response(code)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        parsed = urlparse(self.path)
        if parsed.path == "/health":
            self._send_json(200, {"ok": True, "cap": "cloud.personal", "ce_uri": "ce://cloud/personal", "data_dir": str(DATA_DIR)})
            return
        if parsed.path == "/api/list":
            files = []
            for p in sorted(DATA_DIR.iterdir()):
                if p.is_file():
                    files.append({"name": p.name, "size": p.stat().st_size})
            self._send_json(200, {"ok": True, "ce_uri": "ce://cloud/personal", "files": files})
            return
        if parsed.path.startswith("/files/"):
            rel = parsed.path[len("/files/"):]
            try:
                target = safe_rel(rel)
            except ValueError:
                self._send_json(403, {"ok": False, "error": "forbidden"})
                return
            if not target.is_file():
                self._send_json(404, {"ok": False, "error": "not_found"})
                return
            data = target.read_bytes()
            ctype, _ = mimetypes.guess_type(str(target))
            self.send_response(200)
            self.send_header("Content-Type", ctype or "application/octet-stream")
            self.send_header("Content-Length", str(len(data)))
            self.end_headers()
            self.wfile.write(data)
            return
        files = []
        for p in sorted(DATA_DIR.iterdir()):
            if p.is_file():
                ctype, _ = mimetypes.guess_type(str(p))
                files.append({"name": p.name, "size": p.stat().st_size, "kind": ctype or "file"})
        notes = []
        notes_dir = DATA_DIR / "notes"
        if notes_dir.is_dir():
            for p in sorted(notes_dir.glob("*.md"), reverse=True)[:20]:
                notes.append({"name": p.stem, "preview": p.read_text(encoding="utf-8", errors="replace")[:300]})
        body = render_ui(read_theme_mode(), files, notes)
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_POST(self):
        parsed = urlparse(self.path)
        clen = int(self.headers.get("Content-Length", "0"))
        if clen < 0 or clen > MAX_UPLOAD_BYTES:
            self._send_json(413, {"ok": False, "error": "payload_too_large"})
            return
        body = self.rfile.read(clen) if clen else b""
        if parsed.path == "/api/upload":
            qs = parse_qs(parsed.query)
            raw_name = (qs.get("name") or ["upload.bin"])[0]
            clean_name = Path(raw_name).name.replace("\x00", "")
            if not clean_name or clean_name in (".", ".."):
                self._send_json(400, {"ok": False, "error": "invalid_name"})
                return
            dst = DATA_DIR / clean_name
            dst.write_bytes(body)
            self._send_json(200, {"ok": True, "name": clean_name, "bytes": len(body), "ce_uri": "ce://cloud/personal"})
            return
        if parsed.path == "/api/notes":
            try:
                j = json.loads(body.decode("utf-8"))
            except Exception:
                self._send_json(400, {"ok": False, "error": "invalid_json"})
                return
            title = "".join(c if c.isalnum() or c in "-_" else "-" for c in str(j.get("title", "")).strip().lower()).strip("-")[:48]
            if not title:
                self._send_json(400, {"ok": False, "error": "invalid_title"})
                return
            notes_dir = DATA_DIR / "notes"
            notes_dir.mkdir(parents=True, exist_ok=True)
            (notes_dir / f"{title}.md").write_text(str(j.get("body", "")), encoding="utf-8")
            self._send_json(200, {"ok": True, "note": title, "ce_uri": "ce://cloud/personal"})
            return
        self._send_json(404, {"ok": False, "error": "not_found"})


def announce(port: int):
    REG_DIR.mkdir(parents=True, exist_ok=True)
    STATE_DIR.mkdir(parents=True, exist_ok=True)
    host_ip = "127.0.0.1"
    try:
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.connect(("10.255.255.255", 1))
        host_ip = s.getsockname()[0]
        s.close()
    except Exception:
        pass
    ep = f"http://{host_ip}:{port}" if BIND_HOST == "0.0.0.0" else f"http://127.0.0.1:{port}"
    rec = {
        "schema": "ce-cell-registry/v1",
        "cell": "cloud.personal",
        "capability": "cloud.personal",
        "ce_uri": "ce://cloud/personal",
        "endpoint": ep,
        "local_endpoint": f"http://127.0.0.1:{port}",
        "data_dir": str(DATA_DIR),
        "pid": os.getpid(),
        "status": "live",
        "announced_unix": int(time.time()),
    }
    tmp = REG_DIR / "cloud.personal.cell.json.tmp"
    dst = REG_DIR / "cloud.personal.cell.json"
    tmp.write_text(json.dumps(rec, indent=2) + "\n", encoding="utf-8")
    os.replace(tmp, dst)
    (STATE_DIR / "pid").write_text(str(os.getpid()), encoding="utf-8")
    (STATE_DIR / "endpoint").write_text(f"http://127.0.0.1:{port}", encoding="utf-8")


def main():
    DATA_DIR.mkdir(parents=True, exist_ok=True)
    (DATA_DIR / "notes").mkdir(parents=True, exist_ok=True)
    srv = ThreadingHTTPServer((BIND_HOST, BIND_PORT), Handler)
    port = srv.server_address[1]
    announce(port)

    def _stop(_sig, _frame):
        raise SystemExit(0)

    signal.signal(signal.SIGTERM, _stop)
    signal.signal(signal.SIGINT, _stop)
    print(json.dumps({"ok": True, "cap": "cloud.personal", "ce_uri": "ce://cloud/personal", "local_endpoint": f"http://127.0.0.1:{port}"}), flush=True)
    try:
        srv.serve_forever()
    finally:
        srv.server_close()


if __name__ == "__main__":
    main()
