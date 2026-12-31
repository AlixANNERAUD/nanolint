//! RISC-V, 32 bits, with the compressed instructions, Zcb and Zcmp.

use super::{Constant, Effect, Flow, Instruction, alignment, bits, half, register, sign};

const RA: u8 = 1;
const SP: u8 = 2;

/// Registers that a function call can change: `ra`, `t0` to `t6`, `a0` to `a7`.
const CALL: u32 = 0xf003_fce2;

fn mask(register: u8) -> u32 {
    // Register zero never changes.
    (1 << register) & !1
}

/// Removes an effect that writes to register zero.
fn guard(effect: Effect) -> Effect {
    match effect {
        Effect::Set { register: 0, .. }
        | Effect::Add { register: 0, .. }
        | Effect::AddRegister { register: 0, .. }
        | Effect::Shift { register: 0, .. }
        | Effect::Align { register: 0, .. } => Effect::None,
        _ => effect,
    }
}

fn add(register: u8, source: u8, value: i32) -> Effect {
    if source == 0 {
        return Effect::Set {
            register,
            value: value as u32,
            kind: Constant::Plain,
        };
    }
    Effect::Add {
        register,
        source,
        value,
    }
}

fn and(register: u8, source: u8, value: i32) -> Result<Effect, u32> {
    match alignment(value as u32) {
        Some(alignment) => Ok(Effect::Align {
            register,
            source,
            alignment,
        }),
        None => Err(mask(register)),
    }
}

/// Decodes one instruction.
pub fn decode(bytes: &[u8], address: u32, zcmp: bool) -> Option<Instruction> {
    let first = half(bytes, 0)?;
    let mut instruction = if first & 3 != 3 {
        compressed(first, address, zcmp)
    } else if first & 0x1f == 0x1f {
        // Longer than 32 bits.
        let length = if first & 0x3f == 0x1f { 6 } else { 8 };
        bytes.get(..usize::from(length))?;
        Instruction::new(length, Effect::Unknown)
    } else {
        normal(first | half(bytes, 2)? << 16, address)
    };
    instruction.effect = guard(instruction.effect);
    Some(instruction)
}

fn normal(code: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(4, effect);
    let target = register(code, 7, 5);
    let left = register(code, 15, 5);
    let right = register(code, 20, 5);
    let function = bits(code, 12, 3);
    let upper = code & 0xffff_f000;
    let immediate = (code as i32) >> 20;
    let store = sign(bits(code, 25, 7) << 5 | bits(code, 7, 5), 12);
    let other = new(Effect::None).clobber(mask(target));
    match code & 0x7f {
        0x37 => new(Effect::Set {
            register: target,
            value: upper,
            kind: Constant::Partial,
        }),
        0x17 => new(Effect::Set {
            register: target,
            value: address.wrapping_add(upper),
            kind: Constant::Partial,
        }),
        0x6f => {
            let offset = bits(code, 31, 1) << 20
                | bits(code, 12, 8) << 12
                | bits(code, 20, 1) << 11
                | bits(code, 21, 10) << 1;
            let destination = address.wrapping_add_signed(sign(offset, 21));
            link(new(Effect::None), target, destination)
        }
        0x67 => match target {
            0 => new(Effect::None).flow(jump(left, immediate)),
            RA => new(Effect::None)
                .flow(Flow::CallRegister {
                    register: left,
                    offset: immediate,
                })
                .clobber(CALL),
            _ => new(Effect::None).flow(Flow::JumpRegister {
                register: left,
                offset: immediate,
                link: Some(target),
            }),
        },
        0x63 => {
            let offset = bits(code, 31, 1) << 12
                | bits(code, 7, 1) << 11
                | bits(code, 25, 6) << 5
                | bits(code, 8, 4) << 1;
            let destination = address.wrapping_add_signed(sign(offset, 13));
            new(Effect::None).flow(Flow::Branch(destination))
        }
        0x03 => new(Effect::Access {
            base: left,
            offset: immediate,
            write: false,
        })
        .clobber(mask(target)),
        0x23 => new(Effect::Access {
            base: left,
            offset: store,
            write: true,
        }),
        // Floating point registers. The other widths are vector instructions.
        0x07 if (1..=4).contains(&function) => new(Effect::Access {
            base: left,
            offset: immediate,
            write: false,
        }),
        0x27 if (1..=4).contains(&function) => new(Effect::Access {
            base: left,
            offset: store,
            write: true,
        }),
        0x07 | 0x27 | 0x0f | 0x43 | 0x47 | 0x4b | 0x4f => new(Effect::None),
        0x13 => match function {
            0 => new(add(target, left, immediate)),
            1 if bits(code, 25, 7) == 0 => new(Effect::Shift {
                register: target,
                source: left,
                amount: right,
            }),
            7 => match and(target, left, immediate) {
                Ok(effect) => new(effect),
                Err(clobbers) => new(Effect::None).clobber(clobbers),
            },
            _ => other,
        },
        0x33 if function == 0 && matches!(bits(code, 25, 7), 0 | 0x20) => {
            new(Effect::AddRegister {
                register: target,
                left,
                right,
                shift: 0,
                subtract: bits(code, 25, 7) != 0,
            })
        }
        0x33 | 0x2f => other,
        // Only the comparisons, the conversions and the moves write a core register.
        0x53 if matches!(bits(code, 27, 5), 0x14 | 0x18 | 0x1c) => other,
        0x53 => new(Effect::None),
        0x57 if function == 7 || (function == 2 && bits(code, 26, 6) == 0x10) => other,
        0x57 => new(Effect::None),
        0x73 if function != 0 => match code {
            // `unimp`
            0xc000_1073 => new(Effect::None).flow(Flow::Stop),
            _ => other,
        },
        0x73 => match code {
            // `mret`, `sret`, `mnret` and `dret`
            0x3020_0073 | 0x1020_0073 | 0x7020_0073 | 0x7b20_0073 => {
                new(Effect::None).flow(Flow::Return)
            }
            // `ecall`
            0x0000_0073 => new(Effect::None).clobber(CALL),
            // `ebreak`
            0x0010_0073 => new(Effect::None).flow(Flow::Break),
            _ => new(Effect::None),
        },
        _ => new(Effect::Unknown),
    }
}

/// A jump that keeps the return address in `register`.
fn link(instruction: Instruction, register: u8, target: u32) -> Instruction {
    match register {
        0 => instruction.flow(Flow::Jump { target, link: None }),
        RA => instruction.flow(Flow::Call(target)).clobber(CALL),
        // The compiler uses `t0` for the functions that save registers.
        // They change the stack pointer, thus the walk goes into them.
        _ => instruction.flow(Flow::Jump {
            target,
            link: Some(register),
        }),
    }
}

fn jump(register: u8, offset: i32) -> Flow {
    if (register, offset) == (RA, 0) {
        return Flow::Return;
    }
    Flow::JumpRegister {
        register,
        offset,
        link: None,
    }
}

fn compressed(code: u32, address: u32, zcmp: bool) -> Instruction {
    let new = |effect| Instruction::new(2, effect);
    let short_low = register(code, 2, 3) + 8;
    let short_high = register(code, 7, 3) + 8;
    let full = register(code, 7, 5);
    let second = register(code, 2, 5);
    let small = sign(bits(code, 12, 1) << 5 | bits(code, 2, 5), 6);
    let word = bits(code, 10, 3) << 3 | bits(code, 6, 1) << 2 | bits(code, 5, 1) << 6;
    let double = bits(code, 10, 3) << 3 | bits(code, 5, 2) << 6;
    let access = |offset: u32, write| {
        new(Effect::Access {
            base: short_high,
            offset: offset as i32,
            write,
        })
    };
    match (code & 3, bits(code, 13, 3)) {
        (0, 0) => {
            let value = bits(code, 11, 2) << 4
                | bits(code, 7, 4) << 6
                | bits(code, 6, 1) << 2
                | bits(code, 5, 1) << 3;
            if value == 0 {
                return new(Effect::None).flow(Flow::Stop);
            }
            new(add(short_low, SP, value as i32))
        }
        (0, 1) => access(double, false),
        (0, 2) => access(word, false).clobber(mask(short_low)),
        (0, 3) => access(word, false),
        (0, 4) => {
            let byte = bits(code, 5, 1) << 1 | bits(code, 6, 1);
            match bits(code, 10, 3) {
                0 => access(byte, false).clobber(mask(short_low)),
                1 => access(byte & 2, false).clobber(mask(short_low)),
                2 => access(byte, true),
                3 => access(byte & 2, true),
                _ => new(Effect::Unknown),
            }
        }
        (0, 5) => access(double, true),
        (0, _) => access(word, true),
        (1, 0) => new(add(full, full, small)),
        (1, group @ (1 | 5)) => {
            let offset = bits(code, 12, 1) << 11
                | bits(code, 11, 1) << 4
                | bits(code, 9, 2) << 8
                | bits(code, 8, 1) << 10
                | bits(code, 7, 1) << 6
                | bits(code, 6, 1) << 7
                | bits(code, 3, 3) << 1
                | bits(code, 2, 1) << 5;
            let target = address.wrapping_add_signed(sign(offset, 12));
            link(new(Effect::None), if group == 1 { RA } else { 0 }, target)
        }
        (1, 2) => new(add(full, 0, small)),
        (1, 3) if small == 0 => new(Effect::None),
        (1, 3) if full == SP => {
            let value = bits(code, 12, 1) << 9
                | bits(code, 6, 1) << 4
                | bits(code, 5, 1) << 6
                | bits(code, 3, 2) << 7
                | bits(code, 2, 1) << 5;
            new(add(SP, SP, sign(value, 10)))
        }
        (1, 3) => new(Effect::Set {
            register: full,
            value: (small << 12) as u32,
            kind: Constant::Partial,
        }),
        (1, 4) => match (bits(code, 10, 2), and(short_high, short_high, small)) {
            (2, Ok(effect)) => new(effect),
            _ => new(Effect::None).clobber(mask(short_high)),
        },
        (1, _) => {
            let offset = bits(code, 12, 1) << 8
                | bits(code, 10, 2) << 3
                | bits(code, 5, 2) << 6
                | bits(code, 3, 2) << 1
                | bits(code, 2, 1) << 5;
            let target = address.wrapping_add_signed(sign(offset, 9));
            new(Effect::None).flow(Flow::Branch(target))
        }
        (2, 0) => new(Effect::Shift {
            register: full,
            source: full,
            amount: second,
        }),
        (2, 2) => new(Effect::None).clobber(mask(full)),
        (2, 4) => match (code & 0x1000 != 0, full, second) {
            (false, 0, 0) => new(Effect::Unknown),
            (false, _, 0) => new(Effect::None).flow(jump(full, 0)),
            (false, _, _) => new(add(full, second, 0)),
            (true, 0, 0) => new(Effect::None).flow(Flow::Break),
            (true, _, 0) => new(Effect::None)
                .flow(Flow::CallRegister {
                    register: full,
                    offset: 0,
                })
                .clobber(CALL),
            (true, _, _) => new(Effect::AddRegister {
                register: full,
                left: full,
                right: second,
                shift: 0,
                subtract: false,
            }),
        },
        (2, 5) if zcmp => push_pop(code),
        _ => new(Effect::None),
    }
}

/// The Zcmp extension.
fn push_pop(code: u32) -> Instruction {
    let new = |effect| Instruction::new(2, effect);
    let list = bits(code, 4, 4);
    let base = match list {
        4..=7 => 16,
        8..=11 => 32,
        12..=14 => 48,
        _ => 64,
    };
    let size = base + (bits(code, 2, 2) * 16) as i32;
    // `ra`, then `s0` and `s1`, then `s2` to `s11`.
    let saved = match list {
        4 => 0x2,
        5 => 0x102,
        6 => 0x302,
        15 => 0x0ffc_0302,
        _ => 0x302 | ((1 << (list.max(6) - 6)) - 1) << 18,
    };
    match bits(code, 8, 5) {
        0b11000 | 0b11010 | 0b11100 | 0b11110 if list < 4 => new(Effect::Unknown),
        0b11000 => new(add(SP, SP, -size)),
        0b11010 => new(add(SP, SP, size)).clobber(saved),
        0b11100 | 0b11110 => new(add(SP, SP, size)).clobber(saved).flow(Flow::Return),
        0b01100..=0b01111 => match bits(code, 5, 2) {
            // `cm.mvsa01` writes two of `s0` to `s7`, `cm.mva01s` writes `a0` and `a1`.
            1 => new(Effect::None).clobber(0x00fc_0300),
            3 => new(Effect::None).clobber(0xc00),
            _ => new(Effect::Unknown),
        },
        // Table jumps. An index from 32 is a call.
        0b00000..=0b00011 if bits(code, 2, 8) < 32 => new(Effect::None).flow(Flow::JumpUnknown),
        0b00000..=0b00011 => new(Effect::None).flow(Flow::CallUnknown).clobber(CALL),
        _ => new(Effect::Unknown),
    }
}
