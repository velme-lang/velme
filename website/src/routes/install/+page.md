# Install Velme

## Release binaries

Install the newest GitHub release, including pre-releases, into `~/.velme/bin`. The installers check
`SHA256SUMS` and verify the release attestation when `cosign` is available.

### macOS and Linux

On macOS or Linux (glibc 2.35 or later), on x86-64 or ARM64, run

```sh
curl -fsSL https://raw.githubusercontent.com/velme-lang/velme/main/install.sh | sh
```

### Windows

On x64 Windows, run this in PowerShell

```powershell
irm https://raw.githubusercontent.com/velme-lang/velme/main/install.ps1 | iex
```

### Choose a version

Follow any PATH instructions and open a new terminal. To pin a release, set `VELME_VERSION` before installing.

## Build from source

To build from source with [Rust](https://rustup.rs) 1.98 or later, run

```sh
cargo install --git https://github.com/velme-lang/velme velme-cli --locked
```

Run `velme --version`. If it still shows the released version, run `~/.cargo/bin/velme` directly
or remove the binary install. On macOS and Linux, run `rm -rf ~/.velme` and remove its PATH line
from your shell profile. On Windows, remove `%USERPROFILE%\.velme` and its user PATH entry.

