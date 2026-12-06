//! Offline map measurement, through the library seam so fuel is available.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::sync::Arc;
use velme_builtins::execution::Limits;
use velme_diagnostics::Code;
use velme_ir::decode_str;
use velme_test_support::differential::{Wasm, compare};
use velme_test_support::{goal_id, program, read, repo, valid_ir};

/// Default-budget interpreter/WASM fuel: bom_rollup chain 9,274,579; wide 217,790;
/// bom_rollup_map chain 506,105; wide 10,397. All four complete without VL0601.
#[test]
fn ac_qa_08_bom_map_records_default_budget_chain_and_wide_fuel() {
    // Match the CLI stack for deep interpreter recursion, as the recursion corpus does.
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(measure)
        .expect("measurement thread")
        .join()
        .expect("measurement passed");
}

fn measure() {
    let wasm = Arc::new(Wasm::new(None));
    println!("probe | tree | fuel or VL0601");
    for name in ["bom_rollup", "bom_rollup_map"] {
        let text = read(&repo(&format!("examples/probe/{name}/{name}.velme")));
        let program = program(&text);
        let id = goal_id(&program, "RollUpParts");
        let ir = valid_ir(
            &program,
            &read(&repo(&format!("tests/fixtures/run/probe_{name}.ir/RollUpParts.json"))),
        );
        for shape in ["chain", "wide"] {
            let parts: Vec<_> = (0..100)
                .map(|i| {
                    let parent = if i == 0 {
                        String::new()
                    } else if shape == "chain" {
                        format!("P{}", i - 1)
                    } else {
                        "P0".into()
                    };
                    serde_json::json!({"id":format!("P{i}"),"parent":parent,"name":"n","unit_cost":1,"quantity":1})
                })
                .collect();
            let value = decode_str(
                &serde_json::to_string(&parts).expect("parts JSON"),
                &program.goals[id.0].params[0].ty,
                &program,
            )
            .expect("parts");
            let (result, spent) = compare(&wasm, &program, id, &ir, &[value], Limits::SYSTEM).expect("backend parity");
            match result {
                Ok(_) => {
                    let expected = match (name, shape) {
                        ("bom_rollup", "chain") => 9_274_579,
                        ("bom_rollup", "wide") => 217_790,
                        ("bom_rollup_map", "chain") => 506_105,
                        ("bom_rollup_map", "wide") => 10_397,
                        _ => panic!("unexpected measurement cell"),
                    };
                    assert_eq!(spent.fuel, expected, "{name}/{shape}");
                    println!("{name} | {shape} | {}", spent.fuel);
                }
                Err(d) => {
                    assert_eq!(d.code, Code::BudgetExceeded, "{d:?}");
                    panic!("{name}/{shape}: unexpected VL0601");
                }
            }
        }
    }
}

#[test]
fn map_rollup_preserves_self_parent_exclusion_and_cycle_depth_cap() {
    std::thread::Builder::new()
        .stack_size(64 * 1024 * 1024)
        .spawn(|| {
            let wasm = Arc::new(Wasm::new(None));
            let text = read(&repo("examples/probe/bom_rollup_map/bom_rollup_map.velme"));
            let program = program(&text);
            let id = goal_id(&program, "RollUpParts");
            let ir = valid_ir(
                &program,
                &read(&repo("tests/fixtures/run/probe_bom_rollup_map.ir/RollUpParts.json")),
            );
            for (parts, expected) in [
                (
                    r#"[{"id":"A","parent":"A","name":"Self","unit_cost":2,"quantity":3}]"#,
                    r#"[{"id":"A","name":"Self","cost":2,"count":1}]"#,
                ),
                (
                    r#"[{"id":"A","parent":"B","name":"A","unit_cost":1,"quantity":1},{"id":"B","parent":"A","name":"B","unit_cost":1,"quantity":1}]"#,
                    r#"[{"id":"A","name":"A","cost":100,"count":1},{"id":"B","name":"B","cost":100,"count":1}]"#,
                ),
            ] {
                let input = decode_str(parts, &program.goals[id.0].params[0].ty, &program).expect("parts");
                let expected = decode_str(expected, &program.goals[id.0].output, &program).expect("assemblies");
                let (result, _) = compare(&wasm, &program, id, &ir, &[input], Limits::SYSTEM).expect("backend parity");
                assert_eq!(result.expect("rollup"), expected);
            }
        })
        .expect("regression thread")
        .join()
        .expect("regressions passed");
}
