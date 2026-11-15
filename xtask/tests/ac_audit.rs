//! Coverage audit tests (AC-QA-03).

mod common;

use xtask::ac_audit;

/// A test function for `name`; built at run time so this file's own source never cites the fake criteria.
fn test_fn(name: &str) -> String {
    format!("#[test]\nfn ac_{name}() {{}}\n")
}

const SPEC_TABLE: &str = "| ID | Criterion |\n|---|---|\n| AC-XYZ-01 | first |\n| AC-XYZ-02 | second |\n";

#[test]
fn ac_qa_03_audit_fails_strict_when_a_criterion_has_no_test() {
    let dir = common::fresh_dir("ac_audit_uncovered").expect("fresh dir");
    common::write(&dir, "docs/spec/x.md", SPEC_TABLE).expect("write fixture");
    common::write(&dir, "crates/a/src/lib.rs", &test_fn("xyz_01_first_works")).expect("write fixture");
    let report = ac_audit::audit(&dir).expect("audit");
    assert_eq!(report.uncovered().into_iter().collect::<Vec<_>>(), ["AC-XYZ-02"]);
    assert!(report.passes(false));
    assert!(!report.passes(true));
}

#[test]
fn ac_qa_03_audit_fails_on_a_test_citing_an_unknown_criterion() {
    let dir = common::fresh_dir("ac_audit_unknown").expect("fresh dir");
    common::write(&dir, "docs/spec/x.md", SPEC_TABLE).expect("write fixture");
    common::write(&dir, "tests/t.rs", &test_fn("xyz_09_ghost")).expect("write fixture");
    let report = ac_audit::audit(&dir).expect("audit");
    assert_eq!(report.unknown.into_iter().collect::<Vec<_>>(), ["AC-XYZ-09"]);
}

#[test]
fn ac_qa_03_audit_passes_strict_when_every_criterion_is_covered() {
    let dir = common::fresh_dir("ac_audit_covered").expect("fresh dir");
    common::write(&dir, "docs/spec/x.md", SPEC_TABLE).expect("write fixture");
    common::write(
        &dir,
        "crates/a/src/lib.rs",
        &(test_fn("xyz_01_a") + &test_fn("xyz_02_b")),
    )
    .expect("write fixture");
    assert!(ac_audit::audit(&dir).expect("audit").passes(true));
}

const RETIRED_TABLE: &str = "| ID | Criterion |\n|---|---|\n| AC-XYZ-01 | first |\n| AC-XYZ-02 | **Retired** — removed by D-1 (was: second). |\n";

/// A retired row is defined but needs no test, so strict passes without one.
#[test]
fn ac_qa_03_audit_needs_no_test_for_a_retired_criterion() {
    let dir = common::fresh_dir("ac_audit_retired").expect("fresh dir");
    common::write(&dir, "docs/spec/x.md", RETIRED_TABLE).expect("write fixture");
    common::write(&dir, "crates/a/src/lib.rs", &test_fn("xyz_01_a")).expect("write fixture");
    let report = ac_audit::audit(&dir).expect("audit");
    assert_eq!(report.retired.iter().collect::<Vec<_>>(), ["AC-XYZ-02"]);
    assert!(report.uncovered().is_empty());
    assert!(report.passes(true));
}

/// A test that cites a retired criterion fails the audit, as one citing an unknown criterion does.
#[test]
fn ac_qa_03_audit_fails_on_a_test_citing_a_retired_criterion() {
    let dir = common::fresh_dir("ac_audit_cites_retired").expect("fresh dir");
    common::write(&dir, "docs/spec/x.md", RETIRED_TABLE).expect("write fixture");
    common::write(
        &dir,
        "crates/a/src/lib.rs",
        &(test_fn("xyz_01_a") + &test_fn("xyz_02_b")),
    )
    .expect("write fixture");
    let report = ac_audit::audit(&dir).expect("audit");
    assert_eq!(report.cites_retired.iter().collect::<Vec<_>>(), ["AC-XYZ-02"]);
    assert!(report.unknown.is_empty());
    assert!(!report.passes(false));
}

/// Only a `#[test]` function counts (D-139): an id in a doc comment, a block comment, a string or a raw string, or a
/// helper `fn ac_…` with no `#[test]`, covers nothing, while further attributes and qualifiers (`pub(crate) async`) don't
/// hide the function, and an escaped quote (`'\''`) ends its character literal.
/// The fake functions are in string literals here, so the audit of this repository doesn't see them either.
#[test]
fn ac_qa_03_audit_counts_test_functions_only() {
    let dir = common::fresh_dir("ac_audit_test_functions_only").expect("fresh dir");
    common::write(&dir, "docs/spec/x.md", SPEC_TABLE).expect("write fixture");
    let not_tests = "/// #[test]\n/// fn ac_xyz_09_in_a_doc_comment() {}\n\
                     /* #[test]\nfn ac_xyz_09_in_a_block_comment() {} */\n\
                     fn ac_xyz_09_a_helper() {}\n\
                     const S: &str = \"#[test]\\nfn ac_xyz_09_in_a_string() {}\";\n\
                     const R: &str = r#\"\n#[test]\nfn ac_xyz_09_in_a_raw_string() {}\n\"#;\n\
                     const Q: char = '\"';\n\
                     const E: [char; 2] = ['\\'','\"'];\n";
    let tests = "#[test]\n#[allow(unused)]\n#[cfg(unix)]\nfn ac_xyz_01_behind_more_attributes() {}\n\
                 #[test]\npub(crate) async fn ac_xyz_02_qualified() {}\n\
                 #[test]\npub unsafe fn ac_xyz_03_qualified() {}\n";
    common::write(&dir, "crates/a/src/lib.rs", &format!("{not_tests}{tests}")).expect("write fixture");
    let report = ac_audit::audit(&dir).expect("audit");
    assert_eq!(
        report.covered.into_iter().collect::<Vec<_>>(),
        ["AC-XYZ-01", "AC-XYZ-02"]
    );
    assert_eq!(report.unknown.into_iter().collect::<Vec<_>>(), ["AC-XYZ-03"]);
}

/// An ignored test covers its criterion only in a perf file `cargo xtask gate` runs; anywhere else, where nothing runs
/// it, it is an error naming the file and the test (D-139).
#[test]
fn ac_qa_03_audit_counts_an_ignored_test_only_in_a_gate_perf_file() {
    let dir = common::fresh_dir("ac_audit_ignored").expect("fresh dir");
    common::write(&dir, "docs/spec/x.md", SPEC_TABLE).expect("write fixture");
    let ignored = |name: &str| format!("#[test]\n#[ignore = \"slow\"]\nfn ac_{name}() {{}}\n");
    common::write(&dir, "crates/velme-ir/tests/perf.rs", &ignored("xyz_01_timed")).expect("write fixture");
    common::write(&dir, "crates/a/tests/perf.rs", &ignored("xyz_02_not_a_gate_crate")).expect("write fixture");
    common::write(&dir, "crates/velme-ir/tests/t.rs", &ignored("xyz_02_not_perf")).expect("write fixture");
    // `#[ignore]` before `#[test]` is the same function's; it doesn't reach the next one.
    let before = "#[ignore]\n#[test]\nfn ac_xyz_03_ignore_first() {}\n#[test]\nfn ac_xyz_02_plain() {}\n";
    common::write(&dir, "crates/velme-ir/tests/u.rs", before).expect("write fixture");
    let report = ac_audit::audit(&dir).expect("audit");
    assert_eq!(report.covered.iter().collect::<Vec<_>>(), ["AC-XYZ-01", "AC-XYZ-02"]);
    let ignored: Vec<(String, String)> = report
        .ignored
        .iter()
        .map(|(file, test)| (file.to_string_lossy().replace('\\', "/"), test.clone()))
        .collect();
    assert_eq!(
        ignored,
        [
            (
                "crates/a/tests/perf.rs".to_owned(),
                "ac_xyz_02_not_a_gate_crate".to_owned()
            ),
            ("crates/velme-ir/tests/t.rs".to_owned(), "ac_xyz_02_not_perf".to_owned()),
            (
                "crates/velme-ir/tests/u.rs".to_owned(),
                "ac_xyz_03_ignore_first".to_owned()
            ),
        ]
    );
    assert!(!report.passes(false));
}

/// D-139's spec-first exception: a pending criterion may stay uncovered under strict.
#[test]
fn ac_qa_03_audit_lets_a_pending_criterion_stay_uncovered() {
    let dir = common::fresh_dir("ac_audit_pending").expect("fresh dir");
    common::write(&dir, "docs/spec/x.md", SPEC_TABLE).expect("write fixture");
    common::write(&dir, "crates/a/src/lib.rs", &test_fn("xyz_01_a")).expect("write fixture");
    common::write(&dir, "xtask/ac-pending.txt", "# comment\nAC-XYZ-02 P9z  # later\n").expect("write fixture");
    let report = ac_audit::audit(&dir).expect("audit");
    assert_eq!(report.pending.iter().collect::<Vec<_>>(), ["AC-XYZ-02"]);
    assert!(report.uncovered_not_pending().is_empty());
    assert!(report.passes(true));
}

/// A pending criterion that has a test, or that no table defines, fails until its line is removed.
#[test]
fn ac_qa_03_audit_fails_on_a_stale_pending_line() {
    let dir = common::fresh_dir("ac_audit_pending_stale").expect("fresh dir");
    common::write(&dir, "docs/spec/x.md", SPEC_TABLE).expect("write fixture");
    common::write(
        &dir,
        "crates/a/src/lib.rs",
        &(test_fn("xyz_01_a") + &test_fn("xyz_02_b")),
    )
    .expect("write fixture");
    common::write(&dir, "xtask/ac-pending.txt", "AC-XYZ-02 P9z\nAC-XYZ-07 P9z\n").expect("write fixture");
    let report = ac_audit::audit(&dir).expect("audit");
    assert_eq!(report.pending_covered.iter().collect::<Vec<_>>(), ["AC-XYZ-02"]);
    assert_eq!(report.pending_unknown.iter().collect::<Vec<_>>(), ["AC-XYZ-07"]);
    assert!(!report.passes(false));
}
