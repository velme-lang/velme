//! `velme build` on the scripted provider (`tooling/40` §2, `compiler/22` R-SYNTH-05): the whole flow from identity to
//! lock, through the binary. Needs the `test-provider` feature, which the gate turns on (D-94).
#![cfg(feature = "test-provider")]
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::fs;
use std::path::{Path, PathBuf};
use velme_diagnostics::Code;
use velme_test_support::velme_command;

use serde_json::{Value, json};

const SOURCE: &str = "language: velme/0.3

goal Double(n: Number) -> Number:
    plan: \"Double it.\"
    examples:
        - Double(2) == 4

goal AddOne(n: Number) -> Number:
    plan: \"Add one.\"
    examples:
        - AddOne(1) == 2

goal Both(n: Number) -> Number:
    call:
        d = Double(n)
        result = AddOne(d)
";

struct Out {
    stdout: String,
    stderr: String,
    code: i32,
}

fn project(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cli-build").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("project directory");
    fs::write(dir.join("game.velme"), SOURCE).expect("source");
    fs::write(dir.join("velme.toml"), "[synthesis]\nreply_format = \"ir-json\"\n").expect("velme.toml");
    dir
}

/// A reply holding the body `n <op> k` (D-103).
fn reply(op: &str, k: i64) -> String {
    let number = json!({"t": "Number"});
    json!({"body": {"kind": "binary", "op": op, "left": {"kind": "input", "name": "n"},
                    "right": {"kind": "literal", "type": number, "value": k}}})
    .to_string()
}

fn double() -> String {
    reply("mul", 2)
}

fn add_one() -> String {
    reply("add", 1)
}

/// Writes a script of replies, as JSON strings (`tooling/40` §5.2).
fn script(dir: &Path, replies: &[String]) -> PathBuf {
    let path = dir.join("script.json");
    fs::write(&path, serde_json::to_string(replies).expect("json")).expect("script");
    path
}

fn velme(dir: &Path, args: &[&str], script: Option<&Path>) -> Out {
    velme_with(dir, args, script, &[])
}

/// `velme` with `envs` set. The user's own provider settings are removed first, so no test can reach a real provider.
fn velme_with(dir: &Path, args: &[&str], script: Option<&Path>, envs: &[(&str, &str)]) -> Out {
    let mut command = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"));
    command
        .args(args)
        .current_dir(dir)
        .env_remove("NO_COLOR")
        .env_remove("VELME_SYNTH_SCRIPT")
        .env_remove("VELME_SYNTH_RECORD")
        .env_remove("VELME_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("VELME_MODEL")
        .envs(envs.iter().copied());
    if let Some(script) = script {
        command.env("VELME_SYNTH_SCRIPT", script);
    }
    let out = command.output().expect("velme runs");
    Out {
        stdout: String::from_utf8(out.stdout).expect("utf-8"),
        stderr: String::from_utf8(out.stderr).expect("utf-8"),
        code: out.status.code().expect("an exit code"),
    }
}

fn artifacts(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir.join(".velme/artifacts"))
        .map(|d| {
            d.filter_map(Result::ok)
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names
}

fn contract_document(out: &Out, code: i32) -> Value {
    assert_eq!(out.code, code, "{}\n{}", out.stdout, out.stderr);
    assert!(out.stderr.is_empty(), "{}", out.stderr);
    let document = serde_json::from_str(&out.stdout).expect("JSON");
    velme_test_support::schema::assert_cli_envelope(&document);
    document
}

fn assert_example_contradiction(document: &Value, source: &str, example: &str) {
    let diagnostics = document["diagnostics"].as_array().expect("diagnostics");
    assert_eq!(diagnostics.len(), 1, "{document}");
    let diagnostic = &diagnostics[0];
    assert_eq!(diagnostic["code"], "VL0506");
    let start = diagnostic["span"]["start"].as_u64().expect("start") as usize;
    let end = diagnostic["span"]["end"].as_u64().expect("end") as usize;
    assert!(source[start..end].contains(example), "{diagnostic}");
}

#[test]
fn ac_chk_21_examples_contradict_checks_or_each_other_before_synthesis() {
    let dir = project("example-contradictions");
    let path = dir.join("game.velme");
    let leaf = "language: velme/0.3\n\ngoal Identity(n: Number) -> Number:\n    plan: \"Return n.\"\n";
    let source = format!(
        "{leaf}    check:\n        - result == n\n    examples:\n        - Identity(1) == 1\n        - Identity(1.0) == 1\n"
    );
    let check = |source| {
        fs::write(&path, source).expect("source");
        velme(&dir, &["check", "game.velme", "--json"], None)
    };
    assert_eq!(contract_document(&check(&source), 0)["status"], "ok");
    let false_check = source
        .replace("Identity(1) == 1", "Identity(1) == 2")
        .replace("        - Identity(1.0) == 1\n", "");
    assert_example_contradiction(
        &contract_document(&check(&false_check), 1),
        &false_check,
        "Identity(1) == 2",
    );
    // P6x review finding 4: the verifier treats arithmetic errors as failed checks.
    let arithmetic = format!("{leaf}    check:\n        - 1 / result > 0\n    examples:\n        - Identity(0) == 0\n");
    let document = contract_document(&check(&arithmetic), 1);
    assert_example_contradiction(&document, &arithmetic, "Identity(0) == 0");
    let label = document["diagnostics"][0]["labels"][0]["text"]
        .as_str()
        .expect("check label");
    assert!(label.contains("divide 1 by 0"), "{document}");
    let duplicates = source
        .replace("result == n", "result >= 0")
        .replace("Identity(1.0) == 1", "Identity(1.0) == 2");
    assert_example_contradiction(
        &contract_document(&check(&duplicates), 1),
        &duplicates,
        "Identity(1.0) == 2",
    );

    let build = |source, replies: &[String]| {
        fs::write(&path, source).expect("source");
        velme(
            &dir,
            &["build", "game.velme", "--provider", "scripted", "--json"],
            Some(&script(&dir, replies)),
        )
    };
    assert_eq!(
        contract_document(&build(leaf, &[reply("add", 0)]), 0)["summary"]["calls"],
        1
    );
    let before = fs::read(dir.join("velme.lock")).expect("lock");
    let composite = format!(
        "{leaf}\ngoal Parent(n: Number) -> Number:\n    call:\n        got = Identity(n)\n    plan: \"Return the call result.\"\n    check:\n        - result == got\n    examples:\n        - Parent(1) == 2\n"
    );
    let duplicates = format!(
        "{}        - Parent(1.0) == 3\n",
        composite.replace("result == got", "result >= got")
    );
    for (source, example) in [(&composite, "Parent(1) == 2"), (&duplicates, "Parent(1.0) == 3")] {
        let document = contract_document(&build(source, &[reply("add", 1)]), 1);
        assert_example_contradiction(&document, source, example);
        assert_eq!(document["summary"]["calls"], 0, "{document}");
        assert_eq!(document["notices"], json!([]), "{document}");
        assert_eq!(fs::read(dir.join("velme.lock")).expect("lock"), before);
    }
}

#[test]
fn composite_example_preflight_skips_only_checks_using_unbuilt_calls() {
    let dir = project("example-available-binding");
    let path = dir.join("game.velme");
    let leaf = "language: velme/0.3\n\ngoal Identity(n: Number) -> Number:\n    plan: \"Return n.\"\n";
    let build = |source, replies: &[String]| {
        fs::write(&path, source).expect("source");
        velme(
            &dir,
            &["build", "game.velme", "--provider", "scripted", "--json"],
            Some(&script(&dir, replies)),
        )
    };
    contract_document(&build(leaf, &[reply("add", 0)]), 0);
    let composite = format!(
        "{leaf}\ngoal Missing(n: Number) -> Number:\n    plan: \"Return n plus one.\"\n\ngoal Parent(n: Number) -> Number:\n    call:\n        unknown = Missing(n)\n        known = Identity(n)\n    plan: \"Return the first call.\"\n    check:\n        - result == unknown\n        - result == known\n    examples:\n        - Parent(1) == 2\n"
    );
    let local = json!({"body": {"kind": "local", "name": "unknown"}}).to_string();
    let replies = &[add_one(), local];
    let refused = contract_document(&build(&composite, replies), 1);
    assert_example_contradiction(&refused, &composite, "Parent(1) == 2");
    assert_eq!(refused["summary"]["calls"], 0);
    // P6x review finding 1: the false left operand decides the check before it reads the absent local.
    let short_circuit = composite.replace(
        "- result == unknown\n        - result == known",
        "- result == known and result == unknown",
    );
    let refused = contract_document(&build(&short_circuit, replies), 1);
    assert_example_contradiction(&refused, &short_circuit, "Parent(1) == 2");
    assert_eq!(refused["summary"]["calls"], 0);

    // P6x review finding 3: a later gate error leaves the already-resolved local available to the check.
    let broken_gate = composite
        .replace(
            "        unknown = Missing(n)\n        known = Identity(n)",
            "        known = Identity(n)\n        when known / (known - 1) > 0:\n            unknown = Missing(n)",
        )
        .replace("        - result == unknown\n", "");
    let refused = contract_document(&build(&broken_gate, replies), 1);
    assert_example_contradiction(&refused, &broken_gate, "Parent(1) == 2");
    assert_eq!(refused["summary"]["calls"], 0);

    let consistent = composite.replace("        - result == known\n", "");
    assert_eq!(
        contract_document(&build(&consistent, replies), 0)["summary"]["calls"],
        2
    );
}

#[test]
fn p6x_gate_r1_independent_bindings_reach_preflight_checks() {
    let dir = project("p6x-gate-r1-independent");
    let path = dir.join("game.velme");
    let leaf = "language: velme/0.3\n\ngoal Identity(n: Number) -> Number:\n    plan: \"Return n.\"\n";
    let args = &["build", "game.velme", "--provider", "scripted", "--json"];
    fs::write(
        dir.join("velme.toml"),
        "[synthesis]\nreply_format = \"ir-json\"\nmax_retries = 0\n",
    )
    .expect("config");
    fs::write(&path, leaf).expect("source");
    contract_document(&velme(&dir, args, Some(&script(&dir, &[reply("add", 0)]))), 0);
    let bad_gate = "        when n / n > 0:\n            broken = Identity(n)\n";
    let known = "        known = Identity(n)\n";
    for (calls, check, with_items) in [
        (format!("{bad_gate}{known}"), "result == known", false),
        (format!("{known}{bad_gate}"), "result == known", false),
        (
            format!("{bad_gate}        seed = Identity(n)\n        known = Identity(seed)\n"),
            "result == known",
            false,
        ),
        (
            format!(
                "{bad_gate}        when true:\n            seed = Identity(n)\n            known = Identity(seed)\n        otherwise:\n            seed = Identity(n)\n            known = Identity(seed)\n"
            ),
            "result == known",
            false,
        ),
        (
            format!("{bad_gate}        known = for x in xs: Identity(x)\n"),
            "result == sum(known)",
            true,
        ),
    ] {
        let (params, example) = if with_items {
            ("n: Number, xs: List<Number>", "Parent(0, [0, 1, 2]) == 1")
        } else {
            ("n: Number", "Parent(0) == 1")
        };
        let source = format!(
            "{leaf}\ngoal Parent({params}) -> Number:\n    call:\n{calls}    plan: \"Return zero.\"\n    check:\n        - {check}\n    examples:\n        - {example}\n"
        );
        fs::write(&path, &source).expect("source");
        let out = velme(&dir, args, Some(&script(&dir, &[reply("add", 0)])));
        let document: Value = serde_json::from_str(&out.stdout).expect("JSON");
        assert_eq!(document["diagnostics"][0]["code"], "VL0506", "{source}\n{document}");
        assert_eq!(out.code, 1, "{document}");
        assert!(out.stderr.is_empty(), "{}", out.stderr);
        velme_test_support::schema::assert_cli_envelope(&document);
        assert_example_contradiction(&document, &source, example);
        assert_eq!(document["summary"]["calls"], 0);
    }
}

#[test]
fn p6x_gate_r1_bindings_that_use_the_failed_gate_still_skip() {
    let dir = project("p6x-gate-r1-dependent");
    let path = dir.join("game.velme");
    let leaf = "language: velme/0.3\n\ngoal Identity(n: Number) -> Number:\n    plan: \"Return n.\"\n";
    let args = &["build", "game.velme", "--provider", "scripted", "--json"];
    fs::write(
        dir.join("velme.toml"),
        "[synthesis]\nreply_format = \"ir-json\"\nmax_retries = 0\n",
    )
    .expect("config");
    fs::write(&path, leaf).expect("source");
    contract_document(&velme(&dir, args, Some(&script(&dir, &[reply("add", 0)]))), 0);

    let source = format!(
        "{leaf}\ngoal Parent(n: Number) -> Number:\n    call:\n        when n / n > 0:\n            gated = Identity(n)\n        otherwise:\n            gated = Identity(n)\n        known = Identity(gated)\n    plan: \"Return known.\"\n    check:\n        - result == known\n    examples:\n        - Parent(0) == 1\n"
    );
    fs::write(&path, &source).expect("source");
    let local = json!({"body": {"kind": "local", "name": "known"}}).to_string();
    let document = contract_document(&velme(&dir, args, Some(&script(&dir, &[local]))), 2);
    assert_eq!(document["diagnostics"], json!([]), "{document}");
    let diagnostics = document["results"][1]["diagnostics"].as_array().expect("diagnostics");
    assert_eq!(diagnostics.len(), 1, "{document}");
    assert_eq!(diagnostics[0]["code"], "VL0403", "{document}");
    assert!(
        diagnostics[0]["message"]
            .as_str()
            .expect("message")
            .contains("divide 0 by 0"),
        "{document}"
    );
    assert_eq!(document["summary"]["calls"], 1, "{document}");
}

fn composite_example_check_fuel_fixture() -> (PathBuf, String, String) {
    let dir = project("p6x-gate-r2-composite");
    let cost = ["sum(range(10000))"; 6].join(" + ");
    let check = format!("{cost} > 0 and result == unknown");
    let source = format!(
        "language: velme/0.3\n\ngoal Leaf(n: Number) -> Number:\n    plan: \"Return n.\"\n\ngoal Parent(n: Number) -> Number:\n    budget cpu=1ms\n    call:\n        unknown = Leaf(n)\n    plan: \"Return unknown.\"\n    check:\n        - {check}\n        - result == 0\n    examples:\n        - Parent(1) == 1\n"
    );
    fs::write(dir.join("game.velme"), &source).expect("source");
    (dir, source, check)
}

#[test]
fn p6x_gate_r2_composite_example_check_runs_out_of_fuel_before_synthesis() {
    let (dir, source, check) = composite_example_check_fuel_fixture();
    let args = &["build", "game.velme", "--provider", "scripted", "--json"];
    let document = contract_document(&velme(&dir, args, Some(&script(&dir, &[]))), 3);
    assert_eq!(document["summary"]["calls"], 0, "{document}");
    let diagnostics = document["diagnostics"].as_array().expect("diagnostics");
    assert_eq!(diagnostics.len(), 1, "{document}");
    let exhausted = &diagnostics[0];
    assert_eq!(exhausted["code"], Code::BudgetExceeded.as_str());
    let start = exhausted["span"]["start"].as_u64().expect("start") as usize;
    let end = exhausted["span"]["end"].as_u64().expect("end") as usize;
    assert_eq!(&source[start..end], check, "{exhausted}");
}

#[test]
fn test_selected_goal_reports_its_missing_lock_before_unselected_source_checks() {
    let (dir, _, _) = composite_example_check_fuel_fixture();
    let args = ["test", "game.velme", "--goal", "Leaf", "--json", "--locked"];
    for args in [&args[..], &args[..args.len() - 1]] {
        let document = contract_document(&velme(&dir, args, None), 4);
        let results = document["results"].as_array().expect("results");
        assert_eq!(results.len(), 1, "{document}");
        assert_eq!(results[0]["goal"], "Leaf", "{document}");
        let diagnostics = results[0]["diagnostics"].as_array().expect("diagnostics");
        assert_eq!(diagnostics.len(), 1, "{document}");
        assert_eq!(diagnostics[0]["code"], Code::LockStale.as_str(), "{document}");
    }
}

#[test]
fn p6x_gate_f1_short_circuit_reaches_locked_otherwise() {
    let dir = project("p6x-gate-f1-short-circuit");
    let path = dir.join("game.velme");
    let leaf = "language: velme/0.3\n\ngoal Identity(n: Number) -> Number:\n    plan: \"Return n.\"\n";
    let args = &["build", "game.velme", "--provider", "scripted", "--json"];
    fs::write(&path, leaf).expect("source");
    contract_document(&velme(&dir, args, Some(&script(&dir, &[reply("add", 0)]))), 0);

    let source = format!(
        "{leaf}\ngoal Missing(n: Number) -> Number:\n    plan: \"Return n plus one.\"\n\ngoal Parent(n: Number) -> Number:\n    call:\n        unknown = Missing(n)\n        when false and unknown > 0:\n            got = Missing(n)\n        otherwise:\n            got = Identity(n)\n    plan: \"Return got.\"\n    check:\n        - result == got\n    examples:\n        - Parent(1) == 2\n"
    );
    let replies = [add_one(), json!({"body": {"kind": "local", "name": "got"}}).to_string()];
    let provider = velme_synth::Scripted::replies(replies.clone());
    let report = velme_runtime::build(
        &velme_runtime::BuildInput {
            mode: velme_runtime::Mode::Build,
            program: &velme_test_support::program(&source),
            source: &source,
            project: &dir,
            file: "game.velme",
            backend: Some(&provider),
            options: velme_synth::SynthOptions::default(),
            run: velme_runtime::Options::default(),
        },
        &mut || {},
    );
    assert!(provider.requests().is_empty());
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].code,
        velme_diagnostics::Code::ExampleContradictsCheck
    );

    fs::write(&path, &source).expect("source");
    let document = contract_document(&velme(&dir, args, Some(&script(&dir, &replies))), 1);
    assert_example_contradiction(&document, &source, "Parent(1) == 2");
    assert_eq!(document["summary"]["calls"], 0);
}

#[test]
fn p6x_gate_f1_empty_for_does_not_read_the_unbuilt_argument() {
    let dir = project("p6x-gate-f1-empty-for");
    for calls in [
        "        unknown = Missing(n)\n        got = for x in xs: Missing(unknown)",
        "        when true:\n            unknown = Missing(n)\n            got = for x in xs: Missing(unknown)\n        otherwise:\n            unknown = Missing(n)\n            got = for x in xs: Missing(unknown)",
    ] {
        let source = format!(
            "language: velme/0.3\n\ngoal Missing(n: Number) -> Number:\n    plan: \"Return n plus one.\"\n\ngoal Parent(n: Number, xs: List<Number>) -> Number:\n    call:\n{calls}\n    plan: \"Return the length of got.\"\n    check:\n        - result == length(got)\n    examples:\n        - Parent(1, []) == 1\n"
        );
        fs::write(dir.join("game.velme"), &source).expect("source");
        let out = velme(
            &dir,
            &["build", "game.velme", "--provider", "scripted", "--json"],
            Some(&script(&dir, &[add_one()])),
        );
        let document = contract_document(&out, 1);
        assert_example_contradiction(&document, &source, "Parent(1, []) == 1");
        assert_eq!(document["summary"]["calls"], 0);
    }
}

#[test]
fn p6x_gate_f2_large_expected_list_passes_composite_preflight() {
    use velme_test_support::ir_json::{builtin, literal, local};

    let dir = project("p6x-gate-f2-large-expected-list");
    let path = dir.join("game.velme");
    let leaf = "language: velme/0.3\n\ngoal Make() -> List<Number>:\n    plan: \"Return the first 1001 numbers starting at zero.\"\n";
    let args = &["build", "game.velme", "--provider", "scripted", "--json"];
    let count = 1_001;
    let make_reply = json!({"body": builtin("range", &[literal(count)])}).to_string();
    fs::write(&path, leaf).expect("source");
    contract_document(&velme(&dir, args, Some(&script(&dir, &[make_reply]))), 0);

    let expected = (0..count).map(|item| item.to_string()).collect::<Vec<_>>().join(", ");
    let source = format!(
        "{leaf}\ngoal Parent() -> List<Number>:\n    call:\n        got = Make()\n    plan: \"Return got.\"\n    check:\n        - result == got\n    examples:\n        - Parent() == [{expected}]\n"
    );
    fs::write(&path, source).expect("source");
    let reply = json!({"body": local("got")}).to_string();
    let document = contract_document(&velme(&dir, args, Some(&script(&dir, &[reply]))), 0);
    assert_eq!(document["summary"]["calls"], 1);
}

#[test]
fn skipped_unbuilt_binding_check_does_not_exhaust_later_checks() {
    let dir = project("example-skipped-check-fuel");
    let path = dir.join("game.velme");
    let identity = "language: velme/0.3\n\ngoal Identity(n: Number) -> Number:\n    plan: \"Return n.\"\n";
    let build = |source: &str, replies: &[String]| {
        fs::write(&path, source).expect("source");
        velme(
            &dir,
            &["build", "game.velme", "--provider", "scripted", "--json"],
            Some(&script(&dir, replies)),
        )
    };
    contract_document(&build(identity, &[reply("add", 0)]), 0);
    let cost = "sum(range(10000)) + sum(range(10000)) + sum(range(10000))";
    let local = json!({"body": {"kind": "local", "name": "unknown"}}).to_string();
    // Either check fits by itself. Together they exhaust CPU or memory, depending on the budget.
    for budget in ["cpu=1ms", "cpu=10ms memory=768kb"] {
        let source = format!(
            "{identity}\ngoal Missing(n: Number) -> Number:\n    plan: \"Return n plus one.\"\n\ngoal Parent(n: Number) -> Number:\n    budget {budget}\n    call:\n        unknown = Missing(n)\n        known = Identity(n)\n    plan: \"Return the first call.\"\n    check:\n        - {cost} > 0 and result == unknown\n        - {cost} / (result - known) > 0\n    examples:\n        - Parent(1) == 1\n"
        );
        let document = contract_document(&build(&source, &[add_one(), local.clone()]), 1);
        assert_example_contradiction(&document, &source, "Parent(1) == 1");
        assert_eq!(document["summary"]["calls"], 0, "{budget}");
        assert!(
            document["diagnostics"][0]["labels"][0]["text"]
                .as_str()
                .expect("check label")
                .contains("divide"),
            "{budget}"
        );
    }
}

#[test]
fn given_answers_distinguish_example_inputs() {
    let dir = project("example-given-inputs");
    let path = dir.join("game.velme");
    let source = "language: velme/0.3

goal Read() -> Text?:
    effects read
    plan: \"Read the file.\"
    examples:
        - Read() == nothing given:
            read_text(\"data.txt\") == nothing
        - Read() == \"text\" given:
            read_text(\"data.txt\") == \"text\"
";
    fs::write(&path, source).expect("source");
    let check = || velme(&dir, &["check", "game.velme", "--json"], None);
    contract_document(&check(), 0);
    let duplicate = source.replace(
        "read_text(\"data.txt\") == \"text\"",
        "read_text(\"data.txt\") == nothing",
    );
    fs::write(&path, &duplicate).expect("source");
    assert_example_contradiction(&contract_document(&check(), 1), &duplicate, "Read() == \"text\"");
}

#[test]
fn ac_cli_44_rebuild_notices_list_changed_answers_for_the_same_signature() {
    let dir = project("rebuild-changed-answers");
    let source = |plan| {
        format!(
            "language: velme/0.3\n\ngoal Measure(n: Number) -> Number:\n    plan: \"{plan}\"\n    examples:\n        - Measure(0) == 0\n"
        )
    };
    let build = |source: &str, replies: &[String], json: bool| {
        fs::write(dir.join("game.velme"), source).expect("source");
        let mut args = vec!["build", "game.velme", "--provider", "scripted"];
        if json {
            args.push("--json");
        }
        velme(&dir, &args, Some(&script(&dir, replies)))
    };
    let before = source("Return zero.");
    let after = source("Return n itself.");
    contract_document(&build(&before, &[reply("mul", 0)], true), 0);
    let rebuilt = contract_document(&build(&after, &[reply("mul", 1)], true), 0);
    assert_eq!(rebuilt["summary"]["calls"], 1);
    let notice = rebuilt["notices"]
        .as_array()
        .expect("notices")
        .iter()
        .filter_map(Value::as_str)
        .find(|notice| notice.starts_with("Rebuilt `Measure` with changed answers for "))
        .unwrap_or_else(|| panic!("missing rebuild notice: {rebuilt}"));
    let (_, inputs) = notice.split_once(" for ").expect("listed inputs");
    let listed = inputs
        .split(", ")
        .take_while(|input| !input.starts_with("and "))
        .collect::<Vec<_>>();
    assert_eq!(listed.len(), 5, "{notice}");
    assert!(listed.windows(2).all(|pair| pair[0] < pair[1]), "{notice}");
    assert!(
        listed
            .iter()
            .all(|input| input.starts_with(r#"{"n":"#) && *input != r#"{"n":0}"#),
        "{notice}"
    );
    assert!(inputs.contains(", and ") && inputs.ends_with(" more."), "{notice}");
    assert_eq!(contract_document(&build(&after, &[], true), 0)["notices"], json!([]));

    let human = build(&before, &[], false);
    assert_eq!(human.code, 0, "{}", human.stderr);
    assert!(
        human
            .stderr
            .lines()
            .any(|line| line.starts_with("Rebuilt `Measure` with changed answers for ")),
        "{}",
        human.stderr
    );
    let repeated = contract_document(&build(&after, &[], true), 0);
    assert_eq!(repeated["summary"]["calls"], 0);
    assert!(
        repeated["notices"]
            .as_array()
            .expect("notices")
            .contains(&json!(notice))
    );
    let equivalent = source("Return the input unchanged.");
    let unchanged = contract_document(&build(&equivalent, &[reply("add", 0)], true), 0);
    assert!(unchanged["notices"].as_array().expect("notices").contains(&json!(
        "Rebuilt `Measure`. Comparable verification answers stayed the same."
    )));
    let changed_signature = source("Return true.")
        .replace("-> Number:", "-> Boolean:")
        .replace("Measure(0) == 0", "Measure(0) == true");
    let boolean = json!({"body": {"kind": "literal", "type": {"t": "Boolean"}, "value": true}}).to_string();
    let rebuilt = contract_document(&build(&changed_signature, &[boolean], true), 0);
    assert!(
        rebuilt["notices"]
            .as_array()
            .expect("notices")
            .iter()
            .all(|notice| !notice.as_str().expect("plain text").starts_with("Rebuilt "))
    );

    // P6x review finding 5: a two-input domain lets the test assert the complete changed list.
    let mixed = "language: velme/0.3\n\ngoal Mixed(flag: Boolean) -> Number:\n    plan: \"Return zero.\"\n    examples:\n        - Mixed(false) == 0\n";
    let number = |value| json!({"kind": "literal", "type": {"t": "Number"}, "value": value});
    let zero = json!({"body": number(0)}).to_string();
    contract_document(&build(mixed, &[zero], true), 0);
    let mixed = mixed.replace("Return zero.", "Return one for true and zero for false.");
    let choice = json!({"body": {"kind": "if", "cond": {"kind": "input", "name": "flag"},
        "then": number(1), "else": number(0)}})
    .to_string();
    let rebuilt = contract_document(&build(&mixed, &[choice], true), 0);
    let notices = rebuilt["notices"].as_array().expect("notices");
    let changed: Vec<_> = notices
        .iter()
        .filter_map(Value::as_str)
        .filter(|n| n.starts_with("Rebuilt "))
        .collect();
    assert_eq!(changed, [r#"Rebuilt `Mixed` with changed answers for {"flag":true}."#]);
}

#[test]
fn rebuild_replays_previous_call_wiring_and_dependencies() {
    let dir = project("rebuild-previous-wiring");
    let identity = "language: velme/0.3\n\ngoal Identity(n: Number) -> Number:\n    plan: \"Return n.\"\n\n";
    let next = "goal Next(n: Number) -> Number:\n    plan: \"Return n plus one.\"\n\n";
    let build = |child: &str, wiring: &str, replies: &[String]| {
        fs::write(
            dir.join("game.velme"),
            format!("{identity}{child}goal Top() -> Number:\n    call:\n{wiring}"),
        )
        .expect("source");
        contract_document(
            &velme(
                &dir,
                &["build", "game.velme", "--provider", "scripted", "--json"],
                Some(&script(&dir, replies)),
            ),
            0,
        )
    };
    build(
        next,
        "        result = Identity(0)\n",
        &[reply("add", 0), reply("add", 1)],
    );
    // P6x review finding 2: both versions must run with their own call arguments, waves and children.
    for (child, wiring) in [
        (next, "        result = Identity(1)\n"),
        (
            next,
            "        known = Identity(1)\n        when known > 0:\n            first = Next(known)\n            result = Next(first)\n        otherwise:\n            first = Identity(0)\n            result = Identity(first)\n",
        ),
        ("", "        result = Identity(2)\n"),
    ] {
        let built = build(child, wiring, &[]);
        assert_eq!(built["summary"]["calls"], 0, "{built}");
        assert!(
            built["notices"]
                .as_array()
                .expect("notices")
                .contains(&json!("Rebuilt `Top` with changed answers for {}.")),
            "{built}"
        );
    }
}

fn expensive_answer(sums: usize) -> String {
    let size = json!({"kind": "literal", "type": {"t": "Number"}, "value": 10000});
    let range = json!({"kind": "builtin", "name": "range", "args": [size]});
    let sum = json!({"kind": "builtin", "name": "sum", "args": [range]});
    let body = (1..sums).fold(
        sum.clone(),
        |left, _| json!({"kind": "binary", "op": "add", "left": left, "right": sum}),
    );
    json!({"body": body}).to_string()
}

#[test]
fn p6x_gate_f3_cyclic_history_is_unavailable_even_on_an_untaken_branch() {
    let dir = project("rebuild-cyclic-history");
    let leaf = "language: velme/0.3\n\ngoal Leaf(n: Number) -> Number:\n    plan: \"Return n.\"\n\n";
    let a_through_b = "goal A() -> Number:\n    call:\n        known = Leaf(1)\n        when known < 0:\n            result = B()\n        otherwise:\n            result = Leaf(known)\n\n";
    let a_direct = "goal A() -> Number:\n    call:\n        result = Leaf(2)\n\n";
    let b_direct = "goal B() -> Number:\n    call:\n        result = Leaf(3)\n\n";
    let b_through_a = "goal B() -> Number:\n    call:\n        result = A()\n\n";
    rebuild_history_fixture(&dir, &format!("{leaf}{a_through_b}{b_direct}"), &[reply("add", 0)]);
    let old = velme_runtime::Lock::require(&dir).expect("first lock");
    rebuild_history_fixture(&dir, &format!("{leaf}{a_direct}{b_through_a}"), &[]);
    let mut mixed = velme_runtime::Lock::require(&dir).expect("second lock");
    mixed.insert(old.entry("game.velme", "A").expect("historical A").clone());

    assert_unavailable_history(&dir, mixed, &format!("{leaf}{a_direct}{b_direct}"), &["A", "B"]);
}

#[test]
fn p6x_gate_f3_history_exceeding_a_callees_effective_depth_is_unavailable() {
    let dir = project("rebuild-over-depth-history");
    let leaf = "language: velme/0.3\n\ngoal Leaf(n: Number) -> Number:\n    plan: \"Return n.\"\n\n";
    let b_leaf = "goal B(n: Number) -> Number:\n    plan: \"Return n.\"\n\n";
    let b_wired = "goal B(n: Number) -> Number:\n    call:\n        result = Leaf(n)\n\n";
    let a = "goal A(n: Number) -> Number:\n    budget depth=1\n    call:\n        result = B(n)\n\n";
    let top_through_a = "goal Top() -> Number:\n    call:\n        result = A(1)\n\n";
    let top_direct = "goal Top() -> Number:\n    call:\n        result = B(2)\n\n";
    rebuild_history_fixture(
        &dir,
        &format!("{leaf}{b_leaf}{a}{top_through_a}"),
        &[reply("add", 0), reply("add", 0)],
    );
    let mut mixed = velme_runtime::Lock::require(&dir).expect("first lock");
    rebuild_history_fixture(&dir, &format!("{leaf}{b_wired}"), &[]);
    let alternate = velme_runtime::Lock::require(&dir).expect("second lock");
    mixed.insert(alternate.entry("game.velme", "B").expect("historical B").clone());

    assert_unavailable_history(&dir, mixed, &format!("{leaf}{b_leaf}{a}{top_direct}"), &["Top"]);
}

fn rebuild_history_fixture(dir: &Path, source: &str, replies: &[String]) -> Value {
    fs::write(dir.join("game.velme"), source).expect("source");
    contract_document(
        &velme(
            dir,
            &["build", "game.velme", "--provider", "scripted", "--json"],
            Some(&script(dir, replies)),
        ),
        0,
    )
}

fn assert_unavailable_history(dir: &Path, mixed: velme_runtime::Lock, source: &str, goals: &[&str]) {
    mixed.write(dir).expect("mixed lock");
    let rebuilt = rebuild_history_fixture(dir, source, &[]);
    let notices = rebuilt["notices"].as_array().expect("notices");
    for goal in goals {
        let unavailable = format!(
            "Rebuilt `{goal}`. Previous verification answers were unavailable. Verification answers were unavailable for input 1."
        );
        assert!(notices.contains(&json!(unavailable)), "{rebuilt}");
    }

    let path = dir.join(velme_runtime::LOCK_FILE);
    let rebuilt_bytes = fs::read(&path).expect("rebuilt lock");
    let mut control = mixed;
    for goal in goals {
        control.remove("game.velme", goal);
    }
    control.write(dir).expect("lock without history for rebuilt goals");
    let control = rebuild_history_fixture(dir, source, &[]);
    for goal in goals {
        assert!(
            !control["notices"].to_string().contains(&format!("Rebuilt `{goal}`")),
            "{control}"
        );
    }
    assert_eq!(rebuilt_bytes, fs::read(path).expect("control lock"));
}

#[test]
fn historical_replay_uses_historical_budget_after_callee_signature_changes() {
    let dir = project("rebuild-historical-budget");
    let build = |source: &str, reply: String| {
        fs::write(dir.join("game.velme"), source).expect("source");
        contract_document(
            &velme(
                &dir,
                &["build", "game.velme", "--provider", "scripted", "--json"],
                Some(&script(&dir, &[reply])),
            ),
            0,
        )
    };
    let source = "language: velme/0.3\n\ngoal Child(n: Number) -> Number:\n    plan: \"Return an expensive sum.\"\n\ngoal Top() -> Number:\n    call:\n        result = Child(0)\n";
    build(source, expensive_answer(6));
    let replacement = source
        .replace("Child(n: Number)", "Child(n: Number, extra: Number)")
        .replace("    plan:", "    budget cpu=1ms\n    plan:")
        .replace("an expensive sum", "zero")
        .replace("Child(0)", "Child(0, 0)");
    let built = build(&replacement, reply("mul", 0));
    assert!(
        built["notices"]
            .as_array()
            .expect("notices")
            .contains(&json!("Rebuilt `Top` with changed answers for {}.")),
        "{built}"
    );
}

#[test]
fn rebuild_notice_replay_shares_fuel_across_inputs_and_goals() {
    let dir = project("rebuild-shared-fuel");
    let source = "language: velme/0.3\n\ngoal Costly(n: Number) -> Number:\n    plan: \"Return an expensive sum.\"\n\ngoal Zero(n: Number) -> Number:\n    plan: \"Return zero.\"\n\ngoal First(n: Number) -> Number:\n    call:\n        result = Costly(n)\n\ngoal Later(n: Number) -> Number:\n    call:\n        result = Costly(n)\n";
    let build = |source: &str, replies: &[String]| {
        fs::write(dir.join("game.velme"), source).expect("source");
        contract_document(
            &velme(
                &dir,
                &["build", "game.velme", "--provider", "scripted", "--json"],
                Some(&script(&dir, replies)),
            ),
            0,
        )
    };
    build(source, &[expensive_answer(3), reply("mul", 0)]);
    let built = build(&source.replace("= Costly(n)", "= Zero(n)"), &[]);
    assert_eq!(built["summary"]["calls"], 0, "{built}");
    let notices = built["notices"].as_array().expect("notices");
    let unavailable = |index: usize, prefix: &str| {
        let notice = notices[index].as_str().expect("notice");
        assert!(notice.starts_with(prefix), "{notice}");
        let (_, tail) = notice
            .split_once("Verification answers were unavailable for ")
            .expect(notice);
        let (listed, more) = tail.split_once(", and ").expect(notice);
        let inputs: Vec<u32> = listed
            .split(", ")
            .map(|input| input.strip_prefix("input ").and_then(|n| n.parse().ok()).expect(notice))
            .collect();
        assert_eq!(inputs.len(), 5);
        assert!(inputs.windows(2).all(|pair| pair[0] < pair[1]), "{notice}");
        assert!(more.ends_with(" more."), "{notice}");
    };
    unavailable(0, "Rebuilt `First` with changed answers for ");
    unavailable(1, "Rebuilt `Later`. Previous verification answers were unavailable.");
}

#[test]
fn rebuild_notices_distinguish_examples_with_given_answers() {
    let dir = project("rebuild-given-answers");
    let build = |answer| {
        let source = format!(
            "language: velme/0.3

goal Stamp() -> Number:
    effects clock
    plan: \"Return {answer}.\"
    examples:
        - Stamp() == {answer} given:
            now_ms() == 123456789
        - Stamp() == {answer} given:
            now_ms() == 987654321
"
        );
        fs::write(dir.join("game.velme"), source).expect("source");
        let reply = json!({"body": {"kind": "literal", "type": {"t": "Number"}, "value": answer}});
        let out = velme(
            &dir,
            &["build", "game.velme", "--provider", "scripted", "--json"],
            Some(&script(&dir, &[reply.to_string()])),
        );
        contract_document(&out, 0)
    };
    build(1);
    let rebuilt = build(2);
    let notices = rebuilt["notices"].to_string();
    assert!(notices.contains("example 1 at {}, example 2 at {}"), "{notices}");
    assert!(
        !notices.contains("123456789") && !notices.contains("987654321"),
        "{notices}"
    );
}

/// A build with a scripted provider prints the notice once, writes the lock and the store, and the goals then run; a
/// second, fully cached build prints no notice and makes no call (AC-SEC-09, AC-ART-01, R-SEC-12).
#[test]
fn ac_sec_09_the_notice_is_printed_once_and_a_cached_build_prints_none() {
    let dir = project("notice");
    let script = script(&dir, &[double(), add_one()]);
    let first = velme(&dir, &["build", "game.velme", "--provider", "scripted"], Some(&script));
    assert_eq!(first.code, 0, "{}{}", first.stdout, first.stderr);
    assert_eq!(first.stderr.matches("Nothing is sent").count(), 1, "{}", first.stderr);
    assert!(first.stdout.contains("Double  ✓ built"), "{}", first.stdout);
    assert!(
        first.stdout.contains("Both  ✓ built by the compiler"),
        "{}",
        first.stdout
    );
    assert!(first.stdout.contains("2 provider calls"), "{}", first.stdout);
    assert!(dir.join("velme.lock").is_file());
    assert_eq!(artifacts(&dir).len(), 3);
    let run = velme(&dir, &["run", "game.velme", "--goal", "Both", "--arg", "n=4"], None);
    assert_eq!(
        (run.stdout.trim_end().ends_with('9'), run.code),
        (true, 0),
        "{}{}",
        run.stdout,
        run.stderr
    );
    let lock = fs::read(dir.join("velme.lock")).expect("lock");
    let before = artifacts(&dir);
    // Nothing is left to synthesize, so even the default provider, which has no key, is never asked for.
    let second = velme(&dir, &["build", "game.velme"], None);
    assert_eq!((second.code, second.stderr.as_str()), (0, ""), "{}", second.stdout);
    assert!(second.stdout.contains("0 provider calls"), "{}", second.stdout);
    assert_eq!(fs::read(dir.join("velme.lock")).expect("lock"), lock);
    assert_eq!(artifacts(&dir), before);
}

/// Without a key or a provider, a build that needs synthesis fails with `VL0405` (exit 2) and says how to set one up
/// (`tooling/40` R-CLI-12).
#[test]
fn a_build_that_needs_a_provider_it_has_not_got_is_vl0405() {
    let dir = project("unconfigured");
    let out = velme(&dir, &["build", "game.velme"], None);
    assert_eq!(out.code, 2, "{}{}", out.stdout, out.stderr);
    assert!(out.stderr.contains("[VL0405]"), "{}", out.stderr);
    assert!(!dir.join("velme.lock").exists());
    let unknown = velme(&dir, &["build", "game.velme", "--provider", "nope"], None);
    assert_eq!(unknown.code, 64, "{}", unknown.stderr);
}

/// `--provider anthropic` without a key is `VL0405` naming the variable to set, with no notice and nothing written;
/// with a key but no model it asks for the model. A sentinel key appears in no output stream, in either mode, and in
/// no file the build wrote (AC-SEC-05, R-CLI-12, R-SEC-06).
#[test]
fn ac_sec_05_a_missing_key_or_model_is_vl0405_and_the_key_is_never_printed() {
    const SENTINEL: &str = "sk-ant-SENTINEL-KEY-0123456789";
    let dir = project("anthropic-config");
    let no_key = velme(&dir, &["build", "game.velme", "--provider", "anthropic"], None);
    assert_eq!(no_key.code, 2, "{}{}", no_key.stdout, no_key.stderr);
    assert!(
        no_key.stderr.contains("[VL0405]") && no_key.stderr.contains("VELME_API_KEY"),
        "{}",
        no_key.stderr
    );
    assert!(
        !no_key.stderr.contains("Sending your plans"),
        "nothing was contacted: {}",
        no_key.stderr
    );
    for extra in [&[][..], &["--json"][..]] {
        let mut args = vec!["build", "game.velme", "--provider", "anthropic"];
        args.extend_from_slice(extra);
        let no_model = velme_with(&dir, &args, None, &[("VELME_API_KEY", SENTINEL)]);
        assert_eq!(no_model.code, 2, "{}{}", no_model.stdout, no_model.stderr);
        assert!(
            no_model.stderr.contains("[VL0405]") || no_model.stdout.contains("VL0405"),
            "{}{}",
            no_model.stdout,
            no_model.stderr
        );
        assert!(no_model.stdout.contains("VELME_MODEL") || no_model.stderr.contains("VELME_MODEL"));
        for text in [&no_model.stdout, &no_model.stderr] {
            assert!(!text.contains(SENTINEL) && !text.contains("SENTINEL"), "{text}");
        }
    }
    assert!(!dir.join("velme.lock").exists());
    // `--model` counts as the model, so with a key the build gets as far as needing a script it doesn't have: the
    // model complaint is gone (the provider isn't contacted: a cached-nothing build fails at the first request only
    // with a real key, so this stops at the flag check by using no key).
    let flag = velme(
        &dir,
        &["build", "game.velme", "--provider", "anthropic", "--model", "m"],
        None,
    );
    assert!(
        flag.stderr.contains("API key") && !flag.stderr.contains("needs a model"),
        "{}",
        flag.stderr
    );
}

/// `VELME_SYNTH_RECORD=1` records a build's exchanges into the project's fixture directory, and a `replay` build of the
/// same file from those fixtures writes the same lock and artifacts (AC-SYNTH-10, R-SYNTH-43, D-94).
#[test]
fn ac_synth_10_a_recorded_build_replays_to_the_same_lock_and_artifacts() {
    let recorded = project("recorded");
    let script = script(&recorded, &[double(), add_one()]);
    let first = velme_with(
        &recorded,
        &["build", "game.velme", "--provider", "scripted"],
        Some(&script),
        &[("VELME_SYNTH_RECORD", "1")],
    );
    assert_eq!(first.code, 0, "{}{}", first.stdout, first.stderr);
    let fixtures = recorded.join("tests/fixtures/synth");
    assert!(fixtures.join("replay.json").is_file());
    let names: Vec<String> = fs::read_dir(&fixtures)
        .expect("fixtures")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.iter().filter(|n| n.starts_with("b3-")).count(), 2, "{names:?}");
    for name in &names {
        let text = fs::read_to_string(fixtures.join(name)).expect("fixture");
        assert!(!text.contains("Double it."), "no plan text in {name}: {text}");
    }

    let replayed = project("replayed");
    let target = replayed.join("tests/fixtures/synth");
    fs::create_dir_all(&target).expect("fixture directory");
    for name in &names {
        fs::copy(fixtures.join(name), target.join(name)).expect("copied");
    }
    let second = velme(&replayed, &["build", "game.velme", "--provider", "replay"], None);
    assert_eq!(second.code, 0, "{}{}", second.stdout, second.stderr);
    assert_eq!(
        fs::read(replayed.join("velme.lock")).expect("lock"),
        fs::read(recorded.join("velme.lock")).expect("lock")
    );
    assert_eq!(artifacts(&replayed), artifacts(&recorded));
    for name in artifacts(&recorded) {
        assert_eq!(
            fs::read(replayed.join(".velme/artifacts").join(&name)).expect("artifact"),
            fs::read(recorded.join(".velme/artifacts").join(&name)).expect("artifact"),
            "{name}"
        );
    }
}

/// A question is `VL0407` with exit 2 and the question quoted; another goal still builds (AC-SYNTH-22).
#[test]
fn ac_synth_22_a_question_exits_2_and_names_the_question() {
    let dir = project("question");
    let script = script(&dir, &[r#"{"question": "Round up?"}"#.to_owned(), add_one()]);
    let out = velme(&dir, &["build", "game.velme", "--provider", "scripted"], Some(&script));
    assert_eq!(out.code, 2, "{}{}", out.stdout, out.stderr);
    assert!(
        out.stderr.contains("[VL0407]") && out.stderr.contains("Round up?"),
        "{}",
        out.stderr
    );
    assert!(
        out.stderr.contains("[VL0409]"),
        "the wired goal is blocked: {}",
        out.stderr
    );
    assert!(out.stdout.contains("AddOne  ✓ built"), "{}", out.stdout);
    assert_eq!(artifacts(&dir).len(), 1);
}

/// `--json` carries the notice in `notices`, the goals' statuses and the summary (`tooling/40` §3.2, R-CLI-15).
#[test]
fn build_json_carries_notices_statuses_and_summary() {
    let dir = project("json");
    let script = script(&dir, &[r#"{"question": "Round up?"}"#.to_owned(), add_one()]);
    let out = velme(
        &dir,
        &["build", "game.velme", "--provider", "scripted", "--json"],
        Some(&script),
    );
    assert_eq!(out.code, 2);
    assert_eq!(out.stderr, "");
    let envelope: Value = serde_json::from_str(&out.stdout).expect("JSON");
    // The notices, the summary and the `failed`, `ok` and `blocked` statuses all validate (AC-CLI-12).
    velme_test_support::schema::assert_cli_envelope(&envelope);
    assert_eq!(envelope["status"], "failed");
    assert_eq!(envelope["notices"].as_array().map(Vec::len), Some(1));
    let statuses: Vec<(String, String)> = envelope["results"]
        .as_array()
        .expect("results")
        .iter()
        .map(|r| {
            (
                r["goal"].as_str().unwrap_or("").to_owned(),
                r["status"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    assert_eq!(
        statuses,
        [("Double", "failed"), ("AddOne", "ok"), ("Both", "blocked")].map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
    assert_eq!(envelope["summary"]["calls"], 2);
}

/// `check`, `explain` and `run` never construct a provider: with a script that doesn't exist named in the environment,
/// which building one would fail on, they behave as without it (AC-CMP-02, AC-CLI-07). `explain` needs no lock, no store
/// and no provider, and writes nothing.
#[test]
fn ac_cmp_02_commands_other_than_build_never_reach_a_provider() {
    let dir = project("no-provider");
    let missing = dir.join("missing.json");
    for args in [
        &["check", "game.velme"][..],
        &["explain", "game.velme", "--goal", "Both"][..],
    ] {
        let with = velme(&dir, args, Some(&missing));
        let without = velme(&dir, args, None);
        assert_eq!(
            (with.code, &with.stdout, &with.stderr),
            (without.code, &without.stdout, &without.stderr)
        );
        assert_eq!(with.code, 0, "{}", with.stderr);
    }
    assert!(!dir.join(".velme").exists() && !dir.join("velme.lock").exists());
}

/// A `VELME_API_KEY` that can't be a key is `VL0405` naming it, and the build does not fall back to
/// `ANTHROPIC_API_KEY`: nothing is contacted and nothing is written (R-SEC-05, R-CLI-12).
#[test]
fn a_malformed_velme_api_key_is_vl0405_and_does_not_fall_back() {
    let dir = project("malformed-key");
    let out = velme_with(
        &dir,
        &["build", "game.velme", "--provider", "anthropic", "--model", "m"],
        None,
        &[("VELME_API_KEY", "sk bad key"), ("ANTHROPIC_API_KEY", "sk-good-key")],
    );
    assert_eq!(out.code, 2, "{}{}", out.stdout, out.stderr);
    assert!(
        out.stderr.contains("[VL0405]") && out.stderr.contains("`VELME_API_KEY`"),
        "{}",
        out.stderr
    );
    for text in [&out.stdout, &out.stderr] {
        assert!(!text.contains("sk bad key") && !text.contains("sk-good-key"), "{text}");
    }
    assert!(
        !out.stderr.contains("Sending your plans"),
        "nothing was contacted: {}",
        out.stderr
    );
    assert!(!dir.join("velme.lock").exists());
}

/// With no usable key the Anthropic provider is still built, and a build the store can answer (a warm store, no lock)
/// takes its hits and never says `VL0405`: the identity step contacts nothing (R-SYNTH-02, R-SYNTH-25).
#[test]
fn a_warm_store_builds_with_no_api_key() {
    use velme_synth::{AnthropicConfig, SynthOptions};
    use velme_test_support::mock::{MockResponse, MockServer};
    use velme_test_support::{RecordingSleeper, mock_anthropic, program};

    let dir = project("warm-no-key");
    let parsed = program(SOURCE);
    let server = MockServer::start(
        [double(), add_one()]
            .map(|reply| MockResponse::tool_call("write_goal", &serde_json::from_str::<Value>(&reply).expect("JSON"))),
    );
    let mut config = AnthropicConfig::new("claude-test");
    config.options.reply_format = velme_synth::ReplyFormat::IrJson;
    let anthropic = mock_anthropic(config, &server, "sk-ant-mock", &RecordingSleeper::default());
    let mut contacts = 0;
    let report = velme_runtime::build(
        &velme_runtime::BuildInput {
            mode: velme_runtime::Mode::Build,
            program: &parsed,
            source: SOURCE,
            project: &dir,
            file: "game.velme",
            backend: Some(&anthropic),
            options: SynthOptions {
                reply_format: velme_synth::ReplyFormat::IrJson,
                ..SynthOptions::default()
            },
            run: velme_runtime::Options::default(),
        },
        &mut || contacts += 1,
    );
    assert_eq!(report.summary.synthesized, 2, "{:?}", report.goals);
    fs::remove_file(dir.join("velme.lock")).expect("lock removed");

    for (name, envs) in [
        ("no key", vec![]),
        ("a malformed key", vec![("VELME_API_KEY", "sk bad")]),
    ] {
        let out = velme_with(
            &dir,
            &[
                "build",
                "game.velme",
                "--provider",
                "anthropic",
                "--model",
                "claude-test",
            ],
            None,
            &envs,
        );
        assert_eq!(out.code, 0, "{name}: {}{}", out.stdout, out.stderr);
        assert!(!out.stderr.contains("VL0405"), "{name}: {}", out.stderr);
        assert!(
            !out.stderr.contains("Sending your plans"),
            "{name}: nothing is sent: {}",
            out.stderr
        );
        assert!(out.stdout.contains("from the store"), "{name}: {}", out.stdout);
        fs::remove_file(dir.join("velme.lock")).expect("lock removed");
    }
    // A goal that does need a request says why, in the words of the setup.
    fs::remove_dir_all(dir.join(".velme")).expect("store removed");
    let cold = velme(
        &dir,
        &[
            "build",
            "game.velme",
            "--provider",
            "anthropic",
            "--model",
            "claude-test",
        ],
        None,
    );
    assert_eq!(cold.code, 2, "{}{}", cold.stdout, cold.stderr);
    assert!(
        cold.stderr.contains("[VL0405]") && cold.stderr.contains("needs an API key"),
        "{}",
        cold.stderr
    );
}

/// A request the Anthropic API rejects with a `400` ends each goal that sends one with `VL0405`, the status and the API's
/// own message, quoted, never `VL0607`; the key the mock echoes is taken out (R-SYNTH-07, R-SEC-06, D-150, AC-SYNTH-46,
/// AC-SEC-05, AC-SYNTH-09).
#[test]
fn a_request_the_api_rejects_is_vl0405_with_its_message() {
    use velme_synth::{AnthropicConfig, SynthOptions};
    use velme_test_support::mock::{MockResponse, MockServer};
    use velme_test_support::{RecordingSleeper, mock_anthropic, program};

    const KEY: &str = "sk-ant-mock-0123456789";
    let dir = project("rejected-request");
    let parsed = program(SOURCE);
    let rejection = || {
        let message = format!("tool_choice: type \"any\" is not supported for this model. {KEY}");
        let body = serde_json::json!({"type": "error", "error": {"type": "invalid_request_error", "message": message}});
        MockResponse::status(400, body.to_string())
    };
    let server = MockServer::start([rejection(), rejection()]);
    let anthropic = mock_anthropic(
        AnthropicConfig::new("claude-test"),
        &server,
        KEY,
        &RecordingSleeper::default(),
    );
    let report = velme_runtime::build(
        &velme_runtime::BuildInput {
            mode: velme_runtime::Mode::Build,
            program: &parsed,
            source: SOURCE,
            project: &dir,
            file: "game.velme",
            backend: Some(&anthropic),
            options: SynthOptions {
                reply_format: velme_synth::ReplyFormat::IrJson,
                ..SynthOptions::default()
            },
            run: velme_runtime::Options::default(),
        },
        &mut || {},
    );
    assert_eq!(server.requests().len(), 2, "each leaf goal sends its request");
    for name in ["Double", "AddOne"] {
        let goal = report.goals.iter().find(|g| g.goal == name).expect("the goal");
        let [diagnostic] = goal.diagnostics.as_slice() else {
            panic!("one diagnostic: {goal:?}")
        };
        assert_eq!(diagnostic.code.as_str(), "VL0405", "{diagnostic:?}");
        assert_eq!(
            diagnostic.message,
            format!("I can't write `{name}` because the provider rejected the request (HTTP 400).")
        );
        assert_eq!(
            diagnostic.notes,
            ["The provider said: \"tool_choice: type \"any\" is not supported for this model. ***\""]
        );
    }
}

/// `language/12` §8.3 as `examples/beginner/double_then_add_one.velme` has it.
const WIRED_EXAMPLE: &str = include_str!("../../../examples/beginner/double_then_add_one.velme");

/// `delivery/50` §5's AC-RDM-02 program.
const WIRED_ROADMAP: &str = "language: velme/0.3

goal Double(x: Number) -> Number:
    plan: \"Multiply x by 2.\"
    check:
        - result == x * 2

goal AddOne(x: Number) -> Number:
    plan: \"Add 1 to x.\"
    check:
        - result == x + 1

goal Main(x: Number) -> Number:
    call:
        doubled = Double(x)
        result = AddOne(doubled)
    plan: |
        Return the result from the second goal.
";

/// Builds `source` as `wired.velme` in `name` on a script of two replies, `Double`'s then `AddOne`'s, and returns the
/// project: the provider is asked for those two goals only, so `Main` gets no request, and `Main(4)` runs to 9.
fn wired_main_makes_no_request(name: &str, source: &str) -> PathBuf {
    let dir = project(name);
    fs::write(dir.join("wired.velme"), source).expect("source");
    let on_x = |op: &str, k: i64| reply(op, k).replace("\"name\":\"n\"", "\"name\":\"x\"");
    let script = script(&dir, &[on_x("mul", 2), on_x("add", 1)]);
    let build = velme(&dir, &["build", "wired.velme", "--provider", "scripted"], Some(&script));
    assert_eq!(build.code, 0, "{}{}", build.stdout, build.stderr);
    assert!(
        build.stdout.contains("Main  ✓ built by the compiler"),
        "{}",
        build.stdout
    );
    assert!(build.stdout.contains("2 provider calls"), "{}", build.stdout);
    // One log line per request (R-SYNTH-23): none of them is for `Main`.
    let log = fs::read_to_string(dir.join(".velme/synth-log.jsonl")).expect("the synthesis log");
    let goals: Vec<String> = log
        .lines()
        .map(|line| {
            let line: Value = serde_json::from_str(line).expect("a JSON line");
            line["goal"].as_str().expect("a goal").to_owned()
        })
        .collect();
    assert_eq!(goals, ["Double", "AddOne"]);
    let run = velme(&dir, &["run", "wired.velme", "--goal", "Main", "--arg", "x=4"], None);
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stdout.ends_with("Main    ✓\n\nResult:\n9\n"), "{}", run.stdout);
    dir
}

/// `language/12` §8.3 builds with no request for `Main`, and `velme test` passes its example `Main(4) == 9`.
#[test]
fn ac_goal_08_the_wired_example_builds_with_no_request_for_main() {
    let dir = wired_main_makes_no_request("ac_goal_08", WIRED_EXAMPLE);
    let test = velme(&dir, &["test", "wired.velme", "--goal", "Main"], None);
    assert_eq!(test.code, 0, "{}{}", test.stdout, test.stderr);
    assert!(test.stdout.starts_with("Main  ✓ 1 example, "), "{}", test.stdout);
}

#[test]
fn ac_rdm_02_a_wired_composite_runs_with_no_synthesis_for_main() {
    wired_main_makes_no_request("ac_rdm_02", WIRED_ROADMAP);
}

/// `velme build` after adding a passing example contacts no provider, an identity step included, and says the goal is up
/// to date; the new lock then runs and builds with `--locked` (R-ART-31, D-386).
#[test]
fn an_added_passing_example_builds_with_a_provider_that_would_see_any_contact() {
    let dir = project("recheck");
    // Every goal has a check or an example, so no weak-check notice stands among the others.
    let source = format!("{SOURCE}    examples:\n        - Both(1) == 3\n");
    fs::write(dir.join("game.velme"), &source).expect("source");
    let first = velme(
        &dir,
        &["build", "game.velme", "--provider", "scripted"],
        Some(&script(&dir, &[double(), add_one()])),
    );
    assert_eq!(first.code, 0, "{}{}", first.stdout, first.stderr);
    let more = source.replace("Double(2) == 4\n", "Double(2) == 4\n        - Double(5) == 10\n");
    fs::write(dir.join("game.velme"), &more).expect("source");
    fs::write(dir.join("input.json"), r#"{"n": 5}"#).expect("input");

    let stale = velme(
        &dir,
        &["run", "game.velme", "--goal", "Double", "--input", "input.json"],
        None,
    );
    assert_eq!(stale.code, 4, "{}{}", stale.stdout, stale.stderr);
    assert!(stale.stderr.contains("[VL0702]"), "{}", stale.stderr);

    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("a loopback port");
    listener.set_nonblocking(true).expect("non-blocking");
    let url = format!("http://{}", listener.local_addr().expect("an address"));
    let args = ["build", "game.velme", "--provider", "external", "--external-url", &url];
    let built = velme(&dir, &args, None);
    assert_eq!(built.code, 0, "{}{}", built.stdout, built.stderr);
    assert!(built.stdout.contains("Double  ✓ up to date"), "{}", built.stdout);
    assert!(
        built
            .stdout
            .contains("0 provider calls, 0 tokens in, 0 out; 3 goals up to date, 0 from the store"),
        "{}",
        built.stdout
    );
    // P14e1 review A1: nothing was rebuilt, so nothing says so, and nothing is sent.
    assert_eq!(built.stderr, "");
    let contact = listener.accept().map(|_| ()).map_err(|e| e.kind());
    assert_eq!(contact, Err(std::io::ErrorKind::WouldBlock));

    let locked = velme(&dir, &["build", "game.velme", "--locked"], None);
    assert_eq!(locked.code, 0, "{}{}", locked.stdout, locked.stderr);
    let run = velme(
        &dir,
        &["run", "game.velme", "--goal", "Double", "--input", "input.json"],
        None,
    );
    assert_eq!(run.code, 0, "{}", run.stderr);
    assert!(run.stdout.trim_end().ends_with("Result:\n10"), "{}", run.stdout);

    let more = more.replace("Double(5) == 10\n", "Double(5) == 10\n        - Double(6) == 12\n");
    fs::write(dir.join("game.velme"), more).expect("source");
    let json = velme(&dir, &["build", "game.velme", "--offline", "--json"], None);
    assert_eq!(contract_document(&json, 0)["notices"], json!([]));
}

/// P14e1 review A1: beside a rechecked goal, one a provider rebuilt still gets its notice (R-CLI-35), its IR unchanged or
/// not.
#[test]
fn p14e1_a1_only_the_rebuilt_goal_gets_a_notice() {
    let dir = project("recheck-notice");
    let args = ["build", "game.velme", "--provider", "scripted"];
    let first = velme(&dir, &args, Some(&script(&dir, &[double(), add_one()])));
    assert_eq!(first.code, 0, "{}{}", first.stdout, first.stderr);
    let more = SOURCE
        .replace("Double(2) == 4\n", "Double(2) == 4\n        - Double(5) == 10\n")
        .replace("Add one.", "Add 1.");
    fs::write(dir.join("game.velme"), more).expect("source");
    let built = velme(&dir, &args, Some(&script(&dir, &[add_one()])));
    assert_eq!(built.code, 0, "{}{}", built.stdout, built.stderr);
    assert!(built.stderr.contains("Rebuilt `AddOne`. "), "{}", built.stderr);
    assert!(!built.stderr.contains("Rebuilt `Double`"), "{}", built.stderr);
}

#[test]
fn review3_script_loading_uses_the_program_version_before_any_reply() {
    for version in ["0.5", "0.6"] {
        let dir = project(&format!("review3-script-{version}"));
        fs::write(dir.join("game.velme"), SOURCE.replace("0.3", version)).expect("source");
        let path = dir.join("script.json");
        let entries = json!([double(), add_one(), {"$serde_json::private::Number": "5"}]);
        fs::write(&path, entries.to_string()).expect("script");
        let out = velme(
            &dir,
            &["build", "game.velme", "--provider", "scripted", "--json"],
            Some(&path),
        );
        if version == "0.5" {
            assert_eq!(contract_document(&out, 64)["diagnostics"][0]["code"], "VL0902");
        } else {
            contract_document(&out, 0);
        }
    }
}
