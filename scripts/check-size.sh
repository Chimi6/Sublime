#!/usr/bin/env bash
# Fails when the release binary is larger than the byte count in size-budget.
# That is a plain build for this machine: the Linux download has about
# 1.3 MB of glibc on top (scripts/build-linux.sh), which is not ours to trim.
set -euo pipefail
cd "$(dirname "$0")/.."
cargo build --release --quiet
binary="target/release/sublime"
if [ -f "${binary}.exe" ]; then
  binary="${binary}.exe"
fi
actual="$(wc -c < "$binary" | tr -d ' ')"
budget="$(tr -d '[:space:]' < size-budget)"
echo "release binary: ${actual} bytes (budget ${budget})"
if [ "$actual" -gt "$budget" ]; then
  echo "binary exceeds size budget" >&2
  exit 1
fi
