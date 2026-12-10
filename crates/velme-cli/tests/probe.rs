//! The probe programs of `examples/probe/` run for real: each is copied into a scratch directory with its fixture
//! inputs, run with `--allow-effects` against its committed lock and artifacts, and the files it writes under `out/`
//! must be the committed `expected/` tree byte for byte. They need no key and no network beyond a local fixture server.
// `clippy.toml` allows these in `#[test]` bodies only; the helpers below are test code too.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use velme_test_support::{repo, velme_command};

/// Every file under `dir`, by path from `dir` with `/` separators.
fn tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, into: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = fs::read_dir(dir) else { return };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            if path.is_dir() {
                walk(root, &path, into);
            } else {
                let name = path
                    .strip_prefix(root)
                    .expect("under the root")
                    .to_string_lossy()
                    .replace('\\', "/");
                into.insert(name, fs::read(&path).expect("readable"));
            }
        }
    }
    let mut files = BTreeMap::new();
    walk(dir, dir, &mut files);
    files
}

/// A copy of `examples/probe/<name>` in a fresh scratch directory called `tag`, without any earlier `out/` or `expected/`.
fn scratch(name: &str, tag: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("probe").join(tag);
    let _ = fs::remove_dir_all(&dir);
    for (path, bytes) in tree(&repo(&format!("examples/probe/{name}"))) {
        if path.starts_with("expected/") || path.starts_with("out/") {
            continue;
        }
        let to = dir.join(&path);
        fs::create_dir_all(to.parent().expect("a parent")).expect("directory");
        fs::write(to, bytes).expect("copied");
    }
    dir
}

/// `velme run <name>.velme --goal <goal> --allow-effects <args>` in a copy of the probe; the tree it leaves under `out/`.
fn run(name: &str, goal: &str, args: &[&str]) -> BTreeMap<String, Vec<u8>> {
    // Runs of one probe with different arguments are different tests, which run beside each other.
    let tag: String = format!("{name}-{}", args.join("-"))
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-')
        .collect();
    let dir = scratch(name, &tag);
    let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
        .args(["run", &format!("{name}.velme"), "--goal", goal, "--allow-effects"])
        .args(args)
        .current_dir(&dir)
        .env_remove("NO_COLOR")
        .env_remove("VELME_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .output()
        .expect("velme runs");
    assert!(
        out.status.success(),
        "{name}: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    tree(&dir.join("out"))
}

/// The committed `expected/` tree of the probe.
fn expected(name: &str) -> BTreeMap<String, Vec<u8>> {
    tree(&repo(&format!("examples/probe/{name}/expected")))
}

#[test]
fn invoices_real_run_writes_the_expected_files() {
    assert!(run("invoices", "InvoiceBatch", &[]) == expected("invoices"));
}

#[test]
fn bom_rollup_real_run_writes_the_expected_files() {
    assert!(run("bom_rollup", "BomRollup", &[]) == expected("bom_rollup"));
}

#[test]
fn bom_rollup_map_real_run_writes_the_expected_files() {
    assert!(run("bom_rollup_map", "BomRollup", &[]) == expected("bom_rollup_map"));
}

#[test]
fn customer_totals_real_run_writes_the_expected_files() {
    assert!(run("customer_totals", "CustomerTotals", &[]) == expected("customer_totals"));
}

/// Committed locks suffice on both builds with no replay replies available; then the real runs match fixtures.
#[test]
fn ac_qa_09_committed_map_locks_build_without_provider_calls_and_run() {
    for (name, goal) in [("bom_rollup_map", "BomRollup"), ("customer_totals", "CustomerTotals")] {
        let dir = scratch(name, &format!("{name}-locked-twice"));
        let before = (
            fs::read(dir.join("velme.lock")).expect("lock"),
            tree(&dir.join(".velme")),
        );
        for _ in 0..2 {
            let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
                .args(["build", &format!("{name}.velme"), "--provider", "replay"])
                .current_dir(&dir)
                .env_remove("VELME_API_KEY")
                .env_remove("ANTHROPIC_API_KEY")
                .output()
                .expect("build");
            assert!(
                out.status.success(),
                "{}{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            assert!(String::from_utf8_lossy(&out.stdout).contains("0 provider calls"));
            assert!(!String::from_utf8_lossy(&out.stderr).contains("Nothing is sent"));
            assert_eq!(
                (
                    fs::read(dir.join("velme.lock")).expect("lock"),
                    tree(&dir.join(".velme"))
                ),
                before
            );
        }
        let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
            .args([
                "run",
                &format!("{name}.velme"),
                "--goal",
                goal,
                "--allow-effects",
                "--locked",
            ])
            .current_dir(&dir)
            .output()
            .expect("run");
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(tree(&dir.join("out")), expected(name));
    }
}

#[test]
fn customer_totals_missing_input_writes_empty_output() {
    let dir = scratch("customer_totals", "customer-totals-missing");
    fs::remove_file(dir.join("data/orders.csv")).expect("remove input");
    let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
        .args([
            "run",
            "customer_totals.velme",
            "--goal",
            "CustomerTotals",
            "--allow-effects",
            "--locked",
        ])
        .current_dir(&dir)
        .output()
        .expect("run");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        tree(&dir.join("out")),
        BTreeMap::from([("totals.txt".into(), Vec::new())])
    );
}

/// A chain of 120 parts is a tree 120 levels deep, and the report walks it from every assembly with a `filter` over all the
/// parts at every step: the goal runs out of its fuel (`VL0601`). The probe's recorded limit, with the 100-level cap.
#[test]
fn bom_rollup_runs_out_of_fuel_on_a_chain_of_120_parts() {
    let dir = scratch("bom_rollup", "bom_rollup_chain");
    let parts: Vec<String> = (0..120)
        .map(|i| {
            let parent = if i == 0 { String::new() } else { format!("P{}", i - 1) };
            format!(r#"{{"id": "P{i}", "parent": "{parent}", "name": "n", "unit_cost": 1, "quantity": 1}}"#)
        })
        .collect();
    fs::write(dir.join("bom/parts.json"), format!("[{}]", parts.join(","))).expect("parts");
    let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
        .args(["run", "bom_rollup.velme", "--goal", "BomRollup", "--allow-effects"])
        .current_dir(&dir)
        .output()
        .expect("velme runs");
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("VL0601"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn expenses_real_run_writes_the_expected_files() {
    assert!(run("expenses", "Expenses", &[]) == expected("expenses"));
}

#[test]
fn gradebook_real_run_writes_the_expected_files() {
    assert!(run("gradebook", "Gradebook", &[]) == expected("gradebook"));
}

#[test]
fn renewals_real_run_writes_the_expected_files() {
    assert!(run("renewals", "Reminders", &["--arg", "today=\"2026-02-20\""]) == expected("renewals"));
}

/// With no date given the run reads the clock, which no flag can fix: the output depends on the day it runs, so only
/// its shape is checked.
#[test]
fn renewals_without_a_date_uses_the_clock() {
    let files = run("renewals", "Reminders", &["--arg", "today=\"\""]);
    let report = String::from_utf8(files["reminders.txt"].clone()).expect("utf-8");
    assert!(report.ends_with('\n'));
    assert!(
        report == "No renewals in the next 14 days\n" || report.contains(": "),
        "{report}"
    );
}

/// A local fixture server answering the first request it gets with `status` and `body`; its port and a handle that
/// returns the request line once it has answered. It stands in for a public rates API.
fn serve(status: &str, body: String) -> (u16, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind a local listener");
    let port = listener.local_addr().expect("local port").port();
    let status = status.to_owned();
    let worker = std::thread::spawn(move || {
        listener.set_nonblocking(true).expect("non-blocking accept");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    assert!(std::time::Instant::now() < deadline, "no request reached the server");
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
                Err(e) => panic!("accept: {e}"),
            }
        };
        stream.set_nonblocking(false).expect("blocking stream");
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .expect("read timeout");
        let mut received = Vec::new();
        let mut buffer = [0; 1024];
        while !received.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream.read(&mut buffer).expect("read the request");
            if n == 0 {
                break;
            }
            received.extend_from_slice(&buffer[..n]);
        }
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).expect("reply");
        String::from_utf8_lossy(&received)
            .lines()
            .next()
            .unwrap_or_default()
            .to_owned()
    });
    (port, worker)
}

/// `RateAlert` against a fixture server answering `status` and `body`, with the port the server got granted in the copy's
/// `velme.toml`: the request line the server saw, and what the run wrote under `out/`.
fn rate_alert(tag: &str, status: &str, body: String, threshold: &str) -> (String, BTreeMap<String, Vec<u8>>) {
    let (port, worker) = serve(status, body);
    let dir = scratch("price_alert", tag);
    fs::write(
        dir.join("velme.toml"),
        format!("[effects]\nfetch = [\"127.0.0.1:{port}\"]\nwrite = [\"out\"]\n"),
    )
    .expect("the grant");
    let url = format!("url=\"http://127.0.0.1:{port}/v1/latest?base=EUR&symbols=USD\"");
    let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
        .args([
            "run",
            "price_alert.velme",
            "--goal",
            "RateAlert",
            "--allow-effects",
            "--arg",
            &url,
        ])
        .args(["--arg", &format!("threshold={threshold}")])
        .current_dir(&dir)
        .env_remove("NO_COLOR")
        .output()
        .expect("velme runs");
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    (worker.join().expect("the server answered"), tree(&dir.join("out")))
}

fn latest() -> String {
    fs::read_to_string(repo("examples/probe/price_alert/fixture/latest.json")).expect("the fixture")
}

#[test]
fn price_alert_real_run_writes_the_expected_files() {
    let (request, files) = rate_alert("price_alert_below", "200 OK", latest(), "1.06");
    assert_eq!(request, "GET /v1/latest?base=EUR&symbols=USD HTTP/1.1");
    assert!(files == expected("price_alert"));
}

#[test]
fn price_alert_stays_quiet_at_or_above_the_threshold() {
    let (_, files) = rate_alert("price_alert_above", "200 OK", latest(), "1.0521");
    assert_eq!(
        String::from_utf8_lossy(&files["alert.txt"]),
        "OK: EUR/USD is 1.0521 on 2026-03-20, at or above the threshold 1.0521\n"
    );
}

#[test]
fn price_alert_reports_an_unusable_answer() {
    for (tag, status, body) in [
        ("price_alert_404", "404 Not Found", "{}".to_owned()),
        ("price_alert_garbage", "200 OK", "<html>maintenance</html>".to_owned()),
        (
            "price_alert_no_rate",
            "200 OK",
            r#"{"base": "EUR", "date": "2026-03-20", "rates": {}}"#.to_owned(),
        ),
    ] {
        let (_, files) = rate_alert(tag, status, body, "1.06");
        assert_eq!(
            String::from_utf8_lossy(&files["alert.txt"]),
            "UNAVAILABLE: the rates service gave no usable answer\n",
            "{tag}"
        );
    }
}

#[test]
fn customer_totals_accepts_decimal_domain_boundary_at_the_row_cap() {
    let dir = scratch("customer_totals", "customer-totals-domain-boundary");
    fs::write(dir.join("data/orders.csv"), "1,Ada,999999999.999999\n".repeat(1000)).expect("write boundary input");
    let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
        .args([
            "run",
            "customer_totals.velme",
            "--goal",
            "CustomerTotals",
            "--allow-effects",
            "--locked",
        ])
        .current_dir(&dir)
        .output()
        .expect("run");
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(
        fs::read_to_string(dir.join("out/totals.txt")).expect("output"),
        "Ada: 1000 orders, total 999999999999.999\n"
    );
}

fn has_formatted_interpolation(body: &serde_json::Value) -> bool {
    fn concat_formats_number(node: &serde_json::Value) -> bool {
        node["kind"] == "builtin"
            && node["name"] == "concat"
            && node["args"].as_array().is_some_and(|args| {
                args.iter()
                    .any(|arg| (arg["kind"] == "builtin" && arg["name"] == "to_fixed") || concat_formats_number(arg))
            })
    }

    concat_formats_number(body)
        || match body {
            serde_json::Value::Object(fields) => fields.values().any(has_formatted_interpolation),
            serde_json::Value::Array(items) => items.iter().any(has_formatted_interpolation),
            _ => false,
        }
}

#[test]
fn unrelated_concat_and_to_fixed_do_not_count_as_formatted_interpolation() {
    use serde_json::json;

    let fixed = json!({"kind": "builtin", "name": "to_fixed", "args": []});
    let concat = json!({"kind": "builtin", "name": "concat", "args": []});
    let unrelated = json!({"kind": "let", "bind": [["formatted", fixed]], "body": concat});
    assert!(!has_formatted_interpolation(&unrelated));

    let nested = json!({"kind": "builtin", "name": "concat", "args": [fixed]});
    let render = json!({"kind": "record", "fields": {"text": {
        "kind": "builtin", "name": "concat", "args": [nested]
    }}});
    assert!(has_formatted_interpolation(&render));
}

/// Text probes preserve the old outputs with smaller graphs and modern locked bodies.
#[test]
fn ac_qa_12_text_locks_build_twice_without_provider_calls_and_preserve_outputs_with_fewer_goals() {
    let mut forms = std::collections::BTreeSet::new();
    let mut formatted_interpolation = false;
    fn inspect(node: &serde_json::Value, forms: &mut std::collections::BTreeSet<String>) {
        match node {
            serde_json::Value::Object(fields) => {
                if node["kind"] == "builtin"
                    && let Some(name) = node["name"].as_str()
                {
                    forms.insert(name.to_owned());
                }
                for value in fields.values() {
                    inspect(value, forms);
                }
            }
            serde_json::Value::Array(items) => {
                for item in items {
                    inspect(item, forms);
                }
            }
            _ => {}
        }
    }
    for (base, goal, args) in [
        ("expenses", "Expenses", &[][..]),
        ("gradebook", "Gradebook", &[][..]),
        ("renewals", "Reminders", &["--arg", "today=\"2026-02-20\""][..]),
    ] {
        let name = format!("{base}_text");
        let dir = scratch(&name, &format!("{name}-locked-twice"));
        let old: toml::Value =
            toml::from_str(&fs::read_to_string(repo(&format!("examples/probe/{base}/velme.lock"))).expect("old lock"))
                .expect("old lock TOML");
        let lock: toml::Value =
            toml::from_str(&fs::read_to_string(dir.join("velme.lock")).expect("lock")).expect("lock TOML");
        let goals = lock["goal"].as_array().expect("goals");
        assert!(goals.len() < old["goal"].as_array().expect("old goals").len(), "{name}");
        for entry in goals {
            let file = format!(
                "{}.json",
                entry["artifact"].as_str().expect("artifact").replace(':', "-")
            );
            let artifact: serde_json::Value =
                serde_json::from_slice(&fs::read(dir.join(".velme/artifacts").join(file)).expect("artifact bytes"))
                    .expect("artifact JSON");
            let body = &artifact["ir"]["body"];
            inspect(body, &mut forms);
            if entry["name"].as_str().is_some_and(|name| name.starts_with("Render")) {
                formatted_interpolation |= has_formatted_interpolation(body);
            }
        }
        let before = (
            fs::read(dir.join("velme.lock")).expect("lock"),
            tree(&dir.join(".velme")),
        );
        for _ in 0..2 {
            let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
                .args(["build", &format!("{name}.velme"), "--provider", "replay"])
                .current_dir(&dir)
                .output()
                .expect("build");
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
            assert!(String::from_utf8_lossy(&out.stdout).contains("0 provider calls"));
            assert_eq!(
                (
                    fs::read(dir.join("velme.lock")).expect("lock"),
                    tree(&dir.join(".velme"))
                ),
                before
            );
        }
        assert_eq!(
            tree(&dir.join("data")),
            tree(&repo(&format!("examples/probe/{base}/data")))
        );
        assert_eq!(expected(&name), expected(base));
        assert_eq!(run(&name, goal, args), expected(base));
    }
    for form in ["split_csv", "at", "parse_number", "to_fixed"] {
        assert!(forms.contains(form), "missing {form}");
    }
    assert!(
        formatted_interpolation,
        "missing lowered interpolation in locked renderers"
    );
}

#[test]
fn date_probes_rebuild_twice_offline_and_match_expected() {
    for (name, goal, today, count) in [
        ("renewals_date", "Reminders", "2026-02-20", 6),
        ("invoice_due", "InvoiceDue", "2024-02-29", 6),
    ] {
        let dir = scratch(name, &format!("{name}-locked-twice"));
        let before = (
            fs::read(dir.join("velme.lock")).expect("lock"),
            tree(&dir.join(".velme")),
        );
        let lock: toml::Value = toml::from_str(std::str::from_utf8(&before.0).expect("lock UTF-8")).expect("lock TOML");
        assert_eq!(lock["language"].as_str(), Some("0.4"), "{name}");
        let goals = lock["goal"].as_array().expect("locked goals");
        assert_eq!(goals.len(), count, "{name}");
        if name == "renewals_date" {
            let text_lock: toml::Value = toml::from_str(
                &fs::read_to_string(repo("examples/probe/renewals_text/velme.lock")).expect("text lock"),
            )
            .expect("text lock TOML");
            assert_eq!(text_lock["goal"].as_array().expect("text goals").len(), 8);
            assert!(
                goals
                    .iter()
                    .all(|goal| !matches!(goal["name"].as_str(), Some("ClockDay" | "DateToDay")))
            );
            assert_eq!(expected(name), expected("renewals"));
        }
        for _ in 0..2 {
            let out = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
                .args([
                    "build",
                    &format!("{name}.velme"),
                    "--provider",
                    "replay",
                    "--locked",
                    "--offline",
                ])
                .current_dir(&dir)
                .output()
                .expect("locked build");
            assert!(out.status.success(), "{name}: {}", String::from_utf8_lossy(&out.stderr));
            assert!(
                String::from_utf8_lossy(&out.stdout).contains("0 provider calls"),
                "{name}"
            );
            assert_eq!(
                (
                    fs::read(dir.join("velme.lock")).expect("lock"),
                    tree(&dir.join(".velme"))
                ),
                before,
                "{name}"
            );
        }
        let arg = format!("today=\"{today}\"");
        assert_eq!(
            run(name, goal, &["--offline", "--locked", "--arg", &arg]),
            expected(name)
        );
    }
}

#[test]
fn renewals_date_without_argument_value_uses_the_clock() {
    use std::sync::Arc;
    use velme_runtime::{Grants, Lock, Options, ProjectConfig, Registry, Store, decode_inputs, find_goal, run_goal};

    let dir = scratch("renewals_date", "renewals-date-fixed-clock");
    let filename = "renewals_date.velme";
    let source = velme_syntax::SourceFile::from_bytes(filename, fs::read(dir.join(filename)).expect("source"))
        .expect("valid source text");
    let (program, diagnostics) = velme_sema::analyze(&source);
    assert!(!diagnostics.iter().any(velme_diagnostics::Diagnostic::is_error));
    let program = program.expect("analyzed program");
    let goal = find_goal(&program, "Reminders").expect("entry goal");
    let lock = Lock::read(&dir).expect("read lock").expect("committed lock");
    let registry = Registry::load(&program, goal, filename, &lock, &Store::new(&dir)).expect("locked artifacts");
    let config = fs::read_to_string(dir.join("velme.toml")).expect("probe config");
    let effects = ProjectConfig::parse(&config, "velme.toml")
        .expect("valid config")
        .effects;
    let grants = Arc::new(Grants::new(effects, dir.clone()));
    let inputs = decode_inputs(&program, goal, None, &[("today".into(), "\"\"".into())]).expect("empty today argument");

    for (clock, report) in [
        (1_767_268_800_000, b"No renewals in the next 14 days\n".as_slice()), // 2026-01-01 noon UTC
        (1_771_588_800_000, expected("renewals_date")["reminders.txt"].as_slice()), // 2026-02-20 noon UTC
    ] {
        let options = Options::default().with_effects(grants.clone(), 0, clock);
        let run = run_goal(&program, goal, &source.text, &registry, inputs.clone(), options);
        run.result().expect("locked probe runs with the fixed clock");
        assert_eq!(fs::read(dir.join("out/reminders.txt")).expect("report"), report);
    }
}

#[test]
fn invoice_due_crlf_header_is_not_an_invoice() {
    let dir = scratch("invoice_due", "invoice-due-crlf");
    fs::write(
        dir.join("data/invoices.csv"),
        "id,issue,term_days,monthly,birth\r\nA,2024-01-31,30,yes,1959-02-28\r\n",
    )
    .expect("CRLF invoice fixture");
    let output = velme_command(env!("CARGO_BIN_EXE_velme"), env!("CARGO_TARGET_TMPDIR"))
        .args([
            "run",
            "invoice_due.velme",
            "--goal",
            "InvoiceDue",
            "--allow-effects",
            "--offline",
            "--locked",
            "--arg",
            "today=\"2024-02-29\"",
        ])
        .current_dir(&dir)
        .output()
        .expect("run locked invoice probe");
    assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
    assert_eq!(
        fs::read_to_string(dir.join("out/invoice_due.txt")).expect("invoice output"),
        "id|due|overdue_days|next_month|discount_percent\nA|2024-03-01|0|2024-02-29|10\n"
    );
}
