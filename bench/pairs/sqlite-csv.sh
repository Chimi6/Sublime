#!/usr/bin/env bash
# SQLite -> CSV and JSON pair. Sourced by bench/run.sh. The database is
# made by scripts/sqlite-check/make.py --large: a table of short rows, one
# WITHOUT ROWID, and one of 20 KB blobs, about 1 GB in all whatever the row
# count asked for (set $SUBLIME_BENCH_SQLITE_MB for another size).
# References: the sqlite3 command line on the first table, and Python's
# sqlite3 and csv modules (sqlite-python.py) on the whole database.

run_pair() {
  local megabytes="${SUBLIME_BENCH_SQLITE_MB:-1024}"
  local database="$data/large.db"
  echo "== generating about ${megabytes} MB" >&2
  gen "$database" python3 scripts/sqlite-check/make.py --large "$database" "$megabytes" >&2
  local bytes table_bytes table_rows
  bytes="$(wc -c < "$database" | tr -d ' ')"

  echo "== running" >&2
  local ours_csv ours_json ours_whole python_whole
  ours_csv="$(time_cmd ours-csv "$sublime" -q convert "$database" --sheet people "$data/out-ours.csv")"
  ours_json="$(time_cmd ours-json "$sublime" -q convert "$database" --sheet people "$data/out-ours.json")"
  ours_whole="$(time_cmd ours-whole "$sublime" -q convert "$database" "$data/out-whole.csv")"
  python_whole="$(time_cmd python-whole python3 bench/pairs/sqlite-python.py "$database" "$data/python-out")"
  local theirs_csv="" theirs_json=""
  if have sqlite3; then
    table_bytes="$(sqlite3 -readonly "$database" "SELECT sum(pgsize) FROM dbstat WHERE name = 'people'")"
    table_rows="$(sqlite3 -readonly "$database" "SELECT count(*) FROM people")"
    theirs_csv="$(time_cmd sqlite3-csv sqlite3 -readonly -csv -header "$database" ".once $data/out-theirs.csv" "SELECT * FROM people")"
    theirs_json="$(time_cmd sqlite3-json sqlite3 -readonly -json "$database" ".once $data/out-theirs.json" "SELECT * FROM people")"
  else
    echo "== sqlite3 is not installed: the one-table rows need it" >&2
  fi

  local kind ours theirs
  for kind in csv json; do
    ours="ours_${kind}"; ours="${!ours}"
    theirs="theirs_${kind}"; theirs="${!theirs}"
    [ -n "$theirs" ] || continue
    row "sqlite -> ${kind}, one table of ${table_rows} rows ($(mb "$table_bytes") MB of pages): throughput (MB/s of input)" "$(mbps "$table_bytes" "$(seconds_of "$ours")")" "$(mbps "$table_bytes" "$(seconds_of "$theirs")") (sqlite3)" "$(pass "$(echo "$(seconds_of "$ours") <= $(seconds_of "$theirs")" | bc -l)")"
    row "sqlite -> ${kind}, one table of ${table_rows} rows: peak memory (MB)" "$(rss_mb "$(rss_of "$ours")")" "$(rss_mb "$(rss_of "$theirs")") (sqlite3)" "$(pass "$(echo "$(rss_of "$ours") <= $(rss_of "$theirs")" | bc -l)")"
  done
  row "sqlite -> csv, three tables ($(mb "$bytes") MB): throughput (MB/s of input)" "$(mbps "$bytes" "$(seconds_of "$ours_whole")")" "$(mbps "$bytes" "$(seconds_of "$python_whole")") (Python sqlite3 + csv)" "$(pass "$(echo "$(seconds_of "$ours_whole") <= $(seconds_of "$python_whole")" | bc -l)")"
  row "sqlite -> csv, three tables: peak memory (MB)" "$(rss_mb "$(rss_of "$ours_whole")")" "$(rss_mb "$(rss_of "$python_whole")") (Python sqlite3 + csv)" "$(pass "$(echo "$(rss_of "$ours_whole") <= $(rss_of "$python_whole")" | bc -l)")"
}
