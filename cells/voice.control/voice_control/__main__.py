import json
import os
import sys

USAGE = """voice-control: local voice control for OpenClaw, pi and the desktop
  bar                 open or close the voice bar
  setup               fetch the speech model (about 670 MB, checksummed)
  health              state of the daemon
  transcribe FILE     words in an audio file
  route "words"       what those words would do (does nothing)
  run "words" [--confirm]
  listen              record from the microphone and print the words
  serve               the daemon (started by itself on first use)"""


def main(argv):
    from . import daemon

    cmd, rest = (argv[0] if argv else ""), argv[1:]
    if cmd == "serve":
        return daemon.serve()
    if cmd == "bar":
        from . import bar

        return bar.main()
    if cmd == "setup":
        from . import stt

        stt.fetch()
        return print("model ready:", stt.MODELS)
    if cmd == "listen":
        import tempfile

        from . import mic

        with tempfile.TemporaryDirectory(prefix="voice-") as d:
            wav = os.path.join(d, "say.wav")
            print("listening…", file=sys.stderr)
            try:
                heard = mic.record(wav)
            except (RuntimeError, OSError) as e:
                sys.exit(f"microphone: {e}")
            if not heard:
                sys.exit("I heard nothing")
            out = daemon.call({"op": "transcribe", "path": wav})
    elif cmd == "health":
        out = daemon.call({"op": "health"})
    elif cmd == "transcribe" and len(rest) == 1:
        out = daemon.call({"op": "transcribe", "path": os.path.abspath(rest[0])})
    elif cmd in ("route", "run") and rest:
        out = daemon.call({"op": cmd, "text": rest[0], "confirm": "--confirm" in rest[1:]})
    else:
        sys.exit(USAGE)
    print(out["text"] if cmd in ("transcribe", "listen") and out.get("ok") else json.dumps(out, ensure_ascii=False))
    sys.exit(0 if out.get("ok") else 1)


main(sys.argv[1:])
