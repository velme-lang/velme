"""The authoring benchmark (D-378): a description is drafted, confirmed, built, and run on the held-out cases.

  python run_draft.py --program renewals --model ID --trials N --out runs --max-cost USD --ledger FILE
  python run_draft.py --program renewals --fake-reply benchmark/p5/renewals/pure --out runs

The model sees the prompt Velme makes from the pure requirements and the fixed signature. The program's oracle stands
in for the user (confirm.py). The confirmed source is built in a fresh project, and only then are the held-out cases
read. ANTHROPIC_API_KEY comes from the environment, reaches the model call and the build alone, and is never written.

Each draft call and each build first reserves the most it can cost in the ledger, and the run stops before the step
that could pass --max-cost. A step that never reported its cost counts with its whole reserve, and so does a request
that broke after it was sent. While steps of other running processes hold reserves that may shrink, a step waits.
"""
import argparse
import fcntl
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import pure
from confirm import confirm
from harness import ROOT, b2, clean_env, metadata, p1, velme

ARM = "draft"
FAKE = "fake"  # the model name of an offline run
CALLS = 3  # one draft and at most two retries
MAX_TOKENS = 32000  # a draft reply, thinking included: a chat has no such limit, so few replies may meet it
REPLY_TIMEOUT = 900  # seconds: the API sends nothing before the whole reply, and 36 tokens a second end in this
BUILD_TOKENS = 16000  # a build's reply: Velme's default for this provider
BUILD_ATTEMPTS = 4  # per goal: Velme's default max_retries is 3
BUILD_INPUT = 20000  # tokens of one build request, on the safe side
UNREACHABLE = {"VL0404", "VL0405"}  # the provider failed, not the draft
USAGE = ("calls", "tokens_in", "tokens_out", "cache_read", "cache_write")


class NotRun(Exception):
    """The trial can't go on for a reason that says nothing about the model: the cap, or an unreachable provider."""


class ReaderLimit(Exception):
    """Velme's reader ran out of time or was killed (R-DRAFT-06)."""


class BenchFault(Exception):
    """The benchmark's own fault."""


class Ended(Exception):
    """The trial ended before its program could run."""

    def __init__(self, cause, detail=""):
        super().__init__(cause)
        self.cause, self.detail = cause, detail


class Ledger:
    """What every run that names the same file has spent: a line for each step's reserve and one for its cost."""

    def __init__(self, path, cap):
        self.path, self.cap = path, cap

    @staticmethod
    def spent(text):
        steps = {}
        for line in text.splitlines():
            row = json.loads(line)
            steps[row["id"]] = row["usd"]  # the cost replaces the reserve
        return sum(steps.values())

    @staticmethod
    def in_flight(text):
        """What other running processes have reserved and not settled. A process that died settles nothing."""
        steps = {}
        for line in text.splitlines():
            row = json.loads(line)
            steps[row["id"]] = row
        return sum(row["usd"] for row in steps.values() if row.get("reserve") and running(row.get("pid")))

    def reserve(self, step, usd):
        """An id for `settle`, or NotRun when the step could pass the cap whatever the steps in flight cost."""
        if self.path is None:
            return None
        while (id_ := self.try_reserve(step, usd)) is None:
            time.sleep(0.2)
        return id_

    def try_reserve(self, step, usd):
        """An id, or None when it depends on what the steps of other processes will have cost."""
        self.path.parent.mkdir(parents=True, exist_ok=True)
        with self.path.open("a+", encoding="utf-8") as file:
            fcntl.flock(file, fcntl.LOCK_EX)
            file.seek(0)
            text = file.read()
            try:
                spent, in_flight = self.spent(text), self.in_flight(text)
            except (ValueError, KeyError, TypeError) as error:
                raise NotRun(f"the ledger can't be read, so nothing more is spent: {error}") from error
            if spent + usd > self.cap >= spent - in_flight + usd:
                return None
            if spent + usd > self.cap:
                raise NotRun(f"{spent:.4f} spent and {usd:.4f} reserved for {step} would pass the cap of {self.cap}")
            id_ = len(text.splitlines()) + 1
            file.write(json.dumps(dict(id=id_, step=step, reserve=True, usd=usd, pid=os.getpid())) + "\n")
        return id_

    def settle(self, id_, step, usd):
        if id_ is None:
            return
        with self.path.open("a", encoding="utf-8") as file:
            fcntl.flock(file, fcntl.LOCK_EX)
            file.write(json.dumps(dict(id=id_, step=step, usd=usd)) + "\n")


def running(pid):
    """Whether `pid` is another process of ours that is running."""
    if pid is None or pid == os.getpid():
        return False
    try:
        os.kill(pid, 0)
    except OSError:
        return False
    return True


def draft_reserve(model, payload):
    """The most one draft call can cost: two bytes a token in, written to the cache, and the longest reply."""
    pin, pout = p1.prices(model)
    return (len(json.dumps(payload)) / 2 * pin * p1.CACHE_WRITE_MULT + MAX_TOKENS * pout) / 1e6


def build_reserve(model, goals):
    """The most a build can cost: every attempt of every goal, each with the longest reply."""
    pin, pout = p1.prices(model)
    return goals * BUILD_ATTEMPTS * (BUILD_INPUT * pin * p1.CACHE_WRITE_MULT + BUILD_TOKENS * pout) / 1e6


def bench(args, request):
    """One step of velme-draft-bench. Its time limit is the host's (R-DRAFT-06)."""
    try:
        done = subprocess.run([str(args.bench)], input=p1.dumps(request), env=clean_env(), capture_output=True,
                              text=True, encoding="utf-8", timeout=args.read_timeout)
    except subprocess.TimeoutExpired as error:
        raise ReaderLimit(f"over {args.read_timeout:g} s") from error
    if done.returncode < 0:
        raise ReaderLimit(f"killed by signal {-done.returncode}")
    if done.returncode:
        raise BenchFault(done.stderr.strip()[-2000:])
    return p1.loads(done.stdout)


def first_message(asked):
    """The prompt as one user message. The cache breakpoint is after the text every prompt starts with (R-DRAFT-20)."""
    prompt, end = asked["prompt"].encode(), int(asked["fixed_bytes"])
    return dict(role="user", content=[
        dict(type="text", text=prompt[:end].decode(), cache_control=dict(type="ephemeral")),
        dict(type="text", text=prompt[end:].decode())])


def request_payload(model, messages):
    return dict(model=model, max_tokens=MAX_TOKENS, messages=messages)


def fake_reply(folder, n):
    path = folder / f"reply-{n}.txt"
    if n == 1 and not path.exists():
        path = folder / "reply.txt"
    if not path.is_file():
        raise BenchFault(f"fake reply {n} is missing")
    return path.read_text(encoding="utf-8")


def call_model(args, ledger, messages, n, usage):
    """(text, stop reason) of one draft call, with its usage added."""
    if args.fake_reply:
        usage["calls"] += 1
        return fake_reply(args.fake_reply, n), "end_turn"
    payload = request_payload(args.model, messages)
    reserve = draft_reserve(args.model, payload)
    id_, cost = ledger.reserve("draft", reserve), reserve

    def resend():
        """The request that broke counts whole, and the next one needs a reserve of its own."""
        nonlocal id_
        broken, id_ = id_, None
        ledger.settle(broken, "draft", reserve)
        id_ = ledger.reserve("draft", reserve)

    try:
        reply = b2.post(payload, resend, REPLY_TIMEOUT)
        u = reply["usage"]
        used = dict(calls=1, tokens_in=u.get("input_tokens", 0), tokens_out=u.get("output_tokens", 0),
                    cache_read=u.get("cache_read_input_tokens") or 0,
                    cache_write=u.get("cache_creation_input_tokens") or 0)
        cost = p1.cost(used, args.model)
    except SystemExit as error:  # b2 ends the process when the API stays unreachable or refuses the request
        raise NotRun(str(error.code)) from error
    finally:
        ledger.settle(id_, "draft", cost)
    for key in USAGE:
        usage[key] += used[key]
    return "".join(block.get("text", "") for block in reply["content"] if block["type"] == "text"), reply["stop_reason"]


def without_program(reply, refusals):
    """A reply with no code block and no program at all: the assistant declined, as the prompt lets it."""
    return ([refusal.get("rule") for refusal in refusals] == ["no-program"]
            and not re.search(r"^ {0,3}```", reply, re.M))


def draft_loop(args, ledger, name, keep, meta):
    """Asks until the reader accepts a reply. Returns (the reply, the draft)."""
    signature = pure.signature(name)
    asked = bench(args, dict(op="prompt", description=pure.requirements(name), excerpt=None, signature=signature))
    if "prompt" not in asked:
        raise BenchFault(f"no prompt: {asked['error']}")
    (keep / "prompt.txt").write_text(asked["prompt"], encoding="utf-8")
    messages = [first_message(asked)]
    for n in range(1, CALLS + 1):
        reply, stop = call_model(args, ledger, messages, n, meta["draft"])
        (keep / f"reply-{n}.txt").write_text(reply, encoding="utf-8")
        meta["stop_reasons"].append(stop)
        if stop == "max_tokens":
            raise Ended("cut")
        if stop == "refusal":
            raise Ended("declined", "the provider's refusal")
        draft = bench(args, dict(op="read", reply=reply, signature=signature, sample=None))
        if "refusals" not in draft:
            meta["accepted_on"] = n
            (keep / "draft.json").write_text(p1.dumps(draft) + "\n", encoding="utf-8")
            return reply, draft
        (keep / f"refusals-{n}.json").write_text(p1.dumps(draft["refusals"]) + "\n", encoding="utf-8")
        (keep / f"retry-{n}.txt").write_text(draft["retry"], encoding="utf-8")
        meta["refusals"].append([refusal.get("rule") or refusal["code"] for refusal in draft["refusals"]])
        if without_program(reply, draft["refusals"]):
            raise Ended("declined", "a reply without a program")
        messages += [dict(role="assistant", content=reply), dict(role="user", content=draft["retry"])]
    raise Ended("refused", f"{CALLS} replies")


def build(args, ledger, goals, source, project, home, keep, meta):
    """`velme build` of the confirmed source in a fresh project. Raises Ended when it fails."""
    project.mkdir()
    home.mkdir()
    (project / "program.velme").write_text(source, encoding="utf-8")
    config, command = "", [str(args.velme), "build", "program.velme", "--json"]
    env = home_env(home)
    if args.fake_reply:
        command += ["--provider", "scripted"]
        env["VELME_SYNTH_SCRIPT"] = str((args.fake_reply / "build.json").resolve())
    else:
        config = f'[synthesis]\nprovider = "anthropic"\nmodel = {json.dumps(args.model)}\n'
        env["ANTHROPIC_API_KEY"] = os.environ["ANTHROPIC_API_KEY"]
    (project / "velme.toml").write_text(config)
    reserve = 0 if args.fake_reply else build_reserve(args.model, goals)
    id_, cost = None if args.fake_reply else ledger.reserve("build", reserve), reserve
    timed_out = False
    try:
        done = subprocess.run(command, cwd=project, env=env, capture_output=True, text=True, encoding="utf-8",
                              timeout=args.build_timeout)
    except subprocess.TimeoutExpired:
        timed_out, done = True, subprocess.CompletedProcess(command, -1, "", "build timeout")
    else:
        if id_ is not None and all_reported(project):
            cost = p1.cost(velme.read_synth_log(project), args.model)
    finally:  # A killed build, or one with a call that has no token counts, may have paid for more than its log says.
        ledger.settle(id_, "build", cost)
    usage = velme.read_synth_log(project)
    meta["build"].update({key: usage[key] for key in USAGE})
    into = keep / "build"
    into.mkdir()
    (into / "stdout.json").write_text(done.stdout, encoding="utf-8")
    (into / "stderr.txt").write_text(done.stderr, encoding="utf-8")
    for path in (project / "velme.lock", project / ".velme/synth-log.jsonl"):
        if path.exists():
            shutil.copyfile(path, into / path.name)
    if (project / ".velme/artifacts").is_dir():
        shutil.copytree(project / ".velme/artifacts", into / ".velme/artifacts")
    if done.returncode:
        codes = build_codes(done.stdout)
        if codes & UNREACHABLE and not args.fake_reply:  # an offline script that ran out is a failed build
            raise NotRun(f"the build's provider failed: {', '.join(sorted(codes))}")
        raise Ended("build", "timeout" if timed_out else ", ".join(sorted(codes)) or f"exit {done.returncode}")
    meta["build_ok"] = True


def all_reported(project):
    """Whether the build's log is there and every call in it has its token counts (a call that timed out has none)."""
    log = project / ".velme/synth-log.jsonl"
    if not log.exists():
        return False
    calls = [json.loads(line) for line in log.read_text().splitlines() if line.strip()]
    return all(call.get(key) is not None for call in calls for key in ("tokens_in", "tokens_out"))


def build_codes(stdout):
    try:
        envelope = json.loads(stdout)
    except ValueError:
        return set()
    found = envelope.get("diagnostics", []) + [d for r in envelope.get("results", []) for d in r.get("diagnostics", [])]
    return {d["code"] for d in found if d.get("severity") == "error"}


def home_env(home):
    """Children get a home of their own and no provider key."""
    return clean_env() | {"HOME": str(home), "XDG_CONFIG_HOME": str(home / ".config"),
                          "XDG_CACHE_HOME": str(home / ".cache")}


def run_case(args, goal, case, project, home, folder):
    path = folder / f"{case['id']}.json"
    path.write_text(p1.dumps(case["inputs"]), encoding="utf-8")
    try:
        done = subprocess.run([str(args.velme), "run", "program.velme", "--goal", goal, "--input", str(path),
                               "--locked", "--offline", "--json"], cwd=project, env=home_env(home),
                              capture_output=True, text=True, encoding="utf-8", timeout=args.timeout)
    except subprocess.TimeoutExpired:
        return dict(id=case["id"], output=None, error="timeout")
    output, error = velme.parse_run(done.stdout, done.returncode)
    return dict(id=case["id"], output=output, error=error,
                diagnostic=(done.stdout + done.stderr)[:12000] if error else "")


def steps(args, ledger, name, keep, meta):
    """The whole trial. Returns the rows of the held-out cases."""
    reply, draft = draft_loop(args, ledger, name, keep, meta)
    given = dict(op="assemble", reply=reply, signature=pure.signature(name), sample=None)
    record = confirm(name, draft, lambda ids, edits: bench(args, given | dict(ids=ids, edits=edits)))
    (keep / "confirm.json").write_text(p1.dumps(record) + "\n", encoding="utf-8")
    (keep / "assembled.velme").write_text(record["source"], encoding="utf-8")
    meta.update(goals=record["goals"], examples=record["counts"], checks=record["checks"])
    if record["cause"]:
        raise Ended(record["cause"], record["detail"])
    with tempfile.TemporaryDirectory(prefix="p5-draft-") as tmp:
        root = Path(tmp)
        project, home, folder = root / "project", root / "home", root / "inputs"
        try:
            build(args, ledger, record["goals"], record["source"], project, home, keep, meta)
        except Ended as ended:
            if record["main_calls"]:
                ended.detail += "; the main goal has calls, so its checks and examples were first compared here"
            raise
        # The build is over: from here on the held-out cases may be read.
        inputs, left_out = pure.heldout_inputs(name)
        meta["left_out"] = len(left_out)
        log = project / ".velme/synth-log.jsonl"
        if log.exists():
            log.unlink()
        folder.mkdir()
        with ThreadPoolExecutor(args.jobs) as pool:
            return list(pool.map(lambda case: run_case(args, record["main"], case, project, home, folder), inputs))


def new_meta(args, name, k):
    return metadata(name, ARM, args.model, k) | dict(
        version=args.version, fake=bool(args.fake_reply), cause=None, detail="", accepted_on=None, refusals=[],
        stop_reasons=[], goals=None, examples=None, checks=None, left_out=None,
        draft=dict.fromkeys(USAGE, 0), build=dict.fromkeys(USAGE, 0))


def trial(args, ledger, name, k):
    """Runs one trial and writes it. Its meta.json comes last, so a trial that was killed has none."""
    start = time.monotonic()
    keep = p1.trial_dir(args.out, name, ARM, args.model, k)
    if keep.exists():
        shutil.rmtree(keep)
    keep.mkdir(parents=True)
    meta, rows = new_meta(args, name, k), []
    try:
        rows = steps(args, ledger, name, keep, meta)
    except Ended as ended:
        meta.update(cause=ended.cause, detail=ended.detail)
    except ReaderLimit as limit:
        meta.update(cause="reader-limit", detail=str(limit))
    except NotRun as why:
        meta.update(cause="not-run", detail=str(why), build_ok=False)
    except Exception as error:  # One trial's fault must not lose the others.
        meta.update(cause="harness", detail=f"{type(error).__name__}: {error}"[:2000], build_ok=False)
    for key in USAGE:
        meta[key] = meta["draft"][key] + meta["build"][key]
    meta["wall_s"] = round(time.monotonic() - start, 3)
    p1.write_trial(keep, rows, meta)
    return rows, meta


def finished(args, name, k):
    """Whether trial k is there already. A paid trial is never run again over; one that was not run is."""
    path = p1.trial_dir(args.out, name, ARM, args.model, k) / "meta.json"
    if not path.exists():
        return False
    meta = json.loads(path.read_text())
    if meta["cause"] == "not-run":
        return False
    if meta["version"] != args.version:
        raise SystemExit(f"{path} is from another drafting version: use another --out")
    return True


def run(args, name):
    """All trials of one program. Returns whether every one was run."""
    ledger = Ledger(args.ledger, args.max_cost)
    todo = [k for k in range(1, args.trials + 1) if not finished(args, name, k)]
    kept = args.trials - len(todo)
    if kept:
        print(f"{name}: {kept} finished trials kept; delete them or use another --out to run them again")
    while todo:
        k = todo.pop(0)
        rows, meta = trial(args, ledger, name, k)
        print(f"{name} trial {k}: cause={meta['cause']} accepted_on={meta['accepted_on']} build_ok={meta['build_ok']} "
              f"cases={len(rows)} calls={meta['draft']['calls']}+{meta['build']['calls']} {meta['detail']}")
        if meta["cause"] == "not-run":
            for later in todo:
                folder = p1.trial_dir(args.out, name, ARM, args.model, later)
                p1.write_trial(folder, [], new_meta(args, name, later) | dict(cause="not-run", detail=meta["detail"]))
            return False
    return True


def parse(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--program", choices=pure.PROGRAMS, required=True)
    parser.add_argument("--model")
    parser.add_argument("--trials", type=int, default=1)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--fake-reply", type=Path,
                        help="a folder with reply-1.txt (or reply.txt) to reply-3.txt and build.json, the script of a "
                             "test-provider velme's scripted provider; nothing is sent")
    parser.add_argument("--max-cost", type=float, help="USD; needs --ledger")
    parser.add_argument("--ledger", type=Path, help="the file of what was spent, shared by all runs that name it")
    parser.add_argument("--velme", type=Path, default=ROOT / "target/release/velme")
    parser.add_argument("--bench", type=Path, default=ROOT / "target/release/velme-draft-bench")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--read-timeout", type=float, default=30)
    parser.add_argument("--build-timeout", type=float, default=1800)
    parser.add_argument("--timeout", type=float, default=60, help="seconds for one held-out case")
    args = parser.parse_args(argv)
    if args.fake_reply:
        if args.model or args.max_cost is not None or args.ledger:
            parser.error("--fake-reply takes no --model, --max-cost or --ledger")
        args.model = FAKE
    else:
        if not args.model:
            parser.error("--model is required unless --fake-reply")
        p1.prices(args.model)
        if args.max_cost is None or not args.max_cost > 0 or args.ledger is None:
            parser.error("a live run needs --max-cost above 0 and --ledger")
        key = os.environ.get("ANTHROPIC_API_KEY", "")
        if not re.fullmatch(r"[!-~]+", key):  # http.client would quote a key it can't send in its error
            parser.error("ANTHROPIC_API_KEY is not set, or isn't printable ASCII")
    if min(args.trials, args.jobs, args.timeout, args.read_timeout, args.build_timeout) <= 0:
        parser.error("trials, jobs and timeouts must be positive")
    args.velme, args.bench = args.velme.resolve(), args.bench.resolve()
    for path in (args.velme, args.bench):
        if not path.is_file():
            parser.error(f"{path.name} is not built; see README.md")
    return args


def main(argv=None):
    args = parse(argv)
    # Which drafting texts this is, before anything is spent.
    args.version = bench(args, dict(op="prompt", description="-", excerpt=None, signature=None))["version"]
    return 0 if run(args, args.program) else 3


if __name__ == "__main__":
    raise SystemExit(main())
