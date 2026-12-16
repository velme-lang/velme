# CSV report

Start with the `region,amount` header. Without it, `header_ok` is false and every nonblank line is rejected. Each sale needs exactly two fields, a nonblank region and a numeric amount. Quote names containing commas. Blank lines are skipped. Here the typo counts as one rejection, and the two valid West sales total 244. No file access is needed.

From the repository root, use `examples/professional/csv_report.velme` with its committed lock and artifacts.

```velme
language: velme/0.4

type Total:
    region: Text
    amount: Number

type Report:
    totals: List<Total>
    grand: Number
    header_ok: Boolean
    rejected: Number

goal CsvReport(csv: Text) -> Report:
    plan: "Require region,amount on line one. Skip blank lines. Without that header reject all nonblank lines. Otherwise parse each data line with split_csv and reject rows without exactly two fields, a nonblank region and a numeric amount. Sum valid sales by region in first-seen order."
    check:
        - result.grand == sum(result.totals.amount)
        - if not result.header_ok then result.totals is empty
        - result.rejected >= 0
    examples:
        - CsvReport("") == Report(totals: [], grand: 0, header_ok: false, rejected: 0)
        - CsvReport("West,1,200\nWest,typo\nEast") == Report(totals: [], grand: 0, header_ok: false, rejected: 3)
        - CsvReport("city,amount\nWest,12") == Report(totals: [], grand: 0, header_ok: false, rejected: 2)
        # Malformed sales rows must not change totals.
        - CsvReport("region,amount\nWest,1,200\nWest,typo\nEast\n,5\nWest,4") == Report(totals: [Total(region: "West", amount: 4)], grand: 4, header_ok: true, rejected: 4)
        # A CRLF blank line must not create a phantom region.
        - CsvReport("region,amount\u{d}\nWest,12\u{d}\n\u{d}\nEast,8") == Report(totals: [Total(region: "West", amount: 12), Total(region: "East", amount: 8)], grand: 20, header_ok: true, rejected: 0)
        - CsvReport("region,amount\nWest,12.5\n\"East, HQ\",8\nWest,3") == Report(totals: [Total(region: "West", amount: 15.5), Total(region: "East, HQ", amount: 8)], grand: 23.5, header_ok: true, rejected: 0)
```

[Open in playground](https://play.velme.dev/#gallery=examples%2Fprofessional%2Fcsv_report.velme)

## Check and run

```sh
velme check examples/professional/csv_report.velme
```

```text
✓ Parsed
✓ Types valid
✓ Call graph valid
✓ IR valid        (1 goal locked)
✓ Checks valid
```

```sh
velme run examples/professional/csv_report.velme --goal CsvReport --locked --arg 'csv="region,amount\nWest,210\nWest,typo\nEast,85\nWest,34"'
```

```text
CsvReport  ✓

Result:
{
  "totals": [
    {
      "region": "West",
      "amount": 244
    },
    {
      "region": "East",
      "amount": 85
    }
  ],
  "grand": 329,
  "header_ok": true,
  "rejected": 1
}
```
