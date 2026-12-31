#!/bin/sh
# Makes the ELF files in seeds/image from one small source. The files have no
# code of the `core` library, thus they are small. They cannot run.
# Usage: fuzz/make-seeds.sh DIRECTORY   (for temporary files)
set -eu
mkdir -p "$1"
output=$(cd "$1" && pwd)
# The compiler writes the current directory in the debug information.
cd "$(dirname "$0")/seeds"
for target in thumbv7em-none-eabihf riscv32imac-unknown-none-elf; do
    for version in 4 5; do
        name=${target%%-*}-$version
        rustc --edition 2024 --target "$target" --crate-type lib --emit obj \
            -C opt-level=s -C debuginfo=2 -C panic=abort -C codegen-units=1 \
            -C dwarf-version=$version --remap-path-prefix "$PWD=/seeds" \
            --remap-path-prefix "$(rustc --print sysroot)=/rust" \
            -o "$output/$name.o" source.rs
        ld.lld --gc-sections --unresolved-symbols=ignore-all -e entry \
            -z max-page-size=4 -T source.ld -o "image/$name.elf" "$output/$name.o"
    done
done
