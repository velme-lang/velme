# P6 Maps/Group measurement (RFC 0003 §9)

Built from `p6-maps-group` after P6m4 (IR 0.4, builtins 0.4, notation grammar 3, recipe-7) with P5's harness
(`benchmark/p5`), Anthropic API, 3 fresh builds per program and model, every reply recorded. Held-out: the committed
seed-1 cases (100 per program; customer_totals is new, owner-approved requirements).

## Deterministic fuel (AC-QA-08)

`RollUpParts` on 100-node trees under the default budget, interpreter and WASM equal (`crates/velme-cli/tests/measure.rs`):

| Probe | Chain (P0 ← … ← P99) | Wide (1 root, 99 children) |
|---|---|---|
| 0.3 probe (`filter` per step) | 9,274,579 | 217,790 |
| Map probe (`group_by` once, `get` per step) | 506,105 | 10,397 |

The map probe takes about 18× less fuel on the chain and 21× less on the wide tree.

## AC-QA-10

| Program | Model | Trials | Built | Held-out pass | VL0601 | Cost $ | P5 cost $ | group_by/get share |
|---|---|---|---|---|---|---|---|---|
| bom_rollup | Haiku | 3 | 3/3 | 290/300 | 10 | 0.0071 | 0.0119 | 2/12 |
| bom_rollup | Sonnet | 3 | 3/3 | 300/300 | 0 | 0.1101 | 0.0892 | 3/12 |
| gradebook | Haiku | 3 | 3/3 | 300/300 | 0 | 0.0113 | 0.0110 | 0/27 |
| gradebook | Sonnet | 3 | 3/3 | 300/300 | 0 | 0.1589 | 0.1566 | 0/27 |
| customer_totals | Haiku | 3 | 3/3 | 276/300 | 0 | 0.0294 | n/a | 3/12 |
| customer_totals | Sonnet | 3 | 3/3 | 300/300 | 0 | 0.2969 | n/a | 3/12 |

Total spend: $0.61

Share counts goals (all goals of a program, three trials) whose body uses `group_by` or the map `get`.
- bom_rollup: P5 built Haiku 1/3 (95/300) and Sonnet 3/3 with 20 fuel stops; now 3/3 each. Haiku's 10 `VL0601`
  are one trial that walked the tree with `filter` instead of a map; the two map trials and all of Sonnet's pass 300/300.
- gradebook: no goal needs keys from the data, so no map use; results equal P5.
- customer_totals: every build uses `group_by` for the totals goal. Haiku's 24 misses are malformed-row validation
  (a fourth field, `+1`/`1e2` amounts accepted), not map behaviour.

## AC-QA-11

The P6 prompt-quality live set (P5's six on fresh seed-61 cases, P1's eight as `velme/0.3` copies), 3 builds per
program and model, against that step's candidate run (a7dbc3d):

| Set / model | Candidate built | Now built | Candidate pass | Now pass | Candidate $ | Now $ |
|---|---|---|---|---|---|---|
| P5 Haiku | 17/18 | 18/18 | 1690/1800 | 1800/1800 | 0.072 | 0.067 |
| P5 Sonnet | 17/18 | 17/18 | 1670/1800 | 1700/1800 | 0.795 | 0.891 |
| P1 Haiku | 24/24 | 24/24 | 100% | 100% | 0.048 | 0.050 |
| P1 Sonnet | 24/24 | 24/24 | 100% | 100% | 0.566 | 0.602 |

The one failed build (expenses, Sonnet) is the pre-maps notation-9 shape the candidate run also showed: `next(...)`
over a generator with no `if`, kept on the retry. Sonnet's P5 cost is up 12%: that build's extra calls and the
grammar-3 prompt lines (+77 tokens, accepted in P6m3b). Spend: $1.61.

Verdict: no regression
