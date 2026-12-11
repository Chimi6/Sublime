#!/usr/bin/env bash
# Fetches one recording of the audio corpus and leaves it as a WAV: the
# command a `gen` recipe of the audio pairs records. The download is kept
# beside the WAV (src/<sha256 prefix>.<extension>) and checked against its
# SHA-256, so a second run fetches nothing and a changed file upstream is
# refused rather than measured.
#
# Usage: audio-fetch.bash <url> <sha256> <output.wav>
set -euo pipefail
url="$1"
sha="$2"
output="$3"
directory="$(dirname "$output")/src"
mkdir -p "$directory"
extension="${url##*.}"
download="$directory/${sha:0:16}.$extension"
checksum() { sha256sum "$1" | cut -d' ' -f1; }
if [ ! -f "$download" ] || [ "$(checksum "$download")" != "$sha" ]; then
  curl --location --fail --silent --show-error --user-agent "audio-bench-fetch/1.0" --output "$download.part" "$url"
  if [ "$(checksum "$download.part")" != "$sha" ]; then
    rm -f "$download.part"
    echo "audio-fetch: $url is not the file the corpus names (SHA-256 differs)" >&2
    exit 1
  fi
  mv "$download.part" "$download"
fi
case "$extension" in
  flac) flac --silent --decode --force --output-name="$output" "$download" ;;
  wav) cp "$download" "$output" ;;
  *) echo "audio-fetch: no decoder for .$extension" >&2; exit 1 ;;
esac
