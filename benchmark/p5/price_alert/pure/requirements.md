# Exchange-rate alert

Check one exchange rate against a threshold and give a one-line verdict.

## Input

1. The **status** of a rates service's answer, its HTTP status as a number.
2. The **body** of that answer, as text.
3. A **threshold**, a decimal number.

A successful answer (HTTP status 200) has a JSON body shaped like this; members other than the three below are ignored:

```json
{
  "success": true,
  "timestamp": 1773964800,
  "base": "EUR",
  "date": "2026-03-20",
  "rates": { "USD": 1.0521, "GBP": 0.8423, "JPY": 158.31 }
}
```

`base` and `date` are text; `rates.USD` is a number; all three are required.

## Rules

- The answer is **usable** when the status is exactly 200 and the body is JSON with `base`, `date` and `rates.USD` of the
  right types. Anything else (status 404, 500, … ; a body that is not JSON, such as an HTML page; a missing or wrongly
  typed member) is **unusable**.
- Usable and `rates.USD` is **below** the threshold: an alert.
- Usable and `rates.USD` is **equal to or above** the threshold: ok.
- Unusable: unavailable.

## Output

The result is exactly one line ending in a newline:

- alert: `ALERT: <base>/USD is <rate> on <date>, below the threshold <threshold>`
- ok: `OK: <base>/USD is <rate> on <date>, at or above the threshold <threshold>`
- unavailable: `UNAVAILABLE: the rates service gave no usable answer`

`<rate>` and `<threshold>` are written in their shortest plain decimal form (`1.0521`, `1.06`, `1.05`).

Example: rate 1.0521 and threshold 1.06 gives `ALERT: EUR/USD is 1.0521 on 2026-03-20, below the threshold 1.06`.
