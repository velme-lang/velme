# Pricing

The Money domain rules out negative subtotals. At 100 the whole order earns a 10% discount. At 500 the rate rises to 15%. On a subtotal of 275.50, the customer pays tax on 247.95. Round only once, after adding tax.

From the repository root, use `examples/professional/pricing.velme` with its committed lock and artifacts.

```velme
language: velme/0.3

type Money = Number where value >= 0

goal Pricing(subtotal: Money) -> Number:
    plan: "Discount by 15% from 500, 10% from 100, otherwise zero. Add 8% tax to the discounted price and round to cents."
    check:
        - result == round(result, 2)
        - result >= 0
    examples:
        - Pricing(0) == 0
        - Pricing(99.99) == 107.99
        - Pricing(100) == 97.2
        - Pricing(499.99) == 485.99
        - Pricing(500) == 459
```

[Open in playground](https://play.velme.dev/#gallery=examples%2Fprofessional%2Fpricing.velme)

## Check and run

```sh
velme check examples/professional/pricing.velme
```

```text
✓ Parsed
✓ Types valid
✓ Call graph valid
✓ IR valid        (1 goal locked)
✓ Checks valid
```

```sh
velme run examples/professional/pricing.velme --goal Pricing --locked --arg subtotal=275.5
```

```text
Pricing  ✓

Result:
267.79
```
