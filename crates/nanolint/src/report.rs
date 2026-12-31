//! The result of a check, and the ways to write it.

use std::fmt::{self, Write};

use serde::Serialize;

pub use crate::walk::Kind;

/// Version of the JSON format. It changes when a field changes or goes away.
const SCHEMA: u32 = 1;

/// The result of a check.
#[derive(Clone, Debug, Default)]
pub struct Report {
    /// Result of the table `[stack]`.
    pub stack: Option<Stack>,
    /// Result of the table `[async]`.
    pub asynchronous: Option<Asynchronous>,
    /// Results of the tables `[[forbidden]]`.
    pub forbidden: Vec<Forbid>,
    /// Exceptions that are not necessary now.
    pub unused: Vec<Exception>,
}

/// Where a frame size comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Source {
    /// The instructions of the function.
    #[serde(rename = "code")]
    Code,
    /// The section `.stack_sizes`.
    #[serde(rename = ".stack_sizes")]
    StackSizes,
}

/// The stack frames.
#[derive(Clone, Debug, Serialize)]
pub struct Stack {
    /// The limit for functions without an exception.
    pub limit: u32,
    /// Largest number of functions without a measure and without an exception.
    pub not_measured_limit: Option<u32>,
    /// All the measured functions. The largest frame is first.
    pub frames: Vec<Frame>,
    /// The functions without a measure.
    pub not_measured: Vec<NotMeasured>,
    /// Bytes of code that belong to no function in the symbol table.
    pub not_read: u32,
}

/// The largest frame of one function.
#[derive(Clone, Debug, Serialize)]
pub struct Frame {
    /// Name of the function.
    pub function: String,
    /// Address of the function.
    pub address: u32,
    /// Size of the frame, in bytes.
    pub size: u32,
    /// Where the size comes from.
    pub source: Source,
    /// The limit for this function. `None` if an exception has no limit.
    pub limit: Option<u32>,
    /// The frame is larger than the limit.
    pub broken: bool,
    /// Reason of the exception that applies.
    pub reason: Option<String>,
}

/// A function without a measure.
#[derive(Clone, Debug, Serialize)]
pub struct NotMeasured {
    /// Name of the function.
    pub function: String,
    /// Address of the function.
    pub address: u32,
    /// Why there is no measure.
    pub cause: String,
    /// Reason of the exception that applies.
    pub reason: Option<String>,
}

/// The copies of `async` bodies.
#[derive(Clone, Debug, Serialize)]
pub struct Asynchronous {
    /// The limit for bodies without an exception.
    pub limit: u32,
    /// Number of different bodies in the image.
    pub bodies: usize,
    /// Rust functions without debug information. Each one can hold `async` bodies.
    pub not_checked: Vec<String>,
    /// Largest number of functions in `not_checked`.
    pub not_checked_limit: Option<u32>,
    /// The bodies that the image holds more than once. The most expensive is first.
    pub copied: Vec<Copied>,
}

/// A body that the image holds more than once.
#[derive(Clone, Debug, Serialize)]
pub struct Copied {
    /// Module path, without generic parameters.
    pub function: String,
    /// Source file and line.
    pub location: String,
    /// Bytes of all the copies except the largest one.
    pub extra: u32,
    /// The limit for this body. `None` if an exception has no limit.
    pub limit: Option<u32>,
    /// The extra copies are larger than the limit.
    pub broken: bool,
    /// Reason of the exception that applies.
    pub reason: Option<String>,
    /// The copies. The largest one is first.
    pub copies: Vec<Copy>,
}

/// One copy of a body.
#[derive(Clone, Debug, Serialize)]
pub struct Copy {
    /// Lowest address of the code.
    pub address: u32,
    /// Bytes of code, with the functions that the compiler inlined in it.
    pub size: u32,
    /// The function that holds an inlined copy.
    pub inlined_in: Option<String>,
    /// Name with generic parameters, if the compiler gives them.
    pub instance: String,
}

/// The result of one rule for references.
#[derive(Clone, Debug, Serialize)]
pub struct Forbid {
    /// Name of the rule.
    pub name: String,
    /// Number of functions that the rule applies to.
    pub functions: usize,
    /// The references to forbidden addresses.
    pub references: Vec<Reference>,
    /// Addresses of the calls and jumps whose target is not known.
    pub indirect: Vec<u32>,
    /// Bytes of code that the tool could not read.
    pub not_read: u32,
}

/// A reference to a forbidden address.
#[derive(Clone, Debug, Serialize)]
pub struct Reference {
    /// The function that has the reference.
    pub function: String,
    /// Address of the instruction.
    pub at: u32,
    /// How the code uses the address.
    #[serde(serialize_with = "kind")]
    pub kind: Kind,
    /// The forbidden address.
    pub target: u32,
    /// The function, the variable or the section at this address.
    pub name: Option<String>,
    /// The veneer that the call goes through.
    pub through: Option<String>,
    /// Reason of the exception that applies.
    pub reason: Option<String>,
}

fn kind<S: serde::Serializer>(kind: &Kind, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(kind.name())
}

/// An exception that is not necessary now.
#[derive(Clone, Debug, Serialize)]
pub struct Exception {
    /// The rule that has the exception.
    pub check: String,
    /// Pattern for the function.
    pub function: String,
    /// Pattern for the target.
    pub target: Option<String>,
    /// The written reason.
    pub reason: String,
}

impl Stack {
    fn without_exception(&self) -> impl Iterator<Item = &NotMeasured> {
        self.not_measured
            .iter()
            .filter(|function| function.reason.is_none())
    }

    /// More functions have no measure than the configuration permits.
    pub fn too_many_not_measured(&self) -> bool {
        self.not_measured_limit
            .is_some_and(|limit| self.without_exception().count() > limit as usize)
    }
}

impl Report {
    /// Number of broken rules.
    pub fn broken(&self) -> usize {
        let stack = self.stack.as_ref().map_or(0, |stack| {
            stack.frames.iter().filter(|frame| frame.broken).count()
                + usize::from(stack.too_many_not_measured())
        });
        let asynchronous = self.asynchronous.as_ref().map_or(0, |bodies| {
            bodies.copied.iter().filter(|body| body.broken).count()
                + usize::from(bodies.too_many_not_checked())
        });
        let forbidden: usize = self
            .forbidden
            .iter()
            .flat_map(|rule| &rule.references)
            .filter(|reference| reference.reason.is_none())
            .count();
        stack + asynchronous + forbidden
    }

    /// True if the image respects all the rules.
    pub fn passed(&self) -> bool {
        self.broken() == 0
    }

    /// Writes the report as JSON.
    pub fn json(&self) -> String {
        #[derive(Serialize)]
        struct Json<'report> {
            schema: u32,
            passed: bool,
            broken: usize,
            stack: &'report Option<Stack>,
            r#async: &'report Option<Asynchronous>,
            forbidden: &'report [Forbid],
            unused_exceptions: &'report [Exception],
        }
        let json = Json {
            schema: SCHEMA,
            passed: self.passed(),
            broken: self.broken(),
            stack: &self.stack,
            r#async: &self.asynchronous,
            forbidden: &self.forbidden,
            unused_exceptions: &self.unused,
        };
        let mut text = serde_json::to_string_pretty(&json).unwrap_or_default();
        text.push('\n');
        text
    }

    /// Writes the report for a reader. `all` writes the complete lists.
    pub fn text(&self, all: bool) -> String {
        let mut text = String::new();
        // A `String` accepts all that is written to it.
        let _ = self.write_text(&mut text, all);
        text
    }

    fn write_text(&self, out: &mut String, all: bool) -> fmt::Result {
        if let Some(stack) = &self.stack {
            stack.write(out, all)?;
        }
        if let Some(bodies) = &self.asynchronous {
            bodies.write(out, all)?;
        }
        for rule in &self.forbidden {
            rule.write(out, all)?;
        }
        if !self.unused.is_empty() {
            writeln!(out, "Exceptions that are not necessary now")?;
            for exception in &self.unused {
                writeln!(out, "  warning {exception}")?;
            }
            writeln!(out)?;
        }
        match self.broken() {
            0 => writeln!(out, "Result: all rules hold"),
            1 => writeln!(out, "Result: 1 fault"),
            count => writeln!(out, "Result: {count} faults"),
        }
    }

    /// Writes GitHub workflow commands, one for each fault.
    pub fn github(&self) -> String {
        let mut text = String::new();
        let mut line = |level: &str, title: &str, message: String| {
            // The runner reads these characters as the end of a value.
            let escape = |text: &str| {
                text.replace('%', "%25")
                    .replace('\r', "%0D")
                    .replace('\n', "%0A")
            };
            let title = escape(title).replace(':', "%3A").replace(',', "%2C");
            let _ = writeln!(text, "::{level} title={title}::{}", escape(&message));
        };
        if let Some(stack) = &self.stack {
            for frame in stack.frames.iter().filter(|frame| frame.broken) {
                line("error", "Stack frame", frame.to_string());
            }
            if stack.too_many_not_measured() {
                line("error", "Stack frames not measured", stack.not_measured());
            }
            let count = stack.without_exception().count();
            if count > 0 && !stack.too_many_not_measured() {
                let message = format!("{count} functions have no measure and no exception");
                line("notice", "Stack frames not measured", message);
            }
            if stack.not_read > 0 {
                let message = format!("{} bytes of code without a symbol", stack.not_read);
                line("notice", "Stack frames not measured", message);
            }
        }
        if let Some(bodies) = &self.asynchronous {
            for body in bodies.copied.iter().filter(|body| body.broken) {
                line("error", "Copied async body", body.to_string());
            }
            if let Some(message) = bodies.not_checked() {
                let level = if bodies.too_many_not_checked() {
                    "error"
                } else {
                    "notice"
                };
                line(level, "Async bodies not checked", message);
            }
        }
        for rule in &self.forbidden {
            for reference in &rule.references {
                if reference.reason.is_none() {
                    line("error", &rule.name, reference.to_string());
                }
            }
            if !rule.indirect.is_empty() {
                let count = rule.indirect.len();
                let message = format!("not checked: {count} indirect calls or jumps");
                line("notice", &rule.name, message);
            }
            if rule.not_read > 0 {
                let message = format!("not checked: {} bytes of code", rule.not_read);
                line("notice", &rule.name, message);
            }
        }
        for exception in &self.unused {
            line(
                "warning",
                "Exception that is not necessary",
                exception.to_string(),
            );
        }
        text
    }
}

/// Number of lines that the text shows without the option for all of them.
const SHORT: usize = 10;

fn more(out: &mut String, hidden: usize) -> fmt::Result {
    if hidden > 0 {
        writeln!(out, "  ... and {hidden} more, see --all")?;
    }
    Ok(())
}

fn mark(broken: bool, excepted: bool) -> &'static str {
    match (broken, excepted) {
        (true, _) => "error  ",
        (false, true) => "except ",
        (false, false) => "       ",
    }
}

fn because(reason: &Option<String>) -> String {
    reason
        .as_ref()
        .map_or(String::new(), |reason| format!(" (exception: {reason})"))
}

impl Stack {
    fn not_measured(&self) -> String {
        let count = self.without_exception().count();
        format!(
            "{count} functions have no measure and no exception, the limit is {}",
            self.not_measured_limit.unwrap_or(0)
        )
    }

    fn write(&self, out: &mut String, all: bool) -> fmt::Result {
        writeln!(
            out,
            "Stack frames: limit {} bytes, {} functions measured, {} not measured",
            self.limit,
            self.frames.len(),
            self.not_measured.len()
        )?;
        // The faults and the exceptions are the largest frames, but an
        // exception can hide a fault that is smaller.
        let mut hidden = 0;
        for (index, frame) in self.frames.iter().enumerate() {
            if !all && index >= SHORT && !frame.broken && frame.reason.is_none() {
                hidden += 1;
                continue;
            }
            let mark = mark(frame.broken, frame.reason.is_some());
            writeln!(out, "  {mark}{frame}{}", because(&frame.reason))?;
        }
        more(out, hidden)?;
        if self.too_many_not_measured() {
            writeln!(out, "  error  {}", self.not_measured())?;
        }
        let shown = if all { usize::MAX } else { SHORT };
        for function in self.not_measured.iter().take(shown) {
            writeln!(
                out,
                "  {}not measured: {} at {:#010x}: {}{}",
                mark(false, function.reason.is_some()),
                function.function,
                function.address,
                function.cause,
                because(&function.reason)
            )?;
        }
        more(out, self.not_measured.len().saturating_sub(shown))?;
        if self.not_read > 0 {
            writeln!(
                out,
                "  not checked: {} bytes of code without a symbol",
                self.not_read
            )?;
        }
        writeln!(out)
    }
}

impl fmt::Display for Frame {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{:>6} bytes  {}", self.size, self.function)?;
        if let (true, Some(limit)) = (self.broken, self.limit) {
            write!(formatter, ", the limit is {limit}")?;
        }
        if self.source == Source::StackSizes {
            write!(formatter, " [.stack_sizes]")?;
        }
        Ok(())
    }
}

impl Asynchronous {
    fn too_many_not_checked(&self) -> bool {
        self.not_checked_limit
            .is_some_and(|limit| self.not_checked.len() > limit as usize)
    }

    fn not_checked(&self) -> Option<String> {
        let example = self.not_checked.first()?;
        let mut message = format!(
            "{} Rust functions without debug information, for example {example}",
            self.not_checked.len()
        );
        if let (true, Some(limit)) = (self.too_many_not_checked(), self.not_checked_limit) {
            message.push_str(&format!(", the limit is {limit}"));
        }
        Some(message)
    }

    fn write(&self, out: &mut String, all: bool) -> fmt::Result {
        writeln!(
            out,
            "Copied async bodies: limit {} extra bytes, {} bodies, {} with more than one copy",
            self.limit,
            self.bodies,
            self.copied.len()
        )?;
        let mut hidden = 0;
        for (index, body) in self.copied.iter().enumerate() {
            if !all && index >= SHORT && !body.broken && body.reason.is_none() {
                hidden += 1;
                continue;
            }
            let mark = mark(body.broken, body.reason.is_some());
            writeln!(out, "  {mark}{body}{}", because(&body.reason))?;
            for copy in &body.copies {
                write!(
                    out,
                    "         {:>6} bytes at {:#010x}  {}",
                    copy.size, copy.address, copy.instance
                )?;
                match &copy.inlined_in {
                    Some(function) => writeln!(out, ", inlined in {function}")?,
                    None => writeln!(out)?,
                }
            }
        }
        more(out, hidden)?;
        if let Some(message) = self.not_checked() {
            let error = if self.too_many_not_checked() {
                "error  "
            } else {
                ""
            };
            writeln!(out, "  {error}not checked: {message}")?;
            if all {
                for function in &self.not_checked {
                    writeln!(out, "         {function}")?;
                }
            }
        }
        writeln!(out)
    }
}

impl fmt::Display for Copied {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:>6} extra bytes in {} copies of {} ({})",
            self.extra,
            self.copies.len(),
            self.function,
            self.location
        )
    }
}

impl Forbid {
    fn write(&self, out: &mut String, all: bool) -> fmt::Result {
        writeln!(
            out,
            "Forbidden references: {}: {} functions, {} references",
            self.name,
            self.functions,
            self.references.len()
        )?;
        for reference in &self.references {
            let mark = mark(reference.reason.is_none(), reference.reason.is_some());
            writeln!(out, "  {mark}{reference}{}", because(&reference.reason))?;
        }
        if !self.indirect.is_empty() {
            write!(
                out,
                "  not checked: {} indirect calls or jumps",
                self.indirect.len()
            )?;
            if all {
                for address in &self.indirect {
                    write!(out, " {address:#010x}")?;
                }
            }
            writeln!(out)?;
        }
        if self.not_read > 0 {
            writeln!(out, "  not checked: {} bytes of code", self.not_read)?;
        }
        writeln!(out)
    }
}

impl fmt::Display for Reference {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let verb = match self.kind {
            Kind::Call => "calls",
            Kind::Jump => "jumps to",
            Kind::Read => "reads",
            Kind::Write => "writes",
            Kind::Address => "makes the address of",
        };
        write!(
            formatter,
            "{} at {:#010x} {verb} {} at {:#010x}",
            self.function,
            self.at,
            self.name.as_deref().unwrap_or("memory"),
            self.target
        )?;
        if let Some(veneer) = &self.through {
            write!(formatter, " through {veneer}")?;
        }
        Ok(())
    }
}

impl fmt::Display for Exception {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: function {:?}", self.check, self.function)?;
        if let Some(target) = &self.target {
            write!(formatter, ", target {target:?}")?;
        }
        write!(formatter, ", reason: {}", self.reason)
    }
}
