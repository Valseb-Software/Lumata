#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

cleanup() {
  echo ""
  echo "Deteniendo PoC..."
  kill "${BACKEND_PID:-}" "${FRONTEND_PID:-}" 2>/dev/null || true
  wait 2>/dev/null || true
}
trap cleanup EXIT INT TERM

echo "1) Iniciando backend Go + go2rtc..."
(cd "$ROOT_DIR/backend" && ../bin/p2p-backend) &
BACKEND_PID=$!

sleep 2

echo "2) Iniciando UI React (http://127.0.0.1:5173)..."
(cd "$ROOT_DIR/frontend" && npm run dev) &
FRONTEND_PID=$!

echo "PoC listo en http://127.0.0.1:5173 (Ctrl+C para salir)"
wait
