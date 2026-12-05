# Invoice batch check

A small accounts-payable helper: every invoice file in a folder is checked against two rules, one result file is
written per invoice, and one summary file counts the outcomes.

## Input

The folder `invoices/` holds one UTF-8 JSON file per invoice, any file name. The files are processed in byte order of
their path; that order only matters for the files written, not for their contents. Each file is a JSON object:

| Field | Type | Meaning |
|---|---|---|
| `id` | text | the invoice number, e.g. `"INV-004"` |
| `customer` | text | the customer name (kept in the data; no rule uses it) |
| `amount` | number | the invoice total, a decimal with at most two decimal places, may be zero or negative |
| `days` | number | the payment term in days, a whole number |

Other members of the object are ignored. All four members are required and must have the types above.

## Rules

An invoice is **accepted** when both hold, and **rejected** otherwise:

1. the amount is greater than zero;
2. the payment term is from 1 to 60 days, both included.

An invoice that breaks both rules reports both. An invoice file that cannot be used at all (not valid JSON, a
required member missing, or a member of the wrong type, such as `"amount": "forty"`) is **unreadable**: it is rejected,
and its result file says so.

## Output

For each input file `invoices/NAME.json` write `out/invoices/NAME.json.txt` (the input path with `out/` in front and
`.txt` at the end). Every line ends with a newline. The file holds:

- line 1: the invoice `id`, or `UNKNOWN` for an unreadable file;
- then, for an accepted invoice, the line `OK`;
- for a rejected invoice, one line for each broken rule, in this order:
  - `ERROR: amount must be positive`
  - `ERROR: days must be between 1 and 60`
- for an unreadable file, the single line `ERROR: unreadable invoice`.

Also write `out/summary.txt`, exactly three lines:

```text
Total: <number of files>
Accepted: <number accepted>
Rejected: <number rejected, unreadable ones included>
```

Counts are plain decimal integers. An empty `invoices/` folder gives `Total: 0`, `Accepted: 0`, `Rejected: 0` and no
per-invoice files.

## Example

`invoices/inv-004.json` = `{"id": "INV-004", "customer": "Dune Foods", "amount": -5, "days": 0}` gives
`out/invoices/inv-004.json.txt`:

```text
INV-004
ERROR: amount must be positive
ERROR: days must be between 1 and 60
```

## Errors

If the `invoices/` folder does not exist (or is not a folder) the run fails with an error and writes nothing.
Existing files under `out/` are replaced by a successful run; a failed run changes no output file.
