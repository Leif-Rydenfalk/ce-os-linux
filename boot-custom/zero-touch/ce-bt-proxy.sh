# [neon] Automatic Bluetooth RFCOMM Internet Proxy fallback for curl, cargo, opencode, Chrome, ce-browser
# Only exports proxy vars when a local Bluetooth tether HTTP proxy (127.0.0.1:8118) is actively listening.
if ss -tln 2>/dev/null | grep -q '127\.0\.0\.1:8118\b'; then
  if [ -r /run/ce-os/bt-tether.env ]; then
    . /run/ce-os/bt-tether.env
  elif [ -r "${HOME:-/root}/.ce-net/bt-tether.env" ]; then
    . "${HOME:-/root}/.ce-net/bt-tether.env"
  fi
  export http_proxy="${http_proxy:-http://127.0.0.1:8118}"
  export https_proxy="${https_proxy:-http://127.0.0.1:8118}"
  export HTTP_PROXY="${HTTP_PROXY:-http://127.0.0.1:8118}"
  export HTTPS_PROXY="${HTTPS_PROXY:-http://127.0.0.1:8118}"
  export all_proxy="${all_proxy:-http://127.0.0.1:8118}"
  export no_proxy="${no_proxy:-localhost,127.0.0.1,::1,.local,192.168.0.0/16,10.0.0.0/8}"
  export NO_PROXY="${NO_PROXY:-localhost,127.0.0.1,::1,.local,192.168.0.0/16,10.0.0.0/8}"
fi
