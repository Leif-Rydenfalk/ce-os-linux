"""Keeps the speech model warm behind a private socket. Unloads it when idle, then exits: no calls, not running."""
import fcntl
import json
import os
import resource
import socket
import subprocess
import sys
import threading
import time

from . import act, route, stt

UNLOAD_S = int(os.environ.get("VOICE_UNLOAD_S", "180"))
EXIT_S = int(os.environ.get("VOICE_EXIT_S", "600"))


def sock_path():
    return os.environ.get("VOICE_SOCKET") or os.path.join(os.environ.get("XDG_RUNTIME_DIR") or str(stt.HOME),
                                                          "voice-control.sock")


class State:
    def __init__(self):
        self.rec = stt.Recognizer()
        self.lock = threading.Lock()   # one transcription at a time: the model already uses every core it may
        self.requests = self.active = 0
        self.last = time.monotonic()

    def handle(self, req):
        op = req.get("op")
        if op == "health":
            return {"ok": True, "state": "warm" if self.rec.loaded else "idle", "tier": "on-demand",
                    "model_installed": stt.installed(), "requests": self.requests,
                    "idle_s": round(time.monotonic() - self.last),
                    "rss_mb": resource.getrusage(resource.RUSAGE_SELF).ru_maxrss >> 10}
        if op == "transcribe":
            t = time.monotonic()
            with self.lock:
                text = self.rec.text(str(req["path"]))
            return {"ok": True, "text": text, "ms": round((time.monotonic() - t) * 1000)}
        if op == "warm":
            with self.lock:
                self.rec.load()
            return {"ok": True}
        default = act.config().get("default_agent", "pi")
        if op == "route":
            return {"ok": True, "route": route.route(req["text"], default)}
        if op == "run":
            r = route.route(req["text"], default)
            return {**act.act(r, bool(req.get("confirm"))), "route": r}
        return {"ok": False, "text": f"unknown op {op!r}"}

    def serve(self, conn):
        with conn, conn.makefile("rwb") as f:
            try:
                req = json.loads(f.readline(1 << 16))
                out = self.handle(req)
            except Exception as e:  # noqa: BLE001 - the caller gets the reason, the daemon stays up
                out = {"ok": False, "text": f"{type(e).__name__}: {e}"}
            try:
                f.write((json.dumps(out) + "\n").encode())
                f.flush()
            except OSError:
                pass
        self.active -= 1
        self.last = time.monotonic()


def serve():
    path = sock_path()
    os.umask(0o077)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    held = open(path + ".lock", "w")
    try:
        fcntl.flock(held, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        return  # another daemon owns the socket
    if os.path.exists(path):
        os.unlink(path)
    s = socket.socket(socket.AF_UNIX)
    s.bind(path)
    s.listen(8)
    s.settimeout(5)
    st = State()
    while True:
        try:
            conn, _ = s.accept()
        except socket.timeout:
            idle = time.monotonic() - st.last
            if not st.active and idle > EXIT_S:
                break
            if not st.active and idle > UNLOAD_S and st.rec.loaded:
                st.rec.unload()
            continue
        conn.settimeout(30)
        st.active += 1
        st.requests += 1
        threading.Thread(target=st.serve, args=(conn,), daemon=True).start()
    os.unlink(path)


def call(req, timeout=360, start=True):
    """Ask the daemon, starting it if it is not running."""
    for attempt in range(100):
        s = socket.socket(socket.AF_UNIX)
        s.settimeout(timeout)
        try:
            s.connect(sock_path())
            break
        except OSError:
            s.close()
            if not start:
                return {"ok": False, "text": "not running"}
            if attempt == 0:
                root = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
                venv = stt.HOME / "venv" / "bin" / "python"
                subprocess.Popen([str(venv) if venv.exists() else sys.executable, "-m", "voice_control", "serve"],
                                 cwd=root, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                                 stderr=subprocess.DEVNULL, start_new_session=True)
            time.sleep(0.1)
    else:
        return {"ok": False, "text": "the voice daemon did not start"}
    with s, s.makefile("rwb") as f:
        f.write((json.dumps(req) + "\n").encode())
        f.flush()
        return json.loads(f.readline() or '{"ok": false, "text": "no answer"}')
