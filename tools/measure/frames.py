#!/usr/bin/env python3
"""Compares the frames of nanolint with the frames that the compilers report.

GCC and Clang write the frame of each function to a file with the option
`-fstack-usage`. This script compiles SQLite, which is one large C file, with
each compiler that it finds, links it, and compares the numbers.

Usage: python3 tools/measure/frames.py DIRECTORY [NAME...]

DIRECTORY keeps the source, the objects and the images. NAME selects some of
the configurations. The program `nanolint` must be in `target/release`.
"""

import concurrent.futures
import glob
import hashlib
import json
import os
import pathlib
import shutil
import subprocess
import sys
import urllib.request
import zipfile

ROOT = pathlib.Path(__file__).resolve().parents[2]
SOURCE = "https://sqlite.org/2026/sqlite-amalgamation-3550000.zip"
DIGEST = "c3408626159420e3096ff78825648787eb92e3e1250ecbae1ea096cfeb1fd782"

# The headers of newlib do not depend on the architecture for this source.
HEADERS = ["-isystem", "/usr/lib/arm-none-eabi/include"]
THUMB = ["-mthumb"]
CLANG_THUMB = ["--target=thumbv7em-none-eabi", "-mcpu=cortex-m4", *HEADERS]
CLANG_RISCV = ["--target=riscv32-none-elf", "-march=rv32imac", "-mabi=ilp32", *HEADERS]
GCC_RISCV = ["-march=rv32imac_zicsr", "-mabi=ilp32", *HEADERS]
CONFIGURATIONS = {
    "arm-gcc-m0": ("arm-none-eabi-gcc", ["-mcpu=cortex-m0", *THUMB, "-Os"]),
    "arm-gcc-m4": ("arm-none-eabi-gcc", ["-mcpu=cortex-m4", *THUMB, "-O2"]),
    "arm-clang-m4": ("clang", [*CLANG_THUMB, "-Os"]),
    "riscv-gcc": ("riscv64-unknown-elf-gcc", [*GCC_RISCV, "-O2"]),
    "riscv-gcc-save-restore": (
        "riscv64-unknown-elf-gcc",
        [*GCC_RISCV, "-Os", "-msave-restore"],
    ),
    "riscv-gcc-zcmp": (
        "riscv64-unknown-elf-gcc",
        ["-march=rv32ima_zicsr_zca_zcb_zcmp", "-mabi=ilp32", *HEADERS, "-Os"],
    ),
    "riscv-clang": ("clang", [*CLANG_RISCV, "-Os"]),
    "xtensa-gcc": ("xtensa-esp32-elf-gcc", ["-Os", "-mlongcalls"]),
    "xtensa-gcc-s3": ("xtensa-esp32s3-elf-gcc", ["-O2", "-mlongcalls"]),
}
OPTIONS = [
    "-g0",
    "-w",
    "-ffunction-sections",
    "-fstack-usage",
    "-DSQLITE_OS_OTHER=1",
    "-DSQLITE_THREADSAFE=0",
    "-DSQLITE_OMIT_LOAD_EXTENSION",
    "-DSQLITE_OMIT_WAL",
]


def fetch(directory):
    archive = directory / "sqlite.zip"
    if not archive.exists():
        urllib.request.urlretrieve(SOURCE, archive)
    digest = hashlib.sha256(archive.read_bytes()).hexdigest()
    if digest != DIGEST:
        sys.exit(f"{archive} has the digest {digest}, not {DIGEST}")
    source = directory / "sqlite3.c"
    if not source.exists():
        with zipfile.ZipFile(archive) as content:
            name = next(name for name in content.namelist() if name.endswith("/sqlite3.c"))
            source.write_bytes(content.read(name))
    return source


def find(compiler):
    # The Rust toolchain for the ESP32 brings its own GCC.
    pattern = "~/.rustup/toolchains/esp/xtensa-esp-elf/*/*/bin/" + compiler
    return shutil.which(compiler) or next(iter(glob.glob(os.path.expanduser(pattern))), None)


def link(name, compiler, options, output, image):
    script = output.with_suffix(".ld")
    script.write_text(
        "SECTIONS { .text 0x08000000 : { *(.literal .literal.* .text .text.*) } "
        ".rodata : { *(.rodata .rodata.* .srodata .srodata.*) } "
        ".data 0x20000000 : { *(.data .data.* .sdata .sdata.*) } "
        ".bss : { *(.bss .bss.* .sbss .sbss.* COMMON) } }"
    )
    arguments = ["-e", "sqlite3_open", "--unresolved-symbols=ignore-all", "-o", image]
    # GNU ld refuses calls from Thumb code to symbols that do not exist.
    if compiler.endswith("clang") or "arm" in compiler:
        command = ["ld.lld", *arguments, "-T", script, output]
    else:
        flags = [option for option in options if option.startswith("-m")]
        libraries = ["-lgcc"]
        flat = [part for argument in arguments for part in ("-Xlinker", str(argument))]
        command = [compiler, *flags, "-nostdlib", *flat, "-T", script, output, *libraries]
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode != 0:
        errors = [line for line in result.stderr.splitlines() if "warning" not in line]
        raise RuntimeError(f"{name}: the link failed: {errors[-3:]}")


def without_stack(image, function):
    """True if the instructions of the function do not name the stack pointer.

    GCC reports 16 bytes with `-msave-restore` for functions that save nothing.
    """
    command = ["riscv64-unknown-elf-objdump", "-d", f"--disassemble={function}", image]
    text = subprocess.run(command, capture_output=True, text=True, check=True).stdout
    code = [line for line in text.splitlines() if "\t" in line]
    return bool(code) and not any("sp" in line or "__riscv_save" in line for line in code)


def compare(name, compiler, options, source, directory):
    output = directory / f"{name}.o"
    image = directory / f"{name}.elf"
    usage = directory / f"{name}.su"
    # The compilation is slow. Keep the object while the command is the same.
    command = [str(part) for part in [compiler, *options, *OPTIONS, "-c", source, "-o", output]]
    stamp = directory / f"{name}.command"
    if not stamp.exists() or stamp.read_text() != json.dumps(command):
        subprocess.run(command, check=True)
        stamp.write_text(json.dumps(command))
    link(name, compiler, options, output, image)

    # One line is `file:line:column:function<tab>size<tab>kind`.
    expected = {}
    for line in usage.read_text().splitlines():
        place, size, kind = line.split("\t")
        expected.setdefault(place.rsplit(":", 1)[-1], set()).add((int(size), kind))

    rules = directory / "nanolint.toml"
    rules.write_text("[stack]\nlimit = 0\n")
    program = ROOT / "target/release/nanolint"
    command = [program, "--format", "json", "--configuration", rules, image]
    result = subprocess.run(command, capture_output=True, text=True)
    if result.returncode not in (0, 1):
        return name, None, [result.stderr.strip()]
    stack = json.loads(result.stdout)["stack"]

    count = {"equal": 0, "larger": 0, "smaller": 0, "not measured": 0, "dynamic": 0}
    if "save-restore" in name:
        count["compiler wrong"] = 0
    details = []
    measured = {}
    for frame in stack["frames"]:
        measured.setdefault(frame["function"].split(".")[0], []).append(frame["size"])
    for function in stack["not_measured"]:
        known = expected.get(function["function"].split(".")[0])
        if known is None:
            continue
        if any(kind != "static" for _, kind in known):
            count["dynamic"] += 1
        else:
            count["not measured"] += 1
            details.append(f"{function['function']}: {function['cause']}, {known}")
    for function, sizes in measured.items():
        known = expected.get(function)
        # Clones and static functions with one name have more than one number.
        if known is None or len(known) != 1 or len(sizes) != 1:
            continue
        size, kind = next(iter(known))
        if kind != "static":
            count["smaller"] += 1
            details.append(f"{function}: nanolint {sizes[0]}, compiler {kind}")
        elif sizes[0] == size:
            count["equal"] += 1
        elif sizes[0] == 0 and "save-restore" in name and without_stack(image, function):
            count["compiler wrong"] += 1
        else:
            count["larger" if sizes[0] > size else "smaller"] += 1
            details.append(f"{function}: nanolint {sizes[0]}, compiler {size}")
    return name, count, details


def main():
    if len(sys.argv) < 2:
        sys.exit(__doc__)
    directory = pathlib.Path(sys.argv[1]).resolve()
    directory.mkdir(parents=True, exist_ok=True)
    source = fetch(directory)
    selected = sys.argv[2:] or list(CONFIGURATIONS)
    failed = False
    # Two compilers at one time. Each one needs some hundred megabytes.
    with concurrent.futures.ThreadPoolExecutor(2) as pool:
        tasks = []
        for name in selected:
            compiler, options = CONFIGURATIONS[name]
            path = find(compiler)
            if path is None:
                print(f"{name}: {compiler} is not installed")
                continue
            tasks.append(pool.submit(compare, name, path, options, source, directory))
        for task in tasks:
            try:
                name, count, details = task.result()
            except (RuntimeError, subprocess.CalledProcessError) as error:
                print(error)
                failed = True
                continue
            print(f"{name}: {count}")
            for detail in details[:12]:
                print(f"    {detail}")
            failed |= count is None or count["smaller"] > 0
    sys.exit(failed)


if __name__ == "__main__":
    main()
