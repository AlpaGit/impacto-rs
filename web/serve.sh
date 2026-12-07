#!/usr/bin/env sh
# Serves target/web on http://127.0.0.1:8080, reachable from this computer only.
# Localhost counts as a secure context, which WebGPU and module workers need.
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
port="${PORT:-8080}"
echo "http://127.0.0.1:$port/"
exec python -m http.server "$port" --bind 127.0.0.1 --directory "$root/target/web"
