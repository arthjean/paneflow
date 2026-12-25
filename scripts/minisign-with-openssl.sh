#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: minisign-with-openssl.sh new <key-directory>" >&2
  echo "       minisign-with-openssl.sh sign <key-directory> <file> [name-in-the-comment]" >&2
  echo "  makes a throwaway key and minisign signatures with OpenSSL 3, for tests on a machine without minisign;" >&2
  echo "  'new' writes <key-directory>/public, 'sign' writes <file>.minisig as the release does" >&2
  exit 2
}

[ "$#" -ge 2 ] || usage
command="$1"
keys="$2"

case "$command" in
  new)
    [ "$#" -eq 2 ] || usage
    mkdir -p "$keys"
    chmod 700 "$keys"
    openssl genpkey -algorithm ed25519 -out "$keys/secret.pem"
    openssl rand 8 > "$keys/id"
    { printf 'Ed'; cat "$keys/id"; openssl pkey -in "$keys/secret.pem" -pubout -outform DER | tail -c 32; } \
      | openssl base64 -A > "$keys/public"
    ;;
  sign)
    [ "$#" -eq 3 ] || [ "$#" -eq 4 ] || usage
    file="$3"
    comment="paneflow release artifact ${4:-$(basename "$file")}"
    work="$(mktemp -d)"
    trap 'rm -rf "$work"' EXIT
    openssl dgst -blake2b512 -binary "$file" > "$work/digest"
    openssl pkeyutl -sign -inkey "$keys/secret.pem" -rawin -in "$work/digest" -out "$work/signature"
    { cat "$work/signature"; printf '%s' "$comment"; } > "$work/commented"
    openssl pkeyutl -sign -inkey "$keys/secret.pem" -rawin -in "$work/commented" -out "$work/global"
    {
      echo "untrusted comment: signature from a throwaway key"
      { printf 'ED'; cat "$keys/id" "$work/signature"; } | openssl base64 -A
      printf '\ntrusted comment: %s\n' "$comment"
      openssl base64 -A -in "$work/global"
      echo
    } > "$file.minisig"
    ;;
  *) usage ;;
esac
