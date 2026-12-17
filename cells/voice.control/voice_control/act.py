"""Do what route() decided. Every command is an argument list: heard words never reach a shell."""
import json
import os
import shutil
import subprocess
from pathlib import Path

from . import stt

AGENT_SECONDS = 300
READ_ONLY = ["--tools", "read,grep,find,ls", "--no-mcp"]


def config():
    try:
        return json.loads((stt.HOME / "config.json").read_text())
    except (OSError, ValueError):
        return {}


def result(ok, text, **more):
    return {"ok": ok, "text": text, **more}


def which(name, *extra):
    return shutil.which(name) or next((str(p) for p in extra if Path(p).is_file()), None)


def apps():
    """name -> desktop file id, for every launchable app on this device."""
    found = {}
    dirs = [Path(os.environ.get("XDG_DATA_HOME") or Path.home() / ".local/share")]
    dirs += [Path(d) for d in (os.environ.get("XDG_DATA_DIRS") or "/usr/local/share:/usr/share").split(":") if d]
    for d in dirs:
        for f in sorted((d / "applications").glob("*.desktop")):
            try:
                body = f.read_text(errors="replace").split("\n[Desktop Action")[0]
            except OSError:
                continue
            if "\nNoDisplay=true" in body or "\nHidden=true" in body:
                continue
            name = next((l[5:] for l in body.splitlines() if l.startswith("Name=")), "")
            if name:
                found.setdefault(name.lower(), f.name)
    return found


def find_app(word, table):
    w = word.lower().strip()
    alias = {"terminal": ["terminal"], "browser": ["chrome", "firefox", "browser", "web"],
             "files": ["files", "file manager", "thunar"], "code": ["code"], "settings": ["settings"]}
    for want in alias.get(w, [w]):
        for name in sorted(table, key=len):
            if name == want or f" {want} " in f" {name} " or name.replace(" ", "") == want.replace(" ", ""):
                return table[name]
    return None


def x11(args):
    if not os.environ.get("DISPLAY") or os.environ.get("XDG_SESSION_TYPE") == "wayland":
        return result(False, "typing and keys need an X11 session; this one is not")
    if not shutil.which("xdotool"):
        return result(False, "xdotool is not installed")
    p = subprocess.run(["xdotool", *args], capture_output=True, text=True, timeout=30)
    return result(not p.returncode, "done" if not p.returncode else p.stderr.strip()[-200:])


def agent(kind, prompt, confirm):
    if kind == "pi":
        exe = which("pi", Path.home() / ".local/bin/pi")
        if not exe:
            return result(False, "pi is not installed on this device")
        # without the person's tap pi can only read; a misheard sentence must not change anything
        args = [exe, "-p", "--session-id", "voice-control", "--no-approve", *([] if confirm else READ_ONLY), "--", prompt]
    else:
        exe = os.environ.get("VOICE_OPENCLAW") or which("openclaw", Path.home() / ".local/bin/openclaw")
        if not exe:
            return result(False, "OpenClaw is not installed on this device")
        args = [exe, "agent", "--local", "--agent", "main", "--message", prompt, "--json"]
    try:
        p = subprocess.run(args, capture_output=True, text=True, timeout=AGENT_SECONDS, cwd=Path.home(),
                           stdin=subprocess.DEVNULL)
    except subprocess.TimeoutExpired:
        return result(False, f"{kind} did not answer in {AGENT_SECONDS} s")
    if p.returncode:
        return result(False, (p.stderr or p.stdout).strip()[-600:] or f"{kind} failed")
    return result(True, p.stdout.strip()[-6000:])


def act(r, confirm=False):
    kind, arg = r["kind"], r["arg"]
    if kind in ("none", "cancel"):
        return result(True, "cancelled" if kind == "cancel" else "I heard nothing")
    # OpenClaw has no read-only mode here, so every turn waits for a tap unless the person turned that off
    if kind == "openclaw" and not confirm and (r["risky"] or not config().get("openclaw_without_tap")):
        return result(False, f"Heard for OpenClaw: {arg}", needs_confirm=True)
    if kind in ("pi", "openclaw"):
        out = agent(kind, arg, confirm)
        if kind == "pi" and not confirm:
            out["needs_confirm"] = True
        return out
    if kind == "open":
        found = find_app(arg, apps())
        if not found:
            return result(False, f"no app called {arg!r}")
        subprocess.Popen(["gtk-launch", found], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                         start_new_session=True)
        return result(True, f"opened {found.removesuffix('.desktop')}")
    if kind == "type":
        return x11(["type", "--clearmodifiers", "--delay", "8", "--", arg])
    if kind in ("key", "close"):
        return x11(["key", "--clearmodifiers", arg])
    if kind == "scroll":
        return x11(["click", "--repeat", "5", "4" if arg == "up" else "5"])
    return result(False, f"unknown command {kind!r}")
