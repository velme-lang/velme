#!/bin/sh
# R-REL-16. Offline tests set VELME_INSTALL_BASE_URL=file:///... (contains v<version>/).
set -eu

fail() { echo "velme: $*" >&2; exit 1; }

download() {
    url=$1
    dest=$2
    for hop in 1 2 3 4; do
        token=
        case "$url" in
            file://*) [ "$hop" = 1 ] || fail "unsafe redirect"
                curl -q -fsSL --proto '=file' --max-time 120 -o "$dest" "$url"
                return ;;
            https://api.github.com/*) token=${GITHUB_TOKEN:-} ;;
            https://github.com/*|https://objects.githubusercontent.com/*|https://release-assets.githubusercontent.com/*) ;;
            *) fail "unsupported download host (check the GitHub release redirect)" ;;
        esac
        # Check the destination before following each redirect.
        if command -v curl >/dev/null; then
            set -- -q -fsS --proto '=https' --tlsv1.2 --max-time 120 -o "$dest" -w '%{redirect_url}'
            if [ -n "$token" ]; then
                url=$(printf 'Authorization: Bearer %s\n' "$token" | curl "$@" -H @- "$url")
            else
                url=$(curl "$@" "$url")
            fi
            [ -n "$url" ] || return 0
        elif command -v wget >/dev/null; then
            set -- --timeout=30 --tries=2 --max-redirect=0 -S -O "$dest"
            # wget exposes --header in argv. Only CI is expected to set GITHUB_TOKEN.
            if [ -n "$token" ]; then
                set -- "$@" --header "Authorization: Bearer $token"
            fi
            if wget "$@" "$url" 2>"$tmp/headers"; then
                return 0
            fi
            url=$(awk 'tolower($1)=="location:" {print $2; exit}' "$tmp/headers")
            [ -n "$url" ] || fail "wget download failed"
        else
            fail "install curl or wget first"
        fi
    done
    fail "too many redirects"
}

main() {
    version=${VELME_VERSION:-}
    dir=${VELME_INSTALL:-"$HOME/.velme"}
    while [ "$#" -gt 0 ]; do
        case "$1" in
            --help) echo 'Usage: install.sh [--version <version>] [--dir <install root>]'; return ;;
            --version|--dir)
                [ -n "${2:-}" ] || fail "$1 requires a value"
                if [ "$1" = --version ]; then version=$2; else dir=$2; fi
                shift 2 ;;
            *) fail "unknown option: $1 (see --help)" ;;
        esac
    done
    case "$(uname -s)-$(uname -m)" in
        Darwin-x86_64|Darwin-amd64) target=x86_64-apple-darwin ;;
        Darwin-arm64|Darwin-aarch64) target=aarch64-apple-darwin ;;
        Linux-x86_64|Linux-amd64) target=x86_64-unknown-linux-gnu ;;
        Linux-arm64|Linux-aarch64) target=aarch64-unknown-linux-gnu ;;
        *) fail "supported: macOS and Linux on x86_64 or arm64. Try cargo install --git https://github.com/velme-lang/velme velme-cli --locked" ;;
    esac

    stage=
    tmp=$(mktemp -d)
    trap 'rm -rf "$tmp" ${stage:+"$stage"}' EXIT
    trap 'exit 1' HUP INT TERM
    if [ -z "$version" ]; then
        download 'https://api.github.com/repos/velme-lang/velme/releases?per_page=1' "$tmp/releases"
        version=$(sed -n 's/.*"tag_name"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/p' "$tmp/releases")
    fi
    version=${version#v}
    case "$version" in *[!0-9A-Za-z.-]*) fail "invalid version" ;; esac
    echo "$version" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$' || fail "invalid release version"
    repo=https://github.com/velme-lang/velme
    base=${VELME_INSTALL_BASE_URL:-$repo/releases/download}/v$version
    name=velme-$version-$target
    archive=$name.tar.gz
    download "$base/$archive" "$tmp/$archive"
    download "$base/SHA256SUMS" "$tmp/SHA256SUMS"
    expected=$(awk -v file="$archive" '
        NF == 2 && ($2 == file || $2 == "*" file) { count++; print $1 }
        END { if (count > 1) exit 1 }
    ' "$tmp/SHA256SUMS") || fail "duplicate checksum or unreadable SHA256SUMS for $archive"
    [ -n "$expected" ] || fail "missing checksum for $archive"
    if command -v sha256sum >/dev/null; then
        actual=$(sha256sum < "$tmp/$archive")
    elif command -v shasum >/dev/null; then
        actual=$(shasum -a 256 < "$tmp/$archive")
    else
        fail "install sha256sum or shasum first"
    fi
    [ "${actual%% *}" = "$expected" ] || fail "checksum mismatch for $archive"
    if command -v cosign >/dev/null; then
        download "$base/velme-$version.sigstore.json" "$tmp/bundle"
        cosign verify-blob-attestation --new-bundle-format --bundle "$tmp/bundle" \
            --certificate-identity "$repo/.github/workflows/release.yml@refs/tags/v$version" \
            --certificate-oidc-issuer https://token.actions.githubusercontent.com \
            --type slsaprovenance1 "$tmp/$archive"
    else
        echo "cosign unavailable, skipped Sigstore verification" >&2
    fi

    tar -xzf "$tmp/$archive" -C "$tmp" "$name/velme"
    case "$dir" in /*) ;; *) dir=$PWD/$dir ;; esac
    bin=$dir/bin
    [ ! -d "$bin/velme" ] || fail "$bin/velme is a directory"
    mkdir -p "$bin"
    stage=$(mktemp "$bin/.velme.XXXXXXXX")
    cp "$tmp/$name/velme" "$stage"
    chmod 755 "$stage"
    "$stage" --version >/dev/null || fail "staged velme --version failed"
    mv -f "$stage" "$bin/velme"
    stage=
    case ":$PATH:" in
        *:"$bin":*) ;;
        *) echo "Add this line to your shell profile:"
           printf "export PATH='%s':\"\$PATH\"\n" "$(printf '%s' "$bin" | sed "s/'/'\\\\''/g")" ;;
    esac
    "$bin/velme" --version
}

main "$@"
