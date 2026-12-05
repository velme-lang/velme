# Household expenses summary

Summarise a bank export into a total per spending category and the single biggest spend.

## Input

`data/bank.csv` is a UTF-8 text file, one transaction per line (lines end in `\n`). The first line is always the header
`date,description,category,amount`; empty lines are ignored. Fields are separated by commas:

| Field | Meaning |
|---|---|
| `date` | `YYYY-MM-DD`, kept as text |
| `description` | free text. If it contains a comma the whole field is wrapped in double quotes, e.g. `"Hardware Store, Main St"`. The quotes are not part of the text. Doubled quotes (`""`) inside a quoted field never occur |
| `category` | one of `groceries`, `rent`, `transport`, `dining`, `utilities`, `income`, `other`, or any other word |
| `amount` | signed decimal with at most two decimal places: money out is negative, money in is positive. Never has a thousands separator |

A missing or unparseable `amount` counts as 0. There is no whitespace around fields.

## Rules

- A transaction whose `category` is not one of the first six names above (`groceries` … `income`) counts as `other`.
- The **total** of a category is the exact sum of the amounts of its transactions (negative for spending); a category
  with no transactions totals 0.
- The **biggest spend** is the transaction with the most negative amount; when several tie, the first in the file. If no
  amount is below zero there is none.

## Output

Write `out/summary.txt`. Every line ends in a newline. Money amounts are written with exactly two decimals, a leading
`-` when negative, no thousands separator and no `+`: `-1200.00`, `3570.50`, `0.00`.

1. Seven lines `category: total`, in this order: `groceries`, `rent`, `transport`, `dining`, `utilities`, `income`,
   `other`.
2. `Net: ` followed by the sum of the seven totals.
3. `Biggest spend: <amount> <description> on <date> (<category>)`, where `<amount>` is the spend without its minus sign and
   `<description>` is the text without any quotes and with its comma kept; `<category>` is the category as written in
   the file (even when it was counted as `other`). With no biggest spend the line is `Biggest spend: none`.

## Example

```text
groceries: -297.25
rent: -1200.00
...
other: -126.64
Net: 1569.21
Biggest spend: 1200.00 Oak Street Rent on 2026-03-01 (rent)
```

## Edge cases and errors

- A missing file gives all totals `0.00`, `Net: 0.00` and `Biggest spend: none`.
- Writing replaces an existing `out/summary.txt`; a failed run changes no output file.
