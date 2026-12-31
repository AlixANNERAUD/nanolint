#!/usr/bin/env python3
"""Compares the async bodies of nanolint with the output of llvm-dwarfdump.

This script finds the bodies and their copies again, with its own parser of the
text that `llvm-dwarfdump` and `llvm-readelf` write. It shares no code with the
tool. It then compares the number of bodies, and the address, the size and the
parent function of each copy.

Usage: python3 tools/measure/bodies.py IMAGE...

The program `nanolint` must be in `target/release`. NANOLINT and LLVM_DWARFDUMP
in the environment select other programs.
"""

import collections
import concurrent.futures
import json
import os
import pathlib
import re
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
NANOLINT = os.environ.get("NANOLINT", ROOT / "target/release/nanolint")
DWARFDUMP = os.environ.get("LLVM_DWARFDUMP", "llvm-dwarfdump")
READELF = os.environ.get("LLVM_READELF", "llvm-readelf")

# The dump of a real image has tens of millions of lines. `grep` removes most
# of them. All the tags stay, because an attribute belongs to the tag before it.
LINES = (
    r"^0x[0-9a-f]+: +(DW_TAG|NULL)|^ +\[0x[0-9a-f]+, 0x[0-9a-f]+\)"
    r"|DW_AT_(name|linkage_name|low_pc|high_pc|ranges|abstract_origin|specification"
    r"|decl_file|decl_line|call_column)\s"
)
TAG = re.compile(r"^0x([0-9a-f]+):( +)DW_TAG_(\w+)")
RANGE = re.compile(r"\[0x([0-9a-f]+), 0x([0-9a-f]+)\)")
SCOPES = {"namespace", "structure_type", "enumeration_type", "union_type"}
CODE = {"subprogram", "inlined_subroutine"}
RUST = re.compile(r"_R|_ZN.*17h[0-9a-f]{16}E$")
ASYNCHRONOUS = re.compile(r"\{async_(gen_)?(fn|block|closure)#\d+\}")


class Entry:
    __slots__ = ("tag", "parent", "values", "ranges")

    def __init__(self, tag, parent):
        self.tag = tag
        self.parent = parent
        self.values = {}
        self.ranges = []


def text(value):
    """The text between the first and the last quotation mark."""
    return value[value.index('"') + 1 : value.rindex('"')] if '"' in value else value


def read_entries(image):
    """The scopes and the functions of the debug information, by offset."""
    dump = subprocess.Popen([DWARFDUMP, "--debug-info", image], stdout=subprocess.PIPE)
    lines = subprocess.Popen(
        ["grep", "-E", LINES],
        stdin=dump.stdout,
        stdout=subprocess.PIPE,
        text=True,
        errors="replace",
        env={**os.environ, "LC_ALL": "C"},
    )
    dump.stdout.close()
    entries = {}
    stack = []  # The indentation and the entry of each open scope.
    current = None
    for line in lines.stdout:
        if line.startswith("0x"):
            match = TAG.match(line)
            if not match:
                continue
            offset, indentation, tag = match.groups()
            indentation = len(indentation)
            while stack and stack[-1][0] >= indentation:
                stack.pop()
            current = None
            if tag in SCOPES or tag in CODE:
                current = Entry(tag, stack[-1][1] if stack else None)
                entries[int(offset, 16)] = current
                stack.append((indentation, current))
        elif current is not None:
            match = RANGE.search(line)
            if match and "DW_AT" not in line:
                current.ranges.append(tuple(int(part, 16) for part in match.groups()))
            else:
                name, _, value = line.strip().partition("\t")
                current.values[name[len("DW_AT_") :]] = value.strip()[1:].removesuffix(")")
    if dump.wait() != 0 or lines.wait() != 0:
        sys.exit(f"{image}: cannot read the debug information")
    return entries


def read_functions(image):
    """The names of the function symbols, by address."""
    output = subprocess.run(
        [READELF, "--symbols", "--wide", image], capture_output=True, text=True, check=True
    ).stdout
    arm = "EM_ARM" in subprocess.run(
        [READELF, "--file-header", "--elf-output-style=LLVM", image],
        capture_output=True,
        text=True,
        check=True,
    ).stdout
    functions = collections.defaultdict(dict)
    for line in output.splitlines():
        parts = line.split(maxsplit=7)
        if len(parts) == 8 and parts[3] == "FUNC" and parts[6].isdigit():
            address = int(parts[1], 16)
            functions[address & ~1 if arm else address][parts[7]] = int(parts[2], 0)
    return functions


def expected_bodies(image):
    entries = read_entries(image)
    functions = read_functions(image)

    def origin(entry):
        """Follows the references to the entry that has the name."""
        for _ in range(8):
            if "name" in entry.values:
                return entry
            value = entry.values.get("abstract_origin") or entry.values.get("specification")
            if value is None:
                return None
            entry = entries.get(int(value.split()[0], 16))
            if entry is None:
                return None
        return None

    def ranges(entry):
        if entry.ranges:
            return [(low, high) for low, high in entry.ranges if high > low]
        if "low_pc" in entry.values and "high_pc" in entry.values:
            low, high = (int(entry.values[name], 16) for name in ("low_pc", "high_pc"))
            return [(low, high)] if high > low else []
        return []

    def is_live(entry):
        """The linker kept the function: a symbol has the address and the size."""
        return any(
            low in functions
            and (low != 0 or high - low in functions[low].values())
            for low, high in ranges(entry)
        )

    def key(entry):
        parts = [text(entry.values["name"]).split("<")[0]]
        parent = entry.parent
        while parent is not None:
            parts.append(text(parent.values.get("name", "")))
            parent = parent.parent
        place = text(entry.values.get("decl_file", "")) + ":"
        return "::".join(reversed(parts)), place + entry.values.get("decl_line", "0")

    bodies = collections.defaultdict(list)
    counts = collections.Counter()
    described = {
        low
        for entry in entries.values()
        if entry.tag == "subprogram"
        for low, _ in ranges(entry)
    }
    counts["Rust functions without debug information"] = sum(
        address not in described and any(RUST.match(name) for name in names)
        for address, names in functions.items()
    )
    for entry in entries.values():
        if entry.tag not in CODE:
            continue
        definition = origin(entry)
        if definition is None or not ASYNCHRONOUS.match(text(definition.values["name"])):
            continue
        counts["entries"] += 1
        parts = ranges(entry)
        if not parts:
            counts["without code"] += 1
            continue
        function = entry
        while function is not None and function.tag != "subprogram":
            function = function.parent
        if function is None or not is_live(function):
            counts["removed by the linker"] += 1
            continue
        counts["several ranges"] += len(parts) > 1
        address = min(low for low, _ in parts)
        size = sum(high - low for low, high in parts)
        inlined = entry.tag == "inlined_subroutine"
        # Without a column, the entry is code that the compiler merged from two
        # or more calls. It is not a copy if the same function has the copies.
        merged = inlined and "call_column" not in entry.values
        bodies[key(definition)].append(((address, size, inlined), id(function), merged))
    for name, copies in bodies.items():
        complete = {function for _, function, merged in copies if not merged}
        kept = [copy for copy, function, merged in copies if not merged or function not in complete]
        counts["merged code"] += len(copies) - len(kept)
        bodies[name] = kept
    return bodies, counts


def compare(image):
    with tempfile.NamedTemporaryFile("w", suffix=".toml", dir=pathlib.Path(image).parent) as rules:
        rules.write("[async]\nlimit = 0\n")
        rules.flush()
        command = [NANOLINT, "--format", "json", "--configuration", rules.name, image]
        result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode not in (0, 1):
        return [f"{image}: {result.stderr.strip()}"], True
    report = json.loads(result.stdout)["async"]
    bodies, counts = expected_bodies(image)

    # Functions that the linker folded have one address, thus they are one copy.
    expected = {}
    for (name, place), copies in bodies.items():
        unique = sorted(set(copies))
        counts["folded or repeated"] += len(copies) - len(unique)
        counts["copies"] += len(unique)
        if len(unique) > 1:
            expected[name, place] = unique
    problems = []
    if report["bodies"] != len(bodies):
        problems.append(f"bodies: nanolint {report['bodies']}, llvm-dwarfdump {len(bodies)}")
    for body in report["copied"]:
        name, place = body["function"], body["location"]
        # The tool can write a path that is relative to the directory of the unit.
        keys = [key for key in expected if key[0] == name and key[1].endswith(place)]
        if len(keys) != 1:
            problems.append(f"{name} {place}: only nanolint finds copies")
            continue
        found = sorted(
            (copy["address"], copy["size"], copy["inlined_in"] is not None)
            for copy in body["copies"]
        )
        known = expected.pop(keys[0])
        if found != known:
            only = [hexadecimal(copy) for copy in found if copy not in known]
            missing = [hexadecimal(copy) for copy in known if copy not in found]
            problems.append(f"{name} {place}: only nanolint {only}, only llvm-dwarfdump {missing}")
    for (name, place), copies in expected.items():
        problems.append(f"{name} {place}: nanolint does not find {len(copies)} copies")

    copied = sum(len(body["copies"]) for body in report["copied"])
    extra = sum(body["extra"] for body in report["copied"])
    lines = [
        f"{image}: {len(bodies)} bodies, {counts['copies']} copies in total, "
        f"{len(report['copied'])} bodies with {copied} copies, {extra} extra bytes, "
        f"{len(problems)} differences"
    ]
    lines.append(f"    {dict(counts)}")
    lines.extend(f"    {problem}" for problem in problems[:20])
    return lines, bool(problems)


def hexadecimal(copy):
    address, size, inlined = copy
    return f"{address:#x}+{size}{' inlined' if inlined else ''}"


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    failed = False
    # The parser keeps some hundred megabytes for a large image.
    with concurrent.futures.ProcessPoolExecutor(2) as pool:
        for lines, problem in pool.map(compare, sys.argv[1:]):
            print("\n".join(lines), flush=True)
            failed |= problem
    sys.exit(failed)


if __name__ == "__main__":
    main()
