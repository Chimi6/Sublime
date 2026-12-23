#!/usr/bin/env python3
"""vcf_check.py FOLDER: each .vcf as vobject reads it, written back, and
through CSV."""

import sys, glob, json, subprocess, os, re
import vobject

B = "target/release/sublime"


def conv(data, f, t):
    r = subprocess.run(
        [B, "convert", "-", "-", "--from", f, "--to", t],
        input=data,
        capture_output=True,
    )
    return r.returncode, r.stdout, r.stderr.decode()


def flatv(v):
    if isinstance(v, vobject.vcard.Name):
        return [v.family, v.given, v.additional, v.prefix, v.suffix]
    if isinstance(v, vobject.vcard.Address):
        return [v.box, v.extended, v.street, v.city, v.region, v.code, v.country]
    if isinstance(v, bytes):
        import base64

        return base64.b64encode(v).decode()
    return v


def norm(v):
    if isinstance(v, list):
        v = [norm(x) for x in v]
        while v and v[-1] == "":
            v.pop()
        return v
    return v


files = sorted(glob.glob(sys.argv[1] + "/**/*.vcf", recursive=True))
st = dict(cards=0, props=0, bad=0)
for f in files:
    d = open(f, "rb").read()
    rc, o, e = conv(d, "vcf", "json")
    if rc not in (0, 2):
        print("REFUSED", f, e.strip().split("\n")[-1][:200])
        continue
    j = json.loads(o)
    r2, o2, e2 = conv(o, "json", "vcf")
    r3, o3, e3 = conv(o2, "vcf", "json")
    if o3 != o:
        print(
            "ROUNDTRIP",
            f,
            [
                (a, b)
                for A, B_ in zip(j, json.loads(o3 or "[]"))
                for a, b in zip(A["properties"], B_["properties"])
                if a != b
            ][:2],
            e2[-150:],
        )
    r4, o4, e4 = conv(d, "vcf", "csv")
    r5, o5, e5 = conv(o4, "csv", "vcf")
    r6, o6, e6 = conv(o5, "vcf", "csv")
    if o6 != o4:
        print(
            "CSV UNSTABLE",
            f,
            [
                (a, b)
                for a, b in zip(o4.decode().split("\n"), o6.decode().split("\n"))
                if a != b
            ][:1],
            e5[-200:],
        )
    for data, label in ((d, "orig"), (o2, "ours")):
        try:
            text = data.decode("utf-8-sig")
        except UnicodeDecodeError:
            text = data.decode("latin1")
        try:
            cards = list(vobject.readComponents(text, allowQP=True))
        except Exception as x:
            print("VOBJECT", label, f, repr(x)[:150])
            continue
        if len(cards) != len(j):
            print("NCARDS", label, f, len(cards), len(j))
            continue
        for c, g in zip(cards, j):
            st["cards"] += 1
            theirs = {}
            for l in c.lines():
                theirs.setdefault(l.name.upper(), []).append(l)
            mine = {}
            for p in g["properties"]:
                mine.setdefault(p["name"], []).append(p)
            theirs.pop("VERSION", None)
            if set(theirs) != set(mine):
                print("NAMES", label, f, set(theirs) ^ set(mine))
            for n in set(theirs) & set(mine):
                for t, m in zip(theirs[n], mine[n]):
                    st["props"] += 1
                    v = norm(flatv(t.value))
                    w = m["value"]
                    w = norm(w)
                    if n in ("N", "ADR"):
                        w = norm((w + [""] * 7)[: 5 if n == "N" else 7])
                        v = norm(v)
                    if v != w:
                        st["bad"] += 1
                        print(
                            "VALUE",
                            label,
                            os.path.basename(f),
                            n,
                            repr(v)[:140],
                            "|",
                            repr(w)[:140],
                        )
print(st)
