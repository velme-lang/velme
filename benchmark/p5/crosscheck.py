"""Report every oracle/reference disagreement; never use the reference for scoring."""
import argparse
import json
from pathlib import Path

from harness import HERE, NAMES, cases, module
from score import regular_result

READINGS = {
    "customer_totals": "Skip malformed literal CSV rows; exact decimal sums, first accepted appearance order, repeated order ids count.",
    "expenses": "Missing or unparseable amount counts as 0; zero money has no minus sign.",
    "invoices": "An empty invoices folder succeeds with three zero counts; fractional days is outside the promised whole-number input domain and is never generated.",
    "price_alert": "Only status 200 with all three correctly typed members is usable; connection failure is an error; decimals use shortest plain form.",
    "bom_rollup": "Missing or non-array/invalid parts gives an empty rollup; cost uses shortest plain decimal and part count is a whole number (1, not 1.0).",
    "gradebook": "Missing or header-only input gives an empty ranking and no report files; empty directories are ignored on both sides, per fix-round adjudication.",
    "renewals": "Calendar-day offsets are inclusive 0 through 14; price always has two decimals; ties retain input order.",
}


def compare():
    output = []
    for name in NAMES:
        oracle = module(HERE / name / "oracle.py", f"cross_oracle_{name}")
        reference = module(HERE / name / "reference.py", f"cross_reference_{name}")
        for case in cases(name):
            expected, actual = oracle.decide(case), reference.decide(case)
            output.append(dict(program=name, id=case["id"], agrees=regular_result(expected) == regular_result(actual),
                               oracle=expected, reference=actual, reading=READINGS[name]))
    return output


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    rows = compare()
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text("".join(json.dumps(row, ensure_ascii=False) + "\n" for row in rows))
    for name in NAMES:
        selected = [row for row in rows if row["program"] == name]
        print(f"info only: {name}: {sum(row['agrees'] for row in selected)}/{len(selected)} agree")
    print(f"info only: total: {sum(row['agrees'] for row in rows)}/{len(rows)} agree; every disagreement saved to {args.out}")
