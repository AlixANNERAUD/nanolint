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
                position = self.function.address;
                self.follow_again(&targets)?;
            }
        }
        self.count_skipped(end)
    }

    /// Applies the state of the unknown jumps to the targets until nothing changes.
    fn follow_again(&mut self, targets: &[u32]) -> Result<(), Error> {
        while let Some((_, state)) = self.unknown_jump.clone() {
            for target in targets {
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
            Error::new("the image needs too much work: its symbols overlap".into())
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
