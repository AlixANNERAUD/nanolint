# Design

`nanolint` reads one linked ELF firmware image and one TOML file. It fails when the image breaks a rule of the file. It runs on a computer, usually in CI.

## Scope

| Check | Question |
| --- | --- |
| Stack frames | How many bytes of stack does each function use at most? |
| Asynchronous copies | Which `async` bodies does the image hold more than once, and how many bytes do the extra copies cost? |
| Forbidden references | Does code in some sections call, read or point to addresses that it must not touch? |

Architectures: Arm Thumb (Armv6-M to Armv8-M), RISC-V 32-bit, Xtensa (ESP32, ESP32-S3). Only 32-bit little-endian images.

## Public interface

- The program: `nanolint [--configuration FILE] [--format text|json|github] [--all] IMAGE`.
- Exit codes: `0` all rules hold, `1` a rule is broken, `2` the tool could not do the work.
- The TOML file, which has limits and exceptions. Each exception must have a reason. The report names the exceptions that are not necessary now.
- The JSON report, with a `schema` number.
- A small library, `nanolint::check`, for the program, the tests and the fuzz targets.

## Decisions

**Frames come from the machine code.** The tool follows the control flow of each function and tracks the stack pointer as an offset from its value at the entry. The result is the deepest offset on all paths.

- The section `.stack_sizes` needs a nightly compiler option, precompiled code does not have it, and linker scripts often discard it. When it is present, the tool uses it for the functions that the code does not explain, and takes the larger number when both exist.
- Call frame information (`.debug_frame`) is often absent. It also stops to follow the stack pointer when the function has a frame pointer, so it can give a number that is too small.
- Reading only the first instructions misses frames that are adjusted later.
- When the tool is not certain, it reports "not measured" and a reason. When paths disagree, it takes the deepest one, so a number can be too large but not too small.
- The compilers write no return after a call of a function that never returns, and other code follows. The tool first finds the functions that never return. Without this step, the walk continues into the next block with a wrong stack pointer. If the tool cannot prove that a function never returns, its callers continue after the call: assembly code can end a function with a call and continue in the next function.
- `tools/measure/frames.py` compares the tool with the numbers of GCC and Clang for nine configurations of one large C program. The README has the result.
- The targets of a jump table are the code that the walk did not reach in another way. The tool assumes that the stack pointer at each target is the one at the jump, or deeper on another path. Compilers respect this.

**Three small decoders, no disassembler crate.** The checks need the length of each instruction, the registers that it writes, the control flow, and some arithmetic. The Capstone crate brings a C library, and its released version does not decode Xtensa. The Rust decoders cover one architecture each and give text or operands, not the registers that an instruction writes. A script in `tools/` compares the decoders with GNU `objdump`.

**Veneers have the names of the linkers.** The tool hides a veneer behind its caller only if the name has the form that GNU `ld` or LLD writes (`__name_veneer`, `__...LongThunk_name`), and the code uses no memory except its literal pool and the stack.

**One walk for two checks.** The walk that tracks the stack pointer also tracks constants. Thus it finds calls, literal pools, and addresses made with instruction pairs.

**Asynchronous bodies come from DWARF.** A symbol name does not separate an `async` body from an ordinary closure. The debug information does: `{async_fn#0}`, `{async_block#0}`, `{async_closure#0}`. Rust 1.85 and 1.100 use the same names. It also shows inlined copies. A copy is one place in the image that holds the machine code of a source body: a function, or an inlined body. Instances with other generic parameters are copies of the same source body. Without debug information the check stops with an error, because silence would look like success. The same is true if there is no body and the functions without debug information are not isolated cases: a closure, a complete crate, or more than half of them. If only some functions have none, the report counts them, and the configuration can limit them: the compiler gives no debug information to naked functions, thus this is not always a fault.

**No silent success.** A section pattern that matches nothing is an error. The report counts functions that were not measured, indirect calls that the tool cannot follow, and code that no function symbol covers.

**Hostile input.** The ELF file is not trusted. All arithmetic is checked, the work and the memory have fixed limits, and there is no `unsafe` code. The complete analysis and each decoder are fuzzed.

## Left out

- Section and symbol sizes: other tools report them.
- The depth of complete call chains: `cargo-call-stack` does this job.
- Targets of indirect calls, and pointers in data tables.
- Arm A32 and A64 code, RV64, big-endian images, compressed debug sections.
- C++ name demangling.
