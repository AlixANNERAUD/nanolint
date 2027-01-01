# nanolint

[![Check](https://github.com/AlixANNERAUD/nanolint/actions/workflows/check.yml/badge.svg)](https://github.com/AlixANNERAUD/nanolint/actions/workflows/check.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

A command line tool that reads a linked ELF firmware image and fails CI when the image breaks a rule. It has three checks:

- **Stack frames.** Lists the largest frame of each function, and fails above a limit.
- **Copied asynchronous code.** Finds the Rust `async` bodies that the image holds more than once, with the bytes that the copies cost.
- **Forbidden references.** Fails if code in some sections calls, reads or points to addresses that it must not touch. Example: code that runs while the flash is off must not use the flash.

The compiler proves that your program has no data race, then places the interrupt handler in a flash memory that is switched off. Memory safe, right up to the point where there is no memory.

It reads the final image, thus it needs no compiler plugin, no nightly compiler and no build directory. It works with Rust, C and assembly, for Arm Thumb (Cortex-M), RISC-V 32-bit, and Xtensa (ESP32, ESP32-S3).

## Use

Install it from the repository:

```sh
cargo install --git https://github.com/AlixANNERAUD/nanolint nanolint
```

Write the rules in `nanolint.toml`:

```toml
[stack]
limit = 1024             # Largest frame of a function, in bytes.
not-measured-limit = 0   # Most functions without a measure and without an exception.

[[stack.exception]]
function = "Reset"
reason = "Assembly code of the runtime, it sets the stack pointer."

[[stack.exception]]
function = "*::format_report*"
limit = 2048
reason = "Runs one time at the start, when the stack is empty."

[async]
limit = 512              # Most bytes that the extra copies of one body can use.
not-checked-limit = 0    # Most Rust functions without debug information.

[[forbidden]]
name = "Code in RAM must not use the flash"
from.sections = [".data", ".ram_text*"]
to.ranges = ["0x08000000..0x08100000"]

[[forbidden.exception]]
function = "flash_write"
target = "PAGE_SIZE"
reason = "Read before the flash stops."
```

Then check an image:

```sh
nanolint target/thumbv7em-none-eabihf/release/firmware
```

The report names each fault. These parts come from the test firmware of this repository, for a Cortex-M4:

```text
Stack frames: limit 1024 bytes, 4 functions measured, 1 not measured
  error    2024 bytes  deep, the limit is 1024
             56 bytes  shallow
              8 bytes  __aeabi_memclr4
              8 bytes  _start
         not measured: dynamic at 0x08000020: the stack pointer gets an unknown value at 0x08000028

Copied async bodies: limit 0 extra bytes, 2 bodies, 1 with more than one copy
  error     114 extra bytes in 2 copies of asynchronous::transfer::{async_fn#0} (/nanolint/tools/fixtures/src/bin/asynchronous.rs:26)
            122 bytes at 0x0800009a  asynchronous::transfer::<asynchronous::Second>::{closure#0}, inlined in _start
            114 bytes at 0x08000016  asynchronous::transfer::<asynchronous::First>::{closure#0}, inlined in _start

Forbidden references: flash: 7 functions, 3 references
  error  calls at 0x20000014 calls in_flash at 0x08000072 through __Thumbv7ABSLongThunk_in_flash
  error  looks_up at 0x20000048 makes the address of TABLE at 0x08000088
  error  reads at 0x2000006c reads TABLE at 0x08000094
  not checked: 1 indirect calls or jumps
```

| Option | Effect |
| --- | --- |
| `-c`, `--configuration FILE` | File with the rules. The default is `nanolint.toml`. |
| `-f`, `--format FORMAT` | `text` (default), `json`, or `github` for annotations in GitHub Actions. |
| `-a`, `--all` | Writes the complete lists in the text format. |

| Exit code | Meaning |
| --- | --- |
| 0 | The image respects all the rules. |
| 1 | The image breaks a rule. |
| 2 | The check was not possible: wrong option, wrong configuration, unreadable image, missing debug information. |

In GitHub Actions:

```yaml
- run: nanolint --format github target/thumbv7em-none-eabihf/release/firmware
```

Each fault is an error, each exception that is not necessary is a warning, and what the tool could not check is a notice. GitHub shows at most 10 of each for one step. The exit code does not depend on this.

The JSON report has these fields. Addresses and sizes are numbers. A field that does not apply is `null`, and `forbidden` without a rule is an empty list. The number `schema` changes when a program that reads the report must change.

| Field | Contents |
| --- | --- |
| `schema`, `passed`, `broken` | The version of this format (1), the result, and the number of faults. |
| `stack` | `limit`, `not_measured_limit`, `not_read` (bytes of code without a symbol), and two lists. |
| `stack.frames[]` | `function`, `address`, `size`, `source` (`code` or `.stack_sizes`), `limit`, `broken`, `reason`. |
| `stack.not_measured[]` | `function`, `address`, `cause`, `reason`. |
| `async` | `limit`, `bodies` (number of different bodies), `not_checked_limit`, `not_checked` (names of functions without debug information), `copied`. |
| `async.copied[]` | `function`, `location`, `extra`, `limit`, `broken`, `reason`, and `copies[]` with `address`, `size`, `inlined_in`, `instance`. |
| `forbidden[]` | `name`, `functions` (number), `indirect` (addresses), `not_read` (bytes of code that the tool did not read), `references`. |
| `forbidden[].references[]` | `function`, `at`, `kind` (`call`, `jump`, `read`, `write` or `address`), `target`, `name`, `through` (veneer), `reason`. |
| `unused_exceptions[]` | `check` (`stack`, `async`, or the name of the rule), `function`, `target`, `reason`. |

`reason` is the reason of the exception that applies. A reference without a reason is a fault.

## Rules

A check runs only if its table is in the file. An unknown key is an error.

**Names.** `function` and `target` compare with the complete name, and `*` replaces any text. Names are demangled, for example `core::fmt::write`. The name in the symbol table also matches, except in `[async]`, where a body can have many symbols. A `target` can also be an address with eight digits, such as `0x08000010`.

**Exceptions.** Each exception must have a `reason`. If an exception is not necessary, the report gives a warning. The exit code does not change. An exception with a `limit` still fails above that limit, which can be lower than the limit of the table. If more than one exception matches, the first one applies.

**Areas.** `from` and `to` take `sections`, `ranges`, or both. The end of a range is not in the range. A section pattern that matches nothing is an error, because a rule with a wrong name would never fail. Some chips map one memory at more than one address: give all the ranges.

Ranges of the external flash for some chips. The technical reference manual of the chip is the authority:

| Chip | Section of the code in RAM | `to.ranges` |
| --- | --- | --- |
| ESP32 | `.iram0.text` (ESP-IDF), `.rwtext*` (esp-hal) | `"0x400D0000..0x40400000"`, `"0x3F400000..0x3F800000"` |
| ESP32-S3 | same | `"0x42000000..0x44000000"`, `"0x3C000000..0x3E000000"` |
| ESP32-C3 | same | `"0x42000000..0x42800000"`, `"0x3C000000..0x3C800000"` |
| RP2040 | `.data*` | `"0x10000000..0x15000000"` |

## What the numbers mean

**Frame.** The largest distance between the stack pointer at the entry of a function and the stack pointer at any later point of this function. It includes the saved registers and the arguments that the function pushes. It does not include the functions that it calls, or the registers that an exception saves. The tool follows the machine code on all the paths. When two paths disagree it takes the deeper one, and for a frame with a large alignment it adds the largest possible padding. Thus a frame from the code can be too large but not too small. If a function jumps to another function or continues in it, the frame of that function is separate. If the image has the section `.stack_sizes`, the tool uses it for the functions that it cannot follow, and takes the larger number when both exist. The report marks these numbers. The compiler does not count what inline assembly allocates.

**Not measured.** The function allocates a variable size, switches the stack, has an instruction that the tool does not know, or is not Thumb code. The report gives the reason and the address. Set `not-measured-limit` to fail when there are too many of them.

**Copy.** One place in the image that holds the machine code of an `async` function, block or closure of the source. It is a function, or a body that the compiler inlined in another function. Instances with different generic parameters are copies of the same source body. Functions that the linker folded to one address are one copy. The size of a copy includes the code that the compiler inlined in it. The cost is the sum of all the copies except the largest one. The code that drops a future is not part of its body.

**Reference.** A direct call or jump, a read or a write at an address that the code makes from constants, and an address that the code makes for another use. The tool finds literal pools, pairs of instructions, addresses relative to the global pointer, and the veneers of the linkers. It does not know what the code does with an address, thus a number that looks like a forbidden address is also a fault. Write an exception for it.

## Limits

- Indirect calls: the tool cannot follow a function pointer or a trait object. It counts them for each rule, and lists their addresses with `--all`.
- Data: pointers in tables are not references. A table in RAM can point to a function in the flash.
- With `debug = false`, a body that the compiler inlined in a `#[no_mangle]` function leaves no trace. The tool cannot see the difference from a C function.
- Code in the middle of a function that only another function jumps to, as some assembly code does, is not in a frame. The references in it are checked.
- Only the code in `from` is checked. If it calls code that is not in `from` and not in `to`, the tool does not look there.
- An immediate number that one instruction makes, such as `mov.w r0, #0x08000000`, is a reference only if the code uses it as an address.
- Assembly code: a function without a type in the symbol table is listed as a label. A function without a size ends at the next symbol. The report counts the bytes that no symbol covers, but only in sections that the file marks as code.
- The image must have its symbol table. The check of `async` bodies also needs debug information: set `debug = true` or `debug = "limited"` in the Cargo profile. The value `"line-tables-only"` is not sufficient. The debug information stays in the ELF file and does not use flash. This check works only for Rust.
- The debug information must not be compressed.
- Rust functions without debug information can hold `async` bodies that the tool does not see. The report counts them, and `not-checked-limit` makes them a fault. Without this limit, the tool stops with an error if it finds no body and one of these is true: the function without debug information is a closure, its complete crate has none, or more than half of the Rust functions have none.
- The tool does not add the frames of a call chain. For this, see [`cargo-call-stack`](https://github.com/japaric/cargo-call-stack).
- Arm A32 and A64, 64-bit RISC-V and big-endian images are not supported.
- RISC-V vendor extensions are unknown instructions.
- No image for the ESP32-S2 was tested.

## Measurements

All the numbers are from 31 December 2026 and 1 January 2027, with `nanolint` built by Rust 1.100.0 in the release profile, on Linux for Arm (`aarch64-unknown-linux-gnu`). Each script is in the repository. `frames.py`, `images.py` and `embassy.sh` download their input; `references.py` and `compare.py` read the images of `images.py`.

**Frames.** `tools/measure/frames.py` compiles SQLite 3.55.0 (one C file) and compares each frame with the number of the compiler (`-fstack-usage`). No function was left without a measure.

| Compiler | Target | Equal | Larger | Smaller |
| --- | --- | --- | --- | --- |
| GCC 14.2.1, `-Os` | Cortex-M0 | 1626 | 21 | 0 |
| GCC 14.2.1, `-O2` | Cortex-M4 | 1302 | 21 | 0 |
| Clang 22.1.8, `-Os` | Cortex-M4 | 1627 | 0 | 0 |
| GCC 14.2.0, `-O2` | RV32IMAC | 1326 | 0 | 0 |
| GCC 14.2.0, `-Os`, `-msave-restore` | RV32IMAC | 1120 | 323 | 203 |
| GCC 14.2.0, `-Os`, Zcmp | RV32IMAC | 1646 | 0 | 0 |
| Clang 22.1.8, `-Os` | RV32IMAC | 1631 | 0 | 0 |
| GCC 16.1.0, `-Os` | ESP32 | 1665 | 0 | 0 |
| GCC 16.1.0, `-O2` | ESP32-S3 | 1367 | 0 | 0 |

- Larger, on Arm: functions with variable arguments push registers that GCC does not count.
- Larger, with `-msave-restore`: the library function `__riscv_save` allocates 64 bytes for a moment, and GCC counts only what stays.
- Smaller, with `-msave-restore`: GCC reports 16 bytes for 203 functions that have no stack instruction.

**Public images.** `tools/measure/images.py` checks the MicroPython 1.30.0 images for three chips, each of about 20 MB. The limit is 1024 bytes, and the code in `.iram0.text` must not use the flash. The tool uses one processor core.

| Image | Architecture | Functions measured | Not measured | References to the flash | Time | Memory |
| --- | --- | --- | --- | --- | --- | --- |
| `ESP32_GENERIC` | Xtensa | 9200 | 51 | 312 | 0.23 s | 28 MiB |
| `ESP32_GENERIC_S3` | Xtensa | 9446 | 53 | 293 | 0.22 s | 29 MiB |
| `ESP32_GENERIC_C3` | RISC-V | 9877 | 33 | 267 | 0.24 s | 30 MiB |

The functions without a measure are assembly code and functions with a stack of variable size. The Xtensa images also have about 22 KB of code without a symbol, most of it between the functions of the Wi-Fi library, and the report says so. The references are not a list of faults: for example, the start code in this section runs while the flash is on.

**References.** `tools/measure/references.py` compares the same rule with the text of GNU `objdump` (2.44 for RISC-V, 2.46 for Xtensa). 332 functions have a reference in both, and 307 of them have the same set of addresses. In the other 25, the addresses that only `objdump` has come from data that it read as instructions. 3 functions have one only in `objdump`: it read padding and tables as instructions. 5 functions have one only in `nanolint`.

**Asynchronous bodies.** `tools/measure/embassy.sh` builds examples of [Embassy](https://github.com/embassy-rs/embassy) with their own release profile (opt-level `s`, Rust 1.101.0). It compares each body with a second count, from the text of `llvm-dwarfdump`. All the addresses and sizes agree.

| Example | Chip | Bodies | Bodies with copies | Extra bytes |
| --- | --- | --- | --- | --- |
| `usb_ethernet` | nRF52840 | 46 | 4 | 144 |
| `wifi_esp_hosted` | nRF52840 | 44 | 5 | 540 |
| `blinky_wifi` | RP2350 | 84 | 16 | 9668 |
| `ethernet_w5500_tcp_server` | RP2350 | 47 | 3 | 424 |

The examples have no lockfile, thus newer dependencies can change these numbers.

**Decoders.** `tools/measure/decoders/compare.py` compares each decoder with GNU `objdump`, for all the 16-bit instructions of Thumb and RISC-V, a sample of the longer ones, and the images above: 3.1 million instructions without a wrong result. For 549 Thumb encodings the decoder knows less about a register than it could.

## Design

[DESIGN.md](DESIGN.md) explains the decisions. The minimum Rust version is 1.85.

## License

[MIT](LICENSE)
