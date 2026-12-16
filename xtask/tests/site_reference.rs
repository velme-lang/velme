//! The static site gate and its inputs (R-REL-18).

use std::fs;

use serde_json::Value;
use velme_builtins::{CATALOG, ROUND_MODES, effect_operations};
use velme_diagnostics::Code;
use xtask::{site_reference::generate, verify, workspace_root};

#[test]
fn ac_rel_10_site_reference() {
    let root = workspace_root().unwrap();
    let steps = verify::steps(false).unwrap();
    for name in ["website-test", "website-build", "website-smoke"] {
        assert!(steps.iter().any(|step| step.name == name));
    }
    // Quick verification also runs this test, without Node. Full verification runs the content tests.
    let package: Value = serde_json::from_str(include_str!("../../website/package.json")).unwrap();
    let scripts = &package["scripts"];
    for hook in ["pretest", "prebuild", "predev"] {
        assert_eq!(scripts[hook], "npm run reference");
    }
    assert_eq!(scripts["reference"], "cargo xtask site-reference generated");
    assert_eq!(scripts["test"], "node --test scripts/*.test.mjs");
    assert!(root.join("website/scripts/guide.test.mjs").is_file());

    let tmp = tempfile::tempdir().unwrap();
    let out = tmp.path().join("generated");
    generate(&root, &out).unwrap();
    let read = |file| serde_json::from_slice::<Value>(&fs::read(out.join(file)).unwrap()).unwrap();
    let diagnostics = read("diagnostics.json");
    let rows = diagnostics.as_array().unwrap();
    assert_eq!(rows.len(), Code::ALL.len());
    for (row, code) in rows.iter().zip(Code::ALL) {
        assert_eq!(row["code"], code.as_str());
        assert_eq!(row["name"], code.name());
        assert_eq!(row["severity"], serde_json::to_value(code.severity()).unwrap());
        for field in ["meaning", "sample"] {
            assert!(!row[field].as_str().unwrap().is_empty());
        }
    }
    let builtins = read("builtins.json");
    let catalog = builtins["catalog"].as_array().unwrap();
    assert_eq!(catalog.len(), CATALOG.len());
    for (entry, builtin) in catalog.iter().zip(CATALOG) {
        assert_eq!(entry["name"], builtin.name);
        let signatures = entry["signatures"].as_array().unwrap();
        assert_eq!(signatures.len(), builtin.signatures.len());
        for (row, sig) in signatures.iter().zip(builtin.signatures) {
            assert_eq!(row["checks"], sig.in_checks);
            assert_eq!(row["ir"], sig.in_ir);
            assert_eq!(
                row["since"],
                if sig.available(false) { "velme/0.3" } else { "velme/0.4" }
            );
        }
    }
    assert_eq!(
        builtins["effects"].as_array().unwrap().len(),
        effect_operations(true, true).count()
    );
    assert_eq!(builtins["modes"], serde_json::json!(ROUND_MODES));

    // Dev, test and build all reuse the same output directory.
    generate(&root, &out).unwrap();
    assert_eq!(read("diagnostics.json"), diagnostics);
    assert_eq!(read("builtins.json"), builtins);

    let path = "docs/spec/reference/90-errors-glossary.md";
    let glossary = fs::read_to_string(root.join(path)).unwrap();
    let id = Code::TypeMismatch.as_str();
    let prefix = format!("| {id} |");
    let changed = glossary
        .lines()
        .filter(|line| !line.starts_with(&prefix))
        .collect::<Vec<_>>()
        .join("\n");
    let copy = tmp.path().join(path);
    fs::create_dir_all(copy.parent().unwrap()).unwrap();
    fs::write(copy, changed).unwrap();
    let error = generate(tmp.path(), &out).unwrap_err();
    assert!(
        error
            .to_string()
            .contains(&format!("missing glossary row or duplicate code for {id}"))
    );
}
