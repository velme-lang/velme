# Subscription renewal reminders

List the subscriptions that renew within the next two weeks.

## Input

1. The subscription list's text, lines end in `\n`. The first line is the header `id,service,renews,price`; empty
   lines are ignored. Fields are separated by commas; none contains a comma or quote, and there is no whitespace around
   them.

   | Field | Meaning |
   |---|---|
   | `id` | subscription id |
   | `service` | service name, may contain spaces |
   | `renews` | next renewal date, `YYYY-MM-DD`, a real date in the Gregorian calendar |
   | `price` | decimal with at most two decimal places, at least 0 |

2. **Today**: a date.

## Rules

- `days_left` = the number of calendar days from today to the renewal date (negative for a date in the past). It counts
  real days, so month ends and leap years are respected (2026-02-20 to 2026-03-05 is 13 days; February 2026 has 28).
- A subscription is **due** when `days_left` is from 0 to 14, both included.
- Due subscriptions are listed soonest first; those with the same `days_left` keep their order in the list.

## Output

The result is a text, every line ending in a newline. One line per due subscription:

```text
<renews> <service>: <price> (<when>)
```

- `<price>` has exactly two decimals (`15.99`, `42.00`, `0.00`).
- `<when>` is `today` for 0 days, `in 1 day` for 1 day, `in N days` for any other count.

If nothing is due the result is the single line `No renewals in the next 14 days`.

## Example

With today = 2026-02-20 and a list where `Gym Membership` renews 2026-03-05 at 42.00:
`2026-03-05 Gym Membership: 42.00 (in 13 days)`. A renewal on 2026-03-07 is 15 days away and is not listed; one on
2026-02-19 is in the past and is not listed.

## Edge cases

- An empty text gives the "No renewals" line.
- Dates are assumed valid; behaviour on an invalid date is not specified.
