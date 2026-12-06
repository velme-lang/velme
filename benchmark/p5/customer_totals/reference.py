"""Comparison implementation, executed with the harness's in-memory filesystem."""
import re
from decimal import Decimal, localcontext
from pathlib import Path


def run():
    try:
        text = Path("data/orders.csv").read_text()
    except FileNotFoundError:
        text = ""
    orders = []
    for line in text.split("\n"):
        if line == "order_id,customer,amount":
            continue
        fields = line.split(",")
        if len(fields) != 3 or not all(fields[:2]):
            continue
        if re.fullmatch(r"-?[0-9]+(?:\.[0-9]+)?", fields[2]):
            orders.append((fields[1], Decimal(fields[2])))
    with localcontext() as ctx:
        ctx.prec = 28 + len(text)
        customers = list(dict.fromkeys(c for c, _ in orders))
        lines = []
        for customer in customers:
            amounts = [a for c, a in orders if c == customer]
            amount = sum(amounts, Decimal(0))
            number = format(amount, "f") if amount else "0"
            if "." in number:
                number = number.rstrip("0").rstrip(".")
            lines.append(f"{customer}: {len(amounts)} orders, total {number}\n")
    Path("out").mkdir(exist_ok=True)
    Path("out/totals.txt").write_text("".join(lines))


def decide(case):
    from referencefs import execute
    return execute(run, globals(), case, "customer_totals")
