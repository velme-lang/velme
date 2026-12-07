//! Date values in checked IR, including JSON, stable sorting and ordered maps.

use serde_json::{Value as Json, json};
use velme_builtins::execution::Limits;
use velme_builtins::{Date, Value};
use velme_diagnostics::Code;
use velme_test_support::ir_json::{builtin, decode, input, local};
use velme_test_support::{program, valid_ir};

fn document(inputs: Json, output: Json, types: Json, body: Json) -> String {
    json!({
        "goal":"Probe", "ir_version":"0.4", "builtins_version":"0.4", "domains":{},
        "effects":[], "inputs":inputs, "output":output, "types":types, "body":body
    })
    .to_string()
}

#[allow(clippy::expect_used)]
fn date(value: &str) -> Value {
    Value::Date(Date::parse(value).expect("a Date"))
}

fn date_literal(value: &str) -> Json {
    json!({"kind":"literal","type":{"t":"Date"},"value":value})
}

// AC-TYP-36 and AC-BLT-53: the streaming decoder applies the same Date rules as goal I/O.
#[test]
fn ac_typ_36_date_record_json_round_trip_and_invalid_dates() {
    let p = program(
        "language: velme/0.4\ntype Invoice:\n    due: Date\n\ngoal Probe(raw: Text, original: Invoice) -> Invoice?:\n    plan: \"Read the invoice.\"\n",
    );
    let invoice = json!({"t":"Record","name":"Invoice"});
    let text = json!({"t":"Text"});
    let types = json!({"Invoice":{"fields":[["due",{"t":"Date"}]]}});
    let inputs = json!([["raw", text], ["original", invoice]]);
    let output = json!({"t":"Optional","of":invoice});
    let ir_for = |value| {
        valid_ir(
            &p,
            &document(
                inputs.clone(),
                output.clone(),
                types.clone(),
                decode(value, invoice.clone()),
            ),
        )
    };
    let decode_raw = ir_for(input("raw"));
    let roundtrip = ir_for(builtin("encode_json", &[input("original")]));
    for iso in ["2026-02-28", "2024-02-29", "0001-01-01", "9999-12-31"] {
        let raw = json!({"due":iso}).to_string();
        let original = Value::record("Invoice", vec![("due".to_owned(), date(iso))]);
        for ir in [&decode_raw, &roundtrip] {
            let got = velme_interp::run(
                ir,
                vec![Value::text(raw.as_str()), original.clone()],
                vec![],
                Limits::SYSTEM,
            )
            .expect("decodes");
            assert_eq!(got.value, original, "{iso}");
        }
    }
    for bad in [
        json!("2026-2-3"),
        json!("2026-02-30"),
        json!("2025-02-29"),
        json!("2026-02-03T00:00:00Z"),
        json!("0000-12-31"),
        json!("10000-01-01"),
        json!(" 2026-02-03"),
        json!(20260203),
    ] {
        let raw = json!({"due":bad}).to_string();
        let original = Value::record("Invoice", vec![("due".to_owned(), date("2026-03-20"))]);
        let got = velme_interp::run(
            &decode_raw,
            vec![Value::text(raw.as_str()), original],
            vec![],
            Limits::SYSTEM,
        )
        .expect("mismatch is nothing");
        assert_eq!(got.value, Value::Nothing, "{raw}");
    }
}

#[test]
fn ac_blt_53_date_extrema_and_stable_sort() {
    let p = program(
        "language: velme/0.4\ntype Entry_:\n    label: Text\n    date: Date\n\ngoal Probe(xs: List<Entry_>) -> List<Entry_>:\n    plan: \"Sort by date.\"\n",
    );
    let entry = json!({"t":"Record","name":"Entry_"});
    let list = json!({"t":"List","of":entry});
    let types = json!({"Entry_":{"fields":[["label",{"t":"Text"}],["date",{"t":"Date"}]]}});
    let make = |label, iso| {
        Value::record(
            "Entry_",
            vec![("label".to_owned(), Value::text(label)), ("date".to_owned(), date(iso))],
        )
    };
    let a = make("a", "2026-03-20");
    let b = make("b", "2026-01-01");
    let c = make("c", "2026-03-20");
    for (descending, expected) in [
        (false, vec![b.clone(), a.clone(), c.clone()]),
        (true, vec![a.clone(), c.clone(), b.clone()]),
    ] {
        let body = json!({"kind":"sort_by","list":input("xs"),"descending":descending,
            "key":{"param":"item","body":{"kind":"field","of":local("item"),"field":"date"}}});
        let ir = valid_ir(&p, &document(json!([["xs", list]]), list.clone(), types.clone(), body));
        let output = velme_interp::run(
            &ir,
            vec![Value::list(vec![a.clone(), b.clone(), c.clone()])],
            vec![],
            Limits::SYSTEM,
        )
        .expect("sorts");
        assert_eq!(output.value, Value::list(expected));
    }

    let p = program("language: velme/0.4\ngoal Probe() -> Date?:\n    plan: \"Pick a date.\"\n");
    let days =
        json!({"kind":"list","of":{"t":"Date"},"items":[date_literal("2026-03-20"), date_literal("2026-01-01")]});
    for (name, expected) in [("minimum", "2026-01-01"), ("maximum", "2026-03-20")] {
        let ir = valid_ir(
            &p,
            &document(
                json!([]),
                json!({"t":"Optional","of":{"t":"Date"}}),
                json!({}),
                builtin(name, std::slice::from_ref(&days)),
            ),
        );
        let output = velme_interp::run(&ir, vec![], vec![], Limits::SYSTEM).expect("picks a date");
        assert_eq!(output.value, date(expected));
    }
}

// AC-TYP-38: a local with no element evidence keeps the Number overload.
#[test]
fn finding_2_date_extrema_use_numbers_for_an_empty_list_bound_to_a_local() {
    use velme_ir::{Origin, Request, validate_detailed};
    use velme_test_support::goal_id;

    let p = program("language: velme/0.4\ngoal Probe() -> Number?:\n    plan: \"Pick a number.\"\n");
    let request = Request {
        program: &p,
        goal: goal_id(&p, "Probe"),
        calls: &[],
        origin: Origin::Complete,
    };
    let artifact = |name, items| {
        let list = json!({"kind":"list","of":{"t":"Nothing"},"items":items});
        let body = json!({
            "kind":"let", "bind":[["xs", list], ["alias", local("xs")]],
            "body":builtin(name, &[local("alias")])
        });
        document(json!([]), json!({"t":"Optional","of":{"t":"Number"}}), json!({}), body)
    };
    for name in ["minimum", "maximum"] {
        let ir = valid_ir(&p, &artifact(name, json!([])));
        let output = velme_interp::run(&ir, vec![], vec![], Limits::SYSTEM).expect("empty extrema");
        assert_eq!(output.value, Value::Nothing);

        let items = json!([{"kind":"literal","type":{"t":"Nothing"},"value":null}]);
        let findings = validate_detailed(&artifact(name, items), &request).expect_err("the list has an item");
        assert!(findings.iter().any(|f| f.rule == "types-26"));
    }
}

#[test]
fn date_map_keys_keep_the_first_insertion_order() {
    let p = program(
        "language: velme/0.4\ngoal Probe(ds: List<Date>) -> List<Date>:\n    plan: \"Get the distinct dates.\"\n",
    );
    let list = json!({"t":"List","of":{"t":"Date"}});
    let groups = json!({"kind":"group_by","list":input("ds"),"fn":{"param":"d","body":local("d")}});
    let ir = valid_ir(
        &p,
        &document(
            json!([["ds", list]]),
            list.clone(),
            json!({}),
            builtin("keys", &[groups]),
        ),
    );
    let a = date("2026-03-20");
    let b = date("2024-02-29");
    let got = velme_interp::run(
        &ir,
        vec![Value::list(vec![a.clone(), b.clone(), a.clone()])],
        vec![],
        Limits::SYSTEM,
    )
    .expect("groups");
    assert_eq!(got.value, Value::list(vec![a, b]));
}

#[test]
fn ac_run_55_format_date_fuel_is_charged_before_output_memory() {
    let p = program("language: velme/0.4\ngoal Probe() -> Text:\n    plan: \"Format a date.\"\n");
    let pattern = json!({"kind":"literal","type":{"t":"Text"},"value":"%Y-%m-%d"});
    let ir = valid_ir(
        &p,
        &document(
            json!([]),
            json!({"t":"Text"}),
            json!({}),
            builtin("format_date", &[date_literal("2026-03-20"), pattern]),
        ),
    );
    let out = velme_interp::run(&ir, vec![], vec![], Limits::SYSTEM).expect("formats");
    assert_eq!(out.value, Value::text("2026-03-20"));
    let short = Limits {
        fuel: out.fuel - 1,
        memory: out.memory - 1,
    };
    let error = velme_interp::run(&ir, vec![], vec![], short).expect_err("fuel first");
    assert_eq!(error.code().as_str(), "VL0601");
    let limits = Limits {
        fuel: out.fuel,
        ..short
    };
    let error = velme_interp::run(&ir, vec![], vec![], limits).expect_err("then memory");
    assert_eq!(error.code(), Code::MemoryLimitExceeded);
}
