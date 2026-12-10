"""Generate 300 seeded invoice cases, including month and birthday boundaries."""
import sys
from datetime import date, timedelta
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from generate import generate, write

HEADER = "id,issue,term_days,monthly,birth\n"
INPUT = "data/invoices.csv"
OUTPUT = "out/invoice_due.txt"


def candidate(i, rng, boundary):
    files = {OUTPUT: "old output\n", "out/keep.txt": "keep\n"} if i % 4 == 0 else {}
    if boundary:
        today = date(2025, 2, 27) + timedelta(days=i % 5)
        if i == 1:
            # A CRLF header must not become an invoice row.
            today = date(2024, 2, 29)
            files[INPUT] = (HEADER + "A,2024-01-31,30,yes,1959-02-28\n").replace("\n", "\r\n")
        elif i % 30 == 1:
            files[INPUT] = HEADER
        elif i % 30:
            year = (2023, 2024, 2025)[i % 3]
            rows = [
                f"A,{year}-01-31,30,yes,1960-02-29",
                f"B,{today - timedelta(days=1)},0,no,1959-03-01",
                f"C,{today - timedelta(days=1)},1,yes,1960-03-01",
                f"D,{today},1,no,1960-02-28",
                f"E,{year}-12-31,1,yes,1990-01-01",
                f"F,{year}-03-31,365,yes,1959-02-28",
            ]
            rng.shuffle(rows)
            files[INPUT] = HEADER + "\n".join(rows) + "\n"
    else:
        today = date(2024, 1, 1) + timedelta(days=rng.randrange(730))
        rows = []
        for j in range(rng.randint(1, 7)):
            issue = today + timedelta(days=rng.randint(-400, 60))
            term = rng.randrange(366)
            monthly = rng.choice(("yes", "no"))
            birth = date(1960, 1, 1) + timedelta(days=rng.randint(-1000, 1000))
            rows.append(f"R{j},{issue},{term},{monthly},{birth}")
        files[INPUT] = HEADER + "\n".join(rows) + "\n"
    return dict(files=files, args={"today": today.isoformat()}, http=None)


def cases(seed=1):
    return generate("invoice_due", seed)


if __name__ == "__main__":
    write("invoice_due")
