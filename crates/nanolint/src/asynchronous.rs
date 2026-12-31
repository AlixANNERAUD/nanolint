//! Finds the bodies of `async` functions, blocks and closures in the debug information.
//!
//! The compiler gives the function that polls such a body a name such as
//! `{async_fn#0}`. The symbol table has the same name for ordinary closures,
//! thus the symbol table is not sufficient.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use gimli::{
    Abbreviations, AttributeValue, DebugAbbrevOffset, DebuggingInformationEntry, Dwarf,
    EndianSlice, LittleEndian, Reader, Section as _, Unit, UnitHeader, UnitOffset,
};
use object::{Object, ObjectSection};

use crate::Error;
use crate::image::{Function, Image, demangle};

type Slice<'data> = EndianSlice<'data, LittleEndian>;

/// Most bodies and copies. Real images have some thousands.
const ENTRIES: usize = 1 << 18;
/// Longest module path of a body, and longest name of a source file.
const PATH: usize = 1024;
/// Longest symbol that the tool makes readable. Generic parameters make some
/// symbols longer than ten thousand bytes.
const SYMBOL: usize = 1 << 16;
/// Most compilation units.
const UNITS: usize = 1 << 16;
/// Most bytes of names that the result can hold. Many entries can use one long name.
const KEPT: usize = 1 << 26;
/// Memory of one body or copy, without its names.
const ENTRY: usize = 128;

/// Many units and entries can use one long text, one long list of ranges, or
/// one large table. This limits the work in total. One unit of work is about
/// one nanosecond.
const WORK: u64 = 1 << 32;
/// Cost of one entry in a list of ranges.
const RANGE: u64 = 16;
/// Cost of one byte in a table of abbreviations or in a symbol.
const PARSE: u64 = 16;
/// Cost of one byte in the list of source files of a unit.
const FILES: u64 = 4;
/// Attributes without a byte in the entry. Only a file that is made to waste
/// time has more of them.
const EMPTY: u64 = 16;

/// A source body that the image holds at least one time.
#[derive(Debug)]
pub struct Body {
    /// Module path and name, without generic parameters.
    pub name: String,
    /// Source file and line.
    pub location: String,
    pub copies: Vec<Copy>,
}

/// One place in the image that holds the machine code of a body.
#[derive(Debug, PartialEq, Eq)]
pub struct Copy {
    pub address: u32,
    /// Includes the code of other functions that the compiler inlined here.
    pub size: u32,
    /// The function that holds the code, if it is not a function of its own.
    pub inlined_in: Option<String>,
    /// The name of the instance, with its generic parameters if the symbol has them.
    pub instance: String,
    /// The function in which two or more copies use this code together.
    shared: Option<u32>,
}

/// A name in the debug information that is an `async` body.
struct Definition {
    /// Position in the list of bodies.
    body: usize,
    instance: String,
}

fn broken(error: gimli::Error) -> Error {
    Error::new(format!("cannot read the debug information: {error}"))
}

/// The compiler writes `{async_fn#0}`, and `{async_gen_fn#0}` for an
/// asynchronous generator.
fn is_asynchronous(name: &[u8]) -> bool {
    let Some(name) = name.strip_prefix(b"{async_") else {
        return false;
    };
    let name = name.strip_prefix(b"gen_").unwrap_or(name);
    ["fn#", "block#", "closure#"]
        .iter()
        .any(|kind| name.starts_with(kind.as_bytes()))
}

/// True if the Rust compiler made the symbol from a name.
fn is_rust(symbol: &str) -> bool {
    // The old form ends with a hash of 16 digits.
    let old = || {
        let hash = symbol.strip_suffix('E')?.rsplit_once("17h")?.1;
        Some(hash.len() == 16 && hash.bytes().all(|digit| digit.is_ascii_hexdigit()))
    };
    symbol.starts_with("_R") || symbol.starts_with("_ZN") && old() == Some(true)
}

/// Finds all the bodies. Returns `None` if the image has no debug information.
pub fn find(image: &Image<'_>) -> Result<Option<Vec<Body>>, Error> {
    let load = |id: gimli::SectionId| -> Result<Slice<'_>, Error> {
        let section = image.file.section_by_name(id.name());
        let data = match section {
            Some(section) => {
                let compressed = section
                    .compressed_file_range()
                    .is_ok_and(|range| range.format != object::CompressionFormat::None);
                if compressed {
                    return Err(Error::new(format!(
                        "the section {} is compressed, which is not supported",
                        id.name()
                    )));
                }
                section
                    .data()
                    .map_err(|error| Error::new(format!("cannot read {}: {error}", id.name())))?
            }
            None => &[],
        };
        Ok(EndianSlice::new(data, LittleEndian))
    };
    let dwarf = Dwarf::load(load)?;
    if dwarf.debug_info.reader().is_empty() {
        return Ok(None);
    }

    let mut search = Search {
        image,
        dwarf,
        abbreviations: None,
        definitions: HashMap::new(),
        bodies: Vec::new(),
        keys: HashMap::new(),
        copies: BTreeMap::new(),
        complete: HashSet::new(),
        repeated: HashMap::new(),
        described: HashSet::new(),
        work: Cell::new(WORK),
        kept: KEPT,
    };
    search.each_unit(Search::define)?;
    search.each_unit(Search::locate)?;
    if search.copies.is_empty() {
        search.explain_nothing()?;
    }
    Ok(Some(search.finish()))
}

struct Search<'image, 'data> {
    image: &'image Image<'data>,
    dwarf: Dwarf<Slice<'image>>,
    /// The last table of abbreviations. The units of one object file use the same one.
    abbreviations: Option<Table>,
    /// Offset in `.debug_info` of each definition.
    definitions: HashMap<usize, Definition>,
    bodies: Vec<Body>,
    /// Position in `bodies` for each name and location.
    keys: HashMap<(String, String), usize>,
    /// By body, address, and number of the same body at the same address in one
    /// function. A body can start with an other instance of itself. Folded
    /// functions also have one address, but they are one copy.
    copies: BTreeMap<(usize, u32, u32), Copy>,
    /// Bodies with a copy of their own, and the function that holds it.
    complete: HashSet<(usize, u32)>,
    /// Number of times that the current function has a body at an address.
    repeated: HashMap<(usize, u32), u32>,
    /// Addresses of the functions that have debug information.
    described: HashSet<u32>,
    work: Cell<u64>,
    /// Bytes that the names can still use.
    kept: usize,
}

struct Table {
    offset: DebugAbbrevOffset,
    content: Arc<Abbreviations>,
    /// Largest number of attributes without a byte, in one entry.
    empty: u64,
}

type Entry<'unit, 'image> = DebuggingInformationEntry<'unit, 'unit, Slice<'image>>;

impl<'image> Search<'image, '_> {
    fn each_unit(
        &mut self,
        action: fn(&mut Self, &Unit<Slice<'image>>) -> Result<(), Error>,
    ) -> Result<(), Error> {
        let mut headers = self.dwarf.units();
        let mut count = 0;
        while let Some(header) = headers.next().map_err(broken)? {
            count += 1;
            if count > UNITS {
                return Err(Error::new("too many compilation units".into()));
            }
            let unit = self.unit(header)?;
            action(self, &unit)?;
        }
        Ok(())
    }

    /// Reads the start of a unit. The function counts the work before `gimli`
    /// does it, because many units can use one large table.
    fn unit(&mut self, header: UnitHeader<Slice<'image>>) -> Result<Unit<Slice<'image>>, Error> {
        let offset = header.debug_abbrev_offset();
        let table = match self.abbreviations.take() {
            Some(table) if table.offset == offset => table,
            _ => {
                let section = self.dwarf.debug_abbrev.reader().slice();
                let bytes = section.get(offset.0..).unwrap_or(&[]);
                let (length, empty) = measure(bytes);
                self.spend((length as u64).saturating_mul(PARSE))?;
                Table {
                    offset,
                    content: Arc::new(
                        header
                            .abbreviations(&self.dwarf.debug_abbrev)
                            .map_err(broken)?,
                    ),
                    empty,
                }
            }
        };
        if table.empty > EMPTY {
            self.spend((header.length_including_self() as u64).saturating_mul(table.empty))?;
        }

        // The unit reads the list of its source files.
        let mut entries = header.entries(&table.content);
        if let Some((_, root)) = entries.next_dfs().map_err(broken)? {
            if let Some(AttributeValue::DebugLineRef(offset)) =
                root.attr_value(gimli::DW_AT_stmt_list).map_err(broken)?
            {
                let section = self.dwarf.debug_line.reader().slice();
                let bytes = section.get(offset.0..).unwrap_or(&[]);
                self.spend(files_length(bytes).saturating_mul(FILES))?;
            }
        }
        let unit = Unit::new_with_abbreviations(&self.dwarf, header, table.content.clone())
            .map_err(broken)?;
        self.abbreviations = Some(table);
        if unit.dwo_id.is_some() {
            return Err(Error::new(
                "the debug information is in other files, which is not supported. \
                 Set `split-debuginfo = \"off\"` in the Cargo profile"
                    .into(),
            ));
        }
        Ok(unit)
    }

    fn spend(&self, work: u64) -> Result<(), Error> {
        let left = self
            .work
            .get()
            .checked_sub(work)
            .ok_or_else(|| Error::new("the debug information needs too much work".into()))?;
        self.work.set(left);
        Ok(())
    }

    fn keep(&mut self, bytes: usize) -> Result<(), Error> {
        self.kept = self
            .kept
            .checked_sub(bytes)
            .ok_or_else(|| Error::new("the names of the async bodies are too long".into()))?;
        Ok(())
    }

    /// An image without `async` code and an image without the necessary debug
    /// information look the same. This function finds the difference.
    fn explain_nothing(&self) -> Result<(), Error> {
        let missing = |function: &&Function<'_>| {
            function.typed
                && is_rust(function.symbol)
                && !self.described.contains(&function.address)
        };
        let mut functions = self.image.functions.iter().filter(missing);
        let Some(first) = functions.next() else {
            return Ok(());
        };
        Err(Error::new(format!(
            "found no async body, but {} functions have no debug information, for example {}. \
             Set `debug = true` in the Cargo profile",
            functions.count() + 1,
            first.name
        )))
    }

    /// Puts the copies in their bodies.
    fn finish(mut self) -> Vec<Body> {
        for ((body, ..), copy) in self.copies {
            let shared = copy
                .shared
                .is_some_and(|function| self.complete.contains(&(body, function)));
            if !shared {
                self.bodies[body].copies.push(copy);
            }
        }
        self.bodies.retain(|body| !body.copies.is_empty());
        self.bodies
    }

    /// The bytes of a text. A text that the file does not have is empty.
    fn text(
        &self,
        unit: &Unit<Slice<'image>>,
        value: AttributeValue<Slice<'image>>,
    ) -> Result<&'image [u8], Error> {
        match self.dwarf.attr_string(unit, value) {
            Ok(text) => {
                self.spend(text.len() as u64)?;
                Ok(text.slice())
            }
            Err(_) => {
                // The search for the end of the text can read the complete section.
                self.spend(self.dwarf.debug_str.reader().len() as u64)?;
                self.spend(self.dwarf.debug_line_str.reader().len() as u64)?;
                Ok(&[])
            }
        }
    }

    fn attribute(
        &self,
        unit: &Unit<Slice<'image>>,
        entry: &Entry<'_, 'image>,
        name: gimli::DwAt,
    ) -> Result<Option<&'image [u8]>, Error> {
        let value = entry.attr_value(name).map_err(broken)?;
        value.map(|value| self.text(unit, value)).transpose()
    }

    /// Records the definitions of `async` bodies.
    fn define(&mut self, unit: &Unit<Slice<'image>>) -> Result<(), Error> {
        let mut path: Vec<(isize, &[u8])> = Vec::new();
        let mut entries = unit.entries();
        let mut depth = 0;
        while let Some((change, entry)) = entries.next_dfs().map_err(broken)? {
            depth += change;
            while path.last().is_some_and(|(level, _)| *level >= depth) {
                path.pop();
            }
            match entry.tag() {
                gimli::DW_TAG_namespace
                | gimli::DW_TAG_structure_type
                | gimli::DW_TAG_enumeration_type => {
                    let name = self
                        .attribute(unit, entry, gimli::DW_AT_name)?
                        .unwrap_or_default();
                    path.push((depth, name));
                }
                gimli::DW_TAG_subprogram => {
                    let Some(name) = self.attribute(unit, entry, gimli::DW_AT_name)? else {
                        continue;
                    };
                    if is_asynchronous(name) {
                        self.add(unit, entry, &path, name)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn add(
        &mut self,
        unit: &Unit<Slice<'image>>,
        entry: &Entry<'_, 'image>,
        path: &[(isize, &[u8])],
        name: &[u8],
    ) -> Result<(), Error> {
        if self.definitions.len() >= ENTRIES {
            return Err(Error::new("too many async bodies".into()));
        }
        let Some(offset) = entry.offset().to_debug_info_offset(&unit.header) else {
            return Ok(());
        };
        let mut complete = String::new();
        for (_, part) in path {
            if complete.len() + part.len() > PATH {
                break;
            }
            complete.push_str(&String::from_utf8_lossy(part));
            complete.push_str("::");
        }
        // The generic parameters follow the name.
        let end = name.iter().position(|byte| *byte == b'<');
        let name = &name[..end.unwrap_or(name.len()).min(PATH)];
        complete.push_str(&String::from_utf8_lossy(name));
        let name = readable(&complete);
        let location = self.location(unit, entry)?;
        let location = readable(&location.unwrap_or_default());
        let instance = match self.attribute(unit, entry, gimli::DW_AT_linkage_name)? {
            Some(symbol) if symbol.len() <= SYMBOL => {
                self.spend((symbol.len() as u64).saturating_mul(PARSE))?;
                demangle(&String::from_utf8_lossy(symbol))
            }
            _ => name.clone(),
        };
        self.keep(ENTRY + 2 * (name.len() + location.len()) + instance.len())?;
        let bodies = &mut self.bodies;
        let body = *self
            .keys
            .entry((name, location))
            .or_insert_with_key(|(name, location)| {
                bodies.push(Body {
                    name: name.clone(),
                    location: location.clone(),
                    copies: Vec::new(),
                });
                bodies.len() - 1
            });
        self.definitions
            .insert(offset.0, Definition { body, instance });
        Ok(())
    }

    /// The source file and the line. `None` if the entry has no source file.
    fn location(
        &self,
        unit: &Unit<Slice<'image>>,
        entry: &Entry<'_, 'image>,
    ) -> Result<Option<String>, Error> {
        let line = entry
            .attr_value(gimli::DW_AT_decl_line)
            .map_err(broken)?
            .and_then(|value| value.udata_value())
            .unwrap_or(0);
        let index = match entry.attr_value(gimli::DW_AT_decl_file).map_err(broken)? {
            Some(AttributeValue::FileIndex(index)) => index,
            Some(value) => value.udata_value().unwrap_or(0),
            None => return Ok(None),
        };
        let Some(header) = unit.line_program.as_ref().map(|program| program.header()) else {
            return Ok(None);
        };
        let Some(file) = header.file(index) else {
            return Ok(None);
        };
        let name = self.text(unit, file.path_name())?;
        let directory = match file.directory(header) {
            Some(value) => self.text(unit, value)?,
            None => &[],
        };
        // Two units can name one file from different directories.
        let start = unit.comp_dir.map_or(&[][..], |directory| directory.slice());
        Ok(Some(format!("{}:{line}", join(&[start, directory, name]))))
    }

    /// Records the machine code of the definitions.
    fn locate(&mut self, unit: &Unit<Slice<'image>>) -> Result<(), Error> {
        // The functions that contain the current entry. The address is `None` if
        // the linker removed the function.
        let mut parents: Vec<(isize, Option<u32>)> = Vec::new();
        let mut entries = unit.entries();
        let mut depth = 0;
        while let Some((change, entry)) = entries.next_dfs().map_err(broken)? {
            depth += change;
            while parents.last().is_some_and(|(level, _)| *level >= depth) {
                parents.pop();
            }
            match entry.tag() {
                gimli::DW_TAG_subprogram => {
                    let Some(code) = self.code(unit, entry)? else {
                        continue;
                    };
                    // The linker removes functions, but not their debug information.
                    parents.push((depth, code.function));
                    let Some(address) = code.function else {
                        continue;
                    };
                    self.described.insert(address);
                    self.repeated.clear();
                    if let Some(definition) = self.definition(unit, entry)? {
                        self.record(definition, address, code.size, None, false)?;
                    }
                }
                gimli::DW_TAG_inlined_subroutine => {
                    let Some(&(_, Some(function))) = parents.last() else {
                        continue;
                    };
                    let Some(definition) = self.definition(unit, entry)? else {
                        continue;
                    };
                    if let Some(code) = self.code(unit, entry)? {
                        // The compiler merges equal instructions of two calls, such
                        // as the call to a panic. The result has no column, because
                        // it is not one of the two calls.
                        let column = entry
                            .attr_value(gimli::DW_AT_call_column)
                            .map_err(broken)?
                            .and_then(|value| value.udata_value());
                        let shared = column.unwrap_or(0) == 0;
                        self.record(definition, code.address, code.size, Some(function), shared)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn record(
        &mut self,
        definition: usize,
        address: u32,
        size: u32,
        function: Option<u32>,
        shared: bool,
    ) -> Result<(), Error> {
        if self.copies.len() >= ENTRIES {
            return Err(Error::new("too many copies of async bodies".into()));
        }
        let Some(definition) = self.definitions.get(&definition) else {
            return Ok(());
        };
        if self.bodies[definition.body].location.is_empty() {
            // With line tables only, all the bodies have the same name.
            return Err(Error::new(
                "the debug information does not say where the async bodies are in the source. \
                 Set `debug = \"limited\"` or `debug = true` in the Cargo profile"
                    .into(),
            ));
        }
        let number = self
            .repeated
            .entry((definition.body, address))
            .and_modify(|number| *number += 1)
            .or_insert(0);
        let key = (definition.body, address, *number);
        if let (Some(function), false) = (function, shared) {
            self.complete.insert((definition.body, function));
        }
        if self.copies.contains_key(&key) {
            return Ok(());
        }
        let copy = Copy {
            address,
            size,
            inlined_in: function
                .and_then(|address| self.image.function(address))
                .map(|function| function.name.clone()),
            instance: definition.instance.clone(),
            shared: function.filter(|_| shared),
        };
        self.keep(ENTRY + copy.instance.len() + copy.inlined_in.as_ref().map_or(0, String::len))?;
        self.copies.insert(key, copy);
        Ok(())
    }

    /// The offset of the definition that an entry is an instance of.
    fn definition(
        &self,
        unit: &Unit<Slice<'image>>,
        entry: &Entry<'_, 'image>,
    ) -> Result<Option<usize>, Error> {
        let known = |offset: usize| self.definitions.contains_key(&offset).then_some(offset);
        if let Some(offset) = entry.offset().to_debug_info_offset(&unit.header) {
            if known(offset.0).is_some() {
                return Ok(Some(offset.0));
            }
        }
        let global = |offset: UnitOffset| offset.to_debug_info_offset(&unit.header);
        for name in [gimli::DW_AT_abstract_origin, gimli::DW_AT_specification] {
            let offset = match entry.attr_value(name).map_err(broken)? {
                Some(AttributeValue::UnitRef(offset)) => global(offset),
                Some(AttributeValue::DebugInfoRef(offset)) => Some(offset),
                _ => None,
            };
            if let Some(offset) = offset.and_then(|offset| known(offset.0)) {
                return Ok(Some(offset));
            }
        }
        Ok(None)
    }

    /// The machine code of an entry. `None` if it has no code.
    fn code(
        &self,
        unit: &Unit<Slice<'image>>,
        entry: &Entry<'_, 'image>,
    ) -> Result<Option<Code>, Error> {
        let mut code = Code {
            address: u32::MAX,
            size: 0,
            function: None,
        };
        let mut total = 0;
        let mut add = |begin: u64, end: u64| {
            let (Ok(first), Ok(_)) = (u32::try_from(begin), u32::try_from(end)) else {
                return;
            };
            if begin < end {
                total += end - begin;
                code.address = code.address.min(first);
                code.function = code.function.or(self.function(first, end - begin));
            }
        };
        let address = |value| self.dwarf.attr_address(unit, value).map_err(broken);

        if let Some(list) = entry.attr_value(gimli::DW_AT_ranges).map_err(broken)? {
            let Some(offset) = self.dwarf.attr_ranges_offset(unit, list).map_err(broken)? else {
                return Ok(None);
            };
            let mut ranges = self.dwarf.ranges(unit, offset).map_err(broken)?;
            // `next` also reads entries that are not ranges, without a limit.
            while let Some(raw) = ranges.next_raw().map_err(broken)? {
                self.spend(RANGE)?;
                if let Some(range) = ranges.convert_raw(raw).map_err(broken)? {
                    add(range.begin, range.end);
                }
            }
        } else {
            let (Some(low), Some(high)) = (
                entry.attr_value(gimli::DW_AT_low_pc).map_err(broken)?,
                entry.attr_value(gimli::DW_AT_high_pc).map_err(broken)?,
            ) else {
                return Ok(None);
            };
            let Some(begin) = address(low)? else {
                return Ok(None);
            };
            let end = match high.udata_value() {
                Some(size) => Some(begin.saturating_add(size)),
                None => address(high)?,
            };
            add(begin, end.unwrap_or(0));
        }
        code.size = u32::try_from(total).unwrap_or(u32::MAX);
        Ok((total > 0).then_some(code))
    }

    /// The address of the function symbol that starts at `address`.
    fn function(&self, address: u32, size: u64) -> Option<u32> {
        let thumb = self.image.architecture == crate::decode::Architecture::Thumb;
        let address = if thumb { address & !1 } else { address };
        let function = self.image.function(address)?;
        // The linkers write the address zero for the functions that they removed.
        // On some devices this is also the address of a function.
        let removed = address == 0 && u64::from(function.size) != size;
        (function.typed && function.address == address && !removed).then_some(address)
    }
}

/// The machine code of an entry.
struct Code {
    /// Lowest address.
    address: u32,
    /// Bytes in all the ranges.
    size: u32,
    /// Address of the function symbol at the start of a range.
    function: Option<u32>,
}

/// The number of bytes of a table of abbreviations, and the largest number of
/// attributes in one abbreviation that use no byte in the entries.
fn measure(table: &[u8]) -> (usize, u64) {
    fn number(rest: &mut &[u8]) -> Option<u64> {
        let mut value = 0;
        let mut shift = 0;
        loop {
            let (byte, after) = rest.split_first()?;
            *rest = after;
            // Only the comparison with small numbers is important.
            value |= u64::from(byte & 0x7f).checked_shl(shift).unwrap_or(0);
            shift = shift.saturating_add(7);
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
    }

    let mut rest = table;
    let mut largest = 0;
    let mut read = || -> Option<()> {
        while number(&mut rest)? != 0 {
            number(&mut rest)?; // The tag.
            rest = rest.get(1..)?; // The entry has children.
            let mut empty = 0;
            loop {
                let name = number(&mut rest)?;
                let form = number(&mut rest)?;
                if form == u64::from(gimli::DW_FORM_implicit_const.0) {
                    number(&mut rest)?;
                    empty += 1;
                } else if form == u64::from(gimli::DW_FORM_flag_present.0) {
                    empty += 1;
                }
                largest = largest.max(empty);
                if (name, form) == (0, 0) {
                    break;
                }
            }
        }
        Some(())
    };
    // The end of a wrong table is the end of the section.
    let _ = read();
    (table.len() - rest.len(), largest)
}

/// The number of bytes before the line numbers of a unit: the lists of the
/// directories and the source files. `program` starts at the unit.
fn files_length(program: &[u8]) -> u64 {
    let word = |offset: usize| -> Option<u32> {
        let bytes = program.get(offset..)?.first_chunk()?;
        Some(u32::from_le_bytes(*bytes))
    };
    // The 64-bit format has a mark and a longer length.
    let (unit, large) = match word(0) {
        Some(u32::MAX) => (12, true),
        _ => (4, false),
    };
    let version = program.get(unit).copied().unwrap_or(0);
    let start = unit + if version >= 5 { 4 } else { 2 };
    let length = match (word(start), large.then(|| word(start + 4))) {
        (Some(low), None | Some(Some(0))) => u64::from(low),
        _ => u64::MAX,
    };
    length.min(program.len() as u64)
}

/// Joins the parts of a path. A part that starts at the root replaces the parts before it.
fn join(parts: &[&[u8]]) -> String {
    let mut path = String::new();
    for part in parts {
        let part = String::from_utf8_lossy(&part[..part.len().min(PATH)]);
        if part.starts_with('/') {
            path.clear();
        } else if !path.is_empty() && !path.ends_with('/') && !part.is_empty() {
            path.push('/');
        }
        path.push_str(&part);
    }
    path
}

/// Replaces the characters that could change the format of the report.
fn readable(text: &str) -> String {
    text.chars()
        .map(|character| {
            if character.is_control() {
                '\u{fffd}'
            } else {
                character
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_async_names_are_asynchronous() {
        for name in [
            "{async_fn#0}",
            "{async_fn#12}<app::Bus>",
            "{async_block#0}",
            "{async_closure#1}",
            "{async_gen_fn#0}",
            "{async_gen_block#0}",
        ] {
            assert!(is_asynchronous(name.as_bytes()), "{name}");
        }
        for name in [
            "",
            "{closure#0}",
            "{gen_block#0}",
            "{async_fn_env#0}",
            "{async_",
            "async_fn#0",
            "poll",
        ] {
            assert!(!is_asynchronous(name.as_bytes()), "{name}");
        }
    }

    #[test]
    fn rust_symbols_have_two_forms() {
        assert!(is_rust("_RNvCs1cgx60FFpT8_3app4main"));
        assert!(is_rust("_ZN3app4main17h0123456789abcdefE"));
        for symbol in [
            "main",
            "_ZN3app4mainEv",
            "_ZN3app4main17h0123456789abcdeE",
            "_ZN3app4main17h0123456789abcdegE",
            "17h0123456789abcdefE",
        ] {
            assert!(!is_rust(symbol), "{symbol}");
        }
    }

    #[test]
    fn a_table_of_abbreviations_ends_at_zero() {
        // A unit with a name, then an entry with one flag and one constant.
        let table = [
            1, 0x11, 1, 0x03, 0x0e, 0, 0, // name, string
            2, 0x2e, 0, 0x3f, 0x19, 0x3a, 0x21, 0x85, 0x01, 0, 0, // flag, constant 133
            0, 9, 9, 9,
        ];
        assert_eq!(measure(&table), (19, 2));
        assert_eq!(measure(&[0]), (1, 0));
        assert_eq!(measure(&[]), (0, 0));
        // Without an end, all the bytes count.
        assert_eq!(measure(&table[..10]), (10, 0));
        assert_eq!(measure(&[0x80; 100]), (100, 0));
    }

    #[test]
    fn the_length_of_the_file_list_depends_on_the_format() {
        let mut version_4 = vec![0x40, 0, 0, 0, 4, 0, 0x20, 0, 0, 0];
        let mut version_5 = vec![0x40, 0, 0, 0, 5, 0, 4, 0, 0x21, 0, 0, 0];
        let mut large = vec![0xff, 0xff, 0xff, 0xff, 0x40, 0, 0, 0, 0, 0, 0, 0, 4, 0];
        large.extend([0x22, 0, 0, 0, 0, 0, 0, 0]);
        // The length is never larger than the section.
        assert_eq!(files_length(&version_4), 10);
        for program in [&mut version_4, &mut version_5, &mut large] {
            program.resize(0x80, 0);
        }
        assert_eq!(files_length(&version_4), 0x20);
        assert_eq!(files_length(&version_5), 0x21);
        assert_eq!(files_length(&large), 0x22);
        assert_eq!(files_length(&[]), 0);
    }

    #[test]
    fn a_path_starts_at_the_last_root() {
        let join = |parts: &[&str]| {
            let parts: Vec<&[u8]> = parts.iter().map(|part| part.as_bytes()).collect();
            join(&parts)
        };
        assert_eq!(join(&["/work", "src", "main.rs"]), "/work/src/main.rs");
        assert_eq!(join(&["/work", "/core", "option.rs"]), "/core/option.rs");
        assert_eq!(join(&["/work/", "", "main.rs"]), "/work/main.rs");
        assert_eq!(join(&["", "", "main.rs"]), "main.rs");
        assert_eq!(join(&["/work", "src", "/main.rs"]), "/main.rs");
        assert_eq!(join(&[&"a".repeat(2 * PATH)]).len(), PATH);
    }

    #[test]
    fn control_characters_do_not_reach_the_report() {
        assert_eq!(readable("a\nb\u{1b}[c"), "a\u{fffd}b\u{fffd}[c");
    }
}
