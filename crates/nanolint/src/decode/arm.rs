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
        // `bxaut`. The address is in the first operand.
        0b1111101 if first & 0xfff0 == 0xfb50 && second & 0x0ff0 == 0x0f10 => {
            Instruction::new(4, Effect::None).flow(jump(register(first, 0, 4)))
        }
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
        let single = first & 0x80 == 0;
        // Only `ldrex` and `strex` have an offset.
        let offset = if single { bits(second, 0, 8) * 4 } else { 0 };
        let new = |registers| {
            new(Effect::Access {
                base: base_register,
                offset: offset as i32,
                write: !load,
            })
            .clobber(registers)
        };
        return match (single, load) {
            // `tbb` and `tbh`
            (false, true) if second & 0xffe0 == 0xf000 => {
                Instruction::new(4, Effect::None).flow(Flow::JumpUnknown)
            }
            // `ldrexd` writes two registers.
            (false, true) if bits(second, 4, 2) == 3 => new(mask(one) | mask(two)),
            (_, true) => new(mask(one)),
            (false, false) => new(mask(status)),
            // `tt` does not access memory.
            (true, false) if second & 0xf03f == 0xf000 => {
                Instruction::new(4, Effect::None).clobber(mask(two))
            }
            // `strex`
            (true, false) => new(mask(two)),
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
    if first & 0xfff0 == 0xea50 && (second & 0x8000 != 0 || matches!(right, SP | PC)) {
        return new(Effect::None).clobber(long_shift(first, second));
    }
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

/// Registers that the shifts of 64 bits and the conditional selections of
/// Armv8.1-M write. They use encodings of `orrs` that have no meaning before.
fn long_shift(first: u32, second: u32) -> u32 {
    let target = register(second, 8, 4);
    match register(second, 0, 4) {
        // `csel`, `csinc`, `csinv` and `csneg` can read zero as register 15.
        PC if second & 0x8000 != 0 => mask(target),
        _ if target & 1 == 0 => mask(target),
        SP | PC if target == PC => mask(register(first, 0, 4)),
        SP | PC => mask(register(first, 0, 4) & 14) | mask(target),
        _ => mask(target),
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
        22 if source == PC && second & 0x70c0 == 0 => {
            new(match 1u32.checked_shl(bits(second, 0, 5) + 1) {
                Some(alignment) => Effect::Align {
                    register: target,
                    source: target,
                    alignment,
                },
                None => set(target, 0, Constant::Plain),
            })
        }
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
        0xc000 if second & 1 != 0 => hardware_loop(first, second, address),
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
        // `pac` and `pacbti` write the code to `r12`.
        _ if first == 0xf3af && matches!(second, 0x801d | 0x800d) => new.clobber(1 << 12),
        // `mrs`
        _ if first & 0xffe0 == 0xf3e0 => new.clobber(mask(register(second, 8, 4))),
        // `msr` to `msp`, `psp` or `control` can replace the stack pointer.
        _ if first & 0xffe0 == 0xf380 && matches!(second & 0xff, 8 | 9 | 20) => {
            new.clobber(mask(SP))
        }
        _ => new,
    }
}

/// The loops of Armv8.1-M.
fn hardware_loop(first: u32, second: u32, address: u32) -> Instruction {
    let new = Instruction::new(4, Effect::None);
    let offset = (bits(second, 1, 10) << 2 | bits(second, 11, 1) << 1) as i32;
    let count = register(first, 0, 4);
    let kind = first & 0x70;
    if first & 0xff80 != 0xf000 || kind > 0x40 {
        // The `bf` instructions announce a branch. The processor can ignore
        // them, thus the code also has the branch.
        return new;
    }
    if second & 0x2000 != 0 {
        // `dls` and `dlstp`. With register 15 it is `lctp`, which writes nothing.
        let starts = second == 0xe001 && count != PC;
        return new.clobber(if starts { mask(LR) } else { 0 });
    }
    let (offset, written) = match (count, kind) {
        // The form of `le` without a counter
        (PC, 0x20) => (-offset, 0),
        // `le` and `letp`
        (PC, _) => (-offset, mask(LR)),
        // `wls` and `wlstp`
        _ => (offset, mask(LR)),
    };
    new.flow(Flow::Branch(relative(address, offset)))
        .clobber(written)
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
    let unit = bits(second, 8, 4);
    let load = first & 0x10 != 0;
    // The second group of encodings, which has other meanings for the units
    // from 8.
    let other = first & 0x1000 != 0;
    if first & 0x0f00 == 0x0f00 {
        // Operations on vectors only.
        return new(Effect::None);
    }
    if first & 0x0e00 == 0x0e00 {
        return new(Effect::None).clobber(match unit {
            14 | 15 => vector_result(first, second),
            8.. if other => 0,
            _ if load && second & 0x10 != 0 => mask(register(second, 12, 4)),
            _ => 0,
        });
    }
    match unit {
        14 | 15 => vector_transfer(first, second, address),
        8.. if other => new(Effect::None),
        _ if first & 0x0fe0 == 0x0c40 => {
            // Two core registers.
            let written = mask(register(second, 12, 4)) | mask(register(first, 0, 4));
            new(Effect::None).clobber(if load { written } else { 0 })
        }
        _ => coprocessor_transfer(first, second, address),
    }
}

/// Loads and stores of a coprocessor or of floating point registers.
fn coprocessor_transfer(first: u32, second: u32, address: u32) -> Instruction {
    let source = register(first, 0, 4);
    let floating = matches!(bits(second, 8, 4), 10 | 11);
    let index = first & 0x100 != 0;
    let positive = first & 0x80 != 0;
    let load = first & 0x10 != 0;
    // `vscclrm` has the form of a load of many registers from the program
    // counter. `vlldm` and `vlstm` have the form of an access after which the
    // base changes, but it does not.
    if floating && source == PC && !index {
        return Instruction::new(4, Effect::None);
    }
    let lazy = floating && !index && !positive;
    // A half word has its own scale.
    let scale = if bits(second, 8, 4) == 9 { 2 } else { 4 };
    let value = (bits(second, 0, 8) * scale) as i32;
    access(
        Transfer {
            base: source,
            offset: if positive { value } else { -value },
            index,
            write_back: first & 0x20 != 0 && !lazy,
            load,
        },
        0,
        |offset| read(address, if index { offset } else { 0 }),
    )
}

/// Reads memory at an offset from the program counter.
fn read(address: u32, offset: i32) -> Effect {
    Effect::Read {
        address: base(address).wrapping_add_signed(offset),
    }
}

/// Loads and stores of the vector extension and of the system registers for
/// floating point.
fn vector_transfer(first: u32, second: u32, address: u32) -> Instruction {
    let new = |effect| Instruction::new(4, effect);
    let source = register(first, 0, 4);
    let index = first & 0x100 != 0;
    let positive = first & 0x80 != 0;
    let write_back = first & 0x20 != 0;
    let load = first & 0x10 != 0;
    let other = first & 0x1000 != 0;
    let same_size = second & 0x1000 != 0;
    if !index && !write_back && !positive {
        // `vmov` between two core registers and two parts of a vector
        let written = mask(source) | mask(register(second, 0, 4));
        return new(Effect::None).clobber(if load { 0 } else { written });
    }
    if other && same_size {
        if index {
            // The addresses are in a vector.
            return new(Effect::None);
        }
        // `vld2`, `vld4`, `vst2` and `vst4`
        return new(Effect::Access {
            base: source,
            offset: 0,
            write: !load,
        })
        .clobber(if write_back { mask(source) } else { 0 });
    }
    if !index && !write_back {
        // The offsets are in a vector.
        return new(Effect::None);
    }
    let size = bits(second, 7, 2);
    let (source, scale) = if same_size {
        (source, size)
    } else if size == 3 && !other {
        // A system register
        (source, 2)
    } else {
        // The size in memory is smaller than the size in the vector.
        (source & 7, bits(first, 3, 1))
    };
    let value = (bits(second, 0, 7) << scale) as i32;
    access(
        Transfer {
            base: source,
            offset: if positive { value } else { -value },
            index,
            write_back,
            load,
        },
        0,
        |offset| read(address, offset),
    )
}

/// The core registers that an operation of the vector extension writes.
fn vector_result(first: u32, second: u32) -> u32 {
    let target = mask(register(second, 12, 4));
    if first & 0x0f80 == 0x0e80 && second & 0x0e50 == 0x0e00 {
        // Sums over a vector. The result has one or two registers.
        let low = register(second, 13, 3) * 2;
        let high = register(first, 4, 3) * 2 + 1;
        return match high {
            // `vabav`
            _ if second & 0x0f01 == 0x0f01 => target,
            PC => mask(low),
            // `vmaxv`, `vminv` and their variants
            13 => target,
            _ => mask(low) | mask(high),
        };
    }
    if first & 0xffc1 == 0xee01 && first & 0x30 != 0x30 && second & 0x0f70 == 0x0f60 {
        // `vidup`, `vddup`, `viwdup` and `vdwdup` change the first value.
        return mask(register(first, 0, 4) & 14);
    }
    if first & 0xffe0 == 0xeea0 && second & 0x1ff0 == 0x0fc0 {
        // `vshlc`
        return mask(register(second, 0, 4));
    }
    if first & 0x10 != 0 && second & 0x10 != 0 {
        // `mrc`. It cannot write the stack pointer, but the same bits are also
        // operations on vectors.
        return target & !mask(SP);
    }
    0
}

#[cfg(test)]
mod tests {
    use super::super::Architecture;
    use super::super::tests::compare;
    use super::*;

    #[test]
    fn stack() {
        compare(
            Architecture::Thumb,
            0x1002,
            &[
                (
                    "push {r4, r7, lr}",
                    &[0x90, 0xb5],
                    Instruction::new(2, add(SP, SP, -12)),
                ),
                (
                    "pop {r4, pc}",
                    &[0x10, 0xbd],
                    Instruction::new(2, add(SP, SP, 8))
                        .clobber(0x10)
                        .flow(Flow::Return),
                ),
                (
                    "sub sp, #16",
                    &[0x84, 0xb0],
                    Instruction::new(2, add(SP, SP, -16)),
                ),
                (
                    "add r7, sp, #8",
                    &[0x02, 0xaf],
                    Instruction::new(2, add(7, SP, 8)),
                ),
                (
                    "add sp, r3",
                    &[0x9d, 0x44],
                    Instruction::new(
                        2,
                        Effect::AddRegister {
                            register: SP,
                            left: SP,
                            right: 3,
                            shift: 0,
                            subtract: false,
                        },
                    ),
                ),
                (
                    "ldmia.w sp!, {r4, pc}",
                    &[0xbd, 0xe8, 0x10, 0x80],
                    Instruction::new(4, add(SP, SP, 8))
                        .clobber(0x10)
                        .flow(Flow::Return),
                ),
                (
                    "sub.w sp, sp, #4096",
                    &[0xad, 0xf5, 0x80, 0x5d],
                    Instruction::new(4, add(SP, SP, -4096)),
                ),
                (
                    "subw sp, sp, #1028",
                    &[0xad, 0xf2, 0x04, 0x4d],
                    Instruction::new(4, add(SP, SP, -1028)),
                ),
                (
                    "sub.w sp, sp, r4, lsl #3",
                    &[0xad, 0xeb, 0xc4, 0x0d],
                    Instruction::new(
                        4,
                        Effect::AddRegister {
                            register: SP,
                            left: SP,
                            right: 4,
                            shift: 3,
                            subtract: true,
                        },
                    ),
                ),
                (
                    "str.w r2, [sp, #-4]!",
                    &[0x4d, 0xf8, 0x04, 0x2d],
                    Instruction::new(4, add(SP, SP, -4)),
                ),
                (
                    "ldr.w pc, [sp], #4",
                    &[0x5d, 0xf8, 0x04, 0xfb],
                    Instruction::new(4, add(SP, SP, 4)).flow(Flow::Return),
                ),
                (
                    "vpush {d8-d9}",
                    &[0x2d, 0xed, 0x04, 0x8b],
                    Instruction::new(4, add(SP, SP, -16)),
                ),
                (
                    "vstr fpcxtns, [sp, #-4]!",
                    &[0x6d, 0xed, 0x81, 0xcf],
                    Instruction::new(4, add(SP, SP, -4)),
                ),
                (
                    "vldr fpcxtns, [sp], #4",
                    &[0xfd, 0xec, 0x81, 0xcf],
                    Instruction::new(4, add(SP, SP, 4)),
                ),
                (
                    "msr control, r1",
                    &[0x81, 0xf3, 0x14, 0x88],
                    Instruction::new(4, Effect::None).clobber(1 << 13),
                ),
                (
                    "msr basepri, r1",
                    &[0x81, 0xf3, 0x11, 0x88],
                    Instruction::new(4, Effect::None),
                ),
            ],
        );
    }

    #[test]
    fn values() {
        compare(
            Architecture::Thumb,
            0x1002,
            &[
                (
                    "mov r8, r0",
                    &[0x80, 0x46],
                    Instruction::new(2, add(8, 0, 0)),
                ),
                (
                    "mov r0, pc",
                    &[0x78, 0x46],
                    Instruction::new(2, set(0, 0x1006, Constant::Partial)),
                ),
                (
                    "ldr r1, [pc, #8]",
                    &[0x02, 0x49],
                    Instruction::new(
                        2,
                        Effect::Literal {
                            register: 1,
                            second: None,
                            address: 0x100c,
                        },
                    ),
                ),
                (
                    "ldrd r2, r3, [pc, #16]",
                    &[0xdf, 0xe9, 0x04, 0x23],
                    Instruction::new(
                        4,
                        Effect::Literal {
                            register: 2,
                            second: Some(3),
                            address: 0x1014,
                        },
                    ),
                ),
                (
                    "ldrb.w r2, [pc, #-16]",
                    &[0x1f, 0xf8, 0x10, 0x20],
                    Instruction::new(4, Effect::Read { address: 0xff4 }).clobber(0x4),
                ),
                (
                    "movw r2, #0x1234",
                    &[0x41, 0xf2, 0x34, 0x22],
                    Instruction::new(4, set(2, 0x1234, Constant::Plain)),
                ),
                (
                    "movt r2, #0x2000",
                    &[0xc2, 0xf2, 0x00, 0x02],
                    Instruction::new(
                        4,
                        Effect::SetHigh {
                            register: 2,
                            value: 0x2000,
                        },
                    ),
                ),
                (
                    "mvn.w r2, #0xff",
                    &[0x6f, 0xf0, 0xff, 0x02],
                    Instruction::new(4, set(2, 0xffff_ff00, Constant::Plain)),
                ),
                (
                    "bic.w r4, r3, #7",
                    &[0x23, 0xf0, 0x07, 0x04],
                    Instruction::new(
                        4,
                        Effect::Align {
                            register: 4,
                            source: 3,
                            alignment: 8,
                        },
                    ),
                ),
                (
                    "bfc r4, #0, #3",
                    &[0x6f, 0xf3, 0x02, 0x04],
                    Instruction::new(
                        4,
                        Effect::Align {
                            register: 4,
                            source: 4,
                            alignment: 8,
                        },
                    ),
                ),
                (
                    "bfc r4, #0, #32",
                    &[0x6f, 0xf3, 0x1f, 0x04],
                    Instruction::new(4, set(4, 0, Constant::Plain)),
                ),
                (
                    "umull r2, r3, r4, r5",
                    &[0xa4, 0xfb, 0x05, 0x23],
                    Instruction::new(4, Effect::None).clobber(0xc),
                ),
                (
                    "sxtb r1, r2",
                    &[0x51, 0xb2],
                    Instruction::new(2, Effect::None).clobber(0x2),
                ),
                (
                    "ite eq",
                    &[0x0c, 0xbf],
                    Instruction::new(2, Effect::Condition { count: 2 }),
                ),
                (
                    "pac r12, lr, sp",
                    &[0xaf, 0xf3, 0x1d, 0x80],
                    Instruction::new(4, Effect::None).clobber(1 << 12),
                ),
                (
                    "aut r12, lr, sp",
                    &[0xaf, 0xf3, 0x2d, 0x80],
                    Instruction::new(4, Effect::None),
                ),
                (
                    "csel r1, r2, r3, eq",
                    &[0x52, 0xea, 0x03, 0x81],
                    Instruction::new(4, Effect::None).clobber(0x2),
                ),
                (
                    "cset r1, eq",
                    &[0x5f, 0xea, 0x1f, 0x91],
                    Instruction::new(4, Effect::None).clobber(0x2),
                ),
                (
                    "lsll r2, r3, #5",
                    &[0x52, 0xea, 0x4f, 0x13],
                    Instruction::new(4, Effect::None).clobber(0xc),
                ),
                (
                    "uqrshl r2, r4",
                    &[0x52, 0xea, 0x0d, 0x4f],
                    Instruction::new(4, Effect::None).clobber(0x4),
                ),
                (
                    "clrm {r0, r1, r12}",
                    &[0x9f, 0xe8, 0x03, 0x10],
                    Instruction::new(4, Effect::None).clobber(0x1003),
                ),
            ],
        );
    }

    #[test]
    fn memory() {
        compare(
            Architecture::Thumb,
            0x1002,
            &[
                (
                    "ldmdb r3!, {r4, r5}",
                    &[0x33, 0xe9, 0x30, 0x00],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 3,
                            offset: -8,
                            write: false,
                        },
                    )
                    .clobber(0x38),
                ),
                (
                    "ldr.w r2, [r3], #4",
                    &[0x53, 0xf8, 0x04, 0x2b],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 3,
                            offset: 0,
                            write: false,
                        },
                    )
                    .clobber(0xc),
                ),
                (
                    "ldrex r2, [r3, #16]",
                    &[0x53, 0xe8, 0x04, 0x2f],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 3,
                            offset: 16,
                            write: false,
                        },
                    )
                    .clobber(0x4),
                ),
                (
                    "strex r1, r2, [r3, #16]",
                    &[0x43, 0xe8, 0x04, 0x21],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 3,
                            offset: 16,
                            write: true,
                        },
                    )
                    .clobber(0x2),
                ),
                (
                    "ldaex r2, [r4]",
                    &[0xd4, 0xe8, 0xef, 0x2f],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 4,
                            offset: 0,
                            write: false,
                        },
                    )
                    .clobber(0x4),
                ),
                (
                    "tt r1, r2",
                    &[0x42, 0xe8, 0x00, 0xf1],
                    Instruction::new(4, Effect::None).clobber(0x2),
                ),
                (
                    "vldmia r2!, {d0-d1}",
                    &[0xb2, 0xec, 0x04, 0x0b],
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
                    "vldr.16 s0, [r2, #16]",
                    &[0x92, 0xed, 0x08, 0x09],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 2,
                            offset: 16,
                            write: false,
                        },
                    ),
                ),
                (
                    "vlstm r3",
                    &[0x23, 0xec, 0x00, 0x0a],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 3,
                            offset: 0,
                            write: true,
                        },
                    ),
                ),
                (
                    "vldrb.u8 q0, [r2], #16",
                    &[0xb2, 0xec, 0x10, 0x1e],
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
                    "vldrb.s16 q0, [r2, #3]",
                    &[0x92, 0xed, 0x83, 0x0e],
                    Instruction::new(
                        4,
                        Effect::Access {
                            base: 2,
                            offset: 3,
                            write: false,
                        },
                    ),
                ),
                (
                    "vldrw.u32 q0, [r2, q1]",
                    &[0x92, 0xfc, 0x42, 0x0f],
                    Instruction::new(4, Effect::None),
                ),
                (
                    "vld20.8 {q0, q1}, [r2]!",
                    &[0xb2, 0xfc, 0x00, 0x1e],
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
            ],
        );
    }

    #[test]
    fn coprocessor_results() {
        compare(
            Architecture::Thumb,
            0x1002,
            &[
                (
                    "vmov r2, r3, d0",
                    &[0x53, 0xec, 0x10, 0x2b],
                    Instruction::new(4, Effect::None).clobber(0xc),
                ),
                (
                    "vmov d0, r2, r3",
                    &[0x43, 0xec, 0x10, 0x2b],
                    Instruction::new(4, Effect::None),
                ),
                (
                    "vmrs r2, fpscr",
                    &[0xf1, 0xee, 0x10, 0x2a],
                    Instruction::new(4, Effect::None).clobber(0x4),
                ),
                (
                    "vmov r2, r3, q0[2], q0[0]",
                    &[0x03, 0xec, 0x02, 0x0f],
                    Instruction::new(4, Effect::None).clobber(0xc),
                ),
                (
                    "vaddv.s32 r2, q0",
                    &[0xf9, 0xee, 0x00, 0x2f],
                    Instruction::new(4, Effect::None).clobber(0x4),
                ),
                (
                    "vmlaldav.s16 r2, r3, q0, q1",
                    &[0x90, 0xee, 0x02, 0x2e],
                    Instruction::new(4, Effect::None).clobber(0xc),
                ),
                (
                    "vmaxv.s8 r2, q0",
                    &[0xe2, 0xee, 0x00, 0x2f],
                    Instruction::new(4, Effect::None).clobber(0x4),
                ),
                (
                    "vabav.s8 r2, q0, q1",
                    &[0x80, 0xee, 0x03, 0x2f],
                    Instruction::new(4, Effect::None).clobber(0x4),
                ),
                (
                    "vidup.u8 q0, r2, #1",
                    &[0x03, 0xee, 0x6e, 0x0f],
                    Instruction::new(4, Effect::None).clobber(0x4),
                ),
                (
                    "vshlc q0, r2, #5",
                    &[0xa5, 0xee, 0xc2, 0x0f],
                    Instruction::new(4, Effect::None).clobber(0x4),
                ),
                (
                    "vadd.i32 q0, q1, q2",
                    &[0x22, 0xef, 0x44, 0x08],
                    Instruction::new(4, Effect::None),
                ),
            ],
        );
    }

    #[test]
    fn control_flow() {
        compare(
            Architecture::Thumb,
            0x1002,
            &[
                (
                    "bx lr",
                    &[0x70, 0x47],
                    Instruction::new(2, Effect::None).flow(Flow::Return),
                ),
                (
                    "bx r3",
                    &[0x18, 0x47],
                    Instruction::new(2, Effect::None).flow(Flow::JumpRegister {
                        register: 3,
                        offset: 0,
                        link: None,
                    }),
                ),
                (
                    "blx r3",
                    &[0x98, 0x47],
                    Instruction::new(2, Effect::None)
                        .clobber(CALL)
                        .flow(Flow::CallRegister {
                            register: 3,
                            offset: 0,
                        }),
                ),
                (
                    "beq.n .-4",
                    &[0xfc, 0xd0],
                    Instruction::new(2, Effect::None).flow(Flow::Branch(0xffe)),
                ),
                (
                    "cbz r1, .+8",
                    &[0x11, 0xb1],
                    Instruction::new(2, Effect::None).flow(Flow::Branch(0x100a)),
                ),
                (
                    "tbb [pc, r3]",
                    &[0xdf, 0xe8, 0x03, 0xf0],
                    Instruction::new(4, Effect::None).flow(Flow::JumpUnknown),
                ),
                (
                    "bl .-0x1000",
                    &[0xfe, 0xf7, 0xfe, 0xff],
                    Instruction::new(4, Effect::None)
                        .clobber(CALL)
                        .flow(Flow::Call(2)),
                ),
                (
                    "b.w .+0x1000",
                    &[0x00, 0xf0, 0xfe, 0xbf],
                    Instruction::new(4, Effect::None).flow(Flow::Jump {
                        target: 0x2002,
                        link: None,
                    }),
                ),
                (
                    "bxaut r12, lr, sp",
                    &[0x5e, 0xfb, 0x1d, 0xcf],
                    Instruction::new(4, Effect::None).flow(Flow::Return),
                ),
                (
                    "wls lr, r3, .+0x20",
                    &[0x43, 0xf0, 0x0f, 0xc0],
                    Instruction::new(4, Effect::None)
                        .clobber(1 << 14)
                        .flow(Flow::Branch(0x1022)),
                ),
                (
                    "le lr, .-0x20",
                    &[0x0f, 0xf0, 0x13, 0xc0],
                    Instruction::new(4, Effect::None)
                        .clobber(1 << 14)
                        .flow(Flow::Branch(0xfe2)),
                ),
                (
                    "le .-0x20",
                    &[0x2f, 0xf0, 0x13, 0xc0],
                    Instruction::new(4, Effect::None).flow(Flow::Branch(0xfe2)),
                ),
                (
                    "dls lr, r3",
                    &[0x43, 0xf0, 0x01, 0xe0],
                    Instruction::new(4, Effect::None).clobber(1 << 14),
                ),
            ],
        );
    }
}
