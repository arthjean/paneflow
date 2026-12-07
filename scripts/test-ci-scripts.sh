#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

PINNED_CACHE="Swatinem/rust-cache@d1527c8f67ef9af357290475d4af4b0fab8f12e0"
PINNED_CHECKOUT="actions/checkout@93cb6efe18208431cddfb8368fd83d5badbf9bfd"
FAKE_COMMIT="1111111111111111111111111111111111111111"
FAKE_TAG_OBJECT="2222222222222222222222222222222222222222"
FAKE_TAGGED_COMMIT="3333333333333333333333333333333333333333"
export CHECK_WORKFLOWS_REMOTE=off
export LC_ALL=C
cases=0
failures=0

expect() {
  local name="$1" expected_status="$2" pattern="$3"
  shift 3
  local output status=0
  output="$("$@" 2>&1)" || status=$?
  cases=$((cases + 1))
  if [ "$status" -ne "$expected_status" ]; then
    echo "FAIL $name: exit $status, expected $expected_status"
    printf '%s\n' "$output" | sed 's/^/    /'
    failures=$((failures + 1))
    return
  fi
  if [ -n "$pattern" ] && ! grep -qE -- "$pattern" <<<"$output"; then
    echo "FAIL $name: output does not match /$pattern/"
    printf '%s\n' "$output" | sed 's/^/    /'
    failures=$((failures + 1))
    return
  fi
  echo "ok   $name"
}

workflow() {
  local path="$WORK/$1"
  mkdir -p "$(dirname "$path")"
  cat > "$path"
  printf '%s' "$path"
}

check_workflows_cases() {
  local check="$ROOT/scripts/check-workflows.sh"
  local file

  file="$(workflow cache/saves-on-main.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CACHE
        with:
          key: build
          save-if: \${{ github.ref == 'refs/heads/main' }}
EOF
)"
  expect "a rust-cache step that saves from main only passes" 0 "saves from main only \(1 step" "$check" "$file"

  file="$(workflow cache/no-save-if.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: actions/checkout@v5
      - uses: $PINNED_CACHE
        with:
          key: build
      - run: cargo build --locked
EOF
)"
  expect "a rust-cache step without save-if is named by file and line" 1 "no-save-if\.yml:7: Swatinem/rust-cache must declare save-if" "$check" "$file"

  file="$(workflow cache/named-step.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - name: Cache
        uses: $PINNED_CACHE
      - name: Unrelated step
        with:
          save-if: \${{ github.ref == 'refs/heads/main' }}
EOF
)"
  expect "a save-if on the next step does not cover the cache step" 1 "named-step\.yml:7: Swatinem/rust-cache must declare save-if" "$check" "$file"

  file="$(workflow cache/saves-everywhere.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CACHE
        with:
          save-if: \${{ github.event_name != 'pull_request' }}
EOF
)"
  expect "a save-if that also saves from a tag is refused" 1 "saves-everywhere\.yml:6: Swatinem/rust-cache must declare save-if" "$check" "$file"

  file="$(workflow release-cached/release.yml <<EOF
cache-mode: none
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CACHE
        with:
          save-if: \${{ github.ref == 'refs/heads/main' }}
EOF
)"
  expect "a rust-cache step in the release workflow is refused" 1 "release\.yml:7: a release workflow builds without a cache" "$check" "$file"

  file="$(workflow release-open/release.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: actions/checkout@v5
EOF
)"
  expect "a release workflow without cache-mode: none is refused" 1 "release\.yml:1: a release workflow must declare cache-mode: none" "$check" "$file"

  file="$(workflow release-platform-cached/release-linux.yml <<EOF
cache-mode: none
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CACHE
        with:
          save-if: \${{ github.ref == 'refs/heads/main' }}
EOF
)"
  expect "a rust-cache step in a platform release workflow is refused" 1 "release-linux\.yml:7: a release workflow builds without a cache" "$check" "$file"

  file="$(workflow release-platform-open/release-macos.yml <<EOF
jobs:
  build:
    runs-on: macos-15
    timeout-minutes: 10
    steps:
      - uses: ./.github/actions/fetch-libghostty
EOF
)"
  expect "a platform release workflow without cache-mode: none is refused" 1 "release-macos\.yml:1: a release workflow must declare cache-mode: none" "$check" "$file"

  file="$(workflow release-platform-os/release-windows.yml <<EOF
cache-mode: none
jobs:
  build:
    runs-on: windows-2022
    timeout-minutes: 10
    steps:
      - uses: ./.github/actions/fetch-libghostty
      - if: runner.os == 'Windows'
        run: true
EOF
)"
  expect "a runner.os condition in a platform release workflow is refused" 1 "release-windows\.yml:8: a platform release workflow runs on one platform" "$check" "$file"

  file="$(workflow release-platform-comment/release-windows.yml <<EOF
cache-mode: none
jobs:
  build:
    runs-on: windows-2022
    timeout-minutes: 10
    steps:
      # no runner.os condition here
      - uses: ./.github/actions/fetch-libghostty
EOF
)"
  expect "a comment that names runner.os in a platform release workflow passes" 0 "no platform release workflow tests runner\.os" "$check" "$file"

  file="$(workflow inherit/caller.yml <<EOF
jobs:
  call:
    uses: ./.github/workflows/called.yml
    secrets: inherit
EOF
)"
  expect "a call that inherits every secret is refused" 1 "caller\.yml:4: 'secrets: inherit' hands every secret of the caller" "$check" "$file"

  file="$(workflow mapped/caller.yml <<EOF
jobs:
  call:
    uses: ./.github/workflows/called.yml
    secrets:
      TOKEN: \${{ secrets.TOKEN }}
EOF
)"
  expect "a call that maps its secrets by name passes" 0 "no call passes 'secrets: inherit'" "$check" "$file"

  file="$(
    {
      printf 'cache-mode: none\njobs:\n  build:\n    runs-on: ubuntu-24.04\n    timeout-minutes: 10\n    steps:\n      - uses: ./.github/actions/fetch-libghostty\n'
      for _ in $(seq 394); do printf '      - run: true\n'; done
    } | workflow release-long/release.yml
  )"
  expect "a release orchestrator of 401 lines is refused" 1 "release\.yml:401: the release orchestrator holds 401 lines, above its cap of 400" "$check" "$file"

  file="$(
    {
      printf 'cache-mode: none\njobs:\n  build:\n    runs-on: ubuntu-24.04\n    timeout-minutes: 10\n    steps:\n      - uses: ./.github/actions/fetch-libghostty\n'
      for _ in $(seq 393); do printf '      - run: true\n'; done
    } | workflow release-short/release.yml
  )"
  expect "a release orchestrator of 400 lines passes" 0 "the release orchestrator holds at most 400 lines" "$check" "$file"

  file="$(workflow timeout/unbounded.yml <<EOF
jobs:
  bounded:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: actions/checkout@v5
  unbounded:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@v5
        timeout-minutes: 5
EOF
)"
  expect "a job without timeout-minutes is named by file and line" 1 "unbounded\.yml:7: job 'unbounded' declares no timeout-minutes" "$check" "$file"

  file="$(workflow timeout/last-job.yml <<EOF
jobs:
  only:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@v5
EOF
)"
  expect "the last job of a file is checked too" 1 "last-job\.yml:2: job 'only' declares no timeout-minutes" "$check" "$file"

  file="$(workflow timeout/bounded.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps: &steps
      - uses: $PINNED_CHECKOUT
  again:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps: *steps
  called:
    uses: ./.github/workflows/other.yml
EOF
)"
  expect "bounded jobs and a reusable workflow call pass" 0 "every job declares timeout-minutes \(3 job" "$check" "$file"

  file="$(workflow runner/current.yml <<EOF
jobs:
  build:
    runs-on: \${{ matrix.runs-on }}
    container: ubuntu:22.04
    timeout-minutes: 10
    strategy:
      matrix:
        include:
          - runs-on: ubuntu-24.04
          - runs-on: ubuntu-24.04-arm
          - runs-on: macos-15
    steps:
      - uses: $PINNED_CHECKOUT
EOF
)"
  expect "current runner images and a 22.04 container pass" 0 "no deprecated or floating runner image in 4 runs-on line" "$check" "$file"

  file="$(workflow runner/job-level.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-22.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT
EOF
)"
  expect "a job on the retired ubuntu-22.04 image is named by file and line" 1 "job-level\.yml:3: runner image 'ubuntu-22.04' is deprecated" "$check" "$file"

  file="$(workflow runner/matrix-leg.yml <<EOF
jobs:
  build:
    runs-on: \${{ matrix.runs-on }}
    timeout-minutes: 10
    strategy:
      matrix:
        include:
          - target: aarch64-unknown-linux-gnu
            runs-on: ubuntu-22.04-arm
          - runs-on: [macos-14]
    steps:
      - uses: $PINNED_CHECKOUT
EOF
)"
  expect "a matrix leg on ubuntu-22.04-arm is refused" 1 "matrix-leg\.yml:9: runner image 'ubuntu-22.04-arm' is deprecated" "$check" "$file"
  expect "macos-14 in a label list is refused" 1 "matrix-leg\.yml:10: runner image 'macos-14' is deprecated" "$check" "$file"

  file="$(workflow runner/floating.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-latest # cheap
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT
EOF
)"
  expect "a floating -latest label is refused" 1 "floating\.yml:3: runner label 'ubuntu-latest' floats" "$check" "$file"

  file="$(workflow runner/commented.yml <<EOF
jobs:
  build:
    # runs-on: ubuntu-22.04
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT
EOF
)"
  expect "a retired image named only in a comment passes" 0 "no deprecated or floating runner image in 1 runs-on line" "$check" "$file"

  file="$(workflow cited/present.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT
      - run: bash scripts/check-workflows.sh
      - shell: pwsh
        run: ./scripts/msvc-dev-env.ps1 -Arch x64
      - run: echo "paths 'scripts/*libghostty*' and scripts/build-libghostty-*.sh are globs"
EOF
)"
  expect "scripts that exist pass, and a glob is not a script" 0 "every script a workflow or composite action cites exists \(2 script" "$check" "$file"

  file="$(workflow cited/removed.yml <<EOF
jobs:
  spike:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT
      - run: bash scripts/removed-spike.sh
      - run: scripts/ci-retry-network.sh "\$GITHUB_WORKSPACE/scripts/also-removed.ps1"
      - run: benchmarks/removed-suite.sh
EOF
)"
  expect "a workflow that calls a removed script names the workflow and the script" 1 "removed\.yml:7: scripts/removed-spike\.sh does not exist: .*removed\.yml still calls a script" "$check" "$file"
  expect "a removed script passed as an argument is found too" 1 "removed\.yml:8: scripts/also-removed\.ps1 does not exist" "$check" "$file"
  expect "a removed benchmark script is found too" 1 "removed\.yml:9: benchmarks/removed-suite\.sh does not exist" "$check" "$file"

  file="$(workflow cited/no-checkout.yml <<EOF
jobs:
  built:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT
      - run: bash scripts/check-workflows.sh
  summary:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - run: scripts/check-workflows.sh
      - uses: $PINNED_CHECKOUT
EOF
)"
  expect "a job that calls a script before its checkout is named by file and line" 1 "no-checkout\.yml:12: job 'summary' cites scripts/check-workflows\.sh before any actions/checkout step" "$check" "$file"

  file="$(workflow cited/commented.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      # scripts/removed-spike.sh used to run here.
      - uses: $PINNED_CHECKOUT
EOF
)"
  expect "a removed script named only in a comment passes" 0 "cites exists \(0 script" "$check" "$file"
}

fake_gh() {
  local bin="$WORK/fake-gh-bin"
  mkdir -p "$bin"
  cat > "$bin/gh" <<EOF
#!/usr/bin/env bash
case "\$*" in
  "auth status") exit 0 ;;
  *"/git/commits/$FAKE_COMMIT"*) exit 0 ;;
  *"/git/tags/$FAKE_TAG_OBJECT"*) echo "$FAKE_TAGGED_COMMIT"; exit 0 ;;
  *) echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
esac
EOF
  chmod +x "$bin/gh"
  printf '%s' "$bin"
}

action_pin_cases() {
  local check="$ROOT/scripts/check-workflows.sh"
  local file gh_bin
  gh_bin="$(fake_gh)"

  file="$(workflow pins/tag-ref.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: foo/bar@v1
EOF
)"
  expect "a third-party action on a tag ref is named by file and line" 1 "tag-ref\.yml:6: action 'foo/bar@v1' must be pinned to a full commit SHA" "$check" "$file"

  file="$(workflow pins/first-party-tag.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT # v5.0.1
      - uses: actions/download-artifact@v4
EOF
)"
  expect "an actions/* action on a tag ref is refused too" 1 "first-party-tag\.yml:7: action 'actions/download-artifact@v4' must be pinned" "$check" "$file"

  file="$(workflow pins/.github/actions/composite/action.yml <<EOF
runs:
  using: composite
  steps:
    - uses: dtolnay/rust-toolchain@stable
EOF
)"
  expect "a composite action is scanned for tag refs" 1 "action\.yml:4: action 'dtolnay/rust-toolchain@stable' must be pinned" "$check" "$file"

  file="$(workflow pins/local.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: ./.github/actions/fetch-libghostty
      - uses: owner/repo/sub/path@$FAKE_COMMIT # v1.2.3
EOF
)"
  expect "a local action and a SHA-pinned sub-path action pass" 0 "every pinned SHA is a commit of its repository \(1 distinct" \
    env PATH="$gh_bin:$PATH" CHECK_WORKFLOWS_REMOTE=required "$check" "$file"

  file="$(workflow pins/tag-object.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: owner/cache@$FAKE_TAG_OBJECT # v2
EOF
)"
  expect "an annotated tag object SHA is refused and the commit it points to is named" 1 \
    "tag-object\.yml:6: owner/cache@$FAKE_TAG_OBJECT is an annotated tag object, not a commit; pin the commit it points to, $FAKE_TAGGED_COMMIT" \
    env PATH="$gh_bin:$PATH" CHECK_WORKFLOWS_REMOTE=required "$check" "$file"

  file="$(workflow pins/unknown.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: owner/gone@4444444444444444444444444444444444444444
EOF
)"
  expect "a SHA that is not an object of the repository is refused" 1 "unknown\.yml:6: owner/gone@4444444444444444444444444444444444444444 is not a commit of owner/gone" \
    env PATH="$gh_bin:$PATH" CHECK_WORKFLOWS_REMOTE=required "$check" "$file"

  expect "an unknown CHECK_WORKFLOWS_REMOTE value is refused" 2 "CHECK_WORKFLOWS_REMOTE must be auto, required, or off" \
    env CHECK_WORKFLOWS_REMOTE=sometimes "$check" "$file"
}

retry_cases() {
  local retry="$ROOT/scripts/ci-retry-network.sh"
  local fake="$WORK/fake-command.sh"
  cat > "$fake" <<'EOF'
#!/usr/bin/env bash
counter="$1"
failures="$2"
message="$3"
runs=0
[ -f "$counter" ] && runs="$(cat "$counter")"
runs=$((runs + 1))
echo "$runs" > "$counter"
if [ "$runs" -le "$failures" ]; then
  echo "$message"
  exit 7
fi
echo "command output"
EOF
  chmod +x "$fake"

  local signature index=0 counter listed
  listed="$("$retry" --list-transient)"
  while IFS= read -r signature; do
    index=$((index + 1))
    counter="$WORK/retry-count-$index"
    expect "the transient signature '$signature' is retried" 0 "succeeded on attempt 2 after a transient network failure" \
      env CI_RETRY_BACKOFF_SECONDS=0 "$retry" "$fake" "$counter" 1 "error: $signature while fetching"
    cases=$((cases + 1))
    if [ "$(cat "$counter")" != "2" ]; then
      echo "FAIL the transient signature '$signature' ran the command $(cat "$counter") time(s), expected 2"
      failures=$((failures + 1))
    fi
  done <<<"$listed"
  cases=$((cases + 1))
  if [ "$index" -lt 20 ]; then
    echo "FAIL --list-transient printed $index signature(s), expected at least 20"
    failures=$((failures + 1))
  fi
  for signature in ReadFailed ProtocolError; do
    cases=$((cases + 1))
    if ! grep -qFx "$signature" <<<"$listed"; then
      echo "FAIL the Zig signature $signature is not in the transient list"
      failures=$((failures + 1))
    fi
  done

  counter="$WORK/retry-count-real-error"
  expect "a failure with no transient signature is not retried and keeps its exit code" 7 "no transient network signature; not retrying" \
    env CI_RETRY_BACKOFF_SECONDS=0 "$retry" "$fake" "$counter" 1 "error[vulnerability]: a real advisory"
  cases=$((cases + 1))
  if [ "$(cat "$counter")" != "1" ]; then
    echo "FAIL a failure with no transient signature ran the command $(cat "$counter") time(s), expected 1"
    failures=$((failures + 1))
  fi

  counter="$WORK/retry-count-exhausted"
  expect "a transient failure that never clears fails after the last attempt" 7 "still failing on a transient network error after 3 attempts" \
    env CI_RETRY_BACKOFF_SECONDS=0 "$retry" "$fake" "$counter" 9 "503 Service Unavailable"
  cases=$((cases + 1))
  if [ "$(cat "$counter")" != "3" ]; then
    echo "FAIL a transient failure that never clears ran the command $(cat "$counter") time(s), expected 3"
    failures=$((failures + 1))
  fi

  counter="$WORK/retry-count-success"
  expect "a command that succeeds runs once" 0 "command output" \
    env CI_RETRY_BACKOFF_SECONDS=0 "$retry" "$fake" "$counter" 0 "unused"
}

helper_dir() {
  local dir="$WORK/helpers/$1"
  mkdir -p "$dir"
  head -c "$2" /dev/zero > "$dir/paneflow-shim"
  head -c "$3" /dev/zero > "$dir/paneflow-ai-hook"
  printf '%s' "$dir"
}

helper_size_cases() {
  local check="$ROOT/scripts/check-helper-sizes.sh"
  local dir

  dir="$(helper_dir within 400000 300000)"
  expect "helpers under every cap pass" 0 "embedded helpers = 700000 B" "$check" "$dir"
  local reported
  reported="$("$check" "$dir" | grep -cE '^paneflow-[a-z-]+ = [0-9]+ B' || true)"
  cases=$((cases + 1))
  if [ "$reported" != "2" ]; then
    echo "FAIL the size check reports exactly the two helpers: got $reported helper line(s)"
    failures=$((failures + 1))
  else
    echo "ok   the size check reports exactly the two helpers"
  fi

  dir="$(helper_dir hook-over 400000 384001)"
  expect "a helper over its cap is named with its size and the cap" 1 "paneflow-ai-hook is 384001 B, over its hard cap of 384000 B" "$check" "$dir"

  dir="$(helper_dir at-caps 524288 384000)"
  expect "helpers at their caps fit the total cap exactly" 0 "embedded helpers = 908288 B \(hard cap 908288 B, margin 0 B\)" "$check" "$dir"

  dir="$(helper_dir near-cap 400000 383000)"
  expect "a helper within 4 KiB of its cap warns and passes" 0 "::warning::paneflow-ai-hook is 383000 B, only 1000 B under its hard cap" "$check" "$dir"

  dir="$(helper_dir missing 400000 300000)"
  rm "$dir/paneflow-ai-hook"
  expect "a missing helper fails instead of passing an unmeasured build" 1 "paneflow-ai-hook is missing" "$check" "$dir"

  dir="$(helper_dir stale-total 400000 300000)"
  printf 'const OTHER: u64 = 1;\n' > "$WORK/build.rs"
  expect "an unreadable total cap fails" 1 "could not read EMBED_SIZE_LIMIT_BYTES" env PANEFLOW_BUILD_RS="$WORK/build.rs" "$check" "$dir"

  printf 'const EMBED_SIZE_LIMIT_BYTES: u64 = 600_000;\n' > "$WORK/build.rs"
  expect "helpers over the total cap of build.rs fail" 1 "the embedded helpers total 700000 B, over the hard cap of 600000 B" env PANEFLOW_BUILD_RS="$WORK/build.rs" "$check" "$dir"
}

candidate_manifest_cases() {
  local script="$ROOT/scripts/candidate-manifest.sh"
  local dir manifest

  dir="$(helper_dir candidate-all 400000 300000)"
  manifest="$WORK/candidate-all.json"
  "$script" --target x86_64-unknown-linux-gnu --helper-dir "$dir" --out "$manifest" >/dev/null 2>&1 || true
  cases=$((cases + 1))
  if [ ! -f "$manifest" ]; then
    echo "FAIL a candidate manifest is written: $manifest is missing"
    failures=$((failures + 1))
  elif ! grep -q '"helper.paneflow-shim": {[^}]*"present": true' "$manifest" \
    || ! grep -q '"helper.paneflow-ai-hook": {[^}]*"present": true' "$manifest"; then
    echo "FAIL a candidate manifest records both helpers"
    sed 's/^/    /' "$manifest"
    failures=$((failures + 1))
  elif [ "$(grep -oE '"helper\.[a-z-]+"' "$manifest" | sort -u | wc -l | tr -d ' ')" != "2" ]; then
    echo "FAIL a candidate manifest records exactly two helper keys"
    sed 's/^/    /' "$manifest"
    failures=$((failures + 1))
  else
    echo "ok   a candidate manifest records exactly the two helpers"
  fi

  dir="$(helper_dir candidate-missing 400000 300000)"
  rm "$dir/paneflow-ai-hook"
  expect "a candidate manifest without a required helper fails naming it" 1 "missing required artifact helper.paneflow-ai-hook" \
    "$script" --target x86_64-unknown-linux-gnu --helper-dir "$dir" --out "$WORK/candidate-missing.json"
}

fake_objdump() {
  local path="$WORK/objdump-$1"
  {
    echo '#!/usr/bin/env bash'
    echo 'cat "$OBJDUMP_FIXTURE"'
  } > "$path"
  chmod +x "$path"
  printf '%s' "$path"
}

glibc_floor_cases() {
  local check="$ROOT/scripts/check-glibc-floor.sh"
  local objdump binary fixture
  objdump="$(fake_objdump canned)"
  binary="$WORK/paneflow-elf"
  : > "$binary"

  fixture="$WORK/symbols-at-floor.txt"
  cat > "$fixture" <<'SYMBOLS'
0000000000000000      DF *UND*	0000000000000000 (GLIBC_2.2.5) memcpy
0000000000000000      DF *UND*	0000000000000000 (GLIBC_2.34) __libc_start_main
0000000000000000      DF *UND*	0000000000000000 (GLIBC_2.35) __memcpy_chk
0000000000000000  w   D  *UND*	0000000000000000  Base        __gmon_start__
SYMBOLS
  expect "a binary whose highest glibc symbol is the floor passes" 0 "paneflow-elf: highest glibc symbol version 2\.35 \(floor 2\.35\)" env OBJDUMP="$objdump" OBJDUMP_FIXTURE="$fixture" "$check" 2.35 "$binary"

  fixture="$WORK/symbols-over-floor.txt"
  cat > "$fixture" <<'SYMBOLS'
0000000000000000      DF *UND*	0000000000000000 (GLIBC_2.34) __libc_start_main
0000000000000000      DF *UND*	0000000000000000 (GLIBC_2.36) arc4random
0000000000000000      DF *UND*	0000000000000000 (GLIBC_2.38) __isoc23_strtol
SYMBOLS
  expect "a binary that needs GLIBC_2.36 over a 2.35 floor fails and names the symbol" 1 "paneflow-elf needs GLIBC_2\.36 for arc4random, above the glibc 2\.35 floor" env OBJDUMP="$objdump" OBJDUMP_FIXTURE="$fixture" "$check" 2.35 "$binary"
  expect "every symbol over the floor is named" 1 "needs GLIBC_2\.38 for __isoc23_strtol" env OBJDUMP="$objdump" OBJDUMP_FIXTURE="$fixture" "$check" 2.35 "$binary"
  expect "the same binary passes a floor raised to 2.39" 0 "highest glibc symbol version 2\.38 \(floor 2\.39\)" env OBJDUMP="$objdump" OBJDUMP_FIXTURE="$fixture" "$check" 2.39 "$binary"

  fixture="$WORK/symbols-old-binutils.txt"
  cat > "$fixture" <<'SYMBOLS'
0000000000000000      DF *UND*	0000000000000000  GLIBC_2.17  memcpy
0000000000000000      DF *UND*	0000000000000000  GLIBC_2.36  arc4random
SYMBOLS
  expect "a version printed without parentheses is read too" 1 "needs GLIBC_2\.36 for arc4random" env OBJDUMP="$objdump" OBJDUMP_FIXTURE="$fixture" "$check" 2.35 "$binary"

  fixture="$WORK/symbols-single-digit-minor.txt"
  cat > "$fixture" <<'SYMBOLS'
0000000000000000      DF *UND*	0000000000000000 (GLIBC_2.4) __stack_chk_fail
0000000000000000      DF *UND*	0000000000000000 (GLIBC_2.9) pipe2
SYMBOLS
  expect "minor versions compare as numbers, so 2.9 is under 2.35" 0 "highest glibc symbol version 2\.9 " env OBJDUMP="$objdump" OBJDUMP_FIXTURE="$fixture" "$check" 2.35 "$binary"

  fixture="$WORK/symbols-none.txt"
  printf 'DYNAMIC SYMBOL TABLE:\nno symbols\n' > "$fixture"
  expect "a binary with no glibc symbol fails instead of passing unread" 1 "references no GLIBC_ symbol version" env OBJDUMP="$objdump" OBJDUMP_FIXTURE="$fixture" "$check" 2.35 "$binary"

  expect "a missing binary fails" 1 "absent-elf does not exist" env OBJDUMP="$objdump" OBJDUMP_FIXTURE="$fixture" "$check" 2.35 "$WORK/absent-elf"
  expect "a malformed floor is a usage error" 2 "must look like 2\.35" "$check" jammy "$binary"
  expect "a call without a binary is a usage error" 2 "usage: check-glibc-floor\.sh" "$check" 2.35
}

in_dir() {
  local dir="$1"
  shift
  (cd "$dir" && "$@")
}

linux_leg() {
  local dir="$WORK/release-legs/$1"
  mkdir -p "$dir/target/bundle" "$dir/target/appimage" \
    "$dir/target/x86_64-unknown-linux-gnu/debian" "$dir/target/x86_64-unknown-linux-gnu/generate-rpm"
  echo tarball > "$dir/target/bundle/paneflow-1.2.3-x86_64.tar.gz"
  echo appimage > "$dir/target/appimage/paneflow-1.2.3-x86_64.AppImage"
  echo zsync > "$dir/target/appimage/paneflow-1.2.3-x86_64.AppImage.zsync"
  echo deb > "$dir/target/x86_64-unknown-linux-gnu/debian/paneflow_1.2.3-1_amd64.deb"
  echo rpm > "$dir/target/x86_64-unknown-linux-gnu/generate-rpm/paneflow-1.2.3-1.x86_64.rpm"
  printf '%s' "$dir"
}

filter_coverage_repo() {
  local dir="$WORK/filter-coverage/$1"
  mkdir -p "$dir/.github/workflows" "$dir/app/src" "$dir/app/assets" "$dir/other"
  cat > "$dir/.github/workflows/run_tests.yml" <<'EOF'
jobs:
  changes:
    steps:
      - uses: dorny/paths-filter
        with:
          filters: |
            rust:
              - 'app/**'
            docs:
              - 'docs/**'
EOF
  printf '[package]\nname = "app"\n' > "$dir/app/Cargo.toml"
  echo asset > "$dir/app/assets/a.txt"
  echo outside > "$dir/other/b.txt"
  git -C "$dir" init -q
  printf '%s' "$dir"
}

filter_coverage_cases() {
  local check="$ROOT/scripts/check-ci-filter-coverage.sh"
  local dir

  dir="$(filter_coverage_repo covered)"
  printf 'const A: &str = include_str!("../assets/a.txt");\n' > "$dir/app/src/lib.rs"
  expect "a cited file inside the filter passes" 0 "1 citations checked against 1 patterns, 0 naming no file" "$check" "$dir"

  dir="$(filter_coverage_repo absent)"
  printf 'const F: &[u8] = include_bytes!("../../fonts/x.ttf");\n' > "$dir/app/src/lib.rs"
  expect "a cited file absent from the checkout is a notice, not an error" 0 "::notice file=app/src/lib.rs,line=1::.*'../../fonts/x.ttf' names no file in the checkout" "$check" "$dir"
  expect "an absent citation is counted in the summary" 0 "1 citations checked against 1 patterns, 1 naming no file" "$check" "$dir"

  dir="$(filter_coverage_repo uncovered)"
  printf 'const B: &str = include_str!("../../other/b.txt");\n' > "$dir/app/src/lib.rs"
  expect "a present file outside the filter still fails" 1 "build input 'other/b.txt' \(cited as '../../other/b.txt'\) is not covered" "$check" "$dir"
}

hygiene_repo() {
  local dir="$WORK/hygiene/$1"
  mkdir -p "$dir/src" "$dir/scripts" "$dir/vendor/upstream"
  cat > "$dir/src/lib.rs" <<'EOF'
const URL: &str = "https://example.com/a//b";
const HASH: char = '#';
const RAW: &str = r#"/* not a comment */"#;
fn lifetime<'a>(value: &'a str) -> &'a str {
    value
}

#[cfg(test)]
mod tests {
    #[test]
    fn works() {}
}

#[cfg(all(test, windows))]
mod windows_tests;
EOF
  cat > "$dir/scripts/tool.sh" <<'EOF'
#!/usr/bin/env bash
# shellcheck disable=SC2034
value="a # b"
cat <<'TEXT'
# a heredoc line is data
TEXT
echo "$value" ${#value}
EOF
  cat > "$dir/scripts/tool.ps1" <<'EOF'
#Requires -Version 7
<#
.SYNOPSIS
Runs the tool.
#>
$value = "a # b"
Write-Output $value
EOF
  printf '// upstream text\nfn kept() {}\n' > "$dir/vendor/upstream/lib.rs"
  git -C "$dir" init -q
  printf '%s' "$dir"
}

source_hygiene_cases() {
  local check="$ROOT/scripts/check-source-hygiene.sh"
  local dir

  dir="$(hygiene_repo clean)"
  expect "strings, char literals, shebangs, directives and help are not comments" 0 "no comment and no item after a test module in 1 Rust, 1 shell and 1 PowerShell file" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo rust-comment)"
  printf 'fn a() {}\n/// documents b\nfn b() {} // trailing\n' > "$dir/src/more.rs"
  expect "a doc comment in Rust fails with its line" 1 "src/more.rs:2: a comment in Rust code" env HYGIENE_ROOT="$dir" "$check"
  expect "a trailing comment in Rust fails with its line" 1 "src/more.rs:3: a comment in Rust code" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo item-after-tests)"
  printf '#[cfg(all(test, windows))]\nmod tests {\n    fn helper() {}\n}\n\n#[cfg(windows)]\nfn after() {}\n' > "$dir/src/order.rs"
  expect "an item after a test module fails whatever its cfg" 1 "src/order.rs:6: an item follows the test module that ends on line 4" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo shell-comment)"
  printf '#!/bin/sh\nset -e\n# explains the next line\necho ok\n' > "$dir/scripts/postinst"
  expect "a comment in an extensionless shell script fails" 1 "scripts/postinst:3: a comment in a shell script" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo powershell-comment)"
  printf '$value = 1 # counts\n<#\nnot help\n#>\n' > "$dir/scripts/other.ps1"
  expect "a trailing PowerShell comment fails" 1 "scripts/other.ps1:1: a comment in a PowerShell script" env HYGIENE_ROOT="$dir" "$check"
  expect "a block comment that is not help fails" 1 "scripts/other.ps1:2: a block comment that is not comment-based help" env HYGIENE_ROOT="$dir" "$check"
}

release_staging_cases() {
  local stage="$ROOT/scripts/stage-linux-assets.sh"
  local staged="$ROOT/scripts/check-staged-assets.sh"
  local windows="$ROOT/scripts/stage-windows-assets.sh"
  local summary="$ROOT/scripts/release-dry-run-summary.sh"
  local dir names

  dir="$(linux_leg complete)"
  expect "a complete Linux leg is staged" 0 "paneflow-1\.2\.3-x86_64\.rpm\.sha256" in_dir "$dir" "$stage" v1.2.3 x86_64 x86_64-unknown-linux-gnu
  names="$(cd "$dir/release-assets" && printf '%s ' *)"
  expect "the staged Linux assets carry the release names and one checksum each" 0 \
    "^paneflow-1\.2\.3-x86_64\.AppImage paneflow-1\.2\.3-x86_64\.AppImage\.sha256 paneflow-1\.2\.3-x86_64\.AppImage\.zsync paneflow-1\.2\.3-x86_64\.deb paneflow-1\.2\.3-x86_64\.deb\.sha256 paneflow-1\.2\.3-x86_64\.rpm paneflow-1\.2\.3-x86_64\.rpm\.sha256 paneflow-1\.2\.3-x86_64\.tar\.gz paneflow-1\.2\.3-x86_64\.tar\.gz\.sha256 $" \
    echo "$names"
  expect "a staged checksum verifies next to its asset" 0 "paneflow-1\.2\.3-x86_64\.deb: OK" in_dir "$dir/release-assets" sha256sum -c paneflow-1.2.3-x86_64.deb.sha256
  expect "staged assets pass the staging check" 0 "" in_dir "$dir" env RELEASE_MODE=release "$staged"

  dir="$(linux_leg no-rpm)"
  rm "$dir"/target/x86_64-unknown-linux-gnu/generate-rpm/*.rpm
  expect "a Linux leg without its rpm fails the staging" 1 "" in_dir "$dir" "$stage" 1.2.3 x86_64 x86_64-unknown-linux-gnu

  dir="$(linux_leg empty-appimage)"
  : > "$dir/target/appimage/paneflow-1.2.3-x86_64.AppImage"
  expect "an empty asset is refused before it is hashed" 1 "paneflow-1\.2\.3-x86_64\.AppImage is missing or empty" in_dir "$dir" "$stage" 1.2.3 x86_64 x86_64-unknown-linux-gnu
  expect "staging without its three arguments is a usage error" 2 "usage: stage-linux-assets\.sh <version> <arch> <rust-target-triple>" "$stage" 1.2.3

  dir="$WORK/release-legs/nothing"
  mkdir -p "$dir"
  expect "a release leg that staged nothing fails" 1 "No release artifacts were staged" in_dir "$dir" env RELEASE_MODE=release RUNNER_OS=Windows "$staged"
  expect "a dry-run leg that staged nothing warns and passes" 0 "::warning::No release artifacts were staged for Windows" in_dir "$dir" env RELEASE_MODE=dry-run RUNNER_OS=Windows "$staged"

  dir="$WORK/release-legs/windows"
  mkdir -p "$dir/target/wix" "$dir/target/libghostty-windows-release"
  echo msi > "$dir/target/wix/paneflow-1.2.3-x86_64.msi"
  echo '{}' > "$dir/target/libghostty-windows-release/provenance.json"
  expect "the Windows MSI and its provenance are staged under their release names" 0 "paneflow-1\.2\.3-x86_64-pc-windows-msvc\.libghostty-provenance\.json\.sha256" in_dir "$dir" "$windows" v1.2.3
  expect "the staged MSI carries the canonical name" 0 "" test -s "$dir/release-assets/paneflow-1.2.3-x86_64-pc-windows-msvc.msi"
  echo second > "$dir/target/wix/paneflow-1.2.3.1-x86_64.msi"
  expect "two MSIs under target/wix are refused" 1 "Expected exactly one MSI under target/wix/, found 2" in_dir "$dir" "$windows" 1.2.3
  rm "$dir/target/wix/paneflow-1.2.3.1-x86_64.msi" "$dir/target/libghostty-windows-release/provenance.json"
  expect "a missing provenance report is refused" 1 "Missing Windows libghostty provenance report" in_dir "$dir" "$windows" 1.2.3

  dir="$(linux_leg complete)"
  expect "the dry-run summary lists every asset with its size and hash, without the checksum files" 0 \
    '\| `paneflow-1\.2\.3-x86_64\.deb` \| 4 \| `[0-9a-f]{64}` \|' \
    env GITHUB_STEP_SUMMARY=/dev/stdout "$summary" v1.2.3 "main at abc" "$dir/release-assets"
  if env GITHUB_STEP_SUMMARY=/dev/stdout "$summary" v1.2.3 "main at abc" "$dir/release-assets" | grep -q '\.sha256` |'; then
    echo "FAIL the dry-run summary lists a .sha256 file as an asset"
    failures=$((failures + 1))
  fi
  cases=$((cases + 1))
}

signing_detection_cases() {
  local macos="$ROOT/scripts/detect-macos-signing.sh"
  local windows="$ROOT/scripts/detect-windows-signing.sh"
  local sign="$ROOT/scripts/sign-linux-packages.sh"
  local apple=(APPLE_DEVELOPER_CERT_P12=p12 APPLE_DEVELOPER_CERT_PASSWORD=pw APPLE_ID=id APPLE_APP_SPECIFIC_PASSWORD=app APPLE_TEAM_ID=team)
  local azure=(AZURE_TENANT_ID=t AZURE_CLIENT_ID=c AZURE_CLIENT_SECRET=s AZURE_TRUSTED_SIGNING_ENDPOINT=e AZURE_TRUSTED_SIGNING_ACCOUNT=a AZURE_TRUSTED_SIGNING_CERT_PROFILE=p)
  local clean=(env -u APPLE_DEVELOPER_CERT_P12 -u APPLE_DEVELOPER_CERT_PASSWORD -u APPLE_ID -u APPLE_APP_SPECIFIC_PASSWORD -u APPLE_TEAM_ID
    -u AZURE_TENANT_ID -u AZURE_CLIENT_ID -u AZURE_CLIENT_SECRET -u AZURE_TRUSTED_SIGNING_ENDPOINT -u AZURE_TRUSTED_SIGNING_ACCOUNT -u AZURE_TRUSTED_SIGNING_CERT_PROFILE
    -u GPG_PRIVATE_KEY -u GPG_KEY_ID -u GPG_PASSPHRASE GITHUB_OUTPUT=/dev/stdout GITHUB_REF=refs/heads/feature)

  expect "five Apple secrets enable macOS signing" 0 "^signing_available=true$" "${clean[@]}" "${apple[@]}" RELEASE_MODE=release "$macos"
  expect "a dry-run without Apple secrets builds unsigned" 0 "^signing_available=false$" "${clean[@]}" RELEASE_MODE=dry-run "$macos"
  expect "the unsigned dry-run names the ref" 0 "Signing secrets unavailable on refs/heads/feature: building unsigned dry-run artifacts" "${clean[@]}" RELEASE_MODE=dry-run "$macos"
  expect "a release without Apple secrets fails" 1 "macOS signing required" "${clean[@]}" RELEASE_MODE=release "$macos"
  expect "one missing Apple secret is enough to fail a release" 1 "macOS signing required" "${clean[@]}" "${apple[@]}" APPLE_TEAM_ID= RELEASE_MODE=release "$macos"

  expect "six Azure secrets enable Windows signing" 0 "^signing_available=true$" "${clean[@]}" "${azure[@]}" "$windows"
  expect "a missing Azure secret skips the MSI chain" 0 "^signing_available=false$" "${clean[@]}" "${azure[@]}" AZURE_CLIENT_SECRET= "$windows"

  expect "a dry-run without the GPG key skips the package signature" 0 "GPG signing skipped::Signing secrets unavailable on refs/heads/feature" "${clean[@]}" RELEASE_MODE=dry-run "$sign" x86_64-unknown-linux-gnu
  expect "a release without the GPG key fails with the contract message" 1 "GPG signing failed: key not loaded" "${clean[@]}" RELEASE_MODE=release "$sign" x86_64-unknown-linux-gnu
  expect "a short GPG key id is refused" 1 "GPG_KEY_ID must be the 40-char hex fingerprint \(got 16 chars\)" "${clean[@]}" GPG_PRIVATE_KEY=armor GPG_KEY_ID=0123456789ABCDEF RELEASE_MODE=release "$sign" x86_64-unknown-linux-gnu
  expect "package signing without a target is a usage error" 2 "usage: sign-linux-packages\.sh <rust-target-triple>" "$sign"
}

fake_git_remote() {
  local bin="$WORK/fake-git-$1"
  mkdir -p "$bin"
  {
    echo '#!/usr/bin/env bash'
    echo 'cat "$FAKE_LS_REMOTE"'
  } > "$bin/git"
  chmod +x "$bin/git"
  printf '%s' "$bin"
}

release_tag_cases() {
  local check="$ROOT/scripts/require-tag-at-commit.sh"
  local previous="$ROOT/scripts/resolve-previous-release.sh"
  local smoke="$ROOT/scripts/smoke-linux-package.sh"
  local bin listing gh_bin
  bin="$(fake_git_remote remote)"
  listing="$WORK/ls-remote.txt"

  printf '%s\trefs/tags/v1.2.3\n' "$FAKE_COMMIT" > "$listing"
  expect "a lightweight tag on the built commit passes" 0 "v1\.2\.3 still points to $FAKE_COMMIT" env PATH="$bin:$PATH" FAKE_LS_REMOTE="$listing" GITHUB_REPOSITORY=o/r "$check" v1.2.3 "$FAKE_COMMIT"

  printf '%s\trefs/tags/v1.2.3\n%s\trefs/tags/v1.2.3^{}\n' "$FAKE_TAG_OBJECT" "$FAKE_TAGGED_COMMIT" > "$listing"
  expect "an annotated tag is compared through the commit it points to" 0 "still points to $FAKE_TAGGED_COMMIT" env PATH="$bin:$PATH" FAKE_LS_REMOTE="$listing" GITHUB_REPOSITORY=o/r "$check" v1.2.3 "$FAKE_TAGGED_COMMIT"
  expect "a tag moved to another commit fails and names both" 1 "Tag v1\.2\.3 now points to $FAKE_TAGGED_COMMIT, this run built $FAKE_COMMIT\. Re-run the release" env PATH="$bin:$PATH" FAKE_LS_REMOTE="$listing" GITHUB_REPOSITORY=o/r "$check" v1.2.3 "$FAKE_COMMIT"

  : > "$listing"
  expect "a deleted tag fails" 1 "Tag v1\.2\.3 now points to nothing" env PATH="$bin:$PATH" FAKE_LS_REMOTE="$listing" GITHUB_REPOSITORY=o/r "$check" v1.2.3 "$FAKE_COMMIT"
  expect "the tag check without a repository fails" 1 "GITHUB_REPOSITORY is required" env -u GITHUB_REPOSITORY PATH="$bin:$PATH" FAKE_LS_REMOTE="$listing" "$check" v1.2.3 "$FAKE_COMMIT"

  gh_bin="$(canned_gh)"
  printf 'v1.2.3\nv1.2.2\nv1.2.1\n' > "$WORK/release-list.txt"
  expect "the previous release is the newest one that is not the current tag" 0 "^old_tag=v1\.2\.2$" env PATH="$gh_bin:$PATH" CANNED_GH_LOG="$WORK/gh.log" CANNED_GH_OUTPUT="$WORK/release-list.txt" GITHUB_OUTPUT=/dev/stdout "$previous" v1.2.3
  expect "the previous version drops the v prefix" 0 "^old_version=1\.2\.2$" env PATH="$gh_bin:$PATH" CANNED_GH_LOG="$WORK/gh.log" CANNED_GH_OUTPUT="$WORK/release-list.txt" GITHUB_OUTPUT=/dev/stdout "$previous" v1.2.3
  printf 'browser-runtime-v0.3.0\nv1.2.3\nbrowser-runtime-v0.2.0\nv1.2.2\n' > "$WORK/release-list-runtime.txt"
  expect "a newer browser runtime release is never the previous application release" 0 "^old_tag=v1\.2\.2$" env PATH="$gh_bin:$PATH" CANNED_GH_LOG="$WORK/gh.log" CANNED_GH_OUTPUT="$WORK/release-list-runtime.txt" GITHUB_OUTPUT=/dev/stdout "$previous" v1.2.3
  printf 'browser-runtime-v0.3.0\n' > "$WORK/release-list-only-runtime.txt"
  expect "only browser runtime releases leave no previous application release" 0 "No previous stable release found" env PATH="$gh_bin:$PATH" CANNED_GH_LOG="$WORK/gh.log" CANNED_GH_OUTPUT="$WORK/release-list-only-runtime.txt" GITHUB_OUTPUT=/dev/stdout "$previous" v1.2.3

  expect "the package smoke refuses an unknown distribution" 2 "unknown distribution 'gentoo'" "$smoke" gentoo 1.2.3 "$WORK"
  expect "the package smoke without its arguments is a usage error" 2 "usage: smoke-linux-package\.sh" "$smoke" ubuntu
}

libghostty_archive_cases() {
  local compare="$ROOT/scripts/compare-libghostty-archive.sh"
  local dir="$WORK/libghostty-archive"
  mkdir -p "$dir"
  printf 'rebuilt' > "$dir/rebuilt.a"
  printf 'rebuilt' > "$dir/same.a"
  printf 'published' > "$dir/other.a"

  expect "a rebuilt archive identical to the published one passes" 0 \
    "x86_64-unknown-linux-gnu: the rebuilt archive is the published one \([0-9a-f]{64}\)" \
    "$compare" x86_64-unknown-linux-gnu "$dir/rebuilt.a" "$dir/same.a"
  expect "a drifted archive is refused with its target and both hashes" 1 \
    "aarch64-apple-darwin: the published archive is not the one the recipe produces: rebuilt [0-9a-f]{64}, published [0-9a-f]{64}" \
    "$compare" aarch64-apple-darwin "$dir/rebuilt.a" "$dir/other.a"
  expect "a missing published archive is named with its target" 1 \
    "aarch64-apple-darwin: missing archive .*absent\.a" \
    "$compare" aarch64-apple-darwin "$dir/rebuilt.a" "$dir/absent.a"
  expect "the archive comparison without its arguments is a usage error" 2 \
    "usage: compare-libghostty-archive\.sh" \
    "$compare" x86_64-unknown-linux-gnu
}

cef_sdk_fixture_archive() {
  local dir="$1" name="$2"
  local tree="$dir/tree/${name%.tar.bz2}"
  mkdir -p "$tree/Release/locales" "$tree/Resources" "$tree/include" "$tree/libcef_dll" "$tree/cmake"
  printf 'lib' > "$tree/Release/libcef.so"
  printf 'pak' > "$tree/Release/locales/en-US.pak"
  printf 'icu' > "$tree/Resources/icudtl.dat"
  printf 'h' > "$tree/include/cef_version.h"
  printf 'cc' > "$tree/libcef_dll/wrapper.cc"
  printf 'cmake' > "$tree/cmake/cef_variables.cmake"
  printf 'project()' > "$tree/CMakeLists.txt"
  printf 'credits' > "$tree/CREDITS.html"
  tar -cjf "$dir/$name" -C "$dir/tree" "${name%.tar.bz2}"
}

fetch_cef_unpack_cases() {
  local fetch="$1" dir="$2/unpack"
  local name="cef_binary_fixture_linux64_minimal.tar.bz2"
  mkdir -p "$dir/source"
  cef_sdk_fixture_archive "$dir/source" "$name"
  local sha
  sha="$(sha256sum "$dir/source/$name" | awk '{print $1}')"
  cef_fixture_manifest "$dir/good" "$dir/source/$name" "$sha"
  local sdk="$dir/good/sdk/1.0.0/cef_linux_x86_64"
  local host
  host="$(rustc -vV 2>/dev/null | sed -n 's/^host: //p')"
  if [ "$host" != "x86_64-unknown-linux-gnu" ]; then
    echo "skip the CEF unpack cases: they unpack the host target, $host"
    return
  fi
  expect "the host target's CEF archive is unpacked into the cef-dll-sys layout" 0 \
    "x86_64-unknown-linux-gnu: unpacked .*sdk/1\.0\.0/cef_linux_x86_64" \
    "$fetch" --manifest "$dir/good/manifest.toml"
  cases=$((cases + 1))
  if [ -f "$sdk/libcef.so" ] && [ -f "$sdk/icudtl.dat" ] && [ -f "$sdk/locales/en-US.pak" ] \
    && [ -f "$sdk/include/cef_version.h" ] && [ -f "$sdk/CMakeLists.txt" ] \
    && grep -q "\"name\": \"$name\"" "$sdk/archive.json" \
    && grep -q "\"sha1\": \"$(sha1sum "$dir/source/$name" | awk '{print $1}')\"" "$sdk/archive.json"; then
    echo "ok   the unpacked SDK merges Release and Resources and records archive.json"
  else
    echo "FAIL the unpacked SDK layout is wrong: $(find "$dir/good/sdk" -type f | sort | tr '\n' ' ')"
    failures=$((failures + 1))
  fi
  expect "an SDK already unpacked from the same archive is left alone" 0 \
    "x86_64-unknown-linux-gnu: CEF SDK already unpacked" \
    "$fetch" --manifest "$dir/good/manifest.toml"
  expect "--no-unpack places the archive without unpacking it" 0 \
    "already in place" \
    "$fetch" --manifest "$dir/good/manifest.toml" --no-unpack
}

cef_fixture_manifest() {
  local dir="$1" archive="$2" sha="$3"
  mkdir -p "$dir"
  cat > "$dir/manifest.toml" <<EOF
schema_version = 1
cef_version = "1.0.0+gfixture+chromium-1.0.0.0"

[targets."x86_64-unknown-linux-gnu"]
cef_platform = "linux64"
archive_url = "file://$archive"
archive_name = "cef_binary_fixture_linux64_minimal.tar.bz2"
archive_sha256 = "$sha"
archive_bytes = 7
EOF
}

fetch_cef_cases() {
  local fetch="$ROOT/scripts/fetch-cef.sh"
  local dir="$WORK/fetch-cef"
  local archive="$dir/source/cef.tar.bz2"
  mkdir -p "$dir/source"
  printf 'archive' > "$archive"
  local good
  good="$(sha256sum "$archive" | awk '{print $1}')"
  local placed="prebuilt/x86_64-unknown-linux-gnu/cef_binary_fixture_linux64_minimal.tar.bz2"

  cef_fixture_manifest "$dir/good" "$archive" "$good"
  expect "a CEF archive whose hash matches the manifest is placed" 0 \
    "x86_64-unknown-linux-gnu: placed .*$placed \($good\)" \
    "$fetch" --manifest "$dir/good/manifest.toml" --target x86_64-unknown-linux-gnu --no-unpack
  expect "a CEF archive already in place is left alone" 0 \
    "x86_64-unknown-linux-gnu: CEF 1\.0\.0\+gfixture\+chromium-1\.0\.0\.0 already in place" \
    "$fetch" --manifest "$dir/good/manifest.toml" --target x86_64-unknown-linux-gnu --no-unpack

  cef_fixture_manifest "$dir/bad" "$archive" "$(printf '0%.0s' {1..64})"
  mkdir -p "$dir/bad/prebuilt/x86_64-unknown-linux-gnu"
  printf 'stale' > "$dir/bad/$placed"
  expect "a CEF archive whose hash differs from the manifest is refused" 1 \
    "downloaded archive hash $good does not match manifest archive_sha256 0{64}" \
    "$fetch" --manifest "$dir/bad/manifest.toml" --target x86_64-unknown-linux-gnu --no-unpack
  cases=$((cases + 1))
  if [ -n "$(find "$dir/bad/prebuilt" -type f)" ]; then
    echo "FAIL a refused CEF archive left files in place: $(find "$dir/bad/prebuilt" -type f)"
    failures=$((failures + 1))
  else
    echo "ok   a refused CEF archive leaves no archive in place"
  fi

  expect "a target the CEF manifest does not declare is refused" 1 \
    "manifest declares no target aarch64-apple-darwin" \
    "$fetch" --manifest "$dir/good/manifest.toml" --target aarch64-apple-darwin

  fetch_cef_unpack_cases "$fetch" "$dir"
  expect "the tracked CEF manifest pins all four shipping targets" 0 "" \
    bash -c "for t in x86_64-unknown-linux-gnu aarch64-unknown-linux-gnu aarch64-apple-darwin x86_64-pc-windows-msvc; do
      awk -v t=\"\$t\" '\$0 == \"[targets.\\\"\" t \"\\\"]\" { f = 1; next } f && /^\\[/ { exit } f && /^archive_sha256 = \"[0-9a-f]{64}\"\$/ { s = 1 } f && /^archive_url = \"https:\\/\\// { u = 1 } END { exit !(s && u) }' '$ROOT/native/cef/manifest.toml' || { echo \"missing pin for \$t\"; exit 1; }
    done"
}

have_tool() {
  local tool="$1" purpose="$2"
  if command -v "$tool" >/dev/null; then
    return 0
  fi
  if [ -n "${CI:-}" ]; then
    echo "FAIL $tool is required in CI to test $purpose"
    failures=$((failures + 1))
    cases=$((cases + 1))
  else
    echo "skip the $purpose cases: $tool is not installed"
  fi
  return 1
}

new_minisign_key() {
  local dir="$WORK/minisign/$1"
  mkdir -p "$dir"
  minisign -G -W -f -p "$dir/key.pub" -s "$dir/key.sec" >/dev/null
  printf '%s' "$dir"
}

minisign_pubkey() {
  sed -n 2p "$1/key.pub"
}

sign_asset() {
  local key_dir="$1" asset="$2" name="${3:-$(basename "$2")}"
  minisign -S -s "$key_dir/key.sec" -m "$asset" -t "paneflow release artifact $name" >/dev/null
}

release_signature_cases() {
  have_tool minisign "scripts/verify-release-signatures.sh" || return 0
  local verify="$ROOT/scripts/verify-release-signatures.sh"
  local current next dir
  current="$(new_minisign_key current)"
  next="$(new_minisign_key next)"
  dir="$WORK/release-assets"
  mkdir -p "$dir"

  printf 'deb payload' > "$dir/paneflow-1.2.3-x86_64.deb"
  printf 'rpm payload' > "$dir/paneflow-1.2.3-x86_64.rpm"
  sign_asset "$current" "$dir/paneflow-1.2.3-x86_64.deb"
  sign_asset "$current" "$dir/paneflow-1.2.3-x86_64.rpm"
  expect "assets signed by the embedded key pass" 0 "2 asset\(s\) carry a valid minisign signature" \
    env PANEFLOW_MINISIGN_PUBKEY="$(minisign_pubkey "$current")" "$verify" "$dir/paneflow-1.2.3-x86_64.deb" "$dir/paneflow-1.2.3-x86_64.rpm"

  printf 'tampered' >> "$dir/paneflow-1.2.3-x86_64.rpm"
  expect "an asset changed after signing fails before publishing" 1 "Signature check failed for paneflow-1\.2\.3-x86_64\.rpm: no embedded key verifies" \
    env PANEFLOW_MINISIGN_PUBKEY="$(minisign_pubkey "$current")" "$verify" "$dir/paneflow-1.2.3-x86_64.deb" "$dir/paneflow-1.2.3-x86_64.rpm"

  printf 'aarch64 payload' > "$dir/paneflow-1.2.3-aarch64.deb"
  expect "an asset without a signature fails" 1 "Signature check failed for paneflow-1\.2\.3-aarch64\.deb: paneflow-1\.2\.3-aarch64\.deb\.minisig is missing" \
    env PANEFLOW_MINISIGN_PUBKEY="$(minisign_pubkey "$current")" "$verify" "$dir/paneflow-1.2.3-aarch64.deb"

  sign_asset "$next" "$dir/paneflow-1.2.3-aarch64.deb"
  expect "a signature from a key no binary embeds fails" 1 "Signature check failed for paneflow-1\.2\.3-aarch64\.deb: no embedded key verifies" \
    env PANEFLOW_MINISIGN_PUBKEY="$(minisign_pubkey "$current")" "$verify" "$dir/paneflow-1.2.3-aarch64.deb"
  expect "a signature from the rotation key passes" 0 "verified: paneflow-1\.2\.3-aarch64\.deb" \
    env PANEFLOW_MINISIGN_PUBKEY="$(minisign_pubkey "$current")" PANEFLOW_MINISIGN_PUBKEY_NEXT="$(minisign_pubkey "$next")" "$verify" "$dir/paneflow-1.2.3-aarch64.deb"

  printf 'old release' > "$dir/paneflow-1.2.4-x86_64.deb"
  sign_asset "$current" "$dir/paneflow-1.2.4-x86_64.deb" "paneflow-1.2.2-x86_64.deb"
  expect "a valid signature made for another asset name fails" 1 "Signature check failed for paneflow-1\.2\.4-x86_64\.deb: the signature was made for 'paneflow release artifact paneflow-1\.2\.2-x86_64\.deb'" \
    env PANEFLOW_MINISIGN_PUBKEY="$(minisign_pubkey "$current")" "$verify" "$dir/paneflow-1.2.4-x86_64.deb"

  expect "an empty embedded key fails" 1 "PANEFLOW_MINISIGN_PUBKEY is empty" \
    env PANEFLOW_MINISIGN_PUBKEY=" " "$verify" "$dir/paneflow-1.2.3-x86_64.deb"
}

cask_template() {
  local path="$WORK/cask/$1"
  mkdir -p "$(dirname "$path")"
  cat > "$path"
  printf '%s' "$path"
}

render_cask_cases() {
  have_tool ruby "scripts/render-cask.sh" || return 0
  local render="$ROOT/scripts/render-cask.sh"
  local sha="0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
  local template published out="$WORK/cask/out.rb"
  mkdir -p "$WORK/cask"

  expect "the repository template renders and parses" 0 "rendered .*: version 1\.2\.3, sha256 $sha, Syntax OK" \
    "$render" "$ROOT/packaging/homebrew/paneflow.rb" 1.2.3 "$sha" "$out"
  cases=$((cases + 1))
  if ! grep -qx '  version "1.2.3"' "$out" || ! grep -qx "  sha256 \"$sha\"" "$out"; then
    echo "FAIL the rendered cask does not carry the version and sha256 lines"
    failures=$((failures + 1))
  fi

  template="$(printf 'cask "paneflow" do\r\n  version "0.0.0"\r\n  sha256 "%064d"\r\nend\r\n' 0 | cask_template crlf.rb)"
  expect "a CRLF template renders" 0 "version 1\.2\.3" "$render" "$template" 1.2.3 "$sha" "$out"

  template="$(cask_template indented.rb <<'EOF'
cask "paneflow" do
    version "0.0.0"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"
end
EOF
)"
  expect "a template the sed no longer matches fails before the push" 1 "Cask version is missing, expected 1\.2\.3" "$render" "$template" 1.2.3 "$sha" "$out"

  template="$(cask_template leftover.rb <<'EOF'
cask "paneflow" do
  version "0.0.0"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"
  livecheck do
    version "0.0.0"
  end
end
EOF
)"
  expect "a leftover 0.0.0 placeholder fails" 1 "still carries a template placeholder" "$render" "$template" 1.2.3 "$sha" "$out"

  template="$(cask_template broken.rb <<'EOF'
cask "paneflow" do
  version "0.0.0"
  sha256 "0000000000000000000000000000000000000000000000000000000000000000"
EOF
)"
  expect "a cask that is not valid Ruby fails" 1 "the rendered cask is not valid Ruby" "$render" "$template" 1.2.3 "$sha" "$out"

  published="$(cask_template published.rb <<'EOF'
cask "paneflow" do
  version "1.10.0"
  sha256 "1111111111111111111111111111111111111111111111111111111111111111"
end
EOF
)"
  expect "a version lower than the tap's is refused" 1 "Cask version 1\.9\.0 is lower than the 1\.10\.0 the tap already publishes" \
    "$render" "$ROOT/packaging/homebrew/paneflow.rb" 1.9.0 "$sha" "$out" "$published"
  expect "the same version as the tap renders" 0 "the tap publishes 1\.10\.0, rendering 1\.10\.0" \
    "$render" "$ROOT/packaging/homebrew/paneflow.rb" 1.10.0 "$sha" "$out" "$published"
  expect "a higher version than the tap renders" 0 "the tap publishes 1\.10\.0, rendering 1\.11\.0" \
    "$render" "$ROOT/packaging/homebrew/paneflow.rb" 1.11.0 "$sha" "$out" "$published"
  expect "a tag that is not a stable version is refused" 1 "is not MAJOR\.MINOR\.PATCH" \
    "$render" "$ROOT/packaging/homebrew/paneflow.rb" 1.2.3-rc.1 "$sha" "$out"
}

new_gpg_home() {
  local home="$WORK/gnupg-$1"
  mkdir -p "$home"
  chmod 700 "$home"
  gpg --homedir "$home" --batch --quiet --passphrase '' --quick-gen-key "Paneflow $1 <$1@example.invalid>" ed25519 sign never 2>/dev/null
  gpg --homedir "$home" --batch --quiet --armor --export > "$home/key.asc"
  printf '%s' "$home"
}

fake_streams() {
  local root="$1" version="$2" gpg_home="$3" arch packages sha size
  mkdir -p "$root/apt/dists/stable" "$root/rpm/repodata" "$root/cask"
  {
    printf 'Origin: Paneflow test\nSuite: stable\nCodename: stable\nArchitectures: amd64 arm64\nComponents: main\nSHA256:\n'
    for arch in amd64 arm64; do
      packages="$root/apt/dists/stable/main/binary-$arch"
      mkdir -p "$packages"
      printf 'Package: paneflow\nVersion: %s-1\nArchitecture: %s\nFilename: pool/main/p/paneflow/paneflow_%s-1_%s.deb\n\nPackage: paneflow-browser-runtime-%s\nVersion: %s\nArchitecture: %s\n\n' \
        "$version" "$arch" "$version" "$arch" "$version" "$version" "$arch" > "$packages/Packages"
      gzip -n -c "$packages/Packages" > "$packages/Packages.gz"
      sha="$(sha256sum "$packages/Packages.gz" | awk '{print $1}')"
      size="$(wc -c < "$packages/Packages.gz" | tr -d ' ')"
      printf ' %s %s main/binary-%s/Packages.gz\n' "$sha" "$size" "$arch"
    done
  } > "$root/apt/dists/stable/Release"
  gpg --homedir "$gpg_home" --batch --quiet --yes --clearsign --output "$root/apt/dists/stable/InRelease" "$root/apt/dists/stable/Release"

  {
    printf '<?xml version="1.0" encoding="UTF-8"?>\n<metadata packages="4">\n'
    for arch in x86_64 aarch64; do
      for release in 1.0.0 "$version"; do
        printf '<package type="rpm">\n  <name>paneflow</name>\n  <arch>%s</arch>\n  <version epoch="0" ver="%s" rel="1"/>\n</package>\n' "$arch" "$release"
      done
      printf '<package type="rpm">\n  <name>paneflow-browser-runtime-%s</name>\n  <arch>%s</arch>\n  <version epoch="0" ver="%s" rel="1"/>\n</package>\n' "$version" "$arch" "$version"
    done
    printf '</metadata>\n'
  } | gzip -n -c > "$root/rpm/primary.xml.gz"
  sha="$(sha256sum "$root/rpm/primary.xml.gz" | awk '{print $1}')"
  mv "$root/rpm/primary.xml.gz" "$root/rpm/repodata/$sha-primary.xml.gz"
  printf '<?xml version="1.0" encoding="UTF-8"?>\n<repomd xmlns="http://linux.duke.edu/metadata/repo">\n  <revision>1</revision>\n  <data type="primary">\n    <checksum type="sha256">%s</checksum>\n    <location href="repodata/%s-primary.xml.gz"/>\n  </data>\n</repomd>\n' \
    "$sha" "$sha" > "$root/rpm/repodata/repomd.xml"
  gpg --homedir "$gpg_home" --batch --quiet --yes --armor --detach-sign --output "$root/rpm/repodata/repomd.xml.asc" "$root/rpm/repodata/repomd.xml"

  printf 'cask "paneflow" do\n  version "%s"\n  sha256 "%s"\nend\n' "$version" "$(printf '%064d' 7)" > "$root/cask/paneflow.rb"
}

published_stream_cases() {
  have_tool gpg "scripts/verify-published-streams.sh" || return 0
  have_tool gpgv "scripts/verify-published-streams.sh" || return 0
  have_tool python3 "scripts/verify-published-streams.sh" || return 0
  local verify="$ROOT/scripts/verify-published-streams.sh"
  local signer other root="$WORK/streams" log="$WORK/streams-server.log" port="" server
  signer="$(new_gpg_home signer)"
  other="$(new_gpg_home other)"
  fake_streams "$root/current" 1.2.3 "$signer"
  fake_streams "$root/tampered" 1.2.3 "$signer"
  sed -i 's/^Origin: Paneflow test$/Origin: Paneflow forged/' "$root/tampered/apt/dists/stable/InRelease"
  fake_streams "$root/swapped" 1.2.3 "$signer"
  printf 'Package: paneflow\nVersion: 9.9.9-1\n\n' | gzip -n -c > "$root/swapped/apt/dists/stable/main/binary-arm64/Packages.gz"
  fake_streams "$root/foreign" 1.2.3 "$other"

  python3 -u -m http.server 0 --bind 127.0.0.1 --directory "$root" > "$log" 2>&1 &
  server=$!
  for _ in $(seq 1 50); do
    port="$(sed -nE 's/.* port ([0-9]+).*/\1/p' "$log" | head -1)"
    [ -n "$port" ] && break
    sleep 0.1
  done
  if [ -z "$port" ]; then
    echo "FAIL the fixture HTTP server did not start: $(cat "$log")"
    failures=$((failures + 1))
    cases=$((cases + 1))
    kill "$server" 2>/dev/null || true
    return 0
  fi
  local base="http://127.0.0.1:$port"
  local common=(env PANEFLOW_RELEASE_KEY="$signer/key.asc" PANEFLOW_VERIFY_INTERVAL_SECONDS=0)

  expect "every stream serving the version, with valid signatures, passes" 0 "cask: version 1\.2\.3" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/current" PANEFLOW_CASK_URL="$base/current/cask/paneflow.rb" PANEFLOW_VERIFY_ATTEMPTS=1 "$verify" 1.2.3
  expect "the apt check reports the signed InRelease and both architectures" 0 "apt: InRelease signature valid; paneflow amd64 1\.2\.3-1 arm64 1\.2\.3-1" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/current" PANEFLOW_VERIFY_ATTEMPTS=1 "$verify" --stream apt v1.2.3
  cases=$((cases + 1))
  if ! grep -qE 'GET /current/apt/dists/stable/InRelease\?cb=[0-9]+-' "$log"; then
    echo "FAIL the stream check did not bypass the CDN cache with a cache-busting query"
    failures=$((failures + 1))
  fi

  expect "a stream still serving the old version fails after every attempt, naming the stream" 1 \
    "apt stream: main/binary-amd64/Packages\.gz still lists paneflow 1\.2\.3-1, expected 1\.3\.0, after 5 attempt\(s\) 0 s apart" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/current" PANEFLOW_CASK_URL="$base/current/cask/paneflow.rb" "$verify" 1.3.0
  expect "a stale rpm stream is named with the newest version it lists" 1 "rpm stream: repodata lists no paneflow 1\.3\.0 for x86_64 \(newest: 1\.2\.3\)" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/current" PANEFLOW_VERIFY_ATTEMPTS=2 "$verify" --stream rpm 1.3.0
  expect "a stale cask is named" 1 "cask stream: the cask still declares version 1\.2\.3, expected 1\.3\.0" \
    "${common[@]}" PANEFLOW_CASK_URL="$base/current/cask/paneflow.rb" PANEFLOW_VERIFY_ATTEMPTS=2 "$verify" --stream cask 1.3.0
  expect "a tampered InRelease fails at once on its signature" 1 "::error::apt stream: InRelease does not carry a valid signature from key\.asc" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/tampered" "$verify" --stream apt 1.2.3
  cases=$((cases + 1))
  if PANEFLOW_RELEASE_KEY="$signer/key.asc" PANEFLOW_VERIFY_INTERVAL_SECONDS=0 PANEFLOW_PKG_BASE_URL="$base/tampered" "$verify" --stream apt 1.2.3 2>&1 | grep -q 'attempt 1/'; then
    echo "FAIL a bad signature was retried instead of failing at once"
    failures=$((failures + 1))
  fi
  expect "a Packages.gz that does not match the signed InRelease fails" 1 "main/binary-arm64/Packages\.gz has SHA256 [0-9a-f]+, the signed InRelease expects" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/swapped" PANEFLOW_VERIFY_ATTEMPTS=1 "$verify" --stream apt 1.2.3
  expect "repositories signed by another key fail" 1 "rpm stream: repomd\.xml does not carry a valid signature" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/foreign" "$verify" --stream rpm 1.2.3
  expect "a prerelease version is refused" 2 "is not a stable MAJOR\.MINOR\.PATCH version" "$verify" 1.3.0-rc.1
  expect "a browser runtime release is checked by its versioned package in apt" 0 "apt: InRelease signature valid; paneflow-browser-runtime-1\.2\.3 amd64 1\.2\.3 arm64 1\.2\.3" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/current" PANEFLOW_VERIFY_ATTEMPTS=1 "$verify" --runtime --stream apt browser-runtime-v1.2.3
  expect "a browser runtime release is checked by its versioned package in rpm" 0 "rpm: repomd\.xml signature valid; paneflow-browser-runtime-1\.2\.3 1\.2\.3 on x86_64 aarch64" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/current" PANEFLOW_VERIFY_ATTEMPTS=1 "$verify" --runtime --stream rpm browser-runtime-v1.2.3
  expect "a browser runtime version missing from the repository is named" 1 "apt stream: main/binary-amd64/Packages\.gz lists no paneflow-browser-runtime-1\.3\.0 package" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/current" PANEFLOW_VERIFY_ATTEMPTS=1 "$verify" --runtime --stream apt browser-runtime-v1.3.0

  kill "$server" 2>/dev/null || true
  wait "$server" 2>/dev/null || true
}

canned_gh() {
  local bin="$WORK/canned-gh-bin"
  mkdir -p "$bin"
  cat > "$bin/gh" <<'EOF'
#!/usr/bin/env bash
printf '%s\n' "$*" >> "$CANNED_GH_LOG"
if [ "${CANNED_GH_EXIT:-0}" -ne 0 ]; then
  cat "$CANNED_GH_OUTPUT" >&2
  exit "$CANNED_GH_EXIT"
fi
cat "$CANNED_GH_OUTPUT"
EOF
  chmod +x "$bin/gh"
  printf '%s' "$bin"
}

release_publication_cases() {
  local guard="$ROOT/scripts/require-unpublished-release.sh"
  local digests="$ROOT/scripts/verify-release-digests.sh"
  local bin answer="$WORK/canned-gh-answer" log="$WORK/canned-gh.log" dir="$WORK/built-assets"
  bin="$(canned_gh)"
  local run=(env PATH="$bin:$PATH" GITHUB_REPOSITORY=owner/paneflow CANNED_GH_OUTPUT="$answer" CANNED_GH_LOG="$log")

  printf 'false true https://github.com/owner/paneflow/releases/tag/v1.2.3\n' > "$answer"
  expect "a re-run after publication fails with a message instead of replacing the assets" 1 \
    "Release v1\.2\.3 is already published \(https://github\.com/owner/paneflow/releases/tag/v1\.2\.3, immutable: true\)\. A re-run never replaces published assets: cut a patch version" \
    "${run[@]}" "$guard" v1.2.3
  printf 'true false https://github.com/owner/paneflow/releases/tag/untagged-1\n' > "$answer"
  expect "a draft left by an earlier attempt may be replaced" 0 "exists as a draft" "${run[@]}" "$guard" v1.2.3
  printf 'gh: Not Found (HTTP 404)\n' > "$answer"
  expect "a tag with no release yet passes" 0 "no published release for v1\.2\.3 yet" "${run[@]}" CANNED_GH_EXIT=1 "$guard" v1.2.3
  printf 'gh: HTTP 502: Bad Gateway\n' > "$answer"
  expect "an unreadable release fails closed" 1 "Could not read the release of v1\.2\.3: gh: HTTP 502" "${run[@]}" CANNED_GH_EXIT=1 "$guard" v1.2.3

  mkdir -p "$dir"
  printf 'msi bytes' > "$dir/paneflow-1.2.3-x86_64-pc-windows-msvc.msi"
  printf 'sig bytes' > "$dir/paneflow-1.2.3-x86_64-pc-windows-msvc.msi.minisig"
  local msi_sha sig_sha
  msi_sha="$(sha256sum "$dir/paneflow-1.2.3-x86_64-pc-windows-msvc.msi" | awk '{print $1}')"
  sig_sha="$(sha256sum "$dir/paneflow-1.2.3-x86_64-pc-windows-msvc.msi.minisig" | awk '{print $1}')"

  printf 'paneflow-1.2.3-x86_64-pc-windows-msvc.msi\tsha256:%s\npaneflow-1.2.3-x86_64-pc-windows-msvc.msi.minisig\tsha256:%s\n' "$msi_sha" "$sig_sha" > "$answer"
  : > "$log"
  expect "uploaded digests equal to the built files pass" 0 "every one of the 2 uploaded assets matches" "${run[@]}" "$digests" 4242 "$dir"
  cases=$((cases + 1))
  if ! grep -q 'repos/owner/paneflow/releases/4242/assets' "$log"; then
    echo "FAIL the digest check did not read the assets of the draft release"
    failures=$((failures + 1))
  fi

  printf 'paneflow-1.2.3-x86_64-pc-windows-msvc.msi\tsha256:%064d\npaneflow-1.2.3-x86_64-pc-windows-msvc.msi.minisig\tsha256:%s\n' 0 "$sig_sha" > "$answer"
  expect "a digest gap fails and leaves the draft for inspection" 1 \
    "Digest check failed for paneflow-1\.2\.3-x86_64-pc-windows-msvc\.msi: uploaded sha256:0{64}, built sha256:$msi_sha" \
    "${run[@]}" "$digests" 4242 "$dir"
  expect "the digest failure names the draft left in place" 1 "The draft release 4242 stays in place for inspection" "${run[@]}" "$digests" 4242 "$dir"

  printf 'paneflow-1.2.3-x86_64-pc-windows-msvc.msi\tsha256:%s\n' "$msi_sha" > "$answer"
  expect "a built asset missing from the release fails" 1 "Digest check failed for paneflow-1\.2\.3-x86_64-pc-windows-msvc\.msi\.minisig: the asset is missing from release 4242" \
    "${run[@]}" "$digests" 4242 "$dir"

  printf 'paneflow-1.2.3-x86_64-pc-windows-msvc.msi\tsha256:%s\npaneflow-1.2.3-x86_64-pc-windows-msvc.msi.minisig\tsha256:%s\nstale.msi\tsha256:%064d\n' "$msi_sha" "$sig_sha" 1 > "$answer"
  expect "an extra asset on the release fails" 1 "Digest check failed for stale\.msi: release 4242 carries an asset this run did not build" \
    "${run[@]}" "$digests" 4242 "$dir"

  printf 'paneflow-1.2.3-x86_64-pc-windows-msvc.msi\t\npaneflow-1.2.3-x86_64-pc-windows-msvc.msi.minisig\tsha256:%s\n' "$sig_sha" > "$answer"
  expect "an asset GitHub reports no digest for fails" 1 "GitHub reports no digest for the uploaded asset" "${run[@]}" "$digests" 4242 "$dir"
}

powershell_retry_cases() {
  if ! command -v pwsh >/dev/null; then
    if [ -n "${CI:-}" ]; then
      echo "FAIL pwsh is required in CI to test scripts/ci-retry-network.ps1"
      failures=$((failures + 1))
      cases=$((cases + 1))
    else
      echo "skip the PowerShell retry cases: pwsh is not installed"
    fi
    return
  fi
  local probe="$WORK/retry-probe.ps1"
  cat > "$probe" <<'EOF'
param([string]$Retry, [int]$Failures, [string]$Message, [string]$Counter)
Set-Content -LiteralPath $Counter -Value "0"
$env:PROBE_COUNTER = $Counter
$env:PROBE_FAILURES = "$Failures"
$env:PROBE_MESSAGE = $Message
& $Retry -BackoffSeconds 0 -Command {
    $runs = [int](Get-Content -LiteralPath $env:PROBE_COUNTER) + 1
    Set-Content -LiteralPath $env:PROBE_COUNTER -Value "$runs"
    if ($runs -le [int]$env:PROBE_FAILURES) {
        throw "build failed: $($env:PROBE_MESSAGE)"
    }
    Write-Output "command output"
}
exit $LASTEXITCODE
EOF
  local retry="$ROOT/scripts/ci-retry-network.ps1"
  local counter="$WORK/ps-retry-count"

  expect "PowerShell: a transient Zig signature is retried" 0 "succeeded on attempt 2 after a transient network failure" \
    pwsh -NoProfile -File "$probe" -Retry "$retry" -Failures 1 -Message "error: ReadFailed" -Counter "$counter"
  expect "PowerShell: a failure with no transient signature is not retried" 1 "no transient network signature; not retrying" \
    pwsh -NoProfile -File "$probe" -Retry "$retry" -Failures 1 -Message "cannot extract the Zig source tar" -Counter "$counter"
  cases=$((cases + 1))
  if [ "$(tr -d '[:space:]' < "$counter")" != "1" ]; then
    echo "FAIL PowerShell: a failure with no transient signature ran the command $(cat "$counter") time(s), expected 1"
    failures=$((failures + 1))
  fi
  expect "PowerShell: a transient failure that never clears fails after the last attempt" 1 "still failing on a transient network error after 3 attempts" \
    pwsh -NoProfile -File "$probe" -Retry "$retry" -Failures 9 -Message "ProtocolError" -Counter "$counter"
  cases=$((cases + 1))
  if [ "$(tr -d '[:space:]' < "$counter")" != "3" ]; then
    echo "FAIL PowerShell: a transient failure that never clears ran the command $(cat "$counter") time(s), expected 3"
    failures=$((failures + 1))
  fi
}

browser_runtime_host() {
  local path="$1" sha1="$2"
  printf '#!/usr/bin/env bash\necho %s\n' "'{\"cef_archive_sha1\":\"$sha1\",\"cef_version\":\"1.0.0+gfixture+chromium-1.0.0.0\",\"protocol_versions\":[10]}'" > "$path"
  chmod +x "$path"
  printf '%s' "$path"
}

browser_runtime_cases() {
  local dir="$WORK/browser-runtime"
  local build="$ROOT/scripts/build-browser-runtime.sh"
  local sha1="0adb813face4ca098f17210fe471b172c2bc1950"
  local sdk="$dir/sdk"
  local stem="paneflow-browser-runtime-1.0.0-x86_64-unknown-linux-gnu"
  mkdir -p "$sdk/locales" "$dir/out"
  printf '{"sha1":"%s"}\n' "$sha1" > "$sdk/archive.json"
  for file in libcef.so libvk_swiftshader.so libvulkan.so.1 chrome-sandbox vk_swiftshader_icd.json v8_context_snapshot.bin icudtl.dat resources.pak chrome_100_percent.pak chrome_200_percent.pak CREDITS.html LICENSE.txt locales/en-US.pak; do
    printf '%s' "$file" > "$sdk/$file"
  done
  {
    echo 'cef_version = "1.0.0+gfixture+chromium-1.0.0.0"'
    echo 'chromium_version = "1.0.0.0"'
    echo
    echo '[targets."x86_64-unknown-linux-gnu"]'
    echo 'archive_name = "cef_binary_fixture_linux64_minimal.tar.bz2"'
    echo "archive_sha1 = \"$sha1\""
    echo "archive_sha256 = \"$(printf 'a%.0s' {1..64})\""
  } > "$dir/manifest.toml"
  local good stale
  good="$(browser_runtime_host "$dir/good-host" "$sha1")"
  stale="$(browser_runtime_host "$dir/stale-host" "$(printf '0%.0s' {1..40})")"

  expect "a runtime tag names its version" 0 "^RUNTIME_VERSION=1\.2\.3-rc\.1$" \
    "$ROOT/scripts/browser-runtime-version.sh" browser-runtime-v1.2.3-rc.1
  expect "an application tag is not a runtime tag" 1 "is not browser-runtime-v" \
    "$ROOT/scripts/browser-runtime-version.sh" v1.2.3

  if have_tool zstd "scripts/build-browser-runtime.sh"; then
    expect "a host built against another CEF archive is refused before anything is written" 1 \
      "does not match the pinned CEF hash $sha1" \
      "$build" --version 1.0.0 --target x86_64-unknown-linux-gnu --host "$stale" --out "$dir/out" --sdk "$sdk" --manifest "$dir/manifest.toml"
    cases=$((cases + 1))
    if [ -n "$(find "$dir/out" -mindepth 1 -print -quit)" ]; then
      echo "FAIL a refused runtime build left files: $(find "$dir/out" -mindepth 1)"
      failures=$((failures + 1))
    else
      echo "ok   a refused runtime build writes no archive"
    fi
    expect "a runtime archive is built with its checksum" 0 \
      "$stem\.tar\.zst: [0-9]+ bytes, sha256 [0-9a-f]{64}, protocol \[10\]" \
      "$build" --version 1.0.0 --target x86_64-unknown-linux-gnu --host "$good" --out "$dir/out" --sdk "$sdk" --manifest "$dir/manifest.toml"
    expect "the archive's runtime.json names its version, its CEF and its protocol" 0 "" \
      bash -c "zstd -dc '$dir/out/$stem.tar.zst' | tar -xOf - '$stem/runtime.json' \
        | jq -e '.runtime_version == \"1.0.0\" and .cef_version == \"1.0.0+gfixture+chromium-1.0.0.0\" and .protocol_versions == [10] and .host_binary == \"paneflow-browser-host\"' >/dev/null"
    expect "the archive carries the host and CEF's license" 0 "" \
      bash -c "zstd -dc '$dir/out/$stem.tar.zst' | tar -tf - > '$dir/listing' && grep -qx '$stem/paneflow-browser-host' '$dir/listing' && grep -qx '$stem/licenses/CEF-LICENSE.txt' '$dir/listing'"
    expect "the archive's checksum file verifies" 0 "OK" \
      bash -c "cd '$dir/out' && if command -v sha256sum >/dev/null; then sha256sum -c '$stem.tar.zst.sha256'; else shasum -a 256 -c '$stem.tar.zst.sha256'; fi"
    expect "a macOS runtime takes the host bundle, not a bare host" 1 \
      "aarch64-apple-darwin takes --bundle" \
      "$build" --version 1.0.0 --target aarch64-apple-darwin --host "$good" --out "$dir/mac-out" --sdk "$sdk" --manifest "$dir/manifest.toml"
    expect "a Linux runtime takes a bare host, not a bundle" 1 \
      "x86_64-unknown-linux-gnu takes --host" \
      "$build" --version 1.0.0 --target x86_64-unknown-linux-gnu --bundle "$dir" --out "$dir/mac-out" --sdk "$sdk" --manifest "$dir/manifest.toml"
    expect "the index fragments merge into one index" 0 "paneflow-browser-runtime-1\.0\.0\.json: x86_64-unknown-linux-gnu" \
      "$ROOT/scripts/assemble-browser-runtime-index.sh" 1.0.0 "$dir/out"
    expect "the merged index lists the archive with its size and hash" 0 "" \
      jq -e --arg sha "$(awk '{print $1}' "$dir/out/$stem.tar.zst.sha256")" \
        '.schema == 1 and .assets["x86_64-unknown-linux-gnu"].sha256 == $sha and .assets["x86_64-unknown-linux-gnu"].bytes > 0' \
        "$dir/out/paneflow-browser-runtime-1.0.0.json"
  fi

  local audit="$dir/audit.toml"
  printf 'cef_version = "1.0.0+gfixture+chromium-1.0.0.0"\nverdict = "blocked"\nlinux_incompatible = ["UnRAR"]\n' > "$audit"
  expect "a blocked CEF license audit refuses the runtime release" 1 "license audit verdict is blocked: \[\"UnRAR\"\]" \
    "$ROOT/scripts/require-cef-license-audit.sh" "$audit" "$dir/manifest.toml"
  printf 'cef_version = "0.9.0+gold+chromium-0.9.0.0"\nverdict = "compatible"\n' > "$audit"
  expect "an audit of another CEF version refuses the runtime release" 1 "covers CEF 0\.9\.0" \
    "$ROOT/scripts/require-cef-license-audit.sh" "$audit" "$dir/manifest.toml"
  printf 'cef_version = "1.0.0+gfixture+chromium-1.0.0.0"\nverdict = "compatible"\n' > "$audit"
  expect "a compatible audit of the pinned CEF allows the runtime release" 0 "verdict compatible" \
    "$ROOT/scripts/require-cef-license-audit.sh" "$audit" "$dir/manifest.toml"
  expect "the tracked CEF license audit covers the pinned CEF version" 0 "" \
    bash -c "[ \"\$(sed -n 's/^cef_version = //p' '$ROOT/native/cef/manifest.toml')\" = \"\$(sed -n 's/^cef_version = //p' '$ROOT/native/cef/license-audit.toml')\" ]"
}

browser_runtime_package_cases() {
  local dir="$WORK/browser-runtime-packages"
  local archive="$WORK/browser-runtime/out/paneflow-browser-runtime-1.0.0-x86_64-unknown-linux-gnu.tar.zst"
  local package="$ROOT/scripts/package-browser-runtime.sh"
  local runtime="/usr/lib/paneflow/browser-runtime/1.0.0"
  mkdir -p "$dir"

  expect "the application's .deb and .rpm install no AppArmor profile" 0 "" \
    bash -c "! grep -qi apparmor '$ROOT/src-app/Cargo.toml' && ! grep -q 'apparmor_parser -r' '$ROOT/packaging/debian/postinst' && ! grep -rqi apparmor '$ROOT/packaging/rpm'"
  expect "an upgrade of the application's .deb unloads and removes the profile older versions installed" 0 "" \
    bash -c "grep -q 'apparmor_parser -R \"\$LEGACY_APPARMOR_PROFILE\"' '$ROOT/packaging/debian/postinst' && grep -q 'rm -f \"\$LEGACY_APPARMOR_PROFILE\"' '$ROOT/packaging/debian/postinst' && grep -q '^LEGACY_APPARMOR_PROFILE=/etc/apparmor.d/paneflow-browser-host$' '$ROOT/packaging/debian/postinst'"
  [ -f "$archive" ] || { echo "skip the runtime package cases: no fixture runtime archive"; return 0; }
  expect "an archive of another version is refused" 1 "is not runtime version 2\.0\.0" \
    "$package" --archive "$archive" --version 2.0.0 --target x86_64-unknown-linux-gnu --out "$dir/wrong"

  if have_tool dpkg-deb "runtime .deb package"; then
    expect "the runtime .deb and its meta-package are built from the archive" 0 \
      "paneflow-browser-runtime-1\.0\.0_1\.0\.0_amd64\.deb: [0-9]+ bytes" \
      "$package" --archive "$archive" --version 1.0.0 --target x86_64-unknown-linux-gnu --out "$dir/deb" --format deb
    local deb="$dir/deb/paneflow-browser-runtime-1.0.0_1.0.0_amd64.deb"
    expect "the runtime .deb installs root-owned files under its version's system directory" 0 "" \
      bash -c "dpkg-deb -c '$deb' | awk '{print \$2, \$6}' > '$dir/deb.list' && grep -qx 'root/root ./usr/lib/paneflow/browser-runtime/1.0.0/paneflow-browser-host' '$dir/deb.list' && ! awk '{print \$1}' '$dir/deb.list' | grep -qv '^root/root\$'"
    expect "the meta-package depends on exactly this runtime version" 0 "" \
      bash -c "[ \"\$(dpkg-deb -f '$dir/deb/paneflow-browser-runtime_1.0.0_amd64.deb' Depends)\" = 'paneflow-browser-runtime-1.0.0 (= 1.0.0)' ]"
    expect "the runtime .deb carries a profile that grants user namespaces to its host only" 0 "" \
      bash -c "mkdir -p '$dir/deb.x' && dpkg-deb -x '$deb' '$dir/deb.x' && profile='$dir/deb.x/usr/share/paneflow/browser-runtime/1.0.0/apparmor-profile' && grep -q '^profile paneflow-browser-runtime-1.0.0 $runtime/paneflow-browser-host {' \"\$profile\" && grep -q '$runtime/paneflow-browser-host Cx -> sandbox,' \"\$profile\" && [ \"\$(grep -c 'userns,' \"\$profile\")\" = 1 ] && awk '/profile sandbox/{inside=1} inside && /userns,/{found=1} END{exit !found}' \"\$profile\""
    expect "the runtime .deb loads its profile when installed and unloads it when removed" 0 "" \
      bash -c "mkdir -p '$dir/deb.ctl' && dpkg-deb -e '$deb' '$dir/deb.ctl' && grep -q 'apparmor_parser -r -W \"\$PROFILE\"' '$dir/deb.ctl/postinst' && grep -q 'PROFILE=/etc/apparmor.d/paneflow-browser-runtime-1.0.0' '$dir/deb.ctl/prerm' && grep -q 'apparmor_parser -R' '$dir/deb.ctl/prerm'"
    expect "a runtime .deb whose files differ from the archive fails before anything is written" 1 "does not carry the files of .* byte for byte" \
      env PACKAGE_BROWSER_RUNTIME_TAMPER=paneflow-browser-host "$package" --archive "$archive" --version 1.0.0 --target x86_64-unknown-linux-gnu --out "$dir/deb-tampered" --format deb
    expect "the refused .deb build left nothing to publish" 0 "" bash -c "[ ! -e '$dir/deb-tampered' ]"
  fi

  if have_tool rpmbuild "runtime .rpm package"; then
    expect "the runtime .rpm and its meta-package are built from the archive" 0 \
      "paneflow-browser-runtime-1\.0\.0-1\.0\.0-1\.x86_64\.rpm: [0-9]+ bytes" \
      "$package" --archive "$archive" --version 1.0.0 --target x86_64-unknown-linux-gnu --out "$dir/rpm" --format rpm
    local rpm="$dir/rpm/paneflow-browser-runtime-1.0.0-1.0.0-1.x86_64.rpm"
    expect "the runtime .rpm installs root-owned files under its version's system directory" 0 "" \
      bash -c "rpm -qlp '$rpm' | grep -qx '$runtime/paneflow-browser-host' && ! rpm -qp --qf '[%{FILEUSERNAME}\n]' '$rpm' | grep -qv '^root\$'"
    expect "the meta-package requires exactly this runtime version" 0 "" \
      bash -c "rpm -qp --requires '$dir/rpm/paneflow-browser-runtime-1.0.0-1.x86_64.rpm' | grep -qx 'paneflow-browser-runtime-1.0.0 = 1.0.0-1'"
    expect "a runtime .rpm whose files differ from the archive fails before anything is written" 1 "does not carry the files of .* byte for byte" \
      env PACKAGE_BROWSER_RUNTIME_TAMPER=paneflow-browser-host "$package" --archive "$archive" --version 1.0.0 --target x86_64-unknown-linux-gnu --out "$dir/rpm-tampered" --format rpm
    if have_tool gpg "runtime .rpm signature" && have_tool rpmsign "runtime .rpm signature"; then
      local signer="$dir/signer" fingerprint secret
      mkdir -p "$signer/.gnupg" "$dir/rpm-signed"
      chmod 700 "$signer/.gnupg"
      cp "$dir/rpm/"*.rpm "$dir/rpm-signed/"
      HOME="$signer" gpg --batch --quiet --pinentry-mode loopback --passphrase '' --quick-gen-key "Paneflow CI test <ci@invalid>" rsa2048 sign never 2>/dev/null
      fingerprint="$(HOME="$signer" gpg --list-secret-keys --with-colons | awk -F: '/^fpr:/ { print $10; exit }')"
      secret="$(HOME="$signer" gpg --batch --pinentry-mode loopback --passphrase '' --armor --export-secret-keys "$fingerprint")"
      expect "the runtime .rpm packages are signed with the repository key, which dnf's gpgcheck requires" 0 "--checksig -v .*paneflow-browser-runtime-1\.0\.0-1\.x86_64\.rpm" \
        env HOME="$signer" GPG_PRIVATE_KEY="$secret" GPG_KEY_ID="$fingerprint" GPG_PASSPHRASE= RELEASE_MODE=release \
        "$ROOT/scripts/sign-linux-packages.sh" --files "$dir/rpm-signed/"*.rpm
      expect "a signed runtime .rpm carries an OpenPGP signature" 0 "" \
        bash -c "rpm -qp --qf '%{RSAHEADER:pgpsig}\n' '$dir/rpm-signed/paneflow-browser-runtime-1.0.0-1.0.0-1.x86_64.rpm' | grep -q 'Key ID'"
      expect "package signing refuses a file that is not a package" 2 "is neither a \.deb nor a \.rpm" \
        "$ROOT/scripts/sign-linux-packages.sh" --files "$archive"
    fi
  fi
}

cef_build_cases() {
  local dir="$WORK/cef-build"
  local bin="$dir/bin"
  mkdir -p "$bin"

  local src="$dir/src"
  mkdir -p "$src/sub"
  git -C "$src" init -q
  git -C "$src/sub" init -q
  printf 'one\n' > "$src/a.txt"
  printf 'two\n' > "$src/sub/b.txt"
  mkdir -p "$dir/patches"
  printf -- '--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-one\n+ONE\n' > "$dir/patches/top.patch"
  printf -- '--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-two\n+TWO\n' > "$dir/patches/nested.patch"
  printf 'top.patch\t.\nnested.patch\tsub\n' > "$dir/patches/series"
  expect "every tracked CEF patch applies to its own checkout" 0 "applied nested\.patch to sub" \
    "$ROOT/scripts/cef-apply-patches.sh" --series "$dir/patches/series" "$src"
  printf 'one\n' > "$src/sub/b.txt"
  printf 'nested.patch\tsub\ntop.patch\t.\n' > "$dir/patches/series-stale"
  printf -- '--- a/b.txt\n+++ b/b.txt\n@@ -1 +1 @@\n-one\n+ONE\n' > "$dir/patches/nested.patch"
  expect "a CEF patch that no longer applies fails before anything is changed, naming the patch" 1 \
    "top\.patch no longer applies to \." \
    "$ROOT/scripts/cef-apply-patches.sh" --series "$dir/patches/series-stale" "$src"
  if [ "$(cat "$src/sub/b.txt")" = one ]; then
    echo "ok   a refused patch series leaves the checkout as it was"
  else
    echo "FAIL a refused patch series applied the patches before the stale one"
    failures=$((failures + 1))
  fi
  cases=$((cases + 1))
  mkdir -p "$src/notroot"
  printf 'top.patch\tnotroot\n' > "$dir/patches/series-notroot"
  expect "a CEF patch aimed below the root of a checkout is refused" 1 "not the root of a git checkout" \
    "$ROOT/scripts/cef-apply-patches.sh" --series "$dir/patches/series-notroot" "$src"
  expect "the tracked CEF patch series names patches that exist" 0 "" \
    bash -c "while IFS=\$'\\t' read -r patch dir; do [ -f '$ROOT/native/cef/patches/'\"\$patch\" ] && [ -n \"\$dir\" ] || exit 1; done < '$ROOT/native/cef/patches/series'"

  local forbidden="$dir/forbidden.tsv"
  printf 'third_party/unrar\tthird_party_unrar|ComprDataIO\nthird_party/fft2d\t^(rdft2d|cdft2d)$\n' > "$forbidden"
  printf 'base\nthird_party/abseil-cpp\nthird_party/unrar/src\n' > "$dir/graph-unrar.txt"
  printf 'base\nthird_party/abseil-cpp\nthird_party/unrar-like\n' > "$dir/graph-clean.txt"
  expect "a build graph that holds UnRAR fails, naming it" 1 "third_party/unrar is in the build graph" \
    "$ROOT/scripts/check-cef-build-graph.sh" --forbidden "$forbidden" --graph "$dir/graph-unrar.txt"
  expect "a build graph without a forbidden component passes" 0 "graph: no third_party/fft2d" \
    "$ROOT/scripts/check-cef-build-graph.sh" --forbidden "$forbidden" --graph "$dir/graph-clean.txt"
  : > "$dir/graph-empty.txt"
  expect "an empty build graph is refused" 1 "missing or empty" \
    "$ROOT/scripts/check-cef-build-graph.sh" --forbidden "$forbidden" --graph "$dir/graph-empty.txt"
  expect "the tracked forbidden components are UnRAR and fft2d" 0 "" \
    bash -c "cut -f1 '$ROOT/native/cef/forbidden-components.tsv' | sort | tr '\n' ' ' | grep -qx 'third_party/fft2d third_party/unrar '"
  printf '#!/usr/bin/env bash\nfor i in $(seq 1 1200); do echo "0000000000000000 t _ZN4base7symbol${i}Ev"; done\nif [ -n "${FAKE_NM_EXTRA:-}" ]; then echo "0000000000000000 t $FAKE_NM_EXTRA"; fi\n' > "$bin/nm"
  chmod +x "$bin/nm"
  printf '#!/usr/bin/env bash\necho "0000000000000000 T cef_initialize"\n' > "$bin/nm-stripped"
  chmod +x "$bin/nm-stripped"
  mkdir -p "$dir/stripped-bin"
  cp "$bin/nm-stripped" "$dir/stripped-bin/nm"
  : > "$dir/libcef.so"
  expect "a libcef.so holding UnRAR symbols fails" 1 "holds 1 symbols of third_party/unrar" \
    env PATH="$bin:$PATH" FAKE_NM_EXTRA=_ZN17third_party_unrar10FileReader4ReadEv \
    "$ROOT/scripts/check-cef-build-graph.sh" --forbidden "$forbidden" --library "$dir/libcef.so"
  expect "a libcef.so holding the fft2d entry point fails" 1 "symbols of third_party/fft2d" \
    env PATH="$bin:$PATH" FAKE_NM_EXTRA=rdft2d \
    "$ROOT/scripts/check-cef-build-graph.sh" --forbidden "$forbidden" --library "$dir/libcef.so"
  expect "a libcef.so without forbidden symbols passes" 0 "symbols: none of third_party/unrar" \
    env PATH="$bin:$PATH" "$ROOT/scripts/check-cef-build-graph.sh" --forbidden "$forbidden" --library "$dir/libcef.so"
  expect "a stripped libcef.so cannot pass the symbol check" 1 "keeps its symbol table" \
    env PATH="$dir/stripped-bin:$PATH" "$ROOT/scripts/check-cef-build-graph.sh" --forbidden "$forbidden" --library "$dir/libcef.so"

  local manifest="$dir/manifest.toml"
  printf 'schema_version = 1\ncef_version = "1.0.0+gfixture+chromium-1.0.0.0"\n\n[targets."x86_64-unknown-linux-gnu"]\ncef_platform = "linux64"\narchive_bytes = 1\n' > "$manifest"
  local credits="$dir/CREDITS.html"
  {
    printf '<div class="product">\n<span class="title">UnRAR source for decompressing .RAR and other files.</span>\n<div class="license">\n<pre>UnRAR freeware license</pre>\n</div></div>\n'
    printf '<div class="product">\n<span class="title">Fixture MIT</span>\n<div class="license">\n<pre>Permission is hereby granted, free of charge, to any person</pre>\n</div></div>\n'
    printf '<div class="product">\n<span class="title">XNU</span>\n<div class="license">\n<pre>APPLE PUBLIC SOURCE LICENSE\nVersion 2.0 - August 6, 2003\nRedistribution and use in source and binary forms</pre>\n</div></div>\n'
  } > "$credits"
  printf '{"UnRAR source for decompressing .RAR and other files.": ["third_party/unrar"], "Fixture MIT": ["third_party/fixture"], "XNU": ["third_party/xnu"]}\n' > "$dir/credits-dirs.json"
  printf '{"Fixture MIT": ["third_party/fixture"], "XNU": ["third_party/xnu"]}\n' > "$dir/credits-dirs-partial.json"
  printf 'base\nthird_party/fixture\n' > "$dir/graph-no-unrar.txt"
  local audit_args=(--manifest "$manifest" --notices "$dir/notices.md" --audit "$dir/audit.toml")
  expect "an incompatible component in the build graph blocks the verdict and is named" 1 \
    "verdict blocked by components in the build graph: UnRAR source" \
    python3 "$ROOT/scripts/cef-license-audit.py" "$credits" --graph "$dir/graph-unrar.txt" \
      --credits-dirs "$dir/credits-dirs.json" "${audit_args[@]}" --verdict-only
  expect "the same component outside the build graph leaves the verdict compatible" 0 "verdict compatible" \
    python3 "$ROOT/scripts/cef-license-audit.py" "$credits" --graph "$dir/graph-no-unrar.txt" \
      --credits-dirs "$dir/credits-dirs.json" "${audit_args[@]}" --verdict-only
  expect "a flagged component whose directory is unknown counts as built" 1 "blocked by components in the build graph: UnRAR" \
    python3 "$ROOT/scripts/cef-license-audit.py" "$credits" --graph "$dir/graph-no-unrar.txt" \
      --credits-dirs "$dir/credits-dirs-partial.json" "${audit_args[@]}" --verdict-only
  expect "the notices of a compatible build still list the component outside the graph" 0 "" \
    bash -c "python3 '$ROOT/scripts/cef-license-audit.py' '$credits' --graph '$dir/graph-no-unrar.txt' --credits-dirs '$dir/credits-dirs.json' --manifest '$manifest' --notices '$dir/notices.md' --audit '$dir/audit.toml' >/dev/null && grep -q '^verdict = \"compatible\"' '$dir/audit.toml' && grep -q '^| UnRAR source for decompressing .RAR and other files. | .* | incompatible | no (\`third_party/unrar\`) |' '$dir/notices.md' && grep -q '^| Fixture MIT | MIT | compatible |' '$dir/notices.md' && grep -q '^| XNU | APSL-2.0 | incompatible | no (\`third_party/xnu\`) |' '$dir/notices.md'"
  expect "a written audit of a graph holding UnRAR says blocked and names it" 0 "" \
    bash -c "python3 '$ROOT/scripts/cef-license-audit.py' '$credits' --graph '$dir/graph-unrar.txt' --credits-dirs '$dir/credits-dirs.json' --manifest '$manifest' --notices '$dir/notices.md' --audit '$dir/audit.toml' >/dev/null && grep -q '^verdict = \"blocked\"' '$dir/audit.toml' && grep -q 'linux_incompatible = \[\"UnRAR source' '$dir/audit.toml'"

  cp "$manifest" "$dir/repin.toml"
  expect "a CEF manifest key is re-pinned in place" 0 "" \
    bash -c "python3 '$ROOT/scripts/repin-cef-manifest.py' --manifest '$dir/repin.toml' --set cef_version=2.0.0+gabcdef0+chromium-2.0.0.0 --set-target 'x86_64-unknown-linux-gnu:archive_bytes=42' --set-target 'x86_64-unknown-linux-gnu:built_by=paneflow' && grep -qx 'cef_version = \"2.0.0+gabcdef0+chromium-2.0.0.0\"' '$dir/repin.toml' && grep -qx 'archive_bytes = 42' '$dir/repin.toml' && [ \"\$(tail -1 '$dir/repin.toml')\" = 'built_by = \"paneflow\"' ]"
  expect "a re-pin into a missing target section is refused" 1 "no \[targets.\"aarch64-apple-darwin\"\] section" \
    python3 "$ROOT/scripts/repin-cef-manifest.py" --manifest "$dir/repin.toml" --set-target "aarch64-apple-darwin:built_by=upstream"
  expect "a whole-number manifest key refuses text" 1 "takes a whole number" \
    python3 "$ROOT/scripts/repin-cef-manifest.py" --manifest "$dir/repin.toml" --set-target "x86_64-unknown-linux-gnu:archive_bytes=many"

  local attest="$dir/attest"
  mkdir -p "$attest/source"
  printf 'engine' > "$attest/source/cef.tar.bz2"
  local engine_sha
  engine_sha="$(sha256sum "$attest/source/cef.tar.bz2" | awk '{print $1}')"
  printf 'cef_version = "1.0.0+gfixture+chromium-1.0.0.0"\n\n[targets."x86_64-unknown-linux-gnu"]\nbuilt_by = "upstream"\narchive_url = "file://%s"\narchive_name = "cef_binary_fixture_linux64_minimal.tar.bz2"\narchive_sha256 = "%s"\n' \
    "$attest/source/cef.tar.bz2" "$engine_sha" > "$attest/upstream.toml"
  sed 's/^built_by = "upstream"$/built_by = "paneflow"/' "$attest/upstream.toml" > "$attest/paneflow.toml"
  printf '#!/usr/bin/env bash\nprintf "%%s\\n" "$@" > "$FAKE_GH_LOG"\nexit "${FAKE_GH_STATUS:-0}"\n' > "$bin/gh"
  chmod +x "$bin/gh"
  : > "$attest/output"
  expect "an upstream engine is reported when the pull request lane checks it" 0 "has no Paneflow attestation" \
    env GITHUB_OUTPUT="$attest/output" "$ROOT/scripts/verify-cef-attestation.sh" --manifest "$attest/upstream.toml" \
      --target x86_64-unknown-linux-gnu --repo owner/paneflow
  expect "the lane records an upstream engine" 0 "" grep -qx 'engine=upstream' "$attest/output"
  expect "the runtime release refuses an engine Paneflow did not build" 1 "not by Paneflow's CEF workflow" \
    "$ROOT/scripts/verify-cef-attestation.sh" --manifest "$attest/upstream.toml" --require-paneflow \
      --target x86_64-unknown-linux-gnu --repo owner/paneflow
  : > "$attest/output"
  expect "a Paneflow engine is verified against the CEF workflow on main" 0 "attested by owner/paneflow/\.github/workflows/cef-bump\.yml" \
    env GH="$bin/gh" FAKE_GH_LOG="$attest/gh.log" GITHUB_OUTPUT="$attest/output" \
      "$ROOT/scripts/verify-cef-attestation.sh" --manifest "$attest/paneflow.toml" --require-paneflow \
      --target x86_64-unknown-linux-gnu --repo owner/paneflow
  expect "the attestation check pins the signer workflow, the ref and a GitHub-hosted signer" 0 "" \
    bash -c "grep -qx -- '--signer-workflow' '$attest/gh.log' && grep -qx 'owner/paneflow/.github/workflows/cef-bump.yml' '$attest/gh.log' && grep -qx 'refs/heads/main' '$attest/gh.log' && grep -qx -- '--deny-self-hosted-runners' '$attest/gh.log' && grep -qx 'engine=paneflow' '$attest/output'"
  expect "an engine whose attestation does not verify fails before the host is built" 1 "has no build-provenance attestation" \
    env GH="$bin/gh" FAKE_GH_LOG="$attest/gh.log" FAKE_GH_STATUS=1 \
      "$ROOT/scripts/verify-cef-attestation.sh" --manifest "$attest/paneflow.toml" --require-paneflow \
      --target x86_64-unknown-linux-gnu --repo owner/paneflow

  printf 'QUJDRA==' > "$dir/jit"
  expect "a build instance runs exactly one just-in-time job with the pinned runner" 0 "run\.sh --jitconfig" \
    "$ROOT/scripts/cef-runner.sh" cloud-init --jitconfig-file "$dir/jit"
  expect "the build instance checks the runner against its pinned hash" 0 "sha256sum --check --strict" \
    "$ROOT/scripts/cef-runner.sh" cloud-init --jitconfig-file "$dir/jit"
  printf 'not a config\n' > "$dir/jit-bad"
  expect "a malformed just-in-time configuration is refused" 1 "does not hold an encoded just-in-time runner configuration" \
    "$ROOT/scripts/cef-runner.sh" cloud-init --jitconfig-file "$dir/jit-bad"
  printf 'cef_version = "1.0.0+g1234567+chromium-1.0.1.0"\ncef_commit = "%s"\ncef_branch = "1"\n\n[targets."x86_64-unknown-linux-gnu"]\ncef_platform = "linux64"\n' \
    "$(printf 'f%.0s' {1..40})" > "$dir/build-manifest.toml"
  expect "a CEF build refuses a version that does not name the pinned commit" 1 "does not name cef_commit" \
    "$ROOT/scripts/build-cef.sh" --manifest "$dir/build-manifest.toml" --target x86_64-unknown-linux-gnu \
      --work "$dir/work" --out "$dir/dist" --to fetch
  printf 'cef_version = "1.0.0+gfffffff+chromium-1.0.1.0"\ncef_commit = "%s"\ncef_branch = "1"\n\n[targets."x86_64-unknown-linux-gnu"]\ncef_platform = "linux64"\n' \
    "$(printf 'f%.0s' {1..40})" > "$dir/build-manifest-ok.toml"
  mkdir -p "$dir/depot/.git"
  printf '#!/usr/bin/env bash\n' > "$dir/depot/ensure_bootstrap"
  chmod +x "$dir/depot/ensure_bootstrap"
  mkdir -p "$dir/work-boot"
  cp -r "$dir/depot" "$dir/work-boot/depot_tools"
  expect "a CEF fetch stops when depot_tools did not bootstrap its Python" 1 "did not bootstrap its Python" \
    "$ROOT/scripts/build-cef.sh" --manifest "$dir/build-manifest-ok.toml" --target x86_64-unknown-linux-gnu \
      --work "$dir/work-boot" --out "$dir/dist" --to fetch
  expect "a CEF build refuses steps out of order" 1 "comes after" \
    "$ROOT/scripts/build-cef.sh" --manifest "$dir/build-manifest.toml" --target x86_64-unknown-linux-gnu \
      --work "$dir/work" --out "$dir/dist" --from compile --to fetch
  expect "the tracked GN arguments of both Linux targets turn UnRAR off" 0 "" \
    bash -c "grep -qx 'safe_browsing_use_unrar=false' '$ROOT/native/cef/gn-defines/x86_64-unknown-linux-gnu.txt' && grep -qx 'safe_browsing_use_unrar=false' '$ROOT/native/cef/gn-defines/aarch64-unknown-linux-gnu.txt'"
  expect "the tracked CEF manifest pins a full CEF commit that its version names" 0 "" \
    bash -c "c=\$(sed -n 's/^cef_commit = \"\\([0-9a-f]\\{40\\}\\)\"\$/\\1/p' '$ROOT/native/cef/manifest.toml'); [ -n \"\$c\" ] && grep -q \"^cef_version = \\\".*+g\${c:0:7}+\" '$ROOT/native/cef/manifest.toml'"
}

cef_runner_cases() {
  have_tool python3 "scripts/cef-runner.sh against the Scaleway CLI" || return 0
  local dir="$WORK/cef-runner"
  local fake="$ROOT/scripts/cef-runner-test/fake_scaleway_api.py"
  mkdir -p "$dir/home"
  if ! "$ROOT/scripts/install-scw.sh" "$dir/bin" > "$dir/install.log" 2>&1; then
    if [ -n "${CI:-}" ]; then
      echo "FAIL the pinned Scaleway CLI could not be installed to test scripts/cef-runner.sh"
      sed 's/^/    /' "$dir/install.log"
      failures=$((failures + 1))
      cases=$((cases + 1))
    else
      echo "skip the scripts/cef-runner.sh cases: the pinned Scaleway CLI could not be downloaded"
    fi
    return 0
  fi
  local state="$dir/state.json"
  echo '{}' > "$state"
  python3 -I "$fake" serve "$state" "$dir/port" &
  local fake_pid=$!
  local waited=0
  while [ ! -s "$dir/port" ] && [ "$waited" -lt 50 ]; do
    sleep 0.1
    waited=$((waited + 1))
  done
  local scw_env=(
    env SCW="$dir/bin/scw" HOME="$dir/home" SCW_API_URL="http://127.0.0.1:$(cat "$dir/port")"
    SCW_ACCESS_KEY=SCWXXXXXXXXXXXXXXXXX SCW_SECRET_KEY=11111111-1111-1111-1111-111111111111
    SCW_DEFAULT_PROJECT_ID=22222222-2222-2222-2222-222222222222
    SCW_DEFAULT_ORGANIZATION_ID=44444444-4444-4444-4444-444444444444
    CEF_RUNNER_RETRY_SECONDS=0 CEF_RUNNER_RETRIES=3 CEF_RUNNER_OFFERS="COMPUTE3-X32C-64G@fr-par-2 POP2-HC-32C-64G@nl-ams-1"
  )
  local runner="$ROOT/scripts/cef-runner.sh"

  python3 -I "$fake" seed "$state" server:a,run-1-1,running,1 server:b,run-1-1,running,1 server:c,run-2-1,running,1
  expect "a run's teardown deletes its instances through the real Scaleway CLI" 0 "no instance, volume or IP of run-1-1 is left" \
    "${scw_env[@]}" "$runner" delete --run-tag run-1-1
  expect "the teardown takes each instance's volume and IP and spares another run" 0 "" \
    bash -c "[ \"\$(python3 -I '$fake' left '$state' run-1-1)\" = none ] && [ \"\$(python3 -I '$fake' left '$state' run-2-1)\" = 'c vol-c ip-c' ]"

  python3 -I "$fake" seed "$state" server:a,run-1-1,running,1
  "${scw_env[@]}" "$runner" delete --run-tag run-1-1 > "$dir/gone.log" 2>&1 || true
  expect "a volume the instance's deletion already took counts as gone at once" 1 "" \
    grep -E "survived|attempt 2 of" "$dir/gone.log"

  python3 -I "$fake" seed "$state" server:a,run-1-1,running,1 server:b,run-1-1,running,1
  expect "a teardown spares the instances that do not carry its tag" 0 "no instance, volume or IP of run-1-1-a is left" \
    "${scw_env[@]}" "$runner" delete --run-tag run-1-1-a
  expect "the instance without that tag is still there" 0 "" \
    bash -c "[ \"\$(python3 -I '$fake' left '$state' run-1-1)\" = 'b vol-b ip-b' ]"

  python3 -I "$fake" seed "$state" server:a,run-1-1,starting,0 fault:stays_starting=3
  expect "an instance still starting is deleted once it is running" 0 "no instance, volume or IP of run-1-1 is left" \
    "${scw_env[@]}" "$runner" delete --run-tag run-1-1

  python3 -I "$fake" seed "$state" server:a,run-1-1,running,1 server:b,run-1-1,running,1 fault:server_delete_error=1
  expect "a failed deletion is retried and does not stop the others" 0 "no instance, volume or IP of run-1-1 is left" \
    "${scw_env[@]}" "$runner" delete --run-tag run-1-1

  python3 -I "$fake" seed "$state" orphan:vol-z,1,paneflow-cef-runner,run-1-1 fault:volume_delete_error=1
  expect "a run's volume left without its instance is deleted" 0 "no instance, volume or IP of run-1-1 is left" \
    "${scw_env[@]}" "$runner" delete --run-tag run-1-1

  python3 -I "$fake" seed "$state" server:a,run-1-1,running,1 fault:server_delete_error=10
  expect "a teardown that leaves an instance behind fails and names it" 1 "instances of run-1-1 in fr-par-2 are still there: a" \
    "${scw_env[@]}" "$runner" delete --run-tag run-1-1

  python3 -I "$fake" seed "$state" server:old,run-0-1,running,10 server:new,run-1-1,running,1 \
    orphan:vol-y,10,paneflow-cef-runner,run-0-1 orphan:vol-fresh,1,paneflow-cef-runner,run-1-1
  expect "the sweep deletes what a previous run left behind" 0 "older than 7 hours is left" \
    "${scw_env[@]}" "$runner" sweep --older-than-hours 7
  expect "the sweep spares a build in progress and its fresh volume" 0 "" \
    bash -c "[ \"\$(python3 -I '$fake' left '$state' run-0-1)\" = none ] && [ \"\$(python3 -I '$fake' left '$state' run-1-1)\" = 'new vol-fresh vol-new ip-new' ]"

  printf 'QUJD\n' > "$dir/jit"
  python3 -I "$fake" seed "$state"
  expect "a build instance is created with a reserved IPv4 and started" 0 "" \
    "${scw_env[@]}" "$runner" create --name n1 --run-tag run-9-1 --jitconfig-file "$dir/jit"
  expect "the build instance runs, carries its IPv4, and its volume and IP carry the run tag" 0 "" \
    python3 -I -c "
import json, sys
s = json.load(open('$state'))
(server,) = s['servers'].values()
ips = [i for i in s['ips'].values() if 'run-9-1' in i.get('tags', [])]
vols = [v for v in s['volumes'].values() if 'run-9-1' in v['tags']]
ok = server['state'] == 'running' and len(ips) == 1 and ips[0]['server'] == {'id': server['id']} and len(vols) == 1
ok = ok and not s['created'][0].get('dynamic_ip_required')
sys.exit(0 if ok else 1)"
  expect "the teardown deletes the instance, its volume and its IPv4" 0 "no instance, volume or IP of run-9-1 is left" \
    "${scw_env[@]}" "$runner" delete --run-tag run-9-1
  expect "nothing of that run is left" 0 "" bash -c "[ \"\$(python3 -I '$fake' left '$state' run-9-1)\" = none ]"

  python3 -I "$fake" seed "$state" fault:out_of_stock=1
  expect "an offer out of stock is left for the next offer" 0 "runs on a POP2-HC-32C-64G in nl-ams-1" \
    "${scw_env[@]}" "$runner" create --name n1 --run-tag run-9-1 --jitconfig-file "$dir/jit"
  expect "the instance of the zone out of stock and its IPv4 are deleted, and the second one runs" 0 "" \
    python3 -I -c "
import json, sys
s = json.load(open('$state'))
servers = list(s['servers'].values())
offers = [(c['commercial_type'], c['zone']) for c in s['created']]
ok = offers == [('COMPUTE3-X32C-64G', 'fr-par-2'), ('POP2-HC-32C-64G', 'nl-ams-1')]
ok = ok and len(servers) == 1 and servers[0]['state'] == 'running'
ok = ok and len(s['ips']) == 1 and len(s['volumes']) == 1
sys.exit(0 if ok else 1)"

  python3 -I "$fake" seed "$state" fault:out_of_stock=2
  expect "no offer in stock fails the creation and leaves nothing" 1 "no offer of COMPUTE3-X32C-64G@fr-par-2 POP2-HC-32C-64G@nl-ams-1 is in stock" \
    "${scw_env[@]}" "$runner" create --name n1 --run-tag run-9-1 --jitconfig-file "$dir/jit"
  expect "nothing is left after every zone was out of stock" 0 "" bash -c "[ \"\$(python3 -I '$fake' left '$state' run-9-1)\" = none ]"

  python3 -I "$fake" seed "$state" fault:quota_exceeded=1
  expect "an offer beyond the organization's quota is left for the next offer" 0 "runs on a POP2-HC-32C-64G in nl-ams-1" \
    "${scw_env[@]}" "$runner" create --name n1 --run-tag run-9-1 --jitconfig-file "$dir/jit"
  expect "the IPv4 reserved for the refused offer is deleted, and the second offer runs" 0 "" \
    python3 -I -c "
import json, sys
s = json.load(open('$state'))
servers = list(s['servers'].values())
ok = [c['commercial_type'] for c in s['created']] == ['POP2-HC-32C-64G'] and len(servers) == 1
ok = ok and servers[0]['state'] == 'running' and len(s['ips']) == 1
sys.exit(0 if ok else 1)"
  expect "the teardown deletes the instance of the second offer" 0 "no instance, volume or IP of run-9-1 is left" \
    "${scw_env[@]}" "$runner" delete --run-tag run-9-1

  python3 -I "$fake" seed "$state" fault:quota_exceeded=2
  expect "no offer within the quota fails the creation" 1 "is in stock and within the quota" \
    "${scw_env[@]}" "$runner" create --name n1 --run-tag run-9-1 --jitconfig-file "$dir/jit"
  expect "nothing is left after every offer was beyond the quota" 0 "" bash -c "[ \"\$(python3 -I '$fake' left '$state' run-9-1)\" = none ]"

  python3 -I "$fake" seed "$state" fault:start_error=1
  expect "an instance that does not start fails its creation" 1 "did not start" \
    "${scw_env[@]}" "$runner" create --name n1 --run-tag run-9-1 --jitconfig-file "$dir/jit"
  expect "the teardown then deletes the stopped instance, its volume and its IPv4" 0 "no instance, volume or IP of run-9-1 is left" \
    "${scw_env[@]}" "$runner" delete --run-tag run-9-1

  python3 -I "$fake" seed "$state" ip:ip-x,paneflow-cef-runner,run-1-1 ip:ip-y,paneflow-cef-runner,run-0-1
  expect "an IPv4 a run reserved without its instance is deleted by its teardown" 0 "no instance, volume or IP of run-1-1 is left" \
    "${scw_env[@]}" "$runner" delete --run-tag run-1-1
  expect "the sweep deletes a detached IPv4 of the pool" 0 "older than 7 hours is left" \
    "${scw_env[@]}" "$runner" sweep --older-than-hours 7
  expect "no pool IPv4 is left" 0 "" bash -c "[ \"\$(python3 -I '$fake' left '$state' paneflow-cef-runner)\" = none ]"

  expect "a listing the Scaleway CLI refuses fails the teardown instead of passing it" 1 "cannot list the paneflow-cef-runner resources in fr-par-2" \
    env SCW="$dir/bin/scw" HOME="$dir/home" SCW_API_URL="http://127.0.0.1:$(cat "$dir/port")" \
      SCW_ACCESS_KEY=SCWXXXXXXXXXXXXXXXXX SCW_SECRET_KEY=11111111-1111-1111-1111-111111111111 \
      SCW_DEFAULT_PROJECT_ID=22222222-2222-2222-2222-222222222222 \
      "$runner" delete --run-tag run-1-1
  kill "$fake_pid"
  wait "$fake_pid" 2>/dev/null || true

  local reaper="$dir/reaper"
  mkdir -p "$reaper/jobs"
  {
    printf '#!/usr/bin/env bash\n'
    printf 'case "$*" in\n'
    printf '  *"/cancel"*) echo cancel >> "$FAKE_REAPER_LOG" ;;\n'
    printf '  *"/jobs"*) n=$(( $(cat "$FAKE_JOBS_DIR/n" 2>/dev/null || echo 0) + 1 )); echo "$n" > "$FAKE_JOBS_DIR/n"\n'
    printf '    f="$FAKE_JOBS_DIR/$n"; [ -f "$f" ] || f="$(ls "$FAKE_JOBS_DIR"/[0-9]* | sort -V | tail -1)"\n'
    printf '    [ "$(cat "$f")" != error ] || exit 1; cat "$f" ;;\n'
    printf 'esac\n'
  } > "$reaper/gh"
  {
    printf '#!/usr/bin/env bash\n'
    printf 'echo "$*" >> "$FAKE_REAPER_LOG"\n'
    printf 'left=$(cat "$FAKE_JOBS_DIR/delete-fails" 2>/dev/null || echo 0)\n'
    printf '[ "$left" -eq 0 ] || { echo $((left - 1)) > "$FAKE_JOBS_DIR/delete-fails"; exit 1; }\n'
  } > "$reaper/runner"
  chmod +x "$reaper/gh" "$reaper/runner"
  local job="Build CEF for both Linux targets"
  local reaper_run=(
    env GH="$reaper/gh" CEF_RUNNER="$reaper/runner" CEF_REAPER_POLL_SECONDS=0 FAKE_JOBS_DIR="$reaper/jobs"
    FAKE_REAPER_LOG="$reaper/log" GITHUB_REPOSITORY=owner/paneflow GITHUB_RUN_ID=7 GITHUB_RUN_ATTEMPT=1
    "$ROOT/scripts/cef-reaper.sh" --run-tag run-7-1 --job "$job"
  )
  jobs_at() {
    if [ "$2" = error ]; then
      echo error > "$reaper/jobs/$1"
    else
      printf 'Resolve the CEF version and stage the manifest\tcompleted\tsuccess\n%s\t%s\t%s\n' "$job" "$2" "$3" > "$reaper/jobs/$1"
    fi
  }
  rm -f "$reaper/jobs/"* "$reaper/log"
  jobs_at 1 queued ""
  jobs_at 2 in_progress ""
  jobs_at 3 error
  jobs_at 4 completed success
  expect "the reaper deletes the build instance as soon as the build ends" 0 "the build instance is deleted" \
    "${reaper_run[@]}" --start-minutes 20 --deadline-minutes 345
  expect "the instance is deleted once, after the build, and nothing is cancelled" 0 "" \
    bash -c "[ \"\$(cat '$reaper/log')\" = 'delete --run-tag run-7-1' ]"
  rm -f "$reaper/jobs/"* "$reaper/log"
  jobs_at 1 completed failure
  echo 1 > "$reaper/jobs/delete-fails"
  expect "a failed build still loses its instance, retried until it is gone, and fails the reaper" 1 "trying again" \
    "${reaper_run[@]}" --start-minutes 20 --deadline-minutes 345
  expect "the deletion was tried again" 0 "" \
    bash -c "[ \"\$(grep -c 'delete --run-tag run-7-1' '$reaper/log')\" = 2 ] && ! grep -qx cancel '$reaper/log'"
  rm -f "$reaper/jobs/"* "$reaper/log"
  jobs_at 1 queued ""
  expect "a build that never reaches its runner loses its instance and the run is cancelled" 1 "never reached its runner" \
    "${reaper_run[@]}" --start-minutes 0 --deadline-minutes 345
  expect "the run is cancelled and the instance deleted" 0 "" \
    bash -c "[ \"\$(cat '$reaper/log')\" = \"\$(printf 'cancel\ndelete --run-tag run-7-1')\" ]"
  rm -f "$reaper/jobs/"* "$reaper/log"
  jobs_at 1 in_progress ""
  expect "a build past the deadline loses its instance and the run is cancelled" 1 "passed its 0 minute deadline" \
    "${reaper_run[@]}" --start-minutes 20 --deadline-minutes 0
  expect "the run is cancelled and the instance deleted at the deadline" 0 "" \
    bash -c "[ \"\$(cat '$reaper/log')\" = \"\$(printf 'cancel\ndelete --run-tag run-7-1')\" ]"
}

crate_licenses_metadata() {
  local dir="$1" extra="$2"
  jq -n --arg dir "$dir" --argjson extra "$extra" '
    def pkg($name; $license; $authors): {id: "\($name) 1.0.0", name: $name, version: "1.0.0", license: $license, authors: $authors, manifest_path: "\($dir)/\($name)/Cargo.toml"};
    def normal($id): {pkg: $id, dep_kinds: [{kind: null}]};
    def dev($id): {pkg: $id, dep_kinds: [{kind: "dev"}]};
    ([pkg("paneflow-app"; "GPL-3.0-or-later"; []), pkg("paneflow-host"; "GPL-3.0-or-later"; []),
      pkg("paneflow-shim"; "GPL-3.0-or-later"; []), pkg("paneflow-ai-hook"; "GPL-3.0-or-later"; []),
      pkg("paneflow-config"; "GPL-3.0-or-later"; [])]) as $members
    | {
        workspace_members: [$members[].id],
        packages: ($members + [pkg("alpha"; "MIT"; []), pkg("alpha-twin"; "MIT"; []),
          pkg("beta"; "MIT OR Apache-2.0"; ["Beta Author <beta@example.com>"]),
          pkg("gamma"; "Apache-2.0"; []), pkg("devonly"; "MIT"; []), pkg("delta"; "GPL-2.0-only"; [])]),
        resolve: {nodes: [
          {id: "paneflow-app 1.0.0", deps: ([normal("paneflow-config 1.0.0"), normal("alpha 1.0.0"), dev("devonly 1.0.0")] + (if $extra then [normal("delta 1.0.0")] else [] end))},
          {id: "paneflow-host 1.0.0", deps: [normal("alpha-twin 1.0.0")]},
          {id: "paneflow-shim 1.0.0", deps: [normal("beta 1.0.0")]},
          {id: "paneflow-ai-hook 1.0.0", deps: [normal("gamma 1.0.0")]},
          {id: "paneflow-config 1.0.0", deps: []},
          {id: "alpha 1.0.0", deps: []}, {id: "alpha-twin 1.0.0", deps: []},
          {id: "beta 1.0.0", deps: []}, {id: "gamma 1.0.0", deps: []},
          {id: "devonly 1.0.0", deps: []}, {id: "delta 1.0.0", deps: []}
        ]}
      }'
}

crate_licenses_cases() {
  local dir="$WORK/crate-licenses" out
  mkdir -p "$dir/alpha" "$dir/alpha-twin" "$dir/beta" "$dir/gamma" "$dir/devonly" "$dir/delta" "$dir/paneflow-config"
  printf 'MIT License\n\nCopyright (c) Alpha\n' > "$dir/alpha/LICENSE"
  cp "$dir/alpha/LICENSE" "$dir/alpha-twin/LICENSE-MIT"
  printf 'MIT License\n\nCopyright (c) Dev only\n' > "$dir/devonly/LICENSE"
  crate_licenses_metadata "$dir" false > "$dir/metadata.json"
  crate_licenses_metadata "$dir" true > "$dir/metadata-gpl.json"
  out="$dir/CRATE_LICENSES.md"
  expect "crate licenses cover the shipped binaries' third-party crates" 0 "4 crates, 3 license texts" \
    "$ROOT/scripts/generate-crate-licenses.sh" x86_64-unknown-linux-gnu "$out" --metadata "$dir/metadata.json"
  expect "crate licenses leave out workspace crates and dev-dependencies" 1 "" \
    grep -Eq 'paneflow-config|devonly' "$out"
  expect "crate licenses write a text that two crates share once" 0 "" \
    grep -Fq 'Used by alpha 1.0.0 (`LICENSE`), alpha-twin 1.0.0 (`LICENSE-MIT`).' "$out"
  expect "a crate without a license file that offers MIT gets the MIT text under its authors" 0 "" \
    grep -Fq 'Copyright (c) Beta Author' "$out"
  expect "a crate without a license file that offers only Apache-2.0 gets the Apache-2.0 text" 0 "" \
    grep -Fq 'Used by gamma 1.0.0 (`Apache-2.0 text, no license file published`).' "$out"
  expect "a crate without a license file and without MIT or Apache-2.0 fails the run" 1 "delta 1.0.0 \(GPL-2.0-only\)" \
    "$ROOT/scripts/generate-crate-licenses.sh" x86_64-unknown-linux-gnu "$dir/gpl.md" --metadata "$dir/metadata-gpl.json"

  local repo="$WORK/crate-licenses-repo"
  mkdir -p "$repo/scripts" "$repo/target/licenses"
  cp "$ROOT/scripts/require-crate-licenses.sh" "$repo/scripts/"
  expect "a package script refuses a missing crate license notice" 1 "is missing" \
    "$repo/scripts/require-crate-licenses.sh" x86_64-unknown-linux-gnu
  cp "$out" "$repo/target/licenses/CRATE_LICENSES.md"
  expect "a package script refuses the crate license notice of another target" 1 "not generated for aarch64-apple-darwin" \
    "$repo/scripts/require-crate-licenses.sh" aarch64-apple-darwin
  expect "a package script takes the crate license notice of its target" 0 "target/licenses/CRATE_LICENSES.md" \
    "$repo/scripts/require-crate-licenses.sh" x86_64-unknown-linux-gnu
}

check_workflows_cases
action_pin_cases
source_hygiene_cases
release_signature_cases
render_cask_cases
published_stream_cases
release_publication_cases
helper_size_cases
candidate_manifest_cases
filter_coverage_cases
glibc_floor_cases
release_staging_cases
signing_detection_cases
release_tag_cases
libghostty_archive_cases
fetch_cef_cases
browser_runtime_cases
browser_runtime_package_cases
cef_build_cases
cef_runner_cases
retry_cases
powershell_retry_cases
crate_licenses_cases

if [ "$failures" -ne 0 ]; then
  echo "::error::$failures of $cases CI script case(s) failed"
  exit 1
fi
echo "$cases CI script case(s) passed"
