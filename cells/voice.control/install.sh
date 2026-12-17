#!/bin/sh
# Install voice.control for this user: venv, model, command, launcher. Safe to run again.
set -eu
root=$(dirname "$(readlink -f "$0")")
home="${VOICE_CONTROL_HOME:-$HOME/.local/share/voice-control}"
mkdir -p "$home" "$HOME/.local/bin" "$HOME/.local/share/applications"
[ -x "$home/venv/bin/python" ] || python3 -m venv "$home/venv"
"$home/venv/bin/python" -c 'import sherpa_onnx, numpy' 2>/dev/null || "$home/venv/bin/python" -m pip install -q 'sherpa-onnx>=1.13' numpy
chmod 755 "$root/bin/voice-control"
ln -sfn "$root/bin/voice-control" "$HOME/.local/bin/voice-control"
"$HOME/.local/bin/voice-control" setup
sed "s|^Exec=.*|Exec=$HOME/.local/bin/voice-control bar|" "$root/ce-obs-voice.desktop" > "$HOME/.local/share/applications/ce-obs-voice.desktop"
echo "installed: voice-control, and 'Voice' in the app menu"
