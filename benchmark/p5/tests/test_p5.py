"""P5 step 2b: offline filesystem harness regressions (no live provider)."""
import importlib.util
import json
import shutil
import subprocess
import sys
from pathlib import Path
from types import SimpleNamespace
from urllib.error import HTTPError, URLError
from urllib.request import urlopen

import pytest

P5 = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(P5))
from casefs import materialize, snapshot
from fixture_http import FixtureServer
from generate import generate, write
from harness import HERE, NAMES, ROOT, cases, clean_env, module, p1, program

scorer = module(P5 / "score.py", "p5_test_score")
b2runner = module(P5 / "run_b2.py", "p5_test_b2")
velmerunner = module(P5 / "run_velme.py", "p5_test_velme")


def test_p5_2b_casefs_round_trip_empty_dirs_and_preexisting_output(tmp_path):
    files = {"data/input.txt": "a\r\nb\nλ\n", "empty/": "", "out/empty/": "", "out/old.txt": "old\n"}
    materialize({"files": files}, tmp_path)
    assert snapshot(tmp_path, "") == files
    assert snapshot(tmp_path) == {key: value for key, value in files.items() if key.startswith("out/")}
    materialize({"files": {"out/old.txt": "new\n"}}, tmp_path)
    assert snapshot(tmp_path)["out/old.txt"] == "new\n"


@pytest.mark.parametrize("path", ["../escape", "/escape", "a/../../escape"])
def test_p5_2b_casefs_rejects_escape(tmp_path, path):
    with pytest.raises(ValueError):
        materialize({"files": {path: "x"}}, tmp_path)


def test_p5_2b_fixture_routes_duplicate_requests_errors_and_refusal():
    inputs = [dict(id="one", http=dict(status=200, body='{"rate":1.01}')),
              dict(id="bad", http=dict(status=500, body="bad")), dict(id="refused", http=None)]
    with FixtureServer(inputs) as server:
        for _ in range(2):
            with urlopen(server.url(inputs[0]), timeout=2) as response:
                assert response.status == 200
                assert response.read() == b'{"rate":1.01}'
        with pytest.raises(HTTPError) as failure:
            urlopen(server.url(inputs[1]), timeout=2)
        assert failure.value.code == 500
        with pytest.raises(URLError):
            urlopen(server.url(inputs[2]), timeout=2)
        with pytest.raises(HTTPError) as missing:
            urlopen(server.url(inputs[0]).replace("/case/one/", "/case/missing/"), timeout=2)
        assert missing.value.code == 404
        assert len(server.requests) == 4


def test_p5_2b_tree_outcome_and_harness_error_mismatches():
    expected = dict(outcome="ok", files={"out/a.txt": "a\n"})
    assert scorer.score_case(dict(output=expected, error=None), expected)
    for output in [dict(outcome="error", files=expected["files"]), dict(outcome="ok", files={}),
                   dict(outcome="ok", files={"out/a.txt": "a"}),
                   dict(outcome="ok", files={**expected["files"], "out/stale.txt": ""})]:
        assert not scorer.score_case(dict(output=output, error=None), expected)
    assert not scorer.score_case(dict(output=expected, error="timeout"), expected)
    assert not scorer.score_case(None, expected)


@pytest.mark.parametrize("name", NAMES)
def test_p5_2b_committed_cases_reproduce_bytes_and_oracle(name, tmp_path):
    write(name, tmp_path)
    for filename in ("inputs.jsonl", "kinds.jsonl", "expected.jsonl"):
        assert (tmp_path / filename).read_bytes() == (HERE / name / "heldout" / filename).read_bytes()
    generated = generate(name)
    assert len(generated["inputs.jsonl"]) == 100
    assert sum(row["kind"] == "boundary" for row in generated["kinds.jsonl"]) == 60
    assert len({row["id"] for row in generated["inputs.jsonl"]}) == 100
    assert all(sum(len(text) for text in row["files"].values()) < 15000 for row in generated["inputs.jsonl"])


def probe_case(name):
    probe = ROOT / "examples/probe" / name
    files = {}
    for directory in ("data", "invoices", "bom"):
        if (probe / directory).exists():
            files.update(snapshot(probe, directory))
    args = {"today": "2026-02-20"} if name == "renewals" else {"threshold": "1.06"} if name == "price_alert" else {}
    http = dict(status=200, body=(probe / "fixture/latest.json").read_text()) if name == "price_alert" else None
    return dict(id="probe", files=files, args=args, http=http)


@pytest.mark.parametrize("name", NAMES)
def test_p5_2b_oracle_reproduces_probe_fixture(name):
    oracle = module(HERE / name / "oracle.py", f"p5_fixture_oracle_{name}")
    expected = snapshot(ROOT / "examples/probe" / name, "expected")
    expected = {"out/" + key.removeprefix("expected/"): value for key, value in expected.items()}
    assert oracle.decide(probe_case(name)) == dict(outcome="ok", files=expected)


@pytest.mark.parametrize("name", NAMES)
def test_p5_2b_descriptors_visible_examples_and_reference(name):
    descriptor = program(name)
    assert descriptor["compare"] == "tree"
    assert (ROOT / descriptor["probe"] / descriptor["source"]).is_file()
    oracle = module(HERE / name / "oracle.py", f"p5_visible_oracle_{name}")
    examples = json.loads((HERE / name / "examples.json").read_text())
    for example in examples:
        if "files" in example:
            assert oracle.decide(example) == example["expected"]
    reference = module(HERE / name / "reference.py", f"p5_visible_reference_{name}")
    assert reference.decide(probe_case(name)) == oracle.decide(probe_case(name))
    prompt = b2runner.build_system(name)
    assert (HERE / name / "requirements.md").read_text() in prompt
    assert (HERE / name / "signatures.py").read_text() in prompt
    assert (HERE / name / "examples.json").read_text() in prompt
    assert "heldout" not in prompt and "reference.py" not in prompt


def test_p5_2b_failed_build_scores_zero_and_cache_accounting(tmp_path):
    expected = cases("expenses", "expected.jsonl")
    rows = [dict(id=row["id"], output={key: row[key] for key in ("outcome", "files")}, error=None) for row in expected]
    meta = dict(program="expenses", arm="velme", model="claude-haiku-5-5", trial=1, build_ok=False,
                calls=1, tokens_in=100, tokens_out=20, cache_read=1000, cache_write=200, wall_s=1)
    p1.write_trial(tmp_path, rows, meta)
    scored = scorer.score_trial(tmp_path)
    assert scored["passed"] == 0 and len(scored["failures"]) == 100
    assert scored["cost_usd"] == p1.cost(meta, meta["model"])
    assert scored["cost_uncached_usd"] == p1.cost_uncached(meta, meta["model"])


def test_p5_2b_b2_subprocess_cwd_exception_timeout_and_no_credentials(monkeypatch):
    monkeypatch.setenv("ANTHROPIC_API_KEY", "test-secret")
    descriptor = program("expenses")
    inputs = [dict(id="one", files={"out/keep.txt": "keep"}, args={}, http=None)]
    source = ('from pathlib import Path\nimport os\ndef run():\n'
              '    assert "ANTHROPIC_API_KEY" not in os.environ\n'
              '    Path("out/new.txt").write_text("new")\n')
    row = b2runner.run_heldout(descriptor, source, inputs=inputs)[0]
    assert row["output"] == dict(outcome="ok", files={"out/keep.txt": "keep", "out/new.txt": "new"})
    row = b2runner.run_heldout(descriptor, "def run():\n    raise ValueError('bad')\n", inputs=inputs)[0]
    assert row["output"] == dict(outcome="error", files={"out/keep.txt": "keep"})
    row = b2runner.run_heldout(descriptor, "def run():\n    while True: pass\n", timeout=.1, inputs=inputs)[0]
    assert row["output"] is None and row["error"] == "TimeoutExpired"


def test_p5_2b_b2_decimal_and_local_http():
    descriptor = program("price_alert")
    inputs = [dict(id="one", files={}, args={"threshold": "1.0600"}, http=dict(status=200, body="answer"))]
    source = ('from pathlib import Path\nfrom decimal import Decimal\nfrom urllib.request import urlopen\n'
              'def run(url, threshold):\n    assert isinstance(threshold, Decimal)\n'
              '    with urlopen(url, timeout=2) as response:\n        body = response.read().decode()\n'
              '    Path("out").mkdir()\n    Path("out/alert.txt").write_text(body + str(threshold))\n')
    row = b2runner.run_heldout(descriptor, source, inputs=inputs)[0]
    assert row["output"] == dict(outcome="ok", files={"out/alert.txt": "answer1.0600"})


def test_p5_2b_fake_model_retries_at_most_three_fixes(tmp_path):
    for round_ in range(1, 5):
        (tmp_path / f"reply-{round_}.txt").write_text("```python\ndef run(): pass\n```\n```python\ndef test_bad(): assert False\n```\n")
    args = SimpleNamespace(fake_reply=tmp_path, model="offline", no_prompt_cache=False)
    solution, tests, passed, usage, last = b2runner.model_loop(args, program("expenses"), "offline")
    assert not passed and usage["calls"] == 4 and usage["tokens_in"] == 0
    (tmp_path / "reply-1.txt").write_text("```python\ndef run(): pass\n```\n```python\ndef test_ok(): assert True\n```\n")
    assert b2runner.model_loop(args, program("expenses"), "offline")[3]["calls"] == 1


def test_p5_2b_velme_case_command_grants_and_fresh_dirs(tmp_path, monkeypatch):
    project = tmp_path / "project"
    project.mkdir()
    (project / "velme.toml").write_text('[effects]\nfetch = ["127.0.0.1:8080"]\nwrite = ["out"]\n')
    inputs = [dict(id="one", files={}, args={"threshold": "1.06"}, http=None)]
    args = SimpleNamespace(velme=Path("/fake/velme"), timeout=2)

    def fake_run(command, cwd, **kwargs):
        assert command[1:3] == ["run", "price_alert.velme"]
        assert "--locked" in command and "--allow-effects" in command
        url = next(value for value in command if value.startswith("url="))
        assert "/case/one/" in url
        assert "8080" not in (cwd / "velme.toml").read_text()
        assert "threshold=1.06" in command
        assert not (cwd / "out").exists()
        return subprocess.CompletedProcess(command, 3, json.dumps({"diagnostics": [], "results": [{"goal": "RateAlert", "diagnostics": [{"code": "VL0608", "severity": "error"}]}]}), "")

    monkeypatch.setattr(velmerunner.subprocess, "run", fake_run)
    with FixtureServer(inputs) as server:
        row = velmerunner.run_case(args, program("price_alert"), inputs[0], project, tmp_path, server, bearer=None)
    assert row["output"] == dict(outcome="error", files={})


@pytest.mark.parametrize("build_ok", [True, False])
def test_p5_2b_velme_trial_build_is_fresh_and_failed_build_has_all_rows(tmp_path, monkeypatch, build_ok):
    probe = tmp_path / "probe"
    probe.mkdir()
    for filename, text in [("expenses.velme", "source"), ("velme.toml", '[effects]\nwrite = ["out"]\n'),
                           ("velme.lock", "must not copy"), ("fixture.txt", "must not copy")]:
        (probe / filename).write_text(text)
    inputs = [dict(id=str(i), files={"out/old.txt": "old"}, args={}, http=None) for i in range(2)]
    descriptor = dict(program("expenses"), probe=str(probe))
    args = SimpleNamespace(velme=Path("/fake/velme"), timeout=2, build_timeout=2, model="offline", out=tmp_path / "runs",
                           probe_lock=False, jobs=1, no_prompt_cache=False, reply_format=None, record=False)
    monkeypatch.setattr(velmerunner, "cases", lambda _: inputs)
    monkeypatch.setenv("ANTHROPIC_API_KEY", "test-key")
    invoked = []

    def fake_run(command, cwd, env, **kwargs):
        invoked.append(command[1])
        if command[1] == "build":
            assert not (cwd / "velme.lock").exists()
            assert not (cwd / "fixture.txt").exists()
            assert env["ANTHROPIC_API_KEY"] == "test-key"
            if build_ok:
                (cwd / "velme.lock").write_text("fresh lock")
                (cwd / ".velme/artifacts").mkdir(parents=True)
                (cwd / ".velme/artifacts/body.json").write_text("artifact")
            return subprocess.CompletedProcess(command, 0 if build_ok else 1, "build result", "")
        assert "ANTHROPIC_API_KEY" not in env
        assert (cwd / "velme.lock").read_text() == "fresh lock"
        assert (cwd / ".velme/artifacts/body.json").read_text() == "artifact"
        assert (cwd / "out/old.txt").read_text() == "old"
        (cwd / "out/old.txt").write_text("new")
        return subprocess.CompletedProcess(command, 0, "", "")

    monkeypatch.setattr(velmerunner.subprocess, "run", fake_run)
    rows, meta = velmerunner.trial(args, descriptor, 1)
    assert meta["build_ok"] is build_ok
    retained = args.out / "expenses/velme/offline/trial-1/build/.velme/artifacts/body.json"
    assert retained.exists() is build_ok
    if build_ok:
        assert retained.read_text() == "artifact"
    assert len(rows) == 2
    assert invoked == (["build", "run", "run"] if build_ok else ["build"])
    expected = dict(outcome="ok", files={"out/old.txt": "new"}) if build_ok else None
    assert all(row["output"] == expected for row in rows)
    # Repeating a trial into the same output directory replaces the retained store safely.
    repeated_rows, repeated_meta = velmerunner.trial(args, descriptor, 1)
    assert repeated_rows == rows
    assert repeated_meta["build_ok"] is build_ok
    if build_ok:
        assert retained.read_text() == "artifact"
        # Finding 4: a failed rebuild must discard the previous successful lock and store.
        build_ok = False
        failed_rows, failed_meta = velmerunner.trial(args, descriptor, 1)
        assert not failed_meta["build_ok"]
        assert all(row["output"] is None for row in failed_rows)
        assert not retained.exists()
        assert not (retained.parents[2] / "velme.lock").exists()


def test_p5_2b_reference_empty_invoice_creates_output_parent():
    reference = module(P5 / "invoices/reference.py", "p5_reference_empty_invoice")
    case = dict(files={"invoices/": ""}, args={}, http=None)
    assert reference.decide(case) == dict(outcome="ok", files={"out/summary.txt": "Total: 0\nAccepted: 0\nRejected: 0\n"})
    case["files"]["out/empty/"] = ""
    assert reference.decide(case) == dict(outcome="ok", files={
        "out/empty/": "", "out/summary.txt": "Total: 0\nAccepted: 0\nRejected: 0\n"})


def test_p5_2b_reference_snapshots_empty_directories_created_before_failure():
    from referencefs import execute
    namespace = {}
    exec('def main():\n    Path("out/new/empty").mkdir(parents=True)\n    raise ValueError("failed")\n', namespace)
    case = dict(files={"out/old.txt": "old"}, args={}, http=None)
    assert execute(namespace["main"], namespace, case, "expenses") == dict(
        outcome="error", files={"out/new/empty/": "", "out/old.txt": "old"})


def test_p5_fix1_empty_directory_markers_are_ignored_on_both_sides():
    expected = dict(outcome="ok", files={"out/ranking.txt": "", "out/expected/": ""})
    actual = dict(outcome="ok", files={"out/ranking.txt": "", "out/reports/": ""})
    assert scorer.score_case(dict(output=actual), expected)
    actual["files"]["out/reports/stale.txt"] = ""
    assert not scorer.score_case(dict(output=actual), expected)


@pytest.mark.parametrize("exit_code,code,goal_diagnostic,outcome", [
    (3, "VL0608", True, "error"), (3, "VL0602", True, "error"),
    (3, "VL0611", True, "error"), (4, "VL0702", True, "harness_error"),
    (2, "VL0503", True, "harness_error"), (1, "VL0301", False, "harness_error"),
    (64, "VL0902", False, "harness_error"), (70, "VL0607", True, "harness_error"),
    (3, "VL0802", False, "harness_error"), (3, "VL0803", True, "harness_error"),
    (3, "VL0605", False, "harness_error"),
])
def test_p5_fix1_run_diagnostics_distinguish_runtime_and_harness(exit_code, code, goal_diagnostic, outcome):
    diagnostic = dict(code=code, severity="error")
    envelope = dict(diagnostics=[] if goal_diagnostic else [diagnostic],
                    results=[dict(goal="InvoiceBatch", diagnostics=[diagnostic] if goal_diagnostic else [])])
    result = subprocess.CompletedProcess([], exit_code, json.dumps(envelope), "")
    actual = dict(outcome=velmerunner.run_outcome(result, "InvoiceBatch"), files={})
    assert actual["outcome"] == outcome
    assert scorer.score_case(dict(output=actual), dict(outcome="error", files={})) == (outcome == "error")


def test_p5_fix1_unparseable_execution_diagnostics_never_earn_error_credit():
    for stdout in ("refused", "{}", "[]", "null", '{"results": []}'):
        assert velmerunner.run_outcome(subprocess.CompletedProcess([], 3, stdout, ""), "Goal") == "harness_error"


def test_p5_fix1_lock_refusal_is_listed_separately_and_cannot_pass(tmp_path):
    trial = tmp_path / "invoices/velme/probe-lock/trial-1"
    trial.mkdir(parents=True)
    meta = dict(program="invoices", arm="velme", model="probe-lock", trial=1, build_ok=True)
    (trial / "meta.json").write_text(json.dumps(meta))
    expected = cases("invoices", "expected.jsonl")
    rows = [dict(id=case["id"], output={key: case[key] for key in ("outcome", "files")}) for case in expected]
    assert rows[0]["output"]["outcome"] == "error"
    rows[0]["output"]["outcome"] = "harness_error"
    (trial / "results.jsonl").write_text("".join(json.dumps(row) + "\n" for row in rows))
    text, records = scorer.report([tmp_path])
    assert records[0]["passed"] == 99
    assert records[0]["harness_errors"] == ["invoices-001"]
    assert "Harness errors by trial" in text and "invoices-001" in text


@pytest.mark.parametrize("name,ids", [
    ("expenses", ["003", "007"]), ("invoices", ["003", "034"]),
    ("price_alert", ["008", "010", "011", "014", "015", "016", "017", "034", "051", "058", "059", "060"]),
    ("bom_rollup", ["013", "014", "015", "019"]),
])
def test_p5_fix1_adjudicated_reference_behaviors(name, ids):
    reference = module(P5 / name / "reference.py", f"fix1_reference_{name}")
    expected = {row["id"]: row for row in cases(name, "expected.jsonl")}
    for case in cases(name):
        if case["id"].rsplit("-", 1)[1] in ids:
            assert scorer.score_case(dict(output=reference.decide(case)), expected[case["id"]]), case["id"]


def test_p5_fix1_invoice_days_are_never_fractional():
    for case in cases("invoices"):
        for path, text in case["files"].items():
            if path.startswith("invoices/") and path.endswith(".json"):
                try:
                    invoice = json.loads(text)
                except ValueError:
                    continue
                if isinstance(invoice, dict):
                    days = invoice.get("days")
                    if isinstance(days, (int, float)) and not isinstance(days, bool):
                        assert int(days) == days, case["id"]


@pytest.mark.parametrize("field,value", [("id", 1), ("parent", False), ("name", None),
                                         ("unit_cost", True), ("unit_cost", "2"),
                                         ("unit_cost", -1), ("quantity", False), ("quantity", "1")])
def test_p5_fix1_invalid_part_members_produce_empty_rollup(field, value):
    reference = module(P5 / "bom_rollup/reference.py", "fix1_invalid_parts")
    part = dict(id="a", parent="", name="A", unit_cost=1, quantity=1)
    part[field] = value
    case = dict(files={"bom/parts.json": json.dumps([part])}, args={}, http=None)
    assert reference.decide(case) == dict(outcome="ok", files={"out/rollup.txt": ""})


@pytest.mark.parametrize("member,value", [("base", False), ("base", 1), ("date", False),
                                          ("date", 1), ("usd", True), ("usd", False),
                                          ("usd", "1.05"), ("usd", None)])
def test_p5_fix1_quote_member_types_are_checked_including_booleans(member, value):
    reference = module(P5 / "price_alert/reference.py", "fix1_quote_types")
    body = dict(base="EUR", date="2026-03-01", rates={"USD": 1.05})
    if member == "usd":
        body["rates"]["USD"] = value
    else:
        body[member] = value
    assert reference.usable_quote(200, json.dumps(body)) is None


def test_p5_gate_f1_b2_glue_failure_is_harness_error():
    descriptor = program("price_alert")
    inputs = [dict(id="one", files={}, args={"threshold": "1.06"}, http=dict(status=200, body="{}"))]
    expected_error = dict(outcome="error", files={})
    bad = {"missing entry": "def other(url, threshold):\n    pass\n",
           "wrong parameter name": "def run(url, limit):\n    raise ValueError('would score as error')\n",
           "import failure": "def run(:\n"}
    for label, source in bad.items():
        row = b2runner.run_heldout(descriptor, source, inputs=inputs)[0]
        assert row["output"]["outcome"] == "harness_error", label
        assert not scorer.score_case(row, dict(expected_error, id="one")), label
    # An exception raised inside the call is still the solution's own error.
    row = b2runner.run_heldout(descriptor, f"def {descriptor['entry']}(url, threshold):\n    raise ValueError('bad')\n",
                               inputs=inputs)[0]
    assert row["output"]["outcome"] == "error"
    assert scorer.score_case(row, dict(expected_error, id="one"))


def test_p5_gate_f2_price_alert_boundary_covers_all_statuses():
    rows = cases("price_alert")
    kinds = {row["id"]: row["kind"] for row in cases("price_alert", "kinds.jsonl")}
    statuses = {row["http"]["status"] for row in rows if kinds[row["id"]] == "boundary" and row["http"]}
    assert statuses == {200, 404, 500, 201, 204, 301}


def test_p5_gate_f2_fixture_204_has_no_body_or_content_length():
    import http.client
    inputs = [dict(id="n", http=dict(status=204, body="{}")), dict(id="r", http=dict(status=301, body="{}"))]
    with FixtureServer(inputs) as server:
        for id_, status in (("n", 204), ("r", 301)):
            conn = http.client.HTTPConnection("127.0.0.1", server.server.server_port, timeout=5)
            conn.request("GET", f"/case/{id_}/latest")
            response = conn.getresponse()
            assert response.status == status
            assert response.getheader("Location") is None
            if status == 204:
                assert response.getheader("Content-Length") is None and response.read() == b""
            conn.close()


def test_p6m5_fuel_diagnostics_count_cases_once_and_ignore_unstructured_mentions(tmp_path):
    expected = cases("customer_totals", "expected.jsonl")
    rows = [dict(id=r["id"], output={k: r[k] for k in ("outcome", "files")}, error=None) for r in expected]
    rows[0]["diagnostic"] = json.dumps(dict(results=[dict(diagnostics=[dict(code="VL0601"), dict(code="VL0601")])])) + "\nbackend note"
    rows[1]["diagnostics"] = [dict(code="VL0601")]
    rows[2]["diagnostic"] = json.dumps(dict(message="VL0601 was mentioned, not raised"))
    rows[3]["diagnostic"] = "invalid JSON VL0601"
    meta = dict(program="customer_totals", arm="velme", model="probe-lock", trial=1, build_ok=True)
    p1.write_trial(tmp_path, rows, meta)
    assert scorer.score_trial(tmp_path)["vl0601"] == 2


@pytest.mark.parametrize(("item_type", "expected"), [("Date", (1, 1)), ("Text", (0, 1))])
def test_date_forms_share_counts_sort_of_group_by_keys(tmp_path, item_type, expected):
    store = tmp_path / ".velme/artifacts"
    store.mkdir(parents=True)
    (tmp_path / "velme.lock").write_text('[[goal]]\nname = "GroupAndSort"\nartifact = "b3:fixture"\n')
    source = dict(kind="input", name="ds")
    identity = dict(param="d", body=dict(kind="local", name="d"))
    group = dict(kind="group_by", list=source, fn=identity)
    keys = dict(kind="builtin", name="keys", args=[dict(kind="local", name="groups")])
    sort = dict(kind="sort_by", list=keys, key=identity)
    body = dict(kind="let", bind=[["groups", group]], body=sort)
    ir = dict(inputs=[["ds", dict(t="List", of=dict(t=item_type))]], body=body)
    (store / "b3-fixture.json").write_text(json.dumps(dict(ir=ir)))

    assert scorer.date_forms_share(tmp_path) == expected


def test_p6m5_map_share_counts_lock_selected_bodies_and_reports_per_trial_and_group(tmp_path):
    root = tmp_path / "runs"
    trial = root / "customer_totals/velme/probe-lock/trial-1"
    build = trial / "build"
    store = build / ".velme/artifacts"
    store.mkdir(parents=True)
    bodies = [dict(kind="group_by", list={}),
              dict(kind="letfn", fns=[dict(body=dict(kind="builtin", name="get"))]),
              dict(kind="builtin", name="keys")]
    lock = ""
    for i, body in enumerate(bodies):
        lock += f'[[goal]]\nname = "Goal{i}"\nartifact = "b3:fixture{i}"\n'
        (store / f"b3-fixture{i}.json").write_text(json.dumps(dict(ir=dict(body=body))))
    (build / "velme.lock").write_text(lock)
    (store / "stale.json").write_text(json.dumps(dict(ir=dict(body=dict(kind="group_by")))))
    expected = cases("customer_totals", "expected.jsonl")
    rows = [dict(id=r["id"], output={k: r[k] for k in ("outcome", "files")}, error=None) for r in expected]
    rows[0]["diagnostic"] = json.dumps(dict(diagnostics=[dict(code="VL0601")]))
    meta = dict(program="customer_totals", arm="velme", model="probe-lock", trial=1, build_ok=True)
    p1.write_trial(trial, rows, meta)
    scored = scorer.score_trial(trial)
    assert (scored["map_goals"], scored["goals"]) == (2, 3)
    text, records = scorer.report([root])
    assert records[0]["vl0601"] == 1
    assert "VL0601 | group_by/get share" in text
    assert "customer_totals / probe-lock / velme" in text
    assert "| 1 | 2/3 |" in text
    assert scorer.map_share(tmp_path / "missing") == (None, None)
    # Finding 1: P5 trials retained a lock without its artifact store.
    shutil.rmtree(store)
    text, records = scorer.report([root])
    assert records[0]["passed"] == 100
    assert records[0]["vl0601"] == 1
    assert records[0]["cost_usd"] == 0
    assert records[0]["goals"] is None
    assert "| 1 | n/a |" in text


@pytest.mark.parametrize("source, expected", [
    (None, ""), ("", ""), ("order_id,customer,amount\n", ""),
    ("a,Zoe,0.10\nb,Ada,2\na,Zoe,-0.10\n", "Zoe: 2 orders, total 0\nAda: 1 orders, total 2\n"),
    ("bad\n,Ada,1\nx,,2\nx,Ada,nope\nx,Ada,2,extra\nx,Bob,0.25\n", "Bob: 1 orders, total 0.25\n"),
    ("a,Ada,+1\nb,Ada,1e2\nc,Ada, 1\nd,Ada,.5\ne,Ada,1.\nf,Ada,-0.01\n", "Ada: 1 orders, total -0.01\n"),
])
def test_p6m5_customer_totals_requirements_examples(source, expected):
    oracle = module(HERE / "customer_totals/oracle.py", "customer_requirements_oracle")
    reference = module(HERE / "customer_totals/reference.py", "customer_requirements_reference")
    files = {"out/unrelated.txt": "keep"}
    if source is not None:
        files["data/orders.csv"] = source
    case = dict(files=files, args={}, http=None)
    result = dict(outcome="ok", files={"out/totals.txt": expected, "out/unrelated.txt": "keep"})
    assert oracle.decide(case) == result
    assert scorer.regular_result(reference.decide(case)) == result


@pytest.mark.parametrize("amount", ["0.0000000000000000000000000001", "1000000000", "-1.0000001"])
def test_p6m5_customer_amount_outside_promised_domain_is_unspecified(amount):
    oracle = module(HERE / "customer_totals/oracle.py", "customer_domain_oracle")
    with pytest.raises(oracle.Unspecified):
        oracle.decide(dict(files={"data/orders.csv": f"1,Ada,{amount}\n"}))


def test_p6m5_customer_domain_boundary_and_row_cap():
    oracle = module(HERE / "customer_totals/oracle.py", "customer_row_oracle")
    source = "1,Ada,999999999.999999\n" * 1000
    result = oracle.decide(dict(files={"data/orders.csv": source}))
    assert result["files"]["out/totals.txt"] == "Ada: 1000 orders, total 999999999999.999\n"
    with pytest.raises(oracle.Unspecified):
        oracle.decide(dict(files={"data/orders.csv": source + "bad\n"}))
    assert oracle.decide(dict(files={"data/orders.csv": "1,Ada,1.0000001x\n"}))["files"]["out/totals.txt"] == ""
    for case in cases("customer_totals"):
        oracle.decide(case)
