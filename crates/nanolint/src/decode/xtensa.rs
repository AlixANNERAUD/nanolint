//! Xtensa with the windowed registers, as in the ESP32 family.

use super::{Constant, Effect, Flow, Instruction, bits, register, sign};

fn mask(register: u8) -> u32 {
    1 << register
}

fn add(register: u8, source: u8, value: i32) -> Effect {
    Effect::Add {
        register,
        source,
        value,
    }
}

/// Registers that a call can change. `window` is the rotation divided by four.
fn call(window: u32) -> u32 {
    match window {
        0 => 0x0ffd,
        1 => 0xfff0,
        2 => 0xff00,
        _ => 0xf000,
    }
}

/// Decodes one instruction.
pub fn decode(bytes: &[u8], address: u32) -> Option<Instruction> {
    let length: u8 = match bytes.first()? & 15 {
        0..=7 => 3,
        8..=13 => 2,
        // Vector instructions of the ESP32-S3.
        _ => 4,
    };
    let code = bytes
        .get(..usize::from(length))?
        .iter()
        .rev()
        .fold(0, |code, byte| code << 8 | u32::from(*byte));
    Some(match length {
        3 => normal(code, address),
        2 => narrow(code, address),
        _ => long_vector(code),
    })
}

fn normal(code: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(3, effect);
    let t = register(code, 4, 4);
    let s = register(code, 8, 4);
    let byte = bits(code, 16, 8);
    let next = address.wrapping_add(4);
    let branch = |offset| Flow::Branch(next.wrapping_add_signed(offset));
    match code & 15 {
        0 => arithmetic(code),
        1 => {
            let offset = bits(code, 8, 16) as i32 - 0x1_0000;
            new(Effect::Literal {
                register: t,
                second: None,
                address: (address.wrapping_add(3) & !3).wrapping_add_signed(offset * 4),
            })
        }
        2 => memory(code),
        3 => {
            let access = |write| {
                new(Effect::Access {
                    base: s,
                    offset: (byte * 4) as i32,
                    write,
                })
            };
            match bits(code, 12, 4) {
                0 => access(false),
                4 => access(true),
                // `lsip` and `ssip` add the offset after the access.
                8 => post_increment(3, s, false),
                12 => post_increment(3, s, true),
                _ => new(Effect::Unknown),
            }
        }
        4 => multiply_or_vector(code),
        5 => {
            let offset = sign(bits(code, 6, 18), 18) * 4;
            let target = (address & !3).wrapping_add(4).wrapping_add_signed(offset);
            new(Effect::None)
                .flow(Flow::Call(target))
                .clobber(call(bits(code, 4, 2)))
        }
        6 => match (bits(code, 4, 2), bits(code, 6, 2)) {
            (0, _) => new(Effect::None).flow(Flow::Jump {
                target: next.wrapping_add_signed(sign(bits(code, 6, 18), 18)),
                link: None,
            }),
            (1, _) => new(Effect::None).flow(branch(sign(bits(code, 12, 12), 12))),
            (3, 0) => new(add(s, s, -((bits(code, 12, 12) * 8) as i32))),
            (3, 1) => match bits(code, 12, 4) {
                0 | 1 => new(Effect::None).flow(branch(sign(byte, 8))),
                8 => new(Effect::None),
                9 | 10 => new(Effect::None).flow(branch(byte as i32)),
                _ => new(Effect::Unknown),
            },
            _ => new(Effect::None).flow(branch(sign(byte, 8))),
        },
        _ => new(Effect::None).flow(branch(sign(byte, 8))),
    }
}

/// An access at `base`, which receives a new value after it.
fn post_increment(length: u8, base: u8, write: bool) -> Instruction {
    let effect = Effect::Access {
        base,
        offset: 0,
        write,
    };
    Instruction::new(length, effect).clobber(mask(base))
}

/// Multiply and accumulate, and the vector instructions of the ESP32-S3 that
/// have three bytes.
fn multiply_or_vector(code: u32) -> Instruction {
    let new = |effect| Instruction::new(3, effect);
    let t = register(code, 4, 4);
    let s = register(code, 8, 4);
    let r = register(code, 12, 4);
    let none = new(Effect::None);
    let load = post_increment(3, t, false);
    let store = post_increment(3, t, true);
    let at_base = |offset, write| {
        new(Effect::Access {
            base: t,
            offset,
            write,
        })
    };
    // These add to the base before the access.
    let accumulate = |offset| {
        new(Effect::Access {
            base: s,
            offset,
            write: false,
        })
        .clobber(mask(s))
    };
    match (bits(code, 20, 4), bits(code, 16, 4)) {
        // `ee.vmulas` without memory
        (0 | 1, 10) if t & 8 != 0 => none,
        // `mula` with `ldinc` or `lddec`
        (0 | 4, 8..=11) => accumulate(4),
        (1 | 5, 8..=11) => accumulate(-4),
        (8, 0) => accumulate(4),
        (9, 0) => accumulate(-4),
        (0 | 1 | 4 | 5, 0 | 1 | 5 | 6 | 14) => load,
        (0 | 1 | 4 | 5, 2 | 12 | 13) => store,
        // `ee.get_gpio_in`
        (6, 5) if s == 8 => none.clobber(mask(t)),
        // `ee.ldqa` with a register as the increment
        (7, 0 | 1 | 10 | 14) if r == 4 => load,
        // `ee.srs.accx`
        (7, 14) if r & 3 == 1 => none.clobber(mask(s)),
        // The other forms of `mul`, `mula` and `muls`, and output pins.
        (2 | 3 | 6 | 7, _) => none,
        (8.., 1..=3 | 5 | 7..=9) => load,
        (8.., 4 | 10 | 11) => store,
        // `ee.slcxxp.2q` and `ee.srcxxp.2q`
        (8.., 6) => none.clobber(mask(t)),
        (12.., 12) => match s {
            // `ee.vldhbc.16.incp` and `ee.srcq.128.st.incp`
            2 => load,
            14 => store,
            _ => none,
        },
        (8..=11, 13) if r & 7 == 7 => store,
        (8..=11, 13) => load,
        (12.., 13) => match (r & 7, s) {
            (0 | 4, _) => store,
            // `ld.qr` and `st.qr`
            (2, _) => at_base(sign(u32::from(s), 4) * 16, false),
            (6, _) => at_base(sign(u32::from(s), 4) * 16, true),
            // `ee.fft.vst.r32.decp`
            (3, 3 | 7) => store,
            // `ee.vldbc` without an increment
            (3, 11) | (7, 3 | 7) => at_base(0, false),
            // `ee.bitrev` and `ee.movi.32.a`
            (7, 1 | 5 | 9 | 11 | 13) => none.clobber(mask(t)),
            _ => none,
        },
        (8.., 12 | 14 | 15) => none,
        _ => new(Effect::Unknown),
    }
}

/// The vector instructions of the ESP32-S3 that have four bytes. Nearly all of
/// them access memory and change the base register.
fn long_vector(code: u32) -> Instruction {
    let base = register(code, 4, 4);
    let load = post_increment(4, base, false);
    let store = post_increment(4, base, true);
    let kind = bits(code, 8, 4);
    match (bits(code, 28, 4), bits(code, 24, 4)) {
        (9, _) | (10, 8..) => store,
        // `ee.fft.ams.s16.st.incp` also changes a register with data.
        (10, _) => post_increment(4, register(code, 8, 4), true).clobber(mask(base)),
        // `ee.ldxq.32`
        (14, 0 | 1) if kind == 13 && bits(code, 20, 3) == 7 => Instruction::new(4, Effect::None),
        (14, 0..=3) if matches!(kind, 6 | 7) => store,
        (14, 4 | 5) => store,
        // `ee.stxq.32`
        (14, 6 | 7) => Instruction::new(4, Effect::None),
        (14, 8) if code & 0x8_0000 != 0 => store,
        (14, 9..) => Instruction::new(4, Effect::Unknown),
        _ => load,
    }
}

/// Loads, stores and operations with an immediate value.
fn memory(code: u32) -> Instruction {
    let new = |effect| Instruction::new(3, effect);
    let t = register(code, 4, 4);
    let s = register(code, 8, 4);
    let byte = bits(code, 16, 8);
    let access = |scale: u32, write| {
        new(Effect::Access {
            base: s,
            offset: (byte * scale) as i32,
            write,
        })
    };
    match bits(code, 12, 4) {
        0 => access(1, false).clobber(mask(t)),
        1 | 9 => access(2, false).clobber(mask(t)),
        2 | 11 => access(4, false).clobber(mask(t)),
        4 => access(1, true),
        5 => access(2, true),
        6 | 15 => access(4, true),
        14 => access(4, true).clobber(mask(t)),
        // Cache instructions.
        7 => new(Effect::None),
        10 => new(Effect::Set {
            register: t,
            value: sign(bits(code, 8, 4) << 8 | byte, 12) as u32,
            kind: Constant::Plain,
        }),
        12 => new(add(t, s, sign(byte, 8))),
        13 => new(add(t, s, sign(byte, 8) * 256)),
        _ => new(Effect::Unknown),
    }
}

/// The encodings with three registers.
fn arithmetic(code: u32) -> Instruction {
    let new = |effect| Instruction::new(3, effect);
    let t = register(code, 4, 4);
    let s = register(code, 8, 4);
    let r = register(code, 12, 4);
    let operation = bits(code, 20, 4);
    let write = |register| new(Effect::None).clobber(mask(register));
    let access = |offset, write| {
        new(Effect::Access {
            base: s,
            offset,
            write,
        })
    };
    let sum = |left, right, shift, subtract| {
        new(Effect::AddRegister {
            register: r,
            left,
            right,
            shift,
            subtract,
        })
    };
    match (bits(code, 16, 4), operation) {
        (0, 0) => system(code),
        (0, 2) if s == t => new(add(r, s, 0)),
        (0, 1..=3 | 6 | 13..=15) => write(r),
        (0, 4) => match r {
            0..=4 | 7 => new(Effect::None),
            6 | 14 | 15 => write(t),
            _ => new(Effect::Unknown),
        },
        // The other operations on the translation buffer do not give a result.
        (0, 5) if matches!(r, 3 | 5 | 7 | 11 | 13 | 15) => write(t),
        (0, 5) => new(Effect::None),
        (0, 8) => sum(s, t, 0, false),
        (0, 9..=11) => sum(t, s, (operation - 8) as u8, false),
        (0, 12) => sum(s, t, 0, true),
        // `rfdo` and `rfdd`
        (1, 15) if r == 14 => new(Effect::None).flow(Flow::Return),
        (1, 15) => new(Effect::Unknown),
        (1, 0 | 1) => match 32 - (bits(code, 20, 1) as u8 * 16 + t) {
            32 => write(r),
            amount => new(Effect::Shift {
                register: r,
                source: s,
                amount,
            }),
        },
        // `xsr.windowbase`
        (1, 6) if bits(code, 8, 8) == 72 => new(Effect::Unknown),
        (1, 6) => write(t),
        (1, _) => write(r),
        (2, 0..=4) => new(Effect::None),
        (2, _) => write(r),
        (3, 0) => write(t),
        // `wsr.windowbase` gives new contents to all the registers.
        (3, 1) if bits(code, 8, 8) == 72 => new(Effect::Unknown),
        (3, 1 | 15) => new(Effect::None),
        (3, _) => write(r),
        (4 | 5, _) => write(r),
        // `ee.ldf.64.xp` and `ee.stf.64.xp`
        (6 | 7, _) => post_increment(3, t, code & 0x1_0000 != 0),
        // Floating point loads and stores with an index. Some change the base.
        (8, 0 | 4) => new(Effect::None),
        (8, 1 | 5) => write(s),
        // `l32e`, `s32e` and `s32nb`
        (9, 0) => access(i32::from(r) * 4 - 64, false).clobber(mask(t)),
        (9, 4) => access(i32::from(r) * 4 - 64, true),
        (9, 5) => access(i32::from(r) * 4, true),
        (10, 8..=11 | 14) => write(r),
        (10, 15) if t == 4 => write(r),
        // The double precision accelerator of the ESP32.
        (11, 0) if r == 12 => write(t),
        (11, 14) | (14, 1..) | (15, _) => write(r),
        (11, 15) => write(t),
        (14, 0) if matches!(r, 0 | 13) => write(t),
        (14, 0) if matches!(r, 1 | 2) => new(Effect::None),
        (10 | 11, _) => new(Effect::None),
        _ => new(Effect::Unknown),
    }
}

/// Jumps, returns and system instructions.
fn system(code: u32) -> Instruction {
    let new = |effect| Instruction::new(3, effect);
    let t = register(code, 4, 4);
    let s = register(code, 8, 4);
    let none = new(Effect::None);
    match bits(code, 12, 4) {
        0 => match t {
            0 => none.flow(Flow::Stop),
            8 | 9 => none.flow(Flow::Return),
            // With the call0 convention, `jx a0` is a return.
            10 if s == 0 => none.flow(Flow::Return),
            10 => none.flow(Flow::JumpRegister {
                register: s,
                offset: 0,
                link: None,
            }),
            12..=15 => none
                .flow(Flow::CallRegister {
                    register: s,
                    offset: 0,
                })
                .clobber(call(u32::from(t) - 12)),
            _ => new(Effect::Unknown),
        },
        1 => new(add(t, s, 0)),
        4 => none.flow(Flow::Break),
        // `lddr32.p` and `sddr32.p`, which a debugger uses.
        7 if t >= 14 => post_increment(3, s, t == 15),
        2 | 5 | 7..=11 => none,
        3 => none.flow(Flow::Return),
        6 => none.clobber(mask(t)),
        _ => new(Effect::Unknown),
    }
}

fn narrow(code: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(2, effect);
    let t = register(code, 4, 4);
    let s = register(code, 8, 4);
    let r = register(code, 12, 4);
    let access = |write| {
        new(Effect::Access {
            base: s,
            offset: i32::from(r) * 4,
            write,
        })
    };
    match code & 15 {
        8 => access(false).clobber(mask(t)),
        9 => access(true),
        10 => new(Effect::AddRegister {
            register: r,
            left: s,
            right: t,
            shift: 0,
            subtract: false,
        }),
        11 => new(add(r, s, if t == 0 { -1 } else { i32::from(t) })),
        12 if t & 8 == 0 => {
            let value = i32::from(t & 7) << 4 | i32::from(r);
            new(Effect::Set {
                register: s,
                value: (if value >= 96 { value - 128 } else { value }) as u32,
                kind: Constant::Plain,
            })
        }
        12 => {
            let offset = u32::from(t & 3) << 4 | u32::from(r);
            let target = address.wrapping_add(4).wrapping_add(offset);
            new(Effect::None).flow(Flow::Branch(target))
        }
        _ => match (r, t) {
            (0, _) => new(add(t, s, 0)),
            (15, 0 | 1) => new(Effect::None).flow(Flow::Return),
            (15, 2) => new(Effect::None).flow(Flow::Break),
            (15, 3) => new(Effect::None),
            (15, 6) => new(Effect::None).flow(Flow::Stop),
            _ => new(Effect::Unknown),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::Architecture;
    use super::super::tests::compare;
    use super::*;

    #[test]
    fn values() {
        compare(
            Architecture::Xtensa,
            0x1001,
            &[
                (
                    "entry a1, 32",
                    &[0x36, 0x41, 0x00],
                    Instruction::new(3, add(1, 1, -32)),
                ),
                (
                    "addi.n a2, a3, -1",
                    &[0x0b, 0x23],
                    Instruction::new(2, add(2, 3, -1)),
                ),
                (
                    "addi.n a2, a3, 5",
                    &[0x5b, 0x23],
                    Instruction::new(2, add(2, 3, 5)),
                ),
                (
                    "addi a1, a1, -32",
                    &[0x12, 0xc1, 0xe0],
                    Instruction::new(3, add(1, 1, -32)),
                ),
                (
                    "addmi a1, a1, -512",
                    &[0x12, 0xd1, 0xfe],
                    Instruction::new(3, add(1, 1, -512)),
                ),
                (
                    "movi.n a2, -32",
                    &[0x6c, 0x02],
                    Instruction::new(
                        2,
                        Effect::Set {
                            register: 2,
                            value: 0xffff_ffe0,
                            kind: Constant::Plain,
                        },
                    ),
                ),
                (
                    "movi.n a2, 95",
                    &[0x5c, 0xf2],
                    Instruction::new(
                        2,
                        Effect::Set {
                            register: 2,
                            value: 95,
                            kind: Constant::Plain,
                        },
                    ),
                ),
                (
                    "movi a2, -1000",
                    &[0x22, 0xac, 0x18],
                    Instruction::new(
                        3,
                        Effect::Set {
                            register: 2,
                            value: 0xffff_fc18,
                            kind: Constant::Plain,
                        },
                    ),
                ),
                (
                    "mov.n a7, a1",
                    &[0x7d, 0x01],
                    Instruction::new(2, add(7, 1, 0)),
                ),
                (
                    "or a7, a1, a1",
                    &[0x10, 0x71, 0x20],
                    Instruction::new(3, add(7, 1, 0)),
                ),
                (
                    "movsp a1, a7",
                    &[0x10, 0x17, 0x00],
                    Instruction::new(3, add(1, 7, 0)),
                ),
                (
                    "sub a1, a1, a8",
                    &[0x80, 0x11, 0xc0],
                    Instruction::new(
                        3,
                        Effect::AddRegister {
                            register: 1,
                            left: 1,
                            right: 8,
                            shift: 0,
                            subtract: true,
                        },
                    ),
                ),
                (
                    "addx4 a2, a3, a4",
                    &[0x40, 0x23, 0xa0],
                    Instruction::new(
                        3,
                        Effect::AddRegister {
                            register: 2,
                            left: 4,
                            right: 3,
                            shift: 2,
                            subtract: false,
                        },
                    ),
                ),
                (
                    "subx4 a2, a3, a4",
                    &[0x40, 0x23, 0xe0],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
                (
                    "slli a2, a3, 4",
                    &[0xc0, 0x23, 0x11],
                    Instruction::new(
                        3,
                        Effect::Shift {
                            register: 2,
                            source: 3,
                            amount: 4,
                        },
                    ),
                ),
                (
                    "rsr.ps a2",
                    &[0x20, 0xe6, 0x03],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
                (
                    "wsr.ps a2",
                    &[0x20, 0xe6, 0x13],
                    Instruction::new(3, Effect::None),
                ),
                (
                    "rotw 1",
                    &[0x10, 0x80, 0x40],
                    Instruction::new(3, Effect::Unknown),
                ),
                (
                    "wsr.windowbase a2",
                    &[0x20, 0x48, 0x13],
                    Instruction::new(3, Effect::Unknown),
                ),
                (
                    "wsr.windowstart a2",
                    &[0x20, 0x49, 0x13],
                    Instruction::new(3, Effect::None),
                ),
                (
                    "pitlb a2, a3",
                    &[0x20, 0x53, 0x50],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
                (
                    "wdtlb a2, a3",
                    &[0x20, 0xe3, 0x50],
                    Instruction::new(3, Effect::None),
                ),
                (
                    "salt a2, a3, a4",
                    &[0x40, 0x23, 0x72],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
            ],
        );
    }

    #[test]
    fn memory() {
        compare(
            Architecture::Xtensa,
            0x1001,
            &[
                (
                    "l32i.n a2, a3, 4",
                    &[0x28, 0x13],
                    Instruction::new(
                        2,
                        Effect::Access {
                            base: 3,
                            offset: 4,
                            write: false,
                        },
                    )
                    .clobber(0x4),
                ),
                (
                    "s8i a2, a3, 5",
                    &[0x22, 0x43, 0x05],
                    Instruction::new(
                        3,
                        Effect::Access {
                            base: 3,
                            offset: 5,
                            write: true,
                        },
                    ),
                ),
                (
                    "s32c1i a2, a3, 0",
                    &[0x22, 0xe3, 0x00],
                    Instruction::new(
                        3,
                        Effect::Access {
                            base: 3,
                            offset: 0,
                            write: true,
                        },
                    )
                    .clobber(0x4),
                ),
                (
                    "l32e a2, a3, -16",
                    &[0x20, 0xc3, 0x09],
                    Instruction::new(
                        3,
                        Effect::Access {
                            base: 3,
                            offset: -16,
                            write: false,
                        },
                    )
                    .clobber(0x4),
                ),
                (
                    "lsip f0, a2, 4",
                    &[0x03, 0x82, 0x01],
                    Instruction::new(
                        3,
                        Effect::Access {
                            base: 2,
                            offset: 0,
                            write: false,
                        },
                    )
                    .clobber(0x4),
                ),
                (
                    "mula.dd.lh.ldinc m0, a2, m0, m2",
                    &[0x04, 0x02, 0x0a],
                    Instruction::new(
                        3,
                        Effect::Access {
                            base: 2,
                            offset: 4,
                            write: false,
                        },
                    )
                    .clobber(0x4),
                ),
            ],
        );
    }

    #[test]
    fn floating_point_and_accumulator() {
        compare(
            Architecture::Xtensa,
            0x1001,
            &[
                (
                    "rfr a2, f0",
                    &[0x40, 0x20, 0xfa],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
                (
                    "wfr f0, a2",
                    &[0x50, 0x02, 0xfa],
                    Instruction::new(3, Effect::None),
                ),
                (
                    "mula.aa.ll a2, a3",
                    &[0x34, 0x02, 0x78],
                    Instruction::new(3, Effect::None),
                ),
                (
                    "f64addc a2, a3, 0, 0",
                    &[0x20, 0x03, 0xfb],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
                (
                    "f64iter a2, a3, a4, 0, 0",
                    &[0x40, 0x23, 0x8e],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
                (
                    "f64cmph a2, a3, a4, 0",
                    &[0x40, 0x23, 0x0f],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
                (
                    "wf64r a2, a3, 0",
                    &[0x30, 0xe2, 0x0b],
                    Instruction::new(3, Effect::None),
                ),
                (
                    "rf64r a2, 0",
                    &[0x20, 0xce, 0x0b],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
                (
                    "f64sig a2, a3",
                    &[0x20, 0xd3, 0x0e],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
            ],
        );
    }

    #[test]
    fn vectors() {
        compare(
            Architecture::Xtensa,
            0x1001,
            &[
                (
                    "ee.vld.128.ip q0, a2, 16",
                    &[0x24, 0x01, 0x83],
                    Instruction::new(
                        3,
                        Effect::Access {
                            base: 2,
                            offset: 0,
                            write: false,
                        },
                    )
                    .clobber(0x4),
                ),
                (
                    "ee.vst.128.xp q0, a2, a3",
                    &[0x24, 0x73, 0x8d],
                    Instruction::new(
                        3,
                        Effect::Access {
                            base: 2,
                            offset: 0,
                            write: true,
                        },
                    )
                    .clobber(0x4),
                ),
                (
                    "ld.qr q0, a2, 16",
                    &[0x24, 0x21, 0xcd],
                    Instruction::new(
                        3,
                        Effect::Access {
                            base: 2,
                            offset: 16,
                            write: false,
                        },
                    ),
                ),
                (
                    "ee.vadds.s16 q0, q1, q2",
                    &[0x64, 0x11, 0x8e],
                    Instruction::new(3, Effect::None),
                ),
                (
                    "ee.srs.accx a2, a3, 0",
                    &[0x34, 0x12, 0x7e],
                    Instruction::new(3, Effect::None).clobber(0x4),
                ),
                (
                    "ee.vldbc.16 q0, a2",
                    &[0x24, 0x73, 0xcd],
                    Instruction::new(
                        3,
                        Effect::Access {
                            base: 2,
                            offset: 0,
                            write: false,
                        },
                    ),
                ),
                (
                    "ee.vmulas.s16.accx.ld.ip.qup q0, a2, 16, q1, q2, q3, q4",
                    &[0x2e, 0x51, 0x34, 0x00],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 2,
                            offset: 0,
                            write: false,
                        },
                    )
                    .clobber(0x4),
                ),
                (
                    "ee.fft.ams.s16.st.incp q0, q1, a2, a3, q4, q5, q6, 0",
                    &[0x2f, 0x73, 0x0c, 0xa0],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 3,
                            offset: 0,
                            write: true,
                        },
                    )
                    .clobber(0xc),
                ),
                (
                    "ee.ldxq.32 q0, q1, a2, 0, 1",
                    &[0x2e, 0x4d, 0xf0, 0xe0],
                    Instruction::new(4, Effect::None),
                ),
                (
                    "ee.vadds.s16.st.incp q0, a2, q1, q2, q3",
                    &[0x2e, 0x90, 0x89, 0xe4],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 2,
                            offset: 0,
                            write: true,
                        },
                    )
                    .clobber(0x4),
                ),
                (
                    "ee.stf.64.xp f0, f1, a2, a3",
                    &[0x20, 0x03, 0x17],
                    Instruction::new(
                        3,
                        Effect::Access {
                            base: 2,
                            offset: 0,
                            write: true,
                        },
                    )
                    .clobber(0x4),
                ),
            ],
        );
    }

    #[test]
    fn control_flow() {
        compare(
            Architecture::Xtensa,
            0x1001,
            &[
                (
                    "jx a0",
                    &[0xa0, 0x00, 0x00],
                    Instruction::new(3, Effect::None).flow(Flow::Return),
                ),
                (
                    "jx a8",
                    &[0xa0, 0x08, 0x00],
                    Instruction::new(3, Effect::None).flow(Flow::JumpRegister {
                        register: 8,
                        offset: 0,
                        link: None,
                    }),
                ),
                (
                    "callx0 a8",
                    &[0xc0, 0x08, 0x00],
                    Instruction::new(3, Effect::None)
                        .clobber(0x0ffd)
                        .flow(Flow::CallRegister {
                            register: 8,
                            offset: 0,
                        }),
                ),
                (
                    "callx8 a8",
                    &[0xe0, 0x08, 0x00],
                    Instruction::new(3, Effect::None)
                        .clobber(0xff00)
                        .flow(Flow::CallRegister {
                            register: 8,
                            offset: 0,
                        }),
                ),
                (
                    "ret.n",
                    &[0x0d, 0xf0],
                    Instruction::new(2, Effect::None).flow(Flow::Return),
                ),
                (
                    "retw.n",
                    &[0x1d, 0xf0],
                    Instruction::new(2, Effect::None).flow(Flow::Return),
                ),
                (
                    "rfe",
                    &[0x00, 0x30, 0x00],
                    Instruction::new(3, Effect::None).flow(Flow::Return),
                ),
                (
                    "ill",
                    &[0x00, 0x00, 0x00],
                    Instruction::new(3, Effect::None).flow(Flow::Stop),
                ),
                (
                    "break 1, 15",
                    &[0xf0, 0x41, 0x00],
                    Instruction::new(3, Effect::None).flow(Flow::Break),
                ),
            ],
        );
    }

    #[test]
    fn relative_addresses() {
        let cases: &[(u32, &str, &[u8], Instruction)] = &[
            (
                0x10000,
                "loop a2, 0x10014",
                &[0x76, 0x82, 0x10],
                Instruction::new(3, Effect::None),
            ),
            (
                0x10003,
                "loopnez a2, 0x10017",
                &[0x76, 0x92, 0x10],
                Instruction::new(3, Effect::None).flow(Flow::Branch(0x10017)),
            ),
            (
                0x10011,
                "l32r a2, 0x100",
                &[0x21, 0x3b, 0xc0],
                Instruction::new(
                    3,
                    Effect::Literal {
                        register: 2,
                        second: None,
                        address: 0x100,
                    },
                ),
            ),
            (
                0x10014,
                "l32r a2, 0xfffc",
                &[0x21, 0xfa, 0xff],
                Instruction::new(
                    3,
                    Effect::Literal {
                        register: 2,
                        second: None,
                        address: 0xfffc,
                    },
                ),
            ),
            (
                0x10017,
                "beqz.n a2, 0x1001b",
                &[0x8c, 0x02],
                Instruction::new(2, Effect::None).flow(Flow::Branch(0x1001b)),
            ),
            (
                0x10019,
                "bnez.n a2, 0x10041",
                &[0xec, 0x42],
                Instruction::new(2, Effect::None).flow(Flow::Branch(0x10041)),
            ),
            (
                0x1001b,
                "beqz a2, 0xffb7",
                &[0x16, 0x82, 0xf9],
                Instruction::new(3, Effect::None).flow(Flow::Branch(0xffb7)),
            ),
            (
                0x1001e,
                "beqi a2, 5, 0x1000a",
                &[0x26, 0x52, 0xe8],
                Instruction::new(3, Effect::None).flow(Flow::Branch(0x1000a)),
            ),
            (
                0x10021,
                "bltui a2, 5, 0x10035",
                &[0xb6, 0x52, 0x10],
                Instruction::new(3, Effect::None).flow(Flow::Branch(0x10035)),
            ),
            (
                0x10024,
                "bbsi a2, 31, 0x10038",
                &[0xf7, 0xf2, 0x10],
                Instruction::new(3, Effect::None).flow(Flow::Branch(0x10038)),
            ),
            (
                0x10027,
                "j 0xfc3f",
                &[0x06, 0x05, 0xff],
                Instruction::new(3, Effect::None).flow(Flow::Jump {
                    target: 0xfc3f,
                    link: None,
                }),
            ),
            (
                0x1002a,
                "call0 0",
                &[0x45, 0xfd, 0xef],
                Instruction::new(3, Effect::None)
                    .clobber(0x0ffd)
                    .flow(Flow::Call(0)),
            ),
            (
                0x1002d,
                "call8 0x11000",
                &[0x25, 0xfd, 0x00],
                Instruction::new(3, Effect::None)
                    .clobber(0xff00)
                    .flow(Flow::Call(0x11000)),
            ),
        ];
        for (address, text, bytes, expected) in cases {
            compare(
                Architecture::Xtensa,
                *address,
                &[(*text, *bytes, *expected)],
            );
        }
    }
}
