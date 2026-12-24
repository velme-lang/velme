"""The P5 programs in pure form (D-378): a file or an HTTP answer is an input, and the result is returned.

Pure inputs become the case the existing oracle reads, and the files it answers with become the pure result. The
held-out sidecars go through the same two steps at run time; nothing is copied or generated again.
"""
import csv
import re
from datetime import date

from harness import HERE, cases, module, p1

PROGRAMS = ("expenses", "invoices", "price_alert", "bom_rollup", "gradebook", "renewals", "customer_totals",
            "invoice_due")

# Programs with one input file and one output file: the input's name, its file, the result's file.
SINGLE = dict(
    expenses=("bank", "data/bank.csv", "out/summary.txt"),
    bom_rollup=("parts", "bom/parts.json", "out/rollup.txt"),
    customer_totals=("orders", "data/orders.csv", "out/totals.txt"),
    renewals=("subscriptions", "data/subscriptions.csv", "out/reminders.txt"),
    invoice_due=("invoices", "data/invoices.csv", "out/invoice_due.txt"),
    gradebook=("scores", "data/scores.csv", None),
)
DATED = ("renewals", "invoice_due")


class Outside(Exception):
    """Inputs the pure requirements don't describe."""


def folder(name):
    if name not in PROGRAMS:
        raise ValueError(f"no pure form: {name}")
    return HERE / name / "pure"


def requirements(name):
    return (folder(name) / "requirements.md").read_text(encoding="utf-8")


def signature(name):
    return (folder(name) / "signature.velme").read_text(encoding="utf-8")


def input_files(case):
    return {path: text for path, text in case["files"].items() if not path.startswith("out/")}


def to_inputs(name, case):
    """The pure inputs of a case, or None when it has no pure form."""
    files = input_files(case)
    if name == "invoices":
        if "invoices" in files or not any(path.startswith("invoices/") for path in files):
            return None  # The folder is missing, or not a folder.
        paths = sorted((path for path in files if not path.endswith("/")), key=lambda path: path.encode("utf-8"))
        return dict(files=[dict(path=path, text=files[path]) for path in paths])
    if name == "price_alert":
        if case["http"] is None:
            return None  # The connection was refused.
        return dict(status=case["http"]["status"], body=case["http"]["body"],
                    threshold=p1.Decimal(case["args"]["threshold"]))
    key, path, _ = SINGLE[name]
    if set(files) - {path}:
        raise ValueError(f"{name}: a case has other input files")
    inputs = {key: files.get(path, "")}
    if name in DATED:
        inputs["today"] = case["args"]["today"]
    return inputs


def to_case(name, inputs):
    """The oracle's case for pure inputs. Raises Outside for inputs the oracles don't guard against themselves."""
    if name == "invoices":
        paths = [file["path"] for file in inputs["files"]]
        if any(not re.fullmatch(r"invoices/[^/]+", path) for path in paths):
            raise Outside("a path is not invoices/NAME")
        if paths != sorted(set(paths), key=lambda path: path.encode("utf-8")):
            raise Outside("the paths are not in byte order, each once")
        return dict(files={"invoices/": ""} | {file["path"]: file["text"] for file in inputs["files"]},
                    args={}, http=None)
    if name == "price_alert":
        return dict(files={}, args=dict(threshold=format(inputs["threshold"], "f")),
                    http=dict(status=inputs["status"], body=inputs["body"]))
    key, path, _ = SINGLE[name]
    text = inputs[key]
    if name in ("expenses", "gradebook", "renewals"):
        try:
            fields = [field for row in csv.reader(text.split("\n")) for field in row]
        except csv.Error as error:
            raise Outside("the lines are not CSV") from error
        if any(field != field.strip() for field in fields):
            raise Outside("there is whitespace around a field")
    if name == "invoice_due" and text:
        check_invoices(text, inputs["today"])
    # An empty text means the same as a missing file did.
    return dict(files={path: text} if text else {}, args=dict(today=inputs["today"]) if name in DATED else {},
                http=None)


def check_invoices(text, today):
    """The contract invoice_due's requirements state and its oracle relies on."""
    header, *lines = text.splitlines()
    if header != "id,issue,term_days,monthly,birth":
        raise Outside("the first line is not the header")
    for line in filter(None, lines):
        fields = line.split(",")
        if len(fields) != 5:
            raise Outside("an invoice does not have five fields")
        id_, issue, term, monthly, birth = fields
        try:
            dates = [date.fromisoformat(value) for value in (issue, birth)]
        except ValueError as error:
            raise Outside("a date is not valid") from error
        if (not re.fullmatch(r"[A-Za-z0-9]+", id_) or not re.fullmatch(r"[0-9]+", term) or int(term) > 365
                or monthly not in ("yes", "no") or [day.isoformat() for day in dates] != [issue, birth]
                or birth > today):
            raise Outside("an invoice breaks the stated contract")


def to_result(name, inputs, files):
    """The pure result in the oracle's output files. A file that was there before the run is not part of it."""
    if name == "invoices":
        paths = [f"out/{file['path']}.txt" for file in inputs["files"]] + ["out/summary.txt"]
        return [dict(path=path, text=files[path]) for path in paths]
    if name == "gradebook":
        rows = [line for line in inputs["scores"].split("\n")[1:] if line]
        paths = [f"out/reports/{row.split(',')[0]}.txt" for row in rows]
        return dict(ranking=files["out/ranking.txt"], reports=[dict(path=path, text=files[path]) for path in paths])
    return files["out/alert.txt" if name == "price_alert" else SINGLE[name][2]]


def oracle_answer(name, inputs):
    """(the right result, None), or (None, why the oracle can't say). It never raises for inputs of the right types."""
    oracle = module(HERE / name / "oracle.py", f"p5_pure_oracle_{name}")
    try:
        decided = oracle.decide(to_case(name, inputs))
        if decided["outcome"] != "ok":
            return None, "outside: the original program fails"
        return to_result(name, inputs, decided["files"]), None
    except (Outside, oracle.Unspecified) as why:
        return None, f"outside: {why}"
    except Exception as error:  # The oracles were written for valid cases, and a draft can hold anything.
        return None, f"oracle-crash: {type(error).__name__}"


def heldout_inputs(name):
    """(the held-out cases in pure form, the ids left out). A runner calls it only after the build ended."""
    rows, left_out = [], []
    for case in cases(name):
        inputs = to_inputs(name, case)
        if inputs is None:
            left_out.append(case["id"])
        else:
            rows.append(dict(id=case["id"], inputs=inputs))
    return rows, left_out


def heldout_expected(name):
    """id -> the expected pure result. Only the scorer calls it."""
    expected = {row["id"]: row for row in cases(name, "expected.jsonl")}
    results = {}
    for row in heldout_inputs(name)[0]:
        answer = expected[row["id"]]
        if answer["outcome"] != "ok":
            raise ValueError(f"{row['id']}: an expected failure has no pure form")
        results[row["id"]] = to_result(name, row["inputs"], answer["files"])
    return results
