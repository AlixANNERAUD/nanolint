//! Fault: some code in RAM needs the flash.
//!
//! `good` and `pointer` respect the rule. The call in `pointer` is indirect,
//! thus the tool can only count it.
#![no_std]
#![no_main]

use core::hint::black_box;
use nanolint_fixtures::{input, output};

#[no_mangle]
static TABLE: [u32; 16] = [
    3, 1, 4, 1, 5, 9, 2, 6, 5, 3, 5, 8, 9, 7, 9, 3,
];

#[no_mangle]
#[inline(never)]
extern "C" fn in_flash(value: u32) -> u32 {
    output(value);
    input()
}

#[no_mangle]
#[inline(never)]
#[link_section = ".ramtext"]
extern "C" fn calls() -> u32 {
    in_flash(1) + in_flash(2)
}

#[no_mangle]
#[inline(never)]
#[link_section = ".ramtext"]
extern "C" fn reads() -> u32 {
    unsafe { core::ptr::read_volatile(&TABLE[3]) }
}

/// The index is not known, thus the code only makes the address of the table.
#[no_mangle]
#[inline(never)]
#[link_section = ".ramtext"]
extern "C" fn looks_up(index: u32) -> u32 {
    TABLE[(index & 15) as usize]
}

#[no_mangle]
#[inline(never)]
#[link_section = ".ramtext"]
extern "C" fn pointer(function: extern "C" fn(u32) -> u32) -> u32 {
    function(1) + 1
}

#[no_mangle]
#[inline(never)]
#[link_section = ".ramtext"]
extern "C" fn good() -> u32 {
    let value = input();
    output(value ^ 1);
    value
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    output(calls());
    output(reads());
    output(looks_up(input()));
    output(pointer(black_box(good_pointer)));
    output(good());
    loop {}
}

#[link_section = ".ramtext"]
extern "C" fn good_pointer(value: u32) -> u32 {
    value + input()
}
