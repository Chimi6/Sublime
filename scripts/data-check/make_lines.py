#!/usr/bin/env python3
"""make_lines.py OUT: cards by vobject and calendars by icalendar, each text
property holding each kind of escape."""

import os, sys

OUT = sys.argv[1]
os.makedirs(OUT, exist_ok=True)
import vobject, icalendar, datetime as D, base64
from icalendar import Calendar, Event, Todo, Alarm, Journal, FreeBusy

T = [
    "plain",
    "a,b;c:d",
    "back\\slash \\n not a break",
    "line\nbreak\n\nend",
    "quote \"x\" 'y'",
    "émoji 😀 日本語 " * 6,
    " lead and trail ",
    "tab\there",
    "\\",
    "\\,",
    ";;,,",
    "x" * 200,
    "http://a.b/c?d=1;e=2,3",
    "^n ^^ ^' caret",
    "%41 =3D=20 qp=",
]
for i, t in enumerate(T):
    c = vobject.vCard()
    for n in [
        "fn",
        "note",
        "title",
        "role",
        "email",
        "tel",
        "label",
        "nickname",
        "sort-string",
        "mailer",
        "prodid",
        "uid",
        "url",
        "class",
        "x-custom",
        "rev",
        "key",
        "sound",
        "tz",
        "geo",
        "bday",
        "source",
        "name",
        "profile_x",
    ]:
        try:
            c.add(n).value = (
                t
                if n
                not in (
                    "uid",
                    "url",
                    "key",
                    "sound",
                    "tz",
                    "geo",
                    "bday",
                    "rev",
                    "source",
                    "class",
                    "mailer",
                )
                or not set("\n") & set(t)
                else t.replace("\n", " ")
            )
        except Exception as e:
            print(n, e)
    c.add("n").value = vobject.vcard.Name(
        family=t, given="G" + t, additional=["a", t], prefix="", suffix=t
    )
    a = c.add("adr")
    a.value = vobject.vcard.Address(
        street=t, city=t, region=["r1", "r2"], code="1", country=t, box=t, extended=""
    )
    a.type_param = ["HOME", "PREF"]
    c.add("org").value = [t, "unit " + t, "x"]
    c.add("categories").value = [t, "two"]
    p = c.add("photo")
    p.encoding_param = "b"
    p.type_param = "JPEG"
    p.value = bytes(range(256)) * 3
    e = c.add("email")
    e.value = "a@b"
    e.type_param = ["INTERNET", "WORK"]
    e.x_note_param = "p q,r;s:t"
    open(f"{OUT}/v{i}.vcf", "wb").write(c.serialize(validate=False).encode())
    cal = Calendar()
    cal.add("prodid", t.replace("\n", " "))
    cal.add("version", "2.0")
    cal.add("method", "PUBLISH")
    cal.add("x-wr-calname", t.replace("\n", " "))
    for K in (Event, Todo, Journal):
        ev = K()
        for n in [
            "summary",
            "description",
            "comment",
            "contact",
            "uid",
            "related-to",
            "location",
        ][: 7 if K is not Journal else 6]:
            ev.add(n, t)
        ev.add("dtstamp", D.datetime(2024, 1, 2, 3, 4, 5, tzinfo=D.timezone.utc))
        ev.add("dtstart", D.datetime(2024, 2, 29, 23, 59, 59))
        if K is Event:
            ev.add("dtend", D.date(2024, 3, 1))
            ev.add("transp", "OPAQUE")
            ev.add("resources", [t, "b"])
        if K is Todo:
            ev.add("duration", D.timedelta(days=1, hours=2))
            ev.add("completed", D.datetime(2024, 1, 2, tzinfo=D.timezone.utc))
            ev.add("percent-complete", 5)
        ev.add("categories", [t, "B"])
        ev.add("class", "PRIVATE")
        ev.add("status", "CONFIRMED")
        ev.add("priority", 5)
        ev.add("sequence", 2)
        ev.add("url", "http://x.y/z,1;2")
        ev.add("rrule", {"freq": "weekly", "byday": ["MO", "TU"], "count": 4})
        ev.add("exdate", [D.datetime(2024, 3, 7, 23, 59, 59)])
        ev.add("rdate", [D.date(2024, 5, 5)])
        ev.add("geo", (1.5, -2.5))
        ev.add("attach", "http://f/g")
        a = icalendar.vCalAddress("mailto:ann@example.com")
        a.params["cn"] = t.replace("\n", " ").replace('"', "'")
        a.params["role"] = "OPT-PARTICIPANT"
        ev.add("attendee", a, encode=0)
        o = icalendar.vCalAddress("mailto:o@example.com")
        o.params["CN"] = "Last, First"
        ev["organizer"] = o
        if K is not Journal:
            al = Alarm()
            al.add("action", "DISPLAY")
            al.add("description", t)
            al.add("trigger", D.timedelta(minutes=-15))
            ev.add_component(al)
        cal.add_component(ev)
    fb = FreeBusy()
    fb.add("uid", "f")
    fb.add("comment", t)
    cal.add_component(fb)
    open(f"{OUT}/c{i}.ics", "wb").write(cal.to_ical())
