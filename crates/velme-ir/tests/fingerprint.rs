//! Fingerprints (`runtime/32` §2, D-11, D-26): signatures, `contract_key`, `synthesis_key` and `execution_id`.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::path::{Path, PathBuf};

use serde_json::json;
use velme_ir::{
    Fingerprint, Goal, ReservedKeys, Synthesis, compatibility, contract_key, execution_id, extends_contract,
    from_json_str, signature, synthesis_key, to_canonical_string,
};
use velme_sema::hir::{GoalId, Program};
use velme_sema::{SourceFile, analyze};

fn repo(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn program(text: &str) -> Program {
    let (program, diags) = analyze(&SourceFile::new("test.velme", text));
    assert!(diags.iter().all(|d| !d.is_error()), "{diags:#?}");
    program.expect("a program without errors")
}

fn goal_id(program: &Program, name: &str) -> GoalId {
    GoalId(
        program
            .goals
            .iter()
            .position(|g| g.name == name)
            .unwrap_or_else(|| panic!("no goal {name}")),
    )
}

fn sig(program: &Program, goal: &str) -> Fingerprint {
    signature(program, goal_id(program, goal)).expect("signature")
}

fn key(program: &Program, goal: &str) -> Fingerprint {
    contract_key(program, goal_id(program, goal)).expect("contract key")
}

#[test]
fn ac_syn_27_contract_key_includes_the_language_version() {
    let source = "goal Read(day: Number) -> Number:\n    plan: \"Read.\"\n";
    let headerless = program(source);
    let v03 = program(&format!("language: velme/0.3\n{source}"));
    let v04 = program(&format!("language: velme/0.4\n{source}"));
    assert_eq!(
        (
            &*headerless.language_version,
            &*v03.language_version,
            &*v04.language_version
        ),
        ("0.3", "0.3", "0.4")
    );
    assert_eq!(key(&headerless, "Read"), key(&v03, "Read"));
    assert_ne!(key(&v03, "Read"), key(&v04, "Read"));
}

const SUMMARY: &str = r#"language: velme/0.3

type Badge:
    label: Text

type Player:
    name: Text
    score: Number
    badge: Badge?

type Summary:
    score: Number
    player: Player

goal CalculateScore(player: Player) -> Number:
    plan: "Return the player's score."
    check:
        - result == player.score

goal Describe(label: Text) -> Text:
    plan: "Repeat the label."

goal BuildSummary(player: Player) -> Summary:
    call:
        score = CalculateScore(player)
    plan: "Build the summary."
    check:
        - result.score == score
        - every p in [player] has p.score >= 0
    examples:
        - BuildSummary(Player(name: "Lina", score: 820, badge: nothing)) == Summary(score: 820, player: Player(name: "Lina", score: 820, badge: nothing))
"#;

/// `SUMMARY` with the first `from` replaced by `to`.
fn edited(from: &str, to: &str) -> Program {
    assert!(SUMMARY.contains(from), "{from}");
    program(&SUMMARY.replacen(from, to, 1))
}

// ---- the `b3:` form ----

#[test]
fn blake3_golden_vectors_of_r_ir_21() {
    for (json, hex) in [
        (
            r#"{"a":3,"b":1,"é":2}"#,
            "7d56b0352359754359630cf7b7b84db97df2d79f02a5ae541912a1dee18688d6",
        ),
        (
            r#"{"s":"line1\nline2\ttab\"quoteé"}"#,
            "0856a95de184ff551d749d960cbe5f544945772b29a30393420f339d80449862",
        ),
        (
            r#"{"n":0.1}"#,
            "5b7a23a0b8b66250921682288e8176595b285f99ee4cf48fdb74d94ce1d23f3d",
        ),
    ] {
        let value: serde_json::Value = from_json_str(json, ReservedKeys::Reject).expect("parses");
        assert_eq!(to_canonical_string(&value).expect("canonical"), json);
        let fingerprint = Fingerprint::of(&value).expect("hashes");
        assert_eq!(fingerprint.hex(), hex);
        assert_eq!(fingerprint.to_string(), format!("b3:{hex}"));
        assert_eq!(fingerprint.to_string().parse::<Fingerprint>(), Ok(fingerprint));
    }
}

/// R-IR-21's canonical form is JCS-like, not JCS: keys sort by code point (UTF-8 bytes), not UTF-16 code units, so
/// `｡` (U+FF61) sorts before `😀` (U+1F600, the surrogates D83D DE00); and numbers are plain decimals (R-TYP-08), not
/// ES6 renderings such as `1e+21` and `1e-7`.
#[test]
fn canonical_json_is_jcs_like_not_jcs() {
    for (input, canonical, hex) in [
        (
            r#"{"😀":2,"｡":1}"#,
            r#"{"｡":1,"😀":2}"#,
            "899b786e1c7b7f49e7315b2211771e725f2fd047cf784a9400d66bca18e9f843",
        ),
        (
            r#"{"n":1e21}"#,
            r#"{"n":1000000000000000000000}"#,
            "9fc33899cf05af9c90c9aceb75c5b16c651ecb9e0cc703147a574ea8d530e185",
        ),
        (
            r#"{"n":1e-7}"#,
            r#"{"n":0.0000001}"#,
            "a06f5c50a25acd77e208ba662c6054caba0776076d697837e4cb0984fe154db9",
        ),
    ] {
        let value: serde_json::Value = from_json_str(input, ReservedKeys::Reject).expect("parses");
        assert_eq!(to_canonical_string(&value).expect("canonical"), canonical);
        assert_eq!(Fingerprint::of(&value).expect("hashes").hex(), hex, "{canonical}");
    }
}

/// The `contract_key` of one fixed goal, spelled out: the D-81 document is built by hand, so a change to a Rust
/// type's serialization can't reach it. Changing this value invalidates every lock. Re-pinned for the IR/builtins
/// 0.4 bump (R-ART-27); and for AC-ART-21, whose budget document adds
/// `max_run_fuel`, `max_run_output_bytes`, `max_recursion_depth` and `scratch_stack_bytes` (R-ART-23, D-182).
#[test]
fn contract_key_golden_value() {
    let mut old_budget = program(SUMMARY);
    let goal = goal_id(&old_budget, "CalculateScore");
    old_budget.goals[goal.0].budget.max_goal_calls = 128;
    assert_eq!(
        contract_key(&old_budget, goal).expect("old contract key").to_string(),
        "b3:6e24b277a938c67af2cde2a47679651fbad7e80d501bb65cbd9d49cc286dd4b1"
    );
    assert_eq!(
        key(&program(SUMMARY), "CalculateScore").to_string(),
        "b3:86a9a229158605baf1ec9ceb8940d284d311af19c9a00e4f7d84953285f8de21"
    );
}

const DOMAIN_GOAL: &str = "type Age = Number where value >= 18
type Tier = Text one of \"A\", \"B\"
type Unused = Number where value > 0
type Offer where value.price >= 0:
    price: Number
    tier: Tier
type Person:
    age: Age

goal G(person: Person, offers: List<Offer?>) -> Age:
    plan: \"p\"

goal H(x: Number) -> Number:
    call:
        r = G(Person(age: 30), [])
    plan: \"p\"
";

/// AC-ART-13: a set, a bound, a residual condition or a field domain changes the signature and its caller's key;
/// layout, comments and Number spelling don't, and neither do domains `H` doesn't reach (R-ART-27).
#[test]
fn ac_art_13_domain_declarations_enter_signatures() {
    let base = program(DOMAIN_GOAL);
    for (from, to) in [
        ("value >= 18", "value >= 21"),
        ("\"A\", \"B\"", "\"A\", \"C\""),
        ("value.price >= 0", "value.price >= 0 and value.price != 3"),
        ("    age: Age", "    age: Number"),
    ] {
        let changed = program(&DOMAIN_GOAL.replace(from, to));
        assert_ne!(sig(&base, "G"), sig(&changed, "G"), "{to}");
        assert_ne!(key(&base, "H"), key(&changed, "H"), "{to}");
    }
    let same = program(&DOMAIN_GOAL.replace("value >= 18", "value   >=  018.0 # adult"));
    assert_eq!(sig(&base, "G"), sig(&same, "G"));
    let unused = program(&DOMAIN_GOAL.replace("value > 0", "value > 1"));
    assert_eq!(sig(&base, "G"), sig(&unused, "G"));
    let no_domains = program("goal H(x: Number) -> Number:\n    plan: \"p\"\n");
    assert_eq!(sig(&base, "H"), sig(&no_domains, "H"));
}

/// AC-ART-13, R-ART-27: a domain-free goal keeps the keys D1 wrote, even beside a domain declaration it doesn't
/// reach. The expected keys are read from the committed `examples/beginner/velme.lock`.
#[test]
fn ac_art_13_domain_free_keys_equal_the_d1_lock() {
    let lock = read(&repo("examples/beginner/velme.lock"));
    let entry = lock
        .split("[[goal]]")
        .find(|e| e.contains("name          = \"Add\""))
        .expect("an Add entry");
    let locked = |field: &str| {
        let line = entry
            .lines()
            .find(|l| l.starts_with(field))
            .unwrap_or_else(|| panic!("no {field}"));
        line.split('"').nth(1).expect("a quoted value").to_owned()
    };
    let source = read(&repo("examples/beginner/add.velme"));
    for text in [
        source.clone(),
        format!("{source}\ntype Adult = Number where value >= 18\n"),
    ] {
        let p = program(&text);
        assert_eq!(sig(&p, "Add").to_string(), locked("signature"));
        assert_eq!(key(&p, "Add").to_string(), locked("contract_key"));
    }
}

/// AC-ART-14: a declaration hash covers its transitive declarations, not goals.
#[test]
fn ac_art_14_declaration_hash_covers_dependencies_only() {
    let offer = |p: &Program| {
        let id = p.domains.iter().position(|d| d.name == "Offer").expect("Offer");
        velme_ir::declaration_hash(p, velme_sema::hir::DomainId(id)).expect("a hash")
    };
    let base = program(DOMAIN_GOAL);
    assert_eq!(
        offer(&base),
        offer(&program(&DOMAIN_GOAL.replace("plan: \"p\"", "plan: \"q\"")))
    );
    assert_ne!(
        offer(&base),
        offer(&program(&DOMAIN_GOAL.replace("\"A\", \"B\"", "\"A\", \"C\"")))
    );
    assert_eq!(
        offer(&base),
        offer(&program(&DOMAIN_GOAL.replace("value >= 18", "value >= 19")))
    );
}

/// AC-ART-16: the signature document pins `domains` first, each declaration once in name order, and Domain
/// references in inputs, fields and output; a goal that reaches no domain has no `domains` member.
#[test]
fn ac_art_16_golden_signature_document() {
    let p = program(DOMAIN_GOAL);
    let doc = velme_ir::signature_document(&p, goal_id(&p, "G")).expect("a document");
    let text = to_canonical_string(&doc).expect("canonical");
    let age = r#"{"base":{"t":"Number"},"name":"Age","where":{"kind":"binary","lhs":{"kind":"value"},"op":">=","rhs":{"kind":"number","value":"18"}}}"#;
    let offer = r#"{"fields":[["price",{"t":"Number"}],["tier",{"name":"Tier","t":"Domain"}]],"name":"Offer","where":{"kind":"binary","lhs":{"base":{"kind":"value"},"field":"price","kind":"field"},"op":">=","rhs":{"kind":"number","value":"0"}}}"#;
    let tier = r#"{"base":{"t":"Text"},"name":"Tier","one_of":["A","B"]}"#;
    let expected = format!(
        r#"{{"domains":[{age},{offer},{tier}],"goal":"G","inputs":[["person",{{"name":"Person","t":"Record"}}],["offers",{{"of":{{"of":{{"name":"Offer","t":"Domain"}},"t":"Optional"}},"t":"List"}}]],"output":{{"name":"Age","t":"Domain"}},"types":{{"Person":{{"fields":[["age",{{"name":"Age","t":"Domain"}}]]}}}}}}"#
    );
    assert_eq!(text, expected);
    let free = velme_ir::signature_document(&p, goal_id(&p, "H")).expect("a document");
    assert!(
        free.get("domains").is_none(),
        "a domain-free signature omits `domains`: {free}"
    );
}

fn domain_id(p: &Program, name: &str) -> velme_sema::hir::DomainId {
    velme_sema::hir::DomainId(p.domains.iter().position(|d| d.name == name).expect("a domain"))
}

/// The canonical declaration-hash document of domain `name`.
fn declaration(p: &Program, name: &str) -> String {
    let doc = velme_ir::declaration_document(p, domain_id(p, name)).expect("a document");
    to_canonical_string(&doc).expect("canonical")
}

/// Architect review F3a (AC-ART-13/14): a plain record a condition constructs is part of the domain, so changing its
/// field changes the goal's signature and the domain's declaration hash.
#[test]
fn ac_art_13_condition_constructors_enter_signature_and_declaration_hash() {
    let source = "type P:\n    x: Number\n    tag: Text\ntype D = Number where P(x: value, tag: \"a\").x >= 0\n\n\
                  goal G(d: D) -> Number:\n    plan: \"p\"\n";
    let base = program(source);
    let changed = program(&source.replace("tag: Text", "tag: Text?"));
    assert_ne!(sig(&base, "G"), sig(&changed, "G"));
    let hash = |p: &Program| velme_ir::declaration_hash(p, domain_id(p, "D")).expect("a hash");
    assert_ne!(hash(&base), hash(&changed));
    let doc = velme_ir::signature_document(&base, goal_id(&base, "G")).expect("a document");
    assert!(doc["types"].get("P").is_some(), "{doc}");
}

/// Architect review F3b (AC-ART-14): constructor cycles end; the root is never its own dependency and each
/// dependency appears once.
#[test]
fn ac_art_14_constructor_cycles_leave_the_root_out() {
    let selfish = program("type A where A(x: 1).x <= value.x:\n    x: Number\n");
    let doc = declaration(&selfish, "A");
    assert!(doc.ends_with(r#""dependencies":[]}"#), "{doc}");
    velme_ir::declaration_hash(&selfish, domain_id(&selfish, "A")).expect("a hash");
    let cycle = program("type A where B(a: value).a.x >= 0:\n    x: Number\ntype B:\n    a: A\n");
    let doc = declaration(&cycle, "A");
    let b = r#"{"fields":[["a",{"name":"A","t":"Domain"}]],"name":"B"}"#;
    assert!(doc.ends_with(&format!(r#""dependencies":[{b}]}}"#)), "{doc}");
    velme_ir::declaration_hash(&cycle, domain_id(&cycle, "A")).expect("a hash");
}

/// Architect review F3c (AC-ART-14): the declaration-hash document of `Offer`, spelled out, and its hash. Changing
/// either changes every probe seed (R-SYNTH-65).
#[test]
fn ac_art_14_declaration_hash_golden_value() {
    let p = program(DOMAIN_GOAL);
    let offer = r#"{"fields":[["price",{"t":"Number"}],["tier",{"name":"Tier","t":"Domain"}]],"name":"Offer","where":{"kind":"binary","lhs":{"base":{"kind":"value"},"field":"price","kind":"field"},"op":">=","rhs":{"kind":"number","value":"0"}}}"#;
    let tier = r#"{"base":{"t":"Text"},"name":"Tier","one_of":["A","B"]}"#;
    assert_eq!(
        declaration(&p, "Offer"),
        format!(r#"{{"declaration":{offer},"dependencies":[{tier}]}}"#)
    );
    assert_eq!(
        velme_ir::declaration_hash(&p, domain_id(&p, "Offer"))
            .expect("a hash")
            .to_string(),
        "b3:277d0942690ef66b77cd3b3fe5e2f7ab9290ef2819887f94fce058066c240533"
    );
}

/// Architect review F3d (AC-ART-13/14): a record domain's plain-record field is in the signature's `types` and the
/// domain's `dependencies`; the record domain itself never is in `types`.
#[test]
fn ac_art_13_record_domain_fields_reach_plain_records() {
    let p = program(
        "type Seller:\n    name: Text\ntype Offer where value.price >= 0:\n    price: Number\n    seller: Seller\n\n\
         goal G(o: Offer) -> Number:\n    plan: \"p\"\n",
    );
    let doc = velme_ir::signature_document(&p, goal_id(&p, "G")).expect("a document");
    let types: Vec<&String> = doc["types"].as_object().expect("types").keys().collect();
    assert_eq!(types, ["Seller"]);
    let seller = r#"{"fields":[["name",{"t":"Text"}]],"name":"Seller"}"#;
    assert!(declaration(&p, "Offer").ends_with(&format!(r#""dependencies":[{seller}]}}"#)));
}

/// D-85: the compatibility unit is `MAJOR`, or `MAJOR.MINOR` while `MAJOR` is 0, as Cargo reads versions.
#[test]
fn compatibility_units_follow_cargo() {
    for (version, unit) in [
        ("0.1", "0.1"),
        ("0.1.4", "0.1"),
        ("1.2", "1"),
        ("12.0.3", "12"),
        ("0", "0"),
    ] {
        assert_eq!(compatibility(version), unit, "{version}");
    }
}

#[test]
fn fingerprints_have_one_written_form() {
    let fingerprint = Fingerprint::of_bytes(b"velme");
    let text = fingerprint.to_string();
    assert_eq!(serde_json::to_value(fingerprint).expect("serializes"), json!(text));
    assert_eq!(
        from_json_str::<Fingerprint>(&format!("\"{text}\""), ReservedKeys::Reject).expect("parses"),
        fingerprint
    );
    for bad in [
        text.to_uppercase(),
        text.replacen("b3:", "B3:", 1),
        text.replacen("b3:", "", 1),
        text.replacen("b3:", "b2:", 1),
        text[..text.len() - 1].to_owned(),
        format!("{text}0"),
        format!("{} ", text),
    ] {
        assert!(bad.parse::<Fingerprint>().is_err(), "{bad}");
        assert!(
            from_json_str::<Fingerprint>(&format!("\"{bad}\""), ReservedKeys::Reject).is_err(),
            "{bad}"
        );
    }
}

// ---- signature ----

/// The golden composite's `goal_signature`s are its children's real signatures (`compiler/21` R-IR-09).
#[test]
fn golden_ir_call_signatures_are_the_children_signatures() {
    let program = program(&read(&repo("tests/golden/ir/goals.velme")));
    let mut checked = 0;
    insta::glob!("../../../tests/golden/ir/accept", "*.json", |path| {
        let goal: Goal = from_json_str(&read(path), ReservedKeys::Reject).expect("golden parses");
        for call in goal.flat_calls() {
            assert_eq!(
                call.goal_signature,
                sig(&program, &call.goal).to_string(),
                "{}: call `{}`",
                path.display(),
                call.binding
            );
            checked += 1;
        }
    });
    assert!(checked > 0, "no golden IR has calls");
}

/// `runtime/32` §2: the goal name, the inputs and output, and every record type they reach, in IR type form.
#[test]
fn signature_hashes_name_inputs_output_and_record_types() {
    let program = program(&read(&repo("tests/golden/ir/goals.velme")));
    let player =
        json!({"fields": [["name", {"t": "Text"}], ["jump_height", {"t": "Number"}], ["score", {"t": "Number"}]]});
    let doc = json!({
        "goal": "CalculateScore",
        "inputs": [["player", {"t": "Record", "name": "Player"}]],
        "output": {"t": "Number"},
        "types": {"Player": player},
    });
    assert_eq!(sig(&program, "CalculateScore"), Fingerprint::of(&doc).expect("hashes"));
}

/// Pins the key documents: a changed value here changes every stored key, so it needs a reason (R-ART-04).
#[test]
fn golden_goal_fingerprints() {
    let program = program(&read(&repo("tests/golden/ir/goals.velme")));
    let keys: Vec<String> = program
        .goals
        .iter()
        .enumerate()
        .map(|(i, g)| {
            let id = GoalId(i);
            format!(
                "{}\n  signature    {}\n  contract_key {}",
                g.name,
                signature(&program, id).expect("signature"),
                contract_key(&program, id).expect("contract key")
            )
        })
        .collect();
    insta::assert_snapshot!(keys.join("\n"));
}

#[test]
fn signature_covers_name_inputs_output_and_reachable_records() {
    let base = program(SUMMARY);
    // A record reached only through a field (`Player.badge`) is part of the signature of every goal that reaches it.
    for (from, to) in [
        ("    label: Text\n", "    label: Text\n    tier: Number\n"),
        ("    label: Text\n", "    title: Text\n"),
        ("    label: Text\n", "    label: Number\n"),
    ] {
        let changed = edited(from, to);
        for goal in ["CalculateScore", "BuildSummary"] {
            assert_ne!(sig(&base, goal), sig(&changed, goal), "{goal}: {to}");
        }
        assert_eq!(sig(&base, "Describe"), sig(&changed, "Describe"), "{to}");
    }
    let describe = sig(&base, "Describe");
    assert_ne!(
        describe,
        sig(&edited("goal Describe(label", "goal Describe(text"), "Describe")
    );
    assert_ne!(
        describe,
        sig(&edited("(label: Text) -> Text", "(label: Text) -> Text?"), "Describe")
    );
    assert_ne!(
        describe,
        sig(&edited("(label: Text) -> Text", "(label: Text?) -> Text"), "Describe")
    );
    assert_ne!(describe, sig(&edited("goal Describe", "goal Repeat"), "Repeat"));
}

// ---- contract_key ----

#[test]
fn signature_ignores_plan_checks_and_examples_contract_key_does_not() {
    let base = program(SUMMARY);
    for (from, to) in [
        ("Build the summary.", "Build the summary, carefully."),
        ("result.score == score", "result.score >= score"),
        ("        - every p in [player] has p.score >= 0\n", ""),
        ("score: 820, player", "score: 821, player"),
        ("Summary:\n    call:", "Summary:\n    budget cpu=10ms\n    call:"),
    ] {
        let changed = edited(from, to);
        assert_eq!(sig(&base, "BuildSummary"), sig(&changed, "BuildSummary"), "{to}");
        assert_ne!(key(&base, "BuildSummary"), key(&changed, "BuildSummary"), "{to}");
    }
}

#[test]
fn contract_key_ignores_layout_comments_and_variable_names() {
    let base = program(SUMMARY);
    for (from, to) in [
        ("goal Describe", "# A comment.\n\ngoal Describe"),
        ("result.score == score", "result.score==score  # the bound score"),
        (
            "every p in [player] has p.score >= 0",
            "every q in [player] has q.score >= 0",
        ),
        ("score: 820, player", "score: 820.0, player"),
        ("score: 820, player", "score: 0820, player"),
        ("score: 820, player", "score: 8_20, player"),
    ] {
        let changed = edited(from, to);
        assert_eq!(key(&base, "BuildSummary"), key(&changed, "BuildSummary"), "{to}");
    }
}

/// R-ART-02, D-11: a parent keys on its child's signature, so a new plan for the child changes the child's
/// `contract_key` only.
#[test]
fn child_contract_change_leaves_parent_keys_alone() {
    let base = program(SUMMARY);
    let changed = edited("Return the player's score.", "Return the score.");
    assert_ne!(key(&base, "CalculateScore"), key(&changed, "CalculateScore"));
    assert_eq!(sig(&base, "CalculateScore"), sig(&changed, "CalculateScore"));
    assert_eq!(key(&base, "BuildSummary"), key(&changed, "BuildSummary"));
    // A child whose signature changes does change the parent's key.
    let output = edited("-> Number:\n    plan: \"Return", "-> Number?:\n    plan: \"Return");
    assert_ne!(key(&base, "BuildSummary"), key(&output, "BuildSummary"));
}

#[test]
fn keys_do_not_depend_on_declaration_order() {
    let base = program(SUMMARY);
    let moved = SUMMARY.replacen(
        "goal Describe(label: Text) -> Text:\n    plan: \"Repeat the label.\"\n\n",
        "",
        1,
    ) + "\ngoal Describe(label: Text) -> Text:\n    plan: \"Repeat the label.\"\n";
    let moved = program(&moved);
    for goal in ["CalculateScore", "Describe", "BuildSummary"] {
        assert_eq!(sig(&base, goal), sig(&moved, goal), "{goal}");
        assert_eq!(key(&base, goal), key(&moved, goal), "{goal}");
    }
}

// ---- synthesis_key and execution_id ----

#[test]
fn synthesis_key_takes_the_compiler_major_minor_only() {
    let contract = key(&program(SUMMARY), "BuildSummary");
    let base = Synthesis {
        input_version: "leaf-v1",
        compiler_version: "0.1.4",
        provider: "anthropic",
        model: "model-a",
    };
    let at = |s: Synthesis<'_>| synthesis_key(contract, &s).expect("synthesis key");
    // R-ART-04: a patch release changes no key.
    assert_eq!(
        at(base),
        at(Synthesis {
            compiler_version: "0.1.9",
            ..base
        })
    );
    assert_eq!(
        at(base),
        at(Synthesis {
            compiler_version: "0.1.0-rc.1",
            ..base
        })
    );
    // R-ART-03: everything else a synthesis run adds is part of the store key.
    for other in [
        Synthesis {
            compiler_version: "0.2.0",
            ..base
        },
        Synthesis {
            input_version: "leaf-v2",
            ..base
        },
        Synthesis {
            provider: "ollama",
            ..base
        },
        Synthesis {
            model: "model-b",
            ..base
        },
    ] {
        assert_ne!(at(base), at(other), "{other:?}");
    }
    let other_contract = key(&program(SUMMARY), "CalculateScore");
    assert_ne!(at(base), synthesis_key(other_contract, &base).expect("synthesis key"));
}

#[test]
fn execution_id_follows_the_child_artifacts() {
    let [parent, a, b] = ["parent", "child-a", "child-b"].map(|s| Fingerprint::of_bytes(s.as_bytes()));
    let id = execution_id(parent, &[a, b]);
    // Built by hand, it is still the canonical JSON of its document.
    let doc = json!({"artifact": parent, "children": [a, b]});
    assert_eq!(id, Fingerprint::of(&doc).expect("hashes"));
    assert_ne!(id, execution_id(parent, &[b, a]));
    assert_ne!(id, execution_id(parent, &[a, parent]));
    assert_ne!(execution_id(parent, &[]), execution_id(a, &[]));
}

/// A goal with a `choose` block, for the contract-key tests of conditional calls.
const GATED: &str = "language: velme/0.3

goal Big(t: Number) -> Number:
    plan: \"Double t.\"

goal Small(t: Number) -> Number:
    plan: \"Add one to t.\"

goal Pick(n: Number) -> Number:
    call:
        choose:
            when n > 10:
                g = Big(n)
            when n > 5:
                g = Small(n)
            otherwise:
                g = Small(n)
    plan: \"Return g.\"
";

/// A gate block enters `contract_key` as its form, its conditions as expressions and its arms in order: an edit to any
/// of them changes the key, and re-spacing a condition doesn't (`runtime/32` R-ART-23, `compiler/21` R-IR-29).
#[test]
fn a_gate_block_enters_the_contract_key_normalized() {
    let base = key(&program(GATED), "Pick");
    let with = |from: &str, to: &str| {
        assert!(GATED.contains(from), "{from}");
        key(&program(&GATED.replacen(from, to, 1)), "Pick")
    };
    assert_eq!(with("when n > 10:", "when   n>10 :"), base);
    assert_eq!(with("when n > 10:", "when (n > 10):"), base);
    assert_ne!(with("when n > 10:", "when n > 11:"), base);
    // `choose` with one `when` arm runs what `when` does, but the form is part of the contract.
    let one = |form: &str, pad: &str| {
        let arms = format!("{pad}when n > 10:\n{pad}    g = Big(n)\n{pad}otherwise:\n{pad}    g = Small(n)\n");
        let block = if form == "when" {
            arms
        } else {
            format!("        choose:\n{arms}")
        };
        let start = GATED.find("        choose:").expect("the block");
        let end = GATED.find("    plan: \"Return g.\"").expect("the plan");
        key(
            &program(&format!("{}{block}{}", &GATED[..start], &GATED[end..])),
            "Pick",
        )
    };
    assert_ne!(one("when", "        "), one("choose", "            "));
    assert_ne!(with("g = Big(n)", "g = Small(n)"), base);
    assert_ne!(
        with(
            "            otherwise:\n                g = Small(n)\n",
            "            when n > 0:\n                g = Small(n)\n"
        ),
        base
    );
    let swapped = GATED
        .replacen(
            "when n > 10:\n                g = Big(n)",
            "when n > 5:\n                g = Big(n)",
            1,
        )
        .replacen(
            "when n > 5:\n                g = Small(n)",
            "when n > 10:\n                g = Small(n)",
            1,
        );
    assert_ne!(key(&program(&swapped), "Pick"), base);
}

#[test]
fn ac_goal_19_sorted_effects_are_in_signatures_and_keys() {
    let a = program("goal G() -> Text:\n    effects write, fetch\n    plan: \"p\"\n");
    let b = program("goal G() -> Text:\n    effects fetch, write\n    plan: \"p\"\n");
    assert_eq!(sig(&a, "G"), sig(&b, "G"));
    assert_eq!(key(&a, "G"), key(&b, "G"));
    let doc = velme_ir::signature_document(&a, goal_id(&a, "G")).expect("document");
    assert_eq!(doc["effects"], json!(["fetch", "write"]));
    let pure = program("goal G() -> Text:\n    plan: \"p\"\n");
    assert!(
        velme_ir::signature_document(&pure, goal_id(&pure, "G"))
            .expect("document")
            .get("effects")
            .is_none()
    );
}

#[test]
fn ac_goal_22_child_effect_changes_both_contracts() {
    let source = "goal Child() -> Text:\n    plan: \"p\"\ngoal Parent() -> Text:\n    effects clock\n    call:\n        result = Child()\n";
    let a = program(source);
    let b = program(&source.replacen("    plan:", "    effects clock\n    plan:", 1));
    assert_ne!(key(&a, "Child"), key(&b, "Child"));
    assert_ne!(key(&a, "Parent"), key(&b, "Parent"));
}

#[test]
fn ac_art_18_effects_change_child_and_parent_keys_and_have_a_canonical_position() {
    let source = "type Age = Number where value >= 18\ngoal Child(x: Age) -> Age:\n    plan: \"p\"\ngoal Parent(x: Age) -> Age:\n    effects fetch\n    call:\n        result = Child(x)\n";
    let pure = program(source);
    let effectful = program(&source.replacen("    plan:", "    effects fetch\n    plan:", 1));
    assert_ne!(sig(&pure, "Child"), sig(&effectful, "Child"));
    assert_ne!(key(&pure, "Child"), key(&effectful, "Child"));
    assert_ne!(key(&pure, "Parent"), key(&effectful, "Parent"));
    let doc = velme_ir::signature_document(&effectful, goal_id(&effectful, "Child")).expect("document");
    assert_eq!(
        to_canonical_string(&doc).expect("canonical"),
        r#"{"domains":[{"base":{"t":"Number"},"name":"Age","where":{"kind":"binary","lhs":{"kind":"value"},"op":">=","rhs":{"kind":"number","value":"18"}}}],"effects":["fetch"],"goal":"Child","inputs":[["x",{"name":"Age","t":"Domain"}]],"output":{"name":"Age","t":"Domain"},"types":{}}"#
    );
    assert!(
        velme_ir::signature_document(&pure, goal_id(&pure, "Child"))
            .expect("document")
            .get("effects")
            .is_none()
    );
}

/// The browser's Check describes every goal's types (`tooling/42` R-WEB-16) on a Worker's stack, and a source can chain
/// thousands of records.
#[test]
fn a_long_record_chain_needs_no_deep_stack() {
    const RECORDS: usize = 1_500;
    let mut source = String::from("language: velme/0.3\n");
    for i in 0..RECORDS {
        source += &format!("type R{i}:\n    next: List<R{}>\n", i + 1);
    }
    source += &format!("type R{RECORDS}:\n    n: Number\ngoal G(r: R0) -> Number:\n    plan: \"x\"\n");
    let program = program(&source);
    let types = std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(move || {
            let documents = velme_ir::signature_documents(&program, &[GoalId(0)], |_| None).expect("documents");
            documents["types"].as_object().expect("types").len()
        })
        .expect("a thread")
        .join()
        .expect("the walk finishes");
    assert_eq!(types, RECORDS + 1);
}

// ---- extends_contract ----

/// `Double` with `checks` and `examples` as its list items, in order.
fn cases(plan: &str, checks: &[String], examples: &[String]) -> Program {
    let list = |name: &str, items: &[String]| match items {
        [] => String::new(),
        items => format!("    {name}:\n        - {}\n", items.join("\n        - ")),
    };
    program(&format!(
        "language: velme/0.4\n\ngoal Double(n: Number) -> Number:\n    plan: {plan}\n{}{}",
        list("check", checks),
        list("examples", examples)
    ))
}

fn numbered(kind: &str, range: std::ops::Range<i64>) -> Vec<String> {
    range
        .map(|i| match kind {
            "check" => format!("result != {}", 1000 + i),
            _ => format!("Double({i}) == {}", i * 2),
        })
        .collect()
}

/// R-ART-31, D-386: only a contract without some last examples and checks is one the goal extends, at most eight of them
/// together. A plan that spells the empty lists the document is split at changes nothing.
#[test]
fn a_contract_extends_only_the_ones_without_its_last_cases() {
    let plan = r#""Double it. \"checks\":[],\"examples\":[]""#;
    let now = cases(plan, &numbered("check", 0..12), &numbered("example", 0..12));
    let extends = |older: &Program| {
        extends_contract(&now, goal_id(&now, "Double"), key(older, "Double")).expect("a goal of the program")
    };
    for checks in 0..=12 {
        for examples in 0..=12 {
            let older = cases(plan, &numbered("check", 0..checks), &numbered("example", 0..examples));
            let added = 24 - checks - examples;
            assert_eq!(extends(&older), (1..=8).contains(&added), "{checks} {examples}");
        }
    }
    let (checks, examples) = (numbered("check", 0..12), numbered("example", 0..12));
    for (what, older) in [
        ("first example", cases(plan, &checks, &examples[1..])),
        ("first check", cases(plan, &checks[1..], &examples)),
        ("plan", cases("\"Twice it.\"", &checks, &examples[..11])),
    ] {
        assert!(!extends(&older), "{what}");
    }
    // The lists may start empty, and may have been empty altogether.
    let one = cases(plan, &checks[..1], &examples[..1]);
    let none = cases(plan, &[], &[]);
    assert!(extends_contract(&one, goal_id(&one, "Double"), key(&none, "Double")).expect("a goal"));
}

/// AC-ART-31: changing a reachable JSON key (including on a record domain) changes `signature` and `contract_key`,
/// switching equivalent quote delimiters leaves them unchanged, and explicit vs implicit record-domain fields have
/// distinct pinned normalization documents.
#[test]
fn ac_art_31_json_keys_and_quote_delimiters_in_contracts() {
    let double_quoted = r#"language: velme/0.6

type Offer where value.price >= 0:
    price as "unit_price": Number
    empty as "": Text
    same as "same": Text
    note: Text

type Wrapper:
    offer: Offer
    tag as "x-tag": Text

goal Score(w: Wrapper) -> Number:
    plan: "Read price."
    examples:
        - Score(Wrapper(offer: Offer(price: 1, empty: "", same: "s", note: "ok"), tag: "a")) == 1
"#;
    let single_quoted = r#"language: velme/0.6

type Offer where value.price >= 0:
    price as 'unit_price': Number
    empty as '': Text
    same as 'same': Text
    note: Text

type Wrapper:
    offer: Offer
    tag as 'x-tag': Text

goal Score(w: Wrapper) -> Number:
    plan: 'Read price.'
    examples:
        - Score(Wrapper(offer: Offer(price: 1, empty: '', same: 's', note: 'ok'), tag: 'a')) == 1
"#;
    let p_double = program(double_quoted);
    let p_single = program(single_quoted);
    assert_eq!(sig(&p_double, "Score"), sig(&p_single, "Score"));
    assert_eq!(key(&p_double, "Score"), key(&p_single, "Score"));

    // Changing a reachable JSON key on the plain record or on the record domain changes both signature & contract_key.
    let rekey_record = program(&double_quoted.replace("\"x-tag\"", "\"y-tag\""));
    assert_ne!(sig(&p_double, "Score"), sig(&rekey_record, "Score"));
    assert_ne!(key(&p_double, "Score"), key(&rekey_record, "Score"));

    let rekey_domain = program(&double_quoted.replace("\"unit_price\"", "\"gross_price\""));
    assert_ne!(sig(&p_double, "Score"), sig(&rekey_domain, "Score"));
    assert_ne!(key(&p_double, "Score"), key(&rekey_domain, "Score"));

    // Pin separate normalization documents: explicit keyed record-domain fields (including `""` and `same as "same"`)
    // vs implicit pairs.
    let explicit_doc = velme_ir::signature_document(&p_double, goal_id(&p_double, "Score")).expect("explicit sig doc");
    assert_eq!(
        explicit_doc["domains"][0]["fields"],
        serde_json::json!([
            ["price", {"t": "Number"}, "unit_price"],
            ["empty", {"t": "Text"}, ""],
            ["same", {"t": "Text"}, "same"],
            ["note", {"t": "Text"}]
        ])
    );
    assert_eq!(
        explicit_doc["types"]["Wrapper"]["fields"],
        serde_json::json!([
            ["offer", {"t": "Domain", "name": "Offer"}],
            ["tag", {"t": "Text"}, "x-tag"]
        ])
    );
    let implicit_src = double_quoted
        .replace(r#" as "unit_price""#, "")
        .replace(r#" as """#, "")
        .replace(r#" as "same""#, "");
    let p_implicit = program(&implicit_src);
    let implicit_doc =
        velme_ir::signature_document(&p_implicit, goal_id(&p_implicit, "Score")).expect("implicit sig doc");
    assert_eq!(
        implicit_doc["domains"][0]["fields"],
        serde_json::json!([
            ["price", {"t": "Number"}],
            ["empty", {"t": "Text"}],
            ["same", {"t": "Text"}],
            ["note", {"t": "Text"}]
        ])
    );
    assert_ne!(key(&p_double, "Score"), key(&p_implicit, "Score"));
}

/// P16c arch F1: a JSON key or field type that only a `check`, a condition or a decode target names changes what the
/// goal does, so under `velme/0.6` it enters `contract_key` and not the signature (R-ART-23, D-410).
#[test]
fn ac_art_31_p16c_arch_f1_types_checks_name_enter_the_contract() {
    let source = "language: velme/0.6\n\
                  type Out:\n    n as \"k\": Number\n\
                  type Arm:\n    n as \"k\": Number\n\
                  type Inner:\n    v as \"k\": Number\n\
                  type Outer:\n    inner: Inner\n\
                  goal A(x: Number) -> Number:\n    plan: \"a\"\n\
                  goal Half(x: Number) -> Text:\n    plan: \"p\"\n    check:\n        - encode_json(Out(n: x)) == result\n\
                  goal Pick(x: Number) -> Number:\n    call:\n        when encode_json(Arm(n: x)) == \"{}\":\n            r = A(x)\n        otherwise:\n            r = A(x)\n    plan: \"p\"\n\
                  goal Read(t: Text) -> Text:\n    plan: \"p\"\n    check:\n        - decode_json(t, Outer) == nothing\n";
    let before = program(source);
    let edits = [
        ("Half", "type Out:\n    n as \"k\"", "type Out:\n    n as \"m\""),
        ("Pick", "type Arm:\n    n as \"k\"", "type Arm:\n    n as \"m\""),
        ("Read", "v as \"k\"", "v as \"m\""),
    ];
    for (goal, from, to) in edits {
        assert_eq!(source.matches(from).count(), 1, "{from}");
        let after = program(&source.replace(from, to));
        assert_ne!(key(&before, goal), key(&after, goal), "{goal}");
        assert_eq!(sig(&before, goal), sig(&after, goal), "{goal}");
        for other in ["A", "Half", "Pick", "Read"].into_iter().filter(|g| *g != goal) {
            assert_eq!(key(&before, other), key(&after, other), "{goal} moved {other}");
        }
    }
    // Review 3: the constructor is reachable only in a choose condition.
    let choose = source
        .replace("when encode_json", "choose:\n            when encode_json")
        .replace(
            "\n            r = A(x)\n        otherwise:\n            r = A(x)",
            "\n                r = A(x)",
        );
    let before = program(&choose);
    let after = program(&choose.replace(edits[1].1, edits[1].2));
    assert_ne!(key(&before, "Pick"), key(&after, "Pick"));
    assert_eq!(sig(&before, "Pick"), sig(&after, "Pick"));
    // Older languages' contracts hold no declarations: a type only a check names moves no key, as before.
    let older = "type Out:\n    n: Number\ngoal Half(t: Text) -> Text:\n    plan: \"p\"\n    check:\n        - decode_json(t, Out) == nothing\n";
    let retyped = older.replace("n: Number", "n: Text");
    for header in ["", "language: velme/0.5\n"] {
        assert_eq!(
            key(&program(&format!("{header}{older}")), "Half"),
            key(&program(&format!("{header}{retyped}")), "Half"),
        );
    }
}

/// R-ART-31 with D-410: a check added at the end that names a new type still reads as an addition.
#[test]
fn ac_art_31_p16c_an_added_check_naming_a_type_extends_the_contract() {
    let source = "language: velme/0.6\ntype Out:\n    n as \"k\": Number\ntype More:\n    m: Number\n\
                  goal G(x: Number) -> Text:\n    plan: \"p\"\n    check:\n        - encode_json(Out(n: x)) == result\n";
    let older = key(&program(source), "G");
    let added = program(&format!("{source}        - encode_json(More(m: x)) != result\n"));
    let goal = goal_id(&added, "G");
    assert_ne!(key(&added, "G"), older);
    assert!(extends_contract(&added, goal, older).expect("compares"));
    let rekeyed = program(&format!("{source}        - encode_json(More(m: x)) != result\n").replace("\"k\"", "\"z\""));
    assert!(!extends_contract(&rekeyed, goal, older).expect("compares"));
}
