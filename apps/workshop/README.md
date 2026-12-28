# Workshop sign-up

This local Svelte form runs the locked [workshop program](../../examples/workshop/registration.velme)
in a browser Worker. Velme decides which steps to show and checks the answers.
The form ends at Review. It sends and stores no answers.

## Run locally

Use the repository's Rust toolchain with rustup, Node.js 22.22 or later, npm
and a browser. From the repository root, install the build and test tools
and run the shared Chromium release test. It stages the runtime files in
`target/browser-release`.

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.114 --locked
(cd tests/browser && npm ci && npx --yes playwright@1.64.1 install chromium-headless-shell)
(cd playground && npm ci)
(cd website && npm ci)
(cd apps/workshop && npm ci)
cargo test --locked -p xtask --test browser_gates ac_emb_20_workshop_browser_gate
```

With the runtime staged, build and serve the page from the repository root.

```sh
cd apps/workshop
npm run build
npm start
```

Open <http://127.0.0.1:4173/>. The server serves the runtime separately
from the page bundle. Stop it with Ctrl+C.

The build replaces the default `dist` directory. For a custom destination,
run `npm run build -- ../../target/browser-release <output-directory>`.
Choose a new or empty directory each time.

## Tests

In `apps/workshop`, run `npm test` for type checks and draft and form port
tests. After building, run the keyboard, phone and Worker recovery checks
directly with the following command from the same directory.

```sh
node ../../tests/browser/workshop-gate.mjs dist ../../target/browser-release
```
