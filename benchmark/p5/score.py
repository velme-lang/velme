"""Exact outcome + full tree scoring, per program and pooled per model; no go bar."""
import argparse
import json
from collections import defaultdict
from pathlib import Path

from harness import NAMES, cases, p1


def regular_result(result):
    return dict(outcome=result["outcome"],
                files={key: value for key, value in result["files"].items() if not key.endswith("/")})


def score_case(row, expected):
    return (row is not None and row.get("error") is None
            and row.get("output") is not None
            and row["output"]["outcome"] in ("ok", "error")
            and regular_result(row["output"]) == regular_result(expected))


def score_trial(path):
    meta = json.loads((path / "meta.json").read_text())
    name = meta["program"]
    inputs = cases(name)
    expected = {row["id"]: row for row in cases(name, "expected.jsonl")}
    kinds = {row["id"]: row["kind"] for row in cases(name, "kinds.jsonl")}
    ids = {row["id"] for row in inputs}
    if ids != set(expected) or ids != set(kinds) or len(ids) != len(inputs):
        raise ValueError(f"{name}: held-out sidecars do not cover inputs exactly")
    rows = p1.read_jsonl(path / "results.jsonl")
    got = {row["id"]: row for row in rows}
    if len(got) != len(rows) or set(got) - ids:
        raise ValueError(f"{path}: duplicate or unknown result id")
    counts = dict(total=len(ids), passed=0, boundary=0, boundary_passed=0, random=0, random_passed=0)
    failures, harness_errors = [], []
    for case in inputs:
        id_ = case["id"]
        kind = p1.check_kind(name, id_, kinds[id_])
        passed = bool(meta["build_ok"]) and score_case(got.get(id_), expected[id_])
        counts["passed"] += passed
        counts[kind] += 1
        counts[kind + "_passed"] += passed
        if not passed:
            failures.append(id_)
            row = got.get(id_)
            if (not meta["build_ok"] or row is None or row.get("error") is not None
                    or row.get("output") is None or row["output"]["outcome"] == "harness_error"):
                harness_errors.append(id_)
    # The offline hand-written baseline has no model price and no provider calls.
    billed = uncached = 0
    if meta.get("calls", 0) and meta["model"] != "probe-lock":
        billed, uncached = p1.cost(meta, meta["model"]), p1.cost_uncached(meta, meta["model"])
    return dict(path=str(path), **meta, **counts, failures=failures, harness_errors=harness_errors,
                cost_usd=billed, cost_uncached_usd=uncached)


def aggregate(records):
    keys = ("total", "passed", "boundary", "boundary_passed", "random", "random_passed", "calls",
            "tokens_in", "tokens_out", "cache_read", "cache_write", "wall_s", "cost_usd", "cost_uncached_usd")
    return {key: sum(row.get(key, 0) for row in records) for key in keys} | {
        "built": sum(bool(row["build_ok"]) for row in records), "trials": len(records)}


def report(roots):
    records = [score_trial(path.parent) for root in roots
               for path in sorted(Path(root).glob("*/*/*/trial-*/meta.json"))]
    if not records:
        raise ValueError("no trial metadata found")
    lines = ["# P5 file-program results", "", "Outcome and every regular output file must match exactly; empty directories are ignored.",
             "All metrics are info only; there is no go/no-go bar.", ""]
    for title, group_keys in [("Pooled", ("model", "arm")), ("Per program", ("program", "model", "arm"))]:
        lines += [f"## {title}", "", "| Group | Built | Pass | Boundary | Random | Calls | Tokens in/out | Cache read/write | Cost $ | Uncached $ | Wall s |",
                  "|---|---|---|---|---|---|---|---|---|---|---|"]
        groups = defaultdict(list)
        for row in records:
            groups[tuple(row[key] for key in group_keys)].append(row)
        for key, values in sorted(groups.items()):
            m = aggregate(values)
            lines.append(f"| {' / '.join(key)} | {m['built']}/{m['trials']} | {m['passed']}/{m['total']} | "
                         f"{m['boundary_passed']}/{m['boundary']} | {m['random_passed']}/{m['random']} | {m['calls']} | "
                         f"{m['tokens_in']}/{m['tokens_out']} | {m['cache_read']}/{m['cache_write']} | "
                         f"{m['cost_usd']:.6f} | {m['cost_uncached_usd']:.6f} | {m['wall_s']:.3f} |")
        lines.append("")
    lines += ["## Failing cases by trial", ""]
    for row in records:
        lines.append(f"- {row['program']}/{row['arm']}/{row['model']}/trial-{row['trial']}: " +
                     (", ".join(row["failures"]) or "none"))
    lines += ["", "## Harness errors by trial (always fail, including expected-error cases)", ""]
    for row in records:
        lines.append(f"- {row['program']}/{row['arm']}/{row['model']}/trial-{row['trial']}: " +
                     (", ".join(row["harness_errors"]) or "none"))
    return "\n".join(lines) + "\n", records


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("roots", nargs="+", type=Path)
    parser.add_argument("--report", type=Path, help="Markdown destination (default: first root/report.md)")
    args = parser.parse_args()
    text, _ = report(args.roots)
    destination = args.report or args.roots[0] / "report.md"
    destination.parent.mkdir(parents=True, exist_ok=True)
    destination.write_text(text)
    print(text, end="")


if __name__ == "__main__":
    main()
