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
        _ => Instruction::new(4, Effect::Unknown),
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
                8 => access(false).clobber(mask(s)),
                12 => access(true).clobber(mask(s)),
                _ => new(Effect::Unknown),
            }
        }
        // Multiply and accumulate, and vector instructions of the ESP32-S3.
        4 => new(Effect::None).clobber(mask(s) | mask(t)),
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
        (0, 5) => write(t),
        (0, 8) => sum(s, t, 0, false),
        (0, 9..=11) => sum(t, s, (operation - 8) as u8, false),
        (0, 12) => sum(s, t, 0, true),
        // `rfdo` and `rfdd`
        (1, 15) if r == 14 => new(Effect::None).flow(Flow::Return),
        (1, 15) => new(Effect::Unknown),
        (1, 6) => write(t),
        (1, _) => write(r),
        (2, 0..=4) => new(Effect::None),
        (2, _) => write(r),
        (3, 0) => write(t),
        // `wsr` to the register window.
        (3, 1) if matches!(bits(code, 8, 8), 72 | 73) => new(Effect::Unknown),
        (3, 1 | 15) => new(Effect::None),
        (3, _) => write(r),
        (4 | 5, _) => write(r),
        // Floating point loads and stores with an index. Some change the base.
        (8, 0 | 4) => new(Effect::None),
        (8, 1 | 5) => write(s),
        (9, 0) => write(t),
        (9, 4 | 5) => new(Effect::None),
        (10, 8..=11 | 14) => write(r),
        (10, 15) if t == 4 => write(r),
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
