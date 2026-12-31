//! Selects the linker script.

fn main() {
    let architecture = std::env::var("CARGO_CFG_TARGET_ARCH").unwrap();
    let directory = std::env::var("CARGO_MANIFEST_DIR").unwrap();
    let script = match architecture.as_str() {
        "xtensa" => "esp32.ld",
        _ => "simple.ld",
    };
    println!("cargo:rustc-link-arg-bins=-T{directory}/link/{script}");
    println!("cargo:rerun-if-changed=link");
}
