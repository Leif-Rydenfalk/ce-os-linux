"""App-level CE-Net Capability Mesh ("Tailscale for Individual Applications").

Unlike device-level VPNs where any process on host A can reach host B, every application
on every Defab laptop gets its own Ed25519 identity and a narrow, attenuated `ce-iam`
capability chain binding:
  - exact app ops (--action <api>:<op>)
  - exact target laptop (--resource <64-hex-node-id>)
  - exact door port (--allowed-port 7700)
  - resource ceilings (--max-cpu, --max-mem-mb, --max-credits)
  - short TTL (--expires-in) and unique revocation nonce (--nonce)
  - bound Proof-of-Possession (ce-iam sign + ce-iam verify --pop-bound --fail-closed)
"""

from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import time
from typing import Any, Optional

HEX64_RE = re.compile(r"^[0-9a-f]{64}$")
HEX_TOKEN_RE = re.compile(r"^[0-9a-fA-F]{80,24000}$")


def find_ce_iam() -> str:
    for candidate in (
        shutil.which("ce-iam"),
        str(Path.home() / ".local/bin/ce-iam"),
        "/usr/local/bin/ce-iam",
    ):
        if candidate and Path(candidate).is_file() and os.access(candidate, os.X_OK):
            return candidate
    raise FileNotFoundError("ce-iam binary not found")


class AppIdentity:
    """Isolated Ed25519 identity for a single application or laptop worker."""

    def __init__(self, name: str, data_dir: Path, ce_iam: Optional[str] = None) -> None:
        self.name = name
        self.data_dir = Path(data_dir)
        self.data_dir.mkdir(parents=True, exist_ok=True, mode=0o700)
        self.ce_iam = ce_iam or find_ce_iam()
        self.node_id = self._whoami()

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
        revoked_nonces: Optional[set[int]] = None,
        grant_nonce: Optional[int] = None,
        check_onchain_revocation: bool = False,
    ) -> dict[str, Any]:
        """Fail-closed capability verification (chain + action + node + PoP + local/mesh revocation)."""
        if revoked_nonces is not None and grant_nonce is not None and grant_nonce in revoked_nonces:
            return {"allowed": False, "reason": f"revoked_nonce:{grant_nonce}"}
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
        if not check_onchain_revocation:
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
        try:
            payload = json.loads(proc.stdout) if proc.stdout.strip() else {}
        except ValueError:
            payload = {}
        allowed = proc.returncode == 0 and payload.get("allowed", payload.get("ok", True)) is not False
        if proc.returncode != 0:
            allowed = False
        return {
            "allowed": allowed,
            "returncode": proc.returncode,
            "detail": payload if payload else (proc.stderr.strip() or proc.stdout.strip()),
        }


class AppMeshBroker:
    """Manages per-app capability policies, attenuation, revocation, and hash-chained audit logs."""

    # Standard least-privilege capability profiles for Defab 50-laptop apps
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

    def __init__(self, controller: AppIdentity) -> None:
        self.controller = controller
        self.revoked_nonces: set[int] = set()
        self.grants_by_nonce: dict[int, dict[str, Any]] = {}
        self.audit_chain: list[dict[str, Any]] = []
        self._head_hash = "0" * 64

    def _append_audit(self, kind: str, record: dict[str, Any]) -> dict[str, Any]:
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
        # Target laptop mints the capability scoped exclusively to its own resource node_id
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
        self.grants_by_nonce[grant["nonce"]] = grant
        self._append_audit(
            "grant",
            {
                "profile": app_profile,
                "app": app_identity.name,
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
        grant["parent_nonce"] = parent_grant["nonce"]
        self.grants_by_nonce[grant["nonce"]] = grant
        self._append_audit(
            "attenuate",
            {
                "parent_nonce": parent_grant["nonce"],
                "nonce": grant["nonce"],
                "audience": sub_app.node_id,
                "actions": narrowed_actions,
            },
        )
        return grant

    def revoke(self, nonce: int, reason: str = "operator-revoke") -> None:
        self.revoked_nonces.add(nonce)
        self._append_audit("revoke", {"nonce": nonce, "reason": reason})

    def authorize_call(
        self,
        target_laptop: AppIdentity,
        caller_app: AppIdentity,
        grant: dict[str, Any],
        action: str,
        body: bytes = b"",
        require_pop: bool = True,
    ) -> dict[str, Any]:
        """Fail-closed per-app authorization check with optional bound PoP."""
        # Check both leaf nonce and parent nonce if attenuated
        for n in (grant.get("nonce"), grant.get("parent_nonce")):
            if n is not None and n in self.revoked_nonces:
                res = {"allowed": False, "reason": f"revoked_nonce:{n}"}
                self._append_audit("deny", {"action": action, "caller": caller_app.node_id, "reason": res["reason"]})
                return res
        pop = None
        if require_pop:
            pop = caller_app.sign_pop(action=action, target_node_id=target_laptop.node_id, body=body)
        res = target_laptop.verify_grant(
            token=grant["token"],
            requester_node_id=caller_app.node_id,
            action=action,
            on_node=target_laptop.node_id,
            pop=pop,
            revoked_nonces=self.revoked_nonces,
            grant_nonce=grant.get("nonce"),
        )
        self._append_audit(
            "admit" if res["allowed"] else "deny",
            {"action": action, "caller": caller_app.node_id, "resource": target_laptop.node_id, "allowed": res["allowed"]},
        )
        return res

    def verify_audit_chain(self) -> tuple[bool, int]:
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
