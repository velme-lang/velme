"""Reference behaviour derived solely from renewals/requirements.md."""

from datetime import date
from decimal import Decimal, InvalidOperation, localcontext
import re


class Unspecified(Exception):
    """The requirements do not define this case."""


def calendar_date(text):
    if not re.fullmatch(r"[0-9]{4}-[0-9]{2}-[0-9]{2}", text):
        raise Unspecified("Dates must have YYYY-MM-DD form")
    try:
        return date.fromisoformat(text)
    except ValueError as error:
        raise Unspecified("Behaviour on an invalid date is not specified") from error


def decide(case: dict) -> dict:
    files = case["files"]
    output = {path: text for path, text in files.items() if path.startswith("out/")}
    today_text = case["args"].get("today")
    if today_text is None:
        raise Unspecified("The case format always supplies today; the oracle cannot read the clock")
    today = calendar_date(today_text)
    raw = files.get("data/subscriptions.csv")
    if raw is None and any(path.startswith("data/subscriptions.csv/") for path in files):
        raise Unspecified("The subscriptions input is a directory")
    due = []
    with localcontext() as context:
        context.prec = max(28, 2 * len(raw or ""))
        if raw is not None:
            lines = raw.split("\n")
            if not lines or lines[0] != "id,service,renews,price":
                raise Unspecified("The input must start with the stated header")
            for line in lines[1:]:
                if line == "":
                    continue
                row = line.split(",")
                if len(row) != 4 or '"' in line:
                    raise Unspecified("Each subscription has four unquoted CSV fields")
                _, service, renews, text = row
                renewal = calendar_date(renews)
                if not re.fullmatch(r"(?:[0-9]+(?:\.[0-9]{1,2})?|\.[0-9]{1,2})", text):
                    raise Unspecified("Prices must be nonnegative decimals with at most two places")
                try:
                    price = Decimal(text)
                except InvalidOperation as error:
                    raise Unspecified("The price must be a decimal") from error
                days = (renewal - today).days
                if 0 <= days <= 14:
                    when = "today" if days == 0 else "in 1 day" if days == 1 else f"in {days} days"
                    due.append((days, f"{renews} {service}: {price:.2f} ({when})\n"))
        output["out/reminders.txt"] = "".join(text for _, text in sorted(due, key=lambda item: item[0])) or (
            "No renewals in the next 14 days\n"
        )
    return {"outcome": "ok", "files": dict(sorted(output.items()))}
