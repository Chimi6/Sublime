#!/usr/bin/env python3
"""sqlite-python.py <database> <folder>: every table as a CSV, by Python's
own modules, binary as base64: the reference for a whole database."""
import base64
import csv
import os
import sqlite3
import sys

database, folder = sys.argv[1:]
os.makedirs(folder, exist_ok=True)
db = sqlite3.connect(f"file:{database}?mode=ro", uri=True)
names = [name for (name,) in db.execute("SELECT name FROM sqlite_schema WHERE type = 'table'")]
for name in names:
    quoted = '"' + name.replace('"', '""') + '"'
    rows = db.execute(f"SELECT * FROM {quoted}")
    with open(f"{folder}/{name}.csv", "w", newline="", encoding="utf-8") as file:
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(column[0] for column in rows.description)
        if name == "files":
            rows = ([base64.b64encode(cell).decode() if isinstance(cell, bytes) else cell for cell in row] for row in rows)
        writer.writerows(rows)
