//! D-345 offline generation.
use serde_json::{Value, json};
use std::{fs, process::Command};
use velme_runtime_core::{
    lock::{Entry, Lock},
    store,
};
use velme_sema::hir::GoalId;
use velme_test_support::{fixture_manifest, ir_json::input, program, valid_ir};

#[test]
fn ac_emb_06_a3_a6_a7_repeatable_framing_root_diagnostics_and_policy_errors() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let source = "language: velme/0.4\ntype Age = Number where value >= 18\ngoal Adult(x: Age) -> Age:\n    plan: \"Adult.\"\ntype State:\n    x: Number\ntype Intent:\n    kind: Text\n    target: Text\ntype Step:\n    state: State\n    intents: List<Intent>\ngoal Update(state: State, x: Step) -> Step:\n    plan: \"Update.\"\ngoal Echo(x: Number) -> Number:\n    plan: \"Echo.\"\ngoal Maybe(x: Number?) -> Number?:\n    plan: \"Maybe.\"\n";
    locked(dir, source);
    let run = |out: &str, policy: Value, exit| {
        fs::write(dir.join("policy.json"), policy.to_string()).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_velme"))
            .current_dir(dir)
            .args([
                "bindings",
                "test.velme",
                "--policy",
                "policy.json",
                "--out",
                out,
                "--json",
            ])
            .output()
            .unwrap();
        let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(exit), "{doc}");
        for goal in doc["results"].as_array().unwrap() {
            assert_eq!(goal["trust"].as_object().unwrap().len(), 6);
            assert!(goal["trust"]["examples_rerun"].is_null());
        }
        doc
    };
    for out in ["a", "b", "a"] {
        let doc = run(out, json!({"roots":["Echo"]}), 0);
        assert_eq!(doc["bindings"]["files"], json!(["bindings.mjs", "bindings.d.mts"]));
        assert_eq!(doc["results"][0]["goal"], "Echo");
    }
    // P9d2 review finding 6: the copy backup restores old bytes on second rename failure.
    let blocked = dir.join("blocked");
    fs::create_dir_all(blocked.join("bindings.mjs")).unwrap();
    fs::write(blocked.join("bindings.d.mts"), "old").unwrap();
    run("blocked", json!({"roots":["Echo"]}), 64);
    assert_eq!(fs::read(blocked.join("bindings.d.mts")).unwrap(), b"old");
    assert_eq!(fs::read_dir(blocked).unwrap().count(), 2);
    // P9d1 R7: compare against a file created with the same process umask.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &str| fs::metadata(dir.join(path)).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode("a/bindings.mjs"), mode("policy.json") & 0o644);
    }
    let unknown = run("c", json!({"roots":["Echo","Missing","AlsoMissing"]}), 64);
    assert_eq!(unknown["results"][1]["diagnostics"][0]["code"], "VL0903");
    assert_eq!(unknown["results"][2]["status"], "skipped");
    let kind = "<>&\u{2028}\u{2029}\"\\\n";
    run(
        "escaped",
        json!({"roots":["Update"],"events":[[kind,"Update","State","Step"],["__proto__","Update","State","Step"]]}),
        0,
    );
    let module = fs::read_to_string(dir.join("escaped/bindings.mjs")).unwrap();
    assert!(!module.contains(['<', '>', '&', '\u{2028}', '\u{2029}']));
    let data: Value = serde_json::from_str(
        module
            .lines()
            .next()
            .unwrap()
            .strip_prefix("export const bindings = ")
            .unwrap()
            .strip_suffix(";")
            .unwrap(),
    )
    .unwrap();
    let doc: Value = serde_json::from_str(data["body"].as_str().unwrap()).unwrap();
    assert_eq!(doc[8][0][0], kind);
    assert_eq!(doc[8][1][0], "__proto__");
    let invalid = run(
        "c",
        json!({"roots":["Echo"],"events":[["bad","Echo","Number",null]]}),
        64,
    );
    let message = invalid["results"][0]["diagnostics"][0]["message"].as_str().unwrap();
    assert!(message.contains("bad") && message.contains("record"));
    for (policy, reason) in [
        (json!([["Echo"], []]), "policy must be an object"),
        (json!({"roots":[]}), "roots must not be empty"),
        (json!({"roots":["Echo","Echo"]}), "duplicate root"),
    ] {
        let bad = run("c", policy, 64);
        assert!(
            bad["diagnostics"][0]["message"].as_str().unwrap().contains(reason),
            "{bad}"
        );
    }
    let bad_policy = run("c", json!({"roots":["Echo"],"extra":true}), 64);
    assert_eq!(bad_policy["results"], json!([]));
    let human = Command::new(env!("CARGO_BIN_EXE_velme"))
        .current_dir(dir)
        .args(["bindings", "test.velme", "--policy", "policy.json", "--out", "c"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&human.stderr).contains("unknown field"));
    run("mixed", json!({"roots":["Echo","Adult"]}), 0);
    run("nullable", json!({"roots":["Echo","Maybe"]}), 0);
    assert!(
        fs::read_to_string(dir.join("nullable/bindings.d.mts"))
            .unwrap()
            .contains("Decimal | null")
    );
    assert_eq!(
        fs::read(dir.join("a/bindings.d.mts")).unwrap(),
        fs::read(dir.join("b/bindings.d.mts")).unwrap()
    );
    let bytes = fs::read(dir.join("a/bindings.mjs")).unwrap();
    assert_eq!(bytes, fs::read(dir.join("b/bindings.mjs")).unwrap());
    let module = std::str::from_utf8(&bytes).unwrap();
    let data: Value = serde_json::from_str(
        module
            .lines()
            .next()
            .unwrap()
            .strip_prefix("export const bindings = ")
            .unwrap()
            .strip_suffix(";")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(data["format"], "velme-bindings/1");
    assert_eq!(data["slots"], json!([[0, "Echo"]]));
    let body = data["body"].as_str().unwrap().as_bytes();
    let frame = [(body.len() as u32).to_le_bytes().as_slice(), body].concat();
    assert_eq!(data["digest"], blake3::hash(&frame).to_hex().to_string());
    run("adult", json!({"roots":["Adult"]}), 0);
    // P9e2 review 8: fail against the existing output directory.
    let types = fs::read(dir.join("a/bindings.d.mts")).unwrap();
    run("a", json!({"roots":["Echo"],"extra":true}), 64);
    assert_eq!(types, fs::read(dir.join("a/bindings.d.mts")).unwrap());
    assert_eq!(bytes, fs::read(dir.join("a/bindings.mjs")).unwrap());
    assert_eq!(
        run("c", json!({"roots":["Echo"],"extra":true}), 64)["diagnostics"][0]["code"],
        "VL0902"
    );
    assert!(!dir.join("c").exists());
}

#[allow(clippy::expect_used)]
fn locked(dir: &std::path::Path, source: &str) {
    fs::write(dir.join("test.velme"), source).expect("write source");
    let p = program(source);
    let mut lock = Lock::new(p.language_version.clone());
    let artifacts = velme_runtime::Store::new(dir);
    fs::create_dir_all(artifacts.dir()).expect("create artifact directory");
    for (i, g) in p.goals.iter().enumerate() {
        let mut ir = velme_check::wired_goal(&p, GoalId(i)).expect("wire goal");
        let body = if g.name == "Zero" {
            velme_test_support::ir_json::literal(0)
        } else if matches!(g.name.as_str(), "Reset" | "Clear") {
            json!({"kind":"record","type":"Step","fields":{"state":input("state"),
                "intents":{"kind":"literal","type":{"t":"List","of":{"t":"Record","name":"Intent"}},"value":[]}}})
        } else {
            input("x")
        };
        ir.body = serde_json::from_value(body).expect("decode IR body");
        let ir = valid_ir(&p, &serde_json::to_string(&ir).expect("encode IR"));
        let m = fixture_manifest(&p, &ir);
        let (artifact, data) = store::encode(&m, &ir).expect("encode artifact");
        fs::write(artifacts.path(artifact), data).expect("write artifact");
        lock.entries.insert(Entry {
            file: "test.velme".into(),
            name: g.name.clone(),
            signature: m.signature,
            contract_key: m.contract_key,
            artifact,
        });
    }
    fs::write(dir.join("velme.lock"), lock.to_text()).expect("write lock");
}

#[test]
fn ac_emb_07_generated_events_and_nominal_codecs() {
    // P9e2 review 7: exercise Decimal round trips as well as declarations.
    check_bindings("bindings-check.mts");
    check_bindings("bindings.test.mjs");
}

#[test]
fn ac_emb_15_nominal_provenance_and_inert_names() {
    check_bindings("bindings.test.mjs");
}

#[allow(clippy::unwrap_used, clippy::expect_used)]
fn check_bindings(script: &str) {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    locked(
        dir,
        r#"language: velme/0.4
type Entry:
    constructor: Text
    __proto__: Text
    amount: Number
type Twin:
    constructor: Text
    __proto__: Text
    amount: Number
type Intent:
    kind: Text
    target: Text
type Step:
    state: Entry
    intents: List<Intent>
goal Clear(state: Entry, x: List<Number?>?) -> Step:
    plan: "Clear."
goal Reset(state: Entry) -> Step:
    plan: "Reset."
goal Dispose(state: Entry, x: Step) -> Step:
    plan: "Dispose."
goal Echo(x: Twin) -> Twin:
    plan: "Echo."
type A = Number where value >= 18
type B = Number where value >= 18
type C = Text one of "Z", "A"
type D = Text one of "Z", "A"
type Plain:
    n: Number
type X where value.n >= 0:
    n: Number
type Y where value.n >= 0:
    n: Number
goal PlainEcho(x: Plain) -> Plain:
    plan: "Echo."
goal Values(x: List<A?>?, b: List<B?>?, c: List<C?>?, d: List<D?>?, r: X, s: Y, rows: List<X?>?, more: List<Y?>?) -> List<A?>?:
    plan: "Echo."
goal Zero() -> Number:
    plan: "Zero."
goal Grid(x: List<List<Number>>) -> List<List<Number>>:
    plan: "Grid."
goal ECHO(x: Entry) -> Entry:
    plan: "Echo."
"#,
    );
    let policy = json!({"roots":["Reset","Dispose","Echo","ECHO","Grid","Zero","Clear","Values","PlainEcho"],"events":[
        ["clear","Clear","Entry","List<Number?>?"],["reset","Reset","Entry",null],["__proto__","Dispose","Entry","Step"],
        ["</script>\n\"&","Reset","Entry",null]]});
    fs::write(dir.join("policy.json"), policy.to_string()).unwrap();
    assert!(
        Command::new(env!("CARGO_BIN_EXE_velme"))
            .current_dir(dir)
            .args(["bindings", "test.velme", "--policy", "policy.json", "--out", "."])
            .status()
            .unwrap()
            .success()
    );
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let web = root.join("crates/velme-web");
    for file in [
        "package.json",
        "index.mjs",
        "index.d.mts",
        "generated.mjs",
        "generated.d.mts",
        "runtime.mjs",
    ] {
        fs::copy(web.join(file), dir.join(file)).unwrap();
    }
    fs::copy(root.join("tests/browser").join(script), dir.join(script)).unwrap();
    let mut cmd = Command::new("node");
    if script.ends_with(".mts") {
        let compiler = root.join("playground/node_modules/typescript/bin/tsc");
        assert!(compiler.is_file(), "TypeScript missing: run npm ci in playground");
        cmd.arg(compiler)
            .args(["--strict", "--noEmit", "--module", "nodenext", "--target", "es2022"]);
    }
    let status = cmd
        .current_dir(dir)
        .arg(script)
        .status()
        .expect("bindings checks require Node.js");
    assert!(status.success(), "bindings check {script} failed with {status}");
}
