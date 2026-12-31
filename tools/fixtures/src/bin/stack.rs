//! Fault: `deep` has a frame of more than 2000 bytes.
//!
//! `dynamic` allocates a size that only the caller knows, thus no tool can
//! give its frame.
#![no_std]
#![cfg_attr(target_arch = "xtensa", feature(asm_experimental_arch))]
#![no_main]

use core::hint::black_box;
use nanolint_fixtures::{input, output};

#[no_mangle]
#[inline(never)]
fn deep() -> u32 {
    let mut buffer = [0u32; 500];
    for word in &mut buffer {
        *word = input();
    }
    black_box(&mut buffer)
        .iter()
        .fold(0, |sum, word| sum ^ word)
}

#[no_mangle]
#[inline(never)]
fn shallow() -> u32 {
    let mut buffer = [0u32; 8];
    for word in &mut buffer {
        *word = input();
    }
    black_box(&mut buffer)
        .iter()
        .fold(0, |sum, word| sum ^ word)
}

#[cfg(target_arch = "arm")]
core::arch::global_asm!(
    ".global dynamic",
    ".type dynamic, %function",
    ".thumb_func",
    "dynamic:",
    "push {{r4, r7, lr}}",
    "mov r7, sp",
    "mov r4, sp",
    "subs r4, r4, r0",
    "mov sp, r4",
    "mov sp, r7",
    "pop {{r4, r7, pc}}",
    ".size dynamic, . - dynamic",
);

#[cfg(target_arch = "riscv32")]
core::arch::global_asm!(
    ".global dynamic",
    ".type dynamic, @function",
    "dynamic:",
    "mv t0, sp",
    "sub sp, sp, a0",
    "mv sp, t0",
    "ret",
    ".size dynamic, . - dynamic",
);

#[cfg(target_arch = "xtensa")]
core::arch::global_asm!(
    ".global dynamic",
    ".type dynamic, @function",
    ".align 4",
    "dynamic:",
    "entry a1, 32",
    "sub a8, a1, a2",
    "movsp a1, a8",
    "retw",
    ".size dynamic, . - dynamic",
);

extern "C" {
    fn dynamic(size: u32);
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    output(deep());
    output(shallow());
    unsafe { dynamic(64) };
    loop {}
}
