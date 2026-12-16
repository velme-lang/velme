# Checks

An example can tell you that a refund of 12 on a charge of 10 should pay out 10.
A check states what must hold for every payout, including amounts you never put in an example.

## Set the bounds

Save this as `refund.velme`. The first two checks bound the result. The last one covers a request that fits.

```velme
language: velme/0.3

goal Refund(charge: Number, requested: Number) -> Number:
    plan: "Limit the request to the charge. Treat negative amounts as zero."
    check:
        - result >= 0
        - result <= abs(charge)
        - if requested >= 0 and requested <= charge then result == requested
    examples:
        - Refund(10, 12) == 10
        - Refund(10, -1) == 0
```

```sh
velme check refund.velme
```

## Read a failure

The command checks that the assertions make sense for these types. Velme evaluates them after the goal returns,
on each verification input and each run. A false assertion or an arithmetic error in one produces
[VL0501](/reference/diagnostics/#VL0501).

Checks can read inputs, call bindings and `result`. Each item starts independently.
Keep a guard and the expression it protects in the same item. With `if … then`, Velme skips the right side when the condition is false.
