#!/usr/bin/env python3
"""Builds the firmware images that the integration tests read.

Usage: python3 tools/fixtures/build.py [--output DIRECTORY] [--toolchain NAME] [ARCHITECTURE...]

Without an architecture, the script builds all of them. The architecture
`xtensa-esp32` needs the Rust toolchain `esp`. The others use the current
toolchain, or the one that `--toolchain` names.
"""

import argparse
import os
import pathlib
import shutil
import subprocess
import sys

HERE = pathlib.Path(__file__).resolve().parent
ROOT = HERE.parents[1]
COMMITTED = ROOT / "crates/nanolint/tests/fixtures"

# Directory and target.
ARCHITECTURES = {
    "thumbv6m": "thumbv6m-none-eabi",
    "thumbv7em": "thumbv7em-none-eabihf",
    "riscv32imac": "riscv32imac-unknown-none-elf",
    "xtensa-esp32": "xtensa-esp32-none-elf",
}
# The check of async bodies reads the debug information. The other images do
# not have it: they are smaller, and the tests need an image without it.
WITH_DEBUG = ["asynchronous", "correct"]
WITHOUT_DEBUG = ["assembly", "forbidden", "stack"]
LARGEST = 100_000


def run(command, **options):
    return subprocess.run(command, check=True, text=True, **options)


def esp_linker(sysroot):
    """Finds the GCC that the toolchain `esp` contains."""
    found = sorted(pathlib.Path(sysroot).glob("xtensa-esp-elf/*/*/bin/xtensa-esp32-elf-gcc"))
    if not found:
        sys.exit(f"{sysroot} has no xtensa-esp32-elf-gcc")
    return found[-1]


def build(architecture, output, toolchain):
    target = ARCHITECTURES[architecture]
    xtensa = architecture.startswith("xtensa")
    if xtensa:
        toolchain = "esp"
    selected = [f"+{toolchain}"] if toolchain else []
    sysroot = run(
        ["rustc", *selected, "--print", "sysroot"], cwd=HERE, stdout=subprocess.PIPE
    ).stdout.strip()
    environment = dict(os.environ)
    cargo_home = os.environ.get("CARGO_HOME") or pathlib.Path.home() / ".cargo"

    # The last prefix that matches wins, thus the general one is first.
    flags = [
        f"--remap-path-prefix={pathlib.Path.home()}=/home",
        f"--remap-path-prefix={cargo_home}=/cargo",
        f"--remap-path-prefix={sysroot}=/toolchain",
        f"--remap-path-prefix={ROOT}=/nanolint",
    ]
    if not xtensa:
        # The linker aligns the segments in the file to large pages by default.
        flags += ["-Clink-arg=--nmagic"]
    options = ["--release", "--locked", "--target", target]
    if xtensa:
        options += ["-Zbuild-std=core"]
        flags += [f"-Clinker={esp_linker(sysroot)}", "-Clink-arg=-nostartfiles"]
    # Runs the programs of the toolchain, not wrappers that `PATH` can have.
    # Some of them do not know `-Zbuild-std`.
    programs_directory = pathlib.Path(sysroot) / "bin"
    environment["RUSTC"] = str(programs_directory / "rustc")
    environment.pop("RUSTFLAGS", None)
    for variable in ("RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"):
        environment.pop(variable, None)
    environment["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)

    directory = pathlib.Path(os.environ.get("CARGO_TARGET_DIR") or HERE / "target").resolve()
    for programs, strip in [(WITH_DEBUG, "none"), (WITHOUT_DEBUG, "debuginfo")]:
        environment["CARGO_PROFILE_RELEASE_STRIP"] = strip
        environment["CARGO_TARGET_DIR"] = str(directory)
        selection = [option for program in programs for option in ("--bin", program)]
        command = [programs_directory / "cargo", "build", *options, *selection]
        run(command, cwd=HERE, env=environment)
        for program in programs:
            result = directory / target / "release" / program
            check(result)
            destination = output / architecture / f"{program}.elf"
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(result, destination)
            print(f"{destination.stat().st_size:>7} {architecture}/{program}.elf")


def check(image):
    """The images are public. They must not contain a path of this computer."""
    content = image.read_bytes()
    for path in (pathlib.Path.home(), ROOT):
        if str(path).encode() in content:
            sys.exit(f"{image} contains the path {path}")
    if len(content) > LARGEST:
        sys.exit(f"{image} has {len(content)} bytes, the limit is {LARGEST}")


def main():
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    parser.add_argument("architecture", nargs="*", help=", ".join(ARCHITECTURES))
    parser.add_argument("--output", type=pathlib.Path, default=COMMITTED)
    parser.add_argument("--toolchain", help="Rust toolchain, not for Xtensa")
    arguments = parser.parse_args()
    for architecture in arguments.architecture:
        if architecture not in ARCHITECTURES:
            parser.error(f"unknown architecture {architecture!r}")
    for architecture in arguments.architecture or ARCHITECTURES:
        build(architecture, arguments.output.resolve(), arguments.toolchain)


if __name__ == "__main__":
    main()
