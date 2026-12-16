"""App-level CE-Net Capability Mesh ("Tailscale for Individual Applications").

Hardened against scrutiny defects (w8):
- Cryptographic full-chain ancestry revocation: decodes EVERY link (issuer, nonce) directly
  from the signed capability token via `ce-iam policy inspect --json <token>` — NEVER trusts
  caller-supplied dict keys (immune to stripped dicts and arbitrary N-level attenuation).
- Strictly fail-closed `ce-iam verify`: requires `returncode == 0` AND JSON `authorized is True`.
  Uses `--fail-closed` on-chain revocation checks by default unless an explicit offline-local
  mode is requested (which still enforces the persisted local revocation store across all links).
- Durable, locked state: `AppMeshBroker` persists revocations (`revocations.json`) and its
  SHA-256 hash-chained audit log (`audit.jsonl`) to `state_dir` under `RLock` + `fcntl.flock`,
  reloading and verifying integrity on startup.
- Real Ed25519 signing/verification directly bound to `ce-iam`'s `identity/node.key` (whose raw
  public key equals the 64-hex `node_id`).
"""

from __future__ import annotations

from contextlib import contextmanager
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import threading
import time
from typing import Any, Iterator, Optional, Union

from cryptography.exceptions import InvalidSignature
from cryptography.hazmat.primitives.asymmetric.ed25519 import (
    Ed25519PrivateKey,
    Ed25519PublicKey,
)
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
HEX128_RE = re.compile(r"^[0-9a-f]{128}$")
HEX_TOKEN_RE = re.compile(r"^[0-9a-fA-F]{80,32000}$")


def find_ce_iam() -> str:
    for candidate in (
        shutil.which("ce-iam"),
        str(Path.home() / ".local/bin/ce-iam"),
        "/usr/local/bin/ce-iam",
    ):
        if candidate and Path(candidate).is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise FileNotFoundError("ce-iam binary not found")


def atomic_write_json(path: Path, obj: Any, mode: int = 0o600) -> None:
    path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    tmp = path.with_name(f".{path.name}.{secrets.token_hex(6)}.tmp")
    raw = json.dumps(obj, sort_keys=True, indent=2).encode("utf-8")
    with tmp.open("xb") as f:
        f.write(raw)
        f.flush()
        os.fsync(f.fileno())
    tmp.chmod(mode)
    tmp.replace(path)


def parse_verify_json(returncode: int, stdout: str) -> tuple[bool, Any]:
    """Strictly fail-closed parser for `ce-iam verify --json` output.

    Real `ce-iam verify --json` emits `{"authorized": true}` or `{"authorized": false}`.
    Returns True ONLY when returncode == 0 AND parsed JSON has `authorized is True`.
    """
    if returncode != 0:
        try:
            return False, json.loads(stdout) if stdout.strip() else stdout.strip()
        except ValueError:
            return False, stdout.strip()
    if not stdout.strip():
        return False, "empty_verify_output"
    try:
        payload = json.loads(stdout)
    except ValueError:
        return False, "invalid_verify_json"
    if not isinstance(payload, dict):
        return False, "non_object_verify_json"
    authorized = payload.get("authorized") is True
    return authorized, payload


def inspect_token_links(token: str, ce_iam: Optional[str] = None) -> list[dict[str, Any]]:
    """Decode all links directly from the signed capability token (never trust caller dicts)."""
    if not isinstance(token, str) or not HEX_TOKEN_RE.fullmatch(token):
        raise ValueError("Invalid capability token format")
    binary = ce_iam or find_ce_iam()
    proc = subprocess.run(
        [binary, "policy", "inspect", "--json", token],
        capture_output=True,
        text=True,
        timeout=15,
    )
    if proc.returncode != 0:
        raise ValueError(f"Failed to decode capability token: {proc.stderr.strip()}")
    parsed = json.loads(proc.stdout)
    links = parsed.get("links")
    if not isinstance(links, list) or not links:
        raise ValueError("Capability token contains no links")
    out: list[dict[str, Any]] = []
    for link in links:
        issuer = link.get("issuer")
        nonce = link.get("nonce")
        if not isinstance(issuer, str) or not HEX64_RE.fullmatch(issuer):
            raise ValueError("Malformed link issuer in token")
        if type(nonce) is not int or nonce < 0:
            raise ValueError("Malformed link nonce in token")
        out.append(
            {
                "issuer": issuer,
                "audience": link.get("audience"),
                "nonce": nonce,
                "not_after": link.get("not_after"),
                "abilities": link.get("abilities", []),
                "resource": link.get("resource"),
            }
        )
    return out


def verify_ed25519_sig(node_id_hex: str, message: bytes, sig_hex: str) -> bool:
    """Verify a real Ed25519 signature against a 64-hex `ce-iam` node_id (raw public key)."""
    if not isinstance(node_id_hex, str) or not HEX64_RE.fullmatch(node_id_hex):
        return False
    if not isinstance(sig_hex, str) or not HEX128_RE.fullmatch(sig_hex):
        return False
    try:
        pub = Ed25519PublicKey.from_public_bytes(bytes.fromhex(node_id_hex))
        pub.verify(bytes.fromhex(sig_hex), message)
        return True
    except (ValueError, InvalidSignature):
        return False


class AppIdentity:
    """Isolated Ed25519 identity for a single application, laptop worker, or cell service."""

    def __init__(self, name: str, data_dir: Path, ce_iam: Optional[str] = None) -> None:
        self.name = name
        self.data_dir = Path(data_dir)
        self.data_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        self.ce_iam = ce_iam or find_ce_iam()
        self.node_id = self._whoami()
        self._verify_key_binding()

    def _run(self, *args: str, timeout: int = 15) -> str:
        out = subprocess.check_output(
            [self.ce_iam, "--data-dir", str(self.data_dir), *args],
            stderr=subprocess.PIPE,
            timeout=timeout,
        )
        return out.decode("utf-8").strip()

    def _whoami(self) -> str:
        node = self._run("whoami")
        if not HEX64_RE.fullmatch(node):
            raise ValueError(f"Invalid node_id from ce-iam for {self.name}: {node!r}")
        return node

    def _private_key(self) -> Ed25519PrivateKey:
        key_path = self.data_dir / "identity/node.key"
        seed = key_path.read_bytes()
        if len(seed) != 32:
            raise ValueError(f"Expected 32-byte Ed25519 seed in {key_path}")
        return Ed25519PrivateKey.from_private_bytes(seed)

    def _verify_key_binding(self) -> None:
        pub_hex = self._private_key().public_key().public_bytes(Encoding.Raw, PublicFormat.Raw).hex()
        if pub_hex != self.node_id:
            raise ValueError("Ed25519 node.key public key does not match ce-iam whoami")

    def sign_ed25519(self, message: bytes) -> str:
        """Sign arbitrary bytes directly with this identity's Ed25519 private key."""
        return self._private_key().sign(message).hex()

    def mint_app_grant(
        self,
        audience_node_id: str,
        actions: list[str],
        resource_node_id: Optional[str] = None,
        expires_in: int = 3600,
        allowed_ports: Optional[list[int]] = None,
        max_cpu: Optional[int] = None,
        max_mem_mb: Optional[int] = None,
        max_credits: Optional[int] = None,
        parent_token: Optional[str] = None,
        nonce: Optional[int] = None,
    ) -> dict[str, Any]:
        """Mint or attenuate a per-app capability token using real ce-iam Ed25519 signing."""
        if not HEX64_RE.fullmatch(audience_node_id):
            raise ValueError("audience_node_id must be 64-hex")
        if not actions:
            raise ValueError("actions must be non-empty")
        target = resource_node_id or self.node_id
        if target != "*" and not HEX64_RE.fullmatch(target):
            raise ValueError("resource_node_id must be 64-hex or '*'")
        grant_nonce = nonce if nonce is not None else (1 + secrets.randbelow(2**52 - 1))
        cmd = [
            "grant",
            "--to", audience_node_id,
            "--resource", target,
            "--expires-in", str(expires_in),
            "--nonce", str(grant_nonce),
        ]
        for action in actions:
            cmd.extend(["--action", action])
        for port in (allowed_ports if allowed_ports is not None else [7700]):
            cmd.extend(["--allowed-port", str(port)])
        if max_cpu is not None:
            cmd.extend(["--max-cpu", str(max_cpu)])
        if max_mem_mb is not None:
            cmd.extend(["--max-mem-mb", str(max_mem_mb)])
        if max_credits is not None:
            cmd.extend(["--max-credits", str(max_credits)])
        if parent_token is not None:
            cmd.extend(["--parent", parent_token])
        token = self._run(*cmd)
        if not HEX_TOKEN_RE.fullmatch(token):
            raise ValueError("Unexpected ce-iam token format")
        return {
            "issuer": self.node_id,
            "audience": audience_node_id,
            "resource": target,
            "actions": list(actions),
            "allowed_ports": list(allowed_ports if allowed_ports is not None else [7700]),
            "max_cpu": max_cpu,
            "max_mem_mb": max_mem_mb,
            "max_credits": max_credits,
            "nonce": grant_nonce,
            "expires_in": expires_in,
            "issued_at": int(time.time()),
            "attenuated": parent_token is not None,
            "token": token,
            "token_sha256": hashlib.sha256(token.encode("ascii")).hexdigest(),
        }

    def sign_pop(
        self,
        action: str,
        target_node_id: str,
        method: str = "POST",
        path: str = "/cell/call",
        body: bytes = b"",
    ) -> dict[str, str]:
        """Create a bound Proof-of-Possession (ce-pop-v1) proving key ownership for one call."""
        body_sha = hashlib.sha256(body).hexdigest()
        proc = subprocess.run(
            [
                self.ce_iam,
                "--data-dir", str(self.data_dir),
                "sign",
                "--action", action,
                "--on-node", target_node_id,
                "--method", method,
                "--path", path,
                "--body-file", "-",
            ],
            input=body,
            capture_output=True,
            check=True,
            timeout=15,
        )
        parsed = json.loads(proc.stdout.decode("utf-8"))
        return {
            "pop_msg": parsed.get("pop_msg") or parsed.get("msg_hex") or parsed["msg"],
            "pop_sig": parsed.get("pop_sig") or parsed.get("sig_hex") or parsed["sig"],
            "body_sha256": body_sha,
            "method": method,
            "path": path,
        }

    def verify_grant(
        self,
        token: str,
        requester_node_id: str,
        action: str,
        on_node: Optional[str] = None,
        pop: Optional[dict[str, str]] = None,
        revoked_entries: Optional[set[tuple[str, int]]] = None,
        allow_offline_local_revocation: bool = False,
    ) -> dict[str, Any]:
        """Fail-closed capability verification across the ENTIRE cryptographic token chain.

        1. Decodes ALL links from the signed token (`ce-iam policy inspect --json`) — never
           trusting caller-supplied metadata — and rejects immediately if ANY ancestor
           `(issuer, nonce)` appears in `revoked_entries`.
        2. Calls `ce-iam verify --json` (with `--fail-closed` unless `allow_offline_local_revocation`
           is explicitly True) and requires `returncode == 0` AND `authorized is True`.
        """
        try:
            links = inspect_token_links(token, ce_iam=self.ce_iam)
        except (ValueError, subprocess.SubprocessError) as exc:
            return {"allowed": False, "returncode": 1, "reason": f"invalid_token:{exc}"}

        if revoked_entries:
            for depth_idx, link in enumerate(links):
                pair = (link["issuer"], link["nonce"])
                if pair in revoked_entries:
                    return {
                        "allowed": False,
                        "returncode": 1,
                        "reason": f"revoked_ancestor:depth={depth_idx}:issuer={pair[0][:12]}:nonce={pair[1]}",
                    }

        target = on_node or self.node_id
        cmd = [
            self.ce_iam,
            "--data-dir", str(self.data_dir),
            "verify",
            "--token", token,
            "--requester", requester_node_id,
            "--action", action,
            "--on-node", target,
            "--json",
        ]
        if allow_offline_local_revocation:
            cmd.append("--no-revocation-check")
        else:
            cmd.append("--fail-closed")
        if pop is not None:
            cmd.extend([
                "--pop-msg", pop["pop_msg"],
                "--pop-sig", pop["pop_sig"],
                "--pop-bound",
                "--pop-method", pop["method"],
                "--pop-path", pop["path"],
                "--pop-body-sha256", pop["body_sha256"],
            ])
        proc = subprocess.run(cmd, capture_output=True, text=True, timeout=15)
        allowed, detail = parse_verify_json(proc.returncode, proc.stdout)
        if not allowed and not detail and proc.stderr.strip():
            detail = proc.stderr.strip()
        return {
            "allowed": allowed,
            "returncode": proc.returncode,
            "chain_depth": len(links),
            "detail": detail,
        }


class AppMeshBroker:
    """Durable, locked per-app capability broker with full-chain cryptographic revocation."""

    APP_PROFILES: dict[str, dict[str, Any]] = {
        "defab.llm": {
            "actions": ["tunnel", "defab.llm:infer", "machine.stats:read"],
            "allowed_ports": [19655],
            "max_cpu": 4,
            "max_mem_mb": 4096,
            "ttl_s": 43200,
        },
        "defab.compute": {
            "actions": ["compute.job:health", "compute.job:run", "machine.stats:read"],
            "allowed_ports": [7700],
            "max_cpu": 2,
            "max_mem_mb": 2048,
            "ttl_s": 43200,
        },
        "stranger.wasm": {
            "actions": ["box.run:start", "box.run:call", "box.run:stop", "box.meter:read"],
            "allowed_ports": [7700],
            "max_cpu": 1,
            "max_mem_mb": 256,
            "max_credits": 1000,
            "ttl_s": 3600,
        },
        "economy.worker": {
            "actions": ["economy.receipt:submit", "economy.balance:read"],
            "allowed_ports": [7700],
            "max_credits": 100000,
            "ttl_s": 43200,
        },
    }

    def __init__(
        self,
        controller: AppIdentity,
        state_dir: Optional[Path] = None,
        allow_offline_local_revocation: bool = False,
    ) -> None:
        self.controller = controller
        self.state_dir = Path(state_dir) if state_dir is not None else (controller.data_dir / "app-mesh-state")
        self.state_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        self.allow_offline_local_revocation = allow_offline_local_revocation
        self._lock = threading.RLock()
        self._revocations_path = self.state_dir / "revocations.json"
        self._audit_path = self.state_dir / "audit.jsonl"
        self._lock_path = self.state_dir / ".broker.lock"
        self.revoked_entries: set[tuple[str, int]] = set()
        self.audit_chain: list[dict[str, Any]] = []
        self._head_hash = "0" * 64
        self._load_state()

    @contextmanager
    def _locked(self) -> Iterator[None]:
        with self._lock:
            self._lock_path.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
            with self._lock_path.open("a+") as lf:
                fcntl.flock(lf.fileno(), fcntl.LOCK_EX)
                try:
                    yield
                finally:
                    fcntl.flock(lf.fileno(), fcntl.LOCK_UN)

    def _sync_from_disk_locked(self) -> None:
        """Reload revocations and any newly appended audit rows from disk (caller MUST hold _locked)."""
        if self._revocations_path.is_file():
            raw = json.loads(self._revocations_path.read_text(encoding="utf-8"))
            if not isinstance(raw, list):
                raise ValueError("Corrupted revocations.json: expected list")
            loaded: set[tuple[str, int]] = set()
            for item in raw:
                issuer = item.get("issuer")
                nonce = item.get("nonce")
                if not isinstance(issuer, str) or not HEX64_RE.fullmatch(issuer) or type(nonce) is not int:
                    raise ValueError("Corrupted revocation entry")
                loaded.add((issuer, nonce))
            self.revoked_entries = loaded

        if self._audit_path.is_file():
            lines = [ln for ln in self._audit_path.read_text(encoding="utf-8").splitlines() if ln.strip()]
            if len(lines) < len(self.audit_chain):
                raise ValueError(
                    f"Corrupted audit chain: truncated on disk ({len(lines)} < {len(self.audit_chain)})"
                )
            if len(lines) > len(self.audit_chain):
                prev = self._head_hash
                start_idx = len(self.audit_chain) + 1
                for offset, line in enumerate(lines[len(self.audit_chain):]):
                    idx = start_idx + offset
                    row = json.loads(line)
                    if row.get("seq") != idx or row.get("prev") != prev:
                        raise ValueError(f"Corrupted audit chain at seq {idx}")
                    check = {k: v for k, v in row.items() if k != "hash"}
                    digest = hashlib.sha256(
                        json.dumps(check, sort_keys=True, separators=(",", ":")).encode("utf-8")
                    ).hexdigest()
                    if digest != row.get("hash"):
                        raise ValueError(f"Tampered audit row at seq {idx}")
                    self.audit_chain.append(row)
                    prev = digest
                self._head_hash = prev

    def _load_state(self) -> None:
        with self._locked():
            self._sync_from_disk_locked()

    def current_revocations(self) -> set[tuple[str, int]]:
        """Return a fresh snapshot of persisted revocations (reloaded under flock)."""
        with self._locked():
            self._sync_from_disk_locked()
            return set(self.revoked_entries)

    def _persist_revocations(self) -> None:
        items = [{"issuer": i, "nonce": n} for (i, n) in sorted(self.revoked_entries)]
        atomic_write_json(self._revocations_path, items)

    def _append_audit(self, kind: str, record: dict[str, Any]) -> dict[str, Any]:
        # Always sync head seq/hash from disk under flock before appending so multi-writer
        # processes never fork audit.jsonl.
        self._sync_from_disk_locked()
        entry = {
            "seq": len(self.audit_chain) + 1,
            "at": int(time.time()),
            "kind": kind,
            "prev": self._head_hash,
            "record": record,
        }
        canonical = json.dumps(entry, sort_keys=True, separators=(",", ":")).encode("utf-8")
        digest = hashlib.sha256(canonical).hexdigest()
        entry["hash"] = digest
        with self._audit_path.open("a", encoding="utf-8") as f:
            f.write(json.dumps(entry, sort_keys=True) + "\n")
            f.flush()
            os.fsync(f.fileno())
        self._head_hash = digest
        self.audit_chain.append(entry)
        return entry

    def issue_profile_grant(
        self,
        app_profile: str,
        app_identity: AppIdentity,
        target_laptop: AppIdentity,
        extra_actions: Optional[list[str]] = None,
    ) -> dict[str, Any]:
        if app_profile not in self.APP_PROFILES:
            raise ValueError(f"Unknown app profile: {app_profile}")
        prof = self.APP_PROFILES[app_profile]
        actions = list(prof["actions"]) + (list(extra_actions) if extra_actions else [])
        grant = target_laptop.mint_app_grant(
            audience_node_id=app_identity.node_id,
            actions=actions,
            resource_node_id=target_laptop.node_id,
            expires_in=prof["ttl_s"],
            allowed_ports=prof["allowed_ports"],
            max_cpu=prof.get("max_cpu"),
            max_mem_mb=prof.get("max_mem_mb"),
            max_credits=prof.get("max_credits"),
        )
        grant["profile"] = app_profile
        grant["app_name"] = app_identity.name
        with self._locked():
            self._append_audit(
                "grant",
                {
                    "profile": app_profile,
                    "app": app_identity.name,
                    "issuer": target_laptop.node_id,
                    "audience": app_identity.node_id,
                    "resource": target_laptop.node_id,
                    "actions": actions,
                    "nonce": grant["nonce"],
                    "token_sha256": grant["token_sha256"],
                },
            )
        return grant

    def attenuate_grant(
        self,
        holder: AppIdentity,
        parent_grant: dict[str, Any],
        sub_app: AppIdentity,
        narrowed_actions: list[str],
        expires_in: int = 900,
        max_cpu: Optional[int] = None,
        max_mem_mb: Optional[int] = None,
        max_credits: Optional[int] = None,
    ) -> dict[str, Any]:
        """Sub-delegate an attenuated capability (can only narrow ceilings, never widen)."""
        eff_cpu = parent_grant.get("max_cpu") if max_cpu is None else max_cpu
        eff_mem = parent_grant.get("max_mem_mb") if max_mem_mb is None else max_mem_mb
        eff_credits = parent_grant.get("max_credits") if max_credits is None else max_credits
        grant = holder.mint_app_grant(
            audience_node_id=sub_app.node_id,
            actions=narrowed_actions,
            resource_node_id=parent_grant["resource"],
            expires_in=expires_in,
            allowed_ports=parent_grant["allowed_ports"],
            max_cpu=eff_cpu,
            max_mem_mb=eff_mem,
            max_credits=eff_credits,
            parent_token=parent_grant["token"],
        )
        grant["profile"] = parent_grant.get("profile", "attenuated") + ":attenuated"
        with self._locked():
            self._append_audit(
                "attenuate",
                {
                    "issuer": holder.node_id,
                    "nonce": grant["nonce"],
                    "audience": sub_app.node_id,
                    "actions": narrowed_actions,
                },
            )
        return grant

    def revoke(self, issuer_node_id: str, nonce: int, reason: str = "operator-revoke") -> None:
        """Persist revocation of `(issuer_node_id, nonce)`. Reloads & merges under flock."""
        if not HEX64_RE.fullmatch(issuer_node_id):
            raise ValueError("issuer_node_id must be 64-hex")
        if type(nonce) is not int or nonce < 0:
            raise ValueError("nonce must be non-negative int")
        with self._locked():
            self._sync_from_disk_locked()
            self.revoked_entries.add((issuer_node_id, nonce))
            self._persist_revocations()
            self._append_audit(
                "revoke",
                {"issuer": issuer_node_id, "nonce": nonce, "reason": reason},
            )

    def revoke_grant(self, grant: Union[str, dict[str, Any]], reason: str = "operator-revoke") -> None:
        """Revoke the leaf `(issuer, nonce)` decoded cryptographically from a token or grant dict."""
        token = grant if isinstance(grant, str) else grant.get("token", "")
        links = inspect_token_links(token, ce_iam=self.controller.ce_iam)
        leaf = links[-1]
        self.revoke(leaf["issuer"], leaf["nonce"], reason=reason)

    def authorize_call(
        self,
        target_laptop: AppIdentity,
        caller_app: AppIdentity,
        grant_or_token: Union[str, dict[str, Any]],
        action: str,
        body: bytes = b"",
        require_pop: bool = True,
    ) -> dict[str, Any]:
        """Fail-closed per-app authorization using ONLY the signed token string + bound PoP."""
        token = grant_or_token if isinstance(grant_or_token, str) else grant_or_token.get("token", "")
        if not isinstance(token, str) or not token:
            return {"allowed": False, "reason": "missing_token"}

        pop = None
        if require_pop:
            pop = caller_app.sign_pop(action=action, target_node_id=target_laptop.node_id, body=body)

        revoked_snapshot = self.current_revocations()

        res = target_laptop.verify_grant(
            token=token,
            requester_node_id=caller_app.node_id,
            action=action,
            on_node=target_laptop.node_id,
            pop=pop,
            revoked_entries=revoked_snapshot,
            allow_offline_local_revocation=self.allow_offline_local_revocation,
        )
        with self._locked():
            self._append_audit(
                "admit" if res["allowed"] else "deny",
                {
                    "action": action,
                    "caller": caller_app.node_id,
                    "resource": target_laptop.node_id,
                    "allowed": res["allowed"],
                    "reason": res.get("reason", ""),
                },
            )
        return res

    def verify_audit_chain(self) -> tuple[bool, int]:
        with self._locked():
            self._sync_from_disk_locked()
            prev = "0" * 64
            for idx, row in enumerate(self.audit_chain, start=1):
                if row["seq"] != idx or row["prev"] != prev:
                    return False, idx
                check = {k: v for k, v in row.items() if k != "hash"}
                digest = hashlib.sha256(
                    json.dumps(check, sort_keys=True, separators=(",", ":")).encode("utf-8")
                ).hexdigest()
                if digest != row["hash"]:
                    return False, idx
                prev = digest
            return True, len(self.audit_chain)
