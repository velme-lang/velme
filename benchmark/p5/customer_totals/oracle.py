"""Independent requirements oracle; no reference implementation imports."""
import re
from decimal import Decimal, localcontext


class Unspecified(Exception):
    """The requirements do not define this case."""


def decide(case):
    files = case["files"]
    if any(p.startswith("data/orders.csv/") for p in files):
        raise Unspecified("Input is a directory")
    lines = files.get("data/orders.csv", "").split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    if len(lines) > 1000:
        raise Unspecified("More than 1 000 rows")
    rows = []
    for line in lines:
        if not line or line == "order_id,customer,amount":
            continue
        cells = line.split(",")
        if (len(cells) == 3 and cells[0] and cells[1]
                and re.fullmatch(r"-?[0-9]+(?:\.[0-9]+)?", cells[2])):
            whole, _, fraction = cells[2].lstrip("-").partition(".")
            if len(whole) > 9 or len(fraction) > 6:
                raise Unspecified("Amount outside the 9+6 digit domain")
            rows.append(cells)
    output = {p: t for p, t in files.items() if p.startswith("out/")}
    with localcontext() as ctx:
        ctx.prec = 28 + sum(len(r[2]) for r in rows)
        totals = {}
        for _, customer, text in rows:
            count, amount = totals.get(customer, (0, Decimal(0)))
            totals[customer] = count + 1, amount + Decimal(text)
        lines = []
        for customer, (count, amount) in totals.items():
            text = format(amount, "f") if amount else "0"
            if "." in text:
                text = text.rstrip("0").rstrip(".")
            lines.append(f"{customer}: {count} orders, total {text}\n")
    output["out/totals.txt"] = "".join(lines)
    return dict(outcome="ok", files=dict(sorted(output.items())))
