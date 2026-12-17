#!/usr/bin/env python3
"""[neon] ce-bt-open — macOS & Cross-Platform ce-scale Bluetooth + ce:// Capability Client.

Resolves and loads clean `ce://site/<slug>` domains over `ce-scale` Bluetooth (CEBT1 framed
RFCOMM/BNEP protocol), strictly refusing raw-IP `ce://web/<ip>:<port>/` links.

Usage:
  ce-bt-open ce://site/<slug> [--bridge host:port] [--json] [--open]
  ce-bt-open --list [--bridge host:port] [--json]
"""

import argparse
import ipaddress
import json
import os
import platform
import re
import socket
import struct
import subprocess
import sys
import tempfile

CEBT_MAGIC = b"CEBT"
BT_SERVICE_UUID = "ce5ca1e0-0001-4000-8000-00805f9b34fb"


def is_raw_ip_ce_web(uri: str) -> bool:
    u = uri.strip()
    if u.lower().startswith("cell://"):
        u = "ce://" + u[7:]
    if not u.lower().startswith("ce://web/"):
        return False
    rest = u[9:]
    for pfx in ("http://", "https://"):
        if rest.startswith(pfx):
            rest = rest[len(pfx):]
    auth = rest.split("/", 1)[0].split("?", 1)[0].rsplit("@", 1)[-1]
    host = auth[1:auth.index("]")] if auth.startswith("[") and "]" in auth else auth.split(":", 1)[0]
    h = host.lower().strip()
    if h in ("localhost", "0.0.0.0") or h.endswith(".localhost"):
        return True
    try:
        ipaddress.ip_address(h)
        return True
    except ValueError:
        return False


def probe_mac_bluetooth() -> dict:
    info = {
        "os": platform.system(),
        "hostname": socket.gethostname(),
        "bt_controller_on": False,
        "bt_address": None,
        "paired_ce_devices": [],
    }
    if platform.system() != "Darwin":
        return info
    try:
        r = subprocess.run(
            ["system_profiler", "SPBluetoothDataType"],
            capture_output=True,
            text=True,
            timeout=6,
        )
        txt = r.stdout
        if "State: On" in txt:
            info["bt_controller_on"] = True
        m_addr = re.search(r"Bluetooth Controller:.*?Address:\s*([0-9A-Fa-f:-]{17})", txt, re.S)
        if m_addr:
            info["bt_address"] = m_addr.group(1)
        for m in re.finditer(r"^\s{10}([A-Za-z0-9_.-]+):\s*\n\s{14}Address:\s*([0-9A-Fa-f:-]{17})", txt, re.M):
            name, mac = m.group(1), m.group(2)
            info["paired_ce_devices"].append({"name": name, "address": mac})
    except Exception as e:
        info["probe_error"] = str(e)
    return info


def cebt_request(bridge_addr: str, header: dict, body: bytes = b"") -> tuple[dict, bytes]:
    host, port_s = bridge_addr.rsplit(":", 1)
    port = int(port_s)
    hdr_bytes = json.dumps(header).encode("utf-8")
    frame = CEBT_MAGIC + struct.pack(">II", len(hdr_bytes), len(body)) + hdr_bytes + body
    with socket.create_connection((host, port), timeout=10) as sock:
        sock.sendall(frame)
        magic = _recv_exact(sock, 4)
        if magic != CEBT_MAGIC:
            raise RuntimeError(f"invalid CEBT1 magic: {magic!r}")
        hdr_len, body_len = struct.unpack(">II", _recv_exact(sock, 8))
        if hdr_len == 0 or hdr_len > 65536 or body_len > 16 * 1024 * 1024:
            raise RuntimeError(f"CEBT1 frame exceeds bounds: hdr={hdr_len}, body={body_len}")
        resp_hdr = json.loads(_recv_exact(sock, hdr_len).decode("utf-8"))
        resp_body = _recv_exact(sock, body_len) if body_len > 0 else b""
        return resp_hdr, resp_body


def _recv_exact(sock: socket.socket, n: int) -> bytes:
    chunks = []
    got = 0
    while got < n:
        chunk = sock.recv(n - got)
        if not chunk:
            raise EOFError("unexpected EOF reading CEBT1 frame")
        chunks.append(chunk)
        got += len(chunk)
    return b"".join(chunks)


def discover_bridge(explicit: str) -> str:
    if explicit:
        return explicit
    env_b = os.environ.get("CE_BT_BRIDGE", "").strip()
    if env_b:
        return env_b
    reg = os.path.join(
        os.environ.get("CE_CELL_REGISTRY_DIR", "/run/ce-os/cell-registry"),
        "net.bluetooth.mesh.cell.json",
    )
    if os.path.isfile(reg):
        try:
            d = json.load(open(reg, "r", encoding="utf-8"))
            if d.get("bt_bridge_addr"):
                return d["bt_bridge_addr"]
        except Exception:
            pass
    raise RuntimeError("No CEBT1 Bluetooth bridge configured (pass --bridge host:port or set CE_BT_BRIDGE)")


def main() -> int:
    ap = argparse.ArgumentParser(description="ce-scale Bluetooth + ce:// capability client for Mac & Linux")
    ap.add_argument("uri", nargs="?", default="")
    ap.add_argument("--bridge", default="", help="CEBT1 Bluetooth bridge address (host:port)")
    ap.add_argument("--list", action="store_true", help="List ce:// sites advertised over Bluetooth")
    ap.add_argument("--json", action="store_true", help="Emit JSON result")
    ap.add_argument("--open", action="store_true", help="Open fetched HTML in macOS default browser")
    args = ap.parse_args()

    bt_info = probe_mac_bluetooth()

    if args.list:
        bridge = discover_bridge(args.bridge)
        hdr, body = cebt_request(bridge, {"op": "list"})
        data = json.loads(body.decode("utf-8")) if body else {}
        out = {"ok": hdr.get("status") == 200, "client_bt": bt_info, "mesh": data}
        print(json.dumps(out, indent=2))
        return 0 if out["ok"] else 1

    uri = args.uri.strip()
    if not uri:
        ap.print_help(sys.stderr)
        return 2
    if uri.lower().startswith("cell://"):
        uri = "ce://" + uri[7:]
    if is_raw_ip_ce_web(uri):
        sys.stderr.write(f"[ce-bt-open] REFUSED raw-IP URI '{uri}': use clean ce://site/<slug>\n")
        return 4
    if not uri.startswith("ce://site/"):
        sys.stderr.write(f"[ce-bt-open] ERROR: expected ce://site/<slug>, got '{uri}'\n")
        return 2

    bridge = discover_bridge(args.bridge)
    hdr, body = cebt_request(bridge, {"op": "get", "ce_uri": uri})
    status = int(hdr.get("status", 500))
    text = body.decode("utf-8", errors="replace")
    title_m = re.search(r"<title[^>]*>(.*?)</title>", text, re.I | re.S)
    title = re.sub(r"\s+", " ", title_m.group(1)).strip() if title_m else ""

    if args.open and status == 200 and platform.system() == "Darwin":
        safe_slug = re.sub(r"[^a-zA-Z0-9_-]", "", uri.split("/")[-1]) or "site"
        with tempfile.NamedTemporaryFile(
            prefix=f"ce-bt-{safe_slug}-", suffix=".html", delete=False
        ) as f:
            f.write(body)
            tmp_html = f.name
        subprocess.Popen(["open", tmp_html])

    if args.json:
        print(
            json.dumps(
                {
                    "ok": status == 200 and len(body) > 0,
                    "status": status,
                    "ce_uri": uri,
                    "transport": hdr.get("transport", "ce-scale-bluetooth"),
                    "bt_service_uuid": hdr.get("bt_service_uuid", BT_SERVICE_UUID),
                    "peer_bt_mac": hdr.get("bt_mac"),
                    "bytes": len(body),
                    "title": title,
                    "client_bt": bt_info,
                    "body_preview": text[:400],
                },
                indent=2,
            )
        )
    else:
        sys.stdout.write(text)
    return 0 if (status == 200 and len(body) > 0) else 1


if __name__ == "__main__":
    raise SystemExit(main())
