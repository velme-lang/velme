# P5 live run: Velme vs B2 on six file programs

Haiku 5.5 + Sonnet 5.5, 3 trials each, 100 held-out cases per program (60 boundary); oracles written by Codex from
the requirements alone and agreeing 600/600 with an independent reference; total spend ~$1.54 (cap $5), plus ~$0.24 for the price_alert rerun after the gate review (below).
Velme builds from the hand-written `.velme` (types, goal split, plans, examples); B2 sees requirements.md only.

## Pooled

| Model / arm | Built | Held-out pass | Cost $ (billed) | Calls |
|---|---|---|---|---|
| Haiku · B2 | 18/18 | 1770/1800 (98.3%) | 0.056 | 19 |
| Haiku · Velme | 14/18 | 1395/1800 (77.5%) | 0.080 (1.4×) | 136 |
| Sonnet · B2 | 18/18 | 1800/1800 | 0.564 | 19 |
| Sonnet · Velme | 18/18 | 1780/1800 (98.9%) | 0.839 (1.5×) | 116 |

Hand-written Velme (committed probe locks, no model): 600/600.

## Per program

| Program | Haiku Velme | Haiku B2 | Sonnet Velme | Sonnet B2 | Gap behind the Velme failures |
|---|---|---|---|---|---|
| invoices (must match) | 300/300 | 300/300 | 300/300 | 300/300 | none: matches |
| bom_rollup (must match) | 1/3 built, 95/300 | 300/300 | 280/300 | 300/300 | Haiku: recursive notation (notation-13/-6/-9 in `RollUpParts`, notation-9 in `RenderRollup`); both: VL0601 fuel on deep trees (Sonnet trial 2: 20 cases; Haiku trial 1: 5) |
| expenses | 1/3 built, 100/300 | 300/300 | 300/300 | 300/300 | Haiku: `ParseRow` (quoted-CSV fold + the `+` rule) notation-1, 2 of 2 tries |
| gradebook | 300/300 | 270/300 | 300/300 | 300/300 | none (B2 Haiku: 1 trial 10 wrong) |
| price_alert (rerun) | 300/300 | 300/300 | 300/300 | 300/300 | none |
| renewals | 300/300 | 300/300 | 300/300 | 300/300 | none, despite no Date type (hand-written civil-day arithmetic in the plan) |

## Gate rerun (price_alert)

The gate review found the price_alert generator never produced HTTP 204 or 301 in its boundary rows. The held-out set
was regenerated with all six statuses (45 inputs and 2 expected outputs changed; the other five programs' sets are
byte-identical) and price_alert rerun live on both arms, both models, 3 trials: still 300/300 everywhere. The same
review found a B2 glue failure (import, entry lookup, argument binding) would have scored as an expected failure;
re-executing all 36 stored B2 solutions under the fix changed no outcome. Pre-gate price_alert runs are kept in
`runs/live-pre-gate/`.

## Readings

- Every Velme failure is in a build or in fuel, never wrong output from a built program: when Velme builds and runs,
  it is right (the guarantee holds).
- bom_rollup misses decision 6's bar on both models. Two causes:
  1. **Fuel (VL0601).** No maps/index, so each recursion step filters all parts; a synthesized body that does more per
     step than the hand-written one runs out on 60–100-node trees the requirements allow. B2 has no budget.
  2. **Haiku can't write recursive notation reliably** (`letfn` bodies: syntax, rebinding, wrong form shapes).
- expenses (Haiku): the quoted-CSV fold is the one dense body; strict `to_number` added a rule to it.
- Cost: Velme ≈ 1.4–1.5× B2 here (P1: 0.75–0.79×). More goals per program → more calls; cache reads help.
- Harness gap: the synth log doesn't keep a rejected reply's body, so notation-1's exact character is unknown.

## P6 inputs (ranked by what failed here)
1. Maps/`Group` (removes the quadratic filter behind bom's fuel stops and expenses' fixed category list).
2. Recursive-notation reliability on small models (prompt examples for `letfn`; or a Haiku-specific notation hint).
3. Text/CSV: a quoted-field `split` and a lenient number parse (`+`), to remove the densest hand-written fold.
4. Dates (Q-18): renewals passed, but only because the plan spells out civil-day arithmetic in four extra goals.

## Decision (owner, 2026-12-05)

bom_rollup's miss is recorded as a gap, not a P4 bug: the fuel stops come from the missing maps (a filter over all
parts per recursion step) and the build failures from Haiku's recursive notation. Both lead the P6 scope.
