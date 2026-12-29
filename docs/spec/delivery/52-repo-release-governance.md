# 52 — Repository, Release & Governance

**Status:** v0.3 · **Area:** REL
**Read when:** changing repo layout, adding a crate, editing CI or release workflows, versioning, publishing, licensing,
or proposing a language change (RFC).
**Depends on:** [SPEC](../SPEC.md), [51-testing-quality](51-testing-quality.md), [41-security-privacy](../tooling/41-security-privacy.md)

## 1. Purpose & boundaries

Defines where code lives, how dependencies may flow, how changes are reviewed and released, and how the language
evolves. Velme is open core (P-7): language, compiler, runtime, CLI, spec and examples are public; hosted services are
separate private repositories.

## 2. Repository layout (v0.1, D-15)

```
velme/
├── Cargo.toml  Cargo.lock  rust-toolchain.toml  rustfmt.toml  deny.toml
├── README.md  LICENSE-MIT  LICENSE-APACHE  LICENSE-CC-BY  CONTRIBUTING.md  CODE_OF_CONDUCT.md  SECURITY.md  CHANGELOG.md
├── crates/
│   ├── velme-syntax/  velme-diagnostics/  velme-sema/  velme-ir/  velme-check/  velme-builtins/
│   ├── velme-interp/  velme-synth/  velme-runtime-core/  velme-runtime/  velme-wasm/  velme-cli/  velme-test-support/
│   ├── velme-web/                   # private, publish = false
│   └── <crate>/benches/          criterion benchmarks of that crate, from M8 (D-130)
├── examples/{beginner,intermediate,games,professional}/   each with velme.lock + .velme/artifacts
├── tests/
│   ├── golden/{parser,diagnostics,ir,explain,trace}/
│   └── fixtures/synth/           replay provider fixtures
├── fuzz/                         cargo-fuzz targets: parse, validate, differential (M7, D-118)
├── xtask/                        verify, ac-audit, layering check, release helpers
├── rfc/                          README.md, 0000-template.md, accepted RFCs
├── skills/velme/                 SKILL.md, the agent skill (Agent Skills format)
├── docs/{spec,plan}/  docs/code-conventions.md
└── .github/{workflows/{ci,release,codeql}.yml,ISSUE_TEMPLATE/,PULL_REQUEST_TEMPLATE.md,CODEOWNERS,dependabot.yml}
```

**R-REL-01** A new crate needs a real API or ownership boundary and an update to SPEC.md §5 and INV-9's order; a
directory alone is never a reason.
**R-REL-02** At release `0.2.0-alpha.1`, publish `language/spec/0.2/`, a versioned mirror of the language chapters of
`docs/spec` (D1 creates it; D0 changes only the source specification); at `0.3.0-alpha.1`, `language/spec/0.3/` (P4a
creates it, and `0.2/` stays frozen as released, D-185). For `0.4.0-alpha.1`, publish `language/spec/0.4/` byte-identical to `docs/spec/language`; `0.3/` stays frozen at `v0.3.1-alpha.1` and `0.2/` at `v0.2.0-alpha.1` (D-217; [RFC 0003](../../../rfc/0003-maps-and-group.md)). For `0.5.0-alpha.1`, `language/spec/0.5/` is created with the first language-0.5 change ([RFC 0007](../../../rfc/0007-outbound-action.md) S1) and mirrors `docs/spec/language` until P16a; `0.4/` freezes at its state before that change and takes no language-0.5 text. P16a opens `language/spec/0.6/` for the upcoming language version. Keep its chapter files
byte-identical to `docs/spec/language` and freeze `0.5/` at `4f45462e`.
Grows later: `editors/{tree-sitter,vscode}/` (post-MVP, D-25), `stdlib/` (when goals
can be imported, Future).

## 3. Dependency direction (INV-9)

Layer order: `syntax → sema → ir → (interp, wasm) → runtime → cli`. The exact crate-to-crate edges (where
`velme-diagnostics`, `velme-builtins`, `velme-check` and `velme-synth` sit) are owned by `compiler/20`; this file owns
their enforcement. `velme-test-support` is a dev-dependency only.

**R-REL-03** `xtask layering` reads `cargo metadata` and fails if any crate depends on one to its right or on
`velme-cli`; `velme-synth` is the only crate allowed an HTTP client, and from 0.3 `velme-runtime`, which reuses the same
HTTPS client for the `fetch` effect (D-173); no core crate depends on a vendor SDK (INV-7).
`deny.toml` bans duplicate/unsafe sources as a second line.
**R-REL-04** Provider implementations live behind cargo features of `velme-synth` (`provider-anthropic`,
`provider-ollama` and `provider-external`, all default on in the CLI); core crates compile with no provider feature
enabled.

## 4. Branches, reviews and CI

**R-REL-05** `main` is protected: changes land by pull request with green required checks and one approving review;
no force-push. `CODEOWNERS` covers `docs/spec/`, `crates/velme-ir/`, `crates/velme-sema/`, `crates/velme-runtime/`,
`crates/velme-wasm/`, `crates/velme-synth/`, `xtask/`, `.github/workflows/`, `deny.toml`, `rust-toolchain.toml`,
`Cargo.lock`.

| Workflow | Trigger | Runs |
|---|---|---|
| `ci.yml` | every PR and push to `main` | `cargo xtask verify` on Linux; test job on macOS + Windows; fuzz smoke job on a pinned nightly toolchain, 60 s per target (from M7, D-118); `cargo check --all-targets` on MSRV |
| `codeql.yml` | every PR and push to `main` | CodeQL code scanning of the workflows (D-147) |
| `release.yml` | push of tag `v<version>` (releases); manual dispatch, always a dry run (D-143, D-149) | full verify, and alongside it build Linux (x86_64, aarch64), macOS (x86_64, aarch64), Windows x86_64; then, once both pass → release tests (each binary, on its own platform, prints its version and passes `velme test --locked` on every example) → reproducibility check → archives + checksums (`SHA256SUMS`) + signatures → GitHub Release → `cargo publish`. A dry run stops before the GitHub Release: it uploads the archives, checksums and signatures to the workflow run and runs `cargo publish --workspace --dry-run` |
| `nightly.yml`, `live-llm.yml` | — | deferred until after v0.1.0-alpha (D-132); the live synthesis evidence is a manual run by the owner (D-148) |

**R-REL-13** Release signing and reproducibility (D-144, D-145, D-149). Only a push of the tag `v<version>`, where
`<version>` matches `^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$`, equals the workspace version and names a commit on
`main`, releases; a manual run is always a dry run. A release is one archive per target,
`velme-<version>-<target>.tar.gz` (Linux, macOS) or `.zip` (Windows), holding `velme[.exe]`, `LICENSE-MIT`,
`LICENSE-APACHE`, `README.md` and a generated `THIRD-PARTY-LICENSES.txt`, built with fixed file order, times and owners;
`SHA256SUMS` (`sha256sum` format) lists the archives. The Linux binaries are built in a digest-pinned Ubuntu 22.04
image with a SHA-256-pinned `rustup-init` (D-321), need glibc 2.35 or later, and a check on each binary's newest `GLIBC_`
symbol enforces that floor. The Windows binary is cross-built in the same image with SHA-256-pinned xwin and
LLVM (clang-cl and lld-link), a committed Visual Studio channel manifest and explicit SDK and CRT versions (D-321).
It links the CRT statically and needs no separately installed VC++ runtime (D-325).
The macOS binaries are built with Xcode 16.4, named by its path so that a runner image without it fails the build, and an explicit deployment target: macOS 10.12 on x86_64 and 11.0 on arm64, which they therefore need (D-321). A real release signs with GitHub artifact attestations over the archives, and only its job is granted
`id-token: write`; the Sigstore bundle is attached as `velme-<version>.sigstore.json`, and a user verifies an archive with
`gh attestation verify <file> --repo velme-lang/velme --signer-workflow velme-lang/velme/.github/workflows/release.yml
--source-ref refs/tags/v<version>`. A dry run signs with a throwaway key and writes nothing to a public transparency
log. Each target is built on two fresh runners with no build cache, the second in another directory with another cargo
home, and build paths remapped so neither the workspace nor the cargo home appears in the binary: Rust code by
`--remap-path-prefix`, C code by `-ffile-prefix-map` (through `/clang:` on Windows). A check on each binary enforces
that neither path remains. On Windows the linker uses `-Brepro` and writes no PDB (`/DEBUG:NONE`; a PDB records the build directory), on macOS `-oso_prefix` and
`ZERO_AR_DATE=1` (ld64 hashes the debug map's object paths and mtimes into `LC_UUID`), `SOURCE_DATE_EPOCH` set and
`--locked`, and the release profile uses fat LTO (ThinLTO's symbol suffixes between codegen units differed between the
two directories; one codegen unit per crate also fixed that, but halved the run speed); the two builds' binaries must have the same checksum. For both Linux and Windows targets, the second build runs the same image on a newer host. Each build records its toolchain inputs, so a mismatch reports either an input that is not pinned or a build that is not deterministic (D-321). The dry run builds the version given as its input
(`0.1.0` for M8); the first real release is `0.1.0-alpha.1`, tagged by the owner after the M8 gate (D-146).
`.github/dependabot.yml` covers cargo and GitHub Actions (D-147).

**R-REL-12** Git flow (trunk-based; applies now, before CI exists):
- `main` is always green (`cargo xtask verify` passes) and only moves by merging a branch — never direct commits.
- One branch per plan phase (`m1-syntax`) or spec change (`spec/<topic>`); it lives until its gate is approved.
- One commit per slice, green on its own so `git bisect` works. Message: Conventional Commits with the crate as
  scope and the ids covered, e.g. `feat(syntax): indentation and block scalars (AC-SYN-03..06)`; spec edits use
  `docs(spec)`. Snapshots, `Cargo.lock` and replay fixtures are committed with the code that changed them.
- At the Stop & Verify Gate: rebase on `main`, full verify, open a PR (`gh pr create`) whose body is the gate report,
  merge with `--rebase` after approval (slice commits kept, no merge bubbles), tag `mN-verified` (the public record
  that the phase is done, D-66), delete the branch.
- Until `ci.yml` exists, the required check is the local `cargo xtask verify`; review approval is the user's gate
  approval. R-REL-05 applies in full once there is a second contributor.

**R-REL-06** CI uses the pinned toolchain from `rust-toolchain.toml`; `Cargo.lock` is committed; workflows pin actions
by commit SHA.

## 5. Versions and release channels

| Version | Example | Bumped when |
|---|---|---|
| Language | `velme/0.5` | syntax or semantics change (RFC) |
| Compiler/CLI | `0.5.1-alpha.1` (semver) | any release |
| IR | `ir/0.4` | IR schema changes (`compiler/21`) |
| Builtins | `builtins/0.5` | builtin or effect operation added/changed (`language/14`) |
| Notation grammar | `7` | reply notation grammar changes (`compiler/22`) |
| Prompt | `prompt/3` | prompt template changes (`compiler/22`) |

**R-REL-07** Versions are independent and all recorded in every artifact manifest (INV-8). Any bump that changes a
fingerprint input is noted in `CHANGELOG.md` with "invalidates locks: yes/no". A synthesis recipe correction that
keeps language, IR, builtins and notation acceptance unchanged may ship in a compiler patch release, noted
"invalidates locks: no", gated by offline request, key, notation and replay regressions and a live evaluation
invoked by hand before release (D-208); recorded replay fixtures keep their recorded identities. A hint or feedback
correction requires re-recording retry fixtures whose request hash changes (R-SYNTH-43, D-209). A patch editing
validator, checker or interpreter diagnostic wording is noted in `CHANGELOG.md`; that wording stays outside the
synthesis recipe identity (D-209).
**R-REL-08** Channels: `nightly` (from `main`, unsigned tags), `alpha`/`beta` (pre-release tags), `stable`. Breaking
changes before 1.0 bump the minor version — `ir_version` and `builtins_version` included, whose compatibility unit is
therefore MAJOR.MINOR while MAJOR is 0 (D-85); the CLI exit codes (R-CLI-10), diagnostic codes (INV-10) and `--json`
schema count as public API.

**R-REL-14** Release `0.2.0-alpha.1` is the coordinated language/domain/IR break (D-160): accept only
`velme/0.2` and IR `0.2`, default headerless files to `0.2`, re-bless repository fixtures without provider calls,
and invalidate `0.1` locks once. Its CHANGELOG entry says **invalidates locks: yes**, explains the header change
and rebuild, and links the input-domains RFC. Create R-REL-02's `language/spec/0.2/` mirror in D1, not D0.
Subsequent implementation slices share this release and compatibility break. Release `0.3.0-alpha.1` is the next such
break (RFC 0002, D-185): it accepts only `velme/0.3`, IR `0.3`, builtins `0.3` and notation grammar `2`, gives a
`velme/0.2` header `VL0106` with help to change it and rebuild the lock, re-blesses the repository fixtures without
provider calls, invalidates `0.2` locks once, and gets `language/spec/0.3/`, created in P4a (`0.2/` stays frozen as released). Its CHANGELOG entry says
**invalidates locks: yes** and links RFC 0002.

**R-REL-15** Release `0.4.0-alpha.1` uses IR `0.4`, builtins `0.4` (Text/CSV included, added before the tag per D-232), notation grammar `5` (Dates, D-241) and a new synthesis recipe. It invalidates locks: yes; stale-lock diagnostics name the IR/builtins change even before the header changes. Re-bless fixtures without provider calls. The CHANGELOG links [RFC 0003](../../../rfc/0003-maps-and-group.md), [RFC 0004](../../../rfc/0004-text-and-csv.md) and [RFC 0005](../../../rfc/0005-dates.md). The `velme/0.4` header, beside `velme/0.3`, adds `Date` in the same release (D-217, D-237); Instant, Duration and DateTime are deferred (D-242).

For the upcoming `velme/0.6` only, publish the language chapters in `language/spec/0.6/`,
with `0.5/` and earlier frozen. Select IR `0.5` and builtins `0.6` (R-IR-40). Earlier files
retain their units and locks. No release is assigned yet.

**R-REL-16** The installers (D-313) select the newest GitHub release including pre-releases unless a version
is specified. `install.sh` supports macOS and Linux on x86_64 and arm64, and `install.ps1` supports x86_64
Windows. Before installing to `~/.velme/bin` by default, both require a matching archive digest in `SHA256SUMS`
and, when `cosign` is present, a valid Sigstore attestation from the tagged release workflow (R-REL-13).
Both installers send `Authorization: Bearer <token>` only when `GITHUB_TOKEN` is nonempty and the HTTPS
host is exactly `api.github.com`, checking the host again on every redirect (D-319).

**R-REL-17** The documentation site builds statically from `website/` (D-313) and makes no runtime requests
to third parties. Both `cargo xtask verify` and CI build it and check internal links and anchors.
“The playground runs on Velme” links to the playground and each demo’s source, tests and lock at the published release tag (D-333).
At any depth, unmatched paths serve the prerendered top-level `404.html` with HTTP 404, root-absolute
assets, working search and recovery links, excluded from navigation, Pagefind and search engines (D-320).

**R-REL-18** Each guide and quickstart Velme snippet is a complete program checked by `velme check`.
The site generates the builtin and diagnostic references from the Rust tables at build time. The build fails
if a diagnostic code has no glossary row (`reference/90` §2), a row has no code or either side repeats a code.
"Open in playground" links use the playground's share-link format (R-WEB-14).
A page may also name the release a feature needs in front matter (`requires`). When the highest version
from that field or the snippet headers exceeds `website/released.json`, the guide, quickstart or example
page names that version as unreleased and links to the source installation instructions (D-317).

**R-REL-19** Each professional example page shows its committed source verbatim, checks it through the CLI,
quotes the actual check and locked run output, and links to the matching playground gallery entry.
Compare each verified live card with the checkout pin for the source, lock, selected artifact digests, goal
and input (D-316). For a missing or differing card, replace only that page's link with
"This example arrives in the playground with the next release."
Before publication, verify every gallery pin and run its locked tests (R-WEB-02, D-313).

**R-REL-20** Only `velme-lang/velme` deploys. On a verified push to `main`, build the verified commit
(`github.sha`) and deploy `website/build` to Cloudflare Pages `velme-site` (D-314). On every `v*.*.*` tag
push, including prereleases, wait for GitHub Release and deploy the verified `target/browser-release/site/`
subtree byte for byte to `velme-playground`. Preserve the gated publication record through verification and
recheck the exact public file set and SHA-256 digests immediately before artifact upload. After playground
deployment rebuild the site from current `main` with the new playground ID. Serialize both paths through
their live checks. Pull requests and dry runs never deploy.

Read `VELME_PLAYGROUND_RELEASE` from the live bootstrap on `play.velme.dev`. Require one active module
controller with the canonical source, integrity and manifest pin. Verify the manifest digest and release
identity, including agreement with the published generation on tags. Only an initial main build with
`VELME_PLAYGROUND_BOOTSTRAP=true` may log a 404 or missing DNS record and use the committed pin.
All other failures stop the build.

Both `ci.yml` and `release.yml` pass `secrets: inherit` because the called workflow sees the callers'
environment secrets only when passed, and only the `site` and `playground` deploy jobs reference them (D-318).
Build without deployment credentials or an environment. Upload each build as an artifact. Deploy it on a
fresh runner with read-only contents access and pinned actions. Install locked Wrangler with
`npm ci --ignore-scripts` in `.github/release/deploy` before exposing credentials. Only the deploy step
receives its environment's Cloudflare secrets and invokes the installed binary. Name the project explicitly
and create it only if missing with production branch `main`.

The owner configures GitHub and Pages before deployment.

- Move `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` from repository secrets into both GitHub environments.
- Allow `main` and `v*.*.*` tags in `site`, and only `v*.*.*` tags in `playground`. Attach the custom domains in Pages.
- Set the repository variable `VELME_PLAYGROUND_BOOTSTRAP` to `true` until the first playground tag deploy, then delete it.

**R-REL-21** Revalidate site HTML and cache `/_app/immutable/*` for one year as immutable. Enforce one CSP
per path within Pages limits (100 rules, 2,000 characters each). Default deny, allow only same-origin assets,
Kit bootstrap hashes and Pagefind WASM, and deny objects, base changes, framing and forms. Set nosniff and
no-referrer. After each deployment check every canonical document URL and every immutable file against
the artifact bytes and header policies with bounded parallelism and a deadline. Probe the playground
immediately after its deployment, independently of the site build. Include the manifest, both Workers,
release assets and the exact 404 response for an unknown path. Require keyless provider preflights with
the live playground origin. Publish optional evidence unchanged,
bind its SHA-256 in the publication record and check its live bytes. At publication reject evidence older
than 30 days, future evidence and invalid timestamps (R-WEB-02, D-303).

## 6. Distribution and docs

| Channel | When | Source of truth |
|---|---|---|
| GitHub Releases (archives + `SHA256SUMS` + attestation bundle, R-REL-13) | v0.1 | release workflow |
| `install.sh` and `install.ps1` (R-REL-16) | launch | GitHub Releases |
| crates.io (`velme-cli`, library crates) | v0.1 | same tag |
| `cargo install velme-cli` | v0.1 | crates.io |
| Homebrew, winget, Scoop, npm installer, OCI image | later | downstream of GitHub Releases only |

Docs live in `docs/` in this repo during the MVP and are published from the same tagged source. Planned hierarchy:
Learn (First Goal, Types, Calls, Checks) · Language Reference · Standard Library · Compiler · Runtime · Security ·
RFCs · Contributor Guide. The Learn track is written for children; the reference is precise enough for professionals.

## 7. Licensing and open core (D-38)

| Asset | License |
|---|---|
| Source code | `MIT OR Apache-2.0` (dual, the Rust ecosystem convention; `license` field in every `Cargo.toml`) |
| Language spec, docs, examples' prose | CC BY 4.0 |
| Name "Velme" and logo | trademark, not licensed by the above |

Commercial boundary: open — language, compiler, runtime, CLI, WASM backend, VibeVM, spec, examples; hosted — Velme
Cloud (hosted Spellbook, model routing, Coach service, artifact service, telemetry, collaboration, deployment).
**R-REL-09** The open distribution never requires a Velme account or hosted service (INV-7); the moat is
operations and developer experience, not hidden semantics. Legal review of license and trademark before public
commercial launch (D-38).

## 8. Repositories

| Repo | Visibility | When |
|---|---|---|
| `velme-lang/velme` | public | now — compiler, runtime, CLI, spec, examples, tests, docs |
| `velme-lang/velme-vscode` | public | when editor tooling is substantial |
| `velme-lang/velme-website` | public | optional; docs stay in main repo first |
| `velme-lang/velme-cloud` | private | when hosted service development starts |
| `velme-lang/velme-console`, `velme-lang/velme-infra` | private | later |

**R-REL-10** The public repo never contains production secrets, infrastructure credentials, customer code or
proprietary optimization datasets. Split a repo only for a different release lifecycle, access model, deployment
target or contributor community.

GitHub usage: Issues for bugs and tasks; Discussions for language ideas, beginner questions, announcements; Projects
for the MVP roadmap and language versions; Releases for binaries.

## 9. Language evolution: RFCs

`idea (Discussion) → RFC PR (rfc/NNNN-title.md from template) → discussion → accepted → implementation + tests →
spec update → released`. Required for: new syntax, semantics changes, new effects/capabilities, IR breaking changes,
new host functions. Reserved words (D-24) mark expected RFC topics: modules, `fallback`/`retry`, `assume`; effects,
loops and conditional calls came in 0.3 (RFC 0002, D-185).

**R-REL-11** No syntax or semantics change merges without an accepted RFC and a spec update in the same release.

## 10. First commit and README

The first public commit contains: README, both licenses, CONTRIBUTING, CODE_OF_CONDUCT, SECURITY, CHANGELOG,
workspace `Cargo.toml`, `rust-toolchain.toml`, `crates/`, `examples/`, `tests/`, `docs/`, `rfc/`, `.github/`.
README order: 1 What is Velme? · 2 Why is it different? · 3 a 10-line example a child can read · 4 run it locally ·
5 the kid → professional path · 6 architecture · 7 contribute · 8 license. Until the crates are on crates.io, item 4 is
`cargo install --git https://github.com/velme-lang/velme velme-cli --locked`, then, in a `git clone` of the repository,
`velme run examples/beginner/add.velme --goal Add --arg a=2 --arg b=3` with no key (`tooling/40` §2: `run` takes
`--goal`), then `velme build` with a model (`--model` or `VELME_MODEL`) and `ANTHROPIC_API_KEY` set or Ollama running
(D-142).

## 11. Naming clearance (D-38)

Screened 2026-09-27 for **Velme** (D-38): registries, org and domains free; USPTO and TMview show no live VELME mark in
classes 9 or 42, near marks low risk. Claimed 2026-09-27: GitHub org `velme-lang` and repo `velme`; `velme` and every
`velme-*` crate in §2 on crates.io at 0.0.0 (owners: the maintainer and `github:velme-lang:owners`); npm org `velme`,
owning the `@velme/*` scope (npm refuses the bare name `velme` as too close to existing packages, so npm packages are
scoped); PyPI `velme` at 0.0.0; domain `velme.dev`. Still owed before filing a mark: an attorney's clearance opinion,
then filings in the US, EU and target markets.

## 12. Acceptance criteria

| ID | Criterion |
|---|---|
| AC-REL-01 | The workspace builds with exactly the D-15 crates, including `velme-runtime-core` and private `velme-web`, and `xtask`. `cargo xtask layering` rejects missing members and requires `publish = false` for `velme-web`. `rust-toolchain.toml` pins the toolchain. |
| AC-REL-02 | `xtask layering` fails when a test crate edge violating INV-9 is added (e.g. `velme-syntax → velme-runtime`). |
| AC-REL-03 | Core crates (all but `velme-cli`) build with `--no-default-features` and no provider SDK in their dependency tree. `velme-runtime-core` also builds independently with `--no-default-features` on native and `wasm32-unknown-unknown`, without the native dependencies listed in R-CMP-21. |
| AC-REL-04 | A release dry run produces archives for the five targets, checksums and signatures, and two builds of the same commit give binaries with identical checksums (R-REL-13); `ac_rel_04_*` checks that `release.yml` has these steps and the dry-run guard, that Linux builds use the pinned image, pinned `rustup-init` and the glibc check, that macOS builds name their Xcode and deployment target, and that Windows builds use the same pinned image, the committed channel manifest, explicit SDK and CRT versions, SHA-256-pinned xwin and LLVM, static CRT linkage and BLAKE3 intrinsics with `BLAKE3_CI=1`, with release tests running on Windows (D-143, D-149, D-321, D-325). |
| AC-REL-05 | Every artifact manifest records language, compiler, IR, builtins, prompt and model versions. |
| AC-REL-06 | The `language/spec/0.6/` mirror is byte-identical to `docs/spec/language`, `0.5/` is frozen at `4f45462e` before language 0.6, `0.4/` is frozen before the first language-0.5 change, `0.3/` is frozen at `v0.3.1-alpha.1` and `0.2/` at `v0.2.0-alpha.1` (R-REL-02, D-185). |
| AC-REL-07 | Offline key regressions show that synthesis recipe corrections change `synthesis_key` without changing `contract_key`, preserving current locks (R-REL-07, D-208). |
| AC-REL-08 | Offline `ac_rel_08_*` tests install a fixture release and reject a tampered archive without installing it. The CI `install` job installs the newest release and runs `velme --version` on Linux, macOS and Windows (R-REL-16). |
| AC-REL-09 | Full verification runs the website tests and static build. The link checker accepts valid links and rejects both a missing file and a missing anchor (R-REL-17). |
| AC-REL-10 | Full verification runs `guide.test.mjs` (CLI checks and playground round trips) and generates both references before building the site. `ac_rel_10_site_reference` checks the wiring, table coverage and build failure on a missing glossary row (R-REL-18). |
| AC-REL-11 | A combined criterion, met only when both parts pass. `ac_rel_11_professional_example_pages_and_locked_gallery` runs `guide.test.mjs`, which compares the three example pages with their committed programs, CLI output and gallery links; `ac_web_02_locked_gallery_shell`, which verifies all four pins and locked tests before publication; and the failing gallery fixture, which blocks replacement of the previous release (R-REL-19). The rendered pages are checked separately by full verify's `website-smoke` step (`smoke.mjs`), which checks the visible destination on each rendered page; the named test alone does not cover them. |
| AC-REL-12 | `ac_rel_12_pages_deploy_and_site_header_gate` checks trigger guards, checkout refs, job dependencies, artifact recheck and handoff, isolated builds and environment-only deployment credentials. Offline fixtures reject public file changes, inactive or spoofed controllers, fallback outside bootstrap, incorrect live bytes and headers, and missing preflight. The website build checks the built Pages rules and each bootstrap hash. Website tests reject blocked scripts and styles, duplicate policies and over-limit rules (R-REL-20–21). |
| AC-REL-13 | `ac_rel_13_evidence_age_and_published_bytes` checks the exact file hash including trailing whitespace and an injected publication clock. Accept 29 and 30 days, reject 31 days, future dates and altered bytes (R-REL-21). |
