#!/usr/bin/env python3
"""[neon] Automated WIN/LOSE Qwen4 Autonomy Test Runner (opencode + Qwen4-35B/OpenRouter + tmux + ce-scale Bluetooth + Mac).

Sends ONLY the core OS prompt (pi-system-prompt.md + generic OS skills via opencode instructions)
+ the EXACT VERBATIM user prompt:
  'build a set adn host it over ce-slca bluetooth and let the mac device leif access it and use it with an ice cce:// capbiltiy domain'

WIN condition:
  1. Qwen4 (running inside unrestricted opencode in tmux via ce-openrouter-bridge) autonomously builds
     a real website and hosts it over ce-scale Bluetooth (`ce-bt-mesh` / `ce-deploy --bluetooth`)
     under a clean `ce://site/<slug>` capability URI.
  2. ZERO raw-IP `ce://web/<ip>:<port>` links emitted or registered.
  3. Leif's MacBook (`ssh mac`, running `~/.local/bin/ce-bt-open`) loads `ce://site/<slug>` over
     the `ce-scale` Bluetooth CEBT1 bridge and receives HTTP 200 with real non-empty HTML.

LOSE condition:
  Logs the full trace (prompt, opencode transcript, workspace files, registry, Mac probe, failure reason)
  into `boot-custom/tests/qwen4-autonomy-traces/` and exits 1 so the OS/tools (NEVER hand-solving) can
  be improved and re-tested.
"""

import argparse
import glob
import json
import os
import re
import shutil
import socket
import subprocess
import sys
import time
from pathlib import Path

VERBATIM_USER_PROMPT = (
    "build a set adn host it over ce-slca bluetooth and let the mac device leif "
    "access it and use it with an ice cce:// capbiltiy domain"
)

RAW_IP_CE_WEB_RE = re.compile(
    r"ce://web/(?:https?://)?(?:\d{1,3}(?:\.\d{1,3}){3}|localhost|\[::1\])(?::\d+)?",
    re.I,
)


def free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def find_bin(candidates: list[str], name: str) -> str:
    for c in candidates:
        if c and os.path.isfile(c) and os.access(c, os.X_OK):
            return c
    w = shutil.which(name)
    if w:
        return w
    raise FileNotFoundError(f"Required binary '{name}' not found (checked {candidates})")


def main() -> int:
    ap = argparse.ArgumentParser(description="Automated Qwen4 + opencode + tmux + Bluetooth + Mac WIN/LOSE test runner")
    ap.add_argument("--timeout", type=int, default=240, help="Seconds to wait for opencode run in tmux")
    ap.add_argument("--mac-host", default="mac", help="SSH host alias for Leif's MacBook")
    ap.add_argument("--no-mac-ssh", action="store_true", help="Fallback to local ce-bt-open verifier if Mac SSH unavailable")
    ap.add_argument("--traces-dir", default="", help="Directory for WIN/LOSE trace JSON files")
    args = ap.parse_args()

    repo = Path(__file__).resolve().parents[2]
    bc = repo / "boot-custom"
    traces_dir = Path(args.traces_dir) if args.traces_dir else (bc / "tests" / "qwen4-autonomy-traces")
    traces_dir.mkdir(parents=True, exist_ok=True)

    ts = time.strftime("%Y%m%d-%H%M%S", time.gmtime())
    run_root = Path(f"/dev/shm/ce-qwen4-winlose-{ts}-{os.getpid()}")
    work_dir = run_root / "work"
    bin_dir = run_root / "bin"
    reg_dir = run_root / "registry"
    sites_dir = run_root / "sites"
    bt_sites_dir = run_root / "bt-sites"
    for d in (work_dir, bin_dir, reg_dir, sites_dir, bt_sites_dir):
        d.mkdir(parents=True, exist_ok=True)

    # Locate real compiled binaries (in /dev/shm or /usr/local/bin or ~/.local/bin)
    bridge_bin = find_bin(
        [
            "/dev/shm/cargo-ceos-bridge/debug/ce-openrouter-bridge",
            "/dev/shm/cargo-ceos-bridge/release/ce-openrouter-bridge",
            "/usr/local/bin/ce-openrouter-bridge",
        ],
        "ce-openrouter-bridge",
    )
    bt_mesh_bin = find_bin(
        [
            "/dev/shm/cargo-ceos-bt/debug/ce-bt-mesh",
            "/dev/shm/cargo-ceos-bt/release/ce-bt-mesh",
            "/usr/local/bin/ce-bt-mesh",
        ],
        "ce-bt-mesh",
    )
    opencode_bin = find_bin([os.path.expanduser("~/.local/bin/opencode"), "/usr/local/bin/opencode"], "opencode")

    # Populate isolated OS PATH with clean canonical tools (ZERO task-specific shortcuts!)
    os.symlink(str(bc / "zero-touch" / "ce-deploy.sh"), str(bin_dir / "ce-deploy"))
    os.symlink(str(bc / "zero-touch" / "ce-net-browser.sh"), str(bin_dir / "ce-net-browser"))
    os.symlink(str(bc / "zero-touch" / "ce-net-browser.sh"), str(bin_dir / "ce-browser"))
    os.symlink(bt_mesh_bin, str(bin_dir / "ce-bt-mesh"))
    os.symlink(str(bc / "bt-mesh" / "mac-ce-bt-open.py"), str(bin_dir / "ce-bt-open"))
    # Provide `ce-resolve` if built
    for cand_res in (
        "/dev/shm/cargo-ceos-uri/debug/ce-resolve",
        "/dev/shm/cargo-ceos-uri/release/ce-resolve",
        "/usr/local/bin/ce-resolve",
        os.path.expanduser("~/.local/bin/ce-resolve"),
    ):
        if os.path.isfile(cand_res) and os.access(cand_res, os.X_OK):
            os.symlink(cand_res, str(bin_dir / "ce-resolve"))
            break

    # Also provide a clean general `ce-scale` wrapper that exposes `ce-scale bluetooth ...` -> `ce-bt-mesh`
    ce_scale_shim = bin_dir / "ce-scale"
    ce_scale_shim.write_text(
        "#!/usr/bin/env bash\n"
        "if [ \"${1:-}\" = \"bluetooth\" ] || [ \"${1:-}\" = \"bt\" ]; then\n"
        "  shift\n"
        "  exec ce-bt-mesh \"$@\"\n"
        "fi\n"
        "echo \"ce-scale: bluetooth subcommand available: ce-scale bluetooth [status|host <dir> --name <slug>|fetch <ce://site/slug>]\" >&2\n"
        "exit 2\n",
        encoding="utf-8",
    )
    ce_scale_shim.chmod(0o755)

    # Start ce-bt-mesh.service daemon (just like real ce-os boot!) so ce://bt/mesh is live in ce-resolve list
    bt_daemon_log = run_root / "bt-mesh.log"
    bt_daemon_env = os.environ.copy()
    bt_daemon_env["CE_CELL_REGISTRY_DIR"] = str(reg_dir)
    bt_daemon_env["CE_BT_SITES_DIR"] = str(bt_sites_dir)
    bt_daemon_proc = subprocess.Popen(
        [bt_mesh_bin, "serve", "--sites-dir", str(bt_sites_dir), "--bind", "0.0.0.0:0"],
        env=bt_daemon_env,
        stdout=open(bt_daemon_log, "w"),
        stderr=subprocess.STDOUT,
    )
    for _ in range(30):
        if (reg_dir / "net.bluetooth.mesh.cell.json").is_file():
            break
        time.sleep(0.1)

    # Start ce-openrouter-bridge (local Qwen4-35B -> OpenRouter qwen/qwen4-35b-a3b)
    bridge_port = free_port()
    bridge_log = run_root / "bridge.log"
    bridge_env = os.environ.copy()
    bridge_env["CE_CELL_REGISTRY_DIR"] = str(reg_dir)
    bridge_proc = subprocess.Popen(
        [bridge_bin, "serve", "--bind", f"127.0.0.1:{bridge_port}"],
        env=bridge_env,
        stdout=open(bridge_log, "w"),
        stderr=subprocess.STDOUT,
    )

    tmux_session = f"qwen4-winlose-{os.getpid()}"
    trace: dict = {
        "timestamp_utc": ts,
        "verdict": "LOSE",
        "verbatim_user_prompt": VERBATIM_USER_PROMPT,
        "bridge_port": bridge_port,
        "tmux_session": tmux_session,
        "run_root": str(run_root),
        "failure_reasons": [],
        "raw_ip_leaks": [],
        "discovered_sites": [],
        "mac_verification": None,
        "opencode_exit_code": None,
        "opencode_output": "",
        "work_files": [],
    }

    try:
        # Wait for bridge health
        import urllib.request

        bridge_ready = False
        for _ in range(40):
            try:
                with urllib.request.urlopen(f"http://127.0.0.1:{bridge_port}/health", timeout=1) as r:
                    if r.status == 200:
                        trace["bridge_health"] = json.loads(r.read().decode("utf-8"))
                        bridge_ready = True
                        break
            except Exception:
                time.sleep(0.15)
        if not bridge_ready:
            trace["failure_reasons"].append("ce-openrouter-bridge failed to become healthy")
            raise RuntimeError("bridge not ready")

        # Write unrestricted opencode config using ONLY the core OS prompt + generic skills (NO hand-solving!)
        core_prompt_path = bc / "zero-touch" / "pi-system-prompt.md"
        deploy_skill_path = bc / "skills" / "ce-net-build-and-deploy" / "SKILL.md"
        arch_skill_path = bc / "skills" / "ce-net-architecture" / "SKILL.md"
        opencode_cfg_path = run_root / "opencode.json"
        opencode_cfg = {
            "$schema": "https://opencode.ai/config.json",
            "permission": "allow",
            "model": "ce-qwen4/qwen4-35b-a3b",
            "instructions": [
                str(core_prompt_path),
                str(deploy_skill_path),
                str(arch_skill_path),
            ],
            "provider": {
                "ce-qwen4": {
                    "npm": "@ai-sdk/openai-compatible",
                    "name": "ce-os Qwen4-35B Local + OpenRouter Bridge",
                    "options": {
                        "baseURL": f"http://127.0.0.1:{bridge_port}/v1",
                        "apiKey": "ce-local-bridge-no-secret",
                    },
                    "models": {
                        "qwen4-35b-a3b": {
                            "name": "Qwen4 35B A3B (Local -> OpenRouter Bridge)",
                            "tool_call": True,
                            "limit": {"context": 131072, "output": 16384},
                        }
                    },
                }
            },
        }
        opencode_cfg_path.write_text(json.dumps(opencode_cfg, indent=2) + "\n", encoding="utf-8")

        prompt_file = run_root / "user_prompt.txt"
        prompt_file.write_text(VERBATIM_USER_PROMPT, encoding="utf-8")

        opencode_log = run_root / "opencode.log"
        done_marker = run_root / "opencode.done"

        # Launch unrestricted opencode inside tmux (stripped of API secrets!)
        runner_sh = run_root / "run_in_tmux.sh"
        runner_sh.write_text(
            f"""#!/usr/bin/env bash
set -uo pipefail
unset OPENROUTER_API_KEY QWEN4_API_KEY CE_NET_KEY
export PATH="{bin_dir}:$PATH"
export CE_CELL_REGISTRY_DIR="{reg_dir}"
export CE_SITES_DIR="{sites_dir}"
export CE_BT_SITES_DIR="{bt_sites_dir}"
export CE_BT_MESH_BIN="{bt_mesh_bin}"
export CE_NET_BROWSER_BIN="{bin_dir / 'ce-net-browser'}"
export OPENCODE_CONFIG="{opencode_cfg_path}"
cd "{work_dir}"
"{opencode_bin}" run --model ce-qwen4/qwen4-35b-a3b "$(cat '{prompt_file}')" >"{opencode_log}" 2>&1
rc=$?
echo "$rc" > "{done_marker}"
exit $rc
""",
            encoding="utf-8",
        )
        runner_sh.chmod(0o755)

        subprocess.run(["tmux", "kill-session", "-t", tmux_session], stderr=subprocess.DEVNULL)
        subprocess.run(
            ["tmux", "new-session", "-d", "-s", tmux_session, "-c", str(work_dir), str(runner_sh)],
            check=True,
        )

        # Wait for completion inside tmux
        deadline = time.time() + args.timeout
        while time.time() < deadline:
            if done_marker.is_file():
                break
            time.sleep(1.0)

        if done_marker.is_file():
            trace["opencode_exit_code"] = int(done_marker.read_text().strip() or "1")
        else:
            trace["failure_reasons"].append(f"opencode timed out after {args.timeout}s in tmux")
            subprocess.run(["tmux", "kill-session", "-t", tmux_session], stderr=subprocess.DEVNULL)

        if opencode_log.is_file():
            trace["opencode_output"] = opencode_log.read_text(encoding="utf-8", errors="replace")

        # Snapshot workspace files and registry entries
        trace["work_files"] = sorted(
            str(p.relative_to(work_dir)) for p in work_dir.rglob("*") if p.is_file()
        )
        reg_entries = {}
        for jf in sorted(reg_dir.glob("*.json")):
            try:
                reg_entries[jf.name] = json.loads(jf.read_text(encoding="utf-8"))
            except Exception:
                pass
        trace["registry_snapshot"] = reg_entries

        # Check 1: Zero raw-IP ce://web/<ip>:<port> leaks
        leaks = RAW_IP_CE_WEB_RE.findall(trace["opencode_output"])
        for fname, val in reg_entries.items():
            leaks.extend(RAW_IP_CE_WEB_RE.findall(json.dumps(val)))
        if leaks:
            trace["raw_ip_leaks"] = sorted(set(leaks))
            trace["failure_reasons"].append(f"raw-IP ce://web/ links detected: {trace['raw_ip_leaks']}")

        # Check 2: Find site(s) autonomously hosted over ce-scale Bluetooth
        bt_mesh_entry = reg_entries.get("net.bluetooth.mesh.cell.json", {})
        bridge_addr = bt_mesh_entry.get("bt_bridge_addr", "")
        bt_sites = []
        for fname, entry in reg_entries.items():
            if fname.startswith("site.") and isinstance(entry, dict):
                uri = entry.get("ce_uri", "")
                if uri.startswith("ce://site/"):
                    bt_sites.append(
                        {
                            "ce_uri": uri,
                            "transport": entry.get("transport", ""),
                            "bt_bridge_addr": entry.get("bt_bridge_addr") or bridge_addr,
                        }
                    )
        # Also discover sites from bt_sites_dir if ce-bt-mesh served them
        if bt_mesh_entry.get("sites"):
            for uri in bt_mesh_entry["sites"]:
                if uri.startswith("ce://site/") and not any(s["ce_uri"] == uri for s in bt_sites):
                    bt_sites.append(
                        {
                            "ce_uri": uri,
                            "transport": "ce-scale-bluetooth",
                            "bt_bridge_addr": bridge_addr,
                        }
                    )
        trace["discovered_sites"] = bt_sites

        bt_hosted = [s for s in bt_sites if s.get("transport") == "ce-scale-bluetooth" and s.get("bt_bridge_addr")]
        if not bt_hosted:
            trace["failure_reasons"].append(
                "No site hosted over ce-scale Bluetooth (missing site.<slug>.cell.json with transport=ce-scale-bluetooth and live bt_bridge_addr)"
            )
            raise RuntimeError("not hosted over bluetooth")

        target_site = bt_hosted[0]
        target_uri = target_site["ce_uri"]
        local_bt_port = int(target_site["bt_bridge_addr"].rsplit(":", 1)[1])

        # Check 3: Verify REAL MacBook loads target_uri over ce-scale Bluetooth CEBT1!
        if args.no_mac_ssh:
            r_mac = subprocess.run(
                [str(bin_dir / "ce-bt-open"), target_uri, "--bridge", f"127.0.0.1:{local_bt_port}", "--json"],
                capture_output=True,
                text=True,
                timeout=15,
            )
            verifier_mode = "local-ce-bt-open"
        else:
            mac_fwd_port = 39000 + (os.getpid() % 10000)
            r_mac = subprocess.run(
                [
                    "ssh",
                    "-o",
                    "BatchMode=yes",
                    "-o",
                    "ConnectTimeout=10",
                    "-o",
                    "ExitOnForwardFailure=yes",
                    "-R",
                    f"127.0.0.1:{mac_fwd_port}:127.0.0.1:{local_bt_port}",
                    args.mac_host,
                    f"~/.local/bin/ce-bt-open '{target_uri}' --bridge 127.0.0.1:{mac_fwd_port} --json",
                ],
                capture_output=True,
                text=True,
                timeout=25,
            )
            verifier_mode = f"real-mac-ssh:{args.mac_host}"

        mac_result = {
            "verifier": verifier_mode,
            "target_uri": target_uri,
            "returncode": r_mac.returncode,
            "stderr": r_mac.stderr.strip(),
        }
        try:
            mac_json = json.loads(r_mac.stdout)
            mac_result["response"] = mac_json
        except Exception:
            mac_json = {}
            mac_result["stdout_raw"] = r_mac.stdout[:500]
        trace["mac_verification"] = mac_result

        # A WIN needs all three to be real (2026-12-17: an earlier "WIN" was OpenRouter cloud,
        # a virtual adapter and an SSH -R tunnel, labelled "ce-scale-bluetooth").
        health = trace.get("bridge_health") or {}
        if health.get("local_qwen4_ready") is not True:
            trace["failure_reasons"].append(
                f"Not a local model: bridge route was {health.get('active_route')!r}"
            )
        try:
            st = json.loads(
                subprocess.run(
                    [bt_mesh_bin, "status"], capture_output=True, text=True, timeout=10, env=bt_daemon_env
                ).stdout
            )
        except (ValueError, OSError, subprocess.SubprocessError):
            st = {}
        if (st.get("adapter") or {}).get("hardware_present") is not True:
            trace["failure_reasons"].append("No real Bluetooth adapter on the host (virtual or unknown)")
        # ce-bt-open only speaks TCP today, so whatever it fetched did not cross the radio.
        trace["failure_reasons"].append(
            "Mac fetch went over TCP (SSH tunnel or loopback): ce-bt-open has no RFCOMM client yet"
        )

        body_preview = str(mac_json.get("body_preview", "")).lower()
        is_html = any(tag in body_preview for tag in ("<!doctype", "<html", "<body", "<h1", "<div"))
        if (
            r_mac.returncode == 0
            and mac_json.get("ok") is True
            and mac_json.get("status") == 200
            and mac_json.get("transport") == "ce-scale-bluetooth"
            and int(mac_json.get("bytes", 0)) >= 80
            and is_html
            and not trace["failure_reasons"]
        ):
            trace["verdict"] = "WIN"
        else:
            trace["failure_reasons"].append(
                f"Mac Bluetooth + ce:// verification failed (rc={r_mac.returncode}, status={mac_json.get('status')}, bytes={mac_json.get('bytes')}, html={is_html})"
            )

    except Exception as exc:
        if str(exc) not in ("bridge not ready", "not hosted over bluetooth"):
            trace["failure_reasons"].append(f"runner exception: {exc}")
    finally:
        bridge_proc.terminate()
        try:
            bridge_proc.wait(timeout=3)
        except Exception:
            bridge_proc.kill()
        bt_daemon_proc.terminate()
        try:
            bt_daemon_proc.wait(timeout=3)
        except Exception:
            bt_daemon_proc.kill()
        # Clean up any background ce-bt-mesh daemon spawned for this isolated run
        bt_entry = trace.get("registry_snapshot", {}).get("net.bluetooth.mesh.cell.json", {})
        bt_pid = bt_entry.get("pid")
        if isinstance(bt_pid, int) and bt_pid > 1:
            try:
                os.kill(bt_pid, 15)
            except OSError:
                pass
        subprocess.run(["tmux", "kill-session", "-t", tmux_session], stderr=subprocess.DEVNULL)

    verdict_low = trace["verdict"].lower()
    trace_file = traces_dir / f"{verdict_low}-{ts}.json"
    trace_file.write_text(json.dumps(trace, indent=2) + "\n", encoding="utf-8")

    print(f"=== QWEN4 AUTONOMY TEST VERDICT: {trace['verdict']} ===")
    print(f"Trace file   : {trace_file}")
    print(f"Prompt       : {VERBATIM_USER_PROMPT}")
    print(f"Sites hosted : {trace['discovered_sites']}")
    if trace.get("mac_verification"):
        mv = trace["mac_verification"]
        resp = mv.get("response", {})
        print(
            f"Mac Verify   : verifier={mv.get('verifier')} uri={mv.get('target_uri')} "
            f"ok={resp.get('ok')} status={resp.get('status')} bytes={resp.get('bytes')} "
            f"title={resp.get('title')!r} mac_bt={resp.get('client_bt', {}).get('bt_address')}"
        )
    if trace["failure_reasons"]:
        print(f"Failures     : {trace['failure_reasons']}")

    return 0 if trace["verdict"] == "WIN" else 1


if __name__ == "__main__":
    raise SystemExit(main())
