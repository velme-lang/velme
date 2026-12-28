# Examples

Small programs you can read without the spec, grouped by who they're for:

| Folder | Example | What it shows |
|---|---|---|
| `beginner/` | `hello.velme`, `add.velme` | one goal: a plan, a `check` and `examples:` |
| `beginner/` | `find_badge.velme` | a record type and a multi-line plan |
| `beginner/` | `double_then_add_one.velme` | a `call` block joining two goals |
| `intermediate/` | `player_summary.velme` | goals that run at the same time, then a summary |
| `workshop/` | `registration.velme` | a sign-up form that skips equipment for online attendees and keeps answers on Back |
| `games/` | `level_summary.velme` | six goals building a level summary |
| `professional/` | `order_total.velme` | a pricing rule as subtotal, discount and shipping |
| `professional/` | `loan_payment.velme` | monthly installment with input domains and pow |
| `professional/` | `pricing.velme` | apply tiered discounts before tax and round to cents |
| `professional/` | `eligibility.velme` | validate account inputs and explain credit decisions |
| `professional/` | `csv_report.velme` | group CSV rows by region and sum sales |
| `probe/` | `invoices/invoices.velme` | `list_files`, `for`, `choose` and `write`: one result file per invoice JSON, plus a summary |
| `probe/` | `bom_rollup/bom_rollup.velme` | a recursive local function (`letfn`) rolling a flat parts list up by assembly |
| `probe/` | `expenses/expenses.velme` | `read`, `for` and `split`: a bank CSV (with quoted fields) totalled per category |
| `probe/` | `gradebook/gradebook.velme` | `for`, `sort_by`, `round` and `write`: grades, a ranking and one report per student |
| `probe/` | `renewals/renewals.velme` | `clock`, `read` and `when`: subscriptions due in the next 14 days, dates as day numbers |
| `probe/` | `price_alert/price_alert.velme` | `fetch` and `choose`: a rate from a JSON API against a threshold |

The `probe/` programs use effects: they read and write files (and `price_alert` fetches), so they have a `velme.toml`
with the grant and run with `--allow-effects`, e.g. `velme run examples/probe/invoices/invoices.velme --goal InvoiceBatch
--allow-effects`, which writes `out/` beside the program. `price_alert`'s committed grant names a local port; to run it against a real rates API, change the `fetch` grant to that API's host (the program and its stubs use `api.example.com`). Their `examples:` carry `given:` stubs for the effects, so `velme test
--locked` needs no files or network.

Each folder commits its `velme.lock` and its built goals in `.velme/artifacts`, so every example runs and tests with no
API key and no network. From the repository root:

```sh
velme run examples/beginner/add.velme --goal Add --arg a=2 --arg b=3
velme test --locked examples/games/level_summary.velme
velme explain examples/intermediate/player_summary.velme --goal BuildPlayerSummary
```

`velme test --locked` runs each goal's examples and generated-input checks against the committed artifacts and writes
nothing; the test suite runs it on every example, so an example that stops working fails `cargo xtask verify`.

## How the locks and artifacts are made

They are not written by a live model. The tests build each example on the `replay` provider, from fixtures recorded
from the hand-written IR in `tests/fixtures/run`, and check that the committed files are byte for byte what that build
writes (D-141). Each artifact's manifest records the compiler version, so they are rebuilt whenever it changes, and
whenever an example or its IR changes:

```sh
VELME_BLESS_FIXTURES=1 cargo test -p velme-cli --features velme-cli/test-provider --test examples
```

Then review the diff. A new example also needs its IR in `tests/fixtures/run` and an entry in `EXAMPLES`
(`crates/velme-test-support/src/differential.rs`).
