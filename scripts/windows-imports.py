#!/usr/bin/env python3
"""Lists the DLLs a Windows binary asks for, and fails when one of them is
the C runtime, which a fresh Windows may not have:

    python3 scripts/windows-imports.py target/x86_64-pc-windows-msvc/release/sublime.exe

Reads the import and the delay-import tables of a 64-bit PE file.
"""
import re
import struct
import sys

RUNTIME = re.compile(r"(vcruntime|msvcp|msvcr|concrt|vcomp|ucrtbase|api-ms-win-crt-)", re.IGNORECASE)
IMPORTS = (1, 20, 12)  # directory, entry size, where the name's address is
DELAYED_IMPORTS = (13, 32, 4)


def imported(image):
    header = struct.unpack_from("<I", image, 0x3C)[0]
    if image[header:header + 4] != b"PE\0\0":
        raise SystemExit("not a PE file")
    section_count = struct.unpack_from("<H", image, header + 6)[0]
    optional_size = struct.unpack_from("<H", image, header + 20)[0]
    optional = header + 24
    if struct.unpack_from("<H", image, optional)[0] != 0x20B:
        raise SystemExit("not a 64-bit PE file")
    sections = [
        struct.unpack_from("<IIII", image, optional + optional_size + 40 * index + 8)
        for index in range(section_count)
    ]

    def offset(address):
        for virtual_size, start, raw_size, raw_start in sections:
            if start <= address < start + max(virtual_size, raw_size):
                return address - start + raw_start
        raise SystemExit(f"address {address:#x} is in no section")

    names = []
    for directory, entry_size, name_at in (IMPORTS, DELAYED_IMPORTS):
        table = struct.unpack_from("<I", image, optional + 112 + 8 * directory)[0]
        if table == 0:
            continue
        entry = offset(table)
        while True:
            name = struct.unpack_from("<I", image, entry + name_at)[0]
            if name == 0:
                break
            start = offset(name)
            names.append(image[start:image.index(b"\0", start)].decode("ascii"))
            entry += entry_size
    return names


def main():
    with open(sys.argv[1], "rb") as binary:
        names = imported(binary.read())
    if not names:
        raise SystemExit("no imports found: every Windows program has some")
    print("\n".join(names))
    runtime = [name for name in names if RUNTIME.match(name)]
    if runtime:
        raise SystemExit(f"needs the C runtime: {', '.join(runtime)}")


main()
