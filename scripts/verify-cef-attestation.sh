#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
MANIFEST="$ROOT/native/cef/manifest.toml"
GH="${GH:-gh}"
REPO="${GITHUB_REPOSITORY:-}"
SIGNER_PATH=".github/workflows/cef-bump.yml"
SOURCE_REF="refs/heads/main"
REQUIRE=0
TARGETS=()

usage() {
  cat <<'USAGE'
usage: verify-cef-attestation.sh [--target <triple>]... [--require-paneflow]
                                 [--repo <owner/name>] [--manifest <path>]

Fetches each Linux CEF archive pinned by native/cef/manifest.toml (its SHA-256
checked by scripts/fetch-cef.sh) and verifies its build-provenance attestation
with `gh attestation verify`: signed by this repository's
.github/workflows/cef-bump.yml, from refs/heads/main, on a GitHub-hosted runner.

A target whose manifest entry says built_by = "upstream" has no Paneflow
attestation: --require-paneflow fails on it, otherwise it is reported and
skipped. Without --target, both Linux targets are checked. When
GITHUB_OUTPUT is set, the script writes engine=paneflow when every checked
target is a verified Paneflow build, engine=upstream otherwise.

examples:
  scripts/verify-cef-attestation.sh --require-paneflow
  scripts/verify-cef-attestation.sh --target x86_64-unknown-linux-gnu --repo arthjean/paneflow
USAGE
}

while (($#)); do
  case "$1" in
    --target) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; TARGETS+=("$2"); shift 2 ;;
    --require-paneflow) REQUIRE=1; shift ;;
    --repo) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; REPO="$2"; shift 2 ;;
    --manifest) [[ $# -ge 2 ]] || { usage >&2; exit 2; }; MANIFEST="$(cd "$(dirname "$2")" && pwd -P)/$(basename "$2")"; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    *) echo "unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done

[[ -f "$MANIFEST" ]] || { echo "verify-cef-attestation: $MANIFEST does not exist" >&2; exit 1; }
[[ -n "$REPO" ]] || { echo "verify-cef-attestation: pass --repo or set GITHUB_REPOSITORY" >&2; exit 2; }
((${#TARGETS[@]})) || TARGETS=(x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu)

target_value() {
  awk -v target="$1" -v key="$2" '
    $0 == "[targets.\"" target "\"]" { in_target = 1; next }
    in_target && /^\[/ { exit }
    in_target && index($0, key " = ") == 1 {
      value = substr($0, length(key) + 4)
      gsub(/^"|"$/, "", value)
      print value
      exit
    }
  ' "$MANIFEST"
}

engine=paneflow
for target in "${TARGETS[@]}"; do
  case "$target" in
    *-unknown-linux-gnu) ;;
    *) echo "verify-cef-attestation: $target is not a Linux target; only the Linux engine is built by Paneflow" >&2; exit 2 ;;
  esac
  built_by="$(target_value "$target" built_by)"
  name="$(target_value "$target" archive_name)"
  [[ -n "$name" ]] || { echo "verify-cef-attestation: $MANIFEST pins no archive for $target" >&2; exit 1; }
  if [[ "$built_by" != paneflow ]]; then
    if ((REQUIRE)); then
      echo "::error::the CEF engine pinned for $target is built by ${built_by:-an unnamed builder}, not by Paneflow's CEF workflow; run .github/workflows/cef-bump.yml and merge the pull request it opens" >&2
      exit 1
    fi
    echo "::warning::the CEF engine pinned for $target is built by ${built_by:-an unnamed builder}: it has no Paneflow attestation, and the runtime release refuses it"
    engine=upstream
    continue
  fi
  "$ROOT/scripts/fetch-cef.sh" --manifest "$MANIFEST" --target "$target" --no-unpack
  archive="$(dirname "$MANIFEST")/prebuilt/$target/$name"
  if ! "$GH" attestation verify "$archive" \
    --repo "$REPO" \
    --signer-workflow "$REPO/$SIGNER_PATH" \
    --source-ref "$SOURCE_REF" \
    --deny-self-hosted-runners; then
    echo "::error::$name has no build-provenance attestation from $REPO/$SIGNER_PATH on $SOURCE_REF" >&2
    exit 1
  fi
  echo "$target: $name attested by $REPO/$SIGNER_PATH"
done

if [[ -n "${GITHUB_OUTPUT:-}" ]]; then
  echo "engine=$engine" >> "$GITHUB_OUTPUT"
fi
