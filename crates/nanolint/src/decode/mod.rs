//! Instruction decoders.
//!
//! A decoder does not give the text of an instruction. It gives what the walk
//! needs: the length, the registers that the instruction writes, a small set
//! of effects, and the control flow. An instruction that a decoder does not
//! know is [`Effect::Unknown`], never a guess.

pub mod arm;
pub mod riscv;
pub mod xtensa;

/// Number of registers in the largest register file.
pub const REGISTERS: usize = 32;

/// How a constant came into a register.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Constant {
    /// A number. It is an address only if an instruction uses it as one.
    Plain,
    /// The first part of an address. The next instruction completes it.
    Partial,
    /// A complete address.
    Address,
}

/// What an instruction does to registers and memory, as far as the walk needs it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect {
    /// Nothing that the walk follows.
    None,
    /// The decoder does not know this instruction.
    Unknown,
    /// `register = value`
    Set {
        register: u8,
        value: u32,
        kind: Constant,
    },
    /// Replaces the high half of `register`.
    SetHigh { register: u8, value: u16 },
    /// Loads one or two words from a literal pool.
    Literal {
        register: u8,
        second: Option<u8>,
        address: u32,
    },
    /// `register = source + value`
    Add {
        register: u8,
        source: u8,
        value: i32,
    },
    /// `register = left + (right << shift)`, or a subtraction.
    AddRegister {
        register: u8,
        left: u8,
        right: u8,
        shift: u8,
        subtract: bool,
    },
    /// `register = source << amount`
    Shift {
        register: u8,
        source: u8,
        amount: u8,
    },
    /// `register = source & -alignment`
    Align {
        register: u8,
        source: u8,
        alignment: u32,
    },
    /// Reads or writes memory at `base + offset`.
    Access { base: u8, offset: i32, write: bool },
    /// Reads memory at an address that the instruction holds.
    Read { address: u32 },
    /// The next `count` instructions execute only if a condition is true.
    Condition { count: u8 },
}

/// Where the control flow goes after an instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// To the next instruction.
    Next,
    /// To the target or to the next instruction.
    Branch(u32),
    /// To the target. `link` receives the address of the next instruction.
    Jump { target: u32, link: Option<u8> },
    /// To the address in a register plus an offset.
    JumpRegister {
        register: u8,
        offset: i32,
        link: Option<u8>,
    },
    /// To an address that the walk cannot know.
    JumpUnknown,
    /// To the target, then to the next instruction.
    Call(u32),
    /// To the address in a register plus an offset, then to the next instruction.
    CallRegister { register: u8, offset: i32 },
    /// To an address that the walk cannot know, then to the next instruction.
    CallUnknown,
    /// Back to the caller.
    Return,
    /// Nowhere: the instruction is a trap.
    Stop,
    /// To the next instruction, but only if a debugger continues. The
    /// compilers also use this instruction as a trap.
    Break,
}

/// One decoded instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instruction {
    /// Length in bytes. It is never zero.
    pub length: u8,
    /// Registers that receive a value that the walk does not follow, one bit each.
    pub clobbers: u32,
    pub effect: Effect,
    pub flow: Flow,
}

impl Instruction {
    fn new(length: u8, effect: Effect) -> Self {
        Self {
            length,
            clobbers: 0,
            effect,
            flow: Flow::Next,
        }
    }

    fn clobber(mut self, registers: u32) -> Self {
        self.clobbers |= registers;
        self
    }

    fn flow(mut self, flow: Flow) -> Self {
        self.flow = flow;
        self
    }
}

/// An instruction set with the options that change how it is decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Architecture {
    /// Arm Thumb, Armv6-M to Armv8.1-M.
    Thumb,
    /// RISC-V, 32 bits.
    RiscV {
        /// The Zcmp extension uses the encodings of `c.fsdsp`.
        zcmp: bool,
    },
    /// Xtensa, as in the ESP32, the ESP32-S2 and the ESP32-S3.
    Xtensa,
}

impl Architecture {
    /// The register that holds the stack pointer.
    pub fn stack_pointer(self) -> usize {
        match self {
            Self::Thumb => 13,
            Self::RiscV { .. } => 2,
            Self::Xtensa => 1,
        }
    }

    /// The smallest distance between two instructions.
    pub fn step(self) -> u32 {
        match self {
            Self::Thumb | Self::RiscV { .. } => 2,
            Self::Xtensa => 1,
        }
    }

    /// Decodes the instruction at the start of `bytes`, which is at `address`.
    ///
    /// Returns `None` if `bytes` ends before the instruction does.
    pub fn decode(self, bytes: &[u8], address: u32) -> Option<Instruction> {
        match self {
            Self::Thumb => arm::decode(bytes, address),
            Self::RiscV { zcmp } => riscv::decode(bytes, address, zcmp),
            Self::Xtensa => xtensa::decode(bytes, address),
        }
    }
}

/// Reads a little-endian half word.
fn half(bytes: &[u8], offset: usize) -> Option<u32> {
    let bytes = bytes.get(offset..offset + 2)?;
    Some(u32::from(bytes[0]) | u32::from(bytes[1]) << 8)
}

/// Extracts `count` bits from `position`.
fn bits(value: u32, position: u32, count: u32) -> u32 {
    (value >> position) & ((1 << count) - 1)
}

/// Extracts a register number. The mask keeps it below [`REGISTERS`].
fn register(value: u32, position: u32, count: u32) -> u8 {
    (bits(value, position, count) & 31) as u8
}

/// Extends the sign of a value that has `count` bits.
fn sign(value: u32, count: u32) -> i32 {
    let shift = 32 - count;
    ((value << shift) as i32) >> shift
}

/// If `value` clears the low bits only, returns the alignment that it gives.
fn alignment(value: u32) -> Option<u32> {
    let alignment = value.wrapping_neg();
    alignment.is_power_of_two().then_some(alignment)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Decodes each instruction and compares it. The text is the assembly
    /// that gives the bytes.
    pub fn compare(architecture: Architecture, address: u32, cases: &[(&str, &[u8], Instruction)]) {
        let mut failures = Vec::new();
        for (text, bytes, expected) in cases {
            let decoded = architecture.decode(bytes, address);
            if decoded != Some(*expected) {
                failures.push(format!("{text}: {decoded:?} instead of {expected:?}"));
            }
            // An instruction that the end of the code cuts is not decoded.
            let cut = architecture.decode(&bytes[..bytes.len() - 1], address);
            if cut.is_some() {
                failures.push(format!("{text}: {cut:?} without the last byte"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[test]
    fn an_empty_input_has_no_instruction() {
        for architecture in [
            Architecture::Thumb,
            Architecture::RiscV { zcmp: true },
            Architecture::Xtensa,
        ] {
            assert_eq!(architecture.decode(&[], 0), None);
        }
    }
}
