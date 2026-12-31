//! Respects all the rules: small frames, one copy of each `async` body, and
//! code in RAM that needs nothing else.
#![no_std]
#![no_main]

use nanolint_fixtures::{block_on, input, output, Yield};

async fn single(count: u32) -> u32 {
    for _ in 0..count {
        Yield(false).await;
        output(count);
    }
    count
}

#[no_mangle]
#[inline(never)]
#[link_section = ".ramtext"]
extern "C" fn in_ram() -> u32 {
    let value = input();
    output(value ^ 1);
    value
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    output(block_on(single(in_ram())));
    loop {}
}
