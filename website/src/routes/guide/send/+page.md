---
requires: "0.5"
---

# Send

Use `send` when a goal needs to change something outside the project.
Start the file with `language: velme/0.5` and declare the effect on the goal and its callers.

## Stage a notification

Save this as `alert.velme`. The destination name is `alerts`. The empty JSON object means the path needs no arguments.

```velme
language: velme/0.5

goal Alert(message: Text) -> Boolean:
    effects send
    plan: "Stage the message with notify at alerts using empty path arguments."
    examples:
        - Alert("Ready") == true given:
            notify("alerts", "{}", "Ready") == true
```

```sh
velme check alert.velme
```

The fixture returns `true` for preparation. Delivery can still fail.
For live delivery, the project's `[effects.send]` entry for `alerts` grants an HTTPS origin, a path template and the POST method.
Review the grant with `velme allow`. Velme waits for checks, consent and local publication before sending staged notifications.

## Choose when to send

Use `request` if the next step needs the HTTP response. It runs immediately with terminal consent or a saved unattended opt-in.
A later failure cannot undo it.

A preview with `velme run --dry-run` sends nothing and stops at an immediate request. It can still read files and perform approved GETs.
Plain replay uses recorded responses without repeating the action.
