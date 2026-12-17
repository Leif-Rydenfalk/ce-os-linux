#!/usr/bin/env bash
# ce-publish-cloud — Publish a site directory to https://<slug>.ce-net.com with valid Cloudflare TLS.
# Thin wrapper over ce-deploy so ce-chat, OpenClaw, Pi, Qwen4, and opencode share one canonical pipeline.
set -euo pipefail

DIR="${1:-.}"
SLUG="${2:-}"
TITLE="${3:-}"
if [ -z "$SLUG" ]; then
  SLUG="$(basename "$(cd "$DIR" && pwd)" | tr '[:upper:]' '[:lower:]' | tr -cs 'a-z0-9-' '-' | sed 's/^-*//;s/-*$//')"
fi

DEPLOY_BIN="/usr/local/bin/ce-deploy"
[ -x "$DEPLOY_BIN" ] || DEPLOY_BIN="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/ce-deploy.sh"

ARGS=("$DIR" --name "$SLUG" --require-cloud --json)
[ -n "$TITLE" ] && ARGS+=(--title "$TITLE")
exec "$DEPLOY_BIN" "${ARGS[@]}"
