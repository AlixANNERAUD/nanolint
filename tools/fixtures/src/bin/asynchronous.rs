//! Fault: the image holds the body of `transfer` one time for each bus type.
#![no_std]
#![no_main]

use nanolint_fixtures::{block_on, input, output, Yield};

trait Bus {
    fn write(&mut self, value: u32);
}

struct First;
struct Second;

impl Bus for First {
    fn write(&mut self, value: u32) {
        output(value);
    }
}

impl Bus for Second {
    fn write(&mut self, value: u32) {
        output(value ^ 0x55);
    }
}

async fn transfer<B: Bus>(bus: &mut B, count: u32) -> u32 {
    let mut sum = 0;
    for index in 0..count {
        bus.write(index);
        Yield(false).await;
        sum += input();
        if sum > 1000 {
            Yield(false).await;
            bus.write(sum);
        }
    }
    sum
}

/// Has one copy only.
async fn single(count: u32) -> u32 {
    for _ in 0..count {
        Yield(false).await;
        output(count);
    }
    count
}

/// An ordinary generic function with a closure, in two copies. It is not asynchronous.
#[inline(never)]
fn ordinary<B: Bus>(bus: &mut B) {
    let mut closure = |value: u32| {
        bus.write(value);
        bus.write(value + 1);
    };
    closure(input());
    closure(input());
}

#[no_mangle]
pub extern "C" fn _start() -> ! {
    output(block_on(transfer(&mut First, input())));
    output(block_on(transfer(&mut Second, input())));
    output(block_on(single(input())));
    ordinary(&mut First);
    ordinary(&mut Second);
    loop {}
}
