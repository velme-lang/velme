"""Reference behaviour derived solely from invoices/requirements.md."""

from decimal import Decimal
import json


class Unspecified(Exception):
    """The requirements do not define this case."""


def invalid_constant(text):
    raise ValueError(f"Not a JSON number: {text}")


def invoice(text):
    try:
        data = json.loads(text, parse_float=Decimal, parse_int=Decimal,
                          parse_constant=invalid_constant)
    except ValueError:
        return None
    if not isinstance(data, dict):
        return None
    if not all(isinstance(data.get(key), str) for key in ("id", "customer")):
        return None
    if not all(isinstance(data.get(key), Decimal) for key in ("amount", "days")):
        return None
    if data["days"] != data["days"].to_integral_value():
        return None
    fractional = format(data["amount"], "f").partition(".")[2].rstrip("0")
    if len(fractional) > 2:
        raise Unspecified("Invoice amounts have at most two decimal places")
    return data


def decide(case: dict) -> dict:
    files = case["files"]
    output = {path: text for path, text in files.items() if path.startswith("out/")}
    if "invoices" in files or not any(path.startswith("invoices/") for path in files):
        return {"outcome": "error", "files": dict(sorted(output.items()))}
    paths = [path for path in files if path.startswith("invoices/") and not path.endswith("/")]
    if any("/" in path.removeprefix("invoices/") for path in paths):
        raise Unspecified("Recursive traversal of invoice subfolders is not specified")
    accepted = 0
    for path in sorted(paths, key=lambda path: path.encode("utf-8")):
        data = invoice(files[path])
        if data is None:
            text = "UNKNOWN\nERROR: unreadable invoice\n"
        else:
            errors = []
            if data["amount"] <= 0:
                errors.append("ERROR: amount must be positive")
            if not 1 <= data["days"] <= 60:
                errors.append("ERROR: days must be between 1 and 60")
            accepted += not errors
            text = data["id"] + "\n" + "\n".join(errors or ["OK"]) + "\n"
        output[f"out/{path}.txt"] = text
    output["out/summary.txt"] = (
        f"Total: {len(paths)}\nAccepted: {accepted}\nRejected: {len(paths) - accepted}\n"
    )
    return {"outcome": "ok", "files": dict(sorted(output.items()))}
