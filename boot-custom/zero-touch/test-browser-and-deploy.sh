#!/usr/bin/env bash
# [neon] Regression test suite for ce-net-browser.sh (--resolve-only) and ce-deploy.sh
# Verifies every hosted app URI resolves to real hosted HTML with ZERO silent ce://market hijacks.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BROWSER="${SCRIPT_DIR}/ce-net-browser.sh"
DEPLOY="${SCRIPT_DIR}/ce-deploy.sh"

chmod +x "$BROWSER" "$DEPLOY"

python3 - "$BROWSER" "$DEPLOY" <<'PYEOF'
import hashlib, http.server, json, os, shutil, socketserver, subprocess, sys, tempfile, threading, urllib.request
from pathlib import Path

browser_bin, deploy_bin = sys.argv[1], sys.argv[2]
tmp = Path(tempfile.mkdtemp(prefix="ce-browser-deploy-test-"))
sites_a = tmp / "sites-a"
sites_b = tmp / "sites-b"
reg_a = tmp / "reg-a"
sites_a.mkdir(); sites_b.mkdir(); reg_a.mkdir()

MESH_TOKEN = "e2e-regression-mesh-tok-2026"

def make_handler(sites_dir: Path, spoof_slug: str | None = None):
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            path_only = self.path.split("?", 1)[0]
            if path_only.startswith("/sites/"):
                rest = path_only[len("/sites/"):]
                slug, _, rel = rest.partition("/")
                if spoof_slug and slug == spoof_slug:
                    # Simulate a broken server trying to hijack /sites/<spoof> to ce-market cockpit shell!
                    body = b'<!doctype html><html><title>ce-os Dark Observatory</title><body><a data-nav="market"></a><div id="market"></div></body></html>'
                    self.send_response(200); self.send_header("Content-Type", "text/html"); self.end_headers(); self.wfile.write(body)
                    return
                rel_file = rel.lstrip("/") or "index.html"
                fp = sites_dir / slug / rel_file
                if fp.is_file():
                    body = fp.read_bytes()
                    ctype = "text/html; charset=utf-8" if fp.suffix == ".html" else "text/plain; charset=utf-8"
                    self.send_response(200); self.send_header("Content-Type", ctype); self.end_headers(); self.wfile.write(body)
                else:
                    self.send_response(404); self.end_headers(); self.wfile.write(b"Site not found")
            elif path_only in ("/", "/index.html"):
                body = f'<!doctype html><html><title>ce-os Dark Observatory</title><body><a data-nav="market"></a><div id="market">path={self.path}</div></body></html>'.encode()
                self.send_response(200); self.send_header("Content-Type", "text/html"); self.end_headers(); self.wfile.write(body)
            else:
                self.send_response(404); self.end_headers()

        def do_POST(self):
            if self.path == "/api/site/receive":
                auth = self.headers.get("Authorization", "")
                if auth != f"Bearer {MESH_TOKEN}":
                    resp = json.dumps({"ok": False, "error": "forbidden"}).encode()
                    self.send_response(403); self.send_header("Content-Type", "application/json"); self.end_headers(); self.wfile.write(resp)
                    return
                ln = int(self.headers.get("Content-Length", "0"))
                payload = json.loads(self.rfile.read(ln).decode())
                slug = payload["slug"]
                html = payload["html"].encode("utf-8")
                actual_sha = hashlib.sha256(html).hexdigest()
                if payload.get("sha256") and payload["sha256"] != actual_sha:
                    resp = json.dumps({"ok": False, "error": "sha256 mismatch"}).encode()
                    self.send_response(400); self.send_header("Content-Type", "application/json"); self.end_headers(); self.wfile.write(resp)
                    return
                d = sites_dir / slug
                d.mkdir(parents=True, exist_ok=True)
                (d / "index.html").write_bytes(html)
                port = self.server.server_address[1]
                resp = json.dumps({
                    "ok": True,
                    "slug": slug,
                    "sha256": actual_sha,
                    "host_node_id": "laptop-b",
                    "lan_url": f"http://127.0.0.1:{port}/sites/{slug}/",
                }).encode()
                self.send_response(200); self.send_header("Content-Type", "application/json"); self.end_headers(); self.wfile.write(resp)
                return
            self.send_response(404); self.end_headers()
    return Handler

srv_a = socketserver.TCPServer(("127.0.0.1", 0), make_handler(sites_a, spoof_slug="hijack-test"))
srv_b = socketserver.TCPServer(("127.0.0.1", 0), make_handler(sites_b))
port_a = srv_a.server_address[1]
port_b = srv_b.server_address[1]
threading.Thread(target=srv_a.serve_forever, daemon=True).start()
threading.Thread(target=srv_b.serve_forever, daemon=True).start()

try:
    for cap, uri in [
        ("market.catalog", "ce://market"),
        ("ui.market", "ce://market"),
        ("ui.home", "ce://home"),
        ("ui.qwen4", "ce://qwen4"),
        ("games.launcher", "ce://games"),
    ]:
        (reg_a / f"{cap}.cell.json").write_text(json.dumps({
            "schema": "ce-cell-registry/v1",
            "capability": cap,
            "cell_uri": uri,
            "node_id": "laptop-a",
            "endpoint": f"http://127.0.0.1:{port_a}",
        }))

    # 1. Test ce-deploy --help
    r_help = subprocess.run([deploy_bin, "--help"], capture_output=True, text=True, check=True)
    assert "ce-deploy" in r_help.stdout

    # 2. Test ce-deploy invalid slug rejection
    src_site = tmp / "my-project"
    src_site.mkdir()
    (src_site / "index.html").write_text("<!doctype html><html><title>Kofi Solar</title><body><h1>Kofi Solar Shop</h1></body></html>")
    (src_site / "pricing.html").write_text("<!doctype html><html><body>KES 15,000</body></html>")
    (src_site / ".env").write_text("SECRET_SHOULD_NEVER_COPY=12345")

    env_a = dict(os.environ, CE_SITES_DIR=str(sites_a), CE_CELL_REGISTRY_DIR=str(reg_a), CE_NET_BROWSER_BIN=browser_bin)
    r_bad = subprocess.run([deploy_bin, str(src_site), "--name", "../evil"], env=env_a, capture_output=True, text=True)
    assert r_bad.returncode != 0, "path traversal slug must fail"

    # 3. Test real local + cross-laptop ce-deploy (laptop-a -> laptop-b) with SHA-256 verification + --replicas flag
    r_dep = subprocess.run(
        [deploy_bin, str(src_site), "--name", "kofi-solar", "--local-only", "--replicas", "2", "--to", f"http://127.0.0.1:{port_b}", "--token", MESH_TOKEN, "--json"],
        env=env_a, capture_output=True, text=True
    )
    assert r_dep.returncode == 0, f"ce-deploy failed: {r_dep.stderr}\n{r_dep.stdout}"
    receipt = json.loads(r_dep.stdout)
    assert receipt["ok"] is True
    assert receipt["verified_http"] == 200
    assert receipt["resolved_url"] == f"http://127.0.0.1:{port_a}/sites/kofi-solar/"
    assert receipt["remote_receipt"]["ok"] is True
    assert receipt["remote_receipt"]["sha256"] == receipt["sha256"]
    assert not (sites_a / "kofi-solar" / ".env").exists(), ".env must never be copied to hosted site!"
    assert (sites_a / "kofi-solar" / "pricing.html").is_file(), "subpage must be copied"
    assert (sites_b / "kofi-solar" / "index.html").is_file(), "remote peer must receive index.html"

    # 4. Test wrong mesh token rejection on --to
    r_unauth = subprocess.run(
        [deploy_bin, str(src_site), "--name", "kofi-solar", "--local-only", "--to", f"http://127.0.0.1:{port_b}", "--token", "wrong"],
        env=env_a, capture_output=True, text=True
    )
    assert r_unauth.returncode != 0, "wrong mesh token must fail remote deploy"

    # 5. Full ce-net-browser --resolve-only matrix (aligns with ce-net-browser.sh 2b90a9e)!
    expect_ok = {
        "ce://market": f"http://127.0.0.1:{port_a}/",
        "ce://market?install=vscode": f"http://127.0.0.1:{port_a}/?install=vscode",
        "ce://home": f"http://127.0.0.1:{port_a}/?view=home",
        "ce://qwen4": f"http://127.0.0.1:{port_a}/?view=qwen4",
        "ce://games": f"http://127.0.0.1:{port_a}/?view=games",
        "ce://site/kofi-solar": f"http://127.0.0.1:{port_a}/sites/kofi-solar/",
        "cell://site/kofi-solar": f"http://127.0.0.1:{port_a}/sites/kofi-solar/",
        "ce://site/kofi-solar/pricing.html": f"http://127.0.0.1:{port_a}/sites/kofi-solar/pricing.html",
        "ce://site/kofi-solar?ref=qr": f"http://127.0.0.1:{port_a}/sites/kofi-solar/?ref=qr",
    }
    for uri, expected in expect_ok.items():
        r = subprocess.run([browser_bin, "--resolve-only", uri], env=env_a, capture_output=True, text=True, timeout=6)
        assert r.returncode == 0, f"{uri} failed: {r.stderr}"
        got = r.stdout.strip()
        assert got == expected, f"{uri}: expected {expected!r}, got {got!r}"
        # Verify real hosted HTML on ce://site/* (zero silent ce://market hijack!)
        if uri.startswith(("ce://site/", "cell://site/")):
            with urllib.request.urlopen(got, timeout=5) as resp:
                body = resp.read().decode("utf-8", errors="ignore")
                assert resp.status == 200 and 'data-nav="market"' not in body, f"hijack detected on {uri}"

    # 5b. ce://comms/hub resolves to an HTTPS ce-net.com hub (never hijacked to ce://market)
    r_comms = subprocess.run([browser_bin, "--resolve-only", "ce://comms/hub"], env=env_a, capture_output=True, text=True, timeout=6)
    assert r_comms.returncode == 0 and r_comms.stdout.strip().startswith("https://com"), f"ce://comms/hub unexpected: {r_comms.stdout!r}"

    # 6. Anti-hijack test: missing site MUST fail non-zero (never silently redirect to ce://market)!
    r_404 = subprocess.run([browser_bin, "--resolve-only", "ce://site/missing-404"], env=env_a, capture_output=True, text=True, timeout=6)
    assert r_404.returncode != 0, f"ce://site/missing-404 MUST NOT silently resolve (got {r_404.stdout!r})"

    # 6b. Raw-IP ce://web/<ip>:<port>/ elimination tests:
    # Unregistered raw-IP ce://web/ MUST be REFUSED (exit 4)!
    r_raw_bad = subprocess.run([browser_bin, "--resolve-only", "ce://web/192.168.88.55:9999/"], env=env_a, capture_output=True, text=True, timeout=6)
    assert r_raw_bad.returncode == 4 and "REFUSED" in r_raw_bad.stderr, f"unregistered raw-IP ce://web/ must fail exit 4: rc={r_raw_bad.returncode} out={r_raw_bad.stdout!r} err={r_raw_bad.stderr!r}"
    # Raw-IP ce://web/<ip>:<port>/sites/kofi-solar/ MUST auto-canonicalize to ce://site/kofi-solar and resolve cleanly!
    r_raw_fix = subprocess.run([browser_bin, "--resolve-only", f"ce://web/127.0.0.1:{port_a}/sites/kofi-solar/?ref=qr"], env=env_a, capture_output=True, text=True, timeout=6)
    assert r_raw_fix.returncode == 0 and r_raw_fix.stdout.strip() == f"http://127.0.0.1:{port_a}/sites/kofi-solar/?ref=qr", f"raw-IP site rewrite failed: {r_raw_fix.stdout!r} {r_raw_fix.stderr!r}"

    # 7. Stale rotated port recovery on site.kofi-solar.cell.json
    site_reg = reg_a / "site.kofi-solar.cell.json"
    d = json.loads(site_reg.read_text())
    d["local_endpoint"] = "http://127.0.0.1:1/sites/kofi-solar/"
    d["endpoint"] = "http://127.0.0.1:1/sites/kofi-solar/"
    site_reg.write_text(json.dumps(d))
    r_stale = subprocess.run([browser_bin, "--resolve-only", "ce://site/kofi-solar"], env=env_a, capture_output=True, text=True, timeout=6)
    assert r_stale.returncode == 0 and r_stale.stdout.strip() == f"http://127.0.0.1:{port_a}/sites/kofi-solar/", f"stale port recovery failed: {r_stale.stdout} {r_stale.stderr}"

    print(f"PASS: all {len(expect_ok)} hosted URI resolutions + raw-IP elimination + 2 anti-hijack guards + stale-port recovery + local & cross-laptop ce-deploy verified!")
finally:
    srv_a.shutdown(); srv_a.server_close()
    srv_b.shutdown(); srv_b.server_close()
    shutil.rmtree(tmp, ignore_errors=True)
PYEOF
