//! Prints what the decoders of `nanolint` return for each instruction.
//!
//! The argument is the architecture: `thumb`, `riscv`, `riscv-zcmp` or
//! `xtensa`. Each line of the standard input has an address and the bytes of
//! one instruction, both in hexadecimal. Each line of the output has the
//! length, the written registers in hexadecimal, the effect and the control
//! flow. `compare.py` reads this format.

use std::io::{self, BufRead, BufWriter, Write};

use nanolint::decode::{Architecture, Effect, Flow, Instruction};

type Failure = Box<dyn std::error::Error>;

fn main() -> Result<(), Failure> {
    let architecture = match std::env::args().nth(1).as_deref() {
        Some("thumb") => Architecture::Thumb,
        Some("riscv") => Architecture::RiscV { zcmp: false },
        Some("riscv-zcmp") => Architecture::RiscV { zcmp: true },
        Some("xtensa") => Architecture::Xtensa,
        _ => return Err("the argument is thumb, riscv, riscv-zcmp or xtensa".into()),
    };
    let mut output = BufWriter::new(io::stdout().lock());
    for line in io::stdin().lock().lines() {
        let line = line?;
        let (address, digits) = line.split_once(' ').ok_or("a line has two fields")?;
        let address = u32::from_str_radix(address, 16)?;
        let bytes = (0..digits.len() / 2)
            .map(|index| u8::from_str_radix(&digits[index * 2..index * 2 + 2], 16))
            .collect::<Result<Vec<u8>, _>>()?;
        match architecture.decode(&bytes, address) {
            Some(instruction) => print(&mut output, &instruction)?,
            None => writeln!(output, "short")?,
        }
    }
    output.flush()?;
    Ok(())
}

fn print(output: &mut impl Write, instruction: &Instruction) -> io::Result<()> {
    let optional = |register: Option<u8>| register.map_or(-1, i32::from);
    write!(output, "{} {:x} ", instruction.length, instruction.clobbers)?;
    match instruction.effect {
        Effect::None => write!(output, "none"),
        Effect::Unknown => write!(output, "unknown"),
        Effect::Set {
            register, value, ..
        } => write!(output, "set {register} {value}"),
        Effect::SetHigh { register, value } => write!(output, "high {register} {value}"),
        Effect::Literal {
            register,
            second,
            address,
        } => write!(output, "literal {register} {} {address}", optional(second)),
        Effect::Add {
            register,
            source,
            value,
        } => write!(output, "add {register} {source} {value}"),
        Effect::AddRegister {
            register,
            left,
            right,
            shift,
            subtract,
        } => {
            let subtract = u8::from(subtract);
            write!(output, "sum {register} {left} {right} {shift} {subtract}")
        }
        Effect::Shift {
            register,
            source,
            amount,
        } => write!(output, "shift {register} {source} {amount}"),
        Effect::Align {
            register,
            source,
            alignment,
        } => write!(output, "align {register} {source} {alignment}"),
        Effect::Access {
            base,
            offset,
            write,
        } => write!(output, "access {base} {offset} {}", u8::from(write)),
        Effect::Read { address } => write!(output, "read {address}"),
        Effect::Condition { count } => write!(output, "condition {count}"),
    }?;
    write!(output, " | ")?;
    match instruction.flow {
        Flow::Next => writeln!(output, "next"),
        Flow::Branch(target) => writeln!(output, "branch {target}"),
        Flow::Jump { target, link } => writeln!(output, "jump {target} {}", optional(link)),
        Flow::JumpRegister {
            register,
            offset,
            link,
        } => writeln!(
            output,
            "jump-register {register} {offset} {}",
            optional(link)
        ),
        Flow::JumpUnknown => writeln!(output, "jump-unknown"),
        Flow::Call(target) => writeln!(output, "call {target}"),
        Flow::CallRegister { register, offset } => {
            writeln!(output, "call-register {register} {offset}")
        }
        Flow::CallUnknown => writeln!(output, "call-unknown"),
        Flow::Return => writeln!(output, "return"),
        Flow::Stop => writeln!(output, "stop"),
        Flow::Break => writeln!(output, "break"),
    }
}
