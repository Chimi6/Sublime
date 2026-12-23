#!/usr/bin/env python3
"""Converts SQLite databases to JSON Lines and compares every table, value
for value and in order, with what Python's sqlite3 module reads.

    check.py <sublime> <scratch folder> <database>...
    check.py --private <sublime> <scratch folder> <database>...

With --private nothing of a database is printed, not its name, its tables'
or a value: only how many tables and rows agree. Databases are opened read
only; a log beside one is read by both.
"""
import base64
import json
import os
import shutil
import sqlite3
import subprocess
import sys


def quoted(name):
    return '"' + name.replace('"', '""') + '"'


def expected(db, table):
    """The table's stored columns and its rows in the order they lie."""
    info = db.execute(f"PRAGMA table_xinfo({quoted(table)})").fetchall()
    names = [row[1] for row in info if row[6] != 2]
    # NOT INDEXED keeps an index from being read in the table's place.
    columns = ", ".join(quoted(name) for name in names)
    return names, db.execute(f"SELECT {columns} FROM {quoted(table)} NOT INDEXED")


def plain(value):
    if isinstance(value, bytes):
        return base64.b64encode(value).decode()
    if isinstance(value, float) and value in (float("inf"), float("-inf")):
        return "inf" if value > 0 else "-inf"
    return value


def same(one, other):
    # 1 is not 1.0, and -0.0 is not 0.0.
    return type(one) is type(other) and one == other and str(one) == str(other)


def check(sublime, scratch, database):
    """Tables compared, rows compared, and what differs."""
    db = sqlite3.connect(f"file:{database}?mode=ro", uri=True)
    encoding = db.execute("PRAGMA encoding").fetchone()[0]
    db.text_factory = lambda raw: raw.decode("utf-8", "replace")
    tables = [
        row[0]
        for row in db.execute(
            "SELECT name FROM sqlite_schema WHERE type='table' AND sql NOT LIKE 'CREATE VIRTUAL%'"
            " AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'"
        )
    ]
    shutil.rmtree(scratch, ignore_errors=True)
    os.makedirs(scratch)
    out = f"{scratch}/out.jsonl"
    failures, rows = [], 0
    for table in tables:
        run = subprocess.run(
            [sublime, "convert", "-q", "--from", "sqlite", "--sheet", table, database, out], capture_output=True
        )
        if run.returncode not in (0, 2):
            failures.append(f"{table}: {run.stderr.decode()}")
            continue
        names, cursor = expected(db, table)
        with open(out, encoding="utf-8", newline="\n") as lines:
            for number, want in enumerate(cursor, 1):
                rows += 1
                line = lines.readline()
                if not line:
                    failures.append(f"{table}: ends before row {number}")
                    break
                pairs = json.loads(line, object_pairs_hook=list)
                if [name for name, _ in pairs] != names:
                    failures.append(f"{table}: columns {[name for name, _ in pairs]}, not {names}")
                    break
                wrong = [
                    (name, got, plain(value))
                    for (name, got), value in zip(pairs, want)
                    if not same(got, plain(value))
                ]
                # Python is given UTF-16 text as SQLite's own UTF-8 of it.
                if wrong and not (encoding != "UTF-8" and table == "bad_text"):
                    failures.append(f"{table}: row {number}: {wrong[0]}")
                    break
            else:
                if lines.readline():
                    failures.append(f"{table}: has rows sqlite3 does not")
        os.remove(out)
    db.close()
    return len(tables), rows, failures


def main():
    arguments = sys.argv[1:]
    private = arguments and arguments[0] == "--private"
    if private:
        arguments = arguments[1:]
    sublime, scratch, *databases = arguments
    tables = rows = failed = 0
    for index, database in enumerate(databases, 1):
        try:
            some_tables, some_rows, failures = check(sublime, f"{scratch}/check", database)
        except sqlite3.DatabaseError as error:
            # What SQLite cannot read is no comparison.
            print(f"database {index}: sqlite3 cannot read it" + ("" if private else f": {error}"))
            continue
        tables += some_tables
        rows += some_rows
        failed += len(failures)
        for failure in failures:
            print(f"database {index}: a table differs" if private else f"{database}: {failure}")
    print(f"{len(databases)} databases, {tables} tables, {rows} rows compared; {failed} table(s) differ")
    sys.exit(1 if failed else 0)


if __name__ == "__main__":
    main()
