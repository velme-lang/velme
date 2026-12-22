//! Native side of the Stage 1 state gate (RFC 0008 §7, D-305). The release generates the state table here, and the
//! native state adapter answers the seeded event sequence the browser state Worker must reproduce byte for byte.

use super::*;
use serde_json::{Value, json};
use velme_web::state::{STEP_FUEL, StateAdapter, generate};

const PIN: &str = "tests/browser/state.json";
const EVENTS: usize = 1000;
/// Selected rows in the shell dossier: every accepted boundary selector, then seeded ones.
const ROWS: usize = 64;
const CLI_EVERY: usize = 20;

fn build_id() -> String {
    std::env::var("VELME_BROWSER_RELEASE").unwrap_or_else(|_| velme_web::RELEASE.to_owned())
}

fn read(path: &str) -> Option<Vec<u8>> {
    fs::read(repo(path)).ok()
}

fn table(release: &str) -> Vec<u8> {
    let pin = fs::read(repo(PIN)).expect("state pin");
    generate(release, &pin, &read).unwrap_or_else(|error| panic!("state table: {error}"))
}

/// Rebuild a record's changed source, with `change` applied to the IR of `goal`, under a current lock and pin.
fn relock(record: &mut velme_web::state::Demo, goal: &str, change: impl FnOnce(&mut Value)) {
    let dir = tempfile::tempdir().expect("relocked fixture");
    let lock = dir.path().join("velme.lock");
    fs::write(&lock, &record.lock).expect("initial lock");
    let artifact = record
        .artifacts
        .iter_mut()
        .find(|a| serde_json::from_str::<Value>(&a.text).expect("artifact")["ir"]["goal"] == goal)
        .expect("the goal's artifact");
    let mut ir: Value = serde_json::from_str::<Value>(&artifact.text).expect("artifact")["ir"].take();
    change(&mut ir);
    artifact.id = install(dir.path(), &record.file, &program(&record.source), &ir.to_string());
    artifact.text = fs::read_to_string(Store::new(dir.path()).path(artifact.id)).expect("relocked artifact");
    record.lock = fs::read_to_string(lock).expect("current lock");
    record.artifacts.sort_by_key(|a| a.id);
    record.pin.source = Fingerprint::of_bytes(record.source.as_bytes());
    record.pin.lock = Fingerprint::of_bytes(record.lock.as_bytes());
    record.pin.artifacts = record.artifacts.iter().map(|a| a.id).collect();
}

// AC-WEB-06 regression: a stale lock also returns not_pinned. Rebuild the changed goal
// and prove that shared admission rejects its effect before probing the Worker.
fn effectful_shell(shell: &[u8]) -> Vec<u8> {
    use velme_runtime_core::embed;
    use velme_web::state::Table;

    let mut table: Table = serde_json::from_slice(shell).expect("shell table");
    let record = &mut table.demos[0];
    record.source = record
        .source
        .replacen(" -> Step:\n", " -> Step:\n    effects read\n", 1);
    relock(record, "SetTheme", |ir| ir["effects"] = json!(["read"]));

    let artifacts = record
        .artifacts
        .iter()
        .map(|a| (a.id, a.text.as_bytes()))
        .collect::<Vec<_>>();
    let snapshot = embed::Snapshot {
        path: &record.file,
        source: record.source.as_bytes(),
        config: None,
        lock: record.lock.as_bytes(),
        artifacts: &artifacts,
    };
    let roots = record.events.iter().map(|e| e.goal.as_str()).collect::<Vec<_>>();
    let failure = embed::load(snapshot, &roots, &[], &[]).err().expect("effect refused");
    assert_eq!(failure.diagnostics.len(), 1);
    assert_eq!(failure.diagnostics[0].code, Code::EffectNotAllowed);
    serde_json::to_vec(&table).expect("effect table")
}

/// The release writes the generated table where `VELME_STATE_TABLE` says; without it this only checks it generates.
#[test]
fn state_table() {
    let bytes = table(&build_id());
    let pin = fs::read(repo("tests/browser/shell.json")).expect("shell pin");
    let shell = velme_web::state::generate_shell(&build_id(), &pin, &read).expect("shell table");
    assert!(StateAdapter::new(&build_id(), &shell).is_err());
    let effect = effectful_shell(&shell);
    if let Some(path) = std::env::var_os("VELME_SHELL_EFFECT") {
        fs::write(path, effect).expect("write effect table");
    }
    if let Some(path) = std::env::var_os("VELME_SHELL_TABLE") {
        fs::write(path, shell).expect("write shell table");
    }
    if let Some(path) = std::env::var_os("VELME_STATE_TABLE") {
        fs::write(path, bytes).expect("write state table");
    }
}

/// The host binds four records in one order, each without intents, whatever a well-formed table says.
#[test]
fn ac_web_13_shell_binding_is_closed() {
    use velme_web::state::Table;

    let release = build_id();
    let pin = fs::read(repo("tests/browser/shell.json")).expect("shell pin");
    let shell = velme_web::state::generate_shell(&release, &pin, &read).expect("shell table");
    let refused = |change: fn(&mut Table)| {
        let mut table: Table = serde_json::from_slice(&shell).expect("shell table");
        change(&mut table);
        let bytes = serde_json::to_vec(&table).expect("changed table");
        let error = StateAdapter::shell(&release, &bytes).expect_err("binding refused");
        assert_eq!(error.as_str(), "not_pinned");
    };
    assert!(StateAdapter::shell(&release, &shell).is_ok());
    refused(|table| {
        table.demos.pop();
    });
    refused(|table| {
        let mut extra = table.demos[2].clone();
        extra.id = "extra".into();
        table.demos.push(extra);
    });
    refused(|table| table.demos.swap(1, 2));
    refused(|table| {
        table.demos[0].initial = r#"{"font":"monospace","size":"18","theme":"system"}"#.into();
    });
    refused(|table| table.demos[2].id = "tabs".into());
    refused(|table| table.demos[2].initial = r#"{"selected":"Run"}"#.into());
    refused(|table| table.demos[2].intents.max_per_step = 1);
    refused(|table| table.demos[2].events.clear());
    refused(|table| table.demos[2].events[0].payloads = None);
    refused(|table| {
        table.demos[2].events[0].payloads.as_mut().expect("catalog").pop();
    });
    refused(|table| table.demos[2].caps.next_state_bytes = 65_535);
    refused(|table| table.demos[2].caps.list_items = 999);
}

/// P11c2 architect review: the binding takes the payload type from the host, not from a current, well-formed table.
#[test]
fn ac_web_14_shell_binding_pins_the_payload_type() {
    use velme_web::state::{Demo, Table};

    let release = build_id();
    let pin = fs::read(repo("tests/browser/shell.json")).expect("shell pin");
    let shell = velme_web::state::generate_shell(&release, &pin, &read).expect("shell table");
    let table = |source: &str, change: &dyn Fn(&mut Demo)| {
        let mut table: Table = serde_json::from_slice(&shell).expect("shell table");
        let record = &mut table.demos[3];
        let (types, _) = record.source.split_once("goal SelectRow(").expect("the goal");
        record.source = format!("{types}goal SelectRow({source}");
        change(record);
        serde_json::to_vec(&table).expect("changed table")
    };
    // Both goals keep the row, so only the payload differs from the shipped one.
    let keep = |ir: &mut Value| ir["body"]["fields"]["state"] = json!({ "kind": "input", "name": "state" });
    let body = |arg: &str| {
        format!(
            " -> Step:\n    plan: |\n        Return state unchanged. Return no intents.\n    check:\n        - result.state.row == state.row\n    examples:\n        - SelectRow(Selection(row: \"s1\"){arg}) == Step(state: Selection(row: \"s1\"), intents: [])\n"
        )
    };
    let refused = |name: &str, bytes: &[u8]| {
        let error = StateAdapter::shell(&release, bytes).err();
        assert_eq!(error.map(|code| code.as_str()), Some("not_pinned"), "{name}");
    };

    let missing = table(&format!("state: Selection){}", body("")), &|record| {
        record.events[0].payload = None;
        record.events[0].fields.clear();
        record
            .schema
            .goals
            .get_mut("SelectRow")
            .expect("signature")
            .inputs
            .pop();
        relock(record, "SelectRow", |ir| {
            keep(ir);
            ir["inputs"].as_array_mut().expect("inputs").pop();
            ir["types"].as_object_mut().expect("types").remove("Change");
        });
    });
    refused("no change argument", &missing);

    let number = table(
        &format!("state: Selection, change: Change){}", body(", Change(value: 1)")),
        &|record| {
            record.source =
                record
                    .source
                    .replacen("type Change:\n    value: Text", "type Change:\n    value: Number", 1);
            record.events[0].fields[0].1 = "Number".into();
            record.schema.records.get_mut("Change").expect("record")[0].1 = "Number".into();
            relock(record, "SelectRow", |ir| {
                keep(ir);
                ir["types"]["Change"]["fields"][0][1]["t"] = json!("Number");
            });
        },
    );
    refused("a number", &number);

    let renamed = table(
        &format!("state: Selection, change: Choice){}", body(", Choice(value: \"s2\")")),
        &|record| {
            record.source = record.source.replacen("type Change:", "type Choice:", 1);
            record.events[0].payload = Some("Choice".into());
            let fields = record.schema.records.remove("Change").expect("record");
            record.schema.records.insert("Choice".into(), fields);
            record.schema.goals.get_mut("SelectRow").expect("signature").inputs[1].1 = "Choice".into();
            relock(record, "SelectRow", |ir| {
                keep(ir);
                ir["inputs"][1][1]["name"] = json!("Choice");
                let types = ir["types"].as_object_mut().expect("types");
                let fields = types.remove("Change").expect("the payload type");
                types.insert("Choice".into(), fields);
            });
        },
    );
    refused("another type", &renamed);
}

/// `playground/tests/selectors.json`: what Rust and TypeScript must both take or refuse as a row selector, plus a text
/// that only the payload grammar refuses, because its frame field is exactly 16 KiB.
fn selectors() -> [Vec<String>; 2] {
    let corpus: Value = serde_json::from_slice(&fs::read(repo("playground/tests/selectors.json")).expect("corpus"))
        .expect("selector corpus");
    let list = |name: &str| -> Vec<String> { serde_json::from_value(corpus[name].clone()).expect("selectors") };
    let mut reject = list("reject");
    reject.push(format!("s{}", "1".repeat(16_371)));
    [list("accept"), reject]
}

/// D-368: `select_row` alone takes a selector instead of a catalog, and nothing but a selector.
#[test]
fn ac_web_14_row_selector_is_the_only_input_without_a_catalog() {
    use velme_web::state::Table;

    let release = build_id();
    let pin = fs::read(repo("tests/browser/shell.json")).expect("shell pin");
    let shell = velme_web::state::generate_shell(&release, &pin, &read).expect("shell table");
    let changed = |change: &dyn Fn(&mut Table)| {
        let mut table: Table = serde_json::from_slice(&shell).expect("shell table");
        change(&mut table);
        serde_json::to_vec(&table).expect("changed table")
    };
    let refused = |change: &dyn Fn(&mut Table)| {
        let error = StateAdapter::shell(&release, &changed(change)).expect_err("binding refused");
        assert_eq!(error.as_str(), "not_pinned");
    };
    refused(&|table| table.demos[3].events[0].payloads = Some(vec![r#"{"value":"s1"}"#.into()]));
    refused(&|table| table.demos[3].events[0].payloads = Some(Vec::new()));
    refused(&|table| table.demos[3].initial = r#"{"row":"s1"}"#.into());
    refused(&|table| table.demos[3].intents.max_per_step = 1);
    refused(&|table| table.demos.swap(2, 3));
    for (demo, event) in [(0, 0), (0, 1), (0, 2), (1, 0), (2, 0)] {
        refused(&|table| table.demos[demo].events[event].payloads = None);
    }

    let adapter = StateAdapter::shell(&release, &shell).expect("native shell");
    let payload = |value: &str| json!({ "value": value }).to_string();
    let step = |value: &str| adapter.step("selection", "select_row", br#"{"row":"s1"}"#, payload(value).as_bytes());
    let [accept, reject] = selectors();
    for value in &accept {
        let stepped = step(value).expect("a selector");
        assert_eq!(
            (stepped.next_state, stepped.intents.as_str()),
            (json!({ "row": value }).to_string(), "[]")
        );
    }
    for value in &reject {
        let code = step(value).expect_err("not a selector");
        assert_eq!(code.as_str(), "malformed_protocol", "{value:.40}");
    }
    assert_eq!(payload(reject.last().expect("long text")).len(), 16 * 1024);
    for raw in [
        r#"{"value": "s1"}"#,
        r#"{"value":"s1","x":1}"#,
        r#"{"value":1}"#,
        r#""s1""#,
        "{}",
        "",
    ] {
        assert!(
            adapter
                .step("selection", "select_row", b"{\"row\":\"\"}", raw.as_bytes())
                .is_err(),
            "{raw}"
        );
    }

    // Only event zero, which no submission carries, takes the empty value, and it takes no other text.
    let reply = |demo: &str, kind: &str, state: &str, event: &str, payload: &str| {
        let header = format!(
            r#"{{"release":"{release}","instance":"1","epoch":"0","revision":"0","event":"{event}","generation":"0","demo":"{demo}","kind":"{kind}"}}"#
        );
        let mut frame = Vec::new();
        for field in [header.as_str(), state, payload] {
            frame.extend(u32::try_from(field.len()).expect("length").to_le_bytes());
            frame.extend(field.as_bytes());
        }
        String::from_utf8_lossy(&adapter.step_frame(&frame).expect("a reply")).contains(r#""status":"ok""#)
    };
    let row = |event: &str, value: &str| reply("selection", "select_row", r#"{"row":""}"#, event, &payload(value));
    assert!(row("0", ""));
    assert!(!row("1", ""));
    assert!(!row("0", "s01"));
    assert!(row("1", "s1"));
    assert!(!reply(
        "panel",
        "set_panel",
        r#"{"selected":"Check"}"#,
        "0",
        &payload("")
    ));
}

/// A seeded linear congruential sequence, so the dossier is the same on every machine (INV-3).
struct Seeded(u64);

impl Seeded {
    fn next(&mut self, below: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        ((self.0 >> 33) % below as u64) as usize
    }
}

struct Case {
    demo: &'static str,
    kind: &'static str,
    state: String,
    payload: String,
}

struct Run<'a> {
    adapter: &'a StateAdapter,
    entries: Vec<Value>,
    measure: BTreeMap<&'static str, (u64, usize, usize, usize)>,
}

fn largest_list(value: &Value) -> usize {
    match value {
        Value::Array(items) => items.iter().map(largest_list).max().unwrap_or(0).max(items.len()),
        Value::Object(fields) => fields.values().map(largest_list).max().unwrap_or(0),
        _ => 0,
    }
}

impl Run<'_> {
    /// Run `case` natively and record it; return the next committed state.
    fn step(&mut self, case: &Case) -> String {
        let reply = self
            .adapter
            .step(case.demo, case.kind, case.state.as_bytes(), case.payload.as_bytes());
        let mut entry = json!({
            "demo": case.demo, "kind": case.kind, "state": case.state, "payload": case.payload,
        });
        let next = match reply {
            Ok(stepped) => {
                let parsed: Value = serde_json::from_str(&stepped.next_state).expect("next state JSON");
                let seen = self.measure.entry(case.demo).or_default();
                seen.0 = seen.0.max(stepped.fuel);
                seen.1 = seen.1.max(stepped.next_state.len());
                seen.2 = seen.2.max(largest_list(&parsed));
                seen.3 += 1;
                entry["status"] = json!("ok");
                entry["next_state"] = json!(stepped.next_state);
                entry["intents"] = json!(stepped.intents);
                stepped.next_state
            }
            Err(code) => {
                entry["status"] = json!("refused");
                entry["code"] = json!(code.as_str());
                case.state.clone()
            }
        };
        self.entries.push(entry);
        next
    }
}

fn catalog(adapter_table: &Value) -> Vec<String> {
    adapter_table["demos"][0]["events"][0]["payloads"]
        .as_array()
        .expect("catalog")
        .iter()
        .map(|payload| payload.as_str().expect("canonical payload").to_owned())
        .collect()
}

/// Grow the cart to its 20-line cap and past it, raise quantities to their cap, empty it again, then mix.
fn cart(run: &mut Run<'_>, initial: &str, catalog: &[String], seed: &mut Seeded) {
    let sku = |payload: &str| {
        let value: Value = serde_json::from_str(payload).expect("catalog item");
        format!(r#"{{"sku":"{}"}}"#, value["sku"].as_str().expect("sku"))
    };
    let mut state = initial.to_owned();
    let send = |run: &mut Run<'_>, state: &mut String, kind: &'static str, payload: String| {
        *state = run.step(&Case {
            demo: "cart",
            kind,
            state: state.clone(),
            payload,
        });
    };
    for item in catalog {
        send(run, &mut state, "add", item.clone());
    }
    for _ in 0..10 {
        for item in &catalog[..20] {
            send(run, &mut state, "add", item.clone());
        }
    }
    for _ in 0..10 {
        for item in catalog[..20].iter().rev() {
            send(run, &mut state, "remove", sku(item));
        }
    }
    assert_eq!(state, initial, "the cart grows to its cap and back");
    while run.entries.len() < EVENTS {
        let item = &catalog[seed.next(catalog.len())];
        match seed.next(7) {
            0 | 1 => send(run, &mut state, "add", item.clone()),
            2 | 3 => send(run, &mut state, "remove", sku(item)),
            // P7p4b review finding 3: CartSelect is stepped too, with a host-minted selector and with none.
            4 => send(
                run,
                &mut state,
                "select",
                format!(r#"{{"selected":"s{}"}}"#, seed.next(40)),
            ),
            5 => send(run, &mut state, "select", r#"{"selected":""}"#.to_owned()),
            _ => send(run, &mut state, "remove", r#"{"sku":"not-in-the-cart"}"#.to_owned()),
        }
    }
}

const VALUES: &[(&str, &[&str])] = &[
    ("name", &["", "  Ann  ", "Bo", "Zoë", "\u{202e}x"]),
    ("email", &["x", "a@b.org", "@", " c@d.io ", ""]),
    (
        "age",
        &["42", "4.5", "-1", "151", "150", "0", "abc", "007", " 30 ", "1e2", "+3"],
    ),
    ("city", &["Riga", "", "São Paulo"]),
    (
        "zip",
        &["12345", "1234", "123456", "12a45", "00000", "12.45", "-1234", " 54321 "],
    ),
    ("notes", &["hi", "see http://x", "", "https"]),
    ("phone", &["555"]),
];

/// Commit valid and invalid values to every field, an unknown field, and reset now and then.
fn form(run: &mut Run<'_>, initial: &str, seed: &mut Seeded) {
    let mut state = initial.to_owned();
    for i in 0..EVENTS {
        let (kind, payload) = if i % 50 == 49 {
            ("reset", "{}".to_owned())
        } else {
            let (name, values) = VALUES[seed.next(VALUES.len())];
            let value = values[seed.next(values.len())];
            let payload = json!({"name": name, "value": value});
            (
                "commit",
                velme_ir::to_canonical_string(&payload).expect("canonical payload"),
            )
        };
        state = run.step(&Case {
            demo: "form",
            kind,
            state,
            payload,
        });
    }
}

/// `velme run --locked --json` on every [`CLI_EVERY`]th event agrees with the adapter.
fn cli_parity(entries: &[Value], every: usize) -> usize {
    let goals = [
        ("layout", "set_split", "layout.velme", "SetSplit", Some("change")),
        ("panel", "set_panel", "panel.velme", "SelectPanel", Some("change")),
        (
            "selection",
            "select_row",
            "selection.velme",
            "SelectRow",
            Some("change"),
        ),
        ("settings", "set_theme", "settings.velme", "SetTheme", Some("change")),
        ("settings", "set_font", "settings.velme", "SetFont", Some("change")),
        ("settings", "set_size", "settings.velme", "SetSize", Some("change")),
        ("cart", "add", "cart.velme", "CartAdd", Some("event")),
        ("cart", "remove", "cart.velme", "CartRemove", Some("event")),
        ("cart", "select", "cart.velme", "CartSelect", Some("event")),
        ("form", "commit", "form.velme", "FormCommit", Some("commit")),
        ("form", "reset", "form.velme", "FormReset", None),
    ];
    let mut compared = 0;
    for entry in entries.iter().filter(|entry| entry["status"] == "ok").step_by(every) {
        let (_, _, file, goal, input) = goals
            .iter()
            .find(|(demo, kind, ..)| entry["demo"] == *demo && entry["kind"] == *kind)
            .expect("event goal");
        let dir = if ["settings", "layout", "panel", "selection"]
            .iter()
            .any(|id| entry["demo"] == *id)
        {
            "shell"
        } else {
            "playground"
        };
        let path = format!("examples/{dir}/{file}");
        let state = format!("state={}", entry["state"].as_str().expect("state"));
        let mut args = vec![
            "run",
            path.as_str(),
            "--goal",
            goal,
            "--locked",
            "--json",
            "--arg",
            state.as_str(),
        ];
        let payload = input.map(|name| format!("{name}={}", entry["payload"].as_str().expect("payload")));
        if let Some(payload) = &payload {
            args.extend(["--arg", payload]);
        }
        let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
            .args(&args)
            .current_dir(repo(""))
            .output()
            .expect("velme runs");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
        let report: Value = serde_json::from_slice(&out.stdout).expect("velme-cli/1 JSON");
        let result = &report["results"][0]["result"];
        let parse = |field: &str| -> Value {
            serde_json::from_str(entry[field].as_str().expect("canonical text")).expect("canonical JSON")
        };
        assert_eq!(result["state"], parse("next_state"), "{entry}");
        assert_eq!(result["intents"], parse("intents"), "{entry}");
        compared += 1;
    }
    compared
}

/// Admission refusals the browser must reproduce too, after the 1,000 events of each demo.
fn refusals(run: &mut Run<'_>, cart: &str) {
    let line = r#"{"name":"n","price":1,"quantity":1,"sku":"s"}"#;
    let over = format!(r#"{{"lines":[{}],"selected":"","total":21}}"#, vec![line; 21].join(","));
    for (demo, kind, state, payload) in [
        (
            "cart",
            "add",
            cart.to_owned(),
            r#"{"name":"Free","price":0,"sku":"green-tea"}"#,
        ),
        (
            "cart",
            "add",
            r#"{"selected":"","lines":[],"total":0}"#.to_owned(),
            r#"{"name":"Green tea","price":4.5,"sku":"green-tea"}"#,
        ),
        ("cart", "remove", over, r#"{"sku":"s"}"#),
        ("cart", "checkout", cart.to_owned(), "{}"),
        ("form", "reset", r#"{"errors":[],"fields":[]}"#.to_owned(), ""),
    ] {
        run.step(&Case {
            demo,
            kind,
            state,
            payload: payload.to_owned(),
        });
    }
}

/// The 1,000-event dossier per demo, written for the browser gate under `VELME_STATE_DOSSIER` with the go/no-go
/// measurements (RFC 0008 §7 budgets, D-305), and checked against `velme run --locked --json` on 100 events.
#[test]
fn state_dossier() {
    let release = build_id();
    let bytes = match std::env::var_os("VELME_STATE_TABLE") {
        Some(path) => fs::read(path).expect("staged state table"),
        None => table(&release),
    };
    let adapter = StateAdapter::new(&release, &bytes).expect("the staged table loads natively");
    let parsed: Value = serde_json::from_slice(&bytes).expect("table JSON");
    let initial = |i: usize| parsed["demos"][i]["initial"].as_str().expect("initial").to_owned();
    let mut run = Run {
        adapter: &adapter,
        entries: Vec::new(),
        measure: BTreeMap::new(),
    };
    let mut seed = Seeded(0x5eed_0001);
    cart(&mut run, &initial(0), &catalog(&parsed), &mut seed);
    form(&mut run, &initial(1), &mut seed);
    let events = run.entries.len();
    assert_eq!(events, 2 * EVENTS);
    assert_eq!(
        run.measure["cart"].3 + run.measure["form"].3,
        events,
        "every sequence event commits"
    );
    assert_eq!(cli_parity(&run.entries, CLI_EVERY), 100);
    let cart_initial = initial(0);
    refusals(&mut run, &cart_initial);
    assert!(run.entries[events..].iter().all(|entry| entry["status"] == "refused"));
    let mut measure = json!({});
    for (demo, (fuel, bytes, items, count)) in &run.measure {
        assert!(*fuel <= STEP_FUEL && *bytes <= 65_536 && *items <= 1_000, "{demo}");
        measure[*demo] =
            json!({"events": count, "max_fuel": fuel, "max_next_state_bytes": bytes, "max_list_items": items});
    }
    // The cart reaches its 20-line cap; the form keeps its six fields.
    assert_eq!(
        (
            measure["cart"]["max_list_items"].as_u64(),
            measure["form"]["max_list_items"].as_u64()
        ),
        (Some(20), Some(6))
    );
    let out = std::env::var_os("VELME_STATE_DOSSIER").map(PathBuf::from);
    if let Some(out) = out {
        fs::write(
            out.join("state-cases.json"),
            serde_json::to_vec(&run.entries).expect("cases"),
        )
        .expect("dossier");
        fs::write(
            out.join("state-measure.json"),
            serde_json::to_vec(&measure).expect("measure"),
        )
        .expect("measure");
    }
}

#[test]
fn settings_dossier() {
    let release = build_id();
    let pin = fs::read(repo("tests/browser/shell.json")).expect("shell pin");
    let bytes = velme_web::state::generate_shell(&release, &pin, &read).expect("shell table");
    let adapter = StateAdapter::shell(&release, &bytes).expect("native shell");
    let table: Value = serde_json::from_slice(&bytes).expect("table");
    let demo = &table["demos"][0];
    let mut state = demo["initial"].as_str().expect("initial").to_owned();
    let mut run = Run {
        adapter: &adapter,
        entries: Vec::new(),
        measure: BTreeMap::new(),
    };
    let mut seed = Seeded(0x5eed_0009);
    let mut seen = std::collections::BTreeSet::new();
    let kinds = ["set_theme", "set_font", "set_size"];
    for _ in 0..EVENTS {
        let index = seed.next(kinds.len());
        let values = demo["events"][index]["payloads"].as_array().expect("payloads");
        let payload = values[seed.next(values.len())].as_str().expect("change").to_owned();
        state = run.step(&Case {
            demo: "settings",
            kind: kinds[index],
            state,
            payload,
        });
        seen.insert(state.clone());
    }
    assert_eq!(seen.len(), 36);
    let (fuel, bytes, items, events) = run.measure["settings"];
    assert_eq!(events, EVENTS);
    assert!(fuel > 0 && fuel <= 200_000 && bytes > 0 && bytes <= 65_536 && items <= 1_000);
    assert!(run.entries.iter().all(|e| e["intents"] == "[]"));
    assert_eq!(cli_parity(&run.entries, 10), 100);
    // P10f finding 2: the seeded walk misses transitions in the ordered shadow schedule.
    let mut state = demo["initial"].as_str().expect("initial").to_owned();
    let mut change = |kind, value: &str| {
        state = run.step(&Case {
            demo: "settings",
            kind,
            state: std::mem::take(&mut state),
            payload: json!({"value": value}).to_string(),
        });
    };
    for theme in ["light", "system", "dark"] {
        change("set_theme", theme);
        for font in ["Menlo", "monospace", "Courier"] {
            change("set_font", font);
            for size in ["16", "18", "20", "24"] {
                change("set_size", size);
            }
        }
    }
    assert_eq!(run.measure["settings"].3, EVENTS + 48, "missing domain transition");
    for split in [30, 55, 70] {
        for value in 0..=100 {
            let next = run.step(&Case {
                demo: "layout",
                kind: "set_split",
                state: json!({"split":split}).to_string(),
                payload: json!({"value":value}).to_string(),
            });
            assert_eq!(next, json!({"split":value.clamp(30,70)}).to_string());
        }
    }
    let tabs = ["Code", "Check", "Run", "Trace", "Lock", "Preview"];
    for selected in tabs {
        for value in tabs {
            let next = run.step(&Case {
                demo: "panel",
                kind: "set_panel",
                state: json!({"selected":selected}).to_string(),
                payload: json!({"value":value}).to_string(),
            });
            assert_eq!(next, json!({"selected":value}).to_string());
        }
    }
    // Rule out a constant answer: the boundary selectors, their repeats, then seeded ones of every length.
    let [mut rows, reject] = selectors();
    let mut seed = Seeded(0x5eed_0014);
    while rows.len() < ROWS {
        let shift = seed.next(64);
        rows.push(format!("s{}", seed.0 >> shift));
    }
    let mut state = table["demos"][3]["initial"].as_str().expect("initial").to_owned();
    for value in rows {
        let row = |state, value: &str| Case {
            demo: "selection",
            kind: "select_row",
            state,
            payload: json!({ "value": value }).to_string(),
        };
        state = run.step(&row(state, &value));
        assert_eq!(state, json!({ "row": value }).to_string());
    }
    assert!(run.entries.iter().all(|e| e["intents"] == "[]"));
    let (lf, lb, li, count) = run.measure["layout"];
    assert_eq!(count, 303);
    assert_eq!(cli_parity(&run.entries[EVENTS + 48..EVENTS + 351], 10), 31);
    assert!(lf > 0 && lf <= 200_000 && lb > 0 && lb <= 65_536 && li <= 1_000);
    let (pf, pb, pi, selections) = run.measure["panel"];
    assert_eq!(selections, 36);
    // Every fifth transition crosses the diagonal, so all but the first and last sampled run change the tab.
    assert_eq!(cli_parity(&run.entries[EVENTS + 351..EVENTS + 387], 5), 8);
    assert!(pf > 0 && pf <= 200_000 && pb > 0 && pb <= 65_536 && pi <= 1_000);
    let (sf, sb, si, selected) = run.measure["selection"];
    assert_eq!(selected, ROWS);
    assert_eq!(cli_parity(&run.entries[EVENTS + 387..], 8), 8);
    assert!(sf > 0 && sf <= 200_000 && sb > 0 && sb <= 65_536 && si <= 1_000);
    // The Worker must refuse what the native adapter refuses, after every accepted selector.
    let accepted = run.entries.len();
    for value in reject {
        run.step(&Case {
            demo: "selection",
            kind: "select_row",
            state: state.clone(),
            payload: json!({ "value": value }).to_string(),
        });
    }
    assert!(
        run.entries[accepted..]
            .iter()
            .all(|e| e["code"] == "malformed_protocol")
    );
    if let Some(path) = std::env::var_os("VELME_SHELL_RESOURCES") {
        let figures = json!({"events": events, "max_fuel": fuel, "max_next_state_bytes": bytes, "max_list_items": items,
            "layout":{"events":count,"max_fuel":lf,"max_next_state_bytes":lb,"max_list_items":li},
            "panel":{"events":selections,"max_fuel":pf,"max_next_state_bytes":pb,"max_list_items":pi},
            "selection":{"events":selected,"max_fuel":sf,"max_next_state_bytes":sb,"max_list_items":si}});
        fs::write(path, serde_json::to_vec(&figures).expect("shell measurements")).expect("shell resources");
    }
    if let Some(path) = std::env::var_os("VELME_SETTINGS_DOSSIER") {
        fs::write(path, serde_json::to_vec(&run.entries).expect("settings cases")).expect("dossier");
    }
}
