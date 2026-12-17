#!/usr/bin/env python3
"""
[neon] author: neon — Workspace Window Placer for ce-os Dark Observatory [OBS, DEV, COMMS, MESH]
Moves newly launched windows onto their designated XFCE workspace (0=OBS, 1=DEV, 2=COMMS, 3=MESH)
using wmctrl (preferred, with WM_CLASS matching via -lpx) or xdotool, then optionally switches workspace.
Returns exit code 2 (explicit failure — NEVER silent fake success!) when neither wmctrl nor xdotool exists.

Usage:
  ce-ws-place.py --ws <0..3> [--pid <pid>] [--wm-class <substr>] [--match <substring>] [--timeout <secs>] [--maximize]
  ce-ws-place.py --switch <0..3>
"""
import argparse
import shutil
import subprocess
import sys
import time


def run_cmd(cmd):
    try:
        return subprocess.run(cmd, capture_output=True, text=True, timeout=3)
    except Exception:
        return None


def list_windows_wmctrl():
    res = run_cmd(["wmctrl", "-lpx"])
    if not res or res.returncode != 0:
        return []
    out = []
    for line in res.stdout.splitlines():
        parts = line.split(None, 5)
        if len(parts) < 6:
            continue
        wid, desk, pid, wm_class, host, title = parts
        try:
            pid_i = int(pid)
        except ValueError:
            pid_i = 0
        out.append((wid, desk, pid_i, wm_class, title))
    return out


def list_windows_xdotool(pid=None, wm_class=None, match=None):
    cmd = ["xdotool", "search"]
    if pid:
        cmd += ["--pid", str(pid)]
    elif wm_class:
        cmd += ["--class", wm_class]
    elif match:
        cmd += ["--name", match]
    else:
        return []
    res = run_cmd(cmd)
    if not res or res.returncode != 0:
        return []
    return [line.strip() for line in res.stdout.splitlines() if line.strip()]


def move_window(wid, ws, maximize=False, use_wmctrl=True):
    if use_wmctrl:
        run_cmd(["wmctrl", "-i", "-r", wid, "-t", str(ws)])
        if maximize:
            run_cmd(["wmctrl", "-i", "-r", wid, "-b", "add,maximized_vert,maximized_horz"])
    else:
        run_cmd(["xdotool", "set_desktop_for_window", wid, str(ws)])


def switch_workspace(ws):
    if shutil.which("wmctrl"):
        run_cmd(["wmctrl", "-s", str(ws)])
        return 0
    if shutil.which("xdotool"):
        run_cmd(["xdotool", "set_desktop", str(ws)])
        return 0
    sys.stderr.write("[ce-ws-place | neon] ERROR: neither wmctrl nor xdotool is installed; cannot switch workspace.\n")
    return 2


def main():
    p = argparse.ArgumentParser(description="Place X11 windows onto XFCE workspaces [OBS,DEV,COMMS,MESH]")
    p.add_argument("--ws", type=int, help="Target workspace index (0=OBS, 1=DEV, 2=COMMS, 3=MESH)")
    p.add_argument("--pid", type=int, default=0, help="Window PID to match")
    p.add_argument("--wm-class", default="", help="Case-insensitive WM_CLASS substring to match")
    p.add_argument("--match", default="", help="Case-insensitive title substring to match")
    p.add_argument("--exclude-wids", default="", help="Comma-separated window IDs to skip")
    p.add_argument("--timeout", type=float, default=12.0, help="Seconds to wait for window appearance")
    p.add_argument("--maximize", action="store_true", help="Maximize window after placing")
    p.add_argument("--switch", type=int, default=None, help="Switch active workspace to index")
    args = p.parse_args()

    if args.switch is not None:
        return switch_workspace(args.switch)

    if args.ws is None:
        p.print_help(sys.stderr)
        return 2

    has_wmctrl = shutil.which("wmctrl") is not None
    has_xdotool = shutil.which("xdotool") is not None
    if not has_wmctrl and not has_xdotool:
        sys.stderr.write("[ce-ws-place | neon] ERROR: neither wmctrl nor xdotool is installed; cannot place windows.\n")
        return 2

    exclude = {w.strip().lower() for w in args.exclude_wids.split(",") if w.strip()}
    needle = args.match.lower().strip()
    cls_needle = args.wm_class.lower().strip()
    deadline = time.monotonic() + max(0.5, args.timeout)

    while time.monotonic() < deadline:
        if has_wmctrl:
            for wid, _desk, pid_i, wm_class, title in list_windows_wmctrl():
                if wid.lower() in exclude:
                    continue
                if args.pid and pid_i == args.pid:
                    move_window(wid, args.ws, maximize=args.maximize, use_wmctrl=True)
                    print(wid)
                    return 0
                if cls_needle and cls_needle in wm_class.lower():
                    move_window(wid, args.ws, maximize=args.maximize, use_wmctrl=True)
                    print(wid)
                    return 0
                if needle and needle in title.lower():
                    move_window(wid, args.ws, maximize=args.maximize, use_wmctrl=True)
                    print(wid)
                    return 0
        elif has_xdotool:
            wids = list_windows_xdotool(pid=args.pid or None, wm_class=cls_needle or None, match=needle or None)
            for wid in wids:
                if wid.lower() in exclude:
                    continue
                move_window(wid, args.ws, maximize=args.maximize, use_wmctrl=False)
                print(wid)
                return 0
        time.sleep(0.25)

    return 1


if __name__ == "__main__":
    sys.exit(main())
