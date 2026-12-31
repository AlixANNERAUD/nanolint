//! References to forbidden addresses.

use nanolint::report::Kind;

use crate::fixtures::each;

#[test]
fn finds_the_references() {
    each(|architecture| {
        let rules = architecture.with_addresses("forbidden");
        let report = architecture.check("forbidden", &rules);
        assert_eq!(report.broken(), 3);
        let rule = &report.forbidden[0];
        let mut references: Vec<_> = rule
            .references
            .iter()
            .map(|reference| {
                (
                    reference.function.as_str(),
                    reference.kind,
                    reference.name.as_deref(),
                )
            })
            .collect();
        references.sort_unstable();
        assert_eq!(
            references,
            [
                ("calls", Kind::Call, Some("in_flash")),
                ("looks_up", Kind::Address, Some("TABLE")),
                ("reads", Kind::Read, Some("TABLE")),
            ]
        );
        for reference in &rule.references {
            let veneer = architecture.veneer && reference.function == "calls";
            assert_eq!(reference.through.is_some(), veneer);
        }
        let target = |function: &str| {
            rule.references
                .iter()
                .find(|reference| reference.function == function)
                .unwrap()
                .target
        };
        // `reads` uses the entry number three.
        assert_eq!(target("reads"), target("looks_up") + 12);
        // The call in `pointer`. No tool can know its target.
        assert_eq!(rule.indirect.len(), 1);
        // No symbol covers the literal pools, but the tool read them.
        assert_eq!(rule.not_read, 0);
    });
}

#[test]
fn exceptions_permit_the_references() {
    each(|architecture| {
        let rules = architecture.with_addresses("forbidden-exceptions");
        let report = architecture.check("forbidden", &rules);
        assert!(report.passed());
        assert_eq!(report.forbidden[0].references.len(), 3);
        for reference in &report.forbidden[0].references {
            assert_eq!(
                reference.reason.as_deref(),
                Some("Runs before the cache is off")
            );
        }
        let unused: Vec<_> = report
            .unused
            .iter()
            .map(|exception| {
                (
                    exception.check.as_str(),
                    exception.function.as_str(),
                    exception.target.as_deref(),
                )
            })
            .collect();
        assert_eq!(unused, [("flash", "looks_up", Some("in_flash"))]);
    });
}

#[test]
fn an_exception_is_for_one_target() {
    each(|architecture| {
        let rules = architecture.with_addresses("forbidden");
        let rules = crate::fixtures::text(&rules)
            + "[[forbidden.exception]]\nfunction = \"calls\"\ntarget = \"TABLE\"\nreason = \"a\"";
        let report = architecture.try_check("forbidden", &rules).unwrap();
        assert_eq!(report.broken(), 3);
        assert_eq!(report.unused.len(), 1);
    });
}

/// Some functions of this image have no size or no type in the symbol table.
/// Their code must not be missing from the check.
#[test]
fn reads_the_code_of_incomplete_symbols() {
    each(|architecture| {
        let section = match architecture.addresses {
            "esp32" => ".flash.text",
            _ => ".text",
        };
        let rules = format!(
            "[[forbidden]]\nname = \"a\"\nfrom.sections = [\"{section}\"]\nto.ranges = [\"0..4\"]"
        );
        let report = architecture.try_check("assembly", &rules).unwrap();
        assert_eq!(report.forbidden[0].not_read, 0);
    });
}
