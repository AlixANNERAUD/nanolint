//! The program: output formats and exit codes.

use std::process::Command;

use serde_json::Value;

use crate::fixtures::{PROGRAM, configuration_path, each, run};

/// Image, configuration, and number of faults.
const FAULTS: [(&str, &str, u64); 3] = [
    ("stack", "stack", 1),
    ("asynchronous", "asynchronous", 1),
    ("forbidden", "forbidden", 3),
];

#[test]
fn a_correct_image_passes() {
    each(|architecture| {
        let rules = architecture.with_addresses("complete");
        let output = architecture.run("correct", &rules, &[]);
        assert_eq!(output.code, 0, "{}{}", output.out, output.error);
        assert!(output.out.ends_with("Result: all rules hold\n"));
        assert!(output.error.is_empty());

        // The rules applied to something.
        let report = architecture.check("correct", &rules);
        assert!(!report.stack.unwrap().frames.is_empty());
        assert_eq!(report.asynchronous.unwrap().bodies, 1);
        assert_eq!(report.forbidden[0].functions, 1);

        let output = architecture.run("correct", &rules, &["--format", "github"]);
        assert_eq!((output.code, output.out.as_str()), (0, ""));
    });
}

#[test]
fn a_fault_gives_the_exit_code_one() {
    each(|architecture| {
        for (image, rules, faults) in FAULTS {
            let rules = match rules {
                "forbidden" => architecture.with_addresses(rules),
                _ => rules.to_string(),
            };
            for format in ["text", "json", "github"] {
                let output = architecture.run(image, &rules, &["--format", format]);
                assert_eq!(output.code, 1, "{image} {format}: {}", output.error);
                assert!(output.error.is_empty());
                let count = match format {
                    "text" => output.out.matches("\n  error  ").count(),
                    "github" => output.out.matches("::error title=").count(),
                    _ => {
                        let json: Value = serde_json::from_str(&output.out).unwrap();
                        json["broken"].as_u64().unwrap() as usize
                    }
                };
                assert_eq!(count as u64, faults, "{image} {format}");
            }
        }
    });
}

fn keys(value: &Value) -> Vec<&str> {
    let mut keys: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    keys
}

/// A change of these fields breaks the programs that read the report. It
/// needs a new number in `schema`.
#[test]
fn json_has_the_documented_fields() {
    each(|architecture| {
        let json = |image: &str, rules: &str| -> Value {
            let output = architecture.run(image, rules, &["--format", "json"]);
            serde_json::from_str(&output.out).unwrap()
        };

        let report = json("stack", "stack-exceptions");
        assert_eq!(
            keys(&report),
            [
                "async",
                "broken",
                "forbidden",
                "passed",
                "schema",
                "stack",
                "unused_exceptions"
            ]
        );
        assert_eq!(report["schema"], 1);
        assert_eq!(report["passed"], true);
        assert_eq!(report["broken"], 0);
        assert!(report["async"].is_null());
        assert_eq!(report["forbidden"], Value::Array(Vec::new()));
        let stack = &report["stack"];
        assert_eq!(
            keys(stack),
            [
                "frames",
                "limit",
                "not_measured",
                "not_measured_limit",
                "not_read"
            ]
        );
        assert_eq!(stack["limit"], 1024);
        assert_eq!(stack["not_measured_limit"], 0);
        let frame = &stack["frames"][0];
        assert_eq!(
            keys(frame),
            [
                "address", "broken", "function", "limit", "reason", "size", "source"
            ]
        );
        assert_eq!(frame["function"], "deep");
        assert_eq!(frame["source"], "code");
        assert_eq!(frame["reason"], "The buffer is necessary");
        assert_eq!(
            keys(&stack["not_measured"][0]),
            ["address", "cause", "function", "reason"]
        );
        let unused = &report["unused_exceptions"][0];
        assert_eq!(keys(unused), ["check", "function", "reason", "target"]);
        assert_eq!(unused["function"], "shallow");

        let report = json("asynchronous", "asynchronous");
        assert_eq!(report["passed"], false);
        assert!(report["stack"].is_null());
        assert_eq!(
            keys(&report["async"]),
            [
                "bodies",
                "copied",
                "limit",
                "not_checked",
                "not_checked_limit"
            ]
        );
        let body = &report["async"]["copied"][0];
        assert_eq!(
            keys(body),
            [
                "broken", "copies", "extra", "function", "limit", "location", "reason"
            ]
        );
        assert_eq!(
            keys(&body["copies"][0]),
            ["address", "inlined_in", "instance", "size"]
        );

        let report = json("forbidden", &architecture.with_addresses("forbidden"));
        let rule = &report["forbidden"][0];
        assert_eq!(
            keys(rule),
            ["functions", "indirect", "name", "not_read", "references"]
        );
        let mut kinds = Vec::new();
        for reference in rule["references"].as_array().unwrap() {
            assert_eq!(
                keys(reference),
                [
                    "at", "function", "kind", "name", "reason", "target", "through"
                ]
            );
            kinds.push(reference["kind"].as_str().unwrap());
        }
        kinds.sort_unstable();
        assert_eq!(kinds, ["address", "call", "read"]);
    });
}

#[test]
fn github_annotations_have_the_right_format() {
    each(|architecture| {
        let output = architecture.run("stack", "stack-exceptions", &["-f", "github"]);
        assert_eq!(output.code, 0);
        assert_eq!(
            output.out,
            "::warning title=Exception that is not necessary::stack: function \"shallow\", \
             reason: This frame was large before\n"
        );

        let output = architecture.run("stack", "stack", &["-f", "github"]);
        let size = architecture.check("stack", "stack").stack.unwrap().frames[0].size;
        assert_eq!(
            output.out,
            format!(
                "::error title=Stack frame::{size:>6} bytes  deep, the limit is 1024\n\
                 ::notice title=Stack frames not measured::\
                 1 functions have no measure and no exception\n"
            )
        );
    });
}

#[test]
fn github_annotations_escape_the_configuration() {
    each(|architecture| {
        let rules = architecture.with_addresses("escapes");
        let output = architecture.run("forbidden", &rules, &["-f", "github"]);
        assert_eq!(output.code, 1);
        // One line for each fault, the indirect call, and the exception.
        let lines: Vec<&str> = output.out.lines().collect();
        assert_eq!(lines.len(), 5, "{}", output.out);
        for line in &lines[..3] {
            assert!(
                line.starts_with("::error title=flash%3A 100%25%2C no%0D%0Acache::"),
                "{line}"
            );
        }
        assert_eq!(
            lines[3],
            "::notice title=flash%3A 100%25%2C no%0D%0Acache::\
             not checked: 1 indirect calls or jumps"
        );
        assert_eq!(
            lines[4],
            "::warning title=Exception that is not necessary::flash: 100%25, no%0D%0Acache: \
             function \"absent\", reason: 50%25: one,%0D%0A::error::two"
        );
    });
}

#[test]
fn the_option_all_writes_the_complete_lists() {
    each(|architecture| {
        let rules = architecture.with_addresses("forbidden");
        let short = architecture.run("forbidden", &rules, &[]);
        let complete = architecture.run("forbidden", &rules, &["--all"]);
        assert!(
            short
                .out
                .contains("not checked: 1 indirect calls or jumps\n")
        );
        let address = architecture.check("forbidden", &rules).forbidden[0].indirect[0];
        let line = format!("not checked: 1 indirect calls or jumps {address:#010x}\n");
        assert!(complete.out.contains(&line));
    });
}

#[test]
fn reads_nanolint_toml_by_default() {
    let directory = configuration_path("default/nanolint");
    each(|architecture| {
        let output = run(Command::new(PROGRAM)
            .current_dir(directory.parent().unwrap())
            .arg(std::path::absolute(architecture.path("stack")).unwrap()));
        // The limit of this file is 1, and `shallow` is above it too.
        assert_eq!(output.code, 1, "{}", output.error);
        assert!(output.out.starts_with("Stack frames: limit 1 bytes"));
        assert!(output.out.contains("shallow, the limit is 1\n"));
    });
}

#[test]
fn help_and_version_are_not_faults() {
    for option in ["--help", "-h"] {
        let output = run(Command::new(PROGRAM).arg(option));
        assert_eq!(output.code, 0);
        assert!(output.out.contains("Usage: nanolint [OPTIONS] IMAGE"));
    }
    for option in ["--version", "-V"] {
        let output = run(Command::new(PROGRAM).arg(option));
        assert_eq!(output.code, 0);
        assert_eq!(
            output.out,
            concat!("nanolint ", env!("CARGO_PKG_VERSION"), "\n")
        );
    }
}

/// The report is lost if the disk is full, thus this is not a success.
#[test]
#[cfg(target_os = "linux")]
fn a_report_that_cannot_be_written_is_an_error() {
    each(|architecture| {
        let full = std::fs::File::create("/dev/full").unwrap();
        let status = Command::new(PROGRAM)
            .arg("--configuration")
            .arg(configuration_path(&architecture.with_addresses("complete")))
            .arg(architecture.path("correct"))
            .stdout(full)
            .status();
        assert_eq!(status.unwrap().code(), Some(2));
    });
}
