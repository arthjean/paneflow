#!/usr/bin/env bash
set -euo pipefail

if [ "$#" -ne 2 ]; then
    echo "usage: $0 RUST_TARGET OUTPUT_DIRECTORY" >&2
    exit 2
fi

case "$1" in
    x86_64-*) export GOARCH=amd64 ;;
    aarch64-*) export GOARCH=arm64 ;;
    *) echo "Unsupported architecture: $1" >&2; exit 2 ;;
esac

extension=""
case "$1" in
    *-windows-msvc) export GOOS=windows; extension=.exe ;;
    *-apple-darwin) export GOOS=darwin ;;
    *-linux-gnu) export GOOS=linux ;;
    *) echo "Unsupported platform: $1" >&2; exit 2 ;;
esac

mkdir -p "$2"
output="$(cd "$2" && pwd -P)"
if [ "$GOOS" = windows ] && command -v cygpath >/dev/null; then
    output="$(cygpath -m "$output")"
fi
root="$(cd "$(dirname "$0")/.." && pwd -P)"
cd "$root/native/paneflow-net-tailscale"

export CGO_ENABLED=0 GOTOOLCHAIN=local GOFLAGS="${GOFLAGS:+$GOFLAGS }-buildvcs=false"
required="$(awk '$1 == "go" { print $2 }' go.mod)"
if [ "$(go env GOVERSION)" != "go$required" ]; then
    echo "The built-in Tailscale provider requires Go $required." >&2
    exit 1
fi

tags="$(tr -d '\r\n' < build-tags.txt)"
go build -mod=readonly -trimpath -tags "$tags" -ldflags '-s -w' -o "$output/paneflow-net-tailscale$extension" .
modules="$(go list -mod=readonly -tags "$tags" -deps -f '{{with .Module}}{{if not .Main}}{{.Path}}@{{.Version}}{{"\t"}}{{.Dir}}{{end}}{{end}}' . | sort -u)"
goroot="$(go env GOROOT)"
if command -v cygpath >/dev/null; then
    goroot="$(cygpath -u "$goroot")"
fi
{
    printf 'Go %s\n\n' "$required"
    cat "$goroot/LICENSE"
    while IFS=$'\t' read -r module directory; do
        [ -n "$module" ] || continue
        if command -v cygpath >/dev/null; then
            directory="$(cygpath -u "$directory")"
        fi
        printf '\n\n%s\n' "$module"
        found=0
        for notice in "$directory"/LICENSE* "$directory"/COPYING* "$directory"/NOTICE* "$directory"/PATENTS*; do
            [ -f "$notice" ] || continue
            printf '\n%s\n\n' "$(basename "$notice")"
            cat "$notice"
            found=1
        done
        if [ "$found" -ne 1 ]; then
            echo "Missing license or notice for $module" >&2
            exit 1
        fi
    done <<< "$modules"
} > "$output/NET_TAILSCALE_LICENSES.txt.tmp"
mv "$output/NET_TAILSCALE_LICENSES.txt.tmp" "$output/NET_TAILSCALE_LICENSES.txt"
