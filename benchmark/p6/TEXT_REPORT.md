# P6 Text/CSV measurement (RFC 0004 §9)

Built from `p6-text-csv` after P6t3 (IR 0.4, builtins 0.4, notation grammar 4, recipe-8) with P5's harness
(`benchmark/p5`), Anthropic API, 3 fresh builds per program and model, every reply recorded. Held-out: the committed
seed-1 cases (100 per program). The `_text` programs are the 0.4 copies in `examples/probe/{expenses,gradebook,renewals}_text/`
and share their base program's requirements, oracle and held-out cases.

## Deterministic copies (AC-QA-12)

| Program | 0.3 probe goals | 0.4 copy goals | Offline probe lock |
|---|---|---|---|
| expenses | 6 | 4 | 100/100, 0 provider calls |
| gradebook | 9 | 7 | 100/100, 0 provider calls |
| renewals | 10 | 8 | 100/100, 0 provider calls |

The copies use `split_csv`, `at`, `parse_number`, `to_fixed` and f-strings; expenses loses its quoted-field parse
state (`Row.column/open/pending`) and its separate totals and biggest-spend goals.

## AC-QA-13

| Program | Model | Trials | Built | Held-out pass | Goals | Cost $ | P5 cost $ | B2 cost $ | New-forms share |
|---|---|---|---|---|---|---|---|---|---|
| expenses | Haiku | 3 | 3/3 | 300/300 | 4 | 0.0094 | 0.0301 | 0.0104 | 9/12 |
| expenses | Sonnet | 3 | 3/3 | 300/300 | 4 | 0.0899 | 0.3324 | 0.1207 | 9/12 |
| gradebook | Haiku | 3 | 3/3 | 300/300 | 7 | 0.0098 | 0.0169 | 0.0102 | 12/21 |
| gradebook | Sonnet | 3 | 3/3 | 300/300 | 7 | 0.1256 | 0.2717 | 0.1212 | 13/21 |
| renewals | Haiku | 3 | 3/3 | 300/300 | 8 | 0.0102 | 0.0220 | 0.0046 | 12/24 |
| renewals | Sonnet | 3 | 3/3 | 300/300 | 8 | 0.1337 | 0.2481 | 0.0667 | 10/24 |
| customer_totals | Haiku | 3 | 3/3 | 282/300 | 4 | 0.0162 | n/a | 0.0044 | 8/12 |
| customer_totals | Sonnet | 3 | 2/3 | 200/300 | 4 | 0.2227 | n/a | 0.0612 | 4/8 |

Total spend: $0.62

Goals is the mean goal count per successful build. New-forms share counts lock-selected goal bodies (successful
builds) using any Text/CSV builtin (`split_csv`, `at`, `slice`, `parse_number`, `to_fixed`, `trim`, `lower`, `upper`,
`replace`, `starts_with`, `ends_with`, `join`, Text `contains`, `add` on Text, `round` with places). P5 and B2 costs
are P5's live run (`benchmark/p5/runs/live`); customer_totals has no P5 run, and its B2 was run here ($0.07).

- expenses: P5 Haiku built 1/3 (100/300; the quoted-CSV fold in `ParseRow`); the 0.4 copy builds 3/3 on both models
  at 31% (Haiku) and 27% (Sonnet) of P5's cost, now below B2 on both.
- gradebook, renewals: equal pass rates to P5 at 46–58% of P5's cost; Sonnet still costs about 1–2× B2.
- customer_totals: Haiku's 18 misses are malformed-row validation, as in P6m5; Sonnet's failed build is `ReadOrders`
  (four tries of VL0401/VL0402 type errors). Its plan names no new builtin, so its share is unprompted use.
- A first run of the three copies ($0.42, kept in `.claude-out/p6t4/live-v1`) found the expenses copy's render plan
  had dropped the 0.3 probe's format rules and examples (all 6 builds failed VL0503); the copies were fixed and
  rerun. AC-QA-13 spend including that run and the B2 baseline: $1.10.

## AC-QA-14

The P6 prompt-quality live set (P5's six on fresh seed-61 cases, P1's eight as `velme/0.3` copies), 3 builds per
program and model; "Candidate" is P6m5's run of the same set (grammar 3, recipe-7):

| Set / model | Candidate built | Now built | Candidate pass | Now pass | Candidate $ | Now $ |
|---|---|---|---|---|---|---|
| P5 Haiku | 18/18 | 17/18 | 1800/1800 | 1680/1800 | 0.067 | 0.069 |
| P5 Sonnet | 17/18 | 18/18 | 1700/1800 | 1800/1800 | 0.891 | 0.693 |
| P1 Haiku | 24/24 | 24/24 | 4800/4800 | 4800/4800 | 0.050 | 0.046 |
| P1 Sonnet | 24/24 | 24/24 | 4800/4800 | 4800/4800 | 0.602 | 0.545 |

Verdict: no regression
Owner judgment: accepted: the P5 Haiku drop is within expenses-Haiku's known variance (owner 2026-12-07).
Cost increase: -15.96%

- P5 Haiku: one expenses build failed (`ParseRow`); 6 extra trials built 5/6, so 7/9 in all (P6q candidate 2/3,
  P6m5 3/3). Every Haiku `ParseRow` first try slices Text (`a[1:]` to drop a `+`, `types-26`: Text index and slice
  are deferred, RFC 0004 §8); the retry hint usually recovers. The other 20 misses are bom_rollup fuel stops
  (`VL0601`), the recorded gap from P6m5.
- Grammar 4's prompt lines (+505 B notation) are outweighed by fewer retries: total cost is 16% lower.
  Spend: $1.39 (with the extra trials).
