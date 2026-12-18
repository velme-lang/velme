#!/usr/bin/env bash
# Sourced by linux-build.sh in the pinned image for x86_64-pc-windows-msvc (D-321).
set -euo pipefail

manifest=.github/release/xwin-manifest.json
xwin_version=0.10.0
llvm_version=23.1.7
arch=$(uname -m)
case "$arch" in
  x86_64)
    llvm_arch=X64
    xwin_sha256=d870eb4b2f390878af6da1ccd3cf321d22fcb72720984853b4be732ae597fc88
    llvm_sha256=18d3b71c62d87d2593e10fb8043b2c7484f3467fd2628c0055ff4629bfe48d78 ;;
  aarch64)
    llvm_arch=ARM64
    xwin_sha256=6d56d28537a86f37aa3d041318898f25ee3100c6b6ec332ad873c28faf37be23
    llvm_sha256=66cef051e42dd9b131130495079886549a51c6c03766636a7ec3d505c04ff153 ;;
  *) echo "::error::no Windows build tools for $arch"; exit 1 ;;
esac

tools=$(mktemp -d "$RUNNER_TEMP/windows-tools.XXXXXXXX")
trap 'rm -rf "$tools"' EXIT

# A local build can supply the same archives without downloading them. Check either source before extraction.
fetch() {
  local url=$1 digest=$2
  archive="$tools/${url##*/}"
  if [ -n "${XWIN_INPUTS_DIR:-}" ]; then
    # Verify and extract the same private copy even if the shared input is replaced.
    cp "$XWIN_INPUTS_DIR/${url##*/}" "$archive"
  else
    curl --proto '=https' --tlsv1.2 --connect-timeout 30 --max-time 900 -fsSL -o "$archive" "$url"
  fi
  echo "$digest  $archive" | sha256sum -c -
}

xwin_url="https://github.com/Jake-Shadle/xwin/releases/download/$xwin_version/xwin-$xwin_version-$arch-unknown-linux-musl.tar.gz"
fetch "$xwin_url" "$xwin_sha256"
tar -xf "$archive" -C "$tools" --strip-components=1 "xwin-$xwin_version-$arch-unknown-linux-musl/xwin"
export PATH="$tools:$PATH"
splat="$tools/splat"
# The owner accepts Microsoft's CRT and SDK licence terms (D-321).
xwin --accept-license --manifest "$manifest" --arch x86_64 --cache-dir "$tools/cache" \
  --sdk-version 10.0.26100 --crt-version 14.44.17.14 splat --output "$splat"

llvm="LLVM-$llvm_version-Linux-$llvm_arch"
llvm_url="https://github.com/llvm/llvm-project/releases/download/llvmorg-$llvm_version/$llvm.tar.xz"
# The driver names are symlinks. Include their targets and the compiler's builtin headers.
fetch "$llvm_url" "$llvm_sha256"
tar -xf "$archive" -C "$tools" "$llvm"/bin/{clang,clang-23,clang-cl,lld,lld-link,llvm-ar,llvm-lib} \
  "$llvm/lib/clang/23/include"
export PATH="$tools/$llvm/bin:$PATH"

export CC_x86_64_pc_windows_msvc=clang-cl
export CXX_x86_64_pc_windows_msvc=clang-cl
export AR_x86_64_pc_windows_msvc=llvm-lib
export CARGO_TARGET_X86_64_PC_WINDOWS_MSVC_LINKER=lld-link
export BLAKE3_CI=1
# clang-cl takes the prefix maps through /clang: instead of the workflow's Unix CFLAGS.
unset CFLAGS
cflags="--target=$TARGET -Brepro /clang:-ffile-prefix-map=$PWD=velme /clang:-ffile-prefix-map=$CARGO_HOME=cargo"
cflags+=" /clang:-ffile-prefix-map=$tools=windows-tools"
for include in "$splat/crt/include" "$splat/sdk/include/"{ucrt,shared,um,winrt}; do
  cflags+=" -imsvc$include"
done
export CFLAGS_x86_64_pc_windows_msvc="$cflags"
export CXXFLAGS_x86_64_pc_windows_msvc="$cflags"

# Keep the workflow's workspace and cargo home remaps. Pass the library paths directly to lld-link.
# No PDB: it records the build directory, so its GUID and the -Brepro timestamp would differ between builds, and it
# was never shipped. -Cstrip=symbols alone still links with /DEBUG, so /DEBUG:NONE follows rustc's own flag.
flags=(-Ctarget-feature=+crt-static -Cstrip=symbols -Clink-arg=/DEBUG:NONE -Clink-arg=-Brepro)
flags+=("--remap-path-prefix=$tools=windows-tools")
for lib in "$splat/crt/lib/x86_64" "$splat/sdk/lib/"{ucrt,um}/x86_64; do
  flags+=("-Lnative=$lib")
done
export CARGO_ENCODED_RUSTFLAGS="${CARGO_ENCODED_RUSTFLAGS}"$'\x1f'"$(IFS=$'\x1f'; echo "${flags[*]}")"

windows_inputs() {
  xwin --version
  echo "xwin archive: $xwin_sha256"
  sha256sum "$manifest"
  echo "LLVM archive: $llvm_sha256"
  clang-cl --version | sed -n 1p
  lld-link --version
}
