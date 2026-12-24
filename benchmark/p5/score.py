"""Exact outcome + full tree scoring, per program and pooled per model; no go bar."""
import argparse
import json
import tomllib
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


def fuel_exhausted(row):
    """Count cases, once each, with a structured VL0601 diagnostic."""
    def carries(value):
        if isinstance(value, dict):
            return value.get("code") == "VL0601" or any(carries(v) for v in value.values())
        return isinstance(value, list) and any(carries(v) for v in value)
    diagnostic = row.get("diagnostic", row.get("diagnostics", []))
    if isinstance(diagnostic, str):
        try:
            diagnostic, _ = json.JSONDecoder().raw_decode(diagnostic.lstrip())
        except ValueError:
            return False
    return carries(diagnostic)


def body_share(build, predicate):
    """Only lock-selected goal bodies count; stale artifacts and manifests do not."""
    lock = build / "velme.lock"
    if not lock.exists() or not (build / ".velme/artifacts").is_dir():
        return None, None
    goals = tomllib.loads(lock.read_text()).get("goal", [])
    if not goals:
        return None, None
    selected = {}
    for goal in goals:
        artifact = build / ".velme/artifacts" / (goal["artifact"].replace(":", "-") + ".json")
        try:
            selected[goal["name"]] = json.loads(artifact.read_text())["ir"]
        except FileNotFoundError:
            return None, None

    def bind(call, locals_, types, optional=False):
        target = selected[call["goal"]]
        output = target["output"]
        if "for" in call:
            output = {"t": "List", "of": output}
        if optional and output["t"] != "Optional":
            output = {"t": "Optional", "of": output}
        name = call["binding"]
        if locals_.get(name, {}).get("t") != "Optional":
            locals_[name] = output
        types.update(target.get("types", {}))

    used = 0
    for ir in selected.values():
        locals_, types = {}, dict(ir.get("types", {}))
        for call in ir.get("calls", []):
            if call["kind"] == "call":
                bind(call, locals_, types)
            elif call["kind"] == "gate":
                for arm in call["arms"]:
                    for child in arm["calls"]:
                        bind(child, locals_, types, optional="otherwise" not in call)
                for child in call.get("otherwise", []):
                    bind(child, locals_, types)
        used += predicate(dict(ir, types=types, call_locals=locals_))
    return used, len(goals)


def any_node(node, predicate):
    if isinstance(node, dict):
        return predicate(node) or any(any_node(v, predicate) for v in node.values())
    return isinstance(node, list) and any(any_node(v, predicate) for v in node)


def map_share(build):
    return body_share(build, lambda ir: any_node(ir["body"], lambda node:
        node.get("kind") == "group_by"
        or (node.get("kind") == "builtin" and node.get("name") == "get")))


DATE_RESULTS = {"date", "add_days", "add_months", "add_years", "end_of_month"}
DATE_BUILTINS = DATE_RESULTS | {"parse_date", "format_date", "days_between", "months_between",
                               "years_between", "weekday"}


def typed_body_uses(ir, predicate):
    """Visit a body with the types of its inputs, call bindings and lexical locals."""
    text_calls = {"to_fixed", "trim", "lower", "upper", "replace", "join", "concat", "to_text", "encode_json",
                  "format_date"}
    types = ir.get("types", {})

    def function_scope(node, env):
        # Local values and functions have separate namespaces.
        return env | {("fn", fn["name"]): fn["output"] for fn in node.get("fns", [])
                      if "name" in fn and "output" in fn}

    def infer(node, env):
        if not isinstance(node, dict):
            return {}
        kind = node.get("kind")
        if kind == "literal":
            return node.get("type", {})
        if kind in ("input", "local"):
            return env.get(node.get("name"), {})
        if kind == "letfn":
            return infer(node.get("body"), function_scope(node, env))
        if kind == "apply":
            return env.get(("fn", node.get("fn")), {})
        if kind == "record":
            return {"t": "Record", "name": node.get("type")}
        if kind == "field":
            owner = infer(node.get("of"), env)
            if owner.get("t") == "Date" and node.get("field") in ("year", "month", "day"):
                return {"t": "Number"}
            return dict(types.get(owner.get("name"), {}).get("fields", [])).get(node.get("field"), {})
        if kind == "list":
            return {"t": "List", "of": node.get("of", {})}
        if kind == "map_lit":
            return {"t": "Map", "key": node.get("key", {}), "value": node.get("value", {})}
        if kind == "group_by":
            source = infer(node.get("list"), env)
            function = node.get("fn", {})
            nested = env | {function.get("param"): source.get("of", {})}
            return {"t": "Map", "key": infer(function.get("body"), nested), "value": source}
        if kind == "to_map":
            function = node.get("fn", {})
            nested = env | {function.get("param"): infer(node.get("list"), env).get("of", {})}
            return {"t": "Map", "value": infer(function.get("value"), nested)}
        if kind == "builtin":
            name, args = node.get("name"), node.get("args", [])
            if name in DATE_RESULTS:
                return {"t": "Date"}
            if name == "parse_date":
                return {"t": "Optional", "of": {"t": "Date"}}
            if name in ("minimum", "maximum") and args:
                return {"t": "Optional", "of": infer(args[0], env).get("of", {})}
            if name in text_calls:
                return {"t": "Text"}
            if name in ("split", "split_csv"):
                return {"t": "List", "of": {"t": "Text"}}
            if name in ("at", "find") and args:
                return infer(args[0], env).get("of", {})
            if name == "keys" and args:
                return {"t": "List", "of": infer(args[0], env).get("key", {})}
            if name == "get" and len(args) in (2, 3):
                value = infer(args[0], env).get("value", {})
                if len(args) == 3:
                    return value or infer(args[2], env)
                return {"t": "Optional", "of": value}
            if name == "slice" and args:
                return infer(args[0], env)
        if kind == "effect" and node.get("op") == "today":
            return {"t": "Date"}
        if kind == "binary" and node.get("op") == "add":
            return infer(node.get("left"), env)
        if kind == "if":
            return infer(node.get("then"), env)
        if kind == "unwrap_or":
            return infer(node.get("default"), env)
        if kind == "let":
            nested = dict(env)
            for name, value in node.get("bind", []):
                nested[name] = infer(value, nested)
            return infer(node.get("body"), nested)
        if kind in ("filter", "sort_by"):
            return infer(node.get("list"), env)
        if kind == "find":
            return {"t": "Optional", "of": infer(node.get("list"), env).get("of", {})}
        if kind == "reduce":
            return infer(node.get("init"), env)
        if kind == "map":
            nested = dict(env)
            nested[node["fn"]["param"]] = infer(node.get("list"), env).get("of", {})
            return {"t": "List", "of": infer(node["fn"].get("body"), nested)}
        return {}

    def visit(node, env):
        if isinstance(node, list):
            return any(visit(v, env) for v in node)
        if not isinstance(node, dict):
            return False
        kind = node.get("kind")
        if predicate(node, env, infer):
            return True
        if kind == "let":
            env = dict(env)
            for name, value in node.get("bind", []):
                if visit(value, env):
                    return True
                env[name] = infer(value, env)
            return visit(node.get("body"), env)
        if kind in ("map", "filter", "sort_by", "reduce", "group_by", "any", "all", "find"):
            nested = dict(env)
            function = node.get("key" if kind == "sort_by" else "fn", {})
            nested[function.get("param")] = infer(node.get("list"), env).get("of", {})
            if kind == "reduce":
                nested[function.get("acc")] = infer(node.get("init"), env)
            return (visit(node.get("list"), env) or visit(node.get("init"), env)
                    or visit(function.get("body"), nested))
        if kind == "to_map":
            function = node.get("fn", {})
            nested = env | {function.get("param"): infer(node.get("list"), env).get("of", {})}
            return (visit(node.get("list"), env) or visit(function.get("key"), nested)
                    or visit(function.get("value"), nested))
        if kind == "letfn":
            env = function_scope(node, env)
            for function in node.get("fns", []):
                nested = dict(env)
                nested.update(function.get("params", []))
                if visit(function.get("body"), nested):
                    return True
            return visit(node.get("body"), env)
        return any(visit(v, env) for v in node.values())
    return visit(ir["body"], dict(ir.get("inputs", [])) | ir.get("call_locals", {}))


def new_forms_share(build):
    """Distinguish Text overloads from numeric add and list contains."""
    forms = {"split_csv", "at", "slice", "parse_number", "to_fixed", "trim", "lower", "upper",
             "replace", "starts_with", "ends_with", "join"}

    def uses(node, env, infer):
        if node.get("kind") == "builtin":
            name, args = node.get("name"), node.get("args", [])
            return (name in forms or (name == "round" and len(args) >= 2)
                    or (name == "contains" and args and infer(args[0], env).get("t") == "Text"))
        return (node.get("kind") == "binary" and node.get("op") == "add"
                and infer(node, env).get("t") == "Text")
    return body_share(build, lambda ir: typed_body_uses(ir, uses))


def date_forms_share(build):
    """Count each locked body with a Date operation, field access or literal once."""
    def uses(node, env, infer):
        kind = node.get("kind")
        if kind == "literal":
            return node.get("type", {}).get("t") == "Date"
        if kind == "effect":
            return node.get("op") == "today"
        if kind == "field":
            owner = infer(node.get("of"), env)
            return (infer(node, env).get("t") == "Date"
                    or (owner.get("t") == "Date" and node.get("field") in ("year", "month", "day")))
        if kind == "sort_by":
            function = node.get("key", {})
            item = infer(node.get("list"), env).get("of", {})
            return infer(function.get("body"), env | {function.get("param"): item}).get("t") == "Date"
        if kind == "builtin":
            name, args = node.get("name"), node.get("args", [])
            if name in DATE_BUILTINS:
                return True
            if args and name in ("to_text", "minimum", "maximum"):
                arg = infer(args[0], env)
                return (arg if name == "to_text" else arg.get("of", {})).get("t") == "Date"
        return False
    return body_share(build, lambda ir: typed_body_uses(ir, uses))


def score_trial(path):
    meta = json.loads((path / "meta.json").read_text())
    name = meta["program"]
    if meta["arm"] == "draft":
        raise ValueError(f"{path}: score the authoring benchmark with score_draft.py")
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
    locked_build = meta["arm"] == "velme" and meta["build_ok"]
    maps, bodies = map_share(path / "build") if locked_build else (None, None)
    forms, _ = new_forms_share(path / "build") if locked_build else (None, None)
    date_forms, _ = date_forms_share(path / "build") if locked_build else (None, None)
    return dict(path=str(path), **meta, **counts, failures=failures, harness_errors=harness_errors,
                vl0601=sum(fuel_exhausted(row) for row in rows), map_goals=maps, new_forms_goals=forms,
                date_forms_goals=date_forms, goals=bodies,
                cost_usd=billed, cost_uncached_usd=uncached)


def aggregate(records):
    keys = ("total", "passed", "boundary", "boundary_passed", "random", "random_passed", "calls",
            "tokens_in", "tokens_out", "cache_read", "cache_write", "wall_s", "cost_usd", "cost_uncached_usd",
            "vl0601", "map_goals", "new_forms_goals", "date_forms_goals", "goals")
    return {key: sum(row.get(key, 0) or 0 for row in records) for key in keys} | {
        "built": sum(bool(row["build_ok"]) for row in records), "trials": len(records)}


def report(roots):
    records = [score_trial(path.parent) for root in roots
               for path in sorted(Path(root).glob("*/*/*/trial-*/meta.json"))]
    if not records:
        raise ValueError("no trial metadata found")
    lines = ["# P5 file-program results", "", "Outcome and every regular output file must match exactly; empty directories are ignored.",
             "All metrics are info only; there is no go/no-go bar.", ""]
    for title, group_keys in [("Pooled", ("model", "arm")), ("Per program", ("program", "model", "arm"))]:
        lines += [f"## {title}", "", "| Group | Built | Pass | Boundary | Random | Calls | Tokens in/out | Cache read/write | Cost $ | Uncached $ | Wall s | VL0601 | group_by/get share | New-forms share | Date-forms share | Goals/build |",
                  "|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|"]
        groups = defaultdict(list)
        for row in records:
            groups[tuple(row[key] for key in group_keys)].append(row)
        for key, values in sorted(groups.items()):
            m = aggregate(values)
            share = "n/a" if any(r["goals"] is None for r in values) else f"{m['map_goals']}/{m['goals']}"
            builds = [r for r in values if r["goals"] is not None]
            form_share = f"{m['new_forms_goals']}/{m['goals']}" if builds else "n/a"
            date_share = f"{m['date_forms_goals']}/{m['goals']}" if builds else "n/a"
            mean_goals = f"{sum(r['goals'] for r in builds) / len(builds):.2f}" if builds else "n/a"
            lines.append(f"| {' / '.join(key)} | {m['built']}/{m['trials']} | {m['passed']}/{m['total']} | "
                         f"{m['boundary_passed']}/{m['boundary']} | {m['random_passed']}/{m['random']} | {m['calls']} | "
                         f"{m['tokens_in']}/{m['tokens_out']} | {m['cache_read']}/{m['cache_write']} | "
                         f"{m['cost_usd']:.6f} | {m['cost_uncached_usd']:.6f} | {m['wall_s']:.3f} | "
                         f"{m['vl0601']} | {share} | {form_share} | {date_share} | {mean_goals} |")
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
