# Effects

A deadline calculation needs a point in time. Passing the time as an input keeps the goal pure.
To read the run's clock directly, declare the `clock` effect.

## Fix the time in an example

Save this as `deadline.velme`. The deadline and clock reading are milliseconds since the Unix epoch.
Every call to `now_ms()` in one run sees the same reading.

```velme
language: velme/0.3

goal PastDue(deadline: Number) -> Boolean:
    effects clock
    plan: "Return true if now_ms() is later than the deadline."
    examples:
        - PastDue(1000) == false given:
            now_ms() == 1000
        - PastDue(1000) == true given:
            now_ms() == 1001
```

```sh
velme check deadline.velme
```

Each `given:` supplies the operation's answer for one example. Build and test use fixtures for these examples and never read a live clock.

## Grant access for a run

Set `clock = true` under `[effects]` in the project's `velme.toml` for a live run.
If another goal calls `PastDue`, it must declare `clock` too.

The [operation list](/reference/builtins/#effects) groups operations by capability.
For file access, grant directories. For a fetch, grant hosts. Fetch, writes and reads outside the project also need user approval.
