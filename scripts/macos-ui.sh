#!/usr/bin/env bash
# Usage: scripts/macos-ui.sh PID command... (macOS only)
# Drives and photographs a running app window, e.g. one started with `target/aarch64-apple-darwin/debug/teams --demo &`.
# Commands: wait | window | activate | background | shot OUT.png | screen OUT.png | click X Y | rightclick X Y | type TEXT | key COMBO | ax | sleep SECONDS
# X and Y are points from the window's top-left corner. `background` sends keys to the process without taking focus;
# clicks still need the window in front. `screen` also captures open menus. Needs Screen Recording and Accessibility.
set -euo pipefail
repoRoot="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source="$repoRoot/scripts/macos/ui.swift"
binary="${CARGO_TARGET_DIR:-$repoRoot/target}/macos-ui"
if [ ! -x "$binary" ] || [ "$source" -nt "$binary" ]; then
  mkdir -p "$(dirname "$binary")"
  swiftc -O -o "$binary" "$source"
fi
exec "$binary" "$@"
