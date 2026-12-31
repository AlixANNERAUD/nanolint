//! Decodes any bytes at any address with each decoder.
#![no_main]

use libfuzzer_sys::fuzz_target;
use nanolint::decode::Architecture;

fuzz_target!(|input: (u32, &[u8])| {
    let (address, bytes) = input;
    for architecture in [
        Architecture::Thumb,
        Architecture::RiscV { zcmp: false },
        Architecture::RiscV { zcmp: true },
        Architecture::Xtensa,
    ] {
        let mut position = 0;
        while let Some(instruction) =
            architecture.decode(&bytes[position..], address.wrapping_add(position as u32))
        {
            assert!(instruction.length > 0);
            position += usize::from(instruction.length);
            assert!(position <= bytes.len());
        }
    }
});
