//! Runs all the checks on an ELF image, and writes all the reports.
#![no_main]

use std::sync::LazyLock;

use libfuzzer_sys::fuzz_target;
use nanolint::{Configuration, check};

/// One configuration for each check. An error in one check stops the others.
static CONFIGURATIONS: LazyLock<Vec<Configuration>> = LazyLock::new(|| {
    [
        "[stack]\nlimit = 16\nnot-measured-limit = 0\n\
         [[stack.exception]]\nfunction = \"*a*\"\nreason = \"test\"",
        "[async]\nlimit = 0\n\
         [[async.exception]]\nfunction = \"*b*\"\nlimit = 4\nreason = \"test\"",
        "[[forbidden]]\nname = \"low\"\n\
         from.ranges = [\"0..0x80000000\"]\nto.ranges = [\"0..0x100000000\"]\n\
         [[forbidden.exception]]\nfunction = \"*\"\ntarget = \"*c*\"\nreason = \"test\"",
        // The walk of the veneers needs a target outside of the first area.
        "[[forbidden]]\nname = \"high\"\n\
         from.ranges = [\"0x10000000..0x100000000\"]\nto.ranges = [\"0..0x10000000\"]",
    ]
    .iter()
    .map(|text| Configuration::parse(text).unwrap())
    .collect()
});

fuzz_target!(|image: &[u8]| {
    for configuration in CONFIGURATIONS.iter() {
        if let Ok(report) = check(image, configuration) {
            let _ = report.passed();
            let _ = report.json();
            let _ = report.text(true);
            let _ = report.text(false);
            let _ = report.github();
        }
    }
});
