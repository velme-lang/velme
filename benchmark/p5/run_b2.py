"""P1's B2 model/test loop, followed by isolated file-program executions."""
import argparse
import json
import os
import subprocess
import sys
import tempfile
import time
from pathlib import Path

from b2_exec import GLUE_EXIT
from casefs import materialize, snapshot
from fixture_http import FixtureServer
from harness import HERE, PROGRAM_NAMES, data_folder, b2, cases, clean_env, metadata, p1, program


def build_system(name):
    folder = data_folder(name)
    sections = "\n\n".join(f"<{tag}>\n{(folder / filename).read_text()}</{tag}>"
                             for tag, filename in [("requirements", "requirements.md"),
                                                   ("signatures", "signatures.py"), ("examples", "examples.json")])
    return ("Write production Python 3.13, standard library only. Implement the declared entry function. "
            "The function works relative to cwd and writes under out/. Signal errors by raising. "
            "Treat JSON numbers as exact Decimal, never float. Examples contain filesystem cases and expected "
            "outcome/output files; notes or excerpts are partial worked examples. Test only the visible examples. "
            "Tests must use temporary working directories and mocked HTTP, never live services. "
            "Do not access credentials.\n\n" + sections + b2.TESTS_INSTRUCTION)


def b2_outcome(returncode):
    """Only an exception inside the solution's call is "error"; glue failures are the harness's."""
    return "ok" if returncode == 0 else "harness_error" if returncode == GLUE_EXIT else "error"


def run_heldout(descriptor, solution, timeout=60, inputs=None):
    inputs = cases(descriptor["id"]) if inputs is None else inputs
    if solution is None:
        return [dict(id=case["id"], output=None, error="no solution.py") for case in inputs]
    rows = []
    with tempfile.TemporaryDirectory(prefix="p5-b2-") as tmp, FixtureServer(inputs) as server:
        root = Path(tmp)
        code = root / "code"
        code.mkdir()
        (code / "solution.py").write_text(solution)
        (code / "program.json").write_text(json.dumps(descriptor))
        for case in inputs:
            work = root / case["id"]
            materialize(case, work)
            args = dict(case["args"])
            if "url" in descriptor["args"]:
                args["url"] = server.url(case)
            (code / "args.json").write_text(json.dumps(args))
            try:
                result = subprocess.run([sys.executable, str(HERE / "b2_exec.py"), str(code),
                                         str(code / "program.json"), str(code / "args.json")],
                                        cwd=work, env=clean_env(), capture_output=True, text=True, timeout=timeout)
                rows.append(dict(id=case["id"], output=dict(outcome=b2_outcome(result.returncode), files=snapshot(work)), error=None,
                                 diagnostic=result.stderr[-12000:] if result.returncode else ""))
            except (subprocess.TimeoutExpired, UnicodeError, ValueError) as error:
                rows.append(dict(id=case["id"], output=None, error=type(error).__name__))
    return rows


def model_loop(args, descriptor, system):
    # Reuse P1's retries, provider call, usage parser and feedback. Its pytest child is
    # launched inside a credential-free environment in the local adapter below.
    original = b2.run_pytest

    def run_pytest(solution, tests):
        with tempfile.TemporaryDirectory(prefix="p5-visible-") as tmp:
            Path(tmp, "solution.py").write_text(solution)
            Path(tmp, "test_solution.py").write_text(tests)
            try:
                result = subprocess.run([sys.executable, "-m", "pytest", "-q"], cwd=tmp, env=clean_env(),
                                        capture_output=True, text=True, timeout=60)
                return result.returncode, result.stdout + result.stderr
            except subprocess.TimeoutExpired:
                return -1, "pytest timed out after 60 s"

    b2.run_pytest = run_pytest
    try:
        return b2.model_loop(args, descriptor, system)
    finally:
        b2.run_pytest = original


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--program", choices=PROGRAM_NAMES, required=True)
    parser.add_argument("--model", required=True)
    parser.add_argument("--trials", type=int, default=1)
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--fake-reply", type=Path)
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--no-prompt-cache", action="store_true")
    args = parser.parse_args()
    if not args.fake_reply:
        p1.prices(args.model)
        if not os.environ.get("ANTHROPIC_API_KEY"):
            parser.error("ANTHROPIC_API_KEY is not set")
    if args.trials < 1 or args.timeout <= 0:
        parser.error("trials and timeout must be positive")
    descriptor = program(args.program)
    system = build_system(args.program)
    for k in range(1, args.trials + 1):
        start = time.monotonic()
        solution, tests, passed, usage, last = model_loop(args, descriptor, system)
        rows = run_heldout(descriptor, solution, args.timeout)
        meta = metadata(args.program, "b2", args.model, k)
        meta.update(usage, build_ok=passed, fix_rounds=usage["calls"]-1, wall_s=round(time.monotonic()-start, 3))
        keep = p1.trial_dir(args.out, args.program, "b2", args.model, k)
        p1.write_trial(keep, rows, meta)
        for filename, text in [("solution.py", solution), ("test_solution.py", tests), ("last_pytest.txt", last)]:
            (keep / filename).write_text(text or "")
        print(f"{args.program} trial {k}: build_ok={passed} cases={len(rows)} calls={usage['calls']}")


if __name__ == "__main__":
    main()
