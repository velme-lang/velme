# P6 Date measurement (RFC 0005 §10 Q7)

Built from `p6-date-duration` after P6d3 (IR 0.4, builtins 0.4, notation grammar 5, recipe-10) with P5's harness
(`benchmark/p5`), Anthropic API, 3 fresh builds per program and model, every reply recorded. `renewals_date` is the
`velme/0.4` copy of renewals in `examples/probe/renewals_date/` and shares renewals' requirements, oracle and 100
held-out cases; `invoice_due` (`examples/probe/invoice_due/`) is new, with its own requirements, B2 signatures and 300
held-out cases. Both have hand-written committed locks that pass every held-out case offline with no provider calls.

## Date measurement

`renewals_date` drops `DateToDay` and `ClockDay`: 8 goals in `renewals_text` become 6 (10 in the original P5 probe).

| Program | Model | Trials | Built | Held-out pass | Goals | Cost $ | P5 built | P5 pass | P5 goals | P5 cost $ | B2 built | B2 pass | B2 cost $ | Date-forms share |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| renewals_date | Haiku | 3 | 3/3 | 300/300 | 6 | 0.0083 | 3/3 | 300/300 | 10 | 0.0220 | 3/3 | 300/300 | 0.0047 | 12/18 |
| renewals_date | Sonnet | 3 | 3/3 | 300/300 | 6 | 0.1225 | 3/3 | 300/300 | 10 | 0.2481 | 3/3 | 300/300 | 0.0628 | 12/18 |
| invoice_due | Haiku | 3 | 2/3 | 600/900 | 6 | 0.0125 | n/a | n/a | n/a | n/a | 3/3 | 900/900 | 0.0062 | 8/12 |
| invoice_due | Sonnet | 3 | 1/3 | 300/900 | 6 | 0.2004 | n/a | n/a | n/a | n/a | 3/3 | 900/900 | 0.0768 | 4/6 |

- renewals_date: 6/6 builds pass every held-out case at 38% (Haiku) and 49% (Sonnet) of P5 renewals' cost.
- invoice_due: every Date goal (`DueDate`, `Assess`, the month-end clamp and the leap-day age rule) built on its first
  try in all six builds. All three failed builds stopped in `ReadLines`, a Text goal whose example has CRLF line
  endings: the models write `"\r"`, which is not a notation escape (`notation-3`; compiler/22 lists
  `\\ \" \' \n \t \uXXXX`), and the retries hit `VL0401`/`VL0502`. A `\r` escape is carried to the Dates gate as Q-46, an
  open decision (owner 2026-12-10). Failed builds count all their held-out cases in the denominator.
- Date-forms share counts each locked goal body using a Date builtin, field or literal once.

Other live spend: $0.00
Total spend: $1.75

## P6x rerun: invoice_due with the `\u000D` hint (D-253)

Built from `p6x-contract-strength` c658812 (recipe-11), same harness and setup, 3 fresh builds per model.

| Program | Model | Trials | Built | Held-out pass | Cost $ | P6d4 built | P6d4 pass |
|---|---|---|---|---|---|---|---|
| invoice_due | Haiku | 3 | 3/3 | 900/900 | 0.0129 | 2/3 | 600/900 |
| invoice_due | Sonnet | 3 | 3/3 | 900/900 | 0.1609 | 1/3 | 300/900 |

- Every build's first `ReadLines` attempt still wrote `"\r"` (`VL0401`, notation-3); in all six the one retry, whose
  request carries the `\u000D` hint, built. No other goal needed a notation-3 retry.

Rerun spend: $0.17

## Prompt-quality comparison

The P6 prompt-quality live set (P5's six on fresh seed-61 cases, P1's eight as `velme/0.3` copies), 3 builds per
program and model; "Candidate" is P6t4's run of the same set (TEXT_REPORT.md AC-QA-14 "Now"):

| Set / model | Candidate built | Now built | Candidate pass | Now pass | Candidate $ | Now $ |
|---|---|---|---|---|---|---|
| P5 Haiku | 17/18 | 18/18 | 1680/1800 | 1800/1800 | 0.069 | 0.061 |
| P5 Sonnet | 18/18 | 18/18 | 1800/1800 | 1790/1800 | 0.693 | 0.650 |
| P1 Haiku | 24/24 | 24/24 | 4800/4800 | 4800/4800 | 0.046 | 0.042 |
| P1 Sonnet | 24/24 | 24/24 | 4800/4800 | 4800/4800 | 0.545 | 0.507 |

Verdict: no regression
Owner judgment: accepted: the P5 Sonnet drop is 10 bom_rollup cases in one trial stopping on fuel (`VL0601`), the recorded P6m5 gap (owner 2026-12-10).
Cost increase: -6.87%

