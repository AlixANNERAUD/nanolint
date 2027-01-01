//! The parts of an ELF file that the checks need.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, BinaryHeap};
use std::fmt::Write;

use object::elf;
use object::read::elf::{ElfFile32, FileHeader};
use object::{
    LittleEndian, Object, ObjectSection, ObjectSymbol, SectionFlags, SymbolKind, SymbolSection,
};

use crate::Error;
use crate::decode::Architecture;

/// Longest name in the report. A longer name ends with an ellipsis.
const NAME: usize = 512;
/// Limits for a file that is made to use all the memory.
const SECTIONS: usize = 4096;
const SYMBOLS: usize = 1 << 21;
/// Bytes of all the names. Many symbols can use one long text of the file.
const NAMES: usize = 1 << 28;

/// A section that is in the memory of the device.
#[derive(Debug)]
pub struct Section<'data> {
    pub name: String,
    pub address: u32,
    pub size: u32,
    /// The section holds instructions, as its flags say.
    pub executable: bool,
    /// Empty for a section that the file does not hold, such as `.bss`.
    pub data: &'data [u8],
}

impl Section<'_> {
    pub fn contains(&self, address: u32) -> bool {
        address.wrapping_sub(self.address) < self.size
    }
}

/// A part of a section that holds instructions, with the name of a symbol.
#[derive(Debug)]
pub struct Function<'data> {
    pub name: String,
    /// The name in the symbol table.
    pub symbol: &'data str,
    pub address: u32,
    pub size: u32,
    pub section: usize,
    /// The symbol table says that this is a function. If not, it is a label
    /// in code that no function symbol covers.
    pub typed: bool,
    /// The symbol table gives the size. If not, the next symbol ends the function.
    pub sized: bool,
    /// Arm code that is not Thumb.
    pub foreign: bool,
}

/// Contents of the file.
#[derive(Debug)]
pub struct Image<'data> {
    /// Size of the file.
    pub length: usize,
    pub architecture: Architecture,
    /// In order of address.
    pub sections: Vec<Section<'data>>,
    /// Start of each address range, and the section that it belongs to.
    places: Vec<(u32, Option<usize>)>,
    /// In order of address, without two functions at one address.
    pub functions: Vec<Function<'data>>,
    /// Data symbols by address, to name the target of a reference.
    objects: BTreeMap<u32, (u32, &'data str)>,
    /// Readable names of the data symbols that a report used. Many references
    /// can name one long symbol.
    names: RefCell<BTreeMap<u32, String>>,
    /// The file marks code and data with symbols such as `$d`.
    pub marked: bool,
    /// Address of each change between code and data. `true` is data.
    marks: BTreeMap<u32, bool>,
    /// The RISC-V global pointer.
    pub global_pointer: Option<u32>,
    /// Function name and frame size from the section `.stack_sizes`.
    pub stack_sizes: BTreeMap<u32, u32>,
    pub file: ElfFile32<'data, LittleEndian>,
}

/// Divides the address space between the sections, which are in order of address.
///
/// Sections can overlap: linker scripts use sections without contents to
/// reserve memory. A section with contents is then the right one, and after
/// that the one that starts last.
fn places_of(sections: &[Section<'_>]) -> Vec<(u32, Option<usize>)> {
    // The address after a section can be the end of the address space.
    let end = |section: &Section<'_>| u64::from(section.address) + u64::from(section.size);
    let mut edges: Vec<u64> = sections
        .iter()
        .flat_map(|section| [u64::from(section.address), end(section)])
        .collect();
    edges.sort_unstable();
    edges.dedup();

    let mut places = Vec::new();
    let mut active = BinaryHeap::new();
    let mut next = 0;
    for edge in edges {
        while let Some(section) = sections.get(next) {
            if u64::from(section.address) > edge {
                break;
            }
            active.push((!section.data.is_empty(), next));
            next += 1;
        }
        while let Some((_, position)) = active.peek() {
            if end(&sections[*position]) > edge {
                break;
            }
            active.pop();
        }
        if let Ok(start) = u32::try_from(edge) {
            places.push((start, active.peek().map(|(_, position)| *position)));
        }
    }
    places
}

/// Characters that could change the format of the report, that have no shape, or
/// that change the direction of the text. They can make a name look like another
/// name.
pub fn is_unsafe(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{ad}' | '\u{61c}' | '\u{180e}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}' | '\u{feff}' | '\u{fff9}'..='\u{fffb}'
        )
}

/// Makes a readable name from a symbol.
pub fn demangle(symbol: &str) -> String {
    /// Stops the formatter at the limit. A short symbol can have a very long name.
    struct Limited(String);

    impl Write for Limited {
        fn write_str(&mut self, text: &str) -> std::fmt::Result {
            for character in text.chars() {
                if self.0.len() >= NAME {
                    return Err(std::fmt::Error);
                }
                if is_unsafe(character) {
                    self.0.push('\u{fffd}');
                } else {
                    self.0.push(character);
                }
            }
            Ok(())
        }
    }

    let mut name = Limited(String::new());
    let complete = write!(name, "{:#}", rustc_demangle::demangle(symbol)).is_ok();
    if !complete {
        name.0.push_str("...");
    }
    name.0
}

impl<'data> Image<'data> {
    /// Reads an ELF file.
    pub fn parse(bytes: &'data [u8]) -> Result<Self, Error> {
        let file = ElfFile32::<LittleEndian>::parse(bytes).map_err(|error| {
            Error::new(format!(
                "the image is not a 32-bit little-endian ELF file: {error}"
            ))
        })?;
        let machine = file.elf_header().e_machine(LittleEndian);
        let mut architecture = match machine {
            elf::EM_ARM => Architecture::Thumb,
            elf::EM_RISCV => Architecture::RiscV { zcmp: false },
            elf::EM_XTENSA => Architecture::Xtensa,
            _ => {
                return Err(Error::new(format!(
                    "the machine type {machine:?} is not supported"
                )));
            }
        };
        if file.elf_header().e_type(LittleEndian) != elf::ET_EXEC
            && file.elf_header().e_type(LittleEndian) != elf::ET_DYN
        {
            return Err(Error::new("the image is not linked".into()));
        }

        let mut sections = Vec::new();
        // Position in `sections` for each section number of the file.
        let mut positions = BTreeMap::new();
        for section in file.sections() {
            if sections.len() >= SECTIONS {
                return Err(Error::new("the image has too many sections".into()));
            }
            let SectionFlags::Elf { sh_flags, .. } = section.flags() else {
                continue;
            };
            let has = |flag: elf::SectionFlags| sh_flags.0 & flag.0 != 0;
            let name = section.name().unwrap_or("");
            if name == ".riscv.attributes" {
                let attributes = section.data().unwrap_or(&[]);
                if attributes.windows(4).any(|text| text == b"zcmp") {
                    architecture = Architecture::RiscV { zcmp: true };
                }
            }
            if !has(elf::SHF_ALLOC) || section.size() == 0 {
                continue;
            }
            let (Ok(address), Ok(size)) = (
                u32::try_from(section.address()),
                u32::try_from(section.size()),
            ) else {
                continue;
            };
            if address.checked_add(size - 1).is_none() {
                return Err(Error::new(format!(
                    "the section {} goes past the end of the address space",
                    demangle(name)
                )));
            }
            positions.insert(section.index().0, sections.len());
            sections.push(Section {
                name: demangle(name),
                address,
                size,
                executable: has(elf::SHF_EXECINSTR),
                data: section
                    .data()
                    .map_err(|error| Error::new(format!("cannot read {name:?}: {error}")))?,
            });
        }

        let loaded: usize = sections.iter().map(|section| section.data.len()).sum();
        if loaded > bytes.len() {
            return Err(Error::new("the sections of the image overlap".into()));
        }

        let mut image = Self {
            length: bytes.len(),
            architecture,
            sections,
            places: Vec::new(),
            functions: Vec::new(),
            objects: BTreeMap::new(),
            names: RefCell::new(BTreeMap::new()),
            marked: false,
            marks: BTreeMap::new(),
            global_pointer: None,
            stack_sizes: BTreeMap::new(),
            file,
        };
        image.read_symbols(&positions)?;
        image.sort_sections();
        image.read_stack_sizes();
        Ok(image)
    }

    fn sort_sections(&mut self) {
        let mut order: Vec<usize> = (0..self.sections.len()).collect();
        order.sort_by_key(|position| self.sections[*position].address);
        let mut places = vec![0; order.len()];
        for (place, position) in order.iter().enumerate() {
            places[*position] = place;
        }
        for function in &mut self.functions {
            function.section = places[function.section];
        }
        self.sections.sort_by_key(|section| section.address);
        self.places = places_of(&self.sections);
    }

    fn read_symbols(&mut self, positions: &BTreeMap<usize, usize>) -> Result<(), Error> {
        let thumb = self.architecture == Architecture::Thumb;
        // The values have the size, the section, the name and the kind.
        let mut functions: BTreeMap<u32, (u32, usize, &'data str, bool)> = BTreeMap::new();
        let mut labels: BTreeMap<u32, (usize, &'data str)> = BTreeMap::new();
        let mut boundaries: BTreeSet<u32> = BTreeSet::new();
        let mut count = 0;
        let mut names = 0;
        for symbol in self.file.symbols() {
            count += 1;
            if count > SYMBOLS {
                return Err(Error::new("the image has too many symbols".into()));
            }
            let (Ok(name), Ok(value)) = (symbol.name(), u32::try_from(symbol.address())) else {
                continue;
            };
            // A demangled name can be longer than the symbol, up to a limit.
            names += name.len().max(NAME / 4);
            if names > NAMES {
                return Err(Error::new("the names of the symbols are too long".into()));
            }
            if name == "__global_pointer$" {
                self.global_pointer = Some(value);
                continue;
            }
            let SymbolSection::Section(index) = symbol.section() else {
                continue;
            };
            let Some(&position) = positions.get(&index.0) else {
                continue;
            };
            let section = &self.sections[position];
            if !section.contains(value) {
                continue;
            }
            if let Some(mark) = name.strip_prefix('$') {
                let data = match mark.as_bytes().first() {
                    Some(b'd') => true,
                    Some(b't' | b'x' | b'a') => false,
                    _ => continue,
                };
                self.marked = true;
                self.marks.insert(value, data);
                continue;
            }
            if name.is_empty() {
                continue;
            }
            let size = u32::try_from(symbol.size()).unwrap_or(u32::MAX);
            let kind = symbol.elf_symbol().st_type();
            if kind == elf::STT_FUNC || kind == elf::STT_GNU_IFUNC {
                let address = if thumb { value & !1 } else { value };
                let foreign = thumb && value & 1 == 0;
                // Without the Thumb bit, the address can be before a section
                // that starts at an odd address.
                if !section.contains(address) {
                    continue;
                }
                boundaries.insert(address);
                functions
                    .entry(address)
                    .and_modify(|function| {
                        // The same code can have more than one name. Keep the
                        // largest size and the first name.
                        function.0 = function.0.max(size);
                        if name < function.2 {
                            function.2 = name;
                        }
                    })
                    .or_insert((size, position, name, foreign));
            } else if symbol.kind() == SymbolKind::Data {
                self.objects.insert(value, (size, name));
            } else if kind == elf::STT_NOTYPE && section.executable && !name.starts_with(".L") {
                boundaries.insert(value);
                labels.entry(value).or_insert((position, name));
            }
        }

        // A section starts with a mark. Without it, the state of the section
        // before would continue.
        for section in &self.sections {
            self.marks.entry(section.address).or_insert(false);
        }

        for (&address, &(size, position, symbol, foreign)) in &functions {
            let section = &self.sections[position];
            let available = section.size - (address - section.address);
            let sized = size != 0;
            let size = if size == 0 {
                // Assembly code often has no size. The next symbol ends it.
                boundaries
                    .range(address.saturating_add(1)..)
                    .next()
                    .map_or(available, |next| next - address)
                    .min(available)
            } else {
                size.min(available)
            };
            self.functions.push(Function {
                name: demangle(symbol),
                symbol,
                address,
                size,
                section: position,
                typed: true,
                sized,
                foreign,
            });
        }

        // Labels in code that no function covers.
        let mut end = 0;
        let mut covered = functions.iter().peekable();
        for (&address, &(position, symbol)) in &labels {
            while let Some((start, value)) = covered.peek() {
                if **start > address {
                    break;
                }
                end = end.max(start.saturating_add(value.0));
                covered.next();
            }
            if address < end || functions.contains_key(&address) {
                continue;
            }
            let section = &self.sections[position];
            let available = section.size - (address - section.address);
            let size = boundaries
                .range(address.saturating_add(1)..)
                .next()
                .map_or(available, |next| next - address)
                .min(available);
            self.functions.push(Function {
                name: demangle(symbol),
                symbol,
                address,
                size,
                section: position,
                typed: false,
                sized: false,
                foreign: false,
            });
        }
        self.functions.sort_by_key(|function| function.address);
        Ok(())
    }

    /// Reads the section that `-Z emit-stack-sizes` and `-fstack-size-section` make.
    fn read_stack_sizes(&mut self) {
        let thumb = self.architecture == Architecture::Thumb;
        for section in self.file.sections() {
            if section.name() != Ok(".stack_sizes") {
                continue;
            }
            let mut data = section.data().unwrap_or(&[]);
            while let Some((address, rest)) = data.split_first_chunk::<4>() {
                let address = u32::from_le_bytes(*address);
                let address = if thumb { address & !1 } else { address };
                let Some((size, rest)) = leb128(rest) else {
                    break;
                };
                data = rest;
                let entry = self.stack_sizes.entry(address).or_default();
                *entry = size.max(*entry);
            }
        }
    }

    /// The section at an address.
    pub fn section(&self, address: u32) -> Option<&Section<'data>> {
        let end = self.places.partition_point(|(start, _)| *start <= address);
        let (_, position) = self.places[..end].last()?;
        self.sections.get((*position)?)
    }

    /// The function at an address, if the address is in its code.
    pub fn function(&self, address: u32) -> Option<&Function<'data>> {
        let end = self
            .functions
            .partition_point(|function| function.address <= address);
        let function = self.functions[..end].last()?;
        (address - function.address < function.size).then_some(function)
    }

    /// The bytes of the file from an address to the end of its section.
    pub fn bytes(&self, address: u32) -> Option<&'data [u8]> {
        let section = self.section(address)?;
        section.data.get((address - section.address) as usize..)
    }

    /// The word at an address.
    pub fn word(&self, address: u32) -> Option<u32> {
        let bytes = self.bytes(address)?.first_chunk()?;
        Some(u32::from_le_bytes(*bytes))
    }

    /// The file says that this address holds data and not instructions.
    pub fn is_data(&self, address: u32) -> bool {
        self.marked
            && self
                .marks
                .range(..=address)
                .next_back()
                .is_some_and(|(_, data)| *data)
    }

    /// If this address holds data, returns where the next code can start.
    pub fn end_of_data(&self, address: u32) -> Option<u32> {
        self.is_data(address).then(|| {
            self.marks
                .range(address.saturating_add(1)..)
                .find(|(_, data)| !**data)
                .map_or(u32::MAX, |(code, _)| *code)
        })
    }

    /// The address and the symbol of the variable that contains an address.
    fn object(&self, address: u32) -> Option<(u32, &'data str)> {
        let (&start, &(size, symbol)) = self.objects.range(..=address).next_back()?;
        (address - start < size.max(1)).then_some((start, symbol))
    }

    /// The name in the symbol table of the function or variable at an address.
    pub fn symbol(&self, address: u32) -> Option<&'data str> {
        match self.function(address) {
            Some(function) => Some(function.symbol),
            None => self.object(address).map(|(_, symbol)| symbol),
        }
    }

    /// Names an address: a function, a variable, or a section.
    pub fn name(&self, address: u32) -> Option<String> {
        if let Some(function) = self.function(address) {
            return Some(function.name.clone());
        }
        if let Some((start, symbol)) = self.object(address) {
            let mut names = self.names.borrow_mut();
            let name = names.entry(start).or_insert_with(|| demangle(symbol));
            return Some(name.clone());
        }
        self.section(address).map(|section| section.name.clone())
    }
}

/// Reads an unsigned LEB128 number.
fn leb128(mut data: &[u8]) -> Option<(u32, &[u8])> {
    let mut value = 0u64;
    for shift in (0..35).step_by(7) {
        let (byte, rest) = data.split_first()?;
        data = rest;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some((u32::try_from(value).ok()?, data));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn section(address: u32, size: u32, data: &[u8]) -> Section<'_> {
        Section {
            name: String::new(),
            address,
            size,
            executable: false,
            data,
        }
    }

    #[test]
    fn sections_can_overlap() {
        let sections = [
            section(0x10, 0x40, &[]),
            section(0x20, 0x10, &[1; 16]),
            section(0x28, 0x10, &[]),
            section(0x60, 0x10, &[1; 16]),
            section(0xffff_fff0, 0x10, &[]),
        ];
        assert_eq!(
            places_of(&sections),
            [
                (0x10, Some(0)),
                (0x20, Some(1)),
                (0x28, Some(1)),
                (0x30, Some(2)),
                (0x38, Some(0)),
                (0x50, None),
                (0x60, Some(3)),
                (0x70, None),
                (0xffff_fff0, Some(4)),
            ]
        );
    }
}
