//! Code that the Rust compiler does not make, but that real images have.
//!
//! The functions are in one section, thus one reference keeps all of them.
#![no_std]
#![cfg_attr(target_arch = "xtensa", feature(asm_experimental_arch))]
#![no_main]

use nanolint_fixtures as _;

#[cfg(target_arch = "arm")]
core::arch::global_asm!(include_str!("thumb.s"));

// Only Armv7-M has the instruction `tbb`. It also has the atomic operations
// that Armv6-M does not have, and stable Rust can test for these.
#[cfg(all(target_arch = "arm", target_has_atomic = "32"))]
core::arch::global_asm!(include_str!("thumb2.s"));

#[cfg(target_arch = "riscv32")]
core::arch::global_asm!(include_str!("riscv.s"));

#[cfg(target_arch = "xtensa")]
core::arch::global_asm!(include_str!("xtensa.s"));

extern "C" {
    fn adjusted_twice();
    #[cfg(all(target_arch = "arm", target_has_atomic = "32"))]
    fn table_branch(index: u32);
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    unsafe { adjusted_twice() };
    #[cfg(all(target_arch = "arm", target_has_atomic = "32"))]
    unsafe {
        table_branch(1)
    };
    loop {}
}
