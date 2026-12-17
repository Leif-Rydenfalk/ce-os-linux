"""Record one utterance: ends after a pause once somebody has spoken."""
import array
import math
import shutil
import subprocess
import wave

RATE, CHUNK = 16000, 1600  # 100 ms of samples


class Endpointer:
    """Feed 100 ms chunks; True when the utterance is over. The room's own noise sets the threshold."""

    def __init__(self, silence_s=1.4, wait_s=6.0, max_s=30.0):
        self.silence, self.wait, self.max = int(silence_s * 10), int(wait_s * 10), int(max_s * 10)
        self.n = self.quiet = self.loud = 0
        self.floor = None
        self.heard = False
        self.level = 0.0

    def feed(self, chunk):
        a = array.array("h", chunk[: len(chunk) // 2 * 2])
        rms = math.sqrt(sum(x * x for x in a) / max(len(a), 1))
        self.level = min(1.0, rms / 6000)
        self.n += 1
        self.floor = rms if self.floor is None else min(rms, self.floor * 1.02 + 1)
        if rms > max(350.0, self.floor * 3):
            self.loud += 1
            self.quiet = 0
            self.heard = self.heard or self.loud >= 2
        else:
            self.quiet += 1
        if self.n >= self.max:
            return True
        return self.quiet >= self.silence if self.heard else self.n >= self.wait


def command():
    if shutil.which("parecord"):
        return ["parecord", "--raw", "--rate=16000", "--channels=1", "--format=s16le", "--latency-msec=100"]
    return ["arecord", "-q", "-t", "raw", "-f", "S16_LE", "-r", "16000", "-c", "1"]


def record(path, on_level=lambda x: None, stop=lambda: False, cmd=None):
    """Record to a WAV file. -> True if somebody spoke."""
    end = Endpointer()
    data = bytearray()
    p = subprocess.Popen(cmd or command(), stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    try:
        while not stop():
            chunk = p.stdout.read(CHUNK * 2)
            if not chunk:
                break
            data += chunk
            done = end.feed(chunk)
            on_level(end.level)
            if done:
                break
    finally:
        p.terminate()
        p.wait(timeout=5)
        p.stdout.close()
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(RATE)
        w.writeframes(bytes(data))
    if data and not any(data):
        raise RuntimeError("no sound at all: is a microphone plugged in and selected?")
    return end.heard or (stop() and end.loud > 0)
