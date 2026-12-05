"""Reference behaviour derived solely from expenses/requirements.md."""

import csv
from decimal import Decimal, InvalidOperation, localcontext
from io import StringIO
import re


class Unspecified(Exception):
    """The requirements do not define this case."""


CATEGORIES = ("groceries", "rent", "transport", "dining", "utilities", "income", "other")


def amount(text):
    try:
        value = Decimal(text)
    except InvalidOperation:
        return Decimal(0)
    if not value.is_finite():
        return Decimal(0)
    if not re.fullmatch(r"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)", text):
        raise Unspecified("Amounts must be plain signed decimals without whitespace")
    if value.as_tuple().exponent < -2:
        raise Unspecified("Amounts have at most two decimal places")
    return value


def money(value):
    return "0.00" if value == 0 else format(value, ".2f")


def decide(case: dict) -> dict:
    files = case["files"]
    output = {path: text for path, text in files.items() if path.startswith("out/")}
    raw = files.get("data/bank.csv")
    if raw is None and any(path.startswith("data/bank.csv/") for path in files):
        raise Unspecified("The bank input is a directory")
    totals = dict.fromkeys(CATEGORIES, Decimal(0))
    biggest = None
    with localcontext() as context:
        context.prec = max(28, 2 * len(raw or ""))
        if raw is not None:
            lines = raw.split("\n")
            if not lines or lines[0] != "date,description,category,amount":
                raise Unspecified("The input must start with the stated header")
            for line in lines[1:]:
                if line == "":
                    continue
                try:
                    row = next(csv.reader(StringIO(line), strict=True))
                except csv.Error as error:
                    raise Unspecified("Malformed CSV quoting") from error
                if len(row) == 3:
                    row.append("")
                if len(row) != 4:
                    raise Unspecified("A transaction needs date, description, category and amount")
                date, description, category, text = row
                value = amount(text)
                totals[category if category in CATEGORIES[:6] else "other"] += value
                if value < 0 and (biggest is None or value < biggest[0]):
                    biggest = value, description, date, category
        lines = [f"{category}: {money(totals[category])}\n" for category in CATEGORIES]
        lines.append(f"Net: {money(sum(totals.values(), Decimal(0)))}\n")
        if biggest is None:
            lines.append("Biggest spend: none\n")
        else:
            value, description, date, category = biggest
            lines.append(f"Biggest spend: {money(-value)} {description} on {date} ({category})\n")
    output["out/summary.txt"] = "".join(lines)
    return {"outcome": "ok", "files": dict(sorted(output.items()))}
