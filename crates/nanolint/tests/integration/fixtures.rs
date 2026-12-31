//! Finds the images and the configurations, and runs the tool.

use std::path::{Path, PathBuf};
use std::process::Command;

use nanolint::{Configuration, Error, Report, check};

/// What the tests must know about one architecture.
pub struct Architecture {
    pub name: &'static str,
    /// End of the names of the configurations that have addresses.
    pub addresses: &'static str,
    /// Frames of the functions in `assembly`. No compiler changes them.
    pub assembly: &'static [(&'static str, u32)],
    /// Frame of `deep` in the committed image.
    pub deep: u32,
    /// Frame of `shallow` in the committed image.
    pub shallow: u32,
    /// Sizes of the copies of `transfer` in the committed image.
    pub transfer: [u32; 2],
    /// The linker puts a veneer between the memory and the flash.
    pub veneer: bool,
}

const ARCHITECTURES: [Architecture; 4] = [
    Architecture {
        name: "thumbv6m",
        addresses: "simple",
        assembly: &[
            ("only_in_section", 304),
            ("adjusted_twice", 72),
            ("table_jump", 72),
            ("label_only", 40),
            ("without_size", 32),
        ],
        deep: 2032,
        shallow: 48,
        transfer: [104, 96],
        veneer: true,
    },
    Architecture {
        name: "thumbv7em",
        addresses: "simple",
        assembly: &[
            ("only_in_section", 304),
            ("table_branch", 136),
            ("adjusted_twice", 72),
            ("table_jump", 72),
            ("label_only", 40),
            ("without_size", 32),
        ],
        deep: 2024,
        shallow: 56,
        transfer: [122, 114],
        veneer: true,
    },
    Architecture {
        name: "riscv32imac",
        addresses: "simple",
        assembly: &[
            ("only_in_section", 304),
            ("adjusted_twice", 80),
            ("table_jump", 80),
            ("label_only", 48),
            ("saves_through_t0", 48),
            ("without_size", 32),
            ("save_registers", 16),
            ("restore_registers", 0),
        ],
        deep: 2032,
        shallow: 48,
        transfer: [76, 62],
        veneer: false,
    },
    Architecture {
        name: "xtensa-esp32",
        addresses: "esp32",
        assembly: &[
            ("only_in_section", 304),
            ("table_jump", 112),
            ("adjusted_twice", 96),
            ("label_only", 64),
            ("without_size", 48),
        ],
        deep: 2048,
        shallow: 80,
        transfer: [114, 109],
        veneer: false,
    },
];

fn replaced() -> Option<PathBuf> {
    std::env::var_os("NANOLINT_FIXTURES").map(PathBuf::from)
}

fn tests() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests")
}

/// The images are those of the repository, thus their exact sizes are known.
pub fn committed() -> bool {
    replaced().is_none()
}

/// Runs a test for each architecture.
///
/// Only a replaced directory can lack an architecture, and only the one that
/// needs a special compiler.
pub fn each(test: impl Fn(&Architecture)) {
    for architecture in &ARCHITECTURES {
        let optional = replaced().is_some() && architecture.name.starts_with("xtensa");
        if optional && !architecture.path("correct").exists() {
            continue;
        }
        println!("architecture {}", architecture.name);
        test(architecture);
    }
}

impl Architecture {
    pub fn path(&self, image: &str) -> PathBuf {
        replaced()
            .unwrap_or_else(|| tests().join("fixtures"))
            .join(self.name)
            .join(format!("{image}.elf"))
    }

    pub fn read(&self, image: &str) -> Vec<u8> {
        let path = self.path(image);
        std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
    }

    /// The name of a configuration that has the addresses of this architecture.
    pub fn with_addresses(&self, configuration: &str) -> String {
        format!("{configuration}-{}", self.addresses)
    }

    /// Checks an image through the library.
    pub fn check(&self, image: &str, configuration: &str) -> Report {
        self.try_check(image, &text(configuration)).unwrap()
    }

    pub fn try_check(&self, image: &str, configuration: &str) -> Result<Report, Error> {
        check(&self.read(image), &Configuration::parse(configuration)?)
    }

    /// Checks an image through the program.
    pub fn run(&self, image: &str, configuration: &str, options: &[&str]) -> Output {
        run(Command::new(PROGRAM)
            .args(options)
            .arg("--configuration")
            .arg(configuration_path(configuration))
            .arg(self.path(image)))
    }
}

pub const PROGRAM: &str = env!("CARGO_BIN_EXE_nanolint");

pub fn configuration_path(name: &str) -> PathBuf {
    tests().join("configurations").join(format!("{name}.toml"))
}

/// The text of a file in `tests/configurations`.
pub fn text(name: &str) -> String {
    let path = configuration_path(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// What the program wrote, and its exit code.
pub struct Output {
    pub code: i32,
    pub out: String,
    pub error: String,
}

pub fn run(command: &mut Command) -> Output {
    let output = command.output().unwrap();
    Output {
        code: output.status.code().unwrap(),
        out: String::from_utf8(output.stdout).unwrap(),
        error: String::from_utf8(output.stderr).unwrap(),
    }
}
