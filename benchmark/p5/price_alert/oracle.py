"""Reference behaviour derived solely from price_alert/requirements.md."""

from decimal import Decimal, InvalidOperation
import json
import re


class Unspecified(Exception):
    """The requirements do not define this case."""


def invalid_constant(text):
    raise ValueError(f"Not a JSON number: {text}")


def plain(value):
    if value == 0:
        return "0"
    text = format(value, "f")
    return text.rstrip("0").rstrip(".") if "." in text else text


def decide(case: dict) -> dict:
    output = {path: text for path, text in case["files"].items() if path.startswith("out/")}
    text = case["args"].get("threshold", "")
    if not re.fullmatch(r"[+-]?(?:[0-9]+(?:\.[0-9]*)?|\.[0-9]+)", text):
        raise Unspecified("The threshold must be a decimal number")
    try:
        threshold = Decimal(text)
    except InvalidOperation as error:
        raise Unspecified("The threshold must be a decimal number") from error
    response = case.get("http")
    if response is None:
        return {"outcome": "error", "files": dict(sorted(output.items()))}
    data = None
    if response["status"] == 200:
        try:
            data = json.loads(response["body"], parse_float=Decimal, parse_int=Decimal,
                              parse_constant=invalid_constant)
        except ValueError:
            pass
    usable = (
        isinstance(data, dict)
        and isinstance(data.get("base"), str)
        and isinstance(data.get("date"), str)
        and isinstance(data.get("rates"), dict)
        and isinstance(data["rates"].get("USD"), Decimal)
    )
    if usable:
        rate = data["rates"]["USD"]
        below = rate < threshold
        label = "ALERT" if below else "OK"
        comparison = "below" if below else "at or above"
        verdict = (f"{label}: {data['base']}/USD is {plain(rate)} on {data['date']}, "
                   f"{comparison} the threshold {plain(threshold)}\n")
    else:
        verdict = "UNAVAILABLE: the rates service gave no usable answer\n"
    output["out/alert.txt"] = verdict
    return {"outcome": "ok", "files": dict(sorted(output.items()))}
