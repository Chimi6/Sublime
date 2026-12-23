#!/usr/bin/env python3
"""ics_check.py FOLDER [N]: each .ics as icalendar reads it, written back, and
through CSV; N examples of each kind of difference."""

import sys, glob, json, subprocess, os, re
from concurrent.futures import ThreadPoolExecutor
import icalendar
from icalendar import Calendar

B = "target/release/sublime"
TEXT = {
    "CATEGORIES",
    "RESOURCES",
    "SUMMARY",
    "DESCRIPTION",
    "LOCATION",
    "COMMENT",
    "CONTACT",
    "UID",
    "TZNAME",
    "TZID",
    "PRODID",
    "RELATED-TO",
    "NAME",
}


def conv(data, f, t):
    r = subprocess.run(
        [B, "convert", "-", "-", "--from", f, "--to", t],
        input=data,
        capture_output=True,
    )
    return r.returncode, r.stdout, r.stderr.decode()


def ic(c):
    out = []
    for k, v in c.property_items(recursive=False, sorted=False):
        if k in ("BEGIN", "END"):
            continue
        out.append(k)
    return out


def tree(c):
    props = []
    for k, v in c.items():
        for x in (v if isinstance(v, list) else [v]):
            raw = x.to_ical() if hasattr(x, "to_ical") else str(x)
            raw = raw.decode() if isinstance(raw, bytes) else raw
            if k == "CATEGORIES":
                val = [str(q) for q in x.cats]
            elif k in TEXT and k != "RESOURCES":
                val = str(x)
            elif k == "RESOURCES":
                val = None
            else:
                val = raw
            ps = {
                a: ([str(q) for q in b] if isinstance(b, (list, tuple)) else str(b))
                for a, b in getattr(x, "params", {}).items()
            }
            props.append((k, val, ps))
    return (
        c.name,
        sorted(props, key=lambda p: p[0]),
        [tree(s) for s in c.subcomponents],
    )


def ours(j):
    ps = []
    for p in j["properties"]:
        ps.append((p["name"], p["value"], p.get("params", {})))
    return (
        j["component"],
        sorted(ps, key=lambda p: p[0]),
        [ours(s) for s in j.get("components", [])],
    )


def flat(t):
    return [t[0]] + [p for p in t[1]] + [q for s in t[2] for q in flat(s)]


diffs = {}


def note(kind, f, d):
    diffs.setdefault(kind, []).append((os.path.basename(f), d))


def cmp(a, b, f):
    if a[0] != b[0]:
        note("component", f, (a[0], b[0]))
        return
    if len(a[1]) != len(b[1]) or [p[0] for p in a[1]] != [p[0] for p in b[1]]:
        note("props", f, ([p[0] for p in a[1]], [p[0] for p in b[1]]))
        return
    for (n, v, p), (m, w, q) in zip(a[1], b[1]):
        if n in TEXT and v is not None and v != w:
            note("text " + n, f, (v[:150], w[:150]))
        elif (
            n not in TEXT
            and re.sub(r"\s", "", str(v)).upper() != re.sub(r"\s", "", str(w)).upper()
        ):
            note("raw " + n, f, (str(v)[:100], str(w)[:100]))
        if {k: v for k, v in p.items()} != q:
            note("params " + n, f, (p, q))
    if len(a[2]) != len(b[2]):
        note("subs", f, (len(a[2]), len(b[2])))
        return
    for x, y in zip(a[2], b[2]):
        cmp(x, y, f)


files = sorted(glob.glob(sys.argv[1] + "/**/*.ics", recursive=True))


def one(f):
    d = open(f, "rb").read()
    return f, d, conv(d, "ics", "json")


stat = dict(both=0, ours_only=0, theirs_only=0, neither=0, rt=0, rtbad=0, theirrt=0)
with ThreadPoolExecutor(6) as ex:
    res = list(ex.map(one, files))
for f, d, (rc, o, e) in res:
    try:
        cals = Calendar.from_ical(d, multiple=True)
        th = True
    except Exception as x:
        th = False
        why = repr(x)[:100]
    us = rc in (0, 2)
    if us and th:
        stat["both"] += 1
        j = json.loads(o)
        if len(j) != len(cals):
            note("ncal", f, (len(cals), len(j)))
        else:
            for a, b in zip(cals, j):
                cmp(tree(a), ours(b), f)
    elif us:
        stat["ours_only"] += 1
    elif th:
        stat["theirs_only"] += 1
        note("refused", f, e.strip().split("\n")[-1][:160])
    else:
        stat["neither"] += 1
    if us:
        rc2, o2, e2 = conv(o, "json", "ics")
        rc3, o3, e3 = conv(o2, "ics", "json")
        ok = o3 == o
        stat["rt" if ok else "rtbad"] += 1
        if not ok:
            note("roundtrip", f, (e2.split("\n")[-2][:200],))
        if any(len(l) > 75 for l in o2.split(b"\r\n")):
            note("fold", f, "")
        if th:
            try:
                again = Calendar.from_ical(o2, multiple=True)
                if [tree(x) for x in again] != [tree(x) for x in cals]:
                    note(
                        "icalendar reads ours differently",
                        f,
                        [
                            (x, y)
                            for A, B in zip(again, cals)
                            for x, y in zip(flat(tree(A)), flat(tree(B)))
                            if x != y
                        ][:2],
                    )
                else:
                    stat["theirrt"] += 1
            except Exception as x:
                note("icalendar refuses ours", f, repr(x)[:200])
        rc4, o4, e4 = conv(d, "ics", "csv")
        if rc4 not in (0, 2):
            note("csv", f, e4[-200:])
        else:
            rc5, o5, e5 = conv(o4, "csv", "ics")
            if rc5 not in (0, 2):
                note("csv back", f, e5[-200:])
            else:
                rc6, o6, _ = conv(o5, "ics", "csv")
                import re as R

                fix = lambda o: R.sub(rb"\d+-[0-9a-f]{8}@sublime", b"", o).upper()
                if fix(o6) != fix(o4):
                    note(
                        "csv stable",
                        f,
                        [
                            (a, b)
                            for a, b in zip(
                                o4.decode().split("\n"), o6.decode().split("\n")
                            )
                            if a.upper()
                            != re.sub(r"\d+-[0-9a-f]{8}@sublime", "", b).upper()
                        ][:1],
                    )
print(stat)
for k, v in sorted(diffs.items()):
    print("##", k, len(v))
    [print("   ", x) for x in v[: int(sys.argv[2]) if len(sys.argv) > 2 else 4]]
