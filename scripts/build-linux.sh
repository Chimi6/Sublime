#!/usr/bin/env bash
# Builds the Linux download: one file with glibc inside, which needs
# nothing from the system it runs on (DOCS/benchmarks/linux-release.md says
# why not musl). Run it on the architecture it builds for, with libc6-dev
# (or your system's static glibc: Fedora's glibc-static) installed:
#
#     scripts/build-linux.sh        # target/<arch>-unknown-linux-gnu/release/sublime
#
# It links whichever glibc is installed, so it is also how to put another
# glibc into Sublime, as the LGPL has it (NOTICE).
set -euo pipefail
cd "$(dirname "$0")/.."

target="$(uname -m)-unknown-linux-gnu"
binary="target/${target}/release/sublime"

RUSTFLAGS="${RUSTFLAGS:-} -C target-feature=+crt-static" \
  cargo build --release --target "$target"

# A loader or a library asked for would tie the file to some systems.
segments="$(readelf --program-headers --wide "$binary")"
needed="$(readelf --dynamic --wide "$binary")"
if grep -q 'INTERP' <<< "$segments" || grep -q '(NEEDED)' <<< "$needed"; then
  echo "${binary} is not static" >&2
  exit 1
fi

# ARM kernels come with pages of up to 64 KB, and load nothing laid out for
# smaller ones.
if [ "$(uname -m)" = aarch64 ] && grep 'LOAD' <<< "$segments" | grep -qv '0x10000$'; then
  echo "${binary} is not laid out for pages of 64 KB" >&2
  exit 1
fi

# It runs: a table, and a picture written with threads.
scratch="$(mktemp -d)"
trap 'rm -r "$scratch"' EXIT
printf 'name,count\namber,3\n' > "${scratch}/table.csv"
"$binary" convert "${scratch}/table.csv" "${scratch}/table.json"
grep -q '"amber"' "${scratch}/table.json"
{ printf 'P6 640 480 255\n'; head -c $((640 * 480 * 3)) /dev/zero; } > "${scratch}/picture.ppm"
"$binary" convert "${scratch}/picture.ppm" "${scratch}/picture.heic"
test -s "${scratch}/picture.heic"

echo "${binary}: $(wc -c < "$binary" | tr -d ' ') bytes, static"
