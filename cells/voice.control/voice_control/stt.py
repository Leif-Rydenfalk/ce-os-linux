"""Speech to text on this device: NVIDIA Parakeet TDT 0.6B v3 (int8) run by sherpa-onnx on the CPU. No network."""
import hashlib
import json
import os
import subprocess
import urllib.request
from pathlib import Path

HOME = Path(os.environ.get("VOICE_CONTROL_HOME") or Path.home() / ".local/share/voice-control")
MODELS = HOME / "models" / "sherpa"
PINS = json.loads(Path(__file__).with_name("model.json").read_text())
MAX_SECONDS = 60


def installed():
    return all((MODELS / n).is_file() and (MODELS / n).stat().st_size == f["bytes"] for n, f in PINS["files"].items())


def fetch(say=print):
    """Download the pinned model; a file whose hash differs is never given its name."""
    MODELS.mkdir(parents=True, exist_ok=True)
    for name, f in PINS["files"].items():
        dest = MODELS / name
        if dest.is_file() and dest.stat().st_size == f["bytes"]:
            continue
        say(f"fetching {name} ({f['bytes'] >> 20} MB)")
        part, h = dest.with_name(name + ".part"), hashlib.sha256()
        url = f"https://huggingface.co/{PINS['repo']}/resolve/{PINS['revision']}/{name}"
        with urllib.request.urlopen(url, timeout=60) as r, open(part, "wb") as out:
            while chunk := r.read(1 << 20):
                out.write(chunk)
                h.update(chunk)
        if h.hexdigest() != f["sha256"]:
            raise RuntimeError(f"{name}: checksum mismatch, left as {part}")
        part.replace(dest)


def pcm(path):
    """Any audio file as 16 kHz mono float samples."""
    import numpy as np

    p = subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-i", os.path.abspath(path), "-t", str(MAX_SECONDS),
                        "-ar", "16000", "-ac", "1", "-f", "s16le", "-"], capture_output=True, timeout=60)
    if p.returncode:
        raise ValueError("cannot read audio: " + p.stderr.decode(errors="replace")[-200:])
    return np.frombuffer(p.stdout, np.int16).astype(np.float32) / 32768.0


class Recognizer:
    def __init__(self):
        self._r = None

    @property
    def loaded(self):
        return self._r is not None

    def load(self):
        if self._r is None:
            if not installed():
                raise RuntimeError("speech model missing: run `voice-control setup`")
            import sherpa_onnx

            d = str(MODELS)
            self._r = sherpa_onnx.OfflineRecognizer.from_transducer(
                encoder=f"{d}/encoder.int8.onnx", decoder=f"{d}/decoder.int8.onnx", joiner=f"{d}/joiner.int8.onnx",
                tokens=f"{d}/tokens.txt", num_threads=min(4, os.cpu_count() or 1), model_type="nemo_transducer")
        return self._r

    def unload(self):
        self._r = None

    def text(self, path):
        a = pcm(path)
        # under a quarter second or digital silence: nothing was said, and a model must not invent a word
        if len(a) < 4000 or float(abs(a).max()) < 0.01:
            return ""
        r = self.load()
        s = r.create_stream()
        s.accept_waveform(16000, a)
        r.decode_stream(s)
        return " ".join(s.result.text.split())
