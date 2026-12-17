"""The voice bar: a small window above the dock. Runs on the system python (GTK); speech runs in the daemon."""
import os
import tempfile
import threading

import gi

gi.require_version("Gtk", "3.0")
gi.require_version("Gdk", "3.0")
from gi.repository import Gdk, Gio, GLib, Gtk  # noqa: E402

from . import daemon, mic  # noqa: E402

CSS = b"""
window.voice { background: #0d0f0d; border: 1px solid rgba(255,255,255,.12); }
.voice label { color: #e8e4da; font-family: "JetBrains Mono", monospace; }
.voice entry { background: #070807; color: #e8e4da; border: 1px solid rgba(255,255,255,.12); border-radius: 2px; }
.voice button { background: #1c1f1c; color: #e8e4da; border: 1px solid rgba(255,255,255,.12); border-radius: 2px; box-shadow: none; text-shadow: none; }
.voice button.live { background: #f5a524; color: #130d00; }
.voice .dim { color: #8d8a82; }
.voice progressbar > trough { background: #141614; min-height: 3px; }
.voice progressbar > trough > progress { background: #f5a524; min-height: 3px; }
"""


class Bar(Gtk.ApplicationWindow):
    def __init__(self, app):
        super().__init__(application=app, title="ce-os voice")
        self.listening = self.busy = False
        self.stop = threading.Event()
        self.pending = ""
        self.get_style_context().add_class("voice")
        self.set_default_size(620, -1)
        self.set_decorated(False)
        self.set_keep_above(True)
        self.set_skip_taskbar_hint(True)
        css = Gtk.CssProvider()
        css.load_from_data(CSS)
        Gtk.StyleContext.add_provider_for_screen(Gdk.Screen.get_default(), css, Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)

        box = Gtk.Box(orientation=Gtk.Orientation.VERTICAL, spacing=8, margin=12)
        row = Gtk.Box(spacing=8)
        self.mic = Gtk.Button(label="● speak")
        self.mic.connect("clicked", lambda *_: self.toggle_mic())
        self.entry = Gtk.Entry(placeholder_text="say it or type it, then Enter")
        self.entry.connect("activate", lambda *_: self.run(self.entry.get_text()))
        close = Gtk.Button(label="✕")
        close.connect("clicked", lambda *_: self.dismiss())
        row.pack_start(self.mic, False, False, 0)
        row.pack_start(self.entry, True, True, 0)
        row.pack_start(close, False, False, 0)
        self.level = Gtk.ProgressBar()
        self.status = Gtk.Label(xalign=0)
        self.status.get_style_context().add_class("dim")
        self.out = Gtk.Label(xalign=0, yalign=0, wrap=True, selectable=True, max_width_chars=70)
        self.scroll = Gtk.ScrolledWindow(propagate_natural_height=True, max_content_height=300,
                                         hscrollbar_policy=Gtk.PolicyType.NEVER)
        self.scroll.add(self.out)
        self.confirm = Gtk.Button(label="allow changes and do it")
        self.confirm.connect("clicked", lambda *_: self.run(self.pending, confirm=True))
        for w in (row, self.level, self.status, self.scroll, self.confirm):
            box.pack_start(w, False, False, 0)
        self.add(box)
        self.connect("key-press-event", self.key)
        self.connect("delete-event", lambda *_: self.dismiss() or True)
        box.show_all()
        self.scroll.hide()
        self.confirm.hide()
        self.say("try: open terminal · scroll down · type hello · ask claw … · pi …")

    def key(self, _w, event):
        if event.keyval == Gdk.KEY_Escape:
            self.dismiss()
            return True
        return False

    def say(self, status, out=None):
        self.status.set_text(status)
        if out is not None:
            self.out.set_text(out)
            self.scroll.set_visible(bool(out))
        self.place()

    def place(self):
        GLib.idle_add(self._place)

    def _place(self):
        screen = Gdk.Display.get_default()
        monitor = screen.get_primary_monitor() or screen.get_monitor(0)
        area = monitor.get_workarea()
        self.resize(620, 1)
        _, natural = self.get_preferred_size()
        self.move(area.x + (area.width - 620) // 2, area.y + area.height - natural.height - 12)

    def open(self):
        self.show()
        self.present()
        self.place()
        threading.Thread(target=daemon.call, args=({"op": "warm"},), daemon=True).start()
        if not self.listening and not self.busy:
            self.toggle_mic()

    def dismiss(self):
        self.stop.set()
        self.hide()

    def toggle_mic(self):
        if self.listening:
            self.stop.set()
            return
        if self.busy:
            return
        self.listening = True
        self.stop = threading.Event()
        self.mic.get_style_context().add_class("live")
        self.mic.set_label("■ done")
        self.confirm.hide()
        self.say("listening…", "")
        threading.Thread(target=self.listen, args=(self.stop,), daemon=True).start()

    def listen(self, stop):
        text, note = "", ""
        with tempfile.TemporaryDirectory(prefix="voice-") as d:
            wav = os.path.join(d, "say.wav")
            try:
                heard = mic.record(wav, lambda v: GLib.idle_add(self.level.set_fraction, v), stop.is_set)
                if heard and self.get_visible():
                    GLib.idle_add(self.say, "writing it down…")
                    r = daemon.call({"op": "transcribe", "path": wav})
                    text, note = (r.get("text", ""), "") if r.get("ok") else ("", r.get("text", ""))
            except Exception as e:  # noqa: BLE001
                note = f"microphone: {e}"
        GLib.idle_add(self.heard, text, note)

    def heard(self, text, note):
        self.listening = False
        self.mic.get_style_context().remove_class("live")
        self.mic.set_label("● speak")
        self.level.set_fraction(0)
        if not text:
            self.say(note or "I heard nothing")
        elif self.get_visible():
            self.entry.set_text(text)
            self.run(text)

    def run(self, text, confirm=False):
        if self.busy or not text.strip():
            return
        self.busy = True
        self.pending = text
        self.confirm.hide()
        r = daemon.call({"op": "route", "text": text}).get("route", {})
        kind = r.get("kind")
        # keys and typing go to the window the person was in, so the bar steps aside first
        if kind in ("type", "key", "scroll", "close"):
            self.hide()
        self.say(f"{kind}: working…", "")

        def work():
            out = daemon.call({"op": "run", "text": text, "confirm": confirm})
            GLib.idle_add(self.done, out, kind)

        GLib.timeout_add(250, lambda: threading.Thread(target=work, daemon=True).start())

    def done(self, out, kind):
        self.busy = False
        if kind in ("type", "key", "scroll", "close") and not out.get("ok"):
            self.show()
        self.say(f"{kind}: {'done' if out.get('ok') else 'not done'}", out.get("text", ""))
        self.confirm.set_visible(bool(out.get("needs_confirm")))
        self.place()


class App(Gtk.Application):
    """One bar per session: launching it again shows or hides the same window."""

    def __init__(self):
        super().__init__(application_id="com.cenet.voice", flags=Gio.ApplicationFlags.FLAGS_NONE)
        self.bar = None

    def do_activate(self):
        if self.bar is None:
            self.bar = Bar(self)
            self.bar.open()
        elif self.bar.get_visible():
            self.bar.dismiss()
        else:
            self.bar.open()


def main():
    App().run([])
