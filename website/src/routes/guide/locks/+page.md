# Locks and offline builds

A teammate should be able to run the same implementation you tested. Keep the source, `velme.lock` and
`.velme/artifacts/` together. The lock identifies each verified build. The artifact files contain the implementations.
Read [what "accepted" guarantees](https://github.com/velme-lang/velme/blob/main/docs/spec/reference/91-accepted.md).

## Verify a locked build

From the repository root, try the addition program shipped with the [quickstart](/quickstart/).
Its source and artifacts are already in place.

```velme
language: velme/0.3

# Add two numbers. The check holds for every input; the examples pin down a few exact answers.
goal Add(a: Number, b: Number) -> Number:
    plan: "Add a and b."
    check:
        - result == a + b
    examples:
        - Add(2, 3) == 5
        - Add(-1, 1) == 0
        - Add(0.1, 0.2) == 0.3
```

```sh
velme build examples/beginner/add.velme --locked --offline
```

```sh
velme test examples/beginner/add.velme --locked --offline
```

```text
Add  ✓ 3 examples, 61 generated inputs
```

## Choose the right flag

Use `--locked` in CI to verify the existing build without writing the lock or asking a model to rebuild.
If the plan changes, the lock can go stale. [VL0702](/reference/diagnostics/#VL0702) tells you which goal needs rebuilding.
Run `velme build` with a provider configured, then commit the updated lock and artifacts alongside the source.

Use `--offline` to prevent network access. A build that needs synthesis cannot proceed offline.
Ordinary `run` and `test` commands use the lock unless you explicitly request a build with `--build`.
