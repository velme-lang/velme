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
fn a3_a6_a7_repeatable_framing_root_diagnostics_and_policy_errors() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let source = "language: velme/0.4\ntype State:\n    x: Number\ntype Intent:\n    kind: Text\n    target: Text\ntype Step:\n    state: State\n    intents: List<Intent>\ngoal Update(state: State, x: Step) -> Step:\n    plan: \"Update.\"\ngoal Echo(x: Number) -> Number:\n    plan: \"Echo.\"\ngoal Maybe(x: Number?) -> Number?:\n    plan: \"Maybe.\"\n";
    fs::write(dir.join("test.velme"), source).unwrap();
    let p = program(source);
    let mut lock = Lock::new(p.language_version.clone());
    let artifacts = velme_runtime::Store::new(dir);
    fs::create_dir_all(artifacts.dir()).unwrap();
    for (i, g) in p.goals.iter().enumerate() {
        let mut ir = velme_check::wired_goal(&p, GoalId(i)).unwrap();
        ir.body = serde_json::from_value(input("x")).unwrap();
        let ir = valid_ir(&p, &serde_json::to_string(&ir).unwrap());
        let m = fixture_manifest(&p, &ir);
        let (artifact, data) = store::encode(&m, &ir).unwrap();
        fs::write(artifacts.path(artifact), data).unwrap();
        lock.entries.insert(Entry {
            file: "test.velme".into(),
            name: g.name.clone(),
            signature: m.signature,
            contract_key: m.contract_key,
            artifact,
        });
    }
    fs::write(dir.join("velme.lock"), lock.to_text()).unwrap();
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
        doc
    };
    for out in ["a", "b", "a"] {
        let doc = run(out, json!({"roots":["Echo"]}), 0);
        assert_eq!(doc["bindings"]["files"], json!(["bindings.mjs"]));
        assert_eq!(doc["results"][0]["goal"], "Echo");
    }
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
            .strip_prefix("export const bindings = ")
            .unwrap()
            .strip_suffix(";\n")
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
    let mixed = run("c", json!({"roots":["Echo","Maybe"]}), 64);
    assert_eq!(mixed["diagnostics"], json!([]));
    assert_eq!(mixed["results"][0]["diagnostics"], json!([]));
    assert_eq!(mixed["results"][0]["status"], "skipped");
    assert_eq!(mixed["results"][1]["status"], "failed");
    assert_eq!(mixed["results"][1]["diagnostics"][0]["code"], "VL0902");
    let bytes = fs::read(dir.join("a/bindings.mjs")).unwrap();
    assert_eq!(bytes, fs::read(dir.join("b/bindings.mjs")).unwrap());
    let module = std::str::from_utf8(&bytes).unwrap();
    let data: Value = serde_json::from_str(
        module
            .strip_prefix("export const bindings = ")
            .unwrap()
            .strip_suffix(";\n")
            .unwrap(),
    )
    .unwrap();
    assert_eq!(data["format"], "velme-bindings/1");
    assert_eq!(data["slots"], json!([[0, "Echo"]]));
    let body = data["body"].as_str().unwrap().as_bytes();
    let frame = [(body.len() as u32).to_le_bytes().as_slice(), body].concat();
    assert_eq!(data["digest"], blake3::hash(&frame).to_hex().to_string());
    let bad = run("a", json!({"roots":["Maybe"]}), 64);
    assert!(bad.to_string().contains("Maybe.x"));
    assert_eq!(bytes, fs::read(dir.join("a/bindings.mjs")).unwrap());
    assert_eq!(
        run("c", json!({"roots":["Echo"],"extra":true}), 64)["diagnostics"][0]["code"],
        "VL0902"
    );
    assert!(!dir.join("c").exists());
}
