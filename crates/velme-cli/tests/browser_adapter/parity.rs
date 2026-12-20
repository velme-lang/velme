//! Native side of RFC 0008 §5. The browser gate supplies a fresh output directory.
mod native;

use super::*;
use velme_runtime_core::clock::{MAX_SEED, RunSnapshot};
use velme_test_support::ir_json::{apply, function, input, letfn, literal, number};

const MIDNIGHT: u64 = 1_704_067_200_000;
const LIMIT: &str = "browser_resource_limit";
const PURE: &str = "dossier.velme";

fn dossier(dir: &Path) -> Files {
    let source = r#"language: velme/0.5

type Positive = Number where value > 0

goal Membership(xs: List<List<Positive>>) -> Number:
    plan: "Return one."

goal Other(x: Number) -> Number:
    plan: "Return two divided by x."

goal Below() -> Number:
    plan: "Return zero."
goal At() -> Number:
    plan: "Return zero."
goal Above() -> Number:
    plan: "Return zero."

goal Identity(x: Number) -> Number:
    plan: "Return x."

goal Divide(x: Number) -> Number:
    plan: "Return one divided by x."

goal Loop(xs: List<Number>) -> List<Number>:
    call:
        result = for x in xs: Identity(x)

goal Fail(x: Number) -> Number:
    call:
        first = Divide(x)
        result = Other(x)

goal Caps(x: Number) -> Number:
    call:
        first = Identity(x)
        result = Divide(x)

goal Day() -> Date:
    effects clock
    plan: "Return today's date."
"#;
    fs::write(dir.join(PURE), source).expect("source");
    let program = program(source);
    for goal in [
        "Identity",
        "Divide",
        "Loop",
        "Fail",
        "Caps",
        "Day",
        "Membership",
        "Other",
        "Below",
        "At",
        "Above",
    ] {
        let mut ir = serde_json::to_value(wired_goal(&program, goal_id(&program, goal)).expect("shell")).expect("IR");
        match goal {
            "Membership" => ir["body"] = literal(1),
            "Other" => ir["body"] = json!({"kind":"binary","op":"div","left":literal(2),"right":input("x")}),
            // Finding 8: span three legal local bodies so the evaluator, not the IR decoder,
            // reaches the physical frame ceiling. letfn + three applies + literal = five.
            "Below" | "At" | "Above" => {
                let depth = match goal {
                    "Below" => 127,
                    "At" => 128,
                    _ => 129,
                };
                let nested = |levels: usize, value| {
                    (0..levels).fold(value, |arg, _| json!({"kind":"unary","op":"neg","arg":arg}))
                };
                ir["body"] = letfn(
                    &[
                        function("f", &[], number(), nested(40, apply("g", &[]))),
                        function("g", &[], number(), nested(40, apply("h", &[]))),
                        function("h", &[], number(), nested(depth - 85, literal(0))),
                    ],
                    apply("f", &[]),
                );
            }
            "Identity" => ir["body"] = input("x"),
            "Divide" => ir["body"] = json!({"kind":"binary","op":"div","left":literal(1),"right":input("x")}),
            "Day" => ir["body"] = json!({"kind":"effect","op":"today","args":[]}),
            _ => {}
        }
        install(dir, PURE, &program, &ir.to_string());
    }
    Files::new(dir, PURE)
}

struct Fixture<'a> {
    url: &'a str,
    body: String,
    headers: Vec<(&'a str, &'a str)>,
}

struct Case<'a> {
    fixtures: Vec<Fixture<'a>>,
    files: &'a Files,
    header: Value,
    input: String,
    utc: u64,
    store: Vec<(String, String)>,
}

impl<'a> Case<'a> {
    fn new(files: &'a Files, path: &str, goal: &str, input: &str) -> Self {
        Self {
            files,
            input: input.to_owned(),
            utc: MIDNIGHT,
            store: vec![],
            fixtures: vec![],
            header: json!({
                "protocol":PROTOCOL, "build":build_id(), "path":path, "goal":goal,
                "trace":true, "preview":false, "files":0, "probe":{},
                "fetch":["rates.example"],"read":["data"],"write":["data"],"send":["events"],
                "fixtures":[], "artifacts":files.artifacts.iter().map(|a|a.0).collect::<Vec<_>>()
            }),
        }
    }

    fn frame(&self) -> Vec<u8> {
        self.encode(true)
    }

    fn encode(&self, include_store: bool) -> Vec<u8> {
        let mut frame = Vec::new();
        let mut section = |data: &[u8]| {
            frame.extend(u32::try_from(data.len()).expect("section size").to_le_bytes());
            frame.extend(data);
        };
        let mut h = self.header.clone();
        h["files"] = json!(self.store.len());
        h["fixtures"] = json!(self.fixtures.iter().map(|f| (200, f.headers.len())).collect::<Vec<_>>());
        section(h.to_string().as_bytes());
        section(&self.files.source);
        section(&self.files.lock);
        section(self.files.config.as_deref().unwrap_or_default());
        section(self.input.as_bytes());
        for (_, bytes) in &self.files.artifacts {
            section(bytes);
        }
        if !include_store {
            assert!(self.fixtures.is_empty());
            return frame;
        }
        for (path, text) in &self.store {
            section(path.as_bytes());
            section(text.as_bytes());
        }
        for fixture in &self.fixtures {
            section(fixture.url.as_bytes());
            section(fixture.body.as_bytes());
            for (name, value) in &fixture.headers {
                section(name.as_bytes());
                section(value.as_bytes());
            }
        }
        frame
    }
}

fn take_section<'a>(reply: &mut &'a [u8]) -> &'a [u8] {
    let (length, rest) = reply.split_first_chunk::<4>().expect("reply length");
    let (data, rest) = rest.split_at(u32::from_le_bytes(*length) as usize);
    *reply = rest;
    data
}

struct Cases {
    out: PathBuf,
    entries: Vec<Value>,
}

impl Cases {
    fn repeated_gate_condition(&mut self) {
        let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("gate project");
        let dir = scratch.path();
        let source = format!(
            r#"language: velme/0.5

goal Identity(x: Number) -> Number:
    plan: "Return x."

goal Gated(x: Number) -> Number:
    call:
        choose:
            when x{}> 0:
                result = Identity(x)
            otherwise:
                result = Identity(0)

goal Pass(xs: List<Number>) -> List<Number>:
    plan: "Return xs."

goal Repeat(xs: List<Number>) -> List<Number>:
    call:
        items = for x in xs: Gated(x)
        result = Pass(items)
"#,
            " ".repeat(160 * 1024)
        );
        fs::write(dir.join(PURE), &source).expect("source");
        let program = program(&source);
        for goal in ["Identity", "Gated", "Pass", "Repeat"] {
            let mut ir =
                serde_json::to_value(wired_goal(&program, goal_id(&program, goal)).expect("shell")).expect("IR");
            if matches!(goal, "Identity" | "Pass") {
                ir["body"] = input(if goal == "Pass" { "xs" } else { "x" });
            }
            install(dir, PURE, &program, &ir.to_string());
        }
        let files = Files::new(dir, PURE);
        let mut case = Case::new(&files, PURE, "Repeat", r#"{"xs":[1,0]}"#);
        // D-295: the scheduler retains conditions even when no trace is rendered.
        case.header["trace"] = json!(false);
        case.header["probe"] = json!({"live":16 * 1024 * 1024, "unchanged":true});
        assert_eq!(
            self.add("gate-condition-small", &case, "")["results"][0]["result"],
            json!([1, 0])
        );
        case.input = json!({"xs":vec![1;128]}).to_string();
        assert!(self.add("gate-condition-repeated", &case, LIMIT).is_null());
        case.header["probe"]["live"] = json!(32 * 1024 * 1024);
        assert_eq!(
            self.add("gate-condition-fitting", &case, "")["results"][0]["result"],
            json!(vec![1; 128])
        );
    }

    fn p7b_g8_2_long_identifier_loop(&mut self) {
        let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch project");
        let dir = scratch.path();
        let callee = format!("G{}", "a".repeat(16 * 1024 - 1));
        let binding = "v".repeat(16 * 1024);
        let source = format!(
            r#"language: velme/0.5

goal {callee}(x: Number) -> Number:
    plan: "Return x."

goal Pass(xs: List<Number>) -> List<Number>:
    plan: "Return xs."

goal Long(xs: List<Number>) -> List<Number>:
    call:
        {binding} = for x in xs: {callee}(x)
        result = Pass({binding})
"#
        );
        fs::write(dir.join(PURE), &source).expect("source");
        let program = program(&source);
        for goal in [callee.as_str(), "Pass", "Long"] {
            let mut ir =
                serde_json::to_value(wired_goal(&program, goal_id(&program, goal)).expect("shell")).expect("IR");
            if goal != "Long" {
                ir["body"] = input(if goal == "Pass" { "xs" } else { "x" });
            }
            install(dir, PURE, &program, &ir.to_string());
        }
        let files = Files::new(dir, PURE);
        let mut case = Case::new(&files, PURE, "Long", r#"{"xs":[1]}"#);
        case.header["trace"] = json!(false);
        case.header["probe"] = json!({"unchanged":true});
        assert_eq!(self.add("long-small", &case, "")["results"][0]["result"], json!([1]));
        case.input = json!({"xs":vec![1;9_000]}).to_string();
        assert!(self.add("long-identifier-loop", &case, LIMIT).is_null());
    }

    fn add(&mut self, name: &str, case: &Case<'_>, expected: &str) -> Value {
        let frame = case.frame();
        let timeout = case.header["probe"]["timeout"] == true;
        let clock: Arc<dyn Clock> = if timeout {
            Arc::new(Expiring::default())
        } else {
            Arc::new(Fixed)
        };
        let context = RunSnapshot {
            now_ms: case.utc,
            seed: MAX_SEED,
        };
        let mut changes = vec![];
        let (text, value) = match velme_web::execute_frame(&build_id(), &frame, clock, context) {
            Ok(bytes) => {
                let mut reply = bytes.as_slice();
                let bytes = take_section(&mut reply);
                while !reply.is_empty() {
                    let path = std::str::from_utf8(take_section(&mut reply)).expect("file path");
                    let text = std::str::from_utf8(take_section(&mut reply)).expect("file text");
                    changes.push(json!([path, text]));
                }
                let report: Value = serde_json::from_slice(bytes).expect("report");
                let expected_codes = if expected.is_empty() { vec![] } else { vec![expected] };
                assert_eq!(codes(&report), expected_codes, "{name}: {report}");
                (std::str::from_utf8(bytes).expect("report text").to_owned(), report)
            }
            Err(tag) => {
                assert_eq!(tag.as_str(), expected, "{name}");
                (tag.as_str().to_owned(), Value::Null)
            }
        };
        let path = self.out.join(format!("{name}.frame"));
        assert!(!path.exists(), "duplicate {name}");
        if case.header["probe"]["unchanged"] == true {
            assert!(changes.is_empty(), "unpublished changes in {name}");
        }
        // The browser must fill these sections from its actual previous reply.
        let frame = if name == "read-back" { case.encode(false) } else { frame };
        fs::write(path, frame).expect("write frame");
        self.entries
            .push(json!({"name":name,"utc":case.utc,"seed":MAX_SEED,"timeout":timeout,"adapter":text,"changes":changes,"cli":[]}));
        value
    }

    // AC-RUN-67, p7b_g8_9_native_scheduler: keep the serial adapter and the Tokio reference separate.
    fn with_runtime(&mut self, dir: &Path, name: &str, case: &Case<'_>, expected: &str) -> Value {
        let value = self.add(name, case, expected);
        let entry = self.entries.last_mut().expect("case");
        let adapter = projection::project(entry["adapter"].as_str().expect("adapter report"));
        let reports = native::reports(dir, case);
        for report in &reports {
            assert_eq!(projection::project(report), adapter, "{name}");
        }
        entry["runtime"] = json!(reports);
        value
    }

    fn cli(&mut self, dir: &Path, args: &[&str], success: bool) {
        for jobs in [&[][..], &["--jobs", "1"]] {
            let run = velme(
                dir,
                &[args, &["--locked", "--backend", "interp", "--json"], jobs].concat(),
            );
            assert_eq!(run.code == 0, success, "{args:?}: {}{}", run.stdout, run.stderr);
            self.entries.last_mut().expect("case")["cli"]
                .as_array_mut()
                .expect("CLI reports")
                .push(json!(run.stdout));
        }
    }

    fn gallery(&mut self) {
        let dir = repo("examples/beginner");
        let file = "double_then_add_one.velme";
        let mut files = Files::new(&dir, file);
        files.lock = fs::read(dir.join("velme.lock")).expect("committed lock");
        assert_eq!(files.artifacts.len(), 3);
        let mut case = Case::new(&files, file, "Main", r#"{"x":4}"#);
        if std::env::var_os("VELME_GALLERY_ONLY").is_some() {
            case.header.as_object_mut().expect("header").remove("probe");
        }
        for (name, command) in [("gallery-trace", "trace"), ("gallery", "run")] {
            case.header["trace"] = json!(command == "trace");
            self.add(name, &case, "");
            self.cli(&dir, &[command, file, "--goal", "Main", "--arg", "x=4"], true);
        }
    }

    fn pure(&mut self, dir: &Path, files: &Files) {
        let mut case = Case::new(files, PURE, "Loop", r#"{"xs":[3,1,2]}"#);
        case.header["probe"] = json!({"siblings":3});
        let report = self.add("loop", &case, "");
        self.cli(dir, &["trace", PURE, "--goal", "Loop", "--arg", "xs=[3,1,2]"], true);
        let root = &report["results"][0]["trace"]["goal"];
        assert_eq!(root["value"], json!([3, 1, 2]));
        assert_eq!(root["fuel"], 8);
        for (i, x) in [3, 1, 2].into_iter().enumerate() {
            let call = &root["calls"][i];
            assert_eq!(call["index"], i);
            assert_eq!(call["run"]["value"], x);
            assert_eq!(call["run"]["fuel"], 1);
            assert_eq!(call["wave"], root["calls"][0]["wave"]);
        }
        // Finding 6: charge membership traversal at both list levels and every predicate.
        let mut membership = Case::new(files, PURE, "Membership", r#"{"xs":[[1,2],[3]]}"#);
        let checked = self.add("membership", &membership, "");
        let fuel = checked["results"][0]["trace"]["goal"]["fuel"]
            .as_u64()
            .expect("membership fuel");
        assert_eq!(fuel, 19);
        self.cli(
            dir,
            &["trace", PURE, "--goal", "Membership", "--arg", "xs=[[1,2],[3]]"],
            true,
        );
        membership.header["probe"] = json!({"fuel":fuel-1});
        self.add("membership-cap", &membership, "VL0611");
        membership.header["probe"] = json!({"fuel":fuel});
        self.add("membership-at", &membership, "");
        membership.header["probe"] = json!({});
        membership.input = r#"{"xs":[[1,2],[0]]}"#.into();
        self.add("membership-invalid", &membership, "VL0902");
        self.cli(
            dir,
            &["trace", PURE, "--goal", "Membership", "--arg", "xs=[[1,2],[0]]"],
            false,
        );
        let mut fail = Case::new(files, PURE, "Fail", r#"{"x":0}"#);
        for reverse in [false, true] {
            fail.header["probe"] = json!({"siblings":2,"reverse":reverse});
            let result = self.add(if reverse { "fail-reverse" } else { "fail" }, &fail, "VL0602");
            self.cli(dir, &["trace", PURE, "--goal", "Fail", "--arg", "x=0"], false);
            // Finding 5: primary and secondary must be distinguishable in either schedule.
            let diagnostic = &result["results"][0]["diagnostics"][0];
            assert_eq!(
                diagnostic["message"],
                "`Fail` failed because `Divide` failed: `Divide` tried to divide 1 by 0, which has no answer."
            );
            assert_eq!(
                diagnostic["notes"],
                json!([
                    "`Fail` also failed because `Other` failed: `Other` tried to divide 2 by 0, which has no answer. [VL0602]"
                ])
            );
            let calls = &result["results"][0]["trace"]["goal"]["calls"];
            for i in 0..2 {
                assert_eq!(calls[i]["run"]["failure"]["code"], "VL0602");
            }
        }
        // p7b_g8_9_competing_caps: compare both raw cap orders to both native job settings.
        let mut caps = Case::new(files, PURE, "Caps", r#"{"x":10}"#);
        for reverse in [false, true] {
            caps.header["probe"] = json!({"siblings":2,"reverse":reverse,"retained":1,"fuel":2});
            let value = self.with_runtime(dir, if reverse { "cap-reverse" } else { "cap" }, &caps, "VL0611");
            let trace = &value["results"][0]["trace"];
            assert_eq!(trace["stopped"], true);
            assert_eq!(
                trace["stopped_by"],
                if reverse {
                    "max_run_fuel"
                } else {
                    "max_run_output_bytes"
                },
                "{trace}"
            );
            assert_eq!(trace["goal"]["calls"], json!([]));
            assert_eq!(trace["goal"]["checks"], json!([]));
            assert!(value["results"][0].get("calls").is_none());
        }
        let decimal = "-12345678901234567890.12345678";
        let exact = Case::new(files, PURE, "Identity", &format!(r#"{{"x":{decimal}}}"#));
        let result = self.add("decimal", &exact, "");
        assert_eq!(result["results"][0]["result"].to_string(), decimal);
        self.cli(
            dir,
            &["trace", PURE, "--goal", "Identity", "--arg", &format!("x={decimal}")],
            true,
        );
        let mut day = Case::new(files, PURE, "Day", "{}");
        for (name, ms, date) in [
            ("eve", MIDNIGHT - 1, "2023-12-31"),
            ("midnight", MIDNIGHT, "2024-01-01"),
        ] {
            day.utc = ms;
            let report = self.add(name, &day, "");
            assert_eq!(report["results"][0]["result"], date);
            assert_eq!(report["results"][0]["trace"]["now_ms"], ms);
        }
        case.header["probe"] = json!({"timeout":true});
        let timeout = self.add("timeout", &case, "VL0603");
        assert_eq!(timeout["results"][0]["trace"]["reproducible"], false);
    }
}

#[test]
fn frame_rejects_truncated_extra_and_oversize_sections() {
    use velme_web::HostTag::{BrowserResourceLimit, MalformedProtocol};
    let execute = |bytes: &[u8]| {
        velme_web::execute_frame(
            &build_id(),
            bytes,
            Arc::new(Fixed),
            RunSnapshot {
                now_ms: MIDNIGHT,
                seed: MAX_SEED,
            },
        )
    };
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("project");
    let files = dossier(dir.path());
    let mut frame = Case::new(&files, PURE, "Identity", r#"{"x":42}"#).frame();
    assert!(execute(&frame).is_ok());
    for length in [0, 3, 4, frame.len() - 1] {
        assert_eq!(execute(&frame[..length]), Err(MalformedProtocol));
    }
    frame.push(0);
    assert_eq!(execute(&frame), Err(MalformedProtocol));
    let mut header = 65_537_u32.to_le_bytes().to_vec();
    header.resize(4 + 65_537, 0);
    assert_eq!(execute(&header), Err(BrowserResourceLimit));
}

#[test]
fn p7b_g8_5_fitting_stop() {
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch project");
    let files = dossier(scratch.path());
    let mut case = Case::new(&files, PURE, "Identity", r#"{"x":1}"#);
    let mut fits = |live| {
        case.header["probe"] = json!({"timeout":true,"live":live,"unchanged":true});
        let snapshot = RunSnapshot {
            now_ms: MIDNIGHT,
            seed: MAX_SEED,
        };
        match velme_web::execute_frame(&build_id(), &case.frame(), Arc::new(Expiring::default()), snapshot) {
            Err(tag) => {
                assert_eq!(tag.as_str(), LIMIT);
                false
            }
            Ok(bytes) => {
                let mut reply = bytes.as_slice();
                let report = serde_json::from_slice(take_section(&mut reply)).expect("report");
                assert_eq!(codes(&report), ["VL0603"]);
                assert!(reply.is_empty());
                true
            }
        }
    };
    let (mut low, mut high) = (1, 128 * 1024 * 1024);
    for _ in 0..27 {
        let mid = (low + high) / 2;
        if fits(mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    assert_eq!(high, low + 1);
    assert!(!fits(low));
    assert!(fits(high));
}

#[test]
fn p7b_g8_r4_failing_gallery_fixture() {
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("gallery fixture");
    let dir = std::env::var_os("VELME_DOSSIER")
        .map(PathBuf::from)
        .unwrap_or_else(|| scratch.path().to_owned())
        .join("failing-gallery");
    fs::create_dir(&dir).expect("fresh gallery fixture");
    let file = "double_then_add_one.velme";
    let original = repo("examples/beginner");
    let source = format!("{}\n        - Main(5) == 12\n", read(&original.join(file)));
    fs::write(dir.join(file), &source).expect("gallery source");
    let program = program(&source);
    let pinned = Files::new(&original, file);
    for (_, bytes) in pinned.artifacts {
        let artifact: Value = serde_json::from_slice(&bytes).expect("pinned artifact");
        install(&dir, file, &program, &artifact["ir"].to_string());
    }
    let files = Files::new(&dir, file);
    let mut case = Case::new(&files, file, "Main", r#"{"x":4}"#);
    case.header.as_object_mut().expect("header").remove("probe");
    let mut cases = Cases {
        out: dir,
        entries: vec![],
    };
    for (name, trace) in [("gallery", false), ("gallery-trace", true)] {
        case.header["trace"] = json!(trace);
        assert_eq!(cases.add(name, &case, "")["results"][0]["result"], 9);
    }
}

#[test]
fn p7b_g8_r1_repeated_gate_condition() {
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch dossier");
    Cases {
        out: scratch.path().to_owned(),
        entries: vec![],
    }
    .repeated_gate_condition();
}

#[test]
fn p7b_g8_2_long_identifier_loop() {
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch dossier");
    Cases {
        out: scratch.path().to_owned(),
        entries: vec![],
    }
    .p7b_g8_2_long_identifier_loop();
}

#[test]
fn native_dossier() {
    let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("scratch project");
    let dir = scratch.path().to_owned();
    let out = std::env::var_os("VELME_DOSSIER")
        .map(PathBuf::from)
        .unwrap_or_else(|| dir.clone());
    let mut cases = Cases { out, entries: vec![] };
    cases.gallery();
    if std::env::var_os("VELME_GALLERY_ONLY").is_none() {
        let mut effects = effect_project_in(dir.clone());
        let config = b"[effects]\nclock = true\nrandom = true\nread = [\"data\"]\nwrite = [\"data\"]\nfetch = [\"rates.example\"]\n[effects.record]\nread = \"full\"\n[effects.send]\nevents = { origin = \"https://api.example.net\", path = \"/events\", methods = [\"POST\"] }\n";
        fs::write(dir.join("velme.toml"), config).expect("grants");
        effects.config = Some(config.to_vec());
        let files = dossier(&dir);
        cases.pure(&dir, &files);
        cases.list_files_reasons();
        cases.read_reasons();
        cases.effects(&dir, &effects);
        cases.resources(&files, &effects);
        cases.p7b_g8_2_long_identifier_loop();
        cases.repeated_gate_condition();
    }
    fs::write(
        cases.out.join("cases.json"),
        serde_json::to_vec(&cases.entries).expect("cases"),
    )
    .expect("write dossier");
}

#[test]
fn p9d3_r2_f2_denied_read_attempt_and_read_reason_parity() {
    let out = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("case output");
    Cases {
        out: out.path().to_owned(),
        entries: vec![],
    }
    .read_reasons();
}

#[test]
fn ac_run_67_p7b_g8_9_list_files_reason_parity() {
    let out = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("case output");
    Cases {
        out: out.path().to_owned(),
        entries: vec![],
    }
    .list_files_reasons();
}

impl Cases {
    fn read_reasons(&mut self) {
        let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("read project");
        let dir = scratch.path();
        let mut files = effect_project_in(dir.to_owned());
        files.config = Some(b"[effects]\nread = [\"data\"]\n[effects.limits]\nread_max_bytes = 4\n".to_vec());
        let denied = Case::new(&files, EFFECT_FILE, "Read", r#"{"path":"data/../velme.toml"}"#);
        let report = self.add("read-denied", &denied, "VL0803");
        let trust = &report["results"][0]["trust"];
        assert_eq!(trust["effects"], json!(["read_text:live"]));
        assert_eq!(trust["grants"], json!([]));
        // Path diagnostics differ between the virtual and native filesystems.
        for text in native::reports(dir, &denied) {
            let native: Value = serde_json::from_str(&text).expect("native report");
            assert_eq!(codes(&native), ["VL0803"]);
            assert_eq!(&native["results"][0]["trust"], trust);
        }
        for (name, path, reason) in [
            ("read-limit", "data/sub/file", "it's bigger than `read_max_bytes` (4 B)"),
            (
                "read-directory",
                "data/sub",
                "it isn't a regular file (only regular files are read, never a FIFO, device, socket or directory)",
            ),
            ("read-root", "data", "it's a directory, not a file"),
        ] {
            let input = json!({"path":path}).to_string();
            let mut case = Case::new(&files, EFFECT_FILE, "Read", &input);
            case.store.push(("data/sub/file".into(), "12345".into()));
            let report = self.with_runtime(dir, name, &case, "VL0608");
            assert_eq!(
                report["results"][0]["diagnostics"][0]["message"],
                format!("`Read` couldn't read `{path}`: {reason}.")
            );
        }
    }

    fn list_files_reasons(&mut self) {
        let scratch = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).expect("list project");
        let dir = scratch.path();
        let mut files = effect_project_in(dir.to_owned());
        files.config = Some(
            br#"[effects]
read = ["data"]
[effects.limits]
read_max_bytes = 4
"#
            .to_vec(),
        );
        for (name, path, reason) in [
            ("list-file", "data/entry", "it isn't a directory"),
            ("list-missing", "data/missing", "it doesn't exist"),
            ("list-below-file", "data/entry/child", "it isn't a directory"),
            (
                "list-name-limit",
                "data",
                "its file names together are bigger than `read_max_bytes` (4 B)",
            ),
        ] {
            let input = json!({"path":path}).to_string();
            let mut scan = Case::new(&files, EFFECT_FILE, "Scan", &input);
            scan.store.push(("data/entry".into(), "old".into()));
            let report = self.with_runtime(dir, name, &scan, "VL0608");
            assert_eq!(
                report["results"][0]["diagnostics"][0]["message"],
                format!("`Scan` couldn't list `{path}`: {reason}.")
            );
        }
    }

    fn effects(&mut self, dir: &Path, files: &Files) {
        let make = |goal, input| Case::new(files, EFFECT_FILE, goal, input);
        let url = json!({"url":FIXTURE_URL}).to_string();
        let mut fetch = make("Fetch", &url);
        fetch.fixtures.push(Fixture {
            url: FIXTURE_URL,
            body: "hello".into(),
            headers: vec![],
        });
        let hit = self.add("hit", &fetch, "");
        assert_eq!(hit["results"][0]["result"]["body"], "hello");
        fetch.input = json!({"url":"https://rates.example/?a=2&a=1&b=3"}).to_string();
        let miss = self.add("miss", &fetch, "VL0608");
        for value in [hit, miss] {
            let event = &value["results"][0]["trace"]["goal"]["effects"][0];
            assert_eq!(event["ordinal"], 0);
            assert_eq!(event["op"], "fetch");
        }
        // Finding 2: escaped UTF-8, large payloads and duplicate headers never enter the control JSON.
        let body = format!("{{\"x\":4}}\n{}", "a".repeat(66_000));
        fetch.input = url.clone();
        fetch.fixtures[0].body = body.clone();
        fetch.fixtures[0].headers = vec![("X-Test", "first"), ("X-Test", "second")];
        let response = self.add("fixture-headers", &fetch, "");
        assert_eq!(response["results"][0]["result"]["body"], body);
        assert_eq!(
            response["results"][0]["result"]["headers"],
            json!([
            {"name":"x-test","value":"first"},{"name":"x-test","value":"second"}])
        );
        let time = self.add("seed", &make("Time", "{}"), "");
        assert_eq!(time["results"][0]["trace"]["run_seed"], MAX_SEED);
        assert_eq!(time["results"][0]["result"][0], MIDNIGHT);
        assert_eq!(time["results"][0]["result"][1], 5_375_747_021_687_364_947_u64);

        // Finding 7: clock consumes ordinal zero without recording an event.
        let mut pair = make("ReadPair", r#"{"first":"data/z","second":"data/a"}"#);
        pair.store = vec![("data/z".into(), "last".into()), ("data/a".into(), "first".into())];
        let ordered = self.add("ordered-effects", &pair, "");
        let events = &ordered["results"][0]["trace"]["goal"]["effects"];
        assert_eq!(ordered["results"][0]["result"], json!(["last", "first"]));
        assert_eq!(events.as_array().expect("events").len(), 2);
        for (i, path) in ["data/z", "data/a"].into_iter().enumerate() {
            assert_eq!(events[i]["ordinal"], i + 1);
            assert_eq!(events[i]["op"], "read_text");
            assert_eq!(events[i]["args"][0]["value"], path);
        }
        // p7b_g8_9_staged_rollback: verify both import orders after the second call fails.
        let mut rollback = make("Rollback", r#"{"path":"data/z","text":"bad"}"#);
        rollback.store.push(("data/z".into(), "old".into()));
        rollback.header["probe"] = json!({"unchanged":true});
        let failed = self.with_runtime(dir, "rollback", &rollback, "VL0608");
        assert_eq!(failed["results"][0]["calls"][0]["status"], "ok");
        assert!(failed["results"][0].get("saved").is_none());
        // Finding 9: rollback is independent of the incoming file order.
        rollback.store.push(("data/a".into(), "unchanged".into()));
        self.with_runtime(dir, "reverse-import", &rollback, "VL0608");
        rollback.store.reverse();
        self.with_runtime(dir, "forward-import", &rollback, "VL0608");
        // p7b_g8_9_preview: the native prefix includes the refused immediate request.
        let mut preview = make("Ordered", r#"{"label":"events","body":"{}"}"#);
        preview.header["trace"] = json!(false);
        preview.header["preview"] = json!(true);
        preview.header["probe"] = json!({"unchanged":true});
        let result = self.with_runtime(dir, "preview", &preview, "VL0805");
        let log = &result["results"][0]["outbound_preview"];
        assert_eq!(log["incomplete"], true);
        let requests = log["requests"].as_array().expect("prepared prefix");
        assert_eq!(requests.len(), 2);
        for (i, (mode, step)) in [("staged", "first"), ("immediate", "second")].into_iter().enumerate() {
            assert_eq!(requests[i]["mode"], mode);
            assert_eq!(requests[i]["encounter_index"], i);
            assert_eq!(requests[i]["invocation"][0], step);
            assert_eq!(requests[i]["ordinal"], 0);
        }

        fs::create_dir_all(dir.join("data")).expect("data directory");
        fs::write(dir.join("data/item"), "recorded").expect("live input");
        let record = velme(
            dir,
            &[
                "run",
                EFFECT_FILE,
                "--goal",
                "Read",
                "--arg",
                r#"path="data/item""#,
                "--allow-effects",
                "--locked",
                "--record",
                "record.json",
                "--json",
            ],
        );
        assert_eq!(record.code, 0, "{}{}", record.stdout, record.stderr);
        fs::write(dir.join("data/item"), "changed").expect("distinguish replay from live");
        let mut read = make("Read", r#"{"path":"data/item"}"#);
        read.header["probe"] = json!({"replay":true});
        let record: Value = serde_json::from_slice(&fs::read(dir.join("record.json")).expect("record")).expect("JSON");
        let event = &record["events"][0];
        assert_eq!(event["op"], "read_text");
        let path = event["args"][0]["value"].as_str().expect("recorded path");
        let contents = event["result"].as_str().expect("recorded text");
        read.store.push((path.into(), contents.into()));
        let value = self.add("replay", &read, "");
        assert_eq!(value["results"][0]["result"], "recorded");
        self.cli(dir, &["trace", EFFECT_FILE, "--replay", "record.json"], true);
    }

    fn resources(&mut self, files: &Files, effects: &Files) {
        let mut case = Case::new(files, PURE, "Identity", r#"{"x":42}"#);
        let base = self.add("base", &case, "");
        let report_bytes = self.entries.last().expect("base")["adapter"]
            .as_str()
            .expect("report")
            .len();
        let fuel = base["results"][0]["trace"]["goal"]["fuel"].as_u64().expect("fuel");
        case.header["probe"] = json!({"counter":1_u64<<32});
        let wide = self.add("wide", &case, "");
        assert_eq!(wide["results"][0]["trace"]["goal"]["fuel"], (1_u64 << 32) + fuel);
        for bytes in [0, 1, 2, 3] {
            case.header["probe"] = json!({"retained":bytes});
            self.add(
                &format!("retained-{bytes}"),
                &case,
                if bytes < 2 { "VL0611" } else { "" },
            );
        }
        for bytes in [0, 3, 4, 5] {
            case.header["probe"] = json!({"trace":bytes});
            let value = self.add(&format!("trace-{bytes}"), &case, "");
            let goal = &value["results"][0]["trace"]["goal"];
            assert_eq!(goal["truncated"] == true, bytes < 4);
            assert_eq!(goal["inputs"][0]["truncated"] == true, bytes < 2);
        }
        for bytes in [0, report_bytes - 1, report_bytes, report_bytes + 1] {
            case.header["probe"] = json!({"report":bytes});
            self.add(
                &format!("report-{bytes}"),
                &case,
                if bytes < report_bytes { LIMIT } else { "" },
            );
        }
        case.header["probe"] = json!({"live":1});
        self.add("tiny-live", &case, LIMIT);
        case.header["probe"] = json!({});
        case.input = "[".into();
        self.add("tiny-decode", &case, "VL0902");
        for depth in [127, 128, 129] {
            case.input = format!("{}0{}", "[".repeat(depth), "]".repeat(depth));
            self.add(
                &format!("decode-{depth}"),
                &case,
                if depth > 128 { LIMIT } else { "VL0902" },
            );
        }
        // Finding 8: no frame overrides for the real 128-frame limit.
        for (depth, goal) in [(127, "Below"), (128, "At"), (129, "Above")] {
            let deep = Case::new(files, PURE, goal, "{}");
            let run = self.add(&format!("depth-{depth}"), &deep, if depth > 128 { LIMIT } else { "" });
            if depth <= 128 {
                assert_eq!(run["results"][0]["result"], 0);
                assert_eq!(run["results"][0]["trace"]["goal"]["fuel"], depth);
            }
        }
        let mut stack = Case::new(files, PURE, "Divide", r#"{"x":2}"#);
        for frames in 0..=3 {
            stack.header["probe"] = json!({"frames":frames});
            self.add(&format!("stack-{frames}"), &stack, if frames < 2 { LIMIT } else { "" });
        }

        // Finding 1: the reply must carry the committed text into a fresh Worker.
        let mut snapshot = Case::new(effects, EFFECT_FILE, "Snapshot", r#"{"path":"data/new","text":"ok"}"#);
        snapshot.store = vec![("data/z".into(), "unchanged".into()), ("data/new".into(), "old".into())];
        let saved = self.add("snapshot", &snapshot, "");
        assert_eq!(saved["results"][0]["saved"], json!([{"path":"data/new"}]));
        let changes = &self.entries.last().expect("snapshot")["changes"];
        assert_eq!(changes, &json!([["data/new", "ok"]]));
        let mut read = Case::new(effects, EFFECT_FILE, "Read", r#"{"path":"data/new"}"#);
        read.store = serde_json::from_value(changes.clone()).expect("published files");
        let published = self.add("read-back", &read, "");
        assert_eq!(published["results"][0]["result"], "ok");

        let mut put = Case::new(effects, EFFECT_FILE, "Put", r#"{"path":"data/new","text":"ok"}"#);
        self.add("tiny-merge", &put, "");
        for count in 998..=1000 {
            put.store = (0..count).map(|i| (format!("data/{i}"), String::new())).collect();
            self.add(&format!("files-{count}"), &put, if count == 1000 { LIMIT } else { "" });
        }
        // Replace one byte with two. The merge must subtract the old file first.
        for spare in [2, 1, 0] {
            put.store = vec![
                ("data/new".into(), "x".into()),
                ("data/z".into(), "x".repeat(16 * 1024 * 1024 - 1 - spare)),
            ];
            self.add(&format!("merge-{spare}"), &put, if spare == 0 { LIMIT } else { "" });
        }
    }
}

fn build_id() -> String {
    std::env::var("VELME_BROWSER_RELEASE").unwrap_or_else(|_| velme_web::RELEASE.to_owned())
}
