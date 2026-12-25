"""The authoring benchmark offline (D-378): the pure forms, the stand-in user, the draft loop, the cap and the score.

The binaries come from `cargo build -p velme-cli --features test-provider` and `cargo build -p velme-test-support`.
"""
import json
import subprocess
import sys
import threading
from decimal import Decimal
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from types import SimpleNamespace

import pytest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import confirm as confirming
import pure
import run_draft
import score_draft
from harness import ROOT, module, p1

scorer = module(Path(__file__).resolve().parents[1] / "score.py", "draft_test_score")
VELME, BENCH = ROOT / "target/debug/velme", ROOT / "target/debug/velme-draft-bench"
KEY = "sk-test-only-0123456789"
HAIKU = "claude-haiku-5-5"
REFUSED = "```velme\nlanguage: velme/0.3\n```\n"


@pytest.fixture(autouse=True)
def built(monkeypatch):
    for path in (VELME, BENCH):
        assert path.is_file(), f"{path.name} is not built; see this file's first lines"
    monkeypatch.delenv("ANTHROPIC_API_KEY", raising=False)
    monkeypatch.delenv("VELME_API_KEY", raising=False)


def reply_of(name):
    return (pure.folder(name) / "reply.txt").read_text()


def bench(**request):
    args = run_draft.argparse.Namespace(bench=BENCH, read_timeout=30)
    return run_draft.bench(args, request)


def confirm_reply(name, reply):
    given = dict(reply=reply, signature=pure.signature(name), sample=None)
    draft = bench(op="read", **given)
    assert "items" in draft, draft
    return confirming.confirm(name, draft, lambda ids, edits: bench(op="assemble", **given, ids=ids, edits=edits))


def fake_args(name, folder, out, *more):
    return ["--program", name, "--fake-reply", str(folder), "--out", str(out), "--velme", str(VELME),
            "--bench", str(BENCH), *more]


def folder_of(tmp_path, *replies, build=None):
    folder = tmp_path / "replies"
    folder.mkdir()
    for n, reply in enumerate(replies, 1):
        (folder / f"reply-{n}.txt").write_text(reply)
    if build is not None:
        (folder / "build.json").write_text(json.dumps(build))
    return folder


def trial(out, name, model="fake", k=1):
    keep = p1.trial_dir(out, name, "draft", model, k)
    return keep, json.loads((keep / "meta.json").read_text())


def never(*_):
    raise AssertionError("a held-out case was read")


# The pure forms.

@pytest.mark.parametrize("name", pure.PROGRAMS)
def test_the_oracle_gives_the_converted_heldout_result(name):
    rows, left_out = pure.heldout_inputs(name)
    expected = pure.heldout_expected(name)
    assert len(left_out) == dict(invoices=4, price_alert=3).get(name, 0)
    assert len(rows) + len(left_out) == (300 if name == "invoice_due" else 100)
    assert set(expected) == {row["id"] for row in rows}
    for row in rows:
        assert pure.oracle_answer(name, row["inputs"]) == (expected[row["id"]], None), row["id"]


@pytest.mark.parametrize("name", pure.PROGRAMS)
def test_pure_requirements_speak_of_inputs_and_results_only(name):
    text = pure.requirements(name)
    for gone in ("data/", "bom/", "failed run", "run fails", "missing file", "Missing input", "existing", "replac",
                 "GET", "UTF-8", "working directory", "elme"):
        assert gone not in text, gone
    original = (pure.folder(name).parent / "requirements.md").read_text()
    kept = set(original.splitlines()) & set(text.splitlines())
    assert len(kept) >= 0.6 * len(set(text.splitlines()))


@pytest.mark.parametrize("name, inputs", [
    ("invoices", dict(files=[dict(path="a.json", text="{}")])),
    ("invoices", dict(files=[dict(path="invoices/b", text=""), dict(path="invoices/a", text="")])),
    ("invoices", dict(files=[dict(path="invoices/a", text=""), dict(path="invoices/a", text="")])),
    ("invoices", dict(files=[dict(path="invoices/a/b", text="")])),
    ("expenses", dict(bank="no header\n")),
    ("expenses", dict(bank="date,description,category,amount\n2026-01-01, Tea,dining,-1\n")),
    ("gradebook", dict(scores="id,name,quiz,homework,exam\ns-1,Ann,1,1,1\n")),
    ("renewals", dict(subscriptions="id,service,renews,price\na,Tea,2026-02-30,1\n", today="2026-02-20")),
    ("invoice_due", dict(invoices="id,issue,term_days,monthly,birth\nK1,2026-01-31,14,maybe,1961-06-15\n",
                         today="2026-06-15")),
    ("invoice_due", dict(invoices="id,issue,term_days,monthly,birth\nK1,2026-01-31\n", today="2026-06-15")),
])
def test_inputs_outside_the_stated_format_have_no_answer(name, inputs):
    answer, why = pure.oracle_answer(name, inputs)
    assert answer is None and why.startswith("outside: "), why


def test_an_oracle_that_crashes_has_no_answer():
    # The next monthly date is after year 9999, which the oracle never guarded against.
    text = "id,issue,term_days,monthly,birth\nK1,9999-12-31,14,yes,1961-06-15\n"
    answer, why = pure.oracle_answer("invoice_due", dict(invoices=text, today="2026-06-15"))
    assert answer is None and why.startswith("oracle-crash: "), why


# The stand-in user.

@pytest.mark.parametrize("name", pure.PROGRAMS)
def test_each_hand_written_reply_is_confirmed(name):
    record = confirm_reply(name, reply_of(name))
    assert record["cause"] is None and record["main"] in pure.signature(name)
    # One answer in each of two replies is wrong on purpose; in renewals a check agrees with it.
    wrong = 1 if name in ("price_alert", "renewals") else 0
    counts = record["counts"]
    assert (counts["corrected"], counts["rejected"], counts["unjudged"]) == (wrong, 0, 0)
    assert counts["confirmed"] == counts["drafted"] - wrong >= 3
    assert record["checks"]["contradicted"] == (1 if name == "renewals" else 0)
    if name == "price_alert":
        assert "is 1.0500 on" not in record["source"] and "is 1.05 on" in record["source"]
    if name == "renewals":
        assert record["check_verdicts"] == {"g0.check0": "contradicted", "g0.check1": "confirmed"}
        assert "subscriptions is empty" not in record["source"]
    assert record == confirm_reply(name, reply_of(name))


def test_an_example_outside_the_format_is_rejected_and_none_left_is_no_example():
    reply = reply_of("customer_totals")
    start = reply.index("        - CustomerTotals(\"\")")
    many = "1,Mia,0.0000001\\n"
    odd = f'        - CustomerTotals("{many}") == "x\\n"\n'
    one = confirm_reply("customer_totals", reply[:start] + odd + reply[start:])
    assert one["cause"] is None and one["counts"]["rejected"] == 1
    assert "0.0000001" not in one["source"]
    none = confirm_reply("customer_totals", reply[:start] + odd + "```\n")
    assert (none["cause"], none["detail"]) == ("no-example", "g0")


HELPER = '''```velme
language: velme/0.4

goal Shout(text: Text) -> Text:
    plan: "The text and a mark."
    examples:
        - Shout("a") == "wrong but unjudged"

goal CustomerTotals(orders: Text) -> Text:
    call:
        loud = Shout(orders)
    plan: "Totals."
    check:
        - result == "never"
    examples:
        - CustomerTotals("") == ""
```
'''


def test_a_helper_goals_example_is_unjudged_and_a_main_goal_with_calls_keeps_its_checks():
    record = confirm_reply("customer_totals", HELPER)
    assert record["counts"] == dict(drafted=2, confirmed=1, corrected=0, rejected=0, unjudged=1)
    # R-CHK-17: nothing compares the check with the example before the build.
    assert record["checks"] == dict(drafted=1, contradicted=0)
    assert record["main_calls"] and record["cause"] is None and record["goals"] == 2


def test_of_two_clashing_helper_examples_the_later_is_rejected():
    draft = bench(op="read", reply=HELPER, signature=None, sample=None)
    second = json.loads(json.dumps(draft["items"][1], default=str)) | dict(id="g0.example1")
    draft["items"].insert(2, second)

    def assemble(ids, _):
        clash = dict(severity="error", code="VL0506", item="g0.example1", related=[dict(item="g0.example0")])
        return dict(source="", diagnostics=[clash] if "g0.example1" in ids else [])

    record = confirming.confirm("customer_totals", draft, assemble)
    assert record["examples"]["g0.example1"]["verdict"] == "rejected"
    assert record["examples"]["g0.example0"]["verdict"] == "unjudged" and record["cause"] is None
    with pytest.raises(confirming.Unconfirmable):  # never an endless loop
        confirming.confirm("customer_totals", draft, lambda *_: dict(source="", diagnostics=[
            dict(severity="error", code="VL0506", item="g1.example0", related=[])]))


# The loop, offline.

@pytest.mark.parametrize("name", ["customer_totals", "renewals"])
def test_a_drafted_program_passes_every_heldout_case(name, tmp_path, monkeypatch):
    events, read_heldout, run = [], pure.heldout_inputs, run_draft.subprocess.run

    def heldout(asked):
        events.append("heldout")
        return read_heldout(asked)

    def child(command, **options):
        events.append(command[1] if len(command) > 1 else json.loads(options["input"])["op"])
        return run(command, **options)

    monkeypatch.setattr(pure, "heldout_inputs", heldout)
    monkeypatch.setattr(pure, "heldout_expected", never)
    monkeypatch.setattr(run_draft.subprocess, "run", child)
    assert run_draft.main(fake_args(name, pure.folder(name), tmp_path)) == 0
    # The held-out cases are read once, after the build ended.
    before = events[:events.index("heldout")]
    assert before[-1] == "build" and "run" not in before and events.count("heldout") == 1
    assert events[events.index("heldout") + 1:] == ["run"] * 100
    monkeypatch.undo()

    keep, meta = trial(tmp_path, name)
    assert (meta["cause"], meta["accepted_on"], meta["build_ok"]) == (None, 1, True)
    for kept in ("prompt.txt", "reply-1.txt", "draft.json", "confirm.json", "assembled.velme", "build/velme.lock"):
        assert (keep / kept).is_file()
    row = score_draft.score_trial(keep)
    assert (row["cause"], row["counts"]["total_passed"], row["counts"]["total"]) == (None, 100, 100)
    # A wrong output is seen.
    rows = p1.read_jsonl(keep / "results.jsonl")
    rows[3]["output"] += " "
    p1.write_trial(keep, rows, meta)
    row = score_draft.score_trial(keep)
    assert row["cause"] == "wrong-output" and list(row["failures"]) == [rows[3]["id"]]
    with pytest.raises(ValueError, match="score_draft"):
        scorer.score_trial(keep)


def test_a_refused_reply_is_asked_again_and_a_failed_build_never_reads_a_case(tmp_path, monkeypatch):
    monkeypatch.setattr(pure, "heldout_inputs", never)
    folder = folder_of(tmp_path, REFUSED, "```python\nx\n```\n", reply_of("customer_totals"),
                       build=[dict(body="return 'no'")] * 4)
    assert run_draft.main(fake_args("customer_totals", folder, tmp_path / "out")) == 0
    keep, meta = trial(tmp_path / "out", "customer_totals")
    assert meta["accepted_on"] == 3 and meta["refusals"] == [["wrong-header"], ["no-program"]]
    assert "language: velme/0.4" in (keep / "retry-1.txt").read_text()
    assert (meta["cause"], meta["detail"], meta["build_ok"]) == ("build", "VL0403", False)
    assert (keep / "results.jsonl").read_text() == ""


@pytest.mark.parametrize("replies, cause, calls", [
    ([REFUSED] * 3, "refused", 3),
    (["I can't draft this: it needs the network."], "declined", 1),
    ([REFUSED, "Sorry, it can't be done."], "declined", 2),
    ([REFUSED], "harness", 1),  # the second reply is missing
])
def test_a_draft_that_never_arrives_has_its_cause(replies, cause, calls, tmp_path, monkeypatch):
    monkeypatch.setattr(pure, "heldout_inputs", never)
    folder = folder_of(tmp_path, *replies)
    assert run_draft.main(fake_args("expenses", folder, tmp_path / "out")) == 0
    _, meta = trial(tmp_path / "out", "expenses")
    assert (meta["cause"], len(meta["stop_reasons"]), meta["accepted_on"]) == (cause, calls, None)


def script(path, body):
    path.write_text(f"#!{sys.executable}\nimport json, os, signal, sys, time\n{body}\n")
    path.chmod(0o755)
    return path


@pytest.mark.parametrize("ending", ["time.sleep(60)", "os.kill(os.getpid(), signal.SIGKILL)"])
def test_r_draft_06_a_reader_that_never_ends_or_is_killed_is_a_refusal_without_a_retry(ending, tmp_path):
    slow = script(tmp_path / "bench", f"""
request = json.load(sys.stdin)
if request["op"] != "prompt":
    {ending}
print(json.dumps(dict(prompt="fixed rest", fixed_bytes=5, bytes=10, version="v")))""")
    folder = folder_of(tmp_path, "x", "x", "x")
    args = fake_args("expenses", folder, tmp_path / "out", "--read-timeout", "2")
    args[args.index("--bench") + 1] = str(slow)
    assert run_draft.main(args) == 0
    _, meta = trial(tmp_path / "out", "expenses")
    assert (meta["cause"], meta["draft"]["calls"]) == ("reader-limit", 1)


# The live path, with the API and the build replaced.

STUB = """
with open({seen!r}, "a") as file:
    file.write(json.dumps(dict(command=sys.argv[1], env=dict(os.environ), config=open("velme.toml").read())) + "\\n")
if sys.argv[1] == "build":
    os.mkdir(".velme")
    for tokens in {calls!r}:
        with open(".velme/synth-log.jsonl", "a") as log:
            log.write(json.dumps(dict(tokens_in=tokens, tokens_out=tokens, outcome="ok", attempt=0)) + "\\n")
    print(json.dumps(dict(diagnostics=[], results=[dict(goal="G", diagnostics={diagnostics!r})])))
    sys.exit({code})
print(json.dumps(dict(results=[dict(status="ok", result="")])))"""


def live(tmp_path, monkeypatch, replies, cap="5", diagnostics=(), code=0, trials="1", out="out", ledger="ledger.jsonl",
         calls=(1000,)):
    """Runs CustomerTotals 'live'; without `replies` the real `post` sends. `calls` are the tokens of each line of the
    build's log. Returns (exit code, the payloads sent, what the stub velme saw)."""
    sent, seen = [], tmp_path / "seen.jsonl"

    def post(payload, resend=None, timeout=None):
        sent.append(json.loads(json.dumps(payload)))
        reply = replies[len(sent) - 1]
        if isinstance(reply, SystemExit):
            raise reply
        text, stop = reply if isinstance(reply, tuple) else (reply, "end_turn")
        return dict(content=[dict(type="thinking", thinking="hm"), dict(type="text", text=text)], stop_reason=stop,
                    usage=dict(input_tokens=10, output_tokens=20, cache_read_input_tokens=30,
                               cache_creation_input_tokens=None))

    monkeypatch.setenv("ANTHROPIC_API_KEY", KEY)
    if replies is not None:
        monkeypatch.setattr(run_draft.b2, "post", post)
    stub = script(tmp_path / "velme", STUB.format(seen=str(seen), diagnostics=list(diagnostics), code=code,
                                                      calls=list(calls)))
    result = run_draft.main(["--program", "customer_totals", "--model", HAIKU, "--trials", trials, "--out",
                             str(tmp_path / out), "--velme", str(stub), "--bench", str(BENCH), "--max-cost", cap,
                             "--ledger", str(tmp_path / ledger)])
    return result, sent, [json.loads(line) for line in seen.read_text().splitlines()] if seen.exists() else []


def test_a_live_trial_caches_the_fixed_text_and_gives_the_key_to_the_build_alone(tmp_path, monkeypatch):
    good = reply_of("customer_totals")
    code, sent, seen = live(tmp_path, monkeypatch, [REFUSED, good])
    assert code == 0 and len(sent) == 2
    first, rest = sent[0]["messages"][0]["content"]
    assert set(sent[0]) == {"model", "max_tokens", "messages"}
    assert first["cache_control"] == dict(type="ephemeral") and "cache_control" not in rest
    asked = bench(op="prompt", description=pure.requirements("customer_totals"), excerpt=None,
                  signature=pure.signature("customer_totals"))
    assert first["text"] + rest["text"] == asked["prompt"]
    assert len(first["text"].encode()) == asked["fixed_bytes"]
    assert [message["role"] for message in sent[1]["messages"]] == ["user", "assistant", "user"]
    assert sent[1]["messages"][1]["content"] == REFUSED
    keep, meta = trial(tmp_path / "out", "customer_totals", HAIKU)
    assert sent[1]["messages"][2]["content"] == (keep / "retry-1.txt").read_text()

    assert [row["command"] for row in seen] == ["build"] + ["run"] * 100
    assert [KEY in json.dumps(row["env"]) for row in seen] == [True] + [False] * 100
    assert f'model = "{HAIKU}"' in seen[0]["config"]
    # No expected answer reaches the build, and the key is written nowhere.
    for path in [path for path in (tmp_path / "out").rglob("*") if path.is_file()] + [tmp_path / "ledger.jsonl"]:
        assert KEY not in path.read_text()

    assert meta["draft"] == dict(calls=2, tokens_in=20, tokens_out=40, cache_read=60, cache_write=0)
    assert meta["build"]["tokens_in"] == 1000
    row = score_draft.score_trial(keep)
    spent = run_draft.Ledger.spent((tmp_path / "ledger.jsonl").read_text())
    assert spent == pytest.approx(row["draft_cost"] + row["build_cost"]) and spent > 0

    # A paid trial is kept: a second run of the same command sends nothing.
    assert live(tmp_path, monkeypatch, [])[:2] == (0, [])


@pytest.mark.parametrize("reply, cause", [(("```velme\nlang", "max_tokens"), "cut"), (("", "refusal"), "declined")])
def test_a_reply_that_was_cut_or_withheld_is_not_read(reply, cause, tmp_path, monkeypatch):
    _, sent, seen = live(tmp_path, monkeypatch, [reply])
    assert len(sent) == 1 and not seen
    assert trial(tmp_path / "out", "customer_totals", HAIKU)[1]["cause"] == cause


def test_the_cap_stops_before_the_step_that_could_pass_it(tmp_path, monkeypatch):
    good = reply_of("customer_totals")
    # Below a draft call's reserve: nothing is sent, and no trial is scored as a failure.
    code, sent, seen = live(tmp_path, monkeypatch, [], cap="0.001", trials="2", ledger="low.jsonl")
    assert (code, sent, seen) == (3, [], [])
    for k in (1, 2):
        assert trial(tmp_path / "out", "customer_totals", HAIKU, k)[1]["cause"] == "not-run"
    # Enough for the draft but not for the build: the draft is paid, the build isn't started.
    assert run_draft.build_reserve(HAIKU, 1) > 0.02
    code, sent, seen = live(tmp_path, monkeypatch, [good], cap="0.02")
    assert (code, len(sent), seen) == (3, 1, [])
    _, meta = trial(tmp_path / "out", "customer_totals", HAIKU)
    assert meta["cause"] == "not-run" and "cap of 0.02" in meta["detail"] and meta["accepted_on"] == 1
    text, code = score_draft.report([tmp_path / "out"])
    assert code == 2 and "not decided" in text and "/trial-1: 0.0" in text
    # What another run spent counts, and a trial that was not run is run once the cap allows it.
    ledger = tmp_path / "ledger.jsonl"
    with ledger.open("a") as file:
        file.write(json.dumps(dict(id=99, step="draft", reserve=True, usd=4.99)) + "\n")
    assert live(tmp_path, monkeypatch, [good])[0] == 3
    assert live(tmp_path, monkeypatch, [good], cap="6")[0] == 0
    # A ledger that can't be read stops the run rather than count nothing.
    ledger.write_text("{")
    assert live(tmp_path, monkeypatch, [good], out="other")[:2] == (3, [])


def test_an_unreachable_provider_is_not_the_drafts_failure(tmp_path, monkeypatch):
    good = reply_of("customer_totals")
    assert live(tmp_path, monkeypatch, [SystemExit("API error 401: no")])[0] == 3
    assert trial(tmp_path / "out", "customer_totals", HAIKU)[1]["cause"] == "not-run"
    # The reserve of a call that never reported its cost stays counted.
    assert run_draft.Ledger.spent((tmp_path / "ledger.jsonl").read_text()) > 0.008
    for diagnostic, cause, code in [("VL0404", "not-run", 3), ("VL0403", "build", 0)]:
        found = [dict(code=diagnostic, severity="error")]
        assert live(tmp_path, monkeypatch, [good], diagnostics=found, code=1, out=diagnostic)[0] == code
        assert trial(tmp_path / diagnostic, "customer_totals", HAIKU)[1]["cause"] == cause


@pytest.mark.parametrize("calls", [(1000, None), ()])
def test_a_build_with_a_call_that_reported_no_tokens_keeps_its_reserve(calls, tmp_path, monkeypatch):
    good, reserve = reply_of("customer_totals"), run_draft.build_reserve(HAIKU, 1)
    unreachable = [dict(code="VL0404", severity="error")]
    for n in (1, 2):  # a second run doesn't free the first one's reserve
        assert live(tmp_path, monkeypatch, [good], diagnostics=unreachable, code=1, calls=calls)[0] == 3
        spent = run_draft.Ledger.spent((tmp_path / "ledger.jsonl").read_text())
        assert n * reserve < spent < n * reserve + 0.001
    assert live(tmp_path, monkeypatch, [good], ledger="settled.jsonl", calls=(1000, 1000), out="settled")[0] == 0
    assert 0 < run_draft.Ledger.spent((tmp_path / "settled.jsonl").read_text()) < 0.002


@pytest.fixture
def api(monkeypatch):
    """A local API whose answers are `api.answers` in turn: "close", "cut", "garbage" or a reply."""
    state = SimpleNamespace(answers=[], requests=0)

    class Handler(BaseHTTPRequestHandler):
        def do_POST(self):
            self.rfile.read(int(self.headers["content-length"]))
            answer = state.answers[state.requests]
            state.requests += 1
            if answer == "close":
                return
            body = json.dumps(dict(content=[dict(type="text", text=answer)], stop_reason="end_turn",
                                   usage=dict(input_tokens=10, output_tokens=20))).encode()
            self.send_response(200)
            self.send_header("content-length", str(len(body)))
            self.end_headers()
            self.wfile.write(body[:20] if answer == "cut" else b"<" * len(body) if answer == "garbage" else body)

        def log_message(self, *_):
            pass

    server = HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    monkeypatch.setattr(run_draft.b2, "API", f"http://127.0.0.1:{server.server_port}/")
    monkeypatch.setattr(run_draft.b2, "time", SimpleNamespace(sleep=lambda _: None))
    yield state
    server.shutdown()
    server.server_close()


@pytest.mark.parametrize("broken", ["close", "cut", "garbage"])
def test_a_connection_that_keeps_breaking_is_an_unreachable_provider(broken, api, tmp_path, monkeypatch):
    api.answers = [broken] * 6
    assert live(tmp_path, monkeypatch, None)[0] == 3
    _, meta = trial(tmp_path / "out", "customer_totals", HAIKU)
    assert (meta["cause"], api.requests) == ("not-run", 6) and "API unreachable" in meta["detail"]
    # Each of the six may have been billed.
    rows = [json.loads(line) for line in (tmp_path / "ledger.jsonl").read_text().splitlines()]
    reserve = rows[0]["usd"]
    assert run_draft.Ledger.spent((tmp_path / "ledger.jsonl").read_text()) == pytest.approx(6 * reserve)
    # A request that broke is sent again only while the cap allows it.
    api.answers, api.requests = [broken] * 6, 0
    assert live(tmp_path, monkeypatch, None, cap=str(2.5 * reserve), ledger="low.jsonl")[0] == 3
    assert api.requests == 2


def test_a_draft_reply_has_room_and_time_to_think(api, tmp_path, monkeypatch):
    """P14b2: a reply that thinks for 16,000 tokens isn't cut, and the request waits for one twice as long."""
    api.answers, waited, sent = [reply_of("customer_totals")], [], []
    urlopen = run_draft.b2.urllib.request.urlopen

    def watched(request, timeout=None):
        waited.append(timeout)
        sent.append(json.loads(request.data))
        return urlopen(request, timeout=timeout)

    monkeypatch.setattr(run_draft.b2.urllib.request, "urlopen", watched)
    assert live(tmp_path, monkeypatch, None)[0] == 0
    assert (waited, [payload["max_tokens"] for payload in sent]) == ([900], [32000])
    draft, build = [json.loads(line)["usd"] for line in (tmp_path / "ledger.jsonl").read_text().splitlines()
                    if json.loads(line).get("reserve")]
    # The reserves hold the longest replies: 32,000 tokens for the draft, 16,000 an attempt for the build.
    out = run_draft.p1.prices(HAIKU)[1] / 1e6
    assert 32000 * out < draft < 32000 * out + 0.002
    assert build == pytest.approx(run_draft.build_reserve(HAIKU, 1)) and 4 * 16000 * out < build < 4 * 16000 * out + 0.02


def test_a_connection_that_broke_is_tried_again(api, tmp_path, monkeypatch):
    api.answers = ["close", "cut", "garbage", reply_of("customer_totals")]
    assert live(tmp_path, monkeypatch, None)[0] == 0
    keep, meta = trial(tmp_path / "out", "customer_totals", HAIKU)
    assert (meta["cause"], meta["accepted_on"], meta["draft"]["calls"], api.requests) == (None, 1, 1, 4)
    text = (tmp_path / "ledger.jsonl").read_text()
    row = score_draft.score_trial(keep)
    assert run_draft.Ledger.spent(text) == pytest.approx(
        3 * json.loads(text.splitlines()[0])["usd"] + row["draft_cost"] + row["build_cost"])


STEPS = """
import sys, time
from pathlib import Path
sys.path.insert(0, sys.argv[1])
from run_draft import Ledger, NotRun
ledger, cost = Ledger(Path(sys.argv[2]), 1.0), float(sys.argv[3])
done = 0
try:
    for _ in range(5):
        id_ = ledger.reserve("build", 0.4)
        time.sleep(0.02)
        ledger.settle(id_, "build", cost)
        done += 1
except NotRun:
    pass
print(done)
"""


@pytest.mark.parametrize("cost, steps", [(0.02, 20), (0.4, 2)])
def test_parallel_processes_with_one_ledger_never_pass_the_cap(cost, steps, tmp_path):
    ledger = tmp_path / "ledger.jsonl"
    command = [sys.executable, "-c", STEPS, str(run_draft.pure.HERE), str(ledger), str(cost)]
    children = [subprocess.Popen(command, stdout=subprocess.PIPE, text=True) for _ in range(4)]
    done = [int(child.communicate(timeout=60)[0]) for child in children]
    # At $0.02 a step all 20 fit, though only two may run at once: the others wait. At $0.40 just two do.
    assert sum(done) == steps
    lines = ledger.read_text().splitlines()
    for n in range(1, len(lines) + 1):
        assert run_draft.Ledger.spent("\n".join(lines[:n])) <= 1.0
    assert len({json.loads(line)["id"] for line in lines}) == steps


def test_the_reserve_of_a_process_that_died_counts_and_is_not_waited_for(tmp_path):
    ledger = tmp_path / "ledger.jsonl"
    dead = subprocess.Popen([sys.executable, "-c", ""])
    dead.wait()
    ledger.write_text(json.dumps(dict(id=1, step="build", reserve=True, usd=0.7, pid=dead.pid)) + "\n")
    with pytest.raises(run_draft.NotRun):
        run_draft.Ledger(ledger, 1.0).reserve("build", 0.4)


def test_a_live_run_needs_a_cap_a_ledger_and_a_key(tmp_path, monkeypatch):
    given = ["--program", "expenses", "--model", HAIKU, "--out", str(tmp_path), "--velme", str(VELME), "--bench",
             str(BENCH)]
    with pytest.raises(SystemExit):
        run_draft.parse([*given, "--max-cost", "5", "--ledger", str(tmp_path / "l")])
    monkeypatch.setenv("ANTHROPIC_API_KEY", KEY)
    run_draft.parse([*given, "--max-cost", "5", "--ledger", str(tmp_path / "l")])
    monkeypatch.setenv("ANTHROPIC_API_KEY", KEY + "\n")  # its error would quote the key
    with pytest.raises(SystemExit):
        run_draft.parse([*given, "--max-cost", "5", "--ledger", str(tmp_path / "l")])
    monkeypatch.setenv("ANTHROPIC_API_KEY", KEY)
    for more in (["--max-cost", "5"], ["--ledger", "l"], ["--max-cost", "nan", "--ledger", "l"],
                 ["--max-cost", "0", "--ledger", "l"]):
        with pytest.raises(SystemExit):
            run_draft.parse(given + more)


def test_numbers_reach_the_program_with_every_digit():
    rate = Decimal("1.1234567890123456789012345678")
    draft = bench(op="read", reply=reply_of("price_alert").replace(", 1.12)", f", {rate})"),
                  signature=pure.signature("price_alert"), sample=None)
    assert rate in [item["content"]["inputs"].get("threshold") for item in draft["items"]
                    if item["content"]["kind"] == "example"]


# The score.

def write(root, name, model=HAIKU, k=1, wrong=0, error=None, **meta):
    """A finished trial of `name` whose first `wrong` cases fail."""
    args = run_draft.argparse.Namespace(model=model, version="v", fake_reply=None)
    base = run_draft.new_meta(args, name, k) | dict(build_ok=True, accepted_on=1, goals=1, left_out=0)
    expected = pure.heldout_expected(name)
    rows = [dict(id=id_, output=None if n < wrong and error else "no" if n < wrong else answer,
                 error=error if n < wrong else None) for n, (id_, answer) in enumerate(expected.items())]
    base |= meta
    p1.write_trial(p1.trial_dir(root, name, "draft", model, k), rows if base["build_ok"] else [], base)


def test_the_bar_is_met_missed_or_not_decided(tmp_path):
    root = tmp_path / "runs"
    for name in pure.PROGRAMS[1:]:
        write(root, name)
    assert score_draft.report([root])[1] == 2  # a program has no trial
    write(root, "expenses", wrong=49)
    text, code = score_draft.report([root])
    assert code == 0 and "**Bar: met.**" in text and "944/993 held-out cases (95.07%)" in text
    write(root, "expenses", wrong=50)
    text, code = score_draft.report([root])
    assert code == 1 and "**Bar: MISSED.**" in text and "943/993 held-out cases (94.96%)" in text
    write(root, "expenses", k=2)
    assert score_draft.report([root])[1] == 2  # other programs have fewer trials
    write(root, "expenses", k=2, cause="not-run", build_ok=False, detail="the cap")
    text, code = score_draft.report([root])
    assert code == 2 and "expenses/claude-haiku-5-5/trial-2: the cap" in text and "943/993" in text
    (root / "expenses/draft" / HAIKU / "trial-2/meta.json").unlink()
    text, code = score_draft.report([root])
    assert code == 2 and "trial-2: never finished" in text


def test_a_program_with_more_cases_weighs_no_more_in_the_mean(tmp_path):
    write(tmp_path, "invoice_due", wrong=300)
    write(tmp_path, "renewals")
    text, _ = score_draft.report([tmp_path])
    assert f"| all / {HAIKU} | 2 | 2/2 | 100/400 (25.0%) | 50.0% of 2 |" in text


def test_trials_that_cannot_be_scored_are_not_a_missed_bar(tmp_path):
    def score(root):
        done = subprocess.run([sys.executable, score_draft.__file__, str(root)], capture_output=True, text=True)
        return done.returncode, done.stdout, "can't score" in done.stderr

    assert score(tmp_path / "nowhere") == (3, "", True)
    write(tmp_path / "cause", "renewals", cause="unheard-of")
    assert score(tmp_path / "cause") == (3, "", True)
    write(tmp_path / "price", "renewals", model="no-such-model")
    assert score(tmp_path / "price") == (3, "", True)
    write(tmp_path / "wrong", "renewals")
    assert score(tmp_path / "wrong")[0] == 2


@pytest.mark.parametrize("error, cause", [
    (None, "wrong-output"), ("exit 3: VL0501", "wrong-output"), ("exit 3: VL0601", "fuel"), ("timeout", "harness"),
    ("exit 4: VL0702", "harness"),
])
def test_every_failed_trial_has_one_cause(error, cause, tmp_path):
    write(tmp_path, "renewals", wrong=2, error=error)
    row = score_draft.score_trial(p1.trial_dir(tmp_path, "renewals", "draft", HAIKU, 1))
    assert (row["cause"], row["fuel"]) == (cause, 2 if cause == "fuel" else 0)


def test_the_report_counts_drafts_refusals_and_answers(tmp_path):
    counts = dict(drafted=6, confirmed=3, corrected=1, rejected=1, unjudged=1)
    write(tmp_path, "expenses", refusals=[["VL0204", "too-many-checks"], ["VL0204"]], accepted_on=3, examples=counts,
          checks=dict(drafted=4, contradicted=2), goals=2,
          draft=dict(calls=3, tokens_in=1000000, tokens_out=0, cache_read=0, cache_write=0))
    write(tmp_path, "invoices", cause="refused", build_ok=False, accepted_on=None, goals=None,
          refusals=[["effects"]] * 3)
    text, _ = score_draft.report([tmp_path])
    pooled = [line for line in text.splitlines() if line.startswith("| all /")]
    assert pooled == [
        f"| all / {HAIKU} | 2 | 1/2 | 100/196 (51.0%) | 50.0% of 2 | 60/116 (51.7%) | 40/80 (50.0%) | 0 | refused 1 |",
        f"| all / {HAIKU} | 0 | 1 | 1 | VL0204 2, effects 3 | too-many-checks 1 | 2.00 |",
        f"| all / {HAIKU} | 6 | 3 | 1 | 1 | 1 | 1/4 (25.0%) | 0 | 4 | 2 |",
        f"| all / {HAIKU} | 3 | 1000000/0/0/0 | 0.1000 | 0 | 0/0/0/0 | 0.0000 |",
    ]
    assert "invoices/claude-haiku-5-5/trial-1: refused" in text
    with pytest.raises(ValueError):
        write(tmp_path, "expenses", cause="unheard-of")
        score_draft.report([tmp_path])
