//! Copies of `async` bodies.

use crate::fixtures::{committed, each};

const TRANSFER: &str = "asynchronous::transfer::{async_fn#0}";

#[test]
fn finds_the_copied_body() {
    each(|architecture| {
        let report = architecture.check("asynchronous", "asynchronous");
        assert_eq!(report.broken(), 1);
        let bodies = report.asynchronous.unwrap();
        // `transfer` and `single`.
        assert_eq!(bodies.bodies, 2);
        // All the closures have debug information.
        assert!(bodies.not_checked.is_empty(), "{:?}", bodies.not_checked);
        assert_eq!(bodies.copied.len(), 1);
        let transfer = &bodies.copied[0];
        assert!(transfer.broken);
        assert_eq!(transfer.function, TRANSFER);
        let location = transfer.location.replace('\\', "/");
        let (file, line) = location.rsplit_once(':').unwrap();
        assert!(file.ends_with("src/bin/asynchronous.rs"), "{file}");
        let source = include_str!("../../../../tools/fixtures/src/bin/asynchronous.rs");
        let line = source.lines().nth(line.parse::<usize>().unwrap() - 1);
        assert!(line.unwrap().starts_with("async fn transfer"));

        let sizes: Vec<u32> = transfer.copies.iter().map(|copy| copy.size).collect();
        assert_eq!(sizes.len(), 2);
        assert!(sizes[0] >= sizes[1] && sizes[1] > 0);
        // The smaller copy is the one that is not necessary.
        assert_eq!(transfer.extra, sizes[1]);
        assert_ne!(transfer.copies[0].address, transfer.copies[1].address);
        if committed() {
            assert_eq!(sizes, architecture.transfer);
        }
    });
}

#[test]
fn an_ordinary_closure_is_not_asynchronous() {
    each(|architecture| {
        // The image has two copies of `ordinary`, which contains a closure.
        let stack = architecture.check("asynchronous", "stack").stack.unwrap();
        let copies = stack
            .frames
            .iter()
            .filter(|frame| frame.function.contains("ordinary"))
            .count();
        assert_eq!(copies, 2);
        let bodies = architecture
            .check("asynchronous", "asynchronous")
            .asynchronous
            .unwrap();
        for body in &bodies.copied {
            assert!(!body.function.contains("ordinary"), "{}", body.function);
        }
    });
}

#[test]
fn the_limit_is_permitted() {
    each(|architecture| {
        let bodies = architecture
            .check("asynchronous", "asynchronous")
            .asynchronous
            .unwrap();
        let extra = bodies.copied[0].extra;
        for (limit, passed) in [(extra, true), (extra - 1, false)] {
            let rules = format!("[async]\nlimit = {limit}");
            let report = architecture.try_check("asynchronous", &rules).unwrap();
            assert_eq!(report.passed(), passed, "limit {limit}");

            let rules = format!(
                "[async]\nlimit = 0\n[[async.exception]]\nfunction = \"{TRANSFER}\"\n\
                 limit = {limit}\nreason = \"The two buses are different\""
            );
            let report = architecture.try_check("asynchronous", &rules).unwrap();
            assert_eq!(report.passed(), passed, "exception with the limit {limit}");
            assert!(report.unused.is_empty());
        }
    });
}

#[test]
fn exceptions_permit_the_copies() {
    each(|architecture| {
        let report = architecture.check("asynchronous", "asynchronous-exceptions");
        assert!(report.passed());
        assert_eq!(
            report.asynchronous.unwrap().copied[0].reason.as_deref(),
            Some("The two buses are different")
        );
        let unused: Vec<_> = report
            .unused
            .iter()
            .map(|exception| (exception.check.as_str(), exception.function.as_str()))
            .collect();
        assert_eq!(unused, [("async", "*::single::{async_fn#0}")]);
    });
}

#[test]
fn debug_information_is_necessary() {
    each(|architecture| {
        let output = architecture.run("stack", "asynchronous", &[]);
        assert_eq!(output.code, 2);
        assert!(output.out.is_empty());
        assert!(
            output.error.contains("no debug information"),
            "{}",
            output.error
        );
    });
}
