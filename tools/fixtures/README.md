# Fixtures

Small firmware images for the integration tests in `crates/nanolint/tests`. They only have to link: no test runs them.

## Build

```sh
python3 tools/fixtures/build.py
```

The script builds each program for each architecture and copies the linked ELF files to `crates/nanolint/tests/fixtures/<architecture>/<program>.elf`. These files are in the repository, so that the tests need no firmware compiler. Rust 1.100.0 built the Arm and RISC-V files, and Rust 1.97.0-nightly built the Xtensa files, with `opt-level = "s"`.

| Option | Effect |
| --- | --- |
| `ARCHITECTURE...` | Builds only these architectures: `thumbv6m`, `thumbv7em`, `riscv32imac`, `xtensa-esp32` |
| `--output DIRECTORY` | Writes to an other directory |
| `--toolchain NAME` | Uses this Rust toolchain for Arm and RISC-V |

`xtensa-esp32` needs the Rust toolchain `esp` with its GCC, which [espup](https://github.com/esp-rs/espup) installs. The script finds the GCC in the toolchain. The other architectures need only their Rust target.

The script replaces the paths of the computer in the images. It fails if an image contains the home directory or the path of the repository, or if an image is larger than 100 kB.

To test images that are not in the repository:

```sh
python3 tools/fixtures/build.py --output target/fixtures thumbv6m thumbv7em riscv32imac
NANOLINT_FIXTURES=$PWD/target/fixtures cargo test
```

The directory in `NANOLINT_FIXTURES` can lack `xtensa-esp32`. With this variable, the tests do not compare the sizes that depend on the compiler version. After a build of the committed images, correct these sizes in `crates/nanolint/tests/integration/fixtures.rs`.

## Programs

| Program | Contents | What it proves |
| --- | --- | --- |
| `stack` | `deep` has an array of 2000 bytes, `dynamic` allocates a size that the caller gives | The tool finds a large frame, and says that it cannot measure `dynamic` |
| `asynchronous` | Two instances of the `async` function `transfer`, one of `single`, two of a function with an ordinary closure | The tool finds the extra copy of `transfer` only |
| `forbidden` | Code in RAM that calls, reads and points to the flash, and one indirect call | The tool finds the three references, and counts the call that it cannot follow |
| `correct` | Small frames, one `async` body, code in RAM that does not use the flash | The tool accepts a correct image |
| `assembly` | Functions that the Rust compiler does not make, see below | The exact frame sizes of difficult functions |

Only `asynchronous` and `correct` have debug information. The other images are also the test for its absence.

`assembly` has these functions:

| Function | Difficulty |
| --- | --- |
| `adjusted_twice` | The stack pointer moves two times, and the second time is on one path only |
| `without_size` | The symbol has no size |
| `label_only` | The symbol has no type |
| `table_jump` | A jump table selects the path with the larger frame |
| `table_branch` | The same with `tbb` (Armv7-M only) |
| `saves_through_t0` | An other function saves the registers, as with `-msave-restore` (RISC-V only) |
| `grows_in_loop` | The stack grows in a loop: no measure |
| `switches_stack` | The stack pointer comes from memory: no measure |
| `only_in_section` | As `switches_stack`, but the section `.stack_sizes` gives the frame |

## Addresses

The Arm and RISC-V images have the flash at `0x08000000` and the RAM at `0x20000000`. The Xtensa images have the addresses of an ESP32: code in flash at `0x400D0000`, constants in flash at `0x3F400000`, code in RAM at `0x40080000`.
