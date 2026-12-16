---
requires: "0.5"
---

# Secrets

Keep the token for an authenticated GET outside your program. The goal supplies the URL.
The host attaches the credential when the request matches an approved binding.

## Check with a fixture

Save this as `status.velme`. The fixture supplies the body of a successful response.
You can check the file without setting a token or contacting the service.

```velme
language: velme/0.3

goal ReadStatus() -> Text?:
    effects fetch
    plan: "Return fetch_text for https://api.example.com/status."
    examples:
        - ReadStatus() == "ready" given:
            fetch_text("https://api.example.com/status") == "ready"
```

```sh
velme check status.velme
```

## Bind a name to a host

For a live service, use its exact host in both places in `velme.toml`.
This example names the secret `status` and asks the host to use a bearer token.

```toml
[effects]
fetch = ["api.example.com"]

[effects.fetch_auth]
"api.example.com" = { secret = "status", as = "bearer" }
```

On Windows, the environment variable `VELME_SECRET_STATUS` is required.
On Unix, Velme falls back to your private, owner-only `secrets.toml` when the variable is absent.
An empty or invalid environment value blocks that fallback.
Review the binding with `velme allow` before a live run. A missing or unusable secret stops the run before the first goal with
[VL0804](/reference/diagnostics/#VL0804).

Provider API keys for building goals are separate. Supply those through the provider's environment variable.
