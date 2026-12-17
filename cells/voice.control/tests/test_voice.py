import array
import json
import math
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
import wave
from pathlib import Path
from unittest import mock

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from voice_control import act, daemon, mic, route, stt  # noqa: E402


def r(t):
    x = route.route(t)
    return x["kind"], x["arg"]


class Route(unittest.TestCase):
    def test_grammar(self):
        for said, want in [
            ("Open the terminal.", ("open", "terminal")), ("Ask Claw to summarize my day", ("openclaw", "summarize my day")),
            ("Open Claw, what is on today?", ("openclaw", "what is on today")), ("Hey Pi, list the files.", ("pi", "list the files")),
            ("Pie list the files", ("pi", "list the files")), ("Type Hello there, Leif.", ("type", "Hello there, Leif.")),
            ("Press enter", ("key", "Return")), ("Copy that.", ("key", "ctrl+c")), ("Scroll down.", ("scroll", "down")),
            ("Close this tab", ("close", "ctrl+w")), ("Stop.", ("cancel", "")), ("", ("none", "")),
            ("What is the capital of Kenya?", ("pi", "What is the capital of Kenya")),
            ("Open the door and tell me why it is slow", ("pi", "Open the door and tell me why it is slow")),
        ]:
            self.assertEqual(r(said), want, said)

    def test_risky(self):
        self.assertTrue(route.route("pi delete the old logs")["risky"])
        self.assertFalse(route.route("pi list the files")["risky"])


class Act(unittest.TestCase):
    def run_agent(self, text, confirm=False, cfg=None):
        done = subprocess.CompletedProcess([], 0, "answer", "")
        with mock.patch.object(act, "which", return_value="/x/agent"), mock.patch.object(act, "config", return_value=cfg or {}), \
                mock.patch.object(act.subprocess, "run", return_value=done) as run:
            return act.act(route.route(text), confirm), run

    def test_pi_is_read_only_until_the_tap(self):
        out, run = self.run_agent("pi delete everything")
        self.assertIn("read,grep,find,ls", run.call_args[0][0])
        self.assertTrue(out["needs_confirm"])
        out, run = self.run_agent("pi delete everything", confirm=True)
        self.assertNotIn("--tools", run.call_args[0][0])

    def test_openclaw_waits_for_the_tap(self):
        out, run = self.run_agent("claw what is on today")
        self.assertTrue(out["needs_confirm"])
        run.assert_not_called()
        out, run = self.run_agent("claw what is on today", cfg={"openclaw_without_tap": True})
        run.assert_called_once()
        out, run = self.run_agent("claw send it", cfg={"openclaw_without_tap": True})
        run.assert_not_called()

    def test_heard_words_are_one_argument(self):
        _, run = self.run_agent("pi --tools bash; rm -rf ~")
        args = run.call_args[0][0]
        self.assertEqual(args[-2], "--")
        self.assertIsInstance(args, list)

    def test_find_app(self):
        t = {"xfce terminal": "a.desktop", "google chrome": "b.desktop", "visual studio code": "c.desktop"}
        self.assertEqual(act.find_app("terminal", t), "a.desktop")
        self.assertEqual(act.find_app("browser", t), "b.desktop")
        self.assertIsNone(act.find_app("nothing", t))


class Mic(unittest.TestCase):
    def tone(self, amp):
        return array.array("h", [int(amp * math.sin(i / 3)) for i in range(1600)]).tobytes()

    def test_ends_after_the_pause(self):
        e = mic.Endpointer()
        for _ in range(3):
            self.assertFalse(e.feed(self.tone(50)))
        for _ in range(10):
            self.assertFalse(e.feed(self.tone(8000)))
        n = 0
        while not e.feed(self.tone(50)):
            n += 1
        self.assertTrue(e.heard)
        self.assertLess(n, 20)

    def test_silence_gives_up(self):
        e = mic.Endpointer(wait_s=1)
        done = [e.feed(self.tone(20)) for _ in range(10)]
        self.assertTrue(done[-1])
        self.assertFalse(e.heard)

    def test_record_from_a_pipe(self):
        with tempfile.TemporaryDirectory() as d:
            raw = self.tone(50) * 3 + self.tone(9000) * 8 + self.tone(50) * 30
            Path(d, "in.raw").write_bytes(raw)
            self.assertTrue(mic.record(Path(d, "o.wav"), cmd=["cat", str(Path(d, "in.raw"))]))
            with wave.open(str(Path(d, "o.wav"))) as w:
                self.assertLess(w.getnframes(), len(raw) // 2)

    def test_dead_microphone_is_said(self):
        with tempfile.TemporaryDirectory() as d:
            Path(d, "z").write_bytes(bytes(32000))
            with self.assertRaisesRegex(RuntimeError, "plugged in"):
                mic.record(Path(d, "o.wav"), cmd=["cat", str(Path(d, "z"))])


@unittest.skipUnless(stt.installed() and os.environ.get("VOICE_SPEECH"), "set VOICE_SPEECH to a wav to test the model")
class Speech(unittest.TestCase):
    """The whole path on real audio: client -> daemon (started by itself) -> model."""

    def test_words(self):
        with tempfile.TemporaryDirectory() as d, mock.patch.dict(os.environ, VOICE_SOCKET=d + "/s.sock", VOICE_EXIT_S="20"):
            out = daemon.call({"op": "transcribe", "path": os.environ["VOICE_SPEECH"]})
            self.assertIn("ask not what your country can do for you", out["text"].lower(), out)
            silent = d + "/q.wav"
            with wave.open(silent, "wb") as w:
                w.setnchannels(1), w.setsampwidth(2), w.setframerate(16000), w.writeframes(bytes(32000))
            self.assertEqual(daemon.call({"op": "transcribe", "path": silent})["text"], "")
            self.assertFalse(daemon.call({"op": "transcribe", "path": d + "/no.wav"})["ok"])
            h = daemon.call({"op": "health"})
            self.assertEqual(h["state"], "warm")
            self.assertGreater(h["requests"], 2)


if __name__ == "__main__":
    unittest.main()
