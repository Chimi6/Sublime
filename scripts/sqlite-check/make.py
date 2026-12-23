#!/usr/bin/env python3
"""Makes SQLite databases that between them hold every feature the reader
knows, for check.py to compare against Python's sqlite3 module.

    make.py <folder>                 every page size and encoding, ~60 files
    make.py --fixtures <folder>      the small ones committed as fixtures
    make.py --hostile <folder>       damaged ones, and their lines for cases.txt
    make.py --large <file> [MB]      one large table and two smaller (speed)
"""
import json
import os
import random
import sqlite3
import sys
from decimal import Decimal

from check import expected, plain

PAGE_SIZES = [512, 1024, 2048, 4096, 8192, 16384, 32768, 65536]
ENCODINGS = ["UTF-8", "UTF-16le", "UTF-16be"]
WORDS = "ash birch cedar elm fir hazel larch maple oak pine rowan yew été 木 🌲".split()


def fill(db, rows, seed=1, longest=70000):
    """Tables of every kind, `rows` rows in the larger ones."""
    rng = random.Random(seed)
    text = lambda most: " ".join(rng.choice(WORDS) for _ in range(rng.randint(0, most)))
    db.executescript(
        """
        CREATE TABLE numbers(id INTEGER PRIMARY KEY, whole INT, real REAL, any_kind, dec DECIMAL(10,2));
        CREATE TABLE "odd ""name""; --"([a b] TEXT, `c``d` INT /* , x */, 'e''f' BLOB, "select" -- , y
          , "" TEXT DEFAULT ')');
        CREATE TABLE long_rows(id INTEGER PRIMARY KEY, note TEXT, data BLOB);
        CREATE TABLE keyed(b TEXT, a INTEGER, c REAL, d, PRIMARY KEY(a, b)) WITHOUT ROWID;
        CREATE TABLE keyed_long(k TEXT PRIMARY KEY, v BLOB) WITHOUT ROWID;
        CREATE TABLE keyed_twice(b, a TEXT, PRIMARY KEY(a, a COLLATE NOCASE, a)) WITHOUT ROWID;
        CREATE TABLE counted(id INTEGER PRIMARY KEY AUTOINCREMENT, x TEXT);
        CREATE TABLE "desc"(id INTEGER PRIMARY KEY DESC, x);
        CREATE TABLE no_key(x, y);
        CREATE TABLE empty(a, b INTEGER, c TEXT);
        CREATE TABLE made(a INTEGER, twice INT GENERATED ALWAYS AS (a * 2) VIRTUAL, thrice AS (a * 3) STORED, z TEXT);
        CREATE TABLE exact(id INTEGER PRIMARY KEY, i INT, r REAL, t TEXT, b BLOB, x ANY) STRICT;
        CREATE TABLE exact_keyed(x ANY PRIMARY KEY, r REAL) STRICT, WITHOUT ROWID;
        CREATE TABLE copied AS SELECT 1 AS "one two", 2.5 AS b, 'x' AS c;
        CREATE INDEX by_whole ON numbers(whole);
        CREATE VIEW v AS SELECT * FROM numbers;
        CREATE VIEW "odd view" AS SELECT 1;
        CREATE TRIGGER t1 AFTER INSERT ON empty BEGIN SELECT 1; END;
        """
    )
    edges = [0, 1, -1, 127, 128, -128, -129, 32767, 32768, -32769, 8388607, 8388608, -8388609,
             2**31 - 1, 2**31, -(2**31) - 1, 2**47 - 1, 2**47, -(2**47) - 1, 2**53, 2**63 - 1, -(2**63),
             999999999999999, 1000000000000000, None, 1.5, -0.0, 1e300, 5e-324, 0.1, 1e21, 123456789012345.67,
             float("inf"), float("-inf"), "007", "2024-01-05", "TRUE", "", "1e5", b"", b"\x00\xff", "a\x00b", "line\nbreak\r\n", 'q"u,o\tte']
    for position, value in enumerate(edges):
        db.execute("INSERT INTO numbers(whole, real, any_kind, dec) VALUES(?,?,?,?)", (value, value, value, value))
        db.execute('INSERT INTO "odd ""name""; --" VALUES(?,?,?,?,?)', (value, position, value, value, value))
    db.execute("INSERT INTO numbers(id, any_kind) VALUES(-5, 'negative key')")
    db.execute("INSERT INTO numbers(id, any_kind) VALUES(9223372036854775807, 'last key')")
    for index in range(rows):
        db.execute("INSERT INTO no_key VALUES(?,?)", (index * 37 % 1000, text(4)))
        db.execute("INSERT INTO keyed VALUES(?,?,?,?)", (text(3) + str(index), rng.randint(-50, 50), rng.randint(0, 9), None))
        db.execute("INSERT INTO counted(x) VALUES(?)", (text(2),))
        db.execute('INSERT INTO "desc" VALUES(?,?)', (rows - index, text(1)))
        db.execute("INSERT INTO made(a, z) VALUES(?,?)", (index, text(1)))
        db.execute("INSERT INTO keyed_twice VALUES(?,?)", (index, f"K{index}"))
        db.execute("INSERT INTO exact(i, r, t, b, x) VALUES(?,?,?,?,?)", (index, index, str(index), b"b", [index, str(index), 1.0, None][index % 4]))
        db.execute("INSERT INTO exact_keyed VALUES(?,?)", ([index, f"{index}", index + 0.5][index % 3], index))
    for index in range(max(8, rows // 20)):
        # Every way a record can sit against a page's end.
        size = rng.choice([0, 1, 30, 60, 100, 480, 1000, 4060, 4061, 4062, 5000, 9000, 70000])
        size = min(size, longest)
        db.execute("INSERT INTO long_rows VALUES(?,?,?)", (index * 3, "x" * (size // 2) + text(3), rng.randbytes(size)))
        db.execute("INSERT INTO keyed_long VALUES(?,?)", (f"{index:05}" + "k" * (size // 3), rng.randbytes(size)))
    db.commit()
    # Free pages, some reused.
    db.execute("DELETE FROM counted WHERE id % 3 = 0")
    db.execute("DELETE FROM long_rows WHERE id % 5 = 0")
    db.commit()


def alter(db):
    """Columns added after rows, dropped and renamed."""
    db.executescript(
        """
        CREATE TABLE altered(a INTEGER PRIMARY KEY, b TEXT, gone INT);
        INSERT INTO altered VALUES(1, 'old', 9), (2, NULL, 8);
        ALTER TABLE altered ADD COLUMN c INTEGER DEFAULT '5';
        ALTER TABLE altered ADD COLUMN d TEXT DEFAULT -1.50;
        ALTER TABLE altered ADD COLUMN e REAL DEFAULT 1;
        ALTER TABLE altered ADD COLUMN f DEFAULT x'00ff';
        ALTER TABLE altered ADD COLUMN g NOT NULL DEFAULT 'it''s, (here)';
        ALTER TABLE altered ADD COLUMN h;
        ALTER TABLE altered ADD COLUMN i DEFAULT TRUE;
        ALTER TABLE altered ADD COLUMN j INT DEFAULT (-7);
        ALTER TABLE altered ADD COLUMN k DEFAULT word;
        ALTER TABLE altered ADD COLUMN l TEXT DEFAULT 0x10;
        ALTER TABLE altered ADD COLUMN m INT CHECK (m <> 3) DEFAULT 1e3 REFERENCES numbers(id) ON DELETE SET DEFAULT;
        ALTER TABLE altered ADD COLUMN n NUMERIC DEFAULT '  12.50 ';
        ALTER TABLE altered ADD COLUMN o INT AS (a + 1) VIRTUAL;
        ALTER TABLE altered ADD COLUMN p DEFAULT "quoted";
        INSERT INTO altered(b) VALUES('new');
        ALTER TABLE altered DROP COLUMN gone;
        ALTER TABLE altered RENAME COLUMN b TO "b, renamed";
        ALTER TABLE altered RENAME TO "was altered";
        CREATE TABLE keyed_altered(k TEXT PRIMARY KEY, v) WITHOUT ROWID;
        INSERT INTO keyed_altered VALUES('x', 1);
        ALTER TABLE keyed_altered ADD COLUMN w INT DEFAULT 3;
        INSERT INTO keyed_altered VALUES('y', 2, 4);
        """
    )


def create(path, page_size=4096, encoding="UTF-8", vacuum="NONE"):
    for suffix in ("", "-wal", "-shm", "-journal"):
        if os.path.exists(path + suffix):
            os.remove(path + suffix)
    db = sqlite3.connect(path)
    db.execute(f"PRAGMA page_size={page_size}")
    db.execute(f"PRAGMA encoding='{encoding}'")
    db.execute(f"PRAGMA auto_vacuum={vacuum}")
    return db


def virtual(db):
    db.executescript(
        """
        CREATE VIRTUAL TABLE notes USING fts5(title, body);
        INSERT INTO notes VALUES('one', 'first body'), ('two', 'second body');
        CREATE VIRTUAL TABLE boxes USING rtree(id, x0, x1);
        INSERT INTO boxes VALUES(1, 0, 5), (2, 3, 9);
        """
    )


def damage_text(db):
    db.execute("CREATE TABLE bad_text(id INTEGER PRIMARY KEY, t TEXT)")
    db.executemany(
        "INSERT INTO bad_text(t) VALUES(CAST(? AS TEXT))",
        [(b"a\xffb",), (b"\xe2\x82",), (b"\xed\xa0\x80z",), (b"abc",), (b"\x3d\xd8\x00",)],
    )


def snapshot(db, path, target):
    """Copies a database and its log as a program using them leaves them."""
    import shutil

    for suffix in ("", "-wal"):
        if os.path.exists(target + suffix):
            os.remove(target + suffix)
        if os.path.exists(path + suffix):
            shutil.copyfile(path + suffix, target + suffix)


def logged(path, page_size=4096, encoding="UTF-8", rows=200):
    """A log with commits, an update of older pages, a rolled-back
    transaction's frames, and a round begun over an older one."""
    live = path + ".live"
    db = create(live, page_size, encoding)
    db.execute("PRAGMA journal_mode=WAL")
    db.execute("PRAGMA wal_autocheckpoint=0")
    db.execute("CREATE TABLE t(id INTEGER PRIMARY KEY, x TEXT)")
    db.executemany("INSERT INTO t(x) VALUES(?)", [(f"first {i}",) for i in range(rows)])
    db.commit()
    db.execute("PRAGMA wal_checkpoint(FULL)")
    db.execute("INSERT INTO t(x) VALUES('second round')")
    db.commit()
    db.execute("UPDATE t SET x = 'changed' WHERE id % 7 = 0")
    db.execute("CREATE TABLE made_later(y)")
    db.execute("INSERT INTO made_later VALUES(1)")
    db.commit()
    db.execute("PRAGMA cache_size=1")
    db.execute("PRAGMA cache_spill=1")
    db.executemany("INSERT INTO t(x) VALUES(?)", [("never committed " + "z" * 300,) for _ in range(rows * 2)])
    snapshot(db, live, path)
    db.rollback()
    db.close()
    for suffix in ("", "-wal", "-shm"):
        if os.path.exists(live + suffix):
            os.remove(live + suffix)


def reserved(path, count=8):
    """A database whose pages each keep `count` bytes back, by the header's
    own field on an empty one."""
    db = create(path, 1024)
    db.execute("CREATE TABLE t(x)")
    db.execute("DROP TABLE t")
    db.commit()
    db.execute("VACUUM")
    db.close()
    with open(path, "r+b") as file:
        file.seek(20)
        file.write(bytes([count]))
        # Page 1 is an empty leaf: its content begins below what is kept.
        file.seek(105)
        file.write((1024 - count).to_bytes(2, "big"))
    return sqlite3.connect(path)


def all_of_them(folder):
    for page_size in PAGE_SIZES:
        for encoding in ENCODINGS:
            name = f"{page_size}-{encoding}"
            vacuum = ["NONE", "FULL", "INCREMENTAL"][(page_size // 512 + len(encoding)) % 3]
            db = create(f"{folder}/{name}.db", page_size, encoding, vacuum)
            fill(db, 600, page_size)
            alter(db)
            damage_text(db)
            virtual(db)
            db.commit()
            db.close()
            logged(f"{folder}/{name}-logged.db", page_size, encoding)
    for count in (1, 8, 32, 255):
        db = reserved(f"{folder}/reserved-{count}.db", count)
        fill(db, 300)
        db.commit()
        assert db.execute("PRAGMA integrity_check").fetchone()[0] == "ok"
        db.close()
        with open(f"{folder}/reserved-{count}.db", "rb") as file:
            assert file.read(21)[20] == count
    db = create(f"{folder}/wide.db", 512)
    columns = ", ".join(f"c{i} INT DEFAULT {i}" for i in range(2000))
    db.execute(f"CREATE TABLE wide({columns})")
    for start in range(5):
        db.execute(f"INSERT INTO wide(c{start * 300}) VALUES(-1)")
    db.commit()
    db.close()
    db = create(f"{folder}/deep.db", 512)
    db.execute("CREATE TABLE deep(k TEXT PRIMARY KEY, v) WITHOUT ROWID")
    db.executemany("INSERT INTO deep VALUES(?,?)", [(f"{(i * 7919) % 60000:06}" + "k" * 90, i) for i in range(60000)])
    db.commit()
    db.close()


def spelled(value):
    """A value as Sublime spells it in JSON."""
    value = plain(value)
    if not isinstance(value, float):
        return json.dumps(value, ensure_ascii=False)
    if value == 0 or 1e-6 <= abs(value) < 1e21:
        text = format(Decimal(repr(value)), "f")
        return text if "." in text else text + ".0"
    sign, digits, exponent = Decimal(repr(value)).normalize().as_tuple()
    digits = "".join(map(str, digits))
    point = "." if digits[1:] else ""
    return f"{'-' * sign}{digits[0]}{point}{digits[1:]}e{exponent + len(digits) - 1}"


def write_expected(path):
    """What sqlite3 reads from a database, as the JSON Sublime writes."""
    db = sqlite3.connect(f"file:{path}?mode=ro", uri=True)
    db.text_factory = lambda raw: raw.decode("utf-8", "replace")
    names = [row[0] for row in db.execute(
        "SELECT name FROM sqlite_schema WHERE type='table' AND rootpage > 0 AND name NOT LIKE 'sqlite\\_%' ESCAPE '\\'")]
    members = []
    for name in names:
        columns, rows = expected(db, name)
        keys = [json.dumps(column, ensure_ascii=False) for column in columns]
        objects = ["{" + ",".join(f"{key}:{spelled(value)}" for key, value in zip(keys, row)) + "}" for row in rows]
        members.append((json.dumps(name, ensure_ascii=False), "[" + ",".join(objects) + "]"))
    db.close()
    if os.path.exists(path + "-shm"):
        os.remove(path + "-shm")
    text = members[0][1] if len(members) == 1 else "{" + ",".join(f"{name}:{rows}" for name, rows in members) + "}"
    with open(os.path.splitext(path)[0] + ".json", "w", encoding="utf-8", newline="") as file:
        file.write(text)


def fixtures(folder):
    db = create(f"{folder}/kinds.db", 512)
    fill(db, 12, longest=1000)
    alter(db)
    damage_text(db)
    db.commit()
    db.close()
    for encoding in ENCODINGS[1:]:
        db = create(f"{folder}/{encoding.lower()}.db", 1024, encoding, "FULL")
        db.executescript(
            """
            CREATE TABLE "größe"(id INTEGER PRIMARY KEY, "été" TEXT, n);
            INSERT INTO "größe" VALUES(1, 'æble 🌲', 1.0), (2, '', NULL), (3, NULL, x'01');
            ALTER TABLE "größe" ADD COLUMN "木" TEXT DEFAULT 'œuf';
            """
        )
        db.commit()
        db.close()
    db = create(f"{folder}/virtual.db", 512)
    virtual(db)
    db.commit()
    db.close()
    logged(f"{folder}/logged.db", 512, rows=20)
    db = create(f"{folder}/one-table.db", 512)
    db.executescript("CREATE TABLE only(a, b); INSERT INTO only VALUES(1, 'x'), (2, 'y,z');")
    db.commit()
    db.close()
    for name in sorted(os.listdir(folder)):
        if name.endswith(".db"):
            write_expected(f"{folder}/{name}")


def hostile(folder):
    """One small database, damaged in the ways that could trap a reader:
    page 2 is its table's root, 3 to 5 its leaves, 6 an overflow page."""
    path = f"{folder}/sound.db"
    db = create(path, 512)
    db.execute("CREATE TABLE t(a INTEGER, b TEXT)")
    db.executemany("INSERT INTO t VALUES(?,?)", [(i, "x" * 60) for i in range(20)])
    db.execute("INSERT INTO t VALUES(?,?)", (99, "y" * 1200))
    db.commit()
    db.close()
    with open(path, "rb") as file:
        sound = file.read()
    os.remove(path)
    page = lambda number: (number - 1) * 512
    word = lambda data, at: int.from_bytes(data[at : at + 2], "big")
    root = page(2)
    assert sound[root] == 5
    leaves = [int.from_bytes(sound[root + word(sound, root + 12 + 2 * i) :][:4], "big") for i in range(word(sound, root + 3))]
    last = page(int.from_bytes(sound[root + 8 : root + 12], "big"))
    first = page(leaves[0])
    # The last row's cell ends in the number of its first overflow page.
    long_cell = last + word(sound, last + 8 + 2 * (word(sound, last + 3) - 1))
    local = 39 + (1205 - 39) % 508
    local = local if local <= 477 else 39
    link = next(at for at in range(long_cell, long_cell + 500) if sound[at] == ord("y")) + local - 5
    overflow = page(int.from_bytes(sound[link : link + 4], "big"))
    assert sound[overflow + 4 : overflow + 8] == b"yyyy", "the overflow page"
    cell = first + word(sound, first + 8)
    schema_cell = word(sound, 108)
    root_page = sound.index(b"tt", schema_cell) + 2

    def put(at, data):
        return sound[:at] + data + sound[at + len(data) :]

    all_first = bytearray(sound)
    for index in range(word(sound, root + 3)):
        at = root + word(sound, root + 12 + 2 * index)
        all_first[at : at + 4] = (2).to_bytes(4, "big")
    cases = {
        "circle": put(root + 8, (2).to_bytes(4, "big")),
        "fan": bytes(all_first),
        "outside": put(root + 8, (0xFFFFFFF0).to_bytes(4, "big")),
        "nowhere": put(root + 8, bytes(4)),
        "count": put(first + 3, b"\xff\xff"),
        "cell-outside": put(first + 8, b"\xff\xf0"),
        "row-of-2e55": put(cell, b"\xff" * 7 + b"\x7f"),
        "overflow-circle": put(overflow, sound[link : link + 4]),
        "schema-as-table": put(root_page, b"\x01"),
        "cut": sound[: page(4) + 100],
        "page-size": put(16, b"\x02\x01"),
        "all-reserved": put(20, b"\xff"),
        "encoding": put(56, b"\xff\xff\xff\xff"),
    }
    for name, data in cases.items():
        with open(f"{folder}/sqlite-{name}.db", "wb") as file:
            file.write(data)
        print(f"sqlite-{name}.db csv error")


def large(path, megabytes):
    db = create(path)
    db.execute("PRAGMA journal_mode=OFF")
    db.execute("PRAGMA synchronous=OFF")
    db.execute("CREATE TABLE people(id INTEGER PRIMARY KEY, name TEXT, city TEXT, score REAL, seen INTEGER, note TEXT)")
    db.execute("CREATE TABLE by_code(code TEXT PRIMARY KEY, amount INTEGER) WITHOUT ROWID")
    db.execute("CREATE TABLE files(id INTEGER PRIMARY KEY, data BLOB)")
    rng = random.Random(7)
    count = megabytes * 12_000

    def people():
        for index in range(count):
            word = WORDS[index % len(WORDS)]
            yield (f"{word} {index}", WORDS[(index * 7) % len(WORDS)], rng.random() * 1000, 1_700_000_000 + index * 13,
                   None if index % 5 == 0 else "note, with a comma " + word * (index % 9))

    db.executemany("INSERT INTO people(name, city, score, seen, note) VALUES(?,?,?,?,?)", people())
    db.executemany("INSERT INTO by_code VALUES(?,?)", ((f"C{i:09}", i * 3) for i in range(count // 8)))
    db.executemany("INSERT INTO files(data) VALUES(?)", ((rng.randbytes(20_000),) for _ in range(megabytes * 6)))
    db.commit()
    db.close()
    print(os.path.getsize(path), "bytes,", count, "people")


if __name__ == "__main__":
    arguments = sys.argv[1:]
    if arguments and arguments[0] == "--large":
        large(arguments[1], int(arguments[2]) if len(arguments) > 2 else 1024)
    elif arguments and arguments[0] == "--hostile":
        hostile(arguments[1])
    elif arguments and arguments[0] == "--fixtures":
        os.makedirs(arguments[1], exist_ok=True)
        fixtures(arguments[1])
    elif arguments:
        os.makedirs(arguments[0], exist_ok=True)
        all_of_them(arguments[0])
    else:
        sys.exit(__doc__)
