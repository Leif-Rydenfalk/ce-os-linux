# voice.control
Speak to the computer: open apps, type, scroll, or ask pi and OpenClaw. A bar above the dock (GTK), speech-to-text on
the device (Parakeet TDT 0.6B v3 int8, sherpa-onnx, CPU), plain-rule routing, one private socket.

Install `sh install.sh` · open `voice-control bar` · test `VOICE_SPEECH=tests/jfk.wav <venv>/bin/python -m unittest tests/test_voice.py`

## Safety
- pi runs with read-only tools until the person presses "allow changes and do it".
- OpenClaw waits for that press on every sentence (`config.json` `openclaw_without_tap: true` lifts it for harmless ones).
- Heard words are one argument of a command, never a shell string. Audio is deleted after transcription.

## Measured (debian, i5-7600K, load average 106-156)
11 s of speech in 2.5-6 s; 7 s in 1.3-1.5 s; model load 6-10 s; 934 MB resident when warm.

## Limits
- Typing, keys and scroll need X11 (xdotool). On Wayland they say so and do nothing.
- Not on a ce-wire door: callers on other devices cannot use it yet.
- No wake word, no screen reading or clicking by sight (Glide/Opensky do; next).

## Ideas taken from
Glide (MIT, macOS), saadkamal/opensky (MIT), Abhishek764/opensky (MIT: Parakeet on CPU). No code copied.
