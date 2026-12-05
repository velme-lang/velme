"""Reference behaviour derived solely from bom_rollup/requirements.md."""

from decimal import Decimal, localcontext
import json


class Unspecified(Exception):
    """The requirements do not define this case."""


def invalid_constant(text):
    raise ValueError(f"Not a JSON number: {text}")


def plain(value):
    if value == 0:
        return "0"
    text = format(value, "f")
    return text.rstrip("0").rstrip(".") if "." in text else text


def decide(case: dict) -> dict:
    files = case["files"]
    output = {path: text for path, text in files.items() if path.startswith("out/")}
    raw = files.get("bom/parts.json")
    if raw is None and any(path.startswith("bom/parts.json/") for path in files):
        raise Unspecified("The parts input is a directory")
    try:
        parts = json.loads(raw, parse_float=Decimal, parse_int=Decimal,
                           parse_constant=invalid_constant) if raw is not None else None
    except ValueError:
        parts = None
    valid = isinstance(parts, list) and all(
        isinstance(part, dict)
        and all(isinstance(part.get(key), str) for key in ("id", "parent", "name"))
        and all(isinstance(part.get(key), Decimal) for key in ("unit_cost", "quantity"))
        and part["unit_cost"] >= 0
        for part in parts
    )
    lines = []
    if valid:
        by_id = {part["id"]: part for part in parts}
        if len(by_id) != len(parts):
            raise Unspecified("Part ids must be unique")
        if "" in by_id:
            raise Unspecified("Empty part ids conflict with the root parent marker")
        children = {part["id"]: [] for part in parts}
        for part in parts:
            if part["parent"] in by_id and part["parent"] != part["id"]:
                children[part["parent"]].append(part)
        for part in parts:
            seen = set()
            cursor = part
            while True:
                if cursor["id"] in seen:
                    raise Unspecified("The input must be an acyclic forest")
                seen.add(cursor["id"])
                if cursor["parent"] not in by_id:
                    if cursor["parent"] == "" and len(seen) > 100:
                        raise Unspecified("A root chain has at most 99 parents")
                    break
                cursor = by_id[cursor["parent"]]
        numbers = [part[key] for part in parts for key in ("unit_cost", "quantity")]
        precision = 28 + sum(len(value.as_tuple().digits) + abs(value.as_tuple().exponent)
                             for value in numbers) + len(parts)
        with localcontext() as context:
            context.prec = precision
            context.Emax = 999999999999999999
            context.Emin = -999999999999999999
            rolled = {}

            def roll(part):
                key = part["id"]
                if key not in rolled:
                    cost = part["unit_cost"]
                    count = Decimal(0) if children[key] else Decimal(1)
                    for child in children[key]:
                        child_cost, child_count = roll(child)
                        cost += child["quantity"] * child_cost
                        count += child["quantity"] * child_count
                    rolled[key] = cost, count
                return rolled[key]

            for part in parts:
                if children[part["id"]]:
                    cost, count = roll(part)
                    if count != count.to_integral_value():
                        raise Unspecified("Fractional part counts have no whole-number output rule")
                    lines.append(f"{part['id']} {part['name']}: cost {plain(cost)}, parts {plain(count)}\n")
    output["out/rollup.txt"] = "".join(lines)
    return {"outcome": "ok", "files": dict(sorted(output.items()))}
