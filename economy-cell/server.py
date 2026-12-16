#!/usr/bin/env python3
"""Runnable capability-gated HTTP/JSON-RPC reference service for `economy.ledger` (w16 hardened).

Authenticates every op with real `ce-iam` capability tokens + bound `ce-pop-v1` headers,
live cross-instance revocation reload, and durable `ce-pop-v1` replay protection (HTTP 409).
"""

from __future__ import annotations

import argparse
import hashlib
import http.server
import json
from pathlib import Path
import sys
import urllib.parse
from typing import Any, Optional

_HERE = Path(__file__).resolve().parent
_ROOT = _HERE.parent
for p in (str(_HERE), str(_ROOT / "app-mesh")):
    if p not in sys.path:
        sys.path.insert(0, p)

from app_cap_mesh import AppIdentity, AppMeshBroker  # noqa: E402
from ledger import CeIamAuthorizer, ComputeEconomyLedger, LedgerError, PopReplayCache  # noqa: E402


def _http_status_for_error(code: str) -> int:
    if code == "PopReplay":
        return 409
    if code in ("CapabilityDenied", "Unauthorized"):
        return 403
    return 400


def make_handler(ledger: ComputeEconomyLedger, identity: AppIdentity):
    class EconomyHandler(http.server.BaseHTTPRequestHandler):
        def log_message(self, format: str, *args: Any) -> None:
            return

        def _send_json(self, status: int, body: dict[str, Any]) -> None:
            raw = json.dumps(body, sort_keys=True).encode("utf-8")
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(raw)))
            self.end_headers()
            self.wfile.write(raw)

        def _caller_from_headers(self, method: str, path: str, raw_body: bytes) -> dict[str, Any]:
            token = self.headers.get("X-CE-Token", "").strip().lower()
            requester = self.headers.get("X-CE-Requester", "").strip().lower()
            pop_msg = self.headers.get("X-CE-Pop-Msg", "").strip().lower()
            pop_sig = self.headers.get("X-CE-Pop-Sig", "").strip().lower()
            pop = None
            if pop_msg and pop_sig:
                pop = {
                    "pop_msg": pop_msg,
                    "pop_sig": pop_sig,
                    "method": method,
                    "path": path,
                    "body_sha256": hashlib.sha256(raw_body).hexdigest(),
                }
            return {"token": token, "requester": requester, "pop": pop}

        def do_GET(self) -> None:
            parsed = urllib.parse.urlsplit(self.path)
            if parsed.path == "/health":
                self._send_json(
                    200,
                    {"ok": True, "api": "economy.ledger", "version": "1.2.0", "node_id": identity.node_id},
                )
                return
            caller = self._caller_from_headers("GET", self.path, b"")
            try:
                if parsed.path == "/ops/balance":
                    ledger._require(caller, "economy.balance:read")
                    qs = urllib.parse.parse_qs(parsed.query)
                    acct = qs.get("account", [""])[0]
                    if not acct:
                        self._send_json(400, {"error": "InvalidRequest", "message": "account query param required"})
                        return
                    self._send_json(200, {"account": acct, "balance": ledger.balance_of(acct)})
                    return
                if parsed.path == "/ops/verify":
                    ledger._require(caller, "economy.ledger:read")
                    self._send_json(200, ledger.verify_integrity())
                    return
                self._send_json(404, {"error": "NotFound"})
            except LedgerError as exc:
                self._send_json(_http_status_for_error(exc.code), {"error": exc.code, "message": exc.message})

        def do_POST(self) -> None:
            try:
                length = int(self.headers.get("Content-Length", "0"))
            except ValueError:
                self._send_json(400, {"error": "InvalidContentLength"})
                return
            if length < 0 or length > 262144:
                self._send_json(413, {"error": "PayloadTooLarge"})
                return
            raw_body = self.rfile.read(length)
            try:
                body = json.loads(raw_body.decode("utf-8")) if raw_body else {}
            except ValueError:
                self._send_json(400, {"error": "InvalidJSON"})
                return
            if not isinstance(body, dict):
                self._send_json(400, {"error": "InvalidJSON", "message": "request body must be a JSON object"})
                return
            caller = self._caller_from_headers("POST", self.path, raw_body)
            try:
                if self.path == "/ops/worker/register":
                    row = ledger.register_worker(caller, body["node_id"])
                elif self.path == "/ops/attester/register":
                    row = ledger.register_attester(caller, body["node_id"])
                elif self.path == "/ops/mint":
                    row = ledger.mint_credits(caller, body["account"], body["amount"], body.get("reason", "deposit"))
                elif self.path == "/ops/escrow/lock":
                    row = ledger.lock_escrow(caller, body["client_account"], body["job_id"], body["max_credits"])
                elif self.path == "/ops/receipt/settle":
                    receipt = body["receipt"]
                    if not isinstance(receipt, dict):
                        self._send_json(400, {"error": "InvalidReceipt", "message": "receipt must be a JSON object"})
                        return
                    row = ledger.settle_receipt(caller, receipt)
                elif self.path == "/ops/escrow/slash":
                    row = ledger.slash_and_refund(caller, body["job_id"], body["worker_node_id"], body["reason"])
                elif self.path == "/ops/payout/approve":
                    row = ledger.approve_payout(
                        caller, body["worker_node_id"], body["credits"], body.get("rail", "mpesa-kes")
                    )
                else:
                    self._send_json(404, {"error": "NotFound"})
                    return
                self._send_json(200, {"ok": True, "row": row})
            except (KeyError, TypeError) as exc:
                self._send_json(400, {"error": "InvalidField", "message": str(exc)})
            except LedgerError as exc:
                self._send_json(_http_status_for_error(exc.code), {"error": exc.code, "message": exc.message})

    return EconomyHandler


def start_server(
    data_dir: Path,
    host: str = "127.0.0.1",
    port: int = 18945,
    allow_offline_local_revocation: bool = False,
) -> tuple[http.server.ThreadingHTTPServer, AppIdentity, AppMeshBroker, ComputeEconomyLedger]:
    data_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
    identity = AppIdentity("economy-ledger", data_dir / "iam")
    broker = AppMeshBroker(
        identity,
        state_dir=data_dir / "broker",
        allow_offline_local_revocation=allow_offline_local_revocation,
    )
    replay_cache = PopReplayCache(cache_path=data_dir / "pop-replay.json")
    auth = CeIamAuthorizer(
        identity,
        broker=broker,
        replay_cache=replay_cache,
        allow_offline_local_revocation=allow_offline_local_revocation,
    )
    ledger = ComputeEconomyLedger(
        journal_path=data_dir / "ledger.jsonl",
        authorizer=auth,
        ledger_identity=identity,
    )
    srv = http.server.ThreadingHTTPServer((host, port), make_handler(ledger, identity))
    return srv, identity, broker, ledger


def main(argv: Optional[list[str]] = None) -> int:
    parser = argparse.ArgumentParser(description="Run capability-gated economy.ledger reference service")
    parser.add_argument("--data-dir", type=Path, default=Path.home() / ".local/state/defab-economy")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=18945)
    parser.add_argument("--offline-local-revocation", action="store_true")
    args = parser.parse_args(argv)
    srv, identity, _, _ = start_server(
        args.data_dir,
        host=args.host,
        port=args.port,
        allow_offline_local_revocation=args.offline_local_revocation,
    )
    print(
        json.dumps(
            {
                "event": "listening",
                "api": "economy.ledger",
                "node_id": identity.node_id,
                "url": f"http://{args.host}:{srv.server_address[1]}",
            }
        ),
        flush=True,
    )
    try:
        srv.serve_forever()
    except KeyboardInterrupt:
        pass
    finally:
        srv.server_close()
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
