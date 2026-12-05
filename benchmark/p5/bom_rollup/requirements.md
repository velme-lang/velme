# Bill of materials rollup

Given a product's parts as a flat list, report for every assembly what one unit of it costs and how many basic
components go into it.

## Input

`bom/parts.json` is a UTF-8 JSON array of objects, one per part, in any order:

| Field | Type | Meaning |
|---|---|---|
| `id` | text | unique part id |
| `parent` | text | the `id` of the assembly this part goes into; `""` for the top part (the root) |
| `name` | text | display name |
| `unit_cost` | number | the cost of one unit of this part by itself (material or labour at this level), decimal, at least 0 |
| `quantity` | number | how many of this part go into **one unit of its parent**; the quantity of the root is not used |

Other members are ignored. The parts form a forest: no part is its own ancestor, and no chain from a root is
longer than 99 parents. A part whose `parent` is not the `id` of any part (an orphan) belongs to no tree; it is
neither reported nor counted unless other parts name it as their parent.

## Definitions

- A **child** of part P is a part whose `parent` is P's `id` (a part that names itself as its parent is not its own
  child).
- An **assembly** is a part that has at least one child. A part with no children is a **leaf**.
- **Cost of one unit** of a part = its `unit_cost` + the sum over its children of (child `quantity` × cost of one
  unit of the child). For a leaf this is just its `unit_cost`.
- **Part count of one unit** of a part = 1 for a leaf; for an assembly the sum over its children of
  (child `quantity` × part count of one unit of the child). The assembly's own `unit_cost` adds cost but not a part.

All arithmetic is exact decimal.

## Output

Write `out/rollup.txt`, one line per assembly, in the order the assemblies appear in
the input array, each line ending in a newline:

```text
<id> <name>: cost <cost>, parts <count>
```

`<cost>` is the exact decimal in its shortest plain form (no trailing zeros, no thousands separators, no exponent): `300.09`,
`29.8`, `0.06`, `12`. `<count>` is a whole number.

## Example

Parts `A` (root, unit_cost 2), `B` (parent `A`, unit_cost 0.5, quantity 4): assembly `A` costs 2 + 4 × 0.5 = 4 and
holds 4 × 1 = 4 parts, so the file is `A Box: cost 4, parts 4` when `A`'s name is `Box`.

## Edge cases

- A missing file, or one that is not a JSON array of such objects, gives an empty `out/rollup.txt` (zero bytes).
- No assemblies (only a root with no children, or only orphans) also gives an empty file.
- Several roots are fine; each assembly is rolled up on its own.

## Errors

A failed run writes nothing. An existing `out/rollup.txt` is replaced by a successful run.
