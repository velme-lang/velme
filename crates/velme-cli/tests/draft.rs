//! The draft reader and `velme check` agree (`compiler/23` R-DRAFT-04): both run the same checks in the same order.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;
use velme_synth::draft::{Draft, HEADER, ItemId, Reason, Refusal, assemble, read};
use velme_test_support::{repo, velme_command};

/// The error codes and places `velme check` reports for `source`, in a project of its own.
fn check(dir: &Path, source: &str) -> Vec<(String, usize, usize)> {
    std::fs::write(dir.join("draft.velme"), source).expect("source");
    let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
        .args(["check", "--json", "draft.velme"])
        .current_dir(dir)
        .output()
        .expect("velme runs");
    let report: Value = serde_json::from_slice(&out.stdout).expect("one JSON document");
    let found: Vec<_> = report["diagnostics"]
        .as_array()
        .expect("diagnostics")
        .iter()
        .filter(|d| d["severity"] == "error")
        .map(|d| {
            let at = |key: &str| usize::try_from(d["span"][key].as_u64().expect("a place")).expect("a place");
            (d["code"].as_str().expect("a code").to_owned(), at("line"), at("column"))
        })
        .collect();
    assert_eq!(out.status.success(), found.is_empty(), "{report}");
    found
}

/// The refusals that are diagnostic codes, or `None` if a draft rule is among them.
fn codes(refusals: &[Refusal]) -> Option<BTreeSet<(String, usize, usize)>> {
    let code = |r: &Refusal| match r.reason {
        Reason::Code(code) => Some((code.as_str().to_owned(), r.line, r.column)),
        Reason::Rule(_) => None,
    };
    refusals.iter().map(code).collect()
}

fn files(dir: &Path, ending: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).expect("a directory") {
        let path = entry.expect("an entry").path();
        if path.is_dir() {
            found.extend(files(&path, ending));
        } else if path.extension().is_some_and(|e| e == ending) {
            found.push(path);
        }
    }
    found.sort();
    found
}

/// Whatever the user confirmed of `draft` in a possible order, `velme check` accepts it.
fn check_every_step(dir: &Path, draft: &Draft) {
    let mut confirmed: BTreeSet<ItemId> = BTreeSet::new();
    for item in &draft.items {
        confirmed.insert(item.id);
        let step = assemble(draft, &confirmed, &Default::default(), &[]).expect("assembled");
        assert_eq!(check(dir, &step.source), [], "{}", step.source);
        assert!(
            step.diagnostics
                .iter()
                .all(|d| d.finding.code.severity() != velme_diagnostics::Severity::Error)
        );
    }
}

/// AC-DRAFT-07, and AC-DRAFT-14's half that a goal without a confirmed example passes.
#[test]
fn ac_draft_07_the_reader_and_velme_check_agree() {
    let dir = tempfile::tempdir().expect("a directory");
    let dir = dir.path();
    std::fs::write(dir.join("velme.toml"), "").expect("a project");

    // What the reader accepts passes, whole and at every step of confirming it.
    for path in files(&repo("tests/golden/draft/accept"), "txt") {
        let reply = std::fs::read_to_string(&path).expect("a reply");
        let draft = read(&reply, None, None).expect("a draft");
        let start = reply.find(HEADER).expect("the header");
        let end = reply[start..].find("```").map_or(reply.len(), |end| start + end);
        assert_eq!(check(dir, &reply[start..end]), [], "{}", path.display());
        check_every_step(dir, &draft);
    }

    // What `velme check` refuses is refused with the same codes at the same places.
    let mut refused = 0;
    for path in files(&repo("tests/golden/draft/reject"), "txt") {
        let reply = std::fs::read_to_string(&path).expect("a reply");
        let refusals = read(&reply, None, None).expect_err("a refusal");
        let Some(codes) = codes(&refusals) else { continue };
        let start = reply.find(HEADER).expect("the header");
        let above = reply[..start].matches('\n').count();
        let body = reply[start..].strip_suffix("```\n").expect("one block");
        let checked = check(dir, body)
            .into_iter()
            .map(|(code, line, column)| (code, line + above, column));
        assert_eq!(checked.collect::<BTreeSet<_>>(), codes, "{}", path.display());
        refused += 1;
    }
    assert!(refused >= 5, "{refused}");

    // The examples as `velme/0.4` programs: one that passes is accepted or breaks a draft rule, and nothing else.
    let mut accepted = 0;
    for path in files(&repo("examples"), "velme") {
        let source = std::fs::read_to_string(&path).expect("an example");
        let body: String = source
            .lines()
            .filter(|line| !line.starts_with("language:"))
            .map(|line| format!("{line}\n"))
            .collect();
        let source = format!("{HEADER}\n{body}");
        let checked: BTreeSet<_> = check(dir, &source).into_iter().collect();
        match read(&source, None, None) {
            Ok(_) => {
                assert!(checked.is_empty(), "{}: {checked:?}", path.display());
                accepted += 1;
            }
            Err(refusals) => match codes(&refusals) {
                Some(codes) => assert_eq!(codes, checked, "{}", path.display()),
                None => assert!(checked.is_empty(), "{}: {checked:?}", path.display()),
            },
        }
    }
    assert!(accepted >= 8, "{accepted}");
}
