//! The program `nanolint`.

use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use lexopt::prelude::*;
use nanolint::{Configuration, check};

const HELP: &str = "\
Checks a linked ELF firmware image against the rules of a TOML file.

Usage: nanolint [OPTIONS] IMAGE

Options:
  -c, --configuration FILE  File with the rules (default: nanolint.toml)
  -f, --format FORMAT       text, json or github (default: text)
  -a, --all                 Write the complete lists in the text format
  -h, --help                Write this help
  -V, --version             Write the version

Exit code: 0 if all rules hold, 1 if a rule is broken, 2 if the check failed.
";

/// Largest image. The debug information makes most of the size.
const LARGEST: u64 = 1 << 30;

enum Format {
    Text,
    Json,
    GitHub,
}

struct Options {
    image: PathBuf,
    configuration: PathBuf,
    format: Format,
    all: bool,
}

/// Reads the arguments. Returns `None` after `--help` and `--version`.
fn options() -> Result<Option<Options>, lexopt::Error> {
    let mut image = None;
    let mut configuration = PathBuf::from("nanolint.toml");
    let mut format = Format::Text;
    let mut all = false;
    let mut arguments = lexopt::Parser::from_env();
    while let Some(argument) = arguments.next()? {
        match argument {
            Short('c') | Long("configuration") => configuration = arguments.value()?.into(),
            Short('f') | Long("format") => {
                format = match arguments.value()?.string()?.as_str() {
                    "text" => Format::Text,
                    "json" => Format::Json,
                    "github" => Format::GitHub,
                    other => return Err(format!("unknown format {other:?}").into()),
                }
            }
            Short('a') | Long("all") => all = true,
            Short('h') | Long("help") => {
                print(HELP)?;
                return Ok(None);
            }
            Short('V') | Long("version") => {
                print(concat!("nanolint ", env!("CARGO_PKG_VERSION"), "\n"))?;
                return Ok(None);
            }
            Value(value) if image.is_none() => image = Some(PathBuf::from(value)),
            _ => return Err(argument.unexpected()),
        }
    }
    Ok(Some(Options {
        image: image.ok_or("the image is missing")?,
        configuration,
        format,
        all,
    }))
}

/// Writes to the standard output. A closed pipe, as with `head`, is not a fault.
fn print(text: &str) -> Result<(), String> {
    let mut output = std::io::stdout();
    match output
        .write_all(text.as_bytes())
        .and_then(|()| output.flush())
    {
        Err(error) if error.kind() != ErrorKind::BrokenPipe => {
            Err(format!("cannot write the report: {error}"))
        }
        _ => Ok(()),
    }
}

/// Returns true if the image respects the rules.
fn run() -> Result<bool, Box<dyn std::error::Error>> {
    let Some(options) = options()? else {
        return Ok(true);
    };
    let path = options.configuration.display();
    let text = std::fs::read_to_string(&options.configuration)
        .map_err(|error| format!("cannot read {path}: {error}"))?;
    let configuration = Configuration::parse(&text).map_err(|error| format!("{path}: {error}"))?;

    let path = options.image.display();
    let image = std::fs::metadata(&options.image)
        .and_then(|metadata| {
            if metadata.len() > LARGEST {
                return Err(std::io::Error::other("the file is larger than 1 GiB"));
            }
            std::fs::read(&options.image)
        })
        .map_err(|error| format!("cannot read {path}: {error}"))?;
    let report = check(&image, &configuration).map_err(|error| format!("{path}: {error}"))?;
    print(&match options.format {
        Format::Text => report.text(options.all),
        Format::Json => report.json(),
        Format::GitHub => report.github(),
    })?;
    Ok(report.passed())
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(error) => {
            eprintln!("nanolint: {error}");
            ExitCode::from(2)
        }
    }
}
