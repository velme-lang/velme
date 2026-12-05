import csv
from pathlib import Path

CATEGORIES = ["groceries", "rent", "transport", "dining", "utilities", "income", "other"]

def main():
    path = Path("data/bank.csv")
    rows = list(csv.DictReader(path.open())) if path.exists() else []
    totals = {c: 0.0 for c in CATEGORIES}
    biggest = None
    for row in rows:
        try:
            amount = float(row["amount"] or 0)
        except ValueError:
            amount = 0
        cat = row["category"] if row["category"] in CATEGORIES[:-1] else "other"
        totals[cat] += amount
        if amount < 0 and (biggest is None or amount < float(biggest["amount"])):
            biggest = row
    lines = [f"{c}: {t:.2f}" for c, t in totals.items()]
    lines.append(f"Net: {sum(totals.values()):.2f}")
    if biggest:
        lines.append(f"Biggest spend: {-float(biggest['amount']):.2f} {biggest['description']} "
                     f"on {biggest['date']} ({biggest['category']})")
    else:
        lines.append("Biggest spend: none")
    Path("out").mkdir(exist_ok=True)
    Path("out/summary.txt").write_text("\n".join(lines) + "\n")



def decide(case):
    """Comparison source adapted to an in-memory filesystem; not a scoring oracle."""
    from referencefs import execute
    return execute(main, globals(), case, "expenses")
