"""Build a fresh probe project per trial, then execute isolated file cases."""
import argparse
import json
import os
import re
import shutil
import subprocess
import tempfile
import time
import tomllib
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from urllib.parse import urlsplit

from casefs import materialize, snapshot
from fixture_http import FixtureServer
from harness import PROGRAM_NAMES, ROOT, cases, clean_env, metadata, p1, program, velme


def grant(project, url, authenticated):
    path = project / "velme.toml"
    host = urlsplit(url).netloc
    text = re.sub(r'^fetch\s*=.*$', f'fetch = ["{host}"]', path.read_text(), flags=re.M)
    if authenticated:
        text += f'\n[effects.fetch_auth]\n"{host}" = {{ secret = "price_alert", as = "bearer" }}\n'
    path.write_text(text)


def run_outcome(result, goal):
    """R-CLI-16: only execution diagnostics from the requested goal earn error credit."""
    if result.returncode == 0:
        return "ok"
    if result.returncode != 3:
        return "harness_error"
    try:
        envelope = json.loads(result.stdout)
        errors = lambda diagnostics: [d["code"] for d in diagnostics if d.get("severity") == "error"]
        if errors(envelope.get("diagnostics", [])):
            return "harness_error"
        runtime = {"VL0501", "VL0504", "VL0601", "VL0602", "VL0603", "VL0604", "VL0606",
                   "VL0608", "VL0609", "VL0610", "VL0611", "VL0612"}
        for entry in envelope["results"]:
            codes = errors(entry.get("diagnostics", []))
            if entry["goal"] == goal and codes and all(code in runtime for code in codes):
                return "error"
    except (ValueError, KeyError, TypeError, AttributeError):
        pass
    return "harness_error"


def run_case(args, descriptor, case, project, root, server, bearer):
    work = root / case["id"]
    shutil.copytree(project, work)
    materialize(case, work)
    command = [str(args.velme), "run", descriptor["source"], "--goal", descriptor["goal"],
               "--locked", "--json"]
    env = clean_env()
    if bearer is None:
        command += ["--allow-effects"]
    else:
        config_home = root / "config" / case["id"]
        config_home.mkdir(parents=True)
        env["XDG_CONFIG_HOME"] = str(config_home.resolve())
    for key, mapping in descriptor["args"].items():
        value = server.url(case) if mapping["source"] == "fixture" else case["args"].get(mapping["source"], mapping.get("default"))
        if key == "url":
            grant(work, value, bearer is not None)
        argument = json.dumps(value) if mapping["type"] in ("text", "date") else value
        command += ["--arg", f"{key}={argument}"]
    try:
        if bearer is not None:
            approved = subprocess.run([str(args.velme), "allow", "--yes"], cwd=work, env=env,
                                      capture_output=True, text=True, timeout=args.timeout)
            if approved.returncode:
                return dict(id=case["id"], output=None, error="fixture approval failed",
                            diagnostic=(approved.stdout + approved.stderr)[-12000:])
            env["VELME_SECRET_PRICE_ALERT"] = bearer
        result = subprocess.run(command, cwd=work, env=env, capture_output=True, text=True, timeout=args.timeout)
        output = dict(outcome=run_outcome(result, descriptor["goal"]), files=snapshot(work))
        return dict(id=case["id"], output=output, error=None,
                    diagnostic=(result.stdout + result.stderr)[-12000:] if result.returncode else "")
    except (subprocess.TimeoutExpired, UnicodeError, ValueError) as error:
        return dict(id=case["id"], output=None, error=type(error).__name__)


def trial(args, descriptor, k, bearer=None):
    start = time.monotonic()
    name = descriptor["id"]
    inputs = cases(name)
    meta = metadata(name, "velme", args.model, k)
    keep = p1.trial_dir(args.out, name, "velme", args.model, k) / "build"
    if keep.exists():
        shutil.rmtree(keep)
    keep.mkdir(parents=True)
    with tempfile.TemporaryDirectory(prefix="p5-velme-") as tmp:
        root = Path(tmp)
        project = root / "project"
        project.mkdir()
        probe = ROOT / descriptor["probe"]
        for filename in (descriptor["source"], "velme.toml"):
            shutil.copyfile(probe / filename, project / filename)
        if args.probe_lock:
            shutil.copyfile(probe / "velme.lock", project / "velme.lock")
            artifacts = project / ".velme/artifacts"
            artifacts.mkdir(parents=True)
            lock = tomllib.loads((project / "velme.lock").read_text())
            for entry in lock["goal"]:
                filename = entry["artifact"].replace(":", "-") + ".json"
                shutil.copyfile(probe / ".velme/artifacts" / filename, artifacts / filename)
            result = subprocess.CompletedProcess([], 0, "probe-lock: build skipped\n", "")
        else:
            with (project / "velme.toml").open("a") as file:
                file.write(f'\n[synthesis]\nprovider = "anthropic"\nmodel = {json.dumps(args.model)}\n')
                if args.no_prompt_cache:
                    file.write("prompt_cache = false\n")
                if args.reply_format:
                    file.write(f'reply_format = "{args.reply_format}"\n')
            home = root / "home"
            home.mkdir()
            env = clean_env() | {"HOME": str(home), "XDG_CONFIG_HOME": str(home / ".config"),
                                 "XDG_CACHE_HOME": str(home / ".cache")}
            env.update({key: os.environ[key] for key in ("ANTHROPIC_API_KEY", "VELME_API_KEY") if key in os.environ})
            if args.record:
                env["VELME_SYNTH_RECORD"] = "1"
            try:
                result = subprocess.run([str(args.velme), "build", descriptor["source"], "--json"],
                                        cwd=project, env=env, capture_output=True, text=True, timeout=args.build_timeout)
            except subprocess.TimeoutExpired:
                result = subprocess.CompletedProcess([], -1, "", "build timeout")
        meta.update(build_ok=result.returncode == 0, build_exit=result.returncode, **velme.read_synth_log(project))
        (keep / "stdout.json").write_text(result.stdout)
        (keep / "stderr.txt").write_text(result.stderr)
        for source in (project / "velme.lock", project / ".velme/synth-log.jsonl"):
            if source.exists():
                shutil.copyfile(source, keep / source.name)
        if (project / ".velme/artifacts").is_dir():
            shutil.copytree(project / ".velme/artifacts", keep / ".velme/artifacts", dirs_exist_ok=True)
        if args.record and (project / "tests/fixtures/synth").is_dir():
            shutil.copytree(project / "tests/fixtures/synth", keep / "fixtures")
        # Cases receive artifacts, without synthesis logs or provider credentials.
        if (project / ".velme/synth-log.jsonl").exists():
            (project / ".velme/synth-log.jsonl").unlink()
        if meta["build_ok"]:
            with FixtureServer(inputs, bearer) as server, ThreadPoolExecutor(args.jobs) as pool:
                rows = list(pool.map(lambda case: run_case(args, descriptor, case, project, root, server, bearer), inputs))
        else:
            rows = [dict(id=case["id"], output=None, error="build failed") for case in inputs]
    meta["wall_s"] = round(time.monotonic() - start, 3)
    return rows, meta


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--program", choices=PROGRAM_NAMES, required=True)
    parser.add_argument("--model")
    parser.add_argument("--trials", type=int, default=1)
    parser.add_argument("--record", action="store_true",
                        help="build with VELME_SYNTH_RECORD=1 and keep the fixtures (every reply, rejected ones too) in build/fixtures")
    parser.add_argument("--out", type=Path, required=True)
    parser.add_argument("--velme", type=Path, default=ROOT / "target/release/velme")
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--timeout", type=float, default=60)
    parser.add_argument("--build-timeout", type=float, default=1800)
    parser.add_argument("--probe-lock", action="store_true")
    parser.add_argument("--fixture-auth", action="store_true",
                        help="require the bearer key from VELME_SECRET_PRICE_ALERT for the price_alert fixture")
    parser.add_argument("--no-prompt-cache", action="store_true")
    parser.add_argument("--reply-format", choices=["ir-json", "notation"])
    args = parser.parse_args()
    bearer = os.environ.get("VELME_SECRET_PRICE_ALERT") if args.fixture_auth else None
    if args.fixture_auth and (args.program != "price_alert" or not bearer or len(bearer) > 4096
                              or any(not 33 <= ord(char) <= 126 for char in bearer)):
        parser.error("--fixture-auth requires price_alert and a printable ASCII VELME_SECRET_PRICE_ALERT")
    if args.probe_lock:
        args.model = args.model or "probe-lock"
    else:
        if not args.model:
            parser.error("--model is required unless --probe-lock")
        p1.prices(args.model)
        if not (os.environ.get("ANTHROPIC_API_KEY") or os.environ.get("VELME_API_KEY")):
            parser.error("no provider API key is set")
    if args.trials < 1 or args.jobs < 1 or args.timeout <= 0 or args.build_timeout <= 0:
        parser.error("trials, jobs and timeouts must be positive")
    args.velme = args.velme.resolve()
    for k in range(1, args.trials + 1):
        rows, meta = trial(args, program(args.program), k, bearer)
        p1.write_trial(p1.trial_dir(args.out, args.program, "velme", args.model, k), rows, meta)
        print(f"{args.program} trial {k}: build_ok={meta['build_ok']} cases={len(rows)} calls={meta['calls']}")


if __name__ == "__main__":
    main()
