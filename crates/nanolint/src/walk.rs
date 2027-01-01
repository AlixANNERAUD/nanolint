//! Follows the control flow of one function.
//!
//! The walk tracks the stack pointer as an offset from its value at the entry
//! of the function, and the constants in the other registers. Where two paths
//! meet, the walk keeps the deeper stack pointer. Thus the frame size can be
//! too large, but it is not too small.

use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crate::Error;
use crate::decode::{Architecture, Constant, Effect, Flow, Instruction, REGISTERS};
use crate::image::{Function, Image};

/// Most places in one function where paths can meet. Each one keeps a [`State`].
const PLACES: usize = 1 << 16;
/// Most instructions in the walks of one check: a constant, and a number for
/// each byte of the file. Overlapping symbols can make the work much larger
/// than the file. The images that were measured need at most three for each byte.
const WORK: u64 = 1 << 20;
const WORK_FOR_BYTE: u64 = 32;
/// Most calls between functions that the walk remembers.
const CALLS: usize = 1 << 24;
/// A function changes the state at one place a small number of times only,
/// except when the stack grows in a loop.
const VISITS: u32 = 64;
/// No real frame is so large. The limit keeps the arithmetic far from an overflow.
const DEEPEST: i32 = 1 << 30;

/// Why the frame of a function is not known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The function allocates a variable size, or loads the stack pointer
    /// with a value that the walk cannot follow.
    Dynamic(u32),
    /// The stack pointer changes in a loop.
    Loop(u32),
    /// The decoder does not know an instruction.
    Instruction(u32),
    /// The control flow leaves the code of the image.
    Outside(u32),
    /// A jump table, and no marks that separate data and code.
    Table(u32),
    /// Arm code that is not Thumb.
    Foreign,
    /// The section has no contents in the file.
    Empty,
    /// The function has too many branches.
    Large,
}

impl fmt::Display for Reason {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Dynamic(address) => {
                write!(
                    formatter,
                    "the stack pointer gets an unknown value at {address:#010x}"
                )
            }
            Self::Loop(address) => {
                write!(
                    formatter,
                    "the stack grows in a loop that contains {address:#010x}"
                )
            }
            Self::Instruction(address) => {
                write!(formatter, "unknown instruction at {address:#010x}")
            }
            Self::Outside(address) => {
                write!(formatter, "the code continues outside at {address:#010x}")
            }
            Self::Table(address) => write!(
                formatter,
                "jump table at {address:#010x} and no mapping symbols"
            ),
            Self::Foreign => write!(formatter, "Arm code that is not Thumb"),
            Self::Empty => write!(formatter, "the file has no code for this symbol"),
            Self::Large => write!(formatter, "too many branches"),
        }
    }
}

/// How code uses an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// The code calls it.
    Call,
    /// The code jumps to it.
    Jump,
    /// The code reads memory there.
    Read,
    /// The code writes memory there.
    Write,
    /// The code makes the address. The walk did not see what uses it.
    Address,
}

impl Kind {
    /// The name in the JSON report.
    pub fn name(self) -> &'static str {
        match self {
            Self::Call => "call",
            Self::Jump => "jump",
            Self::Read => "read",
            Self::Write => "write",
            Self::Address => "address",
        }
    }
}

/// A use of an address by an instruction.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Reference {
    /// Address of the instruction.
    pub at: u32,
    pub kind: Kind,
    pub target: u32,
}

/// What the walk learned about a function.
#[derive(Debug)]
pub struct Walk {
    /// Largest distance of the stack pointer from its value at the entry.
    pub frame: Result<u32, Reason>,
    /// References that the filter accepted.
    pub references: BTreeSet<Reference>,
    /// Calls and jumps to an address that the walk could not find.
    pub indirect: BTreeSet<u32>,
    /// Bytes that the walk could not read as instructions.
    pub skipped: u32,
    /// A path goes back to the caller, or the walk cannot exclude it.
    returns: bool,
    /// Targets of the direct calls and of the jumps to other functions.
    callees: BTreeSet<u32>,
    /// Addresses of the words that the code read from literal pools.
    pub literals: BTreeSet<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Value {
    Unknown,
    /// An offset from the stack pointer at the entry.
    Stack(i32),
    /// A number, and the instruction that made it if it can be an address.
    Constant(u32, Option<Origin>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Origin {
    at: u32,
    partial: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct State {
    registers: [Value; REGISTERS],
    /// Number of conditional instructions that follow.
    condition: u8,
}

impl State {
    /// Merges the state of another path. Returns true if this state changed.
    fn merge(&mut self, other: &Self, stack_pointer: usize) -> bool {
        let before = self.clone();
        for (index, (value, other)) in self.registers.iter_mut().zip(&other.registers).enumerate() {
            *value = match (*value, *other) {
                (left, right) if left == right => left,
                (Value::Stack(left), Value::Stack(right)) if index == stack_pointer => {
                    Value::Stack(left.min(right))
                }
                (Value::Constant(left, _), Value::Constant(right, _)) if left == right => {
                    Value::Constant(left, None)
                }
                _ => Value::Unknown,
            };
        }
        self.condition = self.condition.max(other.condition);
        *self != before
    }
}

/// Follows functions of one image.
pub struct Walker<'image, 'data> {
    image: &'image Image<'data>,
    /// Instructions that the current check can still read.
    work: u64,
    /// Functions that never return, such as a panic handler. The code after a
    /// call of such a function belongs to another path.
    endless: BTreeSet<u32>,
    /// Functions of the GCC library that jump into a table after their call.
    switches: BTreeSet<u32>,
}

impl<'image, 'data> Walker<'image, 'data> {
    /// Prepares the walks: finds the functions that never return.
    pub fn new(image: &'image Image<'data>) -> Result<Self, Error> {
        let mut walker = Self {
            image,
            work: 0,
            endless: BTreeSet::new(),
            switches: image
                .functions
                .iter()
                .filter(|function| function.symbol.starts_with("__gnu_thumb1_case_"))
                .map(|function| function.address)
                .collect(),
        };
        walker.start_check();
        let mut calls = 0;
        // A function that calls an endless function can be endless too.
        let mut callers: BTreeMap<u32, Vec<usize>> = BTreeMap::new();
        let mut queue = Vec::new();
        for (index, function) in image.functions.iter().enumerate() {
            let walk = walker.walk(function, &|_, _| false)?;
            calls += walk.callees.len();
            if calls > CALLS {
                return Err(Error::new("the image has too many calls".into()));
            }
            for callee in &walk.callees {
                callers.entry(*callee).or_default().push(index);
            }
            if !walk.returns {
                queue.push(function.address);
            }
        }
        while let Some(address) = queue.pop() {
            if !walker.endless.insert(address) {
                continue;
            }
            for index in callers.get(&address).into_iter().flatten() {
                let function = &image.functions[*index];
                if walker.endless.contains(&function.address) {
                    continue;
                }
                if !walker.walk(function, &|_, _| false)?.returns {
                    queue.push(function.address);
                }
            }
        }
        Ok(walker)
    }

    /// Gives the next check its own work limit. The number of checks comes from
    /// the configuration, which is trusted.
    pub fn start_check(&mut self) {
        self.work = WORK + WORK_FOR_BYTE * self.image.length as u64;
    }

    /// Follows one function. Keeps the references to the addresses that `filter` accepts.
    /// The filter receives the first and the last address of a range.
    pub fn walk(
        &mut self,
        function: &Function<'data>,
        filter: &dyn Fn(u32, u32) -> bool,
    ) -> Result<Walk, Error> {
        let mut walk = Walk {
            frame: Ok(0),
            references: BTreeSet::new(),
            indirect: BTreeSet::new(),
            skipped: 0,
            returns: false,
            callees: BTreeSet::new(),
            literals: BTreeSet::new(),
        };
        if function.foreign {
            walk.frame = Err(Reason::Foreign);
        } else if self
            .image
            .bytes(function.address)
            .is_none_or(<[u8]>::is_empty)
        {
            walk.frame = Err(Reason::Empty);
        } else {
            let mut path = Path {
                image: self.image,
                architecture: self.image.architecture,
                stack_pointer: self.image.architecture.stack_pointer(),
                function,
                filter,
                walk,
                deepest: 0,
                places: BTreeMap::new(),
                queue: Vec::new(),
                visited: BTreeMap::new(),
                made: BTreeMap::new(),
                used: BTreeSet::new(),
                unknown_jump: None,
                work: &mut self.work,
                endless: &self.endless,
                switches: &self.switches,
            };
            path.run()?;
            return Ok(path.finish());
        }
        walk.returns = true;
        walk.skipped = function.size;
        Ok(walk)
    }

    /// If the function at `address` only jumps to another function, as the
    /// veneers of the linkers do, returns the address of that function.
    pub fn veneer(&self, address: u32) -> Option<(&'image Function<'data>, u32)> {
        let function = self.image.function(address)?;
        // `__name_veneer` from GNU ld, `__Thumbv7ABSLongThunk_name` from LLD.
        let linker = function.symbol.strip_prefix("__").is_some_and(|name| {
            name.ends_with("_veneer") || name.contains("LongThunk_") || name.contains("ShortThunk_")
        });
        if function.address != address || !linker {
            return None;
        }
        let stack_pointer = self.image.architecture.stack_pointer();
        // The register that receives the address, if it is in a register.
        let mut registers = [None; REGISTERS];
        let mut literal = None;
        let mut position = address;
        for _ in 0..5 {
            let bytes = self.image.bytes(position)?;
            let instruction = self.image.architecture.decode(bytes, position)?;
            match instruction.effect {
                Effect::Set {
                    register, value, ..
                } => registers[usize::from(register)] = Some(value),
                Effect::SetHigh { register, value } => {
                    let low = registers[usize::from(register)]?;
                    registers[usize::from(register)] = Some(low & 0xffff | u32::from(value) << 16);
                }
                Effect::Literal {
                    register, address, ..
                } => {
                    literal = self.image.word(address);
                    registers[usize::from(register)] = literal;
                }
                Effect::AddRegister {
                    register,
                    left,
                    right: 15,
                    shift: 0,
                    subtract: false,
                } => {
                    let left = registers[usize::from(left)]?;
                    registers[usize::from(register)] =
                        Some(left.wrapping_add(position).wrapping_add(4));
                }
                Effect::Add {
                    register,
                    source,
                    value,
                } => {
                    // The stack pointer is not known, and Armv6-M veneers change it.
                    registers[usize::from(register)] =
                        registers[usize::from(source)].map(|base| base.wrapping_add_signed(value));
                }
                Effect::Access { base, .. } if usize::from(base) == stack_pointer => {}
                // A veneer uses no other memory.
                Effect::Access { .. } | Effect::Read { .. } => return None,
                _ => {}
            }
            match instruction.flow {
                Flow::Next => {}
                Flow::Jump { target, .. } => return Some((function, target)),
                Flow::JumpRegister {
                    register, offset, ..
                } => {
                    let target = registers[usize::from(register)]?.wrapping_add_signed(offset);
                    return Some((function, code_address(self.image.architecture, target)));
                }
                // Armv6-M has no jump with a long distance that keeps all the
                // registers. LLD writes the address to the stack and "returns" to it.
                Flow::Return if function.symbol.contains("Thunk_") => {
                    return Some((function, code_address(self.image.architecture, literal?)));
                }
                _ => return None,
            }
            position = position.checked_add(u32::from(instruction.length))?;
        }
        None
    }
}

/// Removes the bit that selects the Thumb instruction set.
fn code_address(architecture: Architecture, address: u32) -> u32 {
    match architecture {
        Architecture::Thumb | Architecture::RiscV { .. } => address & !1,
        Architecture::Xtensa => address,
    }
}

/// The walk of one function.
struct Path<'walk, 'data> {
    image: &'walk Image<'data>,
    architecture: Architecture,
    stack_pointer: usize,
    function: &'walk Function<'data>,
    filter: &'walk dyn Fn(u32, u32) -> bool,
    walk: Walk,
    deepest: i32,
    /// The state at each address where paths can meet, and the number of changes.
    places: BTreeMap<u32, (State, u32)>,
    queue: Vec<u32>,
    /// Instructions that the walk read, with their length.
    visited: BTreeMap<u32, u8>,
    /// Addresses that the code made, by instruction.
    made: BTreeMap<u32, u32>,
    /// Instructions in `made` whose address another reference explains.
    used: BTreeSet<u32>,
    /// The state at the jumps to unknown addresses.
    unknown_jump: Option<(u32, State)>,
    work: &'walk mut u64,
    endless: &'walk BTreeSet<u32>,
    switches: &'walk BTreeSet<u32>,
}

impl Path<'_, '_> {
    fn run(&mut self) -> Result<(), Error> {
        let mut registers = [Value::Unknown; REGISTERS];
        registers[self.stack_pointer] = Value::Stack(0);
        if let Architecture::RiscV { .. } = self.architecture {
            registers[0] = Value::Constant(0, None);
            if let Some(pointer) = self.image.global_pointer {
                let origin = Origin {
                    at: u32::MAX,
                    partial: true,
                };
                registers[3] = Value::Constant(pointer, Some(origin));
            }
        }
        let entry = State {
            registers,
            condition: 0,
        };
        self.reach(self.function.address, &entry);
        self.empty_queue()?;

        // What remains is the target of a jump table, padding, data, or code
        // that other functions jump to.
        let mut position = self.function.address;
        let end = self.function.address.saturating_add(self.function.size);
        // The addresses that can be the target of the unknown jump.
        let mut targets = Vec::new();
        let mut rounds = 0;
        while let Some(address) = self.unvisited(position, end)? {
            let Some((at, state)) = self.unknown_jump.clone() else {
                // No path of this function goes there. Only the references count.
                let before = self.walk.frame;
                let deepest = self.deepest;
                let returns = self.walk.returns;
                self.reach(address, &entry);
                self.empty_queue()?;
                self.walk.frame = before;
                self.deepest = deepest;
                self.walk.returns = returns;
                self.unknown_jump = None;
                position = address.saturating_add(self.architecture.step());
                continue;
            };
            if !self.image.marked && self.has_data_in_code() {
                self.fail(Reason::Table(at));
                break;
            }
            targets.push(address);
            self.reach(address, &state);
            self.empty_queue()?;
            position = address.saturating_add(self.architecture.step());
            // This code can have an unknown jump too, with a deeper stack. Its
            // targets can be before it.
            if self
                .unknown_jump
                .as_ref()
                .is_some_and(|jump| jump.1 != state)
            {
                self.follow_again(&targets, &mut rounds)?;
            }
        }
        self.count_skipped(end)
    }

    /// Applies the state of the unknown jumps to the targets until nothing changes.
    /// If it changes too many times in one function, the stack grows in a loop.
    fn follow_again(&mut self, targets: &[u32], rounds: &mut u32) -> Result<(), Error> {
        while let Some((at, state)) = self.unknown_jump.clone() {
            *rounds += 1;
            if *rounds > VISITS {
                self.fail(Reason::Loop(at));
                break;
            }
            for target in targets {
                self.spend()?;
                self.reach(*target, &state);
            }
            self.empty_queue()?;
            if self
                .unknown_jump
                .as_ref()
                .is_some_and(|jump| jump.1 == state)
            {
                break;
            }
        }
        Ok(())
    }

    /// Counts the code that the walk did not read.
    fn count_skipped(&mut self, end: u32) -> Result<(), Error> {
        let mut position = self.function.address;
        while let Some(address) = self.unvisited(position, end)? {
            let step = self.architecture.step().min(end - address);
            self.walk.skipped = self.walk.skipped.saturating_add(step);
            position = address.saturating_add(step);
        }
        Ok(())
    }

    /// The compiler puts tables between the instructions.
    fn has_data_in_code(&self) -> bool {
        self.architecture == Architecture::Thumb
    }

    /// The first address that can hold an instruction that the walk did not read.
    fn unvisited(&mut self, start: u32, end: u32) -> Result<Option<u32>, Error> {
        let mut address = start;
        while address < end {
            self.spend()?;
            if let Some((from, length)) = self.visited.range(..=address).next_back() {
                let after = from.saturating_add(u32::from(*length));
                if after > address {
                    address = after;
                    continue;
                }
            }
            let literal = self.walk.literals.range(..=address).next_back();
            if let Some(literal) = literal.filter(|literal| address - **literal < 4) {
                address = literal.saturating_add(4);
                continue;
            }
            if self.is_padding(address) {
                address = address.saturating_add(1);
                continue;
            }
            let Some(code) = self.image.end_of_data(address) else {
                return Ok(Some(address));
            };
            address = code;
        }
        Ok(None)
    }

    fn spend(&mut self) -> Result<(), Error> {
        *self.work = self.work.checked_sub(1).ok_or_else(|| {
            Error::new(
                "the code needs too much work: its symbols overlap, or it has too many branches"
                    .into(),
            )
        })?;
        Ok(())
    }

    /// The assembler for Xtensa puts some zeros before the target of a jump.
    /// An instruction that starts with a zero uses the return address as its
    /// operand, which no compiler does at such a place.
    fn is_padding(&self, address: u32) -> bool {
        self.architecture == Architecture::Xtensa
            && self
                .image
                .bytes(address)
                .is_some_and(|bytes| bytes.first() == Some(&0))
    }

    fn fail(&mut self, reason: Reason) {
        if self.walk.frame.is_ok() {
            self.walk.frame = Err(reason);
        }
    }

    /// A path arrives at an address.
    fn reach(&mut self, address: u32, state: &State) {
        if self.places.len() >= PLACES {
            self.fail(Reason::Large);
            return;
        }
        match self.places.entry(address) {
            Entry::Vacant(entry) => {
                entry.insert((state.clone(), 0));
                self.queue.push(address);
            }
            Entry::Occupied(mut entry) => {
                let (known, visits) = entry.get_mut();
                if known.merge(state, self.stack_pointer) {
                    *visits += 1;
                    if *visits > VISITS {
                        self.fail(Reason::Loop(address));
                    } else {
                        self.queue.push(address);
                    }
                }
            }
        }
    }

    fn empty_queue(&mut self) -> Result<(), Error> {
        while let Some(address) = self.queue.pop() {
            let Some((state, _)) = self.places.get(&address) else {
                continue;
            };
            let mut state = state.clone();
            let mut position = address;
            loop {
                self.spend()?;
                match self.step(position, &mut state) {
                    Some(next) if self.places.contains_key(&next) => {
                        self.reach(next, &state);
                        break;
                    }
                    Some(next) => position = next,
                    None => break,
                }
            }
        }
        Ok(())
    }

    /// True if the address is in the code of this function.
    fn inside(&self, address: u32) -> bool {
        address.wrapping_sub(self.function.address) < self.function.size
    }

    /// Executes one instruction. Returns the address of the next one if the path continues.
    fn step(&mut self, address: u32, state: &mut State) -> Option<u32> {
        if self.image.is_data(address) {
            // The code after a call that does not return.
            return None;
        }
        let decoded = self
            .image
            .bytes(address)
            .and_then(|bytes| self.architecture.decode(bytes, address));
        let Some(instruction) = decoded else {
            self.fail(Reason::Outside(address));
            return None;
        };
        if instruction.effect == Effect::Unknown {
            self.fail(Reason::Instruction(address));
        }
        self.visited.insert(address, instruction.length);
        let next = address.checked_add(u32::from(instruction.length))?;

        let conditional = state.condition > 0;
        let before = conditional.then(|| state.clone());
        state.condition = state.condition.saturating_sub(1);
        self.apply(address, &instruction, state);
        let mut continues = self.follow(address, next, &instruction, state);
        for (index, value) in state.registers.iter_mut().enumerate() {
            if instruction.clobbers & (1 << index) != 0 {
                *value = Value::Unknown;
            }
        }
        if let Some(mut before) = before {
            // The instruction had an effect or it did not.
            before.condition = state.condition;
            if continues {
                state.merge(&before, self.stack_pointer);
            } else {
                *state = before;
            }
            continues = true;
        }
        match state.registers[self.stack_pointer] {
            Value::Stack(offset) if offset > -DEEPEST => {
                self.deepest = self.deepest.min(offset);
            }
            _ => self.fail(Reason::Dynamic(address)),
        }
        if !continues {
            return None;
        }
        if !self.inside(next) && self.inside(address) {
            // The compiler ends a function with a call only if the call does
            // not return, but assembly code can continue in the next function.
            // The callers of this function must expect that it returns.
            let ends = matches!(
                instruction.flow,
                Flow::Call(_) | Flow::CallRegister { .. } | Flow::CallUnknown
            );
            self.walk.returns |= ends;
            // Without a size in the symbol table, the end is only a guess.
            if !(ends && self.function.sized || instruction.flow == Flow::Break) {
                self.fail(Reason::Outside(next));
            }
            return None;
        }
        Some(next)
    }

    fn apply(&mut self, address: u32, instruction: &Instruction, state: &mut State) {
        let registers = &mut state.registers;
        let get = |register: u8| registers[usize::from(register)];
        let (register, value) = match instruction.effect {
            Effect::None => return,
            Effect::Unknown => {
                for (index, value) in registers.iter_mut().enumerate() {
                    if index != self.stack_pointer {
                        *value = Value::Unknown;
                    }
                }
                return;
            }
            Effect::Condition { count } => {
                state.condition = count;
                return;
            }
            Effect::Set {
                register,
                value,
                kind,
            } => {
                let origin = match kind {
                    Constant::Plain => None,
                    Constant::Partial => Some(true),
                    Constant::Address => Some(false),
                };
                (register, self.make(address, value, origin))
            }
            Effect::SetHigh { register, value } => {
                let new = match get(register) {
                    Value::Constant(low, _) => {
                        let value = low & 0xffff | u32::from(value) << 16;
                        self.make(address, value, Some(false))
                    }
                    _ => Value::Unknown,
                };
                (register, new)
            }
            Effect::Literal {
                register,
                second,
                address: literal,
            } => {
                self.refer(address, Kind::Read, literal, None);
                if let Some(second) = second {
                    // Two addresses from one instruction. Keep the second one
                    // apart with the address of its half.
                    let value = self.literal(address.wrapping_add(1), literal.wrapping_add(4));
                    registers[usize::from(second)] = value;
                }
                (register, self.literal(address, literal))
            }
            Effect::Add {
                register,
                source,
                value,
            } => (register, self.sum(address, get(source), value)),
            Effect::AddRegister {
                register,
                left,
                right,
                shift,
                subtract,
            } => {
                let (left, right) = (get(left), get(right));
                let new = match (left, right) {
                    (Value::Unknown, _) => Value::Unknown,
                    (value, Value::Constant(amount, _)) => {
                        let amount = amount.wrapping_shl(u32::from(shift));
                        let amount = if subtract {
                            amount.wrapping_neg()
                        } else {
                            amount
                        };
                        self.consume(right);
                        self.sum(address, value, amount as i32)
                    }
                    (Value::Constant(amount, _), Value::Stack(_)) if !subtract && shift == 0 => {
                        self.consume(left);
                        self.sum(address, right, amount as i32)
                    }
                    _ => Value::Unknown,
                };
                (register, new)
            }
            Effect::Shift {
                register,
                source,
                amount,
            } => {
                let new = match get(source) {
                    value if amount == 0 => value,
                    Value::Constant(value, _) => {
                        Value::Constant(value.wrapping_shl(u32::from(amount)), None)
                    }
                    _ => Value::Unknown,
                };
                (register, new)
            }
            Effect::Align {
                register,
                source,
                alignment,
            } => {
                let new = match get(source) {
                    // The stack pointer is always a multiple of four. This is
                    // the lowest address that the alignment can give.
                    Value::Stack(offset) if alignment <= 1 << 16 => {
                        Value::Stack(offset.saturating_sub(alignment.saturating_sub(4) as i32))
                    }
                    Value::Constant(value, _) if alignment > 0 => {
                        Value::Constant(value & alignment.wrapping_neg(), None)
                    }
                    _ => Value::Unknown,
                };
                (register, new)
            }
            Effect::Access {
                base,
                offset,
                write,
            } => {
                let kind = if write { Kind::Write } else { Kind::Read };
                let base = get(base);
                if let Value::Constant(value, _) = base {
                    self.refer(address, kind, value.wrapping_add_signed(offset), Some(base));
                }
                return;
            }
            Effect::Read { address: target } => {
                self.refer(address, Kind::Read, target, None);
                return;
            }
        };
        registers[usize::from(register)] = value;
    }

    /// Makes a constant. `partial` is `None` if the constant is not an address.
    fn make(&mut self, at: u32, value: u32, partial: Option<bool>) -> Value {
        let origin = partial.map(|partial| Origin { at, partial });
        // The second part of an address changes the first one by at most this distance.
        let distance = if partial == Some(true) { 0x800 } else { 0 };
        let first = value.saturating_sub(distance);
        if origin.is_some() && (self.filter)(first, value.saturating_add(distance)) {
            self.made.insert(at, value);
        }
        Value::Constant(value, origin)
    }

    /// The word in a literal pool.
    fn literal(&mut self, at: u32, address: u32) -> Value {
        self.walk.literals.insert(address);
        match self.image.word(address) {
            Some(value) => self.make(at, value, Some(false)),
            None => Value::Unknown,
        }
    }

    fn sum(&mut self, at: u32, value: Value, amount: i32) -> Value {
        match value {
            Value::Unknown => Value::Unknown,
            Value::Stack(offset) => match offset.checked_add(amount) {
                Some(offset) => Value::Stack(offset),
                None => Value::Unknown,
            },
            Value::Constant(..) if amount == 0 => value,
            Value::Constant(number, origin) => {
                self.consume(value);
                self.make(
                    at,
                    number.wrapping_add_signed(amount),
                    origin.map(|_| false),
                )
            }
        }
    }

    /// The first part of an address is not a reference when a second part completes it.
    fn consume(&mut self, value: Value) {
        if let Value::Constant(_, Some(origin)) = value {
            if origin.partial {
                self.used.insert(origin.at);
            }
        }
    }

    /// Records a reference if the filter accepts the target.
    fn refer(&mut self, at: u32, kind: Kind, target: u32, source: Option<Value>) {
        if let Some(source) = source {
            self.consume(source);
        }
        if !(self.filter)(target, target) {
            return;
        }
        if let Some(Value::Constant(_, Some(origin))) = source {
            self.used.insert(origin.at);
        }
        self.walk.references.insert(Reference { at, kind, target });
    }

    /// Follows the control flow. Returns true if the path continues at the next instruction.
    fn follow(
        &mut self,
        address: u32,
        next: u32,
        instruction: &Instruction,
        state: &mut State,
    ) -> bool {
        match instruction.flow {
            Flow::Next | Flow::Break => true,
            Flow::Branch(target) => {
                self.jump(address, target, state, None, None);
                true
            }
            Flow::Jump { target, link } => {
                self.jump(address, target, state, link.map(|link| (link, next)), None);
                false
            }
            Flow::JumpRegister {
                register,
                offset,
                link,
            } => {
                let value = state.registers[usize::from(register)];
                match value {
                    Value::Constant(target, _) => {
                        let target =
                            code_address(self.architecture, target.wrapping_add_signed(offset));
                        let link = link.map(|link| (link, next));
                        self.jump(address, target, state, link, Some(value));
                    }
                    _ => self.jump_unknown(address, state),
                }
                false
            }
            Flow::JumpUnknown => {
                self.jump_unknown(address, state);
                false
            }
            Flow::Call(target) => {
                self.refer(address, Kind::Call, target, None);
                if self.switches.contains(&target) {
                    self.walk.callees.insert(target);
                    self.keep_jump(address, state);
                    return false;
                }
                self.call(target)
            }
            Flow::CallRegister { register, offset } => {
                let value = state.registers[usize::from(register)];
                match value {
                    Value::Constant(target, _) => {
                        let target =
                            code_address(self.architecture, target.wrapping_add_signed(offset));
                        self.refer(address, Kind::Call, target, Some(value));
                        self.call(target)
                    }
                    _ => {
                        self.walk.indirect.insert(address);
                        true
                    }
                }
            }
            Flow::CallUnknown => {
                self.walk.indirect.insert(address);
                true
            }
            Flow::Return => {
                self.walk.returns = true;
                false
            }
            Flow::Stop => false,
        }
    }

    /// Returns true if the called function can return.
    fn call(&mut self, target: u32) -> bool {
        self.walk.callees.insert(target);
        !self.endless.contains(&target)
    }

    fn jump(
        &mut self,
        address: u32,
        target: u32,
        state: &State,
        link: Option<(u8, u32)>,
        source: Option<Value>,
    ) {
        self.refer(address, Kind::Jump, target, source);
        // A jump that keeps a return address goes to a part of this function
        // that the compiler moved out, and a jump from there comes back.
        // In such a part, all jumps are part of the walk.
        if link.is_none() && self.inside(address) && !self.inside(target) {
            let returns = self.call(target);
            self.walk.returns |= returns;
            return;
        }
        let mut state = state.clone();
        if let Some((register, next)) = link {
            state.registers[usize::from(register)] = Value::Constant(next, None);
        }
        self.reach(target, &state);
    }

    fn jump_unknown(&mut self, address: u32, state: &State) {
        // With a frame on the stack, the target is in this function. Without
        // one, it can be another function.
        if state.registers[self.stack_pointer] == Value::Stack(0) {
            self.walk.indirect.insert(address);
        }
        self.walk.returns = true;
        self.keep_jump(address, state);
    }

    /// Keeps the state of a jump to an unknown place in this function.
    fn keep_jump(&mut self, address: u32, state: &State) {
        match &mut self.unknown_jump {
            Some((_, known)) => {
                known.merge(state, self.stack_pointer);
            }
            None => self.unknown_jump = Some((address, state.clone())),
        }
    }

    fn finish(mut self) -> Walk {
        for (at, target) in &self.made {
            // The filter was wider for the first part of an address.
            if !self.used.contains(at) && (self.filter)(*target, *target) {
                self.walk.references.insert(Reference {
                    at: *at,
                    kind: Kind::Address,
                    target: *target,
                });
            }
        }
        if self.walk.frame.is_ok() {
            self.walk.frame = Ok(self.deepest.unsigned_abs());
        } else {
            self.walk.returns = true;
        }
        self.walk
    }
}

#[cfg(test)]
mod tests {
    use crate::samples::{FUNCTION, LABEL, OBJECT, Section, Symbol, elf, loaded};
    use crate::{Configuration, Report, check};

    const CODE: u32 = 0x0800_0000;
    const DATA: u32 = 0x0800_1000;

    fn thumb(code: &[u16]) -> Vec<u8> {
        code.iter().flat_map(|half| half.to_le_bytes()).collect()
    }

    /// Checks an Arm image with code at `CODE` and 32 bytes at `DATA`.
    fn arm(code: &[u16], symbols: &[Symbol<'_>], rules: &str) -> Report {
        let sections = [
            loaded(".text", CODE, thumb(code), true),
            loaded(".rodata", DATA, vec![0; 32], false),
        ];
        image(40, &sections, symbols, rules)
    }

    fn image(
        machine: u16,
        sections: &[Section<'_>],
        symbols: &[Symbol<'_>],
        rules: &str,
    ) -> Report {
        let rules = Configuration::parse(rules).unwrap();
        check(&elf(machine, sections, symbols), &rules).unwrap()
    }

    /// A Thumb function at an offset.
    fn function(name: &str, offset: u32, size: u32) -> Symbol<'_> {
        (name, CODE + offset + 1, size, FUNCTION, 0)
    }

    /// The frame of a function, or why it has none.
    fn frame(report: &Report, name: &str) -> Result<u32, String> {
        let stack = report.stack.as_ref().unwrap();
        let frame = stack.frames.iter().find(|frame| frame.function == name);
        frame.map(|frame| frame.size).ok_or_else(|| {
            let mut functions = stack.not_measured.iter();
            let function = functions.find(|function| function.function == name);
            function.unwrap().cause.clone()
        })
    }

    const STACK: &str = "[stack]\nlimit = 1024";

    /// `_start` calls the function after it, and then needs 2000 bytes.
    const START: [u16; 8] = [
        0xb510, // push {r4, lr}
        0xf000, 0xf805, // bl 0x10
        0xf5ad, 0x6dfa, // sub.w sp, sp, #2000
        0xf50d, 0x6dfa, // add.w sp, sp, #2000
        0xbd10, // pop {r4, pc}
    ];

    #[test]
    fn a_function_can_continue_in_the_next_one() {
        // `enter` ends with a call that returns, and continues in `body`.
        let mut code = START.to_vec();
        code.extend([0xb510, 0xf000, 0xf801, 0xbd10, 0x4770]);
        let symbols = [
            function("_start", 0, 16),
            function("enter", 16, 6),
            function("body", 22, 2),
            function("helper", 24, 2),
        ];
        let report = arm(&code, &symbols, STACK);
        assert_eq!(frame(&report, "_start"), Ok(2008));
        assert_eq!(frame(&report, "enter"), Ok(8));
    }

    #[test]
    fn a_label_does_not_end_a_function_without_a_size() {
        // The label `retry` is in the middle of `outer`.
        let mut code = START.to_vec();
        code.extend([0xb510, 0xf000, 0xf805]); // push {r4, lr}; bl helper
        code.extend([0xf5ad, 0x6d7a, 0xf50d, 0x6d7a, 0xbd10, 0x4770]);
        let symbols = [
            function("_start", 0, 16),
            function("outer", 16, 0),
            ("retry", CODE + 22, 0, LABEL, 0),
            function("helper", 32, 2),
        ];
        let report = arm(&code, &symbols, STACK);
        assert_eq!(frame(&report, "_start"), Ok(2008));
        assert!(frame(&report, "outer").unwrap_err().contains("outside"));
        assert_eq!(frame(&report, "retry"), Ok(4000));
    }

    #[test]
    fn the_code_after_an_endless_function_is_not_on_the_path() {
        let mut code = START.to_vec();
        code.extend([0xf000, 0xf800, 0xe7fe]); // bl stop; stop: b stop
        let symbols = [
            function("_start", 0, 16),
            function("fail", 16, 4),
            function("stop", 20, 2),
        ];
        let report = arm(&code, &symbols, STACK);
        assert_eq!(frame(&report, "_start"), Ok(8));
    }

    #[test]
    fn the_blocks_of_a_switch_use_the_stack() {
        // The GCC library for Armv6-M jumps with the table after the call.
        let code = [
            0xb510, 0xf000, 0xf805, // push {r4, lr}; bl __gnu_thumb1_case_uqi
            0x0401, // table
            0xb0e4, 0xb064, 0xbd10, // sub sp, #400; add sp, #400; pop {r4, pc}
            0xbd10, 0x4770,
        ];
        let symbols = [
            function("_start", 0, 16),
            ("$t", CODE, 0, LABEL, 0),
            ("$d", CODE + 6, 0, LABEL, 0),
            ("$t", CODE + 8, 0, LABEL, 0),
            function("__gnu_thumb1_case_uqi", 16, 2),
        ];
        let report = arm(&code, &symbols, STACK);
        assert_eq!(frame(&report, "_start"), Ok(408));
    }

    #[test]
    fn an_unknown_jump_can_go_back() {
        let code = [
            0xb510, 0x469f, // push {r4, lr}; mov pc, r3
            0xb410, 0xbc10, 0xbd10, // push {r4}; pop {r4}; pop {r4, pc}
            0xb0e4, 0x469f, // sub sp, #400; mov pc, r3
        ];
        let symbols = [function("_start", 0, 14), ("$t", CODE, 0, LABEL, 0)];
        // The second jump can go to the code before it, and to itself with a
        // deeper stack each time. The frame of the first jump is too small.
        let report = arm(&code, &symbols, STACK);
        assert!(frame(&report, "_start").unwrap_err().contains("in a loop"));
    }

    #[test]
    fn code_that_no_path_reaches_does_not_change_the_frame() {
        let code = [
            0x4770, // bx lr
            0xb0e4, 0x469f, // sub sp, #400; mov pc, r3
            0xb410, 0xbc10, 0x4770, // push {r4}; pop {r4}; bx lr
        ];
        let symbols = [function("f", 0, 12), ("$t", CODE, 0, LABEL, 0)];
        assert_eq!(frame(&arm(&code, &symbols, STACK), "f"), Ok(0));
    }

    #[test]
    fn many_unknown_jumps_do_not_need_much_work() {
        let mut code = vec![0xb510, 0x469f]; // push {r4, lr}; mov pc, r3
        code.extend([0xb410, 0x469f].repeat(1000)); // push {r4}; mov pc, r3
        let size = 2 * code.len() as u32;
        let symbols = [function("f", 0, size), ("$t", CODE, 0, LABEL, 0)];
        let sections = [loaded(".text", CODE, thumb(&code), true)];
        let report = image(40, &sections, &symbols, STACK);
        assert!(frame(&report, "f").unwrap_err().contains("in a loop"));
    }

    #[test]
    fn each_reason_has_a_text() {
        let cases: [(&[u16], &str); 5] = [
            (&[0xebad, 0x0d00, 0x4770], "gets an unknown value"), // sub.w sp, sp, r0
            (&[0xb410, 0xe7fd], "grows in a loop"),               // push {r4}; b .-2
            (&[0xb510], "continues outside"),
            (&[0xe8df, 0xf000, 0x0101, 0x4770], "jump table"), // tbb [pc, r0]
            (&[], "no code for this symbol"),
        ];
        for (code, text) in cases {
            let size = 2 * code.len() as u32;
            let mut sections = vec![loaded(".text", CODE, thumb(code), true)];
            let mut symbols = vec![function("f", 0, size)];
            if code.is_empty() {
                // The file has no contents for this section.
                sections[0].kind = 8;
                sections[0].data = vec![0; 4];
                symbols = vec![function("f", 0, 4)];
            }
            let report = image(40, &sections, &symbols, STACK);
            let cause = frame(&report, "f").unwrap_err();
            assert!(cause.contains(text), "{cause}");
        }
        // An instruction that a RISC-V vendor can define; ret
        let code = vec![0x0b, 0, 0, 0, 0x82, 0x80];
        let sections = [loaded(".text", CODE, code, true)];
        let report = image(243, &sections, &[("f", CODE, 6, FUNCTION, 0)], STACK);
        let cause = frame(&report, "f").unwrap_err();
        assert!(cause.contains("unknown instruction"), "{cause}");
        // The symbol has no Thumb bit.
        let report = arm(&[0x4770; 2], &[("f", CODE, 4, FUNCTION, 0)], STACK);
        assert!(frame(&report, "f").unwrap_err().contains("not Thumb"));
    }

    #[test]
    fn code_without_a_symbol_is_in_the_report() {
        let report = arm(&[0x4770, 0xb0e4, 0x4770], &[function("f", 0, 2)], STACK);
        assert_eq!(report.stack.as_ref().unwrap().not_read, 4);
        assert!(report.text(false).contains("not checked: 4 bytes of code"));
        assert!(report.github().contains("::notice title="));
    }

    const FLASH: &str = "[[forbidden]]\nname = \"a\"\nfrom.sections = [\".text\"]\n\
                         to.ranges = [\"0x08001000..0x08002000\"]\n";

    #[test]
    fn a_name_does_not_make_a_veneer() {
        let code = [
            0xb510, 0xf000, 0xf801, 0xbd10, // caller: bl get
            0x4801, 0x6800, 0x4801, 0x4770, // ldr r0, =OTHER; ldr r0, [r0]; ldr r0, =TABLE
            0x1010, 0x0800, 0x1000, 0x0800,
        ];
        // Without the access to OTHER, only the name can show the difference.
        let jump = [
            0xb510, 0xf000, 0xf801, 0xbd10, // caller: bl get
            0x4b00, 0x4718, // ldr r3, =TABLE; bx r3
            0x1000, 0x0800,
        ];
        for (name, blamed) in [
            ("get_veneer_base", "get_veneer_base"),
            ("LongThunk_get", "LongThunk_get"),
            ("__get_veneer", "caller"),
            ("__Thumbv7ABSLongThunk_get", "caller"),
        ] {
            let symbols = [
                function("caller", 0, 8),
                function(name, 8, 8),
                ("TABLE", DATA, 16, OBJECT, 1),
            ];
            let report = arm(&jump, &symbols, FLASH);
            let references = &report.forbidden[0].references;
            assert_eq!(references.len(), 1, "{name}");
            assert_eq!(references[0].function, blamed);
        }

        for name in ["get_veneer_base", "__get_veneer", "__LongThunk_get"] {
            let symbols = [
                function("caller", 0, 8),
                function(name, 8, 16),
                ("TABLE", DATA, 16, OBJECT, 1),
                ("OTHER", DATA + 16, 4, OBJECT, 1),
            ];
            let report = arm(&code, &symbols, FLASH);
            let references = report.forbidden[0].references.iter();
            let found: Vec<_> = references
                .map(|reference| (reference.function.as_str(), reference.name.as_deref()))
                .collect();
            assert_eq!(found, [(name, Some("OTHER")), (name, Some("TABLE"))]);
        }
    }

    #[test]
    fn a_function_that_is_too_large_is_not_checked() {
        let mut code = vec![0xd0ff; super::PLACES + 10]; // beq to the next instruction
        code.push(0x4770);
        let symbols = [function("f", 0, 2 * code.len() as u32)];
        let sections = [loaded(".text", CODE, thumb(&code), true)];
        let report = image(40, &sections, &symbols, &format!("{STACK}\n{FLASH}"));
        assert!(frame(&report, "f").unwrap_err().contains("too many"));
        // The walk still reads the code in order.
        assert_eq!(report.forbidden[0].not_read, 0);

        // The last branch goes over an instruction, to code that is not read.
        code.pop();
        code.extend([0xf000, 0x8001, 0x4770, 0x4901, 0x680a, 0x4770]);
        let symbols = [function("f", 0, 2 * code.len() as u32)];
        let sections = [loaded(".text", CODE, thumb(&code), true)];
        let report = image(40, &sections, &symbols, FLASH);
        assert_eq!(report.forbidden[0].not_read, 6);
    }

    #[test]
    fn the_first_part_of_an_address_can_be_outside() {
        // lui a0, 0x42800; ret
        let code = vec![0x37, 0x05, 0x80, 0x42, 0x82, 0x80];
        let sections = [loaded(".text", CODE, code, true)];
        let symbols = [("f", CODE, 6, FUNCTION, 0)];
        let references = |end: &str| {
            let rules = FLASH.replace("0x08001000..0x08002000", &format!("0x42000000..{end}"));
            let report = image(243, &sections, &symbols, &rules);
            report.forbidden[0].references.len()
        };
        assert_eq!(references("0x42800000"), 0);
        assert_eq!(references("0x42800001"), 1);
    }

    #[test]
    fn an_exception_accepts_the_name_of_the_symbol() {
        let code = [0x4800, 0x4770, 0x1000, 0x0800]; // ldr r0, =TABLE; bx lr
        let symbol = "_ZN3app5TABLE17h0123456789abcdefE";
        let symbols = [function("f", 0, 8), (symbol, DATA, 16, OBJECT, 1)];
        for target in [symbol, "app::TABLE", "0x08001000", "app::*"] {
            let rules = format!(
                "{FLASH}[[forbidden.exception]]\nfunction = \"f\"\n\
                 target = \"{target}\"\nreason = \"test\""
            );
            assert!(arm(&code, &symbols, &rules).passed(), "{target}");
        }
        assert!(!arm(&code, &symbols, FLASH).passed());
    }

    #[test]
    fn an_exception_can_have_a_lower_limit() {
        let symbols = [function("f", 0, 4)];
        let rules = |limit: u32| {
            format!(
                "{STACK}\n[[stack.exception]]\nfunction = \"f\"\n\
                 limit = {limit}\nreason = \"test\""
            )
        };
        let code = [0xb510, 0xbd10]; // push {r4, lr}; pop {r4, pc}
        let report = arm(&code, &symbols, &rules(4));
        assert!(!report.passed() && report.unused.is_empty());
        let report = arm(&code, &symbols, &rules(8));
        assert!(report.passed() && report.unused.is_empty());
        // The first exception that matches applies, for each size.
        let all = format!(
            "{STACK}\n[[stack.exception]]\nfunction = \"*\"\nreason = \"test\"\n{}",
            rules(4).replace(STACK, "")
        );
        assert!(arm(&code, &symbols, &all).passed());
        // A higher limit is not necessary for this frame.
        assert_eq!(arm(&code, &symbols, &rules(2000)).unused.len(), 1);
    }

    #[test]
    fn each_rule_has_its_own_work_limit() {
        let code = [vec![0xbf00; 0x7ff], vec![0x4770]].concat();
        let symbols = [function("f", 0, 0x1000)];
        let rules = FLASH.repeat(700);
        let report = arm(&code, &symbols, &rules);
        assert_eq!(report.forbidden.len(), 700);
    }
}
