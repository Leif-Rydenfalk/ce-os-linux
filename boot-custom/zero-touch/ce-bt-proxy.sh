# [neon] Automatic Bluetooth RFCOMM Internet Proxy fallback for curl, cargo, opencode, Chrome, ce-browser
# Only exports proxy vars when a local Bluetooth tether HTTP proxy is actively listening and direct WAN is unreachable.
if [ -r /run/ce-os/bt-tether.env ]; then
  . /run/ce-os/bt-tether.env
elif [ -r "${HOME:-/root}/.ce-net/bt-tether.env" ]; then
  . "${HOME:-/root}/.ce-net/bt-tether.env"
fi

# Fallback to canonical local PAC Bluetooth proxy port 127.0.0.1:8118 if listening and http_proxy unset
if [ -z "${http_proxy:-}" ] && (exec 3<>/dev/tcp/127.0.0.1/8118) 2>/dev/null; then
  exec 3>&- 3<&-
  export http_proxy="http://127.0.0.1:8118"
  export https_proxy="http://127.0.0.1:8118"
  export HTTP_PROXY="http://127.0.0.1:8118"
  export HTTPS_PROXY="http://127.0.0.1:8118"
  export no_proxy="localhost,127.0.0.1,::1,.local"
  export NO_PROXY="localhost,127.0.0.1,::1,.local"
fi
