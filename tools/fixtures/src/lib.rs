//! Parts that all the fixture firmware images share.
//!
//! These images only have to link and to contain the code that a test needs.
//! They are not made to run on a real board.
#![no_std]

use core::future::Future;
use core::pin::Pin;
use core::ptr::{read_volatile, write_volatile};
use core::task::{Context, Poll, RawWaker, RawWakerVTable, Waker};

/// Reads a register that the compiler knows nothing about.
#[inline(always)]
pub fn input() -> u32 {
    unsafe { read_volatile(0x5000_0000 as *const u32) }
}

/// Writes a register, so that the compiler keeps the value.
#[inline(always)]
pub fn output(value: u32) {
    unsafe { write_volatile(0x5000_0004 as *mut u32, value) }
}

static WAKER: RawWakerVTable = RawWakerVTable::new(|_| raw_waker(), |_| {}, |_| {}, |_| {});

fn raw_waker() -> RawWaker {
    RawWaker::new(core::ptr::null(), &WAKER)
}

/// Polls a future until it is ready.
pub fn block_on<F: Future>(mut future: F) -> F::Output {
    let waker = unsafe { Waker::from_raw(raw_waker()) };
    let mut context = Context::from_waker(&waker);
    let mut future = unsafe { Pin::new_unchecked(&mut future) };
    loop {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
}

/// Is pending one time, then ready.
pub struct Yield(pub bool);

impl Future for Yield {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        output(input());
        Poll::Pending
    }
}

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    loop {
        output(0xdead);
    }
}
