"""Seeded, small file-based cases. Boundary templates precede randomized cases."""
import argparse
import json
import random
from datetime import date, timedelta
from decimal import Decimal

from harness import HERE, NAMES, module, p1

HEADERS = dict(expenses="date,description,category,amount\n", gradebook="id,name,quiz,homework,exam\n",
               renewals="id,service,renews,price\n", customer_totals="order_id,customer,amount\n")
INPUTS = dict(expenses="data/bank.csv", gradebook="data/scores.csv", renewals="data/subscriptions.csv", customer_totals="data/orders.csv")
OUTPUTS = dict(expenses="summary", invoices="summary", price_alert="alert", bom_rollup="rollup",
               gradebook="ranking", renewals="reminders", customer_totals="totals")


def invoice(amount=1, days=30, **extra):
    return dict(id="INV", customer="Dune Foods", amount=amount, days=days, **extra)


def part(i, parent="", cost=1, quantity=1):
    return dict(id=str(i), parent=str(parent), name=f"Part {i}", unit_cost=cost, quantity=quantity)


def candidate(name, i, rng, boundary):
    files, args, http = {}, {}, None
    if name == "expenses":
        amounts = ["-0.01", "0", "0.01", "-10.25", "nonsense", "", "-0.00", "+2.50"]
        rows = []
        for j in range(1 + (i % 9 if boundary else rng.randrange(9))):
            amount = amounts[(i + j) % len(amounts)] if boundary else f"{rng.randrange(-9999, 9999) / 100:.2f}"
            category = ["groceries", "rent", "transport", "dining", "utilities", "income", "other", "repairs"][(i+j) % 8]
            description = '"Hardware Store, Main St"' if j == 0 else f"Purchase {j}"
            rows.append(f"2026-03-01,{description},{category},{amount}\n")
        if boundary and i % 12 == 3:
            rows = ["2026-03-01,First,repairs,-10\n", "2026-03-02,Second,rent,-10\n"]
        if boundary and i % 12 == 4:
            rows = ["2026-03-01,Missing,dining\n"]
        files[INPUTS[name]] = HEADERS[name] + "\n" + "".join(rows)
    elif name == "invoices":
        files["invoices/"] = ""
        if boundary:
            variants = [invoice(a, d) for a in (0, Decimal("0.01"), Decimal("-0.01")) for d in (0, 1, 60, 61)]
            variants += [None, [], "wrong", {}]
            variants += [{k: v for k, v in invoice().items() if k != field} for field in invoice()]
            variants += [dict(invoice(), **{key: value}) for key, value in
                         [("id", 1), ("customer", False), ("amount", "forty"), ("amount", True),
                          ("days", "30"), ("days", False), ("days", 1)]]
            variants += [invoice(extra="ignored")]
            value = variants[i % len(variants)]
            files["invoices/A.json"] = "{" if i % 31 == 30 else p1.dumps(value)
            if i % 9 == 4:
                files["invoices/z.json"] = p1.dumps(invoice(2, 60))
        else:
            for j in range(rng.randrange(1, 6)):
                files[f"invoices/{j}.json"] = p1.dumps(invoice(Decimal(rng.randrange(-2, 8))/100, rng.randrange(-2, 64)))
        if boundary and i in (0, 31):
            files = {}
        if boundary and i in (1, 32):
            files = {"invoices": "not a directory"}
        if boundary and i in (2, 33):
            files = {"invoices/": ""}
    elif name == "price_alert":
        threshold = Decimal("1.06") if boundary else Decimal(rng.randrange(-100, 200))/100
        args["threshold"] = str(threshold)
        rate = threshold + (Decimal([-1, 0, 1][i % 3])/10000 if boundary else Decimal(rng.randrange(-10, 11))/10000)
        quote = dict(base="EUR", date="2026-03-20", rates=dict(USD=rate), ignored=True)
        variants = [quote, quote, quote, {}, [], None, {"base": "EUR", "date": "2026-03-20"}]
        variants += [dict(quote, **{key: value}) for key, value in
                     [("base", 1), ("base", None), ("date", False), ("date", 3),
                      ("rates", []), ("rates", {}), ("rates", {"USD": "1.05"}),
                      ("rates", {"USD": True}), ("rates", {"USD": None})]]
        variants += [{k: v for k, v in quote.items() if k != key} for key in ("base", "date", "rates")]
        value = variants[i % len(variants)] if boundary else quote
        http = dict(status=[200, 404, 500, 201, 204, 301][i % 6] if boundary else 200,
                    body=p1.dumps(value))
        if boundary and i % 11 == 8:
            http["body"] = "<html>not JSON</html>"
        if boundary and i % 17 == 16:
            http = None
    elif name == "bom_rollup":
        depth = [1, 2, 3, 5, 10, 20, 50, 99, 100][i % 9] if boundary else rng.randrange(2, 9)
        parts = [part(j, "" if j == 0 else j-1, Decimal("0.01") if i % 2 else 1, 1) for j in range(depth)]
        if boundary and i % 9 == 2:
            parts += [part("sibling", 0, Decimal("0.50"), 4), part("secondroot"), part("child2", "secondroot", 0, 0)]
        if boundary and i % 9 == 3:
            parts = [part("orphan", "absent"), part("child", "orphan", Decimal("0.03"), 2)]
        if boundary and i == 17:
            parts = [part("A"), part("B"), part("C1", "A", Decimal("0.03"), 2),
                     part("C2", "B", Decimal("0.03"), 3)]
            parts[2]["name"] = parts[3]["name"] = "Shared component"
        if boundary and i == 18:
            parts = [part("A", cost=0), part("B", "A", Decimal("0.03"), Decimal("0.5")),
                     part("C", "A", Decimal("0.03"), Decimal("0.5"))]
        if boundary and i == 19:
            parts = [part("A"), part("B", "A", 1, -1)]
        if boundary and i == 20:
            for entry in parts:
                if not entry["parent"]:
                    entry["quantity"] = 0 if entry["id"] == "0" else 7
                entry["ignored"] = "metadata"
        if not boundary:
            for j in range(1, len(parts)):
                parts[j]["parent"] = str(rng.randrange(j))
                parts[j]["quantity"] = rng.randrange(0, 5)
                parts[j]["unit_cost"] = Decimal(rng.randrange(0, 100))/100
            rng.shuffle(parts)
        raw = p1.dumps(parts)
        if boundary and i in (10, 11, 12, 13, 14, 15):
            raw = ["{", "{}", "null", '[{"id":"x"}]', '[1]', '[]'][i-10]
        if boundary and i == 16:
            raw = p1.dumps([part("lonely", "absent")])
        files["bom/parts.json"] = raw
    elif name == "gradebook":
        scores = ["0", "59.49", "59.5", "60", "69.49", "69.5", "70", "79.49", "79.5",
                  "80", "89.49", "89.5", "90", "100", "bad", ""]
        rows = []
        for j in range(1 + i % 5 if boundary else rng.randrange(1, 7)):
            values = [scores[(i+j) % len(scores)]] * 3 if boundary else [str(rng.randrange(101)) for _ in range(3)]
            if boundary and i % 10 == 6:
                values = ["100", "0", "79"]  # weighted half-up: 59.5
            rows.append(f"s{j},Student {j},{','.join(values)}\n")
        if boundary and i % 10 == 7:
            rows = [f"s{j},Student {j},{v},{v},{v}\n" for j, v in enumerate(("100", "80", "80", "60"))]
        files[INPUTS[name]] = HEADERS[name] + "\n" + "".join(rows)
    elif name == "customer_totals":
        if boundary:
            mode = i % 10
            count = 200 if mode == 9 else 1 if mode == 2 else 12
            rows = []
            for j in range(count):
                customer = f"Customer {j}" if mode in (3, 9) else f"Customer {j % 3}" if mode == 4 else "Ada"
                amount = ["0", "-0.00", "0.10", "-2.25", "1.001"][j % 5]
                rows.append(f"{j},{customer},{amount}\n")
            if mode == 5:
                rows = ["bad\n", "1,,2\n", ",Ada,2\n", "1,Ada,nope\n", "1,Ada,1,extra\n", "1,Bob,2\n"]
            if mode == 6:
                rows = [f"{j},Ada,{a}\n" for j, a in enumerate(("+1", "1e2", " 2", "2 ", ".5", "1.", "NaN", "--1", "0.01"))]
            if mode == 7:
                rows = ["same,Zoe,1.20\n", "same,Ada,-1\n", "same,Zoe,-1.20\n", "same,Ada,0.10\n"]
            if mode == 8:
                rows = ["1,λ,0.01\n", "2, A ,2\n", "3,λ,0.09\n"]
            files[INPUTS[name]] = "" if mode == 0 else HEADERS[name] + "".join(rows)
        else:
            rows = [f"{j},Customer {rng.randrange(1, 20)},{Decimal(rng.randrange(-9999, 9999))/100}\n"
                    for j in range(rng.randrange(1, 201))]
            files[INPUTS[name]] = HEADERS[name] + "".join(rows)
    elif name == "renewals":
        today = date.fromisoformat(["2026-02-20", "2024-02-28", "2024-02-29", "2026-12-31", "2000-02-28", "2100-02-28"][i % 6])
        args["today"] = today.isoformat()
        offsets = [-1, 0, 1, 14, 15, 13] if boundary else [rng.randrange(-20, 30) for _ in range(rng.randrange(1, 8))]
        if boundary and i % 4 == 1:
            offsets = [14, 1, 1, 0, 15, -1]
        if boundary and i == 2:
            offsets = [-1, 15]
        rows = [f"r{j},Service {j},{today + timedelta(days=n)},{['0', '0.01', '42.00', '15.99'][j % 4]}\n" for j, n in enumerate(offsets)]
        files[INPUTS[name]] = HEADERS[name] + "\n" + "".join(rows)
    if boundary and name in INPUTS and i in (0, 30):
        files = {}
    if boundary and name in INPUTS and i in (1, 31):
        files = {INPUTS[name]: HEADERS[name]}
    if boundary and name == "bom_rollup" and i == 0:
        files = {}
    if i % 4 == 0:
        files.update({f"out/{OUTPUTS[name]}.txt": "old output\n"})
    if name == "gradebook" and i % 7 == 0:
        files["out/reports/s0.txt"] = "old student\n"
        files["out/reports/stale.txt"] = "stale student\n"
    return dict(files=files, args=args, http=http)


def generate(name, seed=1):
    oracle = module(HERE / name / "oracle.py", f"p5_{name}_generation_oracle")
    rng, rows, kinds, expected = random.Random(seed), [], [], []
    if name == "invoice_due":
        invoice = module(HERE / name / "gen.py", "p5_invoice_due_generation")
        make_case, count = invoice.candidate, 300
    else:
        def make_case(i, rng, boundary):
            return candidate(name, i, rng, boundary)
        count = 100
    attempt = 0
    while len(rows) < count:
        if attempt >= 1000:
            raise RuntimeError("too many unspecified candidates")
        boundary = len(rows) < count * 3 // 5
        case = make_case(attempt, rng, boundary)
        attempt += 1
        case["id"] = f"{name}-{len(rows)+1:03d}"
        try:
            result = oracle.decide(case)
        except oracle.Unspecified:
            continue
        rows.append(case)
        kinds.append(dict(id=case["id"], kind="boundary" if boundary else "random"))
        expected.append(dict(id=case["id"], **result))
    return {"inputs.jsonl": rows, "kinds.jsonl": kinds, "expected.jsonl": expected}


def write(name, out=None, seed=1):
    out = out or HERE / name / "heldout"
    out.mkdir(parents=True, exist_ok=True)
    for filename, rows in generate(name, seed).items():
        (out / filename).write_text("".join(p1.dumps(row) + "\n" for row in rows))


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--program", choices=NAMES + ("invoice_due",), required=True)
    parser.add_argument("--seed", type=int, default=1)
    parser.add_argument("--out", type=__import__("pathlib").Path)
    args = parser.parse_args()
    write(args.program, args.out, args.seed)
