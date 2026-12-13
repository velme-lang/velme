pub use velme_runtime_core::trace::*;

#[cfg(all(test, feature = "fetch"))]
mod tests {
    use crate::sched::GoalRun;
    use serde_json::json;
    use velme_builtins::Value;
    use velme_sema::hir::GoalKind;

    #[cfg(feature = "fetch")]
    #[test]
    fn p6s_gate_a2_large_masked_text_obeys_trace_budgets_and_human_cutoff() {
        use std::collections::BTreeMap;
        use velme_builtins::limits::MAX_OUTPUT_BYTES;

        let name = "b".repeat(63);
        let credentials = crate::FetchCredentials::new(BTreeMap::new(), BTreeMap::from([(name.clone(), "x".into())]));
        let raw_len = usize::try_from(MAX_OUTPUT_BYTES - 2).expect("value limit fits usize");
        let mut run = GoalRun::unstarted("Main", GoalKind::Leaf);
        run.inputs = vec![
            ("payload".into(), Value::text(&"x".repeat(raw_len))),
            ("cutoff".into(), Value::text(&format!("{}%78", "a".repeat(79)))),
            ("after".into(), Value::text("ok")),
        ];
        let trace = run.trace("test.velme").redacting(Some(&credentials));

        let bytes = serde_json::to_vec(&trace).expect("trace JSON");
        let size = bytes.len() as u64;
        assert!(size < 1024, "rendered {size} bytes");
        let json: serde_json::Value = serde_json::from_slice(&bytes).expect("valid trace JSON");
        let slots = &json["goal"]["inputs"];
        assert_eq!(slots[0], json!({"name":"payload","truncated":true}));
        assert_eq!(slots[1]["value"], format!("{}«{name}»", "a".repeat(79)));
        assert_eq!(slots[2]["value"], "ok");
        let limited = trace.goal_json_with_limit(100);
        assert_eq!(limited["inputs"][1], json!({"name":"cutoff","truncated":true}));
        assert_eq!(limited["inputs"][2], json!({"name":"after","truncated":true}));

        let human = trace.to_text();
        let elided = raw_len * (name.len() + 2) - 80;
        assert!(human.contains(&format!(
            "input payload = \"«{name}»«{}\"…(+{elided} characters)",
            "b".repeat(14)
        )));
        assert!(human.contains(&format!("input cutoff = \"{}«\"…(+64 characters)", "a".repeat(79))));
        assert!(!human.contains('%') && human.len() < 1024, "{human}");
    }
}
