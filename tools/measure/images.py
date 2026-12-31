#!/usr/bin/env python3
"""Checks public firmware images and prints a table for the README.

The images are the official MicroPython images for three ESP32 chips. The rules
are a stack limit and a rule for the code that runs while the flash is off.

Usage: python3 tools/measure/images.py DIRECTORY

DIRECTORY keeps the images. The script downloads the missing ones, about 65 MB
in total. The program `nanolint` must be in `target/release`. The time is the
shortest of five runs. The memory is the largest resident set of a run.
"""

import hashlib
import json
import os
import pathlib
import shutil
import sys
import time
import urllib.request

ROOT = pathlib.Path(__file__).resolve().parents[2]
PROGRAM = ROOT / "target/release/nanolint"
SOURCE = "https://micropython.org/resources/firmware/{}-20261231-v1.30.0.elf"
RUNS = 5
# Name, digest of the image, architecture, ranges of the flash.
IMAGES = [
    (
        "ESP32_GENERIC",
        "16a541a226caf953da2f66c3427ccb8245366d10ccd16e89dacc2099c4538125",
        "Xtensa",
        ["0x400D0000..0x40400000", "0x3F400000..0x3F800000"],
    ),
    (
        "ESP32_GENERIC_S3",
        "339eedca90cfa1e2cb87e1245acd0048e81ee5191d5317762b6f107dcde56395",
        "Xtensa",
        ["0x42000000..0x44000000", "0x3C000000..0x3E000000"],
    ),
    (
        "ESP32_GENERIC_C3",
        "940cb4a5b032a11537ab9e7641aab1c42bf64623b5de5b272f99311f1014a3f6",
        "RISC-V",
        ["0x42000000..0x42800000", "0x3C000000..0x3C800000"],
    ),
]


def fetch(path, name, digest):
    """Downloads an image that is missing, and checks its digest.

    Linux adds the peak memory of this process to the peak of a program that it
    starts. Thus the script never holds a complete image.
    """
    if not path.exists():
        with urllib.request.urlopen(SOURCE.format(name)) as response:
            with path.open("wb") as file:
                shutil.copyfileobj(response, file)
    with path.open("rb") as file:
        if hashlib.file_digest(file, "sha256").hexdigest() != digest:
            sys.exit(f"{path}: wrong digest")


def run(arguments, output):
    """Runs the program. Returns the exit code, the seconds and the KiB."""
    with output.open("wb") as file:
        start = time.monotonic()
        process = os.posix_spawn(
            arguments[0],
            arguments,
            os.environ,
            file_actions=[(os.POSIX_SPAWN_DUP2, file.fileno(), 1)],
        )
        _, status, usage = os.wait4(process, 0)
    return os.waitstatus_to_exitcode(status), time.monotonic() - start, usage.ru_maxrss


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    directory = pathlib.Path(sys.argv[1])
    print("| Image | Architecture | Functions measured | Not measured "
          "| References to the flash | Time | Memory |")
    print("| --- | --- | --- | --- | --- | --- | --- |")
    for name, digest, architecture, ranges in IMAGES:
        image = directory / f"{name}.elf"
        fetch(image, name, digest)
        rules = directory / f"{name}.toml"
        rules.write_text(
            '[stack]\nlimit = 1024\n[[forbidden]]\nname = "flash"\n'
            f'from.sections = [".iram0.text"]\nto.ranges = {json.dumps(ranges)}\n'
        )
        output = directory / f"{name}.json"
        arguments = [str(PROGRAM), "--format", "json", "--configuration", str(rules), str(image)]
        results = [run(arguments, output) for _ in range(RUNS)]
        if any(code != 1 for code, _, _ in results):
            sys.exit(f"{name}: the exit code is not 1")
        report = json.loads(output.read_text())
        stack = report["stack"]
        print(
            f"| `{name}` | {architecture} | {len(stack['frames'])} "
            f"| {len(stack['not_measured'])} | {len(report['forbidden'][0]['references'])} "
            f"| {min(seconds for _, seconds, _ in results):.2f} s "
            f"| {max(memory for _, _, memory in results) / 1024:.0f} MiB |"
        )


if __name__ == "__main__":
    main()
