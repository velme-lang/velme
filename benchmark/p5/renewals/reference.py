import csv, sys
from datetime import date
from pathlib import Path

def main(today):
    today = date.fromisoformat(today) if today else date.today()
    path = Path("data/subscriptions.csv")
    rows = list(csv.DictReader(path.open())) if path.exists() else []
    due = []
    for r in rows:
        left = (date.fromisoformat(r["renews"]) - today).days
        if 0 <= left <= 14:
            due.append((left, r))
    due.sort(key=lambda d: d[0])
    lines = []
    for left, r in due:
        when = "today" if left == 0 else "in 1 day" if left == 1 else f"in {left} days"
        lines.append(f"{r['renews']} {r['service']}: {float(r['price']):.2f} ({when})")
    Path("out").mkdir(exist_ok=True)
    Path("out/reminders.txt").write_text(
        "\n".join(lines) + "\n" if lines else "No renewals in the next 14 days\n")



def decide(case):
    """Comparison source adapted to an in-memory filesystem; not a scoring oracle."""
    from referencefs import execute
    return execute(main, globals(), case, "renewals")
