//! Stack frames.

use nanolint::report::{Source, Stack};

use crate::fixtures::{committed, each};

fn frame<'stack>(stack: &'stack Stack, function: &str) -> &'stack nanolint::report::Frame {
    let mut found = stack
        .frames
        .iter()
        .filter(|frame| frame.function == function);
    let frame = found
        .next()
        .unwrap_or_else(|| panic!("no frame for {function}"));
    assert!(found.next().is_none(), "two frames for {function}");
    frame
}

fn not_measured(stack: &Stack) -> Vec<&str> {
    let mut names: Vec<&str> = stack
        .not_measured
        .iter()
        .map(|function| function.function.as_str())
        .collect();
    names.sort_unstable();
    names
}

#[test]
fn finds_the_large_frame() {
    each(|architecture| {
        let report = architecture.check("stack", "stack");
        assert_eq!(report.broken(), 1);
        let stack = report.stack.unwrap();
        let broken: Vec<_> = stack.frames.iter().filter(|frame| frame.broken).collect();
        assert_eq!(broken.len(), 1);
        let deep = broken[0];
        assert_eq!(deep.function, "deep");
        assert_eq!(deep.limit, Some(1024));
        assert_eq!(deep.source, Source::Code);
        // The largest frame is first.
        assert_eq!(stack.frames[0].function, "deep");

        let shallow = frame(&stack, "shallow");
        assert!(!shallow.broken);
        // The arrays have 2000 and 32 bytes. The rest is for saved registers.
        assert!((2000..2100).contains(&deep.size), "{}", deep.size);
        assert!((32..100).contains(&shallow.size), "{}", shallow.size);
        if committed() {
            assert_eq!(
                (deep.size, shallow.size),
                (architecture.deep, architecture.shallow)
            );
        }
        assert_eq!(not_measured(&stack), ["dynamic"]);
    });
}

#[test]
fn measures_assembly() {
    each(|architecture| {
        let stack = architecture.check("assembly", "stack").stack.unwrap();
        let measured: Vec<(&str, u32)> = stack
            .frames
            .iter()
            .filter(|frame| frame.function != "_start")
            .map(|frame| (frame.function.as_str(), frame.size))
            .collect();
        assert_eq!(measured, architecture.assembly);
        for frame in &stack.frames {
            let section = frame.function == "only_in_section";
            assert_eq!(frame.source == Source::StackSizes, section);
        }
    });
}

#[test]
fn says_what_it_did_not_measure() {
    each(|architecture| {
        let stack = architecture.check("assembly", "stack").stack.unwrap();
        assert_eq!(not_measured(&stack), ["grows_in_loop", "switches_stack"]);
        for function in &stack.not_measured {
            let expected = match function.function.as_str() {
                "grows_in_loop" => "the stack grows in a loop",
                _ => "the stack pointer gets an unknown value",
            };
            assert!(function.cause.starts_with(expected), "{}", function.cause);
        }

        let output = architecture.run("assembly", "stack", &[]);
        assert_eq!(output.code, 0);
        for name in ["grows_in_loop", "switches_stack"] {
            assert!(output.out.contains(&format!("not measured: {name} at 0x")));
        }
    });
}

#[test]
fn limits_the_functions_without_a_measure() {
    each(|architecture| {
        // The image has two such functions.
        for (limit, broken) in [(0, 1), (1, 1), (2, 0)] {
            let rules = format!("[stack]\nlimit = 1024\nnot-measured-limit = {limit}");
            let report = architecture.try_check("assembly", &rules).unwrap();
            assert_eq!(report.broken(), broken, "limit {limit}");
        }
        // An exception takes one of them out of the count.
        let rules = "[stack]\nlimit = 1024\nnot-measured-limit = 1\n[[stack.exception]]\n\
                     function = \"grows_in_loop\"\nreason = \"At most two turns\"";
        assert!(architecture.try_check("assembly", rules).unwrap().passed());
    });
}

#[test]
fn the_limit_is_permitted() {
    each(|architecture| {
        let size = architecture.check("stack", "stack").stack.unwrap().frames[0].size;
        for (limit, passed) in [(size, true), (size - 1, false)] {
            let rules = format!("[stack]\nlimit = {limit}");
            let report = architecture.try_check("stack", &rules).unwrap();
            assert_eq!(report.passed(), passed, "limit {limit}");
        }
    });
}

#[test]
fn exceptions_permit_the_faults() {
    each(|architecture| {
        let report = architecture.check("stack", "stack-exceptions");
        assert!(report.passed());
        let stack = report.stack.unwrap();
        let deep = frame(&stack, "deep");
        assert_eq!(deep.limit, Some(2100));
        assert_eq!(deep.reason.as_deref(), Some("The buffer is necessary"));
        assert_eq!(
            stack.not_measured[0].reason.as_deref(),
            Some("The caller gives at most 64 bytes")
        );
        // `shallow` is below the general limit, thus its exception is not necessary.
        let unused: Vec<_> = report
            .unused
            .iter()
            .map(|exception| (exception.check.as_str(), exception.function.as_str()))
            .collect();
        assert_eq!(unused, [("stack", "shallow")]);
        assert!(frame(&stack, "shallow").reason.is_none());
    });
}

#[test]
fn an_exception_has_its_own_limit() {
    each(|architecture| {
        let report = architecture.check("stack", "stack-exception-too-small");
        assert_eq!(report.broken(), 1);
        let stack = report.stack.unwrap();
        let deep = frame(&stack, "deep");
        assert!(deep.broken);
        assert_eq!(deep.limit, Some(1999));
        assert!(report.unused.is_empty());
        let output = architecture.run("stack", "stack-exception-too-small", &[]);
        assert_eq!(output.code, 1);
        assert!(output.out.contains("deep, the limit is 1999"));
    });
}
