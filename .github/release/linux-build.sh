#!/usr/bin/env bash
# Builds one Linux release binary inside the digest-pinned build image (D-321). The image fixes gcc, binutils and
# glibc 2.35 (D-149); rustup-init is pinned by version and SHA-256 and installs the toolchain rust-toolchain.toml
# names. The host runner only supplies the machine, so its image updates cannot reach the binary.
set -euo pipefail

rustup_version=1.29.3
host="$(uname -m)-unknown-linux-gnu"
case "$host" in
  x86_64-unknown-linux-gnu) rustup_sha256=b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55 ;;
  aarch64-unknown-linux-gnu) rustup_sha256=9f608c142e0e38a78957d0661ba1dfaf0b6fb37184cfaa4b9a0aa57af6184282 ;;
  *) echo "::error::no pinned rustup-init for $host"; exit 1 ;;
esac
if [ "$TARGET" != "$host" ]; then
  echo "::error::$TARGET is built natively, but this machine is $host"
  exit 1
fi

init="$RUNNER_TEMP/rustup-init"
curl --proto '=https' --tlsv1.2 -fsSL -o "$init" \
  "https://static.rust-lang.org/rustup/archive/$rustup_version/$host/rustup-init"
echo "$rustup_sha256  $init" | sha256sum -c -
chmod +x "$init"
"$init" -y --no-modify-path --profile minimal --default-toolchain none
export PATH="$CARGO_HOME/bin:$PATH"
rustup toolchain install

cargo build --release --locked --target "$TARGET" -p velme-cli
bin="target/$TARGET/release/velme"

# D-149: the binary needs glibc 2.35 or later, never more.
newest=$(objdump -T "$bin" | grep -o 'GLIBC_[0-9.]*' | sed 's/^GLIBC_//' | sort -uV | tail -1)
if [ "$(printf '%s\n' "$newest" 2.35 | sort -V | tail -1)" != 2.35 ]; then
  echo "::error::the binary needs glibc $newest; the floor is 2.35"
  exit 1
fi

# Every pinned input, compared between the two builds before their checksums.
{
  echo "build image: $BUILD_IMAGE"
  echo "rustup-init: $rustup_version $rustup_sha256"
  rustc -vV
  dpkg-query -W gcc-11 binutils libc6-dev
  echo "newest glibc symbol: $newest"
} > target/build-inputs.txt
