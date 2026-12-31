#!/usr/bin/env python3
"""Compares the instruction decoders of nanolint with GNU objdump.

Usage: python3 tools/measure/decoders/compare.py [--verbose] [IMAGE...]

The script disassembles each image, all the 16-bit encodings of Thumb and
RISC-V, and a fixed random sample of the longer encodings. It reads the effect
of each instruction from the text of objdump, and compares it with the result
of the decoders. An encoding that objdump does not know, or that it marks as
unpredictable, is not compared.

The exit code is 1 when a mismatch is not in the list `EXPLAINED`.

Requirements: `arm-none-eabi-objdump`, `riscv64-unknown-elf-objdump` and the
assemblers of the same packages. The Xtensa programs must be in the search path
or in the Rust toolchain `esp`. Without them, the script skips the Xtensa
sample and prints a message. The option `--verbose` also lists the accepted
differences. `NANOLINT_SCRATCH` is the directory for temporary files.
"""

import collections
import concurrent.futures
import glob
import os
import pathlib
import random
import re
import shutil
import struct
import subprocess
import sys
import tempfile
import time

import arm
import riscv
import xtensa

HERE = pathlib.Path(__file__).resolve().parent
PROGRAM = HERE / "target/release/nanolint-decoders"
SCRATCH = pathlib.Path(
    os.environ.get("NANOLINT_SCRATCH", pathlib.Path.home() / ".cache/nanolint-scratch")
)
MODELS = {"thumb": arm, "riscv": riscv, "riscv-zcmp": riscv, "xtensa": xtensa}
MACHINES = {40: "thumb", 243: "riscv", 94: "xtensa"}
MUTATIONS = 250
SAMPLE = 60_000

# Differences that are correct or accepted: architecture, kind of mismatch,
# pattern of the text of objdump, reason.
EXPLAINED = [
    (
        "xtensa",
        "unknown",
        r"rotw|[wx]sr\.windowbase",
        "the instruction gives new contents to all the registers",
    ),
    (
        "thumb",
        "missing register",
        r"crc32c?h",
        "objdump reads the number of the destination from the wrong bits",
    ),
    (
        "thumb",
        "wrong register",
        r"crc32c?h",
        "objdump reads the number of the destination from the wrong bits",
    ),
]

# These kinds do not make the script fail. In both, the walk knows less about a
# register than it could. A surplus write to the stack pointer is always wrong.
WEAK = ("surplus register", "value not followed")

RISCV_ALL = "rv32imafdcv_" + "_".join(
    """zicbom zicbop zicboz zimop zcmop zcb zba zbb zbs zbc zbkb zbkx zknd zkne
    zknh zksed zksh zicsr zifencei zicond zacas zabha zawrs zfa zfh zfbfmin zvfh
    zvbb zvbc zvkg zvkned zvknhb zvksed zvksh h svinval smrnmi""".split()
)
RISCV_OPCODES = [
    0x03, 0x07, 0x0F, 0x13, 0x17, 0x23, 0x27, 0x2F, 0x33, 0x37, 0x43,
    0x47, 0x4B, 0x4F, 0x53, 0x57, 0x63, 0x67, 0x6F, 0x73, 0x77,
]  # fmt: skip


def xtensa_program(name):
    """The program of the Xtensa toolchain, or None."""
    pattern = "~/.rustup/toolchains/esp/xtensa-esp-elf/*/*/bin/" + name
    installed = sorted(glob.glob(os.path.expanduser(pattern)))
    return shutil.which(name) or next(iter(installed), None)


def disassemble(command):
    """Yields address, bytes in hexadecimal and text for each instruction."""
    lines = subprocess.run(command, check=True, capture_output=True, text=True).stdout
    for line in lines.splitlines():
        fields = line.split("\t")
        if len(fields) < 3 or not fields[0].endswith(":"):
            continue
        groups = fields[1].split()
        if len(groups) > 1 or len(groups[0]) == 4 and "arm" in command[0]:
            data = b"".join(bytes.fromhex(group)[::-1] for group in groups)
        else:
            data = bytes.fromhex(groups[0])[::-1]
        operands = fields[3] if len(fields) > 3 else ""
        comment = "\t".join(fields[4:])
        yield int(fields[0][:-1], 16), data.hex(), fields[2].strip(), operands.strip(), comment


def nibbles(generator, count):
    """A random number. Fields of zeros and ones have special meanings."""
    value = 0
    for _ in range(count):
        kind = generator.random()
        digit = 0 if kind < 0.2 else 15 if kind < 0.35 else generator.getrandbits(4)
        value = value << 4 | digit
    return value


def assemble(directory, name, lines, options, prefix):
    """Assembles the lines without symbols, so that objdump sees only code."""
    source = directory / (name + ".s")
    result = directory / (name + ".o")
    source.write_text("\n".join(lines) + "\n")
    subprocess.run([prefix + "as", *options, "-W", "-o", result, source], check=True)
    subprocess.run([prefix + "objcopy", "--strip-all", result], check=True)
    return result


def thumb_samples(directory):
    generator = random.Random(1)
    objdump = ["arm-none-eabi-objdump", "-D", "-z", "-b", "binary", "-M", "force-thumb"]

    def write(name, parts, machine="armv8.1-m.main"):
        path = directory / name
        path.write_bytes(b"".join(parts))
        return "thumb", name, [*objdump, "-m" + machine, str(path)]

    # Without the no-operations, a conditional block changes the text of what follows.
    padding = struct.pack("<4H", *[0xBF00] * 4)
    narrow = [struct.pack("<H", code) for code in range(0xE800)]
    narrow = [
        code + (padding if index >> 8 == 0xBF else b"")
        for index, code in enumerate(narrow)
    ]
    seeds = assemble(
        directory,
        "thumb-seeds",
        [".syntax unified", ".thumb", *arm.SEEDS],
        ["-march=armv8.1-m.main+mve.fp+fp.dp+pacbti", "-mfloat-abi=hard"],
        "arm-none-eabi-",
    )
    text = directory / "thumb-seeds.bin"
    subprocess.run(
        ["arm-none-eabi-objcopy", "-O", "binary", "-j", ".text", seeds, text], check=True
    )
    words = struct.unpack(f"<{text.stat().st_size // 2}H", text.read_bytes())
    pairs = list(zip(words[::2], words[1::2]))
    wide = []
    for first, second in pairs:
        wide.append(first << 16 | second)
        for _ in range(MUTATIONS):
            code = first << 16 | second
            for _ in range(generator.randint(1, 4)):
                code ^= 1 << generator.randrange(32)
            wide.append(code)
    wide += [nibbles(generator, 8) | 0xE800 << 16 for _ in range(SAMPLE)]
    wide = [
        struct.pack("<3H", code >> 16, code & 0xFFFF, 0xBF00)
        for code in wide
        if code >> 27 >= 0b11101
    ]
    return [
        write("thumb-16", narrow),
        write("thumb-32", wide),
        write("thumb-32-v7em", wide, "armv7e-m"),
    ]


def riscv_samples(directory):
    generator = random.Random(2)
    objdump = ["riscv64-unknown-elf-objdump", "-d", "-z", "-M", "no-aliases,numeric"]

    def write(name, parts, march, architecture):
        path = directory / (name + ".bin")
        path.write_bytes(b"".join(parts))
        result = assemble(
            directory,
            name,
            [f'.incbin "{path}"'],
            ["-march=" + march, "-mabi=ilp32"],
            "riscv64-unknown-elf-",
        )
        return architecture, name, [*objdump, str(result)]

    compressed = [struct.pack("<H", code) for code in range(65536) if code & 3 != 3]
    normal = [
        struct.pack("<I", nibbles(generator, 8) & ~0x7F | generator.choice(RISCV_OPCODES))
        for _ in range(SAMPLE * 2)
    ]
    return [
        write("riscv-16", compressed, "rv32imafdc_zcb_zcmop", "riscv"),
        write("riscv-16-zcmp", compressed, "rv32imac_zcb_zcmp_zcmt", "riscv-zcmp"),
        write("riscv-32", normal, RISCV_ALL, "riscv"),
    ]


def xtensa_samples(directory):
    generator = random.Random(3)
    samples = []
    # Each instruction has its own eight bytes: the length changes with the chip.
    padding = bytes.fromhex("3df03df03df0")
    parts = []
    for first in range(16):
        length = 3 if first < 8 else 2 if first < 14 else 4
        count = 4096 if length == 2 else SAMPLE // 4
        for index in range(count):
            if length == 2:
                code = index << 4
            else:
                code = nibbles(generator, length * 2) & ~15
            data = (code | first).to_bytes(length, "little")
            # Three bytes need an instruction of three bytes to keep the distance.
            fill = bytes.fromhex("f02000") + padding if length == 3 else padding
            parts.append(data + fill[: 8 - length])
    path = directory / "xtensa-sample"
    path.write_bytes(b"".join(parts))
    for chip in ("esp32", "esp32s3"):
        program = xtensa_program(f"xtensa-{chip}-elf-objdump")
        if program:
            command = [program, "-D", "-z", "-EL", "-b", "binary", "-mxtensa", str(path)]
            samples.append(("xtensa", "xtensa-" + chip, command))
        else:
            print(f"skipped: no objdump for {chip}")
    return samples


def image(path):
    """The architecture and the command for an ELF file."""
    header = pathlib.Path(path).read_bytes()[:20]
    machine = struct.unpack_from("<H", header, 18)[0] if len(header) == 20 else 0
    architecture = MACHINES.get(machine)
    if header[:4] != b"\x7fELF" or header[16] != 2 or architecture is None:
        sys.exit(f"{path}: not an image of a known architecture")
    name = pathlib.Path(path).name
    if architecture == "thumb":
        return architecture, name, ["arm-none-eabi-objdump", "-d", "-z", path]
    if architecture == "riscv":
        options = ["-d", "-z", "-M", "no-aliases,numeric"]
        return architecture, name, ["riscv64-unknown-elf-objdump", *options, path]
    # The disassembler of the ESP32-S3 knows more instructions. The file does
    # not say which chip it is for.
    chip = "esp32s3" if "s3" in name.lower() else "esp32"
    program = xtensa_program(f"xtensa-{chip}-elf-objdump")
    if program is None:
        sys.exit(f"{path}: no objdump for {chip}")
    return architecture, name, [program, "-d", "-z", path]


def parse_decoded(line):
    """The length, the clobbered registers, the effect and the flow."""
    if line == "short":
        return None
    left, flow = line.split(" | ")
    length, clobbers, name, *numbers = left.split()
    flow, *targets = flow.split()
    return (
        int(length),
        int(clobbers, 16),
        (name, *map(int, numbers)),
        (flow, *map(int, targets)),
    )


def normal(value):
    """One form for the values that have two."""
    if value is None:
        return None
    if value[0] == "shift" and value[2] == 0:
        return ("add", value[1], 0)
    if value[0] == "sum" and value[3] == 0 and value[4] == 0:
        return ("sum", *sorted(value[1:3]), 0, 0)
    return value


def decoded_values(clobbers, effect):
    """What each written register receives. `None` is a value that is not known."""
    values = {}
    name = effect[0]
    if name == "literal":
        _, register, second, address = effect
        if second >= 0:
            values[second] = ("literal", address + 4)
        values[register] = ("literal", address)
    elif name in ("set", "high", "add", "sum", "shift", "align"):
        values[effect[1]] = normal((name, *effect[2:]))
        if values[effect[1]] == ("add", effect[1], 0):
            del values[effect[1]]
    for register in range(32):
        if clobbers >> register & 1:
            values[register] = None
    return values


def differences(model, expected, size, decoded):
    """Yields the kind and the detail of each mismatch."""
    if decoded is None:
        yield "length", "the decoder needs more bytes"
        return
    length, clobbers, effect, flow = decoded
    if length != size:
        yield "length", f"{length} instead of {size}"
        return
    if effect[0] == "unknown":
        yield "unknown", ""
        return
    if flow != expected.flow:
        yield "flow", f"{flow} instead of {expected.flow}"
    values = decoded_values(clobbers, effect)
    names = expected.values
    writes = expected.writes | set(names)
    for register in sorted(writes - set(values)):
        value = normal(names.get(register))
        if value != ("add", register, 0):
            yield "missing register", f"{register}"
    for register in sorted(set(values) - writes):
        special = register == model.STACK_POINTER or values[register] is not None
        kind = "wrong register" if special else "surplus register"
        yield kind, f"{register} receives {values[register]}"
    for register in sorted(set(values) & writes):
        value = normal(names.get(register))
        found = values[register]
        if found == value:
            continue
        if found is None:
            important = value[0] in ("add", "set", "literal", "high")
            important = important or register == model.STACK_POINTER
            kind = "missing value" if important else "value not followed"
            yield kind, f"{register} is {value}"
        else:
            yield "wrong value", f"{register} is {found} instead of {value}"
    memory = effect if effect[0] in ("access", "read") else None
    if memory != expected.memory:
        # The walk does not use accesses with the stack pointer.
        relative = {
            entry[1] for entry in (memory, expected.memory) if entry and entry[0] == "access"
        }
        if memory and expected.memory or relative != {model.STACK_POINTER}:
            yield "memory", f"{memory} instead of {expected.memory}"
    count = effect[1] if effect[0] == "condition" else 0
    if count != expected.condition:
        yield "condition", f"{count} instead of {expected.condition}"


def compare(architecture, name, command):
    """Compares one source. Runs in its own process."""
    start = time.monotonic()
    model = MODELS[architecture]
    encodings = {}
    counts = collections.Counter()
    conditional = 0
    for address, data, mnemonic, operands, comment in disassemble(command):
        inside = conditional > 0
        conditional = max(conditional - 1, 0)
        if architecture == "thumb" and re.fullmatch("it[te]*", mnemonic):
            conditional = len(mnemonic) - 1
        if architecture == "riscv" and mnemonic.startswith("cm."):
            architecture = "riscv-zcmp"
        if model.ignored(mnemonic, operands + comment, data):
            counts["ignored"] += 1
            continue
        counts["instructions"] += 1
        key = (data, address & 3, inside)
        if key in encodings:
            encodings[key][1] += 1
        else:
            encodings[key] = [(address, mnemonic, operands), 1]
    lines = "".join(
        f"{address:x} {key[0]}\n" for key, ((address, _, _), _) in encodings.items()
    )
    output = subprocess.run(
        [PROGRAM, architecture], input=lines, check=True, capture_output=True, text=True
    ).stdout.splitlines()
    counts["encodings"] = len(encodings)
    found = collections.defaultdict(lambda: [0, 0, None])
    for (key, ((address, mnemonic, operands), number)), line in zip(
        encodings.items(), output, strict=True
    ):
        text = f"{mnemonic} {operands}".strip()
        try:
            expected = model.expect(address, mnemonic, operands, key[2])
        except (ValueError, KeyError, IndexError, AttributeError) as error:
            mismatches = [("model", f"{type(error).__name__} {error}")]
        else:
            size = len(key[0]) // 2
            mismatches = list(differences(model, expected, size, parse_decoded(line)))
        for kind, detail in mismatches:
            explained = next(
                (
                    entry
                    for entry in EXPLAINED
                    if architecture.startswith(entry[0])
                    and kind == entry[1]
                    and re.match(entry[2], text)
                ),
                None,
            )
            group = found[kind, model.stem(mnemonic), explained]
            group[0] += 1
            group[1] += number
            group[2] = group[2] or f"{address:x}: {key[0]} {text}: {detail}"
    return architecture, name, counts, dict(found), time.monotonic() - start


def main():
    arguments = sys.argv[1:]
    verbose = "--verbose" in arguments
    images = [argument for argument in arguments if argument != "--verbose"]
    start = time.monotonic()
    manifest = HERE / "Cargo.toml"
    subprocess.run(
        ["cargo", "build", "--release", "--quiet", "--manifest-path", manifest], check=True
    )
    SCRATCH.mkdir(parents=True, exist_ok=True)
    totals = collections.defaultdict(collections.Counter)
    explained = collections.Counter()
    weak = collections.Counter()
    failed = False
    with tempfile.TemporaryDirectory(dir=SCRATCH) as directory:
        directory = pathlib.Path(directory)
        sources = [
            *thumb_samples(directory),
            *riscv_samples(directory),
            *xtensa_samples(directory),
            *map(image, images),
        ]
        with concurrent.futures.ProcessPoolExecutor(min(4, os.cpu_count() or 1)) as pool:
            results = [pool.submit(compare, *source) for source in sources]
            for result in results:
                architecture, name, counts, found, seconds = result.result()
                wrong = 0
                for (kind, stem, reason), (unique, number, example) in sorted(
                    found.items(), key=lambda item: -item[1][0]
                ):
                    if reason:
                        explained[reason] += unique
                        continue
                    if kind in WEAK:
                        weak[architecture, kind] += unique
                        if not verbose:
                            continue
                    else:
                        wrong += unique
                        totals[architecture]["mismatches"] += unique
                        totals[architecture]["mismatched instructions"] += number
                    print(f"  {kind}: {stem}: {unique} encodings, for example {example}")
                failed = failed or wrong > 0
                totals[architecture].update(counts)
                print(
                    f"{name}: {counts['instructions']} instructions, "
                    f"{counts['encodings']} encodings, {counts['ignored']} ignored, "
                    f"{wrong} mismatches ({seconds:.0f} s)"
                )
    for architecture, counts in totals.items():
        print(
            f"total {architecture}: {counts['instructions']} instructions, "
            f"{counts['encodings']} encodings, {counts['mismatches']} mismatched encodings, "
            f"{counts['mismatched instructions']} mismatched instructions"
        )
    for (architecture, kind, pattern, reason), number in explained.items():
        print(f"explained: {architecture}: {kind}: {pattern}: {number} encodings: {reason}")
    for (architecture, kind), number in sorted(weak.items()):
        print(f"accepted: {architecture}: {kind}: {number} encodings")
    print(f"{time.monotonic() - start:.0f} s")
    return 1 if failed else 0


if __name__ == "__main__":
    sys.exit(main())
