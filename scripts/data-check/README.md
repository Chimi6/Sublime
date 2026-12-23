# data-check

NumPy arrays, contacts and calendars held against the software they come from.
Run by hand, not in CI. The Python packages are for this only:

    python3 -m venv temp/venv
    temp/venv/bin/pip install numpy vobject icalendar
    cargo build --release

    temp/venv/bin/python scripts/data-check/numpy_check.py
    temp/venv/bin/python scripts/data-check/make_lines.py temp/lines
    temp/venv/bin/python scripts/data-check/ics_check.py temp/lines
    temp/venv/bin/python scripts/data-check/vcf_check.py temp/lines

The last two take any folder of `.ics` and `.vcf` files: the tests of
`collective/icalendar` and `py-vobject/vobject`, and the address books'
exports in `mangstadt/ez-vcard`, are what the notes in `DOCS/formats` count.
Each prints what differs; the notes say which differences are expected.
