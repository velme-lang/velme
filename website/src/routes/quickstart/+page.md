# Five-minute quickstart

[Install Velme](/install/), then clone the repository. Run the following commands from its root in a POSIX shell.

```sh
git clone https://github.com/velme-lang/velme && cd velme
```

## Run an example offline

The beginner examples ship with a lockfile and built artifacts. You can run and test them without a model or a network connection.

```sh
velme run examples/beginner/add.velme --goal Add --arg a=2 --arg b=3
```

```text
Add  ✓

Result:
5
```

```sh
velme test examples/beginner/add.velme
```

```text
Add  ✓ 3 examples, 61 generated inputs
```

## Write your first goal

Copy the greeting into a fresh directory so it gets its own lockfile.

```sh
mkdir my-goals && cp examples/beginner/hello.velme my-goals/
```

Replace the contents of `my-goals/hello.velme` with this version. The plan and example now ask for a welcome. The check still rules out an empty greeting.

```velme
language: velme/0.3

goal SayHello(name: Text) -> Text:
    plan: "Welcome the person by name, like `Welcome, Lina!`."
    check:
        - result != ""
    examples:
        - SayHello("Lina") == "Welcome, Lina!"
```

## Check the file

Check the syntax and types before asking a model to write code.

```sh
velme check my-goals/hello.velme
```

```text
✓ Parsed
✓ Types valid
✓ Call graph valid
✓ Checks valid
```

## Build with a model

Set `VELME_MODEL` to your model ID and configure `ANTHROPIC_API_KEY` in your environment.
For a local model, start Ollama, set `VELME_MODEL` to its model name and append `--provider ollama` to the command instead of setting the API key.

```sh
velme build my-goals/hello.velme
```

## Run your goal

Try a name outside the example. Keep `my-goals/velme.lock` and `my-goals/.velme/artifacts` with your goal to run it again offline.

```sh
velme run my-goals/hello.velme --goal SayHello --arg 'name="Mia"'
```
