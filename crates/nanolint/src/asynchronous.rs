//! Finds the bodies of `async` functions, blocks and closures in the debug information.
//!
//! The compiler gives the function that polls such a body a name such as
//! `{async_fn#0}`. The symbol table has the same name for ordinary closures,
//! thus the symbol table is not sufficient.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeMap, HashMap};

use gimli::{
    AttributeValue, DebuggingInformationEntry, Dwarf, EndianSlice, LittleEndian, Reader,
    Section as _, Unit, UnitOffset,
};
use object::{Object, ObjectSection};

use crate::Error;
use crate::image::{Image, demangle};

type Slice<'data> = EndianSlice<'data, LittleEndian>;

/// Most bodies and copies. Real images have some thousands.
const ENTRIES: usize = 1 << 18;
/// Longest module path of a body.
const PATH: usize = 1024;
/// Most compilation units.
const UNITS: usize = 1 << 16;
/// Many entries can use one long text or one long list of ranges. This limits
/// the bytes and the ranges that the search reads in total.
const WORK: u64 = 1 << 32;
/// Cost of one range, in bytes of text.
const RANGE: u64 = 64;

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

fn is_asynchronous(name: &str) -> bool {
    ["{async_fn#", "{async_block#", "{async_closure#"]
        .iter()
        .any(|start| name.starts_with(start))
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
    let mut dwarf = Dwarf::load(load)?;
    if dwarf.debug_info.reader().is_empty() {
        return Ok(None);
    }

    dwarf.populate_abbreviations_cache(gimli::AbbreviationsCacheStrategy::Duplicates);

    let mut search = Search {
        image,
        dwarf,
        definitions: HashMap::new(),
        bodies: Vec::new(),
        keys: HashMap::new(),
        copies: BTreeMap::new(),
        work: Cell::new(WORK),
    };
    search.each_unit(Search::define)?;
    if !search.definitions.is_empty() {
        search.each_unit(Search::locate)?;
    }
    for ((body, address), copy) in search.copies {
        search.bodies[body].copies.push(Copy { address, ..copy });
    }
    search.bodies.retain(|body| !body.copies.is_empty());
    Ok(Some(search.bodies))
}

struct Search<'image, 'data> {
    image: &'image Image<'data>,
    dwarf: Dwarf<Slice<'image>>,
    /// Offset in `.debug_info` of each definition.
    definitions: HashMap<usize, Definition>,
    bodies: Vec<Body>,
    /// Position in `bodies` for each name and location.
    keys: HashMap<(String, String), usize>,
    /// By body and address. Folded functions have one address, thus they are one copy.
    copies: BTreeMap<(usize, u32), Copy>,
    work: Cell<u64>,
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
            let unit = self.dwarf.unit(header).map_err(broken)?;
            action(self, &unit)?;
        }
        Ok(())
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

    fn text(
        &self,
        unit: &Unit<Slice<'image>>,
        value: AttributeValue<Slice<'image>>,
    ) -> Result<Cow<'image, str>, Error> {
        // A text that the file does not have is an empty name.
        let Ok(text) = self.dwarf.attr_string(unit, value) else {
            return Ok(Cow::default());
        };
        self.spend(text.len() as u64)?;
        Ok(text.to_string_lossy())
    }

    fn attribute(
        &self,
        unit: &Unit<Slice<'image>>,
        entry: &Entry<'_, 'image>,
        name: gimli::DwAt,
    ) -> Result<Option<Cow<'image, str>>, Error> {
        let value = entry.attr_value(name).map_err(broken)?;
        value.map(|value| self.text(unit, value)).transpose()
    }

    /// Records the definitions of `async` bodies.
    fn define(&mut self, unit: &Unit<Slice<'image>>) -> Result<(), Error> {
        let mut path: Vec<(isize, Cow<'_, str>)> = Vec::new();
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
                    if is_asynchronous(&name) {
                        self.add(unit, entry, &path, &name)?;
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
        path: &[(isize, Cow<'_, str>)],
        name: &str,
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
            complete.push_str(part);
            complete.push_str("::");
        }
        // The generic parameters follow the name.
        complete.push_str(name.split('<').next().unwrap_or(name));
        let name = readable(&complete);
        let location = readable(&self.location(unit, entry)?);
        let instance = match self.attribute(unit, entry, gimli::DW_AT_linkage_name)? {
            Some(symbol) => demangle(&symbol),
            None => name.clone(),
        };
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

    fn location(
        &self,
        unit: &Unit<Slice<'image>>,
        entry: &Entry<'_, 'image>,
    ) -> Result<String, Error> {
        let line = entry
            .attr_value(gimli::DW_AT_decl_line)
            .map_err(broken)?
            .and_then(|value| value.udata_value())
            .unwrap_or(0);
        let index = match entry.attr_value(gimli::DW_AT_decl_file).map_err(broken)? {
            Some(AttributeValue::FileIndex(index)) => index,
            Some(value) => value.udata_value().unwrap_or(0),
            None => return Ok(String::new()),
        };
        let Some(program) = &unit.line_program else {
            return Ok(String::new());
        };
        let Some(file) = program.header().file(index) else {
            return Ok(String::new());
        };
        let directory = file
            .directory(program.header())
            .map(|value| self.text(unit, value))
            .transpose()?
            .unwrap_or_default();
        let name = self.text(unit, file.path_name())?;
        Ok(if directory.is_empty() || name.starts_with('/') {
            format!("{name}:{line}")
        } else {
            format!("{directory}/{name}:{line}")
        })
    }

    /// Records the machine code of the definitions.
    fn locate(&mut self, unit: &Unit<Slice<'image>>) -> Result<(), Error> {
        // The function that contains the current entry, if the image holds it.
        let mut parent: Option<(isize, u32)> = None;
        let mut entries = unit.entries();
        let mut depth = 0;
        while let Some((change, entry)) = entries.next_dfs().map_err(broken)? {
            depth += change;
            if parent.is_some_and(|(level, _)| level >= depth) {
                parent = None;
            }
            match entry.tag() {
                gimli::DW_TAG_subprogram => {
                    let Some((address, size)) = self.range(unit, entry)? else {
                        continue;
                    };
                    let thumb = self.image.architecture == crate::decode::Architecture::Thumb;
                    let address = if thumb { address & !1 } else { address };
                    // The linker removes functions, but not their debug information.
                    let exists = self
                        .image
                        .function(address)
                        .is_some_and(|function| function.address == address && function.typed);
                    if !exists {
                        continue;
                    }
                    parent = Some((depth, address));
                    if let Some(definition) = self.definition(unit, entry)? {
                        self.record(definition, address, size, None)?;
                    }
                }
                gimli::DW_TAG_inlined_subroutine => {
                    let Some((_, function)) = parent else {
                        continue;
                    };
                    let Some(definition) = self.definition(unit, entry)? else {
                        continue;
                    };
                    if let Some((address, size)) = self.range(unit, entry)? {
                        self.record(definition, address, size, Some(function))?;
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
    ) -> Result<(), Error> {
        if self.copies.len() >= ENTRIES {
            return Err(Error::new("too many copies of async bodies".into()));
        }
        let Some(definition) = self.definitions.get(&definition) else {
            return Ok(());
        };
        let function = function
            .and_then(|address| self.image.function(address))
            .map(|function| function.name.clone());
        self.copies
            .entry((definition.body, address))
            .or_insert_with(|| Copy {
                address,
                size,
                inlined_in: function,
                instance: definition.instance.clone(),
            });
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

    /// The lowest address and the number of bytes of an entry.
    fn range(
        &self,
        unit: &Unit<Slice<'image>>,
        entry: &Entry<'_, 'image>,
    ) -> Result<Option<(u32, u32)>, Error> {
        let mut ranges = self.dwarf.die_ranges(unit, entry).map_err(broken)?;
        let mut first = u32::MAX;
        let mut size = 0u64;
        while let Some(range) = ranges.next().map_err(broken)? {
            self.spend(RANGE)?;
            let (Ok(begin), Ok(_)) = (u32::try_from(range.begin), u32::try_from(range.end)) else {
                continue;
            };
            if range.end > range.begin {
                first = first.min(begin);
                size = size.saturating_add(range.end - range.begin);
            }
        }
        Ok((size > 0).then(|| (first, u32::try_from(size).unwrap_or(u32::MAX))))
    }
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
