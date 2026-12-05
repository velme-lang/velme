import json
from decimal import Decimal
from pathlib import Path

def main():
    path = Path("bom/parts.json")
    try:
        parts = json.loads(path.read_text(), parse_float=Decimal)
    except (OSError, ValueError):
        parts = []
    if not (isinstance(parts, list) and all(
            isinstance(p, dict)
            and all(isinstance(p.get(k), str) for k in ("id", "parent", "name"))
            and all(isinstance(p.get(k), (int, Decimal)) and not isinstance(p[k], bool)
                    for k in ("unit_cost", "quantity"))
            and p["unit_cost"] >= 0 for p in parts)):
        parts = []
    children = {}
    for p in parts:
        if p["parent"] != p["id"]:
            children.setdefault(p["parent"], []).append(p)

    rolled = {}

    def roll(part, depth=0):
        key = (part["id"], depth)
        if key in rolled:
            return rolled[key]
        kids = children.get(part["id"], []) if depth < 100 else []
        cost = Decimal(part["unit_cost"]) + sum((k["quantity"] * roll(k, depth + 1)[0] for k in kids), Decimal(0))
        count = sum((k["quantity"] * roll(k, depth + 1)[1] for k in kids)) if kids else 1
        rolled[key] = cost, count
        return cost, count

    lines = []
    for p in parts:
        if p["id"] in children:
            cost, count = roll(p)
            lines.append(f"{p['id']} {p['name']}: cost {cost.normalize():f}, parts {int(count)}")
    Path("out").mkdir(exist_ok=True)
    Path("out/rollup.txt").write_text("".join(l + "\n" for l in lines))



def decide(case):
    """Comparison source adapted to an in-memory filesystem; not a scoring oracle."""
    from referencefs import execute
    return execute(main, globals(), case, "bom_rollup")
