//! Checks a linked ELF firmware image against the rules of a TOML file.
//!
//! This library is the engine of the program `nanolint`. The program is the
//! stable interface. See the README for the rules, the output and the limits.
//!
//! ```
//! use nanolint::{Configuration, check};
//!
//! let configuration = Configuration::parse("[stack]\nlimit = 1024").unwrap();
//! let error = check(b"not an ELF file", &configuration).unwrap_err();
//! assert!(error.to_string().contains("ELF"));
//! ```

mod asynchronous;
mod check;
pub mod config;
#[doc(hidden)]
#[allow(missing_docs)]
pub mod decode;
mod image;
pub mod report;
#[cfg(test)]
mod samples;
mod walk;

use std::fmt;

pub use check::check;
pub use config::Configuration;
pub use report::Report;

/// The tool could not do its work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(String);

impl Error {
    fn new(message: String) -> Self {
        Self(message)
    }
}

impl From<gimli::Error> for Error {
    fn from(error: gimli::Error) -> Self {
        Self(error.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for Error {}
