import json, sys, urllib.request, urllib.error
from pathlib import Path

def usable_quote(status, body):
    try:
        if status != 200:
            return None
        q = json.loads(body)
        base, date, usd = q["base"], q["date"], q["rates"]["USD"]
        if (isinstance(base, str) and isinstance(date, str)
                and isinstance(usd, (int, float)) and not isinstance(usd, bool)):
            return base, date, usd
    except (ValueError, KeyError, TypeError):
        pass
    return None

def fetch_quote(url):
    try:
        with urllib.request.urlopen(url, timeout=10) as resp:
            return usable_quote(resp.status, resp.read())
    except urllib.error.HTTPError:
        return None

def main(url, threshold):
    quote = fetch_quote(url)
    if quote is None:
        msg = "UNAVAILABLE: the rates service gave no usable answer"
    else:
        base, date, usd = quote
        if usd < threshold:
            msg = f"ALERT: {base}/USD is {usd} on {date}, below the threshold {threshold}"
        else:
            msg = f"OK: {base}/USD is {usd} on {date}, at or above the threshold {threshold}"
    Path("out").mkdir(exist_ok=True)
    Path("out/alert.txt").write_text(msg + "\n")



def decide(case):
    """Comparison source adapted to an in-memory filesystem; not a scoring oracle."""
    from referencefs import execute
    return execute(main, globals(), case, "price_alert")
