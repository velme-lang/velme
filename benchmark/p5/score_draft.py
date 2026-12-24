"""Scores the authoring benchmark's trials (run_draft.py): exact pure results on the held-out cases.

The one bar is Haiku's pooled held-out rate (D-378). Exit 0 when it is met, 1 when it is missed, 2 when the trials
don't decide it and 3 when they can't be scored. Every other number is info only.
"""
import argparse
import json
import re
import sys
from collections import Counter, defaultdict
from functools import lru_cache
from pathlib import Path

import pure
from harness import cases, p1

BAR = p1.Decimal("0.95")
BAR_MODEL = "claude-haiku-5-5"
CAPS = ("too-many-examples", "too-many-checks", "too-many-goals", "too-many-types", "long-name")
CAUSES = ("refused", "declined", "cut", "reader-limit", "no-example", "build", "wrong-output", "fuel", "harness")
VERDICTS = ("drafted", "confirmed", "corrected", "rejected", "unjudged")


def case_cause(row):
    """Why a held-out case of a built program failed."""
    error = row and row["error"]
    if row and error is None:
        return "wrong-output"
    if not error or not re.match(r"exit 3: VL", error):
        return "harness"  # no row, a timeout, or a failure that isn't the program's
    return "fuel" if "VL0601" in error else "wrong-output"


@lru_cache(None)
def heldout(name):
    """(id -> inputs, id -> expected, id -> kind, how many were left out) of a program."""
    rows, left_out = pure.heldout_inputs(name)
    kinds = {row["id"]: p1.check_kind(name, row["id"], row["kind"]) for row in cases(name, "kinds.jsonl")}
    return {row["id"]: row["inputs"] for row in rows}, pure.heldout_expected(name), kinds, len(left_out)


def score_trial(path):
    meta = json.loads((path / "meta.json").read_text())
    inputs, expected, kinds, left_out = heldout(meta["program"])
    rows = p1.read_jsonl(path / "results.jsonl")
    got = {row["id"]: row for row in rows}
    if len(got) != len(rows) or set(got) - set(inputs):
        raise ValueError(f"{path}: duplicate or unknown result id")
    counts, failures = Counter(), {}
    for id_ in inputs:
        row = got.get(id_)
        passed = bool(meta["build_ok"] and row and row["error"] is None and row["output"] == expected[id_])
        for kind in ("total", kinds[id_]):
            counts[kind] += 1
            counts[kind + "_passed"] += passed
        if not passed:
            failures[id_] = case_cause(row)
    cause = meta["cause"]
    if cause is None and failures:
        # One cause a trial: the commonest among its failed cases, the earlier in CAUSES on a tie.
        found = Counter(failures.values())
        cause = max(CAUSES, key=lambda name: found[name])
    if cause is not None and cause not in CAUSES + ("not-run",):
        raise ValueError(f"{path}: unknown cause {cause}")
    same = 0
    if (path / "confirm.json").exists():
        examples = p1.loads((path / "confirm.json").read_text())["examples"].values()
        same = sum(entry["verdict"] in ("confirmed", "corrected") and entry["inputs"] in inputs.values()
                   for entry in examples)
    price = (lambda usage: 0) if meta["fake"] else (lambda usage: p1.cost(usage, meta["model"]))
    return meta | dict(path=str(path), cause=cause, failures=failures, counts=counts, left_out=left_out, same=same,
                       draft_cost=price(meta["draft"]), build_cost=price(meta["build"]),
                       fuel=sum(cause == "fuel" for cause in failures.values()))


def percent(part, whole):
    return f"{part}/{whole} ({100 * part / whole:.1f}%)" if whole else "n/a"


def table(title, columns, groups):
    lines = [f"## {title}", "", "| Group | " + " | ".join(name for name, _ in columns) + " |",
             "|---" * (len(columns) + 1) + "|"]
    lines += [f"| {group} | " + " | ".join(str(show(rows)) for _, show in columns) + " |" for group, rows in groups]
    return lines + [""]


def total(rows, key):
    return sum(row["counts"][key] for row in rows)


def summed(rows, part, key):
    return sum((row[part] or {}).get(key, 0) for row in rows)


def tokens(rows, step):
    return "/".join(str(summed(rows, step, key)) for key in ("tokens_in", "cache_read", "cache_write", "tokens_out"))


def rules(rows, capped):
    found = Counter(rule for row in rows for reply in row["refusals"] for rule in reply if (rule in CAPS) == capped)
    return ", ".join(f"{rule} {n}" for rule, n in sorted(found.items())) or "none"


def mean_goals(rows):
    goals = [row["goals"] for row in rows if row["goals"]]
    return f"{sum(goals) / len(goals):.2f}" if goals else "n/a"


def mean_rate(rows):
    """The mean of the programs' own rates, so that no program weighs more for having more cases."""
    programs = defaultdict(list)
    for row in rows:
        programs[row["program"]].append(row)
    rates = [total(own, "total_passed") / total(own, "total") for own in programs.values()]
    return f"{100 * sum(rates) / len(rates):.1f}% of {len(rates)}"


def wrong_share(rows):
    wrong = summed(rows, "examples", "corrected")
    return percent(wrong, wrong + summed(rows, "examples", "confirmed"))


OUTCOME = [
    ("Trials", len),
    ("Built", lambda rows: f"{sum(row['build_ok'] for row in rows)}/{len(rows)}"),
    ("Held-out", lambda rows: percent(total(rows, "total_passed"), total(rows, "total"))),
    ("Mean of programs", mean_rate),
    ("Boundary", lambda rows: percent(total(rows, "boundary_passed"), total(rows, "boundary"))),
    ("Random", lambda rows: percent(total(rows, "random_passed"), total(rows, "random"))),
    ("Fuel stops (VL0601)", lambda rows: sum(row["fuel"] for row in rows)),
    ("Failed trials by cause", lambda rows: ", ".join(
        f"{cause} {n}" for cause in CAUSES if (n := sum(row["cause"] == cause for row in rows))) or "none"),
]
DRAFTS = [
    ("Accepted at once", lambda rows: sum(row["accepted_on"] == 1 for row in rows)),
    ("After retries", lambda rows: sum((row["accepted_on"] or 0) > 1 for row in rows)),
    ("Never", lambda rows: sum(row["accepted_on"] is None for row in rows)),
    ("Refusals", lambda rows: rules(rows, False)),
    ("Refusals by a cap", lambda rows: rules(rows, True)),
    ("Goals/draft", mean_goals),
]
CONFIRMED = [(verdict.capitalize(), lambda rows, verdict=verdict: summed(rows, "examples", verdict))
             for verdict in VERDICTS] + [
    ("Drafted answers that were wrong", wrong_share),
    ("Same inputs as a held-out case", lambda rows: sum(row["same"] for row in rows)),
    ("Checks", lambda rows: summed(rows, "checks", "drafted")),
    ("Contradicted checks", lambda rows: summed(rows, "checks", "contradicted")),
]
COST = [
    ("Draft calls", lambda rows: summed(rows, "draft", "calls")),
    ("Draft tokens in/cache read/cache write/out", lambda rows: tokens(rows, "draft")),
    ("Draft $", lambda rows: f"{sum(row['draft_cost'] for row in rows):.4f}"),
    ("Build calls", lambda rows: summed(rows, "build", "calls")),
    ("Build tokens in/cache read/cache write/out", lambda rows: tokens(rows, "build")),
    ("Build $", lambda rows: f"{sum(row['build_cost'] for row in rows):.4f}"),
]


def verdict(done, not_run, unfinished):
    """(the line about the bar, the exit code)."""
    haiku = [row for row in done if row["model"] == BAR_MODEL]
    trials = Counter(row["program"] for row in haiku)
    open_ = [f"{row['path']} was not run" for row in not_run if row["model"] == BAR_MODEL]
    open_ += [f"{path} never finished" for path in unfinished if Path(path).parent.name == BAR_MODEL]
    missing = [name for name in pure.PROGRAMS if not trials[name]]
    if missing:
        open_.append(f"no {BAR_MODEL} trial of {', '.join(missing)}")
    if not open_ and len(set(trials.values())) > 1:
        open_ = ["the programs have different numbers of trials"]
    if open_:
        return "**Bar: not decided.** " + "; ".join(open_), 2
    passed, whole = total(haiku, "total_passed"), total(haiku, "total")
    met = passed >= BAR * whole
    return (f"**Bar: {'met' if met else 'MISSED'}.** {BAR_MODEL} passes {passed}/{whole} held-out cases "
            f"({100 * passed / whole:.2f}%); the bar is {BAR:.0%}."), 0 if met else 1


def report(roots):
    folders = sorted(path for root in roots for path in Path(root).glob("*/draft/*/trial-*"))
    unfinished = [str(path) for path in folders if not (path / "meta.json").exists()]
    records = [score_trial(path) for path in folders if (path / "meta.json").exists()]
    if not records:
        raise ValueError("no trial of the authoring benchmark found")
    not_run = [row for row in records if row["cause"] == "not-run"]
    done = [row for row in records if row["cause"] != "not-run"]
    line, code = verdict(done, not_run, unfinished)
    pooled, programs = defaultdict(list), defaultdict(list)
    for row in done:
        pooled[row["model"]].append(row)
        programs[f"{row['program']} / {row['model']}"].append(row)
    groups = [(f"all / {model}", rows) for model, rows in sorted(pooled.items())] + sorted(programs.items())
    lines = ["# Authoring benchmark", "", line, "", "Every other number is info only. A failed draft or build passes "
             "none of its cases. The oracle corrected wrong answers and judged no example of a helper goal.", ""]
    lines += table("Outcome", OUTCOME, groups) + table("Drafts", DRAFTS, groups)
    lines += table("Confirmation", CONFIRMED, groups) + table("Cost", COST, groups)
    left_out = {row["program"]: row["left_out"] for row in done}
    lines += ["## Held-out cases without a pure form (left out)", ""]
    lines += [f"- {name}: {n}" for name, n in sorted(left_out.items())]
    lines += ["", "## Failed trials", ""]
    failed = [row for row in done if row["cause"]]
    for row in failed:
        ids = ""
        if row["build_ok"]:
            shown = list(row["failures"])
            ids = f"; {len(shown)} cases: " + ", ".join(shown[:20]) + (", …" if len(shown) > 20 else "")
        detail = f" ({row['detail']})" if row["detail"] else ""
        lines.append(f"- {row['program']}/{row['model']}/trial-{row['trial']}: {row['cause']}{detail}{ids}")
    lines += [] if failed else ["None."]
    lines += ["", "## Trials not run (excluded)", ""]
    lines += [f"- {row['program']}/{row['model']}/trial-{row['trial']}: {row['detail']} "
              f"(${row['draft_cost'] + row['build_cost']:.4f} spent)" for row in not_run]
    lines += [f"- {path}: never finished" for path in unfinished]
    lines += [] if not_run or unfinished else ["None."]
    return "\n".join(lines) + "\n", code


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=Path)
    parser.add_argument("--report", type=Path, help="Markdown destination (default: first root/report.md)")
    args = parser.parse_args(argv)
    try:
        text, code = report(args.roots)
        (args.report or args.roots[0] / "report.md").write_text(text, encoding="utf-8")
    except (Exception, SystemExit) as error:  # p1.prices ends the process; Python's own exit code 1 means a missed bar
        print(f"can't score: {type(error).__name__}: {error}", file=sys.stderr)
        return 3
    print(text, end="")
    return code


if __name__ == "__main__":
    raise SystemExit(main())
