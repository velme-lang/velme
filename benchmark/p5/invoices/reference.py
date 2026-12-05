import json
from pathlib import Path

def check(inv):
    if inv is None:
        return ["ERROR: unreadable invoice"]
    errors = []
    if not inv["amount"] > 0:
        errors.append("ERROR: amount must be positive")
    if not 1 <= inv["days"] <= 60:
        errors.append("ERROR: days must be between 1 and 60")
    return errors or ["OK"]

def read(path):
    try:
        inv = json.loads(path.read_text())
        fields = {k: inv[k] for k in ("id", "customer", "amount", "days")}
        ok = all(isinstance(fields[k], str) for k in ("id", "customer")) and all(
            isinstance(fields[k], (int, float)) and not isinstance(fields[k], bool) for k in ("amount", "days"))
        return fields if ok else None
    except (OSError, ValueError, KeyError, TypeError):
        return None

def main():
    accepted = total = 0
    for path in sorted(Path("invoices").iterdir()):
        inv = read(path)
        verdict = check(inv)
        out = Path("out") / f"{path}.txt"
        out.parent.mkdir(parents=True, exist_ok=True)
        out.write_text((inv["id"] if inv else "UNKNOWN") + "\n" + "\n".join(verdict) + "\n")
        total += 1
        accepted += verdict == ["OK"]
    Path("out").mkdir(exist_ok=True)
    Path("out/summary.txt").write_text(
        f"Total: {total}\nAccepted: {accepted}\nRejected: {total - accepted}\n")



def decide(case):
    """Comparison source adapted to an in-memory filesystem; not a scoring oracle."""
    from referencefs import execute
    return execute(main, globals(), case, "invoices")
