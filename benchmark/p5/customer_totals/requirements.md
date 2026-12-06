# Customer order totals

Read `data/orders.csv`, headed `order_id,customer,amount`, and write `out/totals.txt`.
The file uses literal commas and newlines, without quoting or escaping. Ignore empty lines
and the exact header line wherever they occur. Do not trim fields. Skip malformed rows:
require exactly three fields, nonempty order id and customer, and a valid amount.
An amount is a plain decimal: optional minus, one or more ASCII digits, optionally a dot
followed by one or more digits. Spaces, leading plus and exponents are invalid.
Input-domain promise: amounts have at most 9 digits before the dot and at most 6 after it;
a file has at most 1 000 rows (including its header, excluding a final newline).
Negative and zero amounts are allowed. Each accepted row counts, including repeated order ids.

Produce one line per customer, in first-appearance order among accepted rows:
`<customer>: <orders> orders, total <sum>` followed by a newline.
Counts are integers. Sums are exact, shortest plain decimals without trailing fractional
zeros; zero is `0`. Missing input, an empty file, or no accepted rows gives an empty output file.
Preserve unrelated output files and replace any existing `out/totals.txt`.

For example, this input:

```csv
order_id,customer,amount
1,Ada,1.25
2,Bob,3
3,Ada,-0.25
bad
4,Bob,0.50
```

produces:

```text
Ada: 2 orders, total 1
Bob: 2 orders, total 3.5
```
