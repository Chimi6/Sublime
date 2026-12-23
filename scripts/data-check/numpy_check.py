#!/usr/bin/env python3
"""Arrays of every type, order and shape read as NumPy reads them, and tables
written as .npy loaded back by it."""

import numpy as np, subprocess, json, base64, sys, os, itertools, tempfile, csv, io, warnings

warnings.filterwarnings("ignore")
B = "target/release/sublime"
T = "temp/numpy-check"
os.makedirs(T, exist_ok=True)
rng = np.random.default_rng(5)
bad = 0
n = 0


def run(src, to, *o):
    dst = f"{T}/out.{to}"
    if os.path.exists(dst):
        os.remove(dst)
    r = subprocess.run([B, "convert", src, dst, *o], capture_output=True, text=True)
    return r, (open(dst, "rb").read() if os.path.exists(dst) else None)


def val(v):
    # expected json value of a numpy element
    if isinstance(v, np.void) and v.dtype.names:
        return {k: val(v[k]) for k in v.dtype.names}
    if isinstance(v, np.ndarray):
        return [val(x) for x in v]
    if isinstance(v, np.void):
        return base64.b64encode(v.tobytes()).decode()
    if isinstance(v, (np.bool_, bool)):
        return bool(v)
    if isinstance(v, np.integer):
        return int(v)
    if isinstance(v, np.bytes_) or isinstance(v, bytes):
        try:
            return v.decode()
        except UnicodeDecodeError:
            return v.decode("latin1")
    if isinstance(v, str):
        return str(v)
    if isinstance(v, (np.floating, float)):
        return ("f", v)
    if isinstance(v, (np.complexfloating, complex)):
        return ("c", v)
    raise Exception(type(v))


def same(e, g):
    if isinstance(e, tuple) and e[0] == "f":
        v = e[1]
        if isinstance(g, str):
            return g == {True: "nan"}.get(
                bool(np.isnan(v)), "inf" if v > 0 else "-inf"
            ) and not np.isfinite(np.float64(v))
        if isinstance(v, np.longdouble):
            return np.float64(v) == np.float64(g) and np.signbit(v) == np.signbit(g)
        return (
            isinstance(g, float) and type(v)(g) == v and np.signbit(v) == np.signbit(g)
        )
    if isinstance(e, tuple):
        v = e[1]
        c = complex(g.replace("+-", "-"))

        def q(a, b):
            return (np.isnan(a) and np.isnan(b)) or (
                np.float64(a) == b if isinstance(a, np.longdouble) else type(a)(b) == a
            )

        return q(v.real, c.real) and q(v.imag, c.imag)
    if isinstance(e, list):
        return isinstance(g, list) and len(e) == len(g) and all(map(same, e, g))
    if isinstance(e, dict):
        return (
            isinstance(g, dict)
            and list(e) == list(g)
            and all(same(e[k], g[k]) for k in e)
        )
    return type(e) == type(g) and e == g


def check(a, name, version=None):
    global bad, n
    n += 1
    p = f"{T}/in.npy"
    with open(p, "wb") as f:
        np.lib.format.write_array(f, a, version=version)
    r, o = run(p, "json")
    exp = val(a) if a.ndim else val(a[()])
    try:
        ok = r.returncode in (0, 2) and same(exp, json.loads(o))
    except Exception as x:
        ok = False
        r.stderr += repr(x)
    if not ok:
        bad += 1
        print(
            "JSON DIFF", name, a.shape, r.stderr[:300], (o or b"")[:200], str(exp)[:200]
        )
    # csv
    if (a.dtype.names and a.ndim <= 1) or (not a.dtype.names and a.ndim <= 2):
        r, o = run(p, "csv")
        if r.returncode not in (0, 2):
            bad += 1
            print("CSV FAIL", name, r.stderr[:200])
            return
        rows = list(csv.reader(io.StringIO(o.decode(), newline="")))
        if not a.dtype.names:
            two = (
                a.reshape((a.shape[0], -1) if a.ndim == 2 else (-1, 1)) if a.size else a
            )
            if a.size and (len(rows) != two.shape[0] or len(rows[0]) != two.shape[1]):
                bad += 1
                print("CSV SHAPE", name, a.shape, len(rows))
                return
            if a.size and a.dtype.kind in "iuSUb":
                e = [
                    [
                        str(x if not isinstance(x, (bytes, bool)) else val(x))
                        for x in row
                    ]
                    for row in two.tolist()
                ]
                if a.dtype.kind == "S":
                    e = [[val(x) for x in row] for row in two]
                if rows != e:
                    bad += 1
                    print("CSV DIFF", name, rows[:2], e[:2])
            if a.size and a.dtype.kind == "f":
                g = np.array(rows, dtype="f8")
                x = two.astype("f8") if a.itemsize >= 8 else g.astype(a.dtype)
                y = two.astype("f8") if a.itemsize >= 8 else two
                if not np.array_equal(x if a.itemsize < 8 else g, y, equal_nan=True):
                    bad += 1
                    print("CSV FLOAT", name)


def fill(dt, shape):
    d = np.dtype(dt)
    c = int(np.prod(shape))
    if d.kind == "b":
        a = rng.integers(0, 2, c).astype(d)
    elif d.kind in "iu":
        i = np.iinfo(d)
        a = np.array([i.min, i.max, 0, 1, i.max // 3] * (c // 5 + 1), dtype=d)[:c]
    elif d.kind == "f":
        f = np.finfo(d)
        base = np.array(
            [
                0.0,
                -0.0,
                np.nan,
                np.inf,
                -np.inf,
                f.max,
                f.min,
                f.tiny,
                f.smallest_subnormal,
                0.1,
                1 / 3,
                1e5,
                -2.5,
                123456.789,
            ],
            dtype=d,
        )
        a = (
            np.concatenate([base, rng.standard_normal(c).astype(d) * np.array(10, d)])[
                :c
            ]
            if c >= 14
            else rng.standard_normal(c).astype(d)
        )
    elif d.kind == "c":
        a = (rng.standard_normal(c) + 1j * rng.standard_normal(c)).astype(d)
        if c > 3:
            a[0] = complex(np.nan, -np.inf)
            a[1] = complex(-0.0, -0.0)
    elif d.kind in "SU":
        w = [
            "",
            "a",
            "héllo" if d.kind == "U" else "hello",
            'x,"y"',
            "a\nb",
            "😀" if d.kind == "U" else "zz",
            " lead ",
        ]
        a = np.array([w[i % 7] for i in range(c)], dtype=d)
    elif d.kind == "V":
        a = np.frombuffer(rng.bytes(c * d.itemsize), dtype=d)
    return a.astype(d).reshape(shape) if d.kind != "V" else a.reshape(shape)


types = (
    ["?"]
    + [
        o + t
        for t in [
            "i1",
            "i2",
            "i4",
            "i8",
            "u1",
            "u2",
            "u4",
            "u8",
            "f2",
            "f4",
            "f8",
            "f16",
            "c8",
            "c16",
            "c32",
            "U6",
        ]
        for o in "<>"
    ]
    + ["S6", "V5", "S1", "<U1"]
)
for dt in types:
    for shape in [
        (),
        (1,),
        (7,),
        (20,),
        (3, 5),
        (5, 1),
        (1, 4),
        (0,),
        (0, 2),
        (2, 3, 4),
        (2, 1, 3, 2),
    ]:
        a = fill(dt, shape)
        for order in "CF":
            if order == "F" and len(shape) < 2:
                continue
            b = np.asfortranarray(a) if order == "F" else a
            check(b, (dt, order, shape))
a = np.arange(6, dtype="<i4")
for v in [(1, 0), (2, 0), (3, 0)]:
    check(a, ("version", v), v)
rec = [
    np.dtype([("a", "<i4"), ("b", ">f8"), ("c", "S3"), ("d", "U2"), ("e", "?")]),
    np.dtype([("a", "i1"), ("b", "f8")], align=True),
    np.dtype([("pos", [("x", "f4"), ("y", ">i2")]), ("w", "f4", (2, 3))]),
    np.dtype([("arr", [("q", "u1", (2,))], (2,)), ("z", "c8")]),
    np.dtype(
        {
            "names": ["x", "y"],
            "formats": ["i2", "f4"],
            "offsets": [2, 8],
            "itemsize": 16,
        }
    ),
    np.dtype([(("a title", "n"), "i4"), ("m", "f2")]),
    np.dtype([("é\"'\\", "i4"), ("a b", "f4"), ("", "i2")]),
    np.dtype([("u", ">u2", (1,)), ("v", "V3")]),
]
for d in rec:
    for shape in [(), (1,), (4,), (2, 3)]:
        a = np.frombuffer(
            bytes(
                rng.integers(
                    0, 60, max(1, int(np.prod(shape))) * d.itemsize, dtype="u1"
                )
            ),
            dtype=d,
        )[: int(np.prod(shape))].reshape(shape)
        if d.names and "c" in d.names:
            a = a.copy()
            a["c"] = b"x,y"
            a["d"] = 'é"'
            a["e"] = True
        try:
            check(a, (str(d), shape))
        except Exception as x:
            print("EXC", d, repr(x)[:200])
        if len(shape) == 2:
            check(np.asfortranarray(a), (str(d), "F"))
print("arrays", n, "bad", bad)
# npz
z = {
    "a": np.arange(4),
    "b b/c": np.eye(2, dtype="f4"),
    "s": np.array("scalar"),
    "e": np.zeros((0, 2)),
}
for f in (np.savez, np.savez_compressed):
    f(f"{T}/z.npz", **z)
    r, o = run(f"{T}/z.npz", "json")
    j = json.loads(o)
    print(
        "npz",
        list(j) == list(z),
        all(same(val(v) if v.ndim else val(v[()]), j[k]) for k, v in z.items()),
        r.stderr[:200],
    )
import ast


# writing
def w(text, exp, ext="csv"):
    global bad
    open(f"{T}/t.{ext}", "w").write(text)
    r, o = run(f"{T}/t.{ext}", "npy")
    try:
        g = np.load(io.BytesIO(o))
        ok = (
            g.dtype == exp.dtype
            and g.shape == exp.shape
            and (
                np.array_equal(g, exp, equal_nan=g.dtype.kind == "f")
                if not g.dtype.names
                else all(
                    np.array_equal(g[k], exp[k], equal_nan=g[k].dtype.kind == "f")
                    for k in g.dtype.names
                )
            )
        )
        b = io.BytesIO()
        np.lib.format.write_array(b, exp)
        identical = b.getvalue() == o
    except Exception as x:
        ok = False
        g = repr(x)
        identical = 0
    print(
        "write",
        ok,
        "identical" if identical else "DIFFERENT BYTES",
        repr(text[:30]),
        r.stderr.strip()[:150],
    )
    if not ok:
        print("   ", g)


w("1,2\n3,4\n", np.array([[1, 2], [3, 4]]))
w("1\n2\n", np.array([1, 2]))
w("1.5,2\n,4\n", np.array([[1.5, 2], [np.nan, 4]]))
w("True\nFalse\n", np.array([True, False]))
w("18446744073709551615\n1\n", np.array([2**64 - 1, 1], dtype="u8"))
w(
    "x,y é,flag\n1,2.5,True\n-3,,False\n",
    np.array(
        [(1, 2.5, True), (-3, np.nan, False)],
        dtype=[("x", "i8"), ("y é", "f8"), ("flag", "?")],
    ),
)
w("it's,b\\c\n1,2\n", np.array([(1, 2)], dtype=[("it's", "i8"), ("b\\c", "i8")]))
w("1e400\n-0\n", np.array([np.inf, -0.0]))
w("nan\ninf\n", np.array([np.nan, np.inf]))
w("a\n", np.zeros(0, dtype=[("a", "f8")]))
w("1\t2\n", np.array([[1, 2]]), "tsv")
big = rng.standard_normal((300, 4))
w("\n".join(",".join(repr(float(x)) for x in r) for r in big) + "\n", big)
w("+1\n2\n", np.array([1, 2]))
w("1_000\n2\n", np.array([1, 2]))
w("-0\n1\n", np.array([0, 1]))
w(",\n1,2\n", np.array([[np.nan, np.nan], [1, 2]]))
w(
    ",".join("c%d" % i for i in range(5000)) + "\n" + ",".join(["1"] * 5000) + "\n",
    np.array([(1,) * 5000], dtype=[("c%d" % i, "i8") for i in range(5000)]),
)
