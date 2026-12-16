# Goals

Start with a function signature. Give the goal a name, type each input and put the output type after the arrow.
For a packing list, suppose each order needs one label per box and one spare.

## Describe the work

Save this program as `labels.velme`. The plan describes the calculation. The example pins down what happens when the order has no boxes.

```velme
language: velme/0.3

goal LabelCount(boxes: Number) -> Number:
    plan: "Count one label per box plus one spare."
    examples:
        - LabelCount(0) == 1
        - LabelCount(3) == 4

goal PackOrder(boxes: Number) -> Number:
    call:
        result = LabelCount(boxes)
```

```sh
velme check labels.velme
```

```text
✓ Parsed
✓ Types valid
✓ Call graph valid
✓ Checks valid
```

## Connect two goals

Follow `PackOrder` from its input to its output. The `call` block passes the box count to `LabelCount`.
Binding the answer to `result` returns it directly. Velme only needs to build an implementation for `LabelCount`.

If you need to combine several answers, give each a name and write a plan for the final calculation.
The calls stay in your source. A goal can use an earlier answer in a later call, and the graph must stay acyclic.
