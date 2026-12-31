//! The tool must not be silent when it cannot do its work: exit code 2.

use std::process::Command;

use nanolint::{Configuration, check};

use crate::fixtures::{PROGRAM, configuration_path, each, run, text};

#[test]
fn a_wrong_configuration_is_an_error() {
    let files = [
        ("unknown-key", "unknown field `limits`"),
        ("unknown-table", "unknown field `stacks`"),
        ("unknown-exception-key", "unknown field `limt`"),
        ("stack-reason", "missing field `reason`"),
        ("asynchronous-reason", "missing field `reason`"),
        ("forbidden-reason", "missing field `reason`"),
        ("empty-reason", "this text must not be empty"),
        ("no-rule", "the configuration has no rule"),
        ("syntax", "TOML parse error"),
        ("absent-from", "names the section \".absent*\""),
        ("absent-to", "names the section \".absent\""),
        ("no-function", "applies to no function"),
        ("missing-file", "cannot read"),
    ];
    each(|architecture| {
        // This image has `.text` and `.rodata` with an other name on Xtensa.
        let xtensa = architecture.addresses == "esp32";
        for (file, message) in files {
            if xtensa && file == "no-function" {
                continue;
            }
            let output = architecture.run("forbidden", &format!("wrong/{file}"), &[]);
            assert_eq!(output.code, 2, "{file}: {}", output.out);
            assert!(output.out.is_empty(), "{file}: {}", output.out);
            assert!(output.error.starts_with("nanolint: "), "{file}");
            let message = match (xtensa, file) {
                (true, "absent-from" | "absent-to") => "names the section \".text\"",
                _ => message,
            };
            assert!(output.error.contains(message), "{file}: {}", output.error);
        }
    });
}

#[test]
fn a_wrong_command_is_an_error() {
    let configuration = configuration_path("stack");
    let configuration = configuration.to_str().unwrap();
    each(|architecture| {
        let image = architecture.path("correct");
        let image = image.to_str().unwrap();
        let commands: [(&[&str], &str); 6] = [
            (&["-c", configuration], "the image is missing"),
            (
                &["-c", configuration, "-f", "xml", image],
                "unknown format \"xml\"",
            ),
            (&["--strict", image], "invalid option '--strict'"),
            (&["-c", configuration, image, image], "unexpected argument"),
            (
                &["-c", configuration, "absent.elf"],
                "cannot read absent.elf",
            ),
            (
                &["-c", configuration, configuration],
                "not a 32-bit little-endian ELF file",
            ),
        ];
        for (arguments, message) in commands {
            let output = run(Command::new(PROGRAM).args(arguments));
            assert_eq!(output.code, 2, "{arguments:?}");
            assert!(output.out.is_empty(), "{arguments:?}");
            assert!(output.error.contains(message), "{}", output.error);
        }
    });
}

/// Gives an other type to the symbol table, thus no reader finds it.
fn strip(mut image: Vec<u8>) -> Vec<u8> {
    let half = |image: &[u8], at: usize| u16::from_le_bytes([image[at], image[at + 1]]);
    let headers = u32::from_le_bytes(image[32..36].try_into().unwrap()) as usize;
    let (size, count) = (half(&image, 46), half(&image, 48));
    let mut found = 0;
    for index in 0..usize::from(count) {
        let kind = headers + index * usize::from(size) + 4;
        // `SHT_SYMTAB` becomes `SHT_NOTE`.
        if image[kind..kind + 4] == [2, 0, 0, 0] {
            image[kind] = 7;
            found += 1;
        }
    }
    assert_eq!(found, 1);
    image
}

#[test]
fn symbols_are_necessary() {
    let configuration = Configuration::parse(&text("stack")).unwrap();
    each(|architecture| {
        let image = architecture.read("correct");
        assert!(check(&image, &configuration).is_ok());
        let error = check(&strip(image), &configuration).unwrap_err();
        assert!(error.to_string().contains("no function symbols"), "{error}");
    });
}

#[test]
fn a_short_file_is_not_a_success() {
    let configuration = Configuration::parse(&text("stack")).unwrap();
    each(|architecture| {
        let image = architecture.read("correct");
        for length in [0, 4, 51, 52, image.len() / 2, image.len() - 1] {
            assert!(
                check(&image[..length], &configuration).is_err(),
                "{length} bytes"
            );
        }
    });
}

/// A linker does not make such a file. The first function of each Thumb section
/// then starts one byte before the section, because its symbol has the Thumb bit.
#[test]
fn a_section_at_an_odd_address_does_not_stop_the_tool() {
    let word = |file: &[u8], at: usize| u32::from_le_bytes(file[at..at + 4].try_into().unwrap());
    each(|architecture| {
        let mut image = architecture.read("stack");
        let headers = word(&image, 32) as usize;
        let count = usize::from(u16::from_le_bytes([image[48], image[49]]));
        for header in (0..count).map(|index| headers + 40 * index) {
            let address = word(&image, header + 12);
            if address != 0 {
                image[header + 12..header + 16].copy_from_slice(&(address + 1).to_le_bytes());
            }
        }
        let rules = Configuration::parse(
            "[stack]\nlimit = 0\n[[forbidden]]\nname = \"a\"\n\
             from.ranges = [\"0..0x100000000\"]\nto.ranges = [\"0..0x100000000\"]",
        );
        // An error is correct, but not a panic.
        let _ = check(&image, &rules.unwrap());
    });
}
