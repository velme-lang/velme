# Eligibility

A paused account takes priority over a short history or an overdue payment. The input domains reject fractional months, negative balances and unknown statuses before the rule runs. Try clearing the balance to see the decision change.

From the repository root, use `examples/professional/eligibility.velme` with its committed lock and artifacts.

```velme
language: velme/0.3

type Months = Number where value >= 0 and value is whole
type Balance = Number where value >= 0
type Status = Text one of "active", "paused"

goal Eligibility(months: Months, overdue: Balance, status: Status) -> Text:
    plan: "For a credit upgrade, require an active account, six months of history and no overdue balance. Give the first reason in that order."
    check:
        - (result == "Eligible") == (status == "active" and months >= 6 and overdue == 0)
    examples:
        - Eligibility(2, 10, "paused") == "Account paused"
        - Eligibility(5, 10, "active") == "Need six months of history"
        - Eligibility(6, 0.01, "active") == "Payment overdue"
        - Eligibility(6, 0, "active") == "Eligible"
```

[Open in playground](https://play.velme.dev/#gallery=examples%2Fprofessional%2Feligibility.velme)

## Check and run

```sh
velme check examples/professional/eligibility.velme
```

```text
✓ Parsed
✓ Types valid
✓ Call graph valid
✓ IR valid        (1 goal locked)
✓ Checks valid
```

```sh
velme run examples/professional/eligibility.velme --goal Eligibility --locked --arg months=9 --arg overdue=18.75 --arg 'status="active"'
```

```text
Eligibility  ✓

Result:
"Payment overdue"
```
