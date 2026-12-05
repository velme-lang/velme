import csv
from decimal import Decimal, ROUND_HALF_UP
from pathlib import Path

def num(text):
    try:
        return Decimal(text)
    except Exception:
        return Decimal(0)

def letter(score):
    for cutoff, grade in [(90, "A"), (80, "B"), (70, "C"), (60, "D")]:
        if score >= cutoff:
            return grade
    return "F"

def main():
    path = Path("data/scores.csv")
    rows = list(csv.DictReader(path.open())) if path.exists() else []
    students = []
    for r in rows:
        q, h, e = num(r["quiz"]), num(r["homework"]), num(r["exam"])
        final = int((q * Decimal("0.2") + h * Decimal("0.3") + e * Decimal("0.5")).quantize(0, ROUND_HALF_UP))
        students.append(dict(r, quiz=q, homework=h, exam=e, final=final, letter=letter(final)))
    students.sort(key=lambda s: -s["final"])  # stable: ties keep file order
    Path("out/reports").mkdir(parents=True, exist_ok=True)
    ranking = []
    for s in students:
        rank = 1 + sum(o["final"] > s["final"] for o in students)
        ranking.append(f"{rank} {s['name']} {s['final']} {s['letter']}")
        Path(f"out/reports/{s['id']}.txt").write_text(
            f"Name: {s['name']}\nQuiz: {s['quiz']}\nHomework: {s['homework']}\nExam: {s['exam']}\n"
            f"Final: {s['final']} ({s['letter']})\nRank: {rank} of {len(students)}\n")
    Path("out/ranking.txt").write_text("".join(l + "\n" for l in ranking))



def decide(case):
    """Comparison source adapted to an in-memory filesystem; not a scoring oracle."""
    from referencefs import execute
    return execute(main, globals(), case, "gradebook")
