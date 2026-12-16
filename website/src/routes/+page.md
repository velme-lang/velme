<script>
  import { playground } from "../lib/playground.js";
</script>

# Write a goal in plain words.

Velme is a programming language for describing what a function should do.
Give it a plan, checks that must hold and examples with exact answers.

[Install Velme](/install/) [Five-minute quickstart →](/quickstart/)

```velme
language: velme/0.3

# The smallest Velme program: one goal, its plan in plain words, a check and an example.
goal SayHello(name: Text) -> Text:
    plan: "Greet the person by name, like `Hello, Lina!`."
    check:
        - result != ""
    examples:
        - SayHello("Lina") == "Hello, Lina!"
```

The model writes the code once at build time. Keep the lockfile and built artifacts together for repeatable, offline runs.

<a href={playground}>Try the playground</a> · [View on GitHub](https://github.com/velme-lang/velme)
