"""Filesystem reference for the file-program benchmark."""
import calendar
import csv
from datetime import date, timedelta
from pathlib import Path


def run(today: str) -> None:
    as_of = date.fromisoformat(today)
    source = Path("data/invoices.csv")
    lines = ["id|due|overdue_days|next_month|discount_percent\n"]
    if source.exists():
        with source.open() as stream:
            for row in csv.DictReader(stream):
                issue = date.fromisoformat(row["issue"])
                due = issue + timedelta(days=int(row["term_days"]))
                overdue = max(0, (as_of - due).days)
                next_month = "-"
                if row["monthly"] == "yes":
                    year, month0 = divmod(issue.year * 12 + issue.month, 12)
                    month = month0 + 1
                    next_month = date(year, month, min(issue.day, calendar.monthrange(year, month)[1])).isoformat()
                birth = date.fromisoformat(row["birth"])
                age = as_of.year - birth.year - ((as_of.month, as_of.day) < (birth.month, birth.day))
                discount = 10 if age >= 65 else 0
                lines.append(f"{row['id']}|{due}|{overdue}|{next_month}|{discount}\n")
    Path("out").mkdir(exist_ok=True)
    Path("out/invoice_due.txt").write_text("".join(lines))


def decide(case):
    from referencefs import execute
    return execute(run, globals(), case, "invoice_due")
