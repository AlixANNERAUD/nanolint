#!/usr/bin/env python3
"""Makes files that are small and very expensive to check, and measures them.

A fuzzer does not find these files in some minutes. Each one uses the same
bytes many times: symbols that overlap, tables that all the units share, long
lists. The time and the memory must stay near those of an ordinary file.

Usage: python3 fuzz/hostile.py DIRECTORY [CASE...]

NANOLINT in the environment selects another program than `target/release`.
"""

import concurrent.futures
import os
import pathlib
import resource
import struct
import subprocess
import sys
import time

ROOT = pathlib.Path(__file__).resolve().parents[1]
NANOLINT = os.environ.get("NANOLINT", str(ROOT / "target/release/nanolint"))
SECONDS = 25
MEMORY = 1536  # In MiB.
SIZE = 1 << 20  # Bytes of the largest part of each file.
CODE = 0x08000000
RULES = {
    "stack": "[stack]\nlimit = 100\n",
    "async": "[async]\nlimit = 0\n",
    "forbidden": '[[forbidden]]\nname = "a"\nfrom.ranges = ["0..0x80000000"]\n'
    'to.ranges = ["0..0x100000000"]\n',
}
RETURN = b"\x70\x47"


def leb(value):
    result = b""
    while value > 127:
        result += bytes([value & 127 | 128])
        value >>= 7
    return result + bytes([value])


def elf(sections, symbols=b"", names=b"\0", machine=40):
    """An ELF file. A section is (name, flags, address, data).

    Sections with the same data object share the bytes in the file.
    """
    table = [*sections, (".symtab", 0, 0, symbols), (".strtab", 0, 0, names)]
    texts = b"\0"
    headers = b"\0" * 40
    offsets = {}
    content = b""
    strings = len(table)
    for name, flags, address, data in table:
        if id(data) not in offsets:
            content += b"\0" * (-len(content) % 4)
            offsets[id(data)] = 52 + len(content)
            content += data
        kind, link, entry = {".symtab": (2, strings, 16), ".strtab": (3, 0, 0)}.get(name, (1, 0, 0))
        headers += struct.pack(
            "<10I", len(texts), kind, flags, address, offsets[id(data)], len(data), link, 0, 4, entry
        )
        texts += name.encode() + b"\0"
    headers += struct.pack("<10I", 0, 3, 0, 0, 52 + len(content), len(texts), 0, 0, 1, 0)
    content += texts
    content += b"\0" * (-len(content) % 4)
    start = b"\x7fELF\x01\x01\x01" + b"\0" * 9
    start += struct.pack(
        "<HHIIIIIHHHHHH", 2, machine, 1, 0, 0, 52 + len(content), 0, 52, 32, 0, 40,
        len(table) + 2, len(table) + 1,
    )
    return start + content + headers


def symbol(name, address, size, section=1, kind=2):
    return struct.pack("<IIIBBH", name, address, size, kind, 0, section)


def text(data=RETURN * 8):
    return (".text", 6, CODE, data)


def functions(count, address, size, name=1):
    return b"\0" * 16 + b"".join(
        symbol(name, address(index) | 1, size(index)) for index in range(count)
    )


# Machine code and symbols.


def overlapping_functions():
    """Each function continues to the end of the section."""
    data = b"\x00\xbf" * (SIZE // 2 - 1) + RETURN
    symbols = functions(SIZE // 16, lambda index: CODE + 2 * index, lambda _: SIZE)
    return elf([text(data)], symbols, b"\0a\0")


def overlapping_data():
    """The same, but the file says that the code is data."""
    symbols = functions(SIZE // 16, lambda index: CODE + 2 * index, lambda _: SIZE)
    symbols += symbol(3, CODE, 0, kind=0)
    return elf([text(b"\0" * SIZE)], symbols, b"\0a\0$d\0")


def branches():
    """Conditional branches backwards, with a push before each one."""
    count = SIZE // 4
    data = b"".join(
        b"\x01\xb4" + struct.pack("<H", 0xD000 | (-min(index * 2 + 3, 128) & 0xFF))
        for index in range(count)
    )
    return elf([text(data + RETURN)], functions(1, lambda _: CODE, lambda _: len(data) + 2), b"\0a\0")


def unknown_jumps():
    """Each jump to an unknown place has a deeper stack than the one before."""
    data = b"\x10\xb5\x9f\x46" + b"\x10\xb4\x9f\x46" * SIZE
    symbols = functions(1, lambda _: CODE, lambda _: len(data))
    mark = struct.pack("<IIIBBH", 3, CODE, 0, 0, 0, 1)
    return elf([text(data)], symbols + mark, b"\0a\0$t\0")


def many_sections():
    """Many small sections start between the start of the code and each instruction."""
    data = b"\x00\xbf" * (SIZE // 2 - 1) + RETURN
    small = data[:2]
    sections = [text(data)]
    sections += [(".a", 2, CODE + 2 + index, small) for index in range(4000)]
    symbols = functions(1, lambda _: CODE + 8192, lambda _: SIZE - 8192)
    return elf(sections, symbols, b"\0a\0")


def shared_sections():
    """Many sections hold the same bytes, and no symbol covers them."""
    data = b"\x01\x02" * (SIZE // 2)
    sections = [(".text", 6, 0x100000 * index, data) for index in range(1000)]
    return elf(sections, functions(1, lambda _: 0, lambda _: 2), b"\0a\0")


def long_symbol():
    """All the symbols have one long name with a valid form."""
    names = b"\0_RNv" + b"C1a" + b"\0"
    name = b"_R" + b"INvC1a1b" + b"RRRRRh" * (SIZE // 6) + b"E"
    names = b"\0" + name + b"\0"
    count = SIZE // 16
    data = RETURN * count
    return elf([text(data)], functions(count, lambda index: CODE + 2 * index, lambda _: 2), names)


def unfinished_names():
    """The table of names has no end."""
    count = SIZE // 16
    symbols = functions(count, lambda index: CODE + 2 * index, lambda _: 2)
    symbols += symbol(0, CODE, 2)
    return elf([text(RETURN * count)], symbols, b"a" * SIZE)


def many_names():
    """Each function has a name of the largest length in the report."""
    count = SIZE // 16
    symbols = functions(count, lambda index: CODE + 2 * index, lambda _: 2)
    return elf([text(RETURN * count)], symbols, b"\0" + b"a" * 600 + b"\0")


def references():
    """Each instruction makes an address, and the functions overlap."""
    data = b"\x40\xf2\x01\x00" * (SIZE // 4 - 1) + RETURN * 2
    symbols = functions(4096, lambda index: CODE + 4 * index, lambda _: SIZE)
    return elf([text(data)], symbols, b"\0a\0")


# Debug information.

SUBPROGRAM = 0x2E
NAME, LINKAGE, FILE, LINE, LOW, HIGH = 0x03, 0x6E, 0x3A, 0x3B, 0x11, 0x12
STATEMENTS, ABSTRACT, RANGES = 0x10, 0x31, 0x55
STRP, DATA1, ADDRESS, DATA4, OFFSET, PRESENT, REFERENCE = 0x0E, 0x0B, 0x01, 0x06, 0x17, 0x19, 0x13


def abbreviation(code, tag, children, *attributes):
    result = leb(code) + leb(tag) + bytes([children])
    for name, form in attributes:
        result += leb(name) + leb(form)
    return result + b"\0\0"


def unit(entries, abbreviations=0):
    content = struct.pack("<HIB", 4, abbreviations, 4) + entries
    return struct.pack("<I", len(content)) + content


def lines(files=b"a\0\0\0\0"):
    header = b"\x01\x01\x01\xfb\x0e\x0d" + bytes([0, 1, 1, 1, 1, 0, 0, 0, 1, 0, 0, 1])
    header += b"\0" + files + b"\0"
    content = struct.pack("<HI", 4, len(header)) + header
    return struct.pack("<I", len(content)) + content


def debug(information, abbreviations, strings=b"\0", line=None, ranges=b""):
    sections = [
        text(),
        (".debug_info", 0, 0, information),
        (".debug_abbrev", 0, 0, abbreviations),
        (".debug_str", 0, 0, strings),
        (".debug_line", 0, 0, lines() if line is None else line),
        (".debug_ranges", 0, 0, ranges),
    ]
    return elf(sections, functions(1, lambda _: CODE, lambda _: 16), b"\0a\0")


UNIT = abbreviation(1, 0x11, 1, (STATEMENTS, OFFSET))
BODY = abbreviation(
    2, SUBPROGRAM, 0, (NAME, STRP), (LINKAGE, STRP), (FILE, DATA1), (LINE, DATA4)
)
BODY_NAME = b"\0{async_fn#0}\0"


def shared_abbreviations():
    """Pairs of units use one table, each pair from another entry."""
    code = lambda index: leb((1 << 14) + index)
    count = SIZE // 7
    table = b"".join(code(index) + leb(0x11) + b"\0\0\0" for index in range(count))
    width = len(code(0)) + 4
    information = b"".join(
        unit(code(index), index * width) for _ in range(2) for index in range(20000)
    )
    return debug(information, table + b"\0")


def shared_unit_name():
    """All the units have one long name and one long directory."""
    # The file repeats the attribute, and the last name is the long one.
    root = abbreviation(1, 0x11, 0, (NAME, 8), (NAME, STRP), (0x1B, STRP))
    information = unit(b"\1" + bytes(9)) * 60000
    return debug(information, root + b"\0", b"a" * 4 * SIZE + b"\0")


def shared_files():
    """All the units use one long list of source files."""
    information = unit(b"\1\0\0\0\0\0") * 60000
    return debug(information, UNIT + b"\0", line=lines(b"a\0\0\0\0" * (SIZE // 5)))


def empty_attributes():
    """Each entry has one byte and many attributes."""
    wide = abbreviation(2, SUBPROGRAM, 0, *[(0x3F, PRESENT)] * (SIZE // 2))
    information = unit(b"\1\0\0\0\0" + b"\2" * SIZE)
    return debug(information, UNIT + wide + b"\0")


def few_empty_attributes():
    """The same, just below the number that the tool counts."""
    wide = abbreviation(2, SUBPROGRAM, 0, *[(0x3F, PRESENT)] * 16)
    information = unit(b"\1\0\0\0\0" + b"\2" * (4 * SIZE))
    return debug(information, UNIT + wide + b"\0")


def bodies(strings, linkage, count=SIZE // 13):
    entry = lambda index: b"\2" + struct.pack("<IIBI", 1, linkage, 1, index)
    information = unit(b"\1\0\0\0\0" + b"".join(map(entry, range(count))))
    return information, UNIT + BODY + b"\0", strings


def shared_symbol():
    """All the bodies have one long symbol."""
    name = b"_RINvC1a1b" + b"RRRRRh" * (60000 // 6) + b"E\0"
    return debug(*bodies(BODY_NAME + name, len(BODY_NAME)))


def shared_text():
    """The symbols have no end."""
    return debug(*bodies(BODY_NAME + b"a" * SIZE, len(BODY_NAME)))


def shared_path():
    """All the bodies have one long source path."""
    path = b"\xff" * 60000
    return debug(*bodies(BODY_NAME, 0), line=lines(path + b"\0\0\0\0"))


def deep_tree():
    """Scopes in scopes, with one long name that is not correct text."""
    scope = abbreviation(3, 0x39, 1, (NAME, STRP))
    name = b"\xff" * 4000 + b"\0"
    entry = b"\3" + struct.pack("<I", len(BODY_NAME))
    body = b"\2" + struct.pack("<IIBI", 1, 0, 1, 1)
    information = unit(b"\1\0\0\0\0" + entry * (SIZE // 5) + body * 1000)
    return debug(information, UNIT + BODY + scope + b"\0", BODY_NAME + name)


def shared_ranges():
    """All the entries use one long list that has no range."""
    instance = abbreviation(3, SUBPROGRAM, 0, (ABSTRACT, REFERENCE), (RANGES, OFFSET))
    body = b"\2" + struct.pack("<IIBI", 1, 0, 1, 1)
    start = b"\1\0\0\0\0" + body
    entry = b"\3" + struct.pack("<II", 11 + 5, 0)
    information = unit(start + entry * (SIZE // 9))
    ranges = struct.pack("<II", 0xFFFFFFFF, 0) * (SIZE // 8) + b"\0" * 8
    return debug(information, UNIT + BODY + instance + b"\0", BODY_NAME, ranges=ranges)


def inlined_copies():
    """One function holds a very large number of copies with a long name."""
    parent = abbreviation(3, SUBPROGRAM, 1, (LOW, ADDRESS), (HIGH, DATA4))
    copy = abbreviation(4, 0x1D, 0, (ABSTRACT, REFERENCE), (LOW, ADDRESS), (HIGH, DATA1))
    name = b"_RINvC1a1b" + b"RRRRRh" * 100 + b"E\0"
    body = b"\2" + struct.pack("<IIBI", 1, len(BODY_NAME), 1, 1)
    information = b"\1\0\0\0\0" + body + b"\3" + struct.pack("<II", CODE, 16)
    information += b"".join(
        b"\4" + struct.pack("<IIB", 11 + 5, CODE + index, 1) for index in range(SIZE // 10)
    )
    return debug(unit(information), UNIT + BODY + parent + copy + b"\0", BODY_NAME + name)


CASES = {
    "forbidden": [
        overlapping_functions, overlapping_data, branches, many_sections, shared_sections,
        long_symbol, unfinished_names, many_names, references,
    ],
    "stack": [
        overlapping_functions, overlapping_data, branches, unknown_jumps, many_names, long_symbol,
    ],
    "async": [
        shared_abbreviations, shared_unit_name, shared_files, empty_attributes, few_empty_attributes,
        shared_symbol, shared_text, shared_path, deep_tree, shared_ranges, inlined_copies,
    ],
}


def measure(directory, check, case):
    image = directory / f"{case.__name__}.elf"
    limit = MEMORY << 20
    command = [NANOLINT, "--format", "json", "--configuration", directory / f"{check}.toml", image]
    start = time.monotonic()
    process = subprocess.Popen(
        command,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.PIPE,
        preexec_fn=lambda: (
            resource.setrlimit(resource.RLIMIT_AS, (limit, limit)),
            resource.setrlimit(resource.RLIMIT_CPU, (SECONDS, SECONDS)),
        ),
    )
    message = process.stderr.read().decode(errors="replace").strip()
    _, status, usage = os.wait4(process.pid, 0)
    process.returncode = os.waitstatus_to_exitcode(status)
    elapsed = time.monotonic() - start
    good = process.returncode in (0, 1, 2)
    print(
        f"{'ok  ' if good else 'FAIL'} {check:9} {case.__name__:23} "
        f"{image.stat().st_size / 1e6:5.1f} MB {usage.ru_utime + usage.ru_stime:6.2f} s "
        f"{usage.ru_maxrss // 1024:5} MiB  exit {process.returncode} "
        f"{message.split(': ', 2)[-1][:90]}",
        flush=True,
    )
    return good


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    directory = pathlib.Path(sys.argv[1]).resolve()
    directory.mkdir(parents=True, exist_ok=True)
    for check, rules in RULES.items():
        (directory / f"{check}.toml").write_text(rules)
    selected = [
        (check, case)
        for check, cases in CASES.items()
        for case in cases
        if len(sys.argv) == 2 or case.__name__ in sys.argv[2:]
    ]
    for case in {case for _, case in selected}:
        (directory / f"{case.__name__}.elf").write_bytes(case())
    with concurrent.futures.ThreadPoolExecutor(3) as pool:
        results = list(pool.map(lambda item: measure(directory, *item), selected))
    sys.exit(not all(results))


if __name__ == "__main__":
    main()
