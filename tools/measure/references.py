#!/usr/bin/env python3
"""Compares the forbidden references of nanolint with the text of objdump.

GNU objdump writes the target of direct calls, the word that `l32r` loads, and
the address that `lui` or `auipc` makes with the next instruction. This script
reads that text with regular expressions and lists the functions of a section
that name an address in the forbidden ranges. It then compares this list with
the functions in the report of nanolint.

A difference needs a look at the instructions. objdump also decodes the padding
and the tables between the instructions of Xtensa code, and it can use the old
value of a register, thus it finds some addresses that do not exist.

Usage: python3 tools/measure/references.py OBJDUMP IMAGE SECTION START..END...

Example for an ESP32-C3 image:
  python3 tools/measure/references.py riscv64-unknown-elf-objdump image.elf \\
      .iram0.text 0x42000000..0x42800000 0x3C000000..0x3C800000
"""

import json
import pathlib
import re
import subprocess
import sys
import tempfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
SYMBOL = re.compile(r"^([0-9a-f]+) <(.+)>:$")
# `call8 4008a0b4 <name>`, `l32r a8, 40080400 <name> (3f42a0b4 <name>)` and
# `addi a0,a0,16 # 3c0a1010 <name>`
ADDRESS = re.compile(r"(?:^|[\s,(#])(?:0x)?([0-9a-f]{8})(?= <| \(|\)|$)")


def main():
    if len(sys.argv) < 5:
        sys.exit(__doc__)
    objdump, image, section, *texts = sys.argv[1:]
    ranges = [tuple(int(end, 0) for end in text.split("..")) for text in texts]

    def forbidden(address):
        return any(start <= address < end for start, end in ranges)

    command = [objdump, "-d", "--no-show-raw-insn", "-j", section, image]
    text = subprocess.run(command, capture_output=True, text=True, check=True).stdout
    expected = {}
    name = None
    for line in text.splitlines():
        if match := SYMBOL.match(line):
            name = match.group(2)
        elif "\t" in line and name:
            operands = line.split("\t", 2)[-1]
            found = {int(address, 16) for address in ADDRESS.findall(operands)}
            for address in filter(forbidden, found):
                expected.setdefault(name, set()).add(address)

    with tempfile.TemporaryDirectory(dir=pathlib.Path(image).resolve().parent) as directory:
        rules = pathlib.Path(directory) / "nanolint.toml"
        rules.write_text(
            f'[[forbidden]]\nname = "compare"\nfrom.sections = ["{section}"]\n'
            f"to.ranges = {json.dumps(texts)}\n"
        )
        program = ROOT / "target/release/nanolint"
        command = [program, "--format", "json", "--configuration", rules, image]
        result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode not in (0, 1):
        sys.exit(result.stderr)
    rule = json.loads(result.stdout)["forbidden"][0]
    found = {}
    for reference in rule["references"]:
        found.setdefault(reference["function"], set()).add(reference["target"])

    both = expected.keys() & found.keys()
    print(f"functions with a reference: {len(both)} in both")
    for title, one, other in (
        ("only objdump", expected, found),
        ("only nanolint", found, expected),
    ):
        names = sorted(one.keys() - other.keys())
        print(f"{title}: {len(names)}")
        for name in names[:20]:
            print(f"    {name}: {', '.join(hex(address) for address in sorted(one[name]))}")
    same = sum(expected[name] == found[name] for name in both)
    print(f"same set of addresses: {same} of {len(both)}")
    for name in sorted(both):
        if missing := expected[name] - found[name]:
            extra = found[name] - expected[name]
            print(f"    {name}: missing {[hex(a) for a in missing]}, extra {[hex(a) for a in extra]}")


if __name__ == "__main__":
    main()
