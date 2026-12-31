//! Arm Thumb, from Armv6-M to Armv8.1-M.

use super::{Constant, Effect, Flow, Instruction, alignment, bits, half, register, sign};

const SP: u8 = 13;
const LR: u8 = 14;
const PC: u8 = 15;

/// Registers that a function call can change: `r0` to `r3`, `r12` and `lr`.
const CALL: u32 = 0x500f;

fn mask(register: u8) -> u32 {
    // A write to the program counter is control flow, not a register value.
    if register == PC { 0 } else { 1 << register }
}

fn add(register: u8, source: u8, value: i32) -> Effect {
    Effect::Add {
        register,
        source,
        value,
    }
}

fn set(register: u8, value: u32, kind: Constant) -> Effect {
    Effect::Set {
        register,
        value,
        kind,
    }
}

/// Decodes one instruction.
pub fn decode(bytes: &[u8], address: u32) -> Option<Instruction> {
    let first = half(bytes, 0)?;
    if first >> 11 < 0b11101 {
        Some(narrow(first, address))
    } else {
        Some(wide(first, half(bytes, 2)?, address))
    }
}

/// The value of the program counter in address calculations.
fn base(address: u32) -> u32 {
    address.wrapping_add(4) & !3
}

fn relative(address: u32, offset: i32) -> u32 {
    address.wrapping_add(4).wrapping_add_signed(offset)
}

fn narrow(code: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(2, effect);
    let low = register(code, 0, 3);
    let middle = register(code, 3, 3);
    let high = register(code, 8, 3);
    let byte = bits(code, 0, 8);
    match code >> 11 {
        0b00000 => new(Effect::Shift {
            register: low,
            source: middle,
            amount: bits(code, 6, 5) as u8,
        }),
        0b00001 | 0b00010 => new(Effect::None).clobber(mask(low)),
        0b00011 => {
            let operand = bits(code, 6, 3);
            let subtract = code & 0x200 != 0;
            new(if code & 0x400 != 0 {
                let value = operand as i32;
                add(low, middle, if subtract { -value } else { value })
            } else {
                Effect::AddRegister {
                    register: low,
                    left: middle,
                    right: operand as u8,
                    shift: 0,
                    subtract,
                }
            })
        }
        0b00100 => new(set(high, byte, Constant::Plain)),
        0b00101 => new(Effect::None),
        0b00110 => new(add(high, high, byte as i32)),
        0b00111 => new(add(high, high, -(byte as i32))),
        0b01000 if code & 0x400 == 0 => {
            let compare = matches!(bits(code, 6, 4), 8 | 10 | 11);
            new(Effect::None).clobber(if compare { 0 } else { mask(low) })
        }
        0b01000 => special(code, address),
        0b01001 => new(Effect::Literal {
            register: high,
            second: None,
            address: base(address).wrapping_add(byte * 4),
        }),
        0b01010 | 0b01011 => {
            let load = bits(code, 9, 3) >= 3;
            new(Effect::None).clobber(if load { mask(low) } else { 0 })
        }
        group @ 0b01100..=0b10001 => {
            let scale = match group >> 1 {
                0b0110 => 4,
                0b0111 => 1,
                _ => 2,
            };
            let load = group & 1 != 0;
            new(Effect::Access {
                base: middle,
                offset: (bits(code, 6, 5) * scale) as i32,
                write: !load,
            })
            .clobber(if load { mask(low) } else { 0 })
        }
        0b10010 => new(Effect::None),
        0b10011 => new(Effect::None).clobber(mask(high)),
        0b10100 => new(set(
            high,
            base(address).wrapping_add(byte * 4),
            Constant::Address,
        )),
        0b10101 => new(add(high, SP, (byte * 4) as i32)),
        0b10110 | 0b10111 => miscellaneous(code, address),
        0b11000 | 0b11001 => {
            let load = code & 0x800 != 0;
            new(Effect::Access {
                base: high,
                offset: 0,
                write: !load,
            })
            .clobber(mask(high) | if load { byte } else { 0 })
        }
        0b11010 | 0b11011 => match bits(code, 8, 4) {
            14 => new(Effect::None).flow(Flow::Stop),
            15 => new(Effect::None).clobber(CALL),
            _ => new(Effect::None).flow(Flow::Branch(relative(address, sign(byte, 8) * 2))),
        },
        _ => new(Effect::None).flow(Flow::Jump {
            target: relative(address, sign(bits(code, 0, 11), 11) * 2),
            link: None,
        }),
    }
}

/// `add`, `cmp`, `mov`, `bx` and `blx` on all sixteen registers.
fn special(code: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(2, effect);
    let target = register(code, 0, 3) | (bits(code, 7, 1) as u8) << 3;
    let source = register(code, 3, 4);
    match bits(code, 8, 2) {
        0 if target == PC => new(Effect::None).flow(Flow::JumpUnknown),
        0 if source == PC => new(add(target, target, address.wrapping_add(4) as i32)),
        0 => new(Effect::AddRegister {
            register: target,
            left: target,
            right: source,
            shift: 0,
            subtract: false,
        }),
        1 => new(Effect::None),
        2 if target == PC => new(Effect::None).flow(jump(source)),
        2 if source == PC => new(set(target, address.wrapping_add(4), Constant::Partial)),
        2 => new(add(target, source, 0)),
        _ if code & 0x80 != 0 => new(Effect::None)
            .flow(Flow::CallRegister {
                register: source,
                offset: 0,
            })
            .clobber(CALL),
        _ => new(Effect::None).flow(jump(source)),
    }
}

fn jump(register: u8) -> Flow {
    match register {
        LR => Flow::Return,
        PC => Flow::JumpUnknown,
        _ => Flow::JumpRegister {
            register,
            offset: 0,
            link: None,
        },
    }
}

/// The encodings that start with `1011`.
fn miscellaneous(code: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(2, effect);
    let low = mask(register(code, 0, 3));
    let list = bits(code, 0, 8);
    let size = (bits(code, 0, 9).count_ones() * 4) as i32;
    match bits(code, 8, 4) {
        0 => {
            let value = (bits(code, 0, 7) * 4) as i32;
            new(add(SP, SP, if code & 0x80 != 0 { -value } else { value }))
        }
        1 | 3 | 9 | 11 => {
            let offset = bits(code, 9, 1) << 6 | bits(code, 3, 5) << 1;
            new(Effect::None).flow(Flow::Branch(relative(address, offset as i32)))
        }
        2 => new(Effect::None).clobber(low),
        4 | 5 => new(add(SP, SP, -size)),
        6 => new(Effect::None),
        10 if bits(code, 6, 2) == 2 => new(Effect::None),
        10 => new(Effect::None).clobber(low),
        12 => new(add(SP, SP, size)).clobber(list),
        13 => new(add(SP, SP, size)).clobber(list).flow(Flow::Return),
        14 => new(Effect::None).flow(Flow::Break),
        15 if code & 15 != 0 => new(Effect::Condition {
            count: 4 - (code & 15).trailing_zeros() as u8,
        }),
        15 => new(Effect::None),
        _ => new(Effect::Unknown),
    }
}

fn wide(first: u32, second: u32, address: u32) -> Instruction {
    if first & 0xec00 == 0xec00 {
        return coprocessor(first, second, address);
    }
    match first >> 9 {
        0b1110100 if first & 0x40 == 0 => multiple(first, second),
        0b1110100 => dual(first, second, address),
        0b1110101 => shifted(first, second),
        0b1111100 => single(first, second, address),
        0b1111101 => {
            let new = Instruction::new(4, Effect::None).clobber(mask(register(second, 8, 4)));
            if first & 0xff80 == 0xfb80 {
                new.clobber(mask(register(second, 12, 4)))
            } else {
                new
            }
        }
        _ if second & 0x8000 != 0 => branch(first, second, address),
        _ if first & 0x200 == 0 => modified(first, second),
        _ => plain(first, second, address),
    }
}

/// Load and store multiple.
fn multiple(first: u32, second: u32) -> Instruction {
    let new = |effect| Instruction::new(4, effect);
    let source = register(first, 0, 4);
    let load = first & 0x10 != 0;
    let write_back = first & 0x20 != 0;
    let size = (second.count_ones() * 4) as i32;
    let decrement = match bits(first, 7, 2) {
        1 => false,
        2 => true,
        _ => return new(Effect::Unknown),
    };
    let list = second & 0x7fff;
    if source == PC {
        // `clrm` clears the registers of the list.
        return new(Effect::None).clobber(list);
    }
    let change = match (write_back, decrement) {
        (false, _) => 0,
        (true, false) => size,
        (true, true) => -size,
    };
    let new = if source == SP {
        new(add(SP, SP, change))
    } else {
        new(Effect::Access {
            base: source,
            offset: if decrement { -size } else { 0 },
            write: !load,
        })
        .clobber(if write_back { mask(source) } else { 0 })
    };
    if !load {
        return new;
    }
    let new = new.clobber(list);
    match (second & 0x8000 != 0, source) {
        (false, _) => new,
        (true, SP) => new.flow(Flow::Return),
        (true, _) => new.flow(Flow::JumpUnknown),
    }
}

/// Load and store of two registers, exclusive access and table branches.
fn dual(first: u32, second: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(4, effect);
    if (first, second) == (0xe97f, 0xe97f) {
        // `sg`
        return new(Effect::None);
    }
    let base_register = register(first, 0, 4);
    let load = first & 0x10 != 0;
    let one = register(second, 12, 4);
    let two = register(second, 8, 4);
    let index = first & 0x100 != 0;
    let write_back = first & 0x20 != 0;
    if !index && !write_back {
        let status = register(second, 0, 4);
        return match (first & 0x80 != 0, load) {
            // `tbb` and `tbh`
            (true, true) if second & 0xffe0 == 0xf000 => new(Effect::None).flow(Flow::JumpUnknown),
            // `ldrexd` writes two registers.
            (true, true) if bits(second, 4, 2) == 3 => {
                new(Effect::None).clobber(mask(one) | mask(two))
            }
            (_, true) => new(Effect::None).clobber(mask(one)),
            (true, false) => new(Effect::None).clobber(mask(status)),
            // `strex` and `tt`
            (false, false) => new(Effect::None).clobber(mask(two)),
        };
    }
    let value = (bits(second, 0, 8) * 4) as i32;
    let value = if first & 0x80 != 0 { value } else { -value };
    access(
        Transfer {
            base: base_register,
            offset: value,
            index,
            write_back,
            load,
        },
        if load { mask(one) | mask(two) } else { 0 },
        |offset| Effect::Literal {
            register: one,
            second: Some(two),
            address: base(address).wrapping_add_signed(offset),
        },
    )
}

struct Transfer {
    base: u8,
    offset: i32,
    index: bool,
    write_back: bool,
    load: bool,
}

/// A load or a store with a constant offset.
fn access(transfer: Transfer, loaded: u32, literal: impl Fn(i32) -> Effect) -> Instruction {
    let new = |effect| Instruction::new(4, effect);
    let Transfer {
        base,
        offset,
        index,
        write_back,
        load,
    } = transfer;
    if base == PC {
        return if load {
            new(literal(offset))
        } else {
            new(Effect::Unknown)
        };
    }
    if base == SP {
        let change = if write_back { offset } else { 0 };
        return new(add(SP, SP, change)).clobber(loaded);
    }
    new(Effect::Access {
        base,
        offset: if index { offset } else { 0 },
        write: !load,
    })
    .clobber(loaded | if write_back { mask(base) } else { 0 })
}

/// Data processing with a shifted register.
fn shifted(first: u32, second: u32) -> Instruction {
    let new = |effect| Instruction::new(4, effect);
    let left = register(first, 0, 4);
    let target = register(second, 8, 4);
    let right = register(second, 0, 4);
    let amount = (bits(second, 12, 3) << 2 | bits(second, 6, 2)) as u8;
    let logical_left = bits(second, 4, 2) == 0;
    if target == PC {
        return new(Effect::None);
    }
    match bits(first, 5, 4) {
        2 if left == PC && logical_left && amount == 0 => new(add(target, right, 0)),
        2 if left == PC && logical_left => new(Effect::Shift {
            register: target,
            source: right,
            amount,
        }),
        operation @ (8 | 13) if logical_left && left != PC && right != PC => {
            new(Effect::AddRegister {
                register: target,
                left,
                right,
                shift: amount,
                subtract: operation == 13,
            })
        }
        _ => new(Effect::None).clobber(mask(target)),
    }
}

/// Expands the twelve bits of a modified immediate value.
fn expand(value: u32) -> u32 {
    let byte = value & 0xff;
    match value >> 8 {
        0 => byte,
        1 => byte << 16 | byte,
        2 => byte << 24 | byte << 8,
        3 => byte * 0x0101_0101,
        _ => (0x80 | value & 0x7f).rotate_right(value >> 7),
    }
}

fn immediate(first: u32, second: u32) -> u32 {
    bits(first, 10, 1) << 11 | bits(second, 12, 3) << 8 | bits(second, 0, 8)
}

/// Data processing with a modified immediate value.
fn modified(first: u32, second: u32) -> Instruction {
    let new = |effect| Instruction::new(4, effect);
    let source = register(first, 0, 4);
    let target = register(second, 8, 4);
    let value = expand(immediate(first, second));
    if target == PC {
        return new(Effect::None);
    }
    let align = |value| match alignment(value) {
        Some(alignment) => new(Effect::Align {
            register: target,
            source,
            alignment,
        }),
        None => new(Effect::None).clobber(mask(target)),
    };
    match bits(first, 5, 4) {
        0 => align(value),
        1 => align(!value),
        2 if source == PC => new(set(target, value, Constant::Plain)),
        3 if source == PC => new(set(target, !value, Constant::Plain)),
        8 if source != PC => new(add(target, source, value as i32)),
        13 if source != PC => new(add(target, source, (value as i32).wrapping_neg())),
        _ => new(Effect::None).clobber(mask(target)),
    }
}

/// Data processing with a plain immediate value.
fn plain(first: u32, second: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(4, effect);
    let source = register(first, 0, 4);
    let target = register(second, 8, 4);
    let value = immediate(first, second);
    let half = (u32::from(source) << 12 | value) as u16;
    match bits(first, 4, 5) {
        0 if source == PC => new(set(
            target,
            base(address).wrapping_add(value),
            Constant::Address,
        )),
        0 => new(add(target, source, value as i32)),
        4 => new(set(target, u32::from(half), Constant::Plain)),
        10 if source == PC => new(set(
            target,
            base(address).wrapping_sub(value),
            Constant::Address,
        )),
        10 => new(add(target, source, -(value as i32))),
        12 => new(Effect::SetHigh {
            register: target,
            value: half,
        }),
        22 if source == PC && second & 0x70c0 == 0 => new(Effect::Align {
            register: target,
            source: target,
            // `bits` gives at most 31, thus the shift is at most 32.
            alignment: 1u32.checked_shl(bits(second, 0, 5) + 1).unwrap_or(0),
        }),
        _ => new(Effect::None).clobber(mask(target)),
    }
}

/// Branches and system instructions.
fn branch(first: u32, second: u32, address: u32) -> Instruction {
    let new = Instruction::new(4, Effect::None);
    let sign_bit = bits(first, 10, 1);
    let one = bits(second, 13, 1);
    let two = bits(second, 11, 1);
    let far = {
        let high = sign_bit << 24 | (one ^ sign_bit ^ 1) << 23 | (two ^ sign_bit ^ 1) << 22;
        let offset = high | bits(first, 0, 10) << 12 | bits(second, 0, 11) << 1;
        relative(address, sign(offset, 25))
    };
    match second & 0xd000 {
        0xd000 => new.flow(Flow::Call(far)).clobber(CALL),
        0x9000 => new.flow(Flow::Jump {
            target: far,
            link: None,
        }),
        // Loops of Armv8.1-M. The loop end goes back to a state that the walk knows.
        0xc000 if second & 1 != 0 => new.clobber(mask(LR)),
        0xc000 => new.flow(Flow::Call(far & !3)).clobber(CALL),
        _ if bits(first, 6, 4) < 14 => {
            let offset = sign_bit << 20
                | two << 19
                | one << 18
                | bits(first, 0, 6) << 12
                | bits(second, 0, 11) << 1;
            new.flow(Flow::Branch(relative(address, sign(offset, 21))))
        }
        _ if first & 0xfff0 == 0xf7f0 && second & 0xf000 == 0xa000 => new.flow(Flow::Stop),
        _ if first == 0xf3de => new.flow(Flow::Return),
        // `mrs`
        _ if first & 0xffe0 == 0xf3e0 => new.clobber(mask(register(second, 8, 4))),
        // `msr` to `msp`, `psp` or `control` can replace the stack pointer.
        _ if first & 0xffe0 == 0xf380 && matches!(second & 0xff, 8 | 9 | 20) => {
            new.clobber(mask(SP))
        }
        _ => new,
    }
}

/// Load and store of one register.
fn single(first: u32, second: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(4, effect);
    let source = register(first, 0, 4);
    let target = register(second, 12, 4);
    let load = first & 0x10 != 0;
    let signed = first & 0x100 != 0;
    let word = bits(first, 5, 2) == 2;
    if bits(first, 5, 2) == 3 || (signed && !load) {
        return new(Effect::Unknown);
    }
    if load && target == PC && !word {
        // Memory hints.
        return new(Effect::None);
    }
    let positive = first & 0x80 != 0;
    let transfer = if source == PC {
        let value = bits(second, 0, 12) as i32;
        Transfer {
            base: source,
            offset: if positive { value } else { -value },
            index: true,
            write_back: false,
            load,
        }
    } else if positive {
        Transfer {
            base: source,
            offset: bits(second, 0, 12) as i32,
            index: true,
            write_back: false,
            load,
        }
    } else if second & 0x800 != 0 {
        let value = bits(second, 0, 8) as i32;
        Transfer {
            base: source,
            offset: if second & 0x200 != 0 { value } else { -value },
            index: second & 0x400 != 0,
            write_back: second & 0x100 != 0,
            load,
        }
    } else {
        let new = new(Effect::None).clobber(if load { mask(target) } else { 0 });
        return if load && target == PC {
            new.flow(Flow::JumpUnknown)
        } else {
            new
        };
    };
    let loaded = if load { mask(target) } else { 0 };
    let new = access(transfer, loaded, |offset| {
        let address = base(address).wrapping_add_signed(offset);
        if word {
            Effect::Literal {
                register: target,
                second: None,
                address,
            }
        } else {
            Effect::Read { address }
        }
    });
    let new = if source == PC && !word {
        new.clobber(loaded)
    } else {
        new
    };
    match (load && target == PC, source) {
        (false, _) => new,
        (true, SP) => new.flow(Flow::Return),
        (true, PC) => new.flow(jump_literal()),
        (true, _) => new.flow(Flow::JumpUnknown),
    }
}

/// The walk puts the loaded word in the slot of the program counter first.
fn jump_literal() -> Flow {
    Flow::JumpRegister {
        register: PC,
        offset: 0,
        link: None,
    }
}

/// Coprocessor, floating point and vector instructions.
fn coprocessor(first: u32, second: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(4, effect);
    let source = register(first, 0, 4);
    let target = register(second, 12, 4);
    let load = first & 0x10 != 0;
    let vector = bits(second, 8, 4) >= 14;
    if first & 0xffe0 == 0xec40 {
        // Two core registers.
        let written = if load { mask(target) | mask(source) } else { 0 };
        return new(Effect::None).clobber(written);
    }
    if first & 0xfe00 == 0xec00 {
        let index = first & 0x100 != 0;
        let write_back = first & 0x20 != 0;
        if vector && source == SP && write_back {
            return new(Effect::Unknown);
        }
        if source == PC && !(index && load) {
            // `vscclrm`
            return new(Effect::None);
        }
        let value = (bits(second, 0, 8) * 4) as i32;
        return access(
            Transfer {
                base: source,
                offset: if first & 0x80 != 0 { value } else { -value },
                index,
                write_back,
                load,
            },
            0,
            |offset| Effect::Read {
                address: base(address).wrapping_add_signed(offset),
            },
        );
    }
    let to_core = load && second & 0x10 != 0;
    new(Effect::None).clobber(if to_core || vector { mask(target) } else { 0 })
}
