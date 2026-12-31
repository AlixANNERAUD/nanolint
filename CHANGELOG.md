# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added

- measure the stack frame of each function from the machine code of Arm Thumb, RISC-V and Xtensa images
- find the bodies of `async` functions, blocks and closures that an image holds more than once
- find references from some code to addresses that it must not use
- read the limits and the exceptions from a TOML file, and report the exceptions that are not necessary
- write the report as text, as JSON and as GitHub annotations
