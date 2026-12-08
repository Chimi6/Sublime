#!/usr/bin/env bash
# ODS <-> CSV pair. Sourced by bench/run.sh. Inputs:
#   generated: the csv-json generator's records (capped at 1,000,000 rows)
#              as a spreadsheet LibreOffice wrote from that CSV; where
#              LibreOffice is not installed, as our own writer wrote it,
#              and the rows say so (their numbers are then not those of
#              the LibreOffice-made input);
#   real:      veh9901.ods, the Department for Transport's vehicle
#              licensing table (Open Government Licence), fetched by its
#              published URL: 15 MB holding 744 MB of XML, read for its
#              first sheet.
# References: calamine 0.36 with the csv crate (read) and LibreOffice (read
# and write), the reference ODS implementation. spreadsheet-ods, the Rust
# ODS writer, cannot be built (every release needs the yanked zip 6), so
# LibreOffice is the writing reference. Throughput counts the inflated
# parts (README, compressed-input and compressed-output paths). Without
# LibreOffice its column reads "n/a (tool not installed)" and no row is
# judged against it; the real input is skipped when it cannot be fetched.

ods_real_url="https://assets.publishing.service.gov.uk/media/6aad56203f8e4e96a6a66a39/veh9901.ods"
table_header="| Target | Ours | calamine | LibreOffice | Result |"
table_sep="|---|---|---|---|---|"
ods_lo_filter='csv:Text - txt - csv (StarCalc):44,34,76,1,,0,false,true,true,false,false,1'

unzipped_bytes() {
  python3 -c 'import sys, zipfile; print(sum(info.file_size for info in zipfile.ZipFile(sys.argv[1]).infolist()))' "$1"
}

ods_inputs() {
  local units="$rows"
  [ "$units" -gt 1000000 ] && units=1000000
  echo "== generating ${units} rows" >&2
  gen "$data/medium.csv" "$bench" csv-json gen-csv "$units" "$data/medium.csv"
  # The LibreOffice-made spreadsheet is kept while its recipe holds, and
  # made with LibreOffice where that is installed; only without both is
  # the input our own writer's.
  ods_generated_note=""
  if fresh "$data/generated.ods" soffice-convert-to-ods "$data/medium.csv"; then
    echo "== generated.ods: the one LibreOffice wrote" >&2
  elif have soffice; then
    stale "$data/generated.ods" soffice-convert-to-ods "$data/medium.csv" || true
    soffice --headless --convert-to ods --outdir "$data/ods-gen" "$data/medium.csv" >/dev/null 2>&1
    mv "$data/ods-gen/medium.ods" "$data/generated.ods"
    made "$data/generated.ods" soffice-convert-to-ods "$data/medium.csv"
    echo "== generated.ods: written by LibreOffice" >&2
  else
    gen "$data/generated.ods" "$sublime" -q convert "$data/medium.csv" "$data/generated.ods"
    ods_generated_note=", written by sublime"
    echo "== generated.ods: LibreOffice (soffice) is not installed, so our own writer wrote it; these rows are not comparable with a LibreOffice-made input's" >&2
  fi
  ods_shapes="generated"
  if gen "$data/real.ods" curl -sSfL -o "$data/real.ods" "${ODS_REAL_URL:-$ods_real_url}"; then
    ods_shapes="generated real"
  else
    echo "== real.ods could not be fetched (${ODS_REAL_URL:-$ods_real_url}): no real rows" >&2
  fi
}

# lo_csv <input> <outdir>: LibreOffice's CSV of the first sheet; soffice
# reports on standard output, and the timing line must be the only output.
lo_time() {
  time_cmd libreoffice sh -c 'soffice --headless --convert-to "$1" --outdir "$2" "$3" >/dev/null 2>&1' sh "$1" "$2" "$3"
}

run_pair() {
  ods_inputs
  echo "== running" >&2
  local name note input inflated ours crates office s c o rs rc ro
  local office_rate office_memory time_ok memory_ok
  for name in $ods_shapes; do
    input="$data/$name.ods"
    note=""; [ "$name" = generated ] && note="$ods_generated_note"
    inflated="$(unzipped_bytes "$input")"
    rm -rf "$data/ods-out-$name.csv" "$data/ods-lo-$name"
    ours="$(time_cmd ours "$sublime" -q convert "$input" --sheet 1 "$data/ods-out-$name.csv")"
    crates="$(time_cmd calamine "$bench" ods-csv crates-ods-csv "$input" "$data/ods-cal-$name.csv")"
    s="$(seconds_of "$ours")"; c="$(seconds_of "$crates")"
    rs="$(rss_of "$ours")"; rc="$(rss_of "$crates")"
    office_rate="$tool_missing"; office_memory="$tool_missing"
    time_ok="$(echo "$s <= $c" | bc -l)"; memory_ok="$(echo "$rs <= $rc" | bc -l)"
    # LibreOffice is timed and judged against only where it is installed.
    if have soffice; then
      office="$(lo_time "$ods_lo_filter" "$data/ods-lo-$name" "$input")"
      o="$(seconds_of "$office")"; ro="$(rss_of "$office")"
      office_rate="$(mbps "$inflated" "$o")"; office_memory="$(rss_mb "$ro")"
      time_ok="$(echo "$time_ok && $s <= $o" | bc -l)"; memory_ok="$(echo "$memory_ok && $rs <= $ro" | bc -l)"
    fi
    row "ods -> csv, ${name}${note} ($(mb "$inflated") MB uncompressed): throughput (MB/s of uncompressed input)" "$(mbps "$inflated" "$s")" "$(mbps "$inflated" "$c")" "$office_rate" "$(pass "$time_ok")"
    row "ods -> csv, ${name}${note}: peak memory (MB)" "$(rss_mb "$rs")" "$(rss_mb "$rc")" "$office_memory" "$(pass "$memory_ok")"
  done
  local csv_bytes out_inflated handled
  local time_result="n/a" memory_result="n/a"
  csv_bytes="$(wc -c < "$data/medium.csv" | tr -d ' ')"
  rm -rf "$data/ods-w.ods" "$data/ods-lo-w"
  ours="$(time_cmd ours "$sublime" -q convert "$data/medium.csv" "$data/ods-w.ods")"
  out_inflated="$(unzipped_bytes "$data/ods-w.ods")"
  handled=$((csv_bytes + out_inflated))
  s="$(seconds_of "$ours")"; rs="$(rss_of "$ours")"
  office_rate="$tool_missing"; office_memory="$tool_missing"
  # LibreOffice is this direction's only reference: without it the rows
  # are recorded and not judged.
  if have soffice; then
    office="$(lo_time ods "$data/ods-lo-w" "$data/medium.csv")"
    o="$(seconds_of "$office")"; ro="$(rss_of "$office")"
    office_rate="$(mbps "$handled" "$o")"; office_memory="$(rss_mb "$ro")"
    time_result="$(pass "$(echo "$s <= $o" | bc -l)")"; memory_result="$(pass "$(echo "$rs <= $ro" | bc -l)")"
  fi
  row "csv -> ods, generated ($(mb "$csv_bytes") MB in + $(mb "$out_inflated") MB out): throughput (MB/s of input plus uncompressed output)" "$(mbps "$handled" "$s")" "n/a" "$office_rate" "$time_result"
  row "csv -> ods, generated: peak memory (MB)" "$(rss_mb "$rs")" "n/a" "$office_memory" "$memory_result"
}
