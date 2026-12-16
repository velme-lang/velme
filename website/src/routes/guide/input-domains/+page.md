# Input domains

A shipping quote takes a service level and a parcel count. Give each a type so callers can see which values the goal accepts.

## Name the valid inputs

Save this program as `quote.velme`. The two service names are exact.
The count must be a whole number between 1 and 20, inclusive.

```velme
language: velme/0.3

type Service = Text one of "ground", "air"
type Parcels = Number where value >= 1 and value <= 20 and value is whole

goal Quote(service: Service, count: Parcels) -> Number:
    plan: "Charge 3 per parcel by ground and 8 per parcel by air."
    examples:
        - Quote("ground", 2) == 6
        - Quote("air", 1) == 8
```

```sh
velme check quote.velme
```

## Try a boundary

Change the second example's count to `0` and check again. Velme reports
[VL0204](/reference/diagnostics/#VL0204) at the invalid literal.
A count supplied at run time also has to pass the condition before the goal can use it.

In a `where` condition, `value` names the candidate. You can constrain numbers, text or a whole record.
A valid parcel count works anywhere a number is expected. Adding two counts produces a regular number, since their sum could exceed 20.
