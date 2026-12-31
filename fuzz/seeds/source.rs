//! Source of the seeds in the directory `image`. See `make-seeds.sh`.
#![no_std]

use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};

struct Yield(bool);

impl Future for Yield {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        Poll::Pending
    }
}

unsafe extern "C" {
    fn output(value: u32);
    static TABLE: [u32; 4];
}

async fn body<T: Into<u32>>(value: T) {
    let value = value.into();
    unsafe { output(value) };
    Yield(false).await;
    unsafe { output(value + 1) };
}

/// Is in RAM and calls code in flash.
#[unsafe(link_section = ".ramtext")]
#[inline(never)]
fn in_ram(value: u32) {
    let buffer = core::hint::black_box([value; 40]);
    unsafe { output(buffer[3]) };
    in_flash(value);
}

#[inline(never)]
fn in_flash(value: u32) {
    match value {
        0 => unsafe { output(TABLE[0]) },
        1 => unsafe { output(5) },
        2 => unsafe { output(TABLE[3] + 7) },
        3 => in_ram(9),
        4 => unsafe { output(value << 3) },
        _ => {}
    }
}

#[unsafe(no_mangle)]
fn entry(context: &mut Context<'_>, callback: fn(u32)) {
    let mut first = core::pin::pin!(body(1u8));
    let mut second = core::pin::pin!(body(2u16));
    let _ = first.as_mut().poll(context);
    let _ = second.as_mut().poll(context);
    in_ram(3);
    callback(4);
}
