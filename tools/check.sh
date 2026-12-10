#!/usr/bin/env bash
# Serialised cargo check for the Windows target.
# Agents and humans share this lock so only one compiler runs at a time.
set -uo pipefail

export PATH="$HOME/.cargo/bin:$PATH"
export CARGO_PROFILE_DEV_DEBUG=0

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
LOG="$(mktemp /tmp/tooljar-check-XXXXXX.log)"

cd "$ROOT"
flock /tmp/tooljar-cargo.lock \
  cargo check -j 1 --target x86_64-pc-windows-gnu >"$LOG" 2>&1
STATUS=$?

if [ "$STATUS" -eq 0 ]; then
  echo "CHECK OK"
  grep -c "^warning" "$LOG" | sed 's/^/warnings: /'
else
  echo "CHECK FAILED"
  grep -E "^error" -A 12 "$LOG" | head -150
fi
rm -f "$LOG"
exit "$STATUS"
