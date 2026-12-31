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
        // Vector loads and stores of consecutive elements.
        0x07 | 0x27 if bits(code, 26, 2) == 0 => new(Effect::Access {
            base: left,
            offset: 0,
            write: code & 0x20 != 0,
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
        // `sh1add`, `sh2add` and `sh3add`
        0x33 if matches!(function, 2 | 4 | 6) && bits(code, 25, 7) == 0x10 => {
            new(Effect::AddRegister {
                register: target,
                left: right,
                right: left,
                shift: (function / 2) as u8,
                subtract: false,
            })
        }
        0x33 => other,
        0x2f => {
            let operation = bits(code, 27, 5);
            // `amocas.d` writes a pair of registers.
            let pair = operation == 5 && function == 3 && target != 0;
            let second = if pair { mask(target | 1) } else { 0 };
            // `lr` only reads.
            new(Effect::Access {
                base: left,
                offset: 0,
                write: operation != 2,
            })
            .clobber(mask(target) | second)
        }
        // Only the comparisons, the conversions and the moves write a core register.
        0x53 if matches!(bits(code, 27, 5), 0x14 | 0x18 | 0x1c) => other,
        0x53 => new(Effect::None),
        0x57 if function == 7 || (function == 2 && bits(code, 26, 6) == 0x10) => other,
        // The second opcode has the vector instructions for cryptography.
        0x57 => new(Effect::None),
        0x77 if function == 2 => new(Effect::None),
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
        // `cm.popretz` also writes zero to `a0`.
        0b11100 => new(add(SP, SP, size))
            .clobber(saved | 0x400)
            .flow(Flow::Return),
        0b11110 => new(add(SP, SP, size)).clobber(saved).flow(Flow::Return),
        0b01100..=0b01111 => match bits(code, 5, 2) {
            // `cm.mvsa01` writes two of `s0` to `s7`, `cm.mva01s` writes `a0` and `a1`.
            1 => {
                let saved = |position| {
                    let number = register(code, position, 3);
                    mask(number + if number < 2 { 8 } else { 16 })
                };
                new(Effect::None).clobber(saved(7) | saved(2))
            }
            3 => new(Effect::None).clobber(0xc00),
            _ => new(Effect::Unknown),
        },
        // Table jumps. An index from 32 is a call.
        0b00000..=0b00011 if bits(code, 2, 8) < 32 => new(Effect::None).flow(Flow::JumpUnknown),
        0b00000..=0b00011 => new(Effect::None).flow(Flow::CallUnknown).clobber(CALL),
        _ => new(Effect::Unknown),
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
            Architecture::RiscV { zcmp: false },
            0x1002,
            &[
                (
                    "lui a5, 0x20000",
                    &[0xb7, 0x07, 0x00, 0x20],
                    Instruction::new(
                        4,
                        Effect::Set {
                            register: 15,
                            value: 0x2000_0000,
                            kind: Constant::Partial,
                        },
                    ),
                ),
                (
                    "c.lui a5, 0xfffe1",
                    &[0x85, 0x77],
                    Instruction::new(
                        2,
                        Effect::Set {
                            register: 15,
                            value: 0xfffe_1000,
                            kind: Constant::Partial,
                        },
                    ),
                ),
                (
                    "c.addi16sp sp, -160",
                    &[0x35, 0x71],
                    Instruction::new(2, add(SP, SP, -160)),
                ),
                (
                    "c.addi4spn a0, sp, 128",
                    &[0x08, 0x01],
                    Instruction::new(2, add(10, SP, 128)),
                ),
                (
                    "addi sp, sp, -2032",
                    &[0x13, 0x01, 0x01, 0x81],
                    Instruction::new(4, add(SP, SP, -2032)),
                ),
                (
                    "c.addi a0, -1",
                    &[0x7d, 0x15],
                    Instruction::new(2, add(10, 10, -1)),
                ),
                (
                    "c.li a0, -1",
                    &[0x7d, 0x55],
                    Instruction::new(2, add(10, 0, -1)),
                ),
                (
                    "andi sp, a0, -16",
                    &[0x13, 0x71, 0x05, 0xff],
                    Instruction::new(
                        4,
                        Effect::Align {
                            register: SP,
                            source: 10,
                            alignment: 16,
                        },
                    ),
                ),
                (
                    "c.andi a0, -8",
                    &[0x61, 0x99],
                    Instruction::new(
                        2,
                        Effect::Align {
                            register: 10,
                            source: 10,
                            alignment: 8,
                        },
                    ),
                ),
                (
                    "c.andi a0, 7",
                    &[0x1d, 0x89],
                    Instruction::new(2, Effect::None).clobber(1 << 10),
                ),
                (
                    "sh2add a0, a1, a2",
                    &[0x33, 0xc5, 0xc5, 0x20],
                    Instruction::new(
                        4,
                        Effect::AddRegister {
                            register: 10,
                            left: 12,
                            right: 11,
                            shift: 2,
                            subtract: false,
                        },
                    ),
                ),
                (
                    "slli a0, a1, 4",
                    &[0x13, 0x95, 0x45, 0x00],
                    Instruction::new(
                        4,
                        Effect::Shift {
                            register: 10,
                            source: 11,
                            amount: 4,
                        },
                    ),
                ),
                (
                    "sub sp, sp, t0",
                    &[0x33, 0x01, 0x51, 0x40],
                    Instruction::new(
                        4,
                        Effect::AddRegister {
                            register: SP,
                            left: SP,
                            right: 5,
                            shift: 0,
                            subtract: true,
                        },
                    ),
                ),
                (
                    "fmv.x.w a0, fa0",
                    &[0x53, 0x05, 0x05, 0xe0],
                    Instruction::new(4, Effect::None).clobber(1 << 10),
                ),
                (
                    "fadd.s fa0, fa1, fa2",
                    &[0x53, 0xf5, 0xc5, 0x00],
                    Instruction::new(4, Effect::None),
                ),
                (
                    "csrrs a0, mstatus, x0",
                    &[0x73, 0x25, 0x00, 0x30],
                    Instruction::new(4, Effect::None).clobber(1 << 10),
                ),
            ],
        );
    }

    #[test]
    fn memory() {
        compare(
            Architecture::RiscV { zcmp: false },
            0x1002,
            &[
                (
                    "lw a0, -4(s0)",
                    &[0x03, 0x25, 0xc4, 0xff],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 8,
                            offset: -4,
                            write: false,
                        },
                    )
                    .clobber(1 << 10),
                ),
                (
                    "sb a0, 5(s0)",
                    &[0xa3, 0x02, 0xa4, 0x00],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 8,
                            offset: 5,
                            write: true,
                        },
                    ),
                ),
                (
                    "c.lbu a0, 1(a1)",
                    &[0xc8, 0x81],
                    Instruction::new(
                        2,
                        Effect::Access {
                            base: 11,
                            offset: 1,
                            write: false,
                        },
                    )
                    .clobber(1 << 10),
                ),
                (
                    "c.lhu a0, 2(a1)",
                    &[0xa8, 0x85],
                    Instruction::new(
                        2,
                        Effect::Access {
                            base: 11,
                            offset: 2,
                            write: false,
                        },
                    )
                    .clobber(1 << 10),
                ),
                (
                    "c.sw a0, 64(a1)",
                    &[0xa8, 0xc1],
                    Instruction::new(
                        2,
                        Effect::Access {
                            base: 11,
                            offset: 64,
                            write: true,
                        },
                    ),
                ),
                (
                    "c.lwsp ra, 12(sp)",
                    &[0xb2, 0x40],
                    Instruction::new(2, Effect::None).clobber(1 << 1),
                ),
                (
                    "lr.w a0, (a1)",
                    &[0x2f, 0xa5, 0x05, 0x10],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 11,
                            offset: 0,
                            write: false,
                        },
                    )
                    .clobber(1 << 10),
                ),
                (
                    "amoadd.w a0, a2, (a1)",
                    &[0x2f, 0xa5, 0xc5, 0x00],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 11,
                            offset: 0,
                            write: true,
                        },
                    )
                    .clobber(1 << 10),
                ),
                (
                    "c.flw fa0, 4(a1)",
                    &[0xc8, 0x61],
                    Instruction::new(
                        2,
                        Effect::Access {
                            base: 11,
                            offset: 4,
                            write: false,
                        },
                    ),
                ),
            ],
        );
    }

    #[test]
    fn control_flow() {
        compare(
            Architecture::RiscV { zcmp: false },
            0x1002,
            &[
                (
                    "c.jr ra",
                    &[0x82, 0x80],
                    Instruction::new(2, Effect::None).flow(Flow::Return),
                ),
                (
                    "c.jr a5",
                    &[0x82, 0x87],
                    Instruction::new(2, Effect::None).flow(Flow::JumpRegister {
                        register: 15,
                        offset: 0,
                        link: None,
                    }),
                ),
                (
                    "c.jalr a5",
                    &[0x82, 0x97],
                    Instruction::new(2, Effect::None)
                        .clobber(CALL)
                        .flow(Flow::CallRegister {
                            register: 15,
                            offset: 0,
                        }),
                ),
                (
                    "jalr ra, -698(ra)",
                    &[0xe7, 0x80, 0x60, 0xd4],
                    Instruction::new(4, Effect::None)
                        .clobber(CALL)
                        .flow(Flow::CallRegister {
                            register: 1,
                            offset: -698,
                        }),
                ),
                (
                    "jalr x0, 0(t0)",
                    &[0x67, 0x80, 0x02, 0x00],
                    Instruction::new(4, Effect::None).flow(Flow::JumpRegister {
                        register: 5,
                        offset: 0,
                        link: None,
                    }),
                ),
                (
                    "mret",
                    &[0x73, 0x00, 0x20, 0x30],
                    Instruction::new(4, Effect::None).flow(Flow::Return),
                ),
                (
                    "c.ebreak",
                    &[0x02, 0x90],
                    Instruction::new(2, Effect::None).flow(Flow::Break),
                ),
                (
                    "ecall",
                    &[0x73, 0x00, 0x00, 0x00],
                    Instruction::new(4, Effect::None).clobber(CALL),
                ),
                (
                    "c.unimp",
                    &[0x00, 0x00],
                    Instruction::new(2, Effect::None).flow(Flow::Stop),
                ),
            ],
        );
    }

    #[test]
    fn push_and_pop() {
        compare(
            Architecture::RiscV { zcmp: true },
            0x1002,
            &[
                (
                    "cm.push {ra}, -16",
                    &[0x42, 0xb8],
                    Instruction::new(2, add(SP, SP, -16)),
                ),
                (
                    "cm.push {ra, s0-s11}, -112",
                    &[0xfe, 0xb8],
                    Instruction::new(2, add(SP, SP, -112)),
                ),
                (
                    "cm.pop {ra, s0-s2}, 32",
                    &[0x76, 0xba],
                    Instruction::new(2, add(SP, SP, 32)).clobber(0x4_0302),
                ),
                (
                    "cm.popret {ra, s0-s1}, 32",
                    &[0x66, 0xbe],
                    Instruction::new(2, add(SP, SP, 32))
                        .clobber(0x302)
                        .flow(Flow::Return),
                ),
                (
                    "cm.popretz {ra, s0}, 16",
                    &[0x52, 0xbc],
                    Instruction::new(2, add(SP, SP, 16))
                        .clobber(0x502)
                        .flow(Flow::Return),
                ),
                (
                    "cm.mvsa01 s0, s3",
                    &[0x2e, 0xac],
                    Instruction::new(2, Effect::None).clobber(1 << 8 | 1 << 19),
                ),
                (
                    "cm.mva01s s1, s2",
                    &[0xea, 0xac],
                    Instruction::new(2, Effect::None).clobber(0xc00),
                ),
                (
                    "cm.jt 3",
                    &[0x0e, 0xa0],
                    Instruction::new(2, Effect::None).flow(Flow::JumpUnknown),
                ),
                (
                    "cm.jalt 40",
                    &[0xa2, 0xa0],
                    Instruction::new(2, Effect::None)
                        .clobber(CALL)
                        .flow(Flow::CallUnknown),
                ),
            ],
        );
    }

    #[test]
    fn relative_addresses() {
        let cases: &[(u32, &str, &[u8], Instruction)] = &[
            (
                0x1002,
                "beq a0, a1, 0xf9e",
                &[0xe3, 0x0e, 0xb5, 0xf8],
                Instruction::new(4, Effect::None).flow(Flow::Branch(0xf9e)),
            ),
            (
                0x1006,
                "c.beqz a0, 0x106a",
                &[0x35, 0xc1],
                Instruction::new(2, Effect::None).flow(Flow::Branch(0x106a)),
            ),
            (
                0x1008,
                "c.j 0xf40",
                &[0x25, 0xbf],
                Instruction::new(2, Effect::None).flow(Flow::Jump {
                    target: 0xf40,
                    link: None,
                }),
            ),
            (
                0x100a,
                "c.jal 0x10d2",
                &[0xe1, 0x20],
                Instruction::new(2, Effect::None)
                    .clobber(CALL)
                    .flow(Flow::Call(0x10d2)),
            ),
            (
                0x100c,
                "jal ra, 0x80c",
                &[0xef, 0xf0, 0x1f, 0x80],
                Instruction::new(4, Effect::None)
                    .clobber(CALL)
                    .flow(Flow::Call(0x80c)),
            ),
            (
                0x1010,
                "jal t0, 0x1810",
                &[0xef, 0x02, 0x10, 0x00],
                Instruction::new(4, Effect::None).flow(Flow::Jump {
                    target: 0x1810,
                    link: Some(5),
                }),
            ),
            (
                0x1014,
                "jal x0, 0x1814",
                &[0x6f, 0x00, 0x10, 0x00],
                Instruction::new(4, Effect::None).flow(Flow::Jump {
                    target: 0x1814,
                    link: None,
                }),
            ),
            (
                0x1018,
                "auipc a0, 0xfffff",
                &[0x17, 0xf5, 0xff, 0xff],
                Instruction::new(
                    4,
                    Effect::Set {
                        register: 10,
                        value: 0x18,
                        kind: Constant::Partial,
                    },
                ),
            ),
        ];
        for (address, text, bytes, expected) in cases {
            compare(
                Architecture::RiscV { zcmp: false },
                *address,
                &[(*text, *bytes, *expected)],
            );
        }
    }
}
