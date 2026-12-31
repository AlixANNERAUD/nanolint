#!/bin/sh
# Builds examples of Embassy and counts their async bodies with `bodies.py`.
#
# Usage: tools/measure/embassy.sh DIRECTORY
#
# DIRECTORY keeps the sources and the builds, about 2 GB. The examples keep
# their own release profile: opt-level "s" and debug = 2. The first run takes
# some minutes. The program `nanolint` must be in `target/release`. The Rust
# toolchain 1.101.0 must have the two targets.
set -eu

commit=27fa688884dd97fd72225d6fa986630154e047c3
root=$(cd "$(dirname "$0")/../.." && pwd)
mkdir -p "$1"
cd "$1"

if [ ! -d embassy ]; then
    git init --quiet embassy
    git -C embassy fetch --quiet --depth 1 https://github.com/embassy-rs/embassy "$commit"
    git -C embassy checkout --quiet FETCH_HEAD
fi

export RUSTUP_TOOLCHAIN=1.101.0
export CARGO_TARGET_DIR="$PWD/target"

build() {
    (cd "embassy/examples/$1" && shift && cargo build --release --target "$@")
}
build nrf52840 thumbv7em-none-eabihf --bin usb_ethernet --bin wifi_esp_hosted
build rp235x thumbv8m.main-none-eabihf --bin blinky_wifi --bin ethernet_w5500_tcp_server

unset RUSTUP_TOOLCHAIN
python3 "$root/tools/measure/bodies.py" \
    target/thumbv7em-none-eabihf/release/usb_ethernet \
    target/thumbv7em-none-eabihf/release/wifi_esp_hosted \
    target/thumbv8m.main-none-eabihf/release/blinky_wifi \
    target/thumbv8m.main-none-eabihf/release/ethernet_w5500_tcp_server
