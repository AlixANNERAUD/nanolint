//! Checks the firmware images of `tests/fixtures`.
//!
//! `tools/fixtures` has their sources. The variable `NANOLINT_FIXTURES`
//! replaces the directory, to test images of an other compiler version.

mod asynchronous;
mod errors;
mod fixtures;
mod forbidden;
mod output;
mod stack;
