//! Compares an image with the rules.

use std::collections::{BTreeMap, BTreeSet};

use crate::Error;
use crate::asynchronous::{self, Found};
use crate::config::{Area, Configuration, Forbidden, ForbiddenException, StackException};
use crate::decode::Architecture;
use crate::image::{Function, Image};
use crate::report::{
    Asynchronous, Copied, Copy, Exception, Forbid, Frame, NotMeasured, Reference, Report, Source,
    Stack,
};
use crate::walk::{Walk, Walker};

/// Most references that one rule reports. More of them do not help.
const REFERENCES: usize = 1 << 16;

/// Checks an ELF image against the rules of a configuration.
///
/// The error means that the check was not possible. A broken rule is not an
/// error: see [`Report::passed`].
pub fn check(image: &[u8], configuration: &Configuration) -> Result<Report, Error> {
    let image = Image::parse(image)?;
    if image.functions.is_empty() {
        return Err(Error::new(
            "the image has no function symbols. Do not strip it before the check".into(),
        ));
    }
    let mut walker = Walker::new(&image)?;
    let mut report = Report::default();

    if let Some(rules) = &configuration.stack {
        report.stack = Some(stack(&image, &mut walker, rules, &mut report.unused)?);
    }
    if let Some(rules) = &configuration.r#async {
        let found =
            asynchronous::find(&image, rules.not_checked_limit.is_some())?.ok_or_else(|| {
                Error::new(
                    "the image has no debug information, and the check of async bodies needs it. \
                 Set `debug = true` in the Cargo profile"
                        .into(),
                )
            })?;
        report.asynchronous = Some(copies(found, rules, &mut report.unused));
    }
    for rule in &configuration.forbidden {
        let result = forbidden(&image, &mut walker, rule, &mut report.unused)?;
        report.forbidden.push(result);
    }
    Ok(report)
}

/// The exceptions of one table, and which of them were necessary.
struct Exceptions<'rules, Rule> {
    rules: &'rules [Rule],
    used: Vec<bool>,
}

impl<'rules, Rule> Exceptions<'rules, Rule> {
    fn new(rules: &'rules [Rule]) -> Self {
        Self {
            rules,
            used: vec![false; rules.len()],
        }
    }

    /// The first exception that matches. It is then necessary.
    fn find(&mut self, matches: impl Fn(&Rule) -> bool) -> Option<&'rules Rule> {
        let position = self.rules.iter().position(matches)?;
        self.used[position] = true;
        self.rules.get(position)
    }

    fn unused(&self) -> impl Iterator<Item = &'rules Rule> {
        self.rules
            .iter()
            .zip(&self.used)
            .filter(|(_, used)| !**used)
            .map(|(rule, _)| rule)
    }
}

/// The limit for one size, and the exception that gives it. Only the first
/// exception that matches applies. It is necessary if the size is above the usual
/// limit, or if its own limit is lower.
fn limit<'rules>(
    exceptions: &mut Exceptions<'rules, StackException>,
    usual: u32,
    size: u32,
    matches: impl Fn(&StackException) -> bool,
) -> (Option<u32>, Option<&'rules StackException>) {
    let Some(position) = exceptions.rules.iter().position(matches) else {
        return (Some(usual), None);
    };
    let exception = &exceptions.rules[position];
    if size <= usual && exception.limit.is_none_or(|limit| limit >= usual) {
        return (Some(usual), None);
    }
    exceptions.used[position] = true;
    (exception.limit, Some(exception))
}

fn is_function(rule: &StackException, name: &str, symbol: &str) -> bool {
    rule.function.matches(name) || rule.function.matches(symbol)
}

fn stack<'image, 'data>(
    image: &'image Image<'data>,
    walker: &mut Walker<'image, 'data>,
    rules: &crate::config::Stack,
    unused: &mut Vec<Exception>,
) -> Result<Stack, Error> {
    let mut exceptions = Exceptions::new(&rules.exceptions);
    let mut frames = Vec::new();
    let mut not_measured = Vec::new();
    let mut literals = BTreeSet::new();
    walker.start_check();
    for function in &image.functions {
        let walk = walker.walk(function, &|_, _| false)?;
        literals.extend(&walk.literals);
        let section = image.stack_sizes.get(&function.address).copied();
        let measured = match (walk.frame, section) {
            (Ok(code), Some(section)) if section > code => Ok((section, Source::StackSizes)),
            (Ok(code), _) => Ok((code, Source::Code)),
            (Err(_), Some(section)) => Ok((section, Source::StackSizes)),
            (Err(reason), None) => Err(reason),
        };
        let name = function.name.clone();
        let find = |rule: &StackException| is_function(rule, &name, function.symbol);
        match measured {
            Ok((size, source)) => {
                let (limit, exception) = limit(&mut exceptions, rules.limit, size, find);
                frames.push(Frame {
                    function: name,
                    address: function.address,
                    size,
                    source,
                    limit,
                    broken: limit.is_some_and(|limit| size > limit),
                    reason: exception.map(|exception| exception.reason.0.clone()),
                });
            }
            Err(reason) => {
                let exception = exceptions.find(find);
                not_measured.push(NotMeasured {
                    function: name,
                    address: function.address,
                    cause: reason.to_string(),
                    reason: exception.map(|exception| exception.reason.0.clone()),
                });
            }
        }
    }
    frames.sort_by(|left, right| {
        (right.size, &left.function, left.address).cmp(&(left.size, &right.function, right.address))
    });
    unused.extend(exceptions.unused().map(|rule| Exception {
        check: "stack".into(),
        function: rule.function.0.clone(),
        target: None,
        reason: rule.reason.0.clone(),
    }));
    Ok(Stack {
        limit: rules.limit,
        not_measured_limit: rules.not_measured_limit,
        frames,
        not_measured,
        not_read: not_covered(image, &[(0, u32::MAX)], &literals),
    })
}

fn copies(
    found: Found,
    rules: &crate::config::Asynchronous,
    unused: &mut Vec<Exception>,
) -> Asynchronous {
    let mut exceptions = Exceptions::new(&rules.exceptions);
    let count = found.bodies.len();
    let mut copied = Vec::new();
    for mut body in found.bodies {
        if body.copies.len() < 2 {
            continue;
        }
        body.copies
            .sort_by_key(|copy| (std::cmp::Reverse(copy.size), copy.address));
        // One copy is necessary. The largest one is not an extra cost.
        let extra = body.copies[1..]
            .iter()
            .fold(0u32, |sum, copy| sum.saturating_add(copy.size));
        let find = |rule: &StackException| rule.function.matches(&body.name);
        let (limit, exception) = limit(&mut exceptions, rules.limit, extra, find);
        copied.push(Copied {
            function: body.name,
            location: body.location,
            extra,
            limit,
            broken: limit.is_some_and(|limit| extra > limit),
            reason: exception.map(|exception| exception.reason.0.clone()),
            copies: body
                .copies
                .into_iter()
                .map(|copy| Copy {
                    address: copy.address,
                    size: copy.size,
                    inlined_in: copy.inlined_in,
                    instance: copy.instance,
                })
                .collect(),
        });
    }
    copied.sort_by(|left, right| {
        (right.extra, &left.function, &left.location).cmp(&(
            left.extra,
            &right.function,
            &right.location,
        ))
    });
    unused.extend(exceptions.unused().map(|rule| Exception {
        check: "async".into(),
        function: rule.function.0.clone(),
        target: None,
        reason: rule.reason.0.clone(),
    }));
    Asynchronous {
        limit: rules.limit,
        bodies: count,
        not_checked: found.not_checked,
        not_checked_limit: rules.not_checked_limit,
        copied,
    }
}

/// The addresses of an area. An entry that finds nothing is an error, because
/// a rule with a wrong name would never fail.
fn resolve(image: &Image<'_>, rule: &Forbidden, area: &Area) -> Result<Vec<(u32, u32)>, Error> {
    let mut ranges: Vec<(u32, u32)> = area
        .ranges
        .iter()
        .map(|range| (*range.0.start(), *range.0.end()))
        .collect();
    for pattern in &area.sections {
        let before = ranges.len();
        ranges.extend(
            image
                .sections
                .iter()
                .filter(|section| pattern.matches(&section.name))
                .map(|section| (section.address, section.address + (section.size - 1))),
        );
        if ranges.len() == before {
            return Err(Error::new(format!(
                "the rule {:?} names the section {:?}, which is not in the image",
                rule.name.0, pattern.0
            )));
        }
    }
    // Merges the ranges, so that a search is fast.
    ranges.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::new();
    for (first, last) in ranges {
        match merged.last_mut() {
            Some((_, end)) if first <= end.saturating_add(1) => *end = last.max(*end),
            _ => merged.push((first, last)),
        }
    }
    Ok(merged)
}

fn overlaps(ranges: &[(u32, u32)], first: u32, last: u32) -> bool {
    let next = ranges.partition_point(|(_, end)| *end < first);
    ranges.get(next).is_some_and(|(start, _)| *start <= last)
}

fn forbidden<'image, 'data>(
    image: &'image Image<'data>,
    walker: &mut Walker<'image, 'data>,
    rule: &Forbidden,
    unused: &mut Vec<Exception>,
) -> Result<Forbid, Error> {
    let from = resolve(image, rule, &rule.from)?;
    let to = resolve(image, rule, &rule.to)?;
    let functions: Vec<&Function<'_>> = image
        .functions
        .iter()
        .filter(|function| {
            let last = function.address + function.size.saturating_sub(1);
            overlaps(&from, function.address, last)
        })
        .collect();
    if functions.is_empty() {
        return Err(Error::new(format!(
            "the rule {:?} applies to no function: `from` has no code with a symbol",
            rule.name.0
        )));
    }

    // The veneers of the linker, with the address that each one jumps to. A
    // report about the caller is more useful than one about the veneer.
    let veneers: BTreeMap<u32, (&str, u32)> = functions
        .iter()
        .filter_map(|function| walker.veneer(function.address))
        .filter(|(_, target)| overlaps(&to, *target, *target))
        .map(|(function, target)| (function.address, (function.name.as_str(), target)))
        .collect();
    let filter = |first: u32, last: u32| {
        overlaps(&to, first, last) || (first == last && veneers.contains_key(&(first & !1)))
    };

    let mut exceptions = Exceptions::new(&rule.exceptions);
    let mut result = Forbid {
        name: rule.name.0.clone(),
        functions: functions.len(),
        references: Vec::new(),
        indirect: Vec::new(),
        not_read: 0,
    };
    let mut called: BTreeSet<u32> = BTreeSet::new();
    let mut from_veneers = Vec::new();
    let mut literals: BTreeSet<u32> = BTreeSet::new();
    walker.start_check();
    for function in functions {
        let walk = walker.walk(function, &filter)?;
        result.not_read = result.not_read.saturating_add(walk.skipped);
        result.indirect.extend(walk.indirect.iter().copied());
        literals.extend(&walk.literals);
        let veneer = veneers.get(&function.address).map(|(_, target)| *target);
        for reference in references(image, function, &walk, &veneers) {
            if veneer.is_some_and(|target| target | 1 == reference.reference.target | 1) {
                from_veneers.push((function.address, reference));
                continue;
            }
            if let Some(veneer) = reference.veneer {
                called.insert(veneer);
            }
            accept(
                image,
                &mut result.references,
                &mut exceptions,
                function,
                reference,
            )?;
        }
    }
    result.not_read = result
        .not_read
        .saturating_add(not_covered(image, &from, &literals));
    // A veneer that no direct call uses is still a way out.
    for (address, reference) in from_veneers {
        if !called.contains(&address) {
            if let Some(function) = image.function(address) {
                accept(
                    image,
                    &mut result.references,
                    &mut exceptions,
                    function,
                    reference,
                )?;
            }
        }
    }
    result
        .references
        .sort_by_key(|reference| (reference.at, reference.target));
    result.indirect.sort_unstable();
    result.indirect.dedup();
    unused.extend(exceptions.unused().map(|exception| Exception {
        check: rule.name.0.clone(),
        function: exception.function.0.clone(),
        target: exception.target.as_ref().map(|target| target.0.clone()),
        reason: exception.reason.0.clone(),
    }));
    Ok(result)
}

/// A reference with the names that the report needs.
struct Named {
    reference: Reference,
    veneer: Option<u32>,
}

fn references(
    image: &Image<'_>,
    function: &Function<'_>,
    walk: &Walk,
    veneers: &BTreeMap<u32, (&str, u32)>,
) -> Vec<Named> {
    // One line for each target and use, at the first instruction.
    let mut seen = BTreeSet::new();
    let mut named = Vec::new();
    for reference in &walk.references {
        let veneer = veneers.get_key_value(&(reference.target & !1));
        let target = veneer.map_or(reference.target, |(_, (_, target))| *target);
        if !seen.insert((reference.kind, target)) {
            continue;
        }
        named.push(Named {
            veneer: veneer.map(|(address, _)| *address),
            reference: Reference {
                function: function.name.clone(),
                at: reference.at & !u32::from(image.architecture.step() == 2),
                kind: reference.kind,
                target,
                name: image.name(target),
                through: veneer.map(|(_, (name, _))| (*name).to_string()),
                reason: None,
            },
        });
    }
    named
}

fn accept(
    image: &Image<'_>,
    references: &mut Vec<Reference>,
    exceptions: &mut Exceptions<'_, ForbiddenException>,
    function: &Function<'_>,
    named: Named,
) -> Result<(), Error> {
    if references.len() >= REFERENCES {
        return Err(Error::new("too many forbidden references".into()));
    }
    let mut reference = named.reference;
    let address = format!("{:#010x}", reference.target);
    let symbol = image.symbol(reference.target);
    let exception = exceptions.find(|rule| {
        let same_function =
            rule.function.matches(&function.name) || rule.function.matches(function.symbol);
        let same_target = rule.target.as_ref().is_none_or(|target| {
            target.matches(&address)
                || reference
                    .name
                    .as_ref()
                    .is_some_and(|name| target.matches(name))
                || symbol.is_some_and(|symbol| target.matches(symbol))
        });
        same_function && same_target
    });
    reference.reason = exception.map(|exception| exception.reason.0.clone());
    references.push(reference);
    Ok(())
}

/// Counts the bytes of the executable sections in `from` that no symbol
/// covers. The walk does not read them. Padding does not count, and the literal
/// pools that the code read do not count.
fn not_covered(image: &Image<'_>, from: &[(u32, u32)], literals: &BTreeSet<u32>) -> u32 {
    let mut total = 0u32;
    for section in image.sections.iter().filter(|section| section.executable) {
        let end = u64::from(section.address) + section.data.len() as u64;
        let mut functions = image
            .functions
            .iter()
            .skip(
                image
                    .functions
                    .partition_point(|function| function.address < section.address),
            )
            .peekable();
        let mut position = u64::from(section.address);
        while position < end {
            let gap = match functions.peek() {
                Some(function) if u64::from(function.address) < end => u64::from(function.address),
                _ => end,
            };
            while position < gap {
                // An Xtensa function can end at an odd address. Read to the next
                // even one, and not into the next function.
                let after = gap.min((position | 1) + 1);
                let start = u64::from(section.address);
                let rest = &section.data[(position - start) as usize..(gap - start) as usize];
                if image.architecture == Architecture::Xtensa {
                    if let Some(nop) = XTENSA_NOPS.iter().find(|nop| rest.starts_with(nop)) {
                        position += nop.len() as u64;
                        continue;
                    }
                }
                let word = &rest[..(after - position) as usize];
                let address = position as u32;
                let literal = literals.range(..=address).next_back();
                if !is_padding(word)
                    && overlaps(from, address, address)
                    && !image.is_data(address)
                    && literal.is_none_or(|literal| address - literal >= 4)
                {
                    total = total.saturating_add(word.len() as u32);
                }
                position += word.len() as u64;
            }
            let Some(function) = functions.next() else {
                break;
            };
            position = position.max(u64::from(function.address) + u64::from(function.size));
        }
    }
    total
}

/// `nop` and `nop.n`, which the assembler puts between two functions.
const XTENSA_NOPS: [&[u8]; 2] = [&[0xf0, 0x20, 0x00], &[0x3d, 0xf0]];

/// Zeros, the `nop` instructions of Arm and RISC-V, and the trap instruction that LLD uses.
fn is_padding(word: &[u8]) -> bool {
    matches!(
        word,
        [0, 0] | [0x00, 0xbf] | [0x01, 0x00] | [0xc0, 0x46] | [0xd4, 0xd4] | [0]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlaps_includes_both_ends() {
        let ranges = [(10, 20), (30, 30)];
        for (first, last, expected) in [
            (0, 9, false),
            (0, 10, true),
            (20, 20, true),
            (21, 29, false),
            (21, 30, true),
            (30, 30, true),
            (31, u32::MAX, false),
            (0, u32::MAX, true),
        ] {
            assert_eq!(overlaps(&ranges, first, last), expected, "{first}..{last}");
        }
    }
}
