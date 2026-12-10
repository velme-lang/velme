"""Independent expectations for the valid invoice-date cases."""
from datetime import date


class Unspecified(Exception):
    """The requirements do not define this case."""


def decide(case):
    today = date.fromisoformat(case["args"]["today"])
    files = case["files"]
    lines = ["id|due|overdue_days|next_month|discount_percent"]
    for line in files.get("data/invoices.csv", "").splitlines()[1:]:
        if not line:
            continue
        id_, issue_text, term, monthly, birth_text = line.split(",")
        issue = date.fromisoformat(issue_text)
        due = date.fromordinal(issue.toordinal() + int(term))
        days = max(0, today.toordinal() - due.toordinal())
        next_date = "-"
        if monthly == "yes":
            year = issue.year + (issue.month == 12)
            month = issue.month % 12 + 1
            # Search down from the original day to the first valid target day.
            for day in range(issue.day, 0, -1):
                try:
                    next_date = date(year, month, day).isoformat()
                except ValueError:
                    continue
                break
        birth = date.fromisoformat(birth_text)
        threshold = (birth.year + 65, birth.month, birth.day)
        discount = 10 if (today.year, today.month, today.day) >= threshold else 0
        lines.append(f"{id_}|{due}|{days}|{next_date}|{discount}")
    output = {path: value for path, value in files.items() if path.startswith("out/")}
    output["out/invoice_due.txt"] = "\n".join(lines) + "\n"
    return {"outcome": "ok", "files": dict(sorted(output.items()))}
