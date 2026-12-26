//! D-388. Check the lowered node, not just its spelling in a hand-written artifact.

use super::{BranchKind, BranchObserver, Node, walk_body};
use serde_json::json;
use velme_ir::{Origin, Request, decode_str, mutate, validate_detailed};
use velme_synth::{build_request, notation};
use velme_test_support::differential::{Wasm, differential};
use velme_test_support::{goal_id, program};

#[test]
fn ac_synth_137_unreachable_defaults_add_no_mutants_sites_or_questions() {
    let wasm = std::sync::Arc::new(Wasm::new(None));
    for (ty, binding, read) in [
        ("Number", "", "x + 1"),
        ("Text", "", "len(x)"),
        ("Boolean", "", "1 if x else 2"),
        ("Date", "", "x.year"),
        ("Order", "", "x.score"),
        ("Score", "", "x + 1"),
        ("List<Number>", "", "len(x)"),
        ("Number", "x = {1: {2: 3}}.get(n)\n", "len(x)"),
        (
            "Number",
            "x = next((p for p in {1: 3}.items() if p.key == n), None)\n",
            "x.value",
        ),
    ] {
        let src = format!(
            "language: velme/0.4\n\ntype Score = Number where value > 0\ntype Order:\n    score: Score\n\ngoal Read(n: Number, x: {ty}?) -> Number:\n    plan: \"Read the value.\"\n"
        );
        let program = program(&src);
        let goal = goal_id(&program, "Read");
        let request = build_request(&program, goal, &src).expect("request");
        let ir = Request {
            program: &program,
            goal,
            calls: &[],
            origin: Origin::Candidate,
        };
        let lower = |text: &str| {
            let body = notation::lower(text, &request, &ir).expect(text).body;
            validate_detailed(&request.assemble(&json!(body)).expect("assemble"), &ir).expect(text)
        };
        let text = format!("{binding}return 0 if x is None else {read}");
        let locked = lower(&text);
        let mut defaults = 0;
        walk_body(&locked.goal().body, |node, _| {
            if let Node::Narrow { default, .. } = node {
                assert!(default.is_unreachable_default());
                defaults += 1;
            }
            Ok::<_, ()>(())
        })
        .expect("walk");
        assert_eq!(defaults, 1, "{text}");
        let mutations = mutate::enumerate(locked.goal(), &ir).expect("mutants");
        assert!(mutations.entries.iter().all(|m| !m.path.contains("/default")), "{text}");
        let observer = BranchObserver::new(&locked, || Ok(())).expect("observer");
        let sites = observer.report().sites;
        assert!(!sites.is_empty() && sites.iter().all(|s| s.kind != BranchKind::UnwrapOr));
        if ty == "Number" && binding.is_empty() {
            let ordinary = lower("return unwrap_or(x, 0)");
            let observer = BranchObserver::new(&ordinary, || Ok(())).expect("observer");
            assert_eq!(observer.sites(), 1);
            assert_eq!(observer.report().sites[0].kind, BranchKind::UnwrapOr);
        }
        for n in 0..8 {
            let value = match ty {
                _ if n == 0 => json!(null),
                "Text" => json!("a".repeat(n)),
                "Boolean" => json!(n % 2 == 0),
                "Date" => json!(format!("2024-01-0{n}")),
                "Order" => json!({"score":n}),
                "List<Number>" => json!(vec![0; n]),
                _ => json!(n),
            };
            let inputs: Vec<_> = [json!(n), value]
                .iter()
                .zip(&program.goals[goal.0].params)
                .map(|(v, p)| decode_str(&v.to_string(), &p.ty, &program).expect("input"))
                .collect();
            let (result, _) = differential(&wasm, &program, goal, &locked, &inputs).expect("agree");
            result.expect("at([], length([])) would fail if read");
        }
    }
}
