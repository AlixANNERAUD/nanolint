//! Makes small ELF files for the unit tests.

/// A section with the values of its header.
pub struct Section<'data> {
    pub name: &'data str,
    pub kind: u32,
    pub flags: u32,
    pub address: u32,
    pub data: Vec<u8>,
}

/// Code or read-only data in the memory of the device.
pub fn loaded(name: &str, address: u32, data: Vec<u8>, executable: bool) -> Section<'_> {
    Section {
        name,
        kind: 1,
        flags: if executable { 6 } else { 2 },
        address,
        data,
    }
}

/// A symbol: name, value, size, type, and position of its section in the list.
pub type Symbol<'data> = (&'data str, u32, u32, u8, u16);

pub const FUNCTION: u8 = 2;
pub const OBJECT: u8 = 1;
pub const LABEL: u8 = 0;

/// Writes a linked file. `machine` is 40 for Arm and 243 for RISC-V.
pub fn elf(machine: u16, sections: &[Section<'_>], symbols: &[Symbol<'_>]) -> Vec<u8> {
    let mut names = vec![0];
    let mut table = vec![0; 16];
    for (name, value, size, kind, section) in symbols {
        for word in [names.len() as u32, *value, *size] {
            table.extend(word.to_le_bytes());
        }
        table.extend([*kind, 0]);
        // Section 0 of the file is empty.
        table.extend((section + 1).to_le_bytes());
        names.extend(name.as_bytes());
        names.push(0);
    }

    let mut content = Vec::new();
    let mut headers = vec![0; 40];
    let mut texts = vec![0];
    let count = sections.len() as u32;
    let mut add = |name: &str, kind: u32, flags: u32, address: u32, data: &[u8]| {
        let (link, entry) = if kind == 2 { (count + 2, 16) } else { (0, 0) };
        let start = texts.len() as u32;
        texts.extend(name.as_bytes());
        texts.push(0);
        // The last section holds the names of the sections.
        let data = if name == ".shstrtab" { &texts } else { data };
        let offset = 52 + content.len() as u32;
        let size = data.len() as u32;
        let words = [start, kind, flags, address, offset, size, link, 0, 1, entry];
        headers.extend(words.map(u32::to_le_bytes).as_flattened());
        content.extend(data);
    };
    for section in sections {
        add(
            section.name,
            section.kind,
            section.flags,
            section.address,
            &section.data,
        );
    }
    add(".symtab", 2, 0, 0, &table);
    add(".strtab", 3, 0, 0, &names);
    add(".shstrtab", 3, 0, 0, &[]);
    content.resize(content.len().next_multiple_of(4), 0);

    let mut file = b"\x7fELF\x01\x01\x01\0\0\0\0\0\0\0\0\0\x02\0".to_vec();
    file.extend(machine.to_le_bytes());
    for word in [1, 0, 0, 52 + content.len() as u32, 0] {
        file.extend(word.to_le_bytes());
    }
    let count = count as u16 + 4;
    for half in [52, 0, 0, 40, count, count - 1] {
        file.extend(u16::to_le_bytes(half));
    }
    file.extend(content);
    file.extend(headers);
    file
}
