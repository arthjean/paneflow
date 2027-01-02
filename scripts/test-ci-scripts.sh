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
      - uses: $PINNED_CHECKOUT
      - uses: $PINNED_CACHE
        id: rust-cache
        with:
          key: build
          save-if: \${{ github.ref == 'refs/heads/main' }}
      - run: cargo build --locked
      - if: github.ref == 'refs/heads/main'
        run: scripts/prune-rust-cache.sh "\$CACHE_KEY_PREFIX" "\$CACHE_HIT"
EOF
)"
  expect "a rust-cache step that saves from main only passes" 0 "saves from main only \(1 step" "$check" "$file"
  expect "a job that prunes the entry its cache step supersedes passes" 0 "prunes the one it supersedes \(1 job" "$check" "$file"

  file="$(workflow cache/no-prune.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT
      - uses: $PINNED_CACHE
        with:
          save-if: \${{ github.ref == 'refs/heads/main' }}
      - run: cargo build --locked
      # scripts/prune-rust-cache.sh is named only in this comment
  other:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT
      - run: scripts/prune-rust-cache.sh "\$CACHE_KEY_PREFIX" "\$CACHE_HIT"
EOF
)"
  expect "a cached job that never prunes is named by file and line" 1 "no-prune\.yml:7: job 'build' keeps a Swatinem/rust-cache entry without pruning it" "$check" "$file"

  file="$(workflow cache/prune-before-cache.yml <<EOF
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT
      - run: scripts/prune-rust-cache.sh "\$CACHE_KEY_PREFIX" "\$CACHE_HIT"
      - uses: $PINNED_CACHE
        with:
          save-if: \${{ github.ref == 'refs/heads/main' }}
EOF
)"
  expect "a prune before the cache step does not count" 1 "prune-before-cache\.yml:8: job 'build' keeps a Swatinem/rust-cache entry without pruning it" "$check" "$file"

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
  file="$(workflow contracts/target.yml <<EOF
on:
  pull_request_target:
jobs:
  build:
    runs-on: ubuntu-24.04
    timeout-minutes: 10
    steps:
      - uses: $PINNED_CHECKOUT
EOF
)"
  expect "HS061 a pull_request_target trigger is named by file and line" 1 "target\.yml:2: a workflow never triggers on pull_request_target" "$check" "$file"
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
  head -c "${4:-400000}" /dev/zero > "$dir/paneflow-resume"
  printf '%s' "$dir"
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
    || ! grep -q '"helper.paneflow-ai-hook": {[^}]*"present": true' "$manifest" \
    || ! grep -q '"helper.paneflow-resume": {[^}]*"present": true' "$manifest"; then
    echo "FAIL a candidate manifest records the three helpers"
    sed 's/^/    /' "$manifest"
    failures=$((failures + 1))
  elif [ "$(grep -oE '"helper\.[a-z-]+"' "$manifest" | sort -u | wc -l | tr -d ' ')" != "3" ]; then
    echo "FAIL a candidate manifest records exactly three helper keys"
    sed 's/^/    /' "$manifest"
    failures=$((failures + 1))
  else
    echo "ok   a candidate manifest records exactly the three helpers"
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
  local dir="$WORK/release-legs/$1" arch="${2:-x86_64}" package_arch=amd64 package target
  [ "$arch" = x86_64 ] || package_arch=arm64
  target="$dir/target/$arch-unknown-linux-gnu"
  mkdir -p "$dir/target/bundle" "$dir/target/appimage" "$dir/target/server-bundle" "$target/debian" "$target/generate-rpm"
  echo tarball > "$dir/target/bundle/paneflow-1.2.3-$arch.tar.gz"
  echo appimage > "$dir/target/appimage/paneflow-1.2.3-$arch.AppImage"
  echo zsync > "$dir/target/appimage/paneflow-1.2.3-$arch.AppImage.zsync"
  for package in paneflow paneflow-server paneflow-relay; do
    echo "deb" > "$target/debian/${package}_1.2.3-1_$package_arch.deb"
    echo "rpm" > "$target/generate-rpm/$package-1.2.3-1.$arch.rpm"
    [ "$package" = paneflow ] || echo "$package tarball" > "$dir/target/server-bundle/$package-1.2.3-linux-$package_arch.tar.gz"
  done
  printf '%s' "$dir"
}

filter_coverage_repo() {
  local dir="$WORK/filter-coverage/$1"
  mkdir -p "$dir/.github/workflows" "$dir/app/src" "$dir/app/assets" "$dir/other"
  cat > "$dir/.github/workflows/test.yml" <<'EOF'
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
$value = "a # b"
Write-Output $value
EOF
  mkdir -p "$dir/.github/workflows" "$dir/tasks"
  cat > "$dir/Cargo.toml" <<'EOF'
[package]
name = "a # b"
description = """
# not a comment
"""
EOF
  cat > "$dir/.github/workflows/ci.yml" <<'EOF'
on: push
jobs:
  build:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@0123456789abcdef0123456789abcdef01234567 # v4.2.2
      - name: "Step # one"
        run: |
          # shellcheck disable=SC2034
          value="a # b"
          cat <<'TEXT'
          # a heredoc line is data
          TEXT
EOF
  printf '# Project\n' > "$dir/README.md"
  printf '/tasks/\n' > "$dir/.gitignore"
  mkdir -p "$dir/tasks/example"
  printf '# Brief\n' > "$dir/tasks/example/brief.md"
  printf '# Notes\n' > "$dir/tasks/example/notes.md"
  printf '// upstream text\nfn kept() {}\n' > "$dir/vendor/upstream/lib.rs"
  git -C "$dir" init -q
  printf '%s' "$dir"
}

source_hygiene_cases() {
  local check="$ROOT/scripts/check-source-hygiene.sh"
  local dir

  dir="$(hygiene_repo clean)"
  expect "strings, char literals, shebangs, directives, pinned versions and allowed prose files pass" 0 "no comment and no item after a test module in 1 Rust, 1 shell, 1 PowerShell and 3 configuration file.*and every source rule holds" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo server-guidance)"
  cat > "$dir/AGENTS.md" <<'EOF'
Open `/api/help` and `/llms.txt` to discover the server API.
The server applies each layout change before the window updates its view.
Before updating its local layout, the window asks the server to accept the change.
The desktop updates the layout after the server confirms the change.
The window applies the confirmed layout before moving focus to the pane that the server selected.
EOF
  cat > "$dir/CHANGELOG.md" <<'EOF'
## [Unreleased]
### Upgrade notes
Confirm the one-time restart to move the legacy session host to the Paneflow server.
## [0.20.0]
The window applies each gesture at once. Run `paneflow serve run`.
EOF
  expect "T42 keeps published history and checks the current server guidance" 0 "every source rule holds" env HYGIENE_ROOT="$dir" "$check"

  cat >> "$dir/AGENTS.md" <<'EOF'
The window mutates the layout locally
before it asks the server to accept it.
Use `layout.lease_ids`, `PANEFLOW_SOCKET_PATH`, and `paneflow serve run`.
See `tasks/private/brief.md`.
Every op is applied to the window's own model first.
Before asking the server to accept a change, the window updates its local layout.
The window applies a split to its own model first and then sends it to the server.
The desktop updates the layout locally, then forwards the change to the server.
The client applies the layout locally first.
EOF
  cat > "$dir/CHANGELOG.md" <<'EOF'
## [Unreleased]
### Upgrade notes
Open `/api/help`.
## [0.20.0]
This upgrade requires a one-time restart. See `/llms.txt`.
EOF
  expect "T42 rejects client-first layout even across lines" 1 "AGENTS.md:6: server guidance names a client-first layout mutation" env HYGIENE_ROOT="$dir" "$check"
  expect "T42 rejects applying operations to the window model first" 1 "AGENTS.md:10: server guidance names a client-first layout mutation" env HYGIENE_ROOT="$dir" "$check"
  expect "T42 rejects a client mutation before server approval with the before clause first" 1 "AGENTS.md:11: server guidance names a client-first layout mutation" env HYGIENE_ROOT="$dir" "$check"
  expect "T42 rejects applying a split locally before sending it" 1 "AGENTS.md:12: server guidance names a client-first layout mutation" env HYGIENE_ROOT="$dir" "$check"
  expect "T42 rejects updating the layout locally before forwarding it" 1 "AGENTS.md:13: server guidance names a client-first layout mutation" env HYGIENE_ROOT="$dir" "$check"
  expect "T42 rejects an explicitly local-first layout" 1 "AGENTS.md:14: server guidance names a client-first layout mutation" env HYGIENE_ROOT="$dir" "$check"
  expect "T42 rejects the retired lease" 1 "AGENTS.md:8: server guidance names the retired layout ID lease" env HYGIENE_ROOT="$dir" "$check"
  expect "T42 rejects the retired window endpoint" 1 "AGENTS.md:8: server guidance names the retired window endpoint variable" env HYGIENE_ROOT="$dir" "$check"
  expect "T42 rejects the retired management command" 1 "AGENTS.md:8: server guidance names a retired management command" env HYGIENE_ROOT="$dir" "$check"
  expect "T42 rejects private task paths" 1 "AGENTS.md:9: server guidance names a private task path" env HYGIENE_ROOT="$dir" "$check"
  expect "T42 requires the restart announcement in Unreleased" 1 "CHANGELOG.md:1: announce the one-time restart" env HYGIENE_ROOT="$dir" "$check"
  printf 'See `/api/helper` and `/llms.txt.bak`.\n' > "$dir/AGENTS.md"
  expect "T42 requires the API catalog in AGENTS" 1 'AGENTS.md:1: document server discovery via `/api/help`' env HYGIENE_ROOT="$dir" "$check"
  expect "T42 requires the text guide in AGENTS" 1 'AGENTS.md:1: document server discovery via `/llms.txt`' env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo server-migration-rollover)"
  printf '[workspace.package]\nversion = "0.20.0"\n' > "$dir/Cargo.toml"
  cat > "$dir/CHANGELOG.md" <<'EOF'
## [Unreleased]
### Upgrade notes
- The theme picker requires a one-time restart.
- Paneflow replaces the legacy session host with the Paneflow server.
## [0.21.0] - 2027-01-05
- Confirm a one-time restart to move the legacy session host to the Paneflow server.
## [0.20.0] - 2026-11-19
- Confirm a one-time restart to move the legacy session host to the Paneflow server.
EOF
  expect "T42 requires the migration restart in Unreleased before a version bump" 1 "CHANGELOG.md:1: announce the one-time restart" env HYGIENE_ROOT="$dir" "$check"
  printf '[workspace.package]\nversion = "0.21.0"\n' > "$dir/Cargo.toml"
  sed '/theme picker requires/d' "$dir/CHANGELOG.md" > "$dir/rolled-over.txt"
  mv "$dir/rolled-over.txt" "$dir/CHANGELOG.md"
  expect "T42 accepts release notes rolled over after the version bump" 0 "every source rule holds" env HYGIENE_ROOT="$dir" "$check"
  sed '/^## \[0\.21\.0\]/{N;d;}' "$dir/CHANGELOG.md" > "$dir/old-release.txt"
  mv "$dir/old-release.txt" "$dir/CHANGELOG.md"
  expect "T42 rejects a migration note from pre-migration history" 1 "CHANGELOG.md:1: announce the one-time restart" env HYGIENE_ROOT="$dir" "$check"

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
  expect "a block comment fails" 1 "scripts/other.ps1:2: a block comment in a PowerShell script" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo powershell-help)"
  printf '<#\n.SYNOPSIS\nRuns the tool.\n#>\nparam()\n' > "$dir/scripts/help.ps1"
  expect "comment-based help fails" 1 "scripts/help.ps1:1: a block comment in a PowerShell script, comment-based help included" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo toml-comment)"
  printf '[package]\n# explains\nname = "a" # trailing\n' > "$dir/extra.toml"
  expect "a whole-line TOML comment fails" 1 "extra.toml:2: a comment in a configuration file" env HYGIENE_ROOT="$dir" "$check"
  expect "a trailing TOML comment fails" 1 "extra.toml:3: a comment in a configuration file" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo yaml-comment)"
  printf 'on: push\n# explains\njobs:\n  build:\n    runs-on: ubuntu-24.04 # trailing\n    steps:\n      - run: |\n          echo one\n          # explains the step\n' > "$dir/.github/workflows/more.yml"
  expect "a whole-line YAML comment fails" 1 ".github/workflows/more.yml:2: a comment in a configuration file" env HYGIENE_ROOT="$dir" "$check"
  expect "a trailing YAML comment fails" 1 ".github/workflows/more.yml:5: a comment in a configuration file" env HYGIENE_ROOT="$dir" "$check"
  expect "a comment in the shell of a workflow step fails with its line" 1 ".github/workflows/more.yml:9: a comment in a shell script" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo xml-comment)"
  printf '<?xml version="1.0"?>\n<!-- explains -->\n<a/>\n' > "$dir/installer.wxs"
  expect "an XML comment fails" 1 "installer.wxs:2: a comment in a configuration file" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo documentation)"
  mkdir -p "$dir/docs" "$dir/crates/a"
  printf '# Guide\n' > "$dir/docs/guide.md"
  printf '# Crate\n' > "$dir/crates/a/README.md"
  expect "a file under docs/ fails" 1 "docs/guide.md:1: a documentation file outside the prose files RULES.md R6.4 allows" env HYGIENE_ROOT="$dir" "$check"
  expect "a README in a subdirectory fails" 1 "crates/a/README.md:1: a documentation file outside the prose files RULES.md R6.4 allows" env HYGIENE_ROOT="$dir" "$check"
  dir="$(hygiene_repo app-rules)"
  mkdir -p "$dir/src-app/src/app/ipc_handler" "$dir/crates/paneflow-cli/src" "$dir/src-app/tests" "$dir/crates/paneflow-git/src"
  printf 'fn shown(&self) {\n    let w = &self.workspaces[ self.active_idx ];\n}\n' > "$dir/src-app/src/shown.rs"
  printf 'fn f() {\n    self.agent.follow(id);\n    call(METHOD_AGENT_FOLLOW);\n}\n' > "$dir/src-app/src/app/stream.rs"
  printf 'fn a() {\n    svg().path("x").size(px(4.))\n}\nfn b() {\n    svg().path("y").text_color(c)\n}\n' > "$dir/src-app/src/glyph.rs"
  printf 'fn a() {\n    div().on_click(go)\n}\n' > "$dir/src-app/src/clicky.rs"
  printf 'fn a() {\n    div().on_click(go)\n}\n' > "$dir/src-app/src/tests.rs"
  printf 'fn a() {\n    view.cached(style)\n}\n' > "$dir/src-app/src/cache.rs"
  printf 'fn a() {\n    row_colors(theme)\n}\n' > "$dir/src-app/src/picker.rs"
  printf 'fn f() {\n    pane.send_text("x");\n}\n\n#[cfg(test)]\nmod tests {\n    fn g() {\n        pane.send_text("x");\n    }\n}\n' > "$dir/src-app/src/app/declared_status.rs"
  printf 'fn route(m: &str) {\n    match m {\n            "surface.read" => self.read(),\n            m if m.starts_with("workspace.") => {}\n            _ => {}\n    }\n}\n' > "$dir/src-app/src/app/ipc_handler/mod.rs"
  printf 'fn spawn() {\n    let c = std::process::Command::new( "git" );\n}\n' > "$dir/src-app/src/spawn.rs"
  printf 'fn fixture() {\n    Command::new("git");\n}\n' > "$dir/src-app/tests/fixture.rs"
  printf 'pub fn git() {\n    Command::new("git");\n}\n' > "$dir/crates/paneflow-git/src/command.rs"
  printf 'fn link() {\n    let c = HostClient::connect(path);\n}\n' > "$dir/src-app/src/link.rs"
  printf 'fn link() {\n    let c = HostClient::connect(path);\n}\n' > "$dir/crates/paneflow-cli/src/link.rs"
  printf 'fn close() {\n    client.stop(id);\n}\n' > "$dir/src-app/src/close.rs"
  expect "AU-079 a shown workspace read by index fails with its line, whatever the spacing" 1 "src-app/src/shown.rs:2: 'workspaces\[self.active_idx\]' reads the shown workspace by index" env HYGIENE_ROOT="$dir" "$check"
  expect "AU-080 an agent.follow call in the window fails with its line" 1 "src-app/src/app/stream.rs:2: the window never follows the agent stream" env HYGIENE_ROOT="$dir" "$check"
  expect "AU-080 the follow method constant fails with its line" 1 "src-app/src/app/stream.rs:3: the window never follows the agent stream" env HYGIENE_ROOT="$dir" "$check"
  expect "AU-081 an svg glyph without its own text_color fails with its line" 1 "src-app/src/glyph.rs:2: an svg\(\) glyph without its own text_color" env HYGIENE_ROOT="$dir" "$check"
  expect "AU-081 a bare on_click outside the allowlist fails with its line" 1 "src-app/src/clicky.rs:2: 1 click-only handlers, 0 allowed" env HYGIENE_ROOT="$dir" "$check"
  expect "AU-082 a view cached outside view_cache fails with its line" 1 "src-app/src/cache.rs:2: a view cached outside ui_primitives::view_cache" env HYGIENE_ROOT="$dir" "$check"
  expect "AU-083 a quick pick list without list box options fails with its line" 1 "src-app/src/picker.rs:2: a quick pick row must be a list box option" env HYGIENE_ROOT="$dir" "$check"
  expect "AU-084 a PTY write on the declared status path fails with its line" 1 "src-app/src/app/declared_status.rs:2: the declared status path must never write to a PTY: found send_text" env HYGIENE_ROOT="$dir" "$check"
  expect "AU-085 a match on a method name in the dispatch module fails with its line" 1 "src-app/src/app/ipc_handler/mod.rs:3: the dispatch module compares a method name by hand" env HYGIENE_ROOT="$dir" "$check"
  expect "AU-085 a prefix comparison on a method name fails with its line" 1 "src-app/src/app/ipc_handler/mod.rs:4: the dispatch module compares a method name by hand" env HYGIENE_ROOT="$dir" "$check"
  expect "CR-86 a production git spawn outside the builder fails with its line" 1 "src-app/src/spawn.rs:2: spawn git through paneflow_git::command::git" env HYGIENE_ROOT="$dir" "$check"
  expect "CR-86 a test git spawn outside the fixture helper fails with its line" 1 "src-app/tests/fixture.rs:2: spawn test git through paneflow_git::fixture" env HYGIENE_ROOT="$dir" "$check"
  expect "CR-86 a desktop connection to the server outside its control link fails with its line" 1 "src-app/src/link.rs:2: the desktop reaches the server outside its control link with HostClient::connect\(" env HYGIENE_ROOT="$dir" "$check"
  expect "TD-069 a session stop outside host_link fails with its line" 1 "src-app/src/close.rs:2: the quit dialog and every close path stop sessions through host_link::stop_session" env HYGIENE_ROOT="$dir" "$check"
  expect "the app rules flag exactly the violations above, not the builder, the cli, the tests.rs file or the test module" 1 "^15 source hygiene error" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo removed-bridge)"
  mkdir -p "$dir/src-app/src"
  printf 'Run Paneflow MCP %s to connect your agent.\n' Install > "$dir/notes.txt"
  printf 'paneflow mcp %s\n' install > "$dir/tasks/prd-old.md"
  printf 'a paneflow-%s line\n' mcp mcp > "$dir/src-app/src/launch.rs"
  expect "CR-87 a file that names the removed bridge fails with its line" 1 "notes.txt:1: 1 line\(s\) name the removed MCP.bridge, 0 allowed" env HYGIENE_ROOT="$dir" "$check"
  expect "CR-87 an allowlisted file over its budget fails with its line" 1 "src-app/src/launch.rs:2: 2 line\(s\) name the removed MCP.bridge, 1 allowed" env HYGIENE_ROOT="$dir" "$check"
  expect "CR-87 an ignored plan under tasks/ is not scanned" 1 "^3 source hygiene error" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo legacy-keys)"
  mkdir -p "$dir/src-app/src" "$dir/crates/paneflow-config/src/schema"
  cat > "$dir/crates/paneflow-config/src/schema/config.rs" <<'EOF'
impl PaneFlowConfig {
    pub const LEGACY_WINDOW_BACKDROP_KEY: &'static str = "window_backdrop";

    pub const LEGACY_BACKGROUND_STYLE_KEYS: [&'static str; 2] = [
        Self::LEGACY_WINDOW_BACKDROP_KEY,
        "linux_chrome_material",
    ];
}
EOF
  printf 'let a = config.window_backdrop;\nsync_window_backdrop(window);\nwindow_backdrop_requests_blur();\n"linux_chrome_material": 1\n' > "$dir/src-app/src/backdrop.rs"
  expect "IC105 a legacy background key named as a whole name fails with its line" 1 "src-app/src/backdrop.rs:1: the app reads background_style only; the legacy key window_backdrop is named here" env HYGIENE_ROOT="$dir" "$check"
  expect "IC105 every key of the constant is scanned" 1 "src-app/src/backdrop.rs:4: the app reads background_style only; the legacy key linux_chrome_material is named here" env HYGIENE_ROOT="$dir" "$check"
  expect "IC105 a key inside a longer name is not a hit" 1 "^2 source hygiene error" env HYGIENE_ROOT="$dir" "$check"

  dir="$(hygiene_repo config-rules)"
  mkdir -p "$dir/runtimes/grok/fixtures" "$dir/crates/paneflow-agent-config/src/usage" "$dir/schemas"
  printf 'captured\n' > "$dir/runtimes/grok/fixtures/resume-failure.txt"
  printf 'fn path() {\n    home.join(".credentials.json")\n}\n' > "$dir/crates/paneflow-agent-config/src/usage/claude.rs"
  printf 'const FILE: &str = "auth.json";\nconst FIELDS: [&str; 3] = ["email", "subscription_tier", "access_token"];\n' > "$dir/crates/paneflow-agent-config/src/usage/grok_identity.rs"
  printf '{\n  "properties": {\n    "tab_auto_naming": {},\n    "automation": {}\n  }\n}\n' > "$dir/schemas/paneflow.schema.json"
  expect "IC106 a captured resume failure fixture fails" 1 "runtimes/grok/fixtures/resume-failure.txt:1: a runtime keeps no captured resume failure" env HYGIENE_ROOT="$dir" "$check"
  expect "IC107 a usage module that names a credential store fails with its line" 1 "crates/paneflow-agent-config/src/usage/claude.rs:2: names the credential store \`.credentials.json\` 1 time\(s\), 0 allowed" env HYGIENE_ROOT="$dir" "$check"
  expect "IC107 the Grok identity reader that names a token fails with its line" 1 "crates/paneflow-agent-config/src/usage/grok_identity.rs:2: the Grok identity reader names the token field access_token" env HYGIENE_ROOT="$dir" "$check"
  expect "IC107 the Grok identity reader keeps its fields" 1 "crates/paneflow-agent-config/src/usage/grok_identity.rs:1: the Grok identity reader must keep the field \"oidc_issuer\"" env HYGIENE_ROOT="$dir" "$check"
  expect "IC108 tab auto naming in the public schema fails with its line" 1 "schemas/paneflow.schema.json:3: the public schema no longer offers tab_auto_naming" env HYGIENE_ROOT="$dir" "$check"
  expect "IC108 an automation section in the public schema fails with its line" 1 "schemas/paneflow.schema.json:4: the public schema no longer offers an automation section" env HYGIENE_ROOT="$dir" "$check"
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
    "^paneflow-1\.2\.3-x86_64\.AppImage paneflow-1\.2\.3-x86_64\.AppImage\.sha256 paneflow-1\.2\.3-x86_64\.AppImage\.zsync paneflow-1\.2\.3-x86_64\.deb paneflow-1\.2\.3-x86_64\.deb\.sha256 paneflow-1\.2\.3-x86_64\.rpm paneflow-1\.2\.3-x86_64\.rpm\.sha256 paneflow-1\.2\.3-x86_64\.tar\.gz paneflow-1\.2\.3-x86_64\.tar\.gz\.sha256 paneflow-relay-1\.2\.3-linux-amd64\.deb paneflow-relay-1\.2\.3-linux-amd64\.deb\.sha256 paneflow-relay-1\.2\.3-linux-amd64\.rpm paneflow-relay-1\.2\.3-linux-amd64\.rpm\.sha256 paneflow-relay-1\.2\.3-linux-amd64\.tar\.gz paneflow-relay-1\.2\.3-linux-amd64\.tar\.gz\.sha256 paneflow-server-1\.2\.3-linux-amd64\.deb paneflow-server-1\.2\.3-linux-amd64\.deb\.sha256 paneflow-server-1\.2\.3-linux-amd64\.rpm paneflow-server-1\.2\.3-linux-amd64\.rpm\.sha256 paneflow-server-1\.2\.3-linux-amd64\.tar\.gz paneflow-server-1\.2\.3-linux-amd64\.tar\.gz\.sha256 $" \
    echo "$names"
  expect "a staged checksum verifies next to its asset" 0 "paneflow-1\.2\.3-x86_64\.deb: OK" in_dir "$dir/release-assets" sha256sum -c paneflow-1.2.3-x86_64.deb.sha256
  expect "staged assets pass the staging check" 0 "" in_dir "$dir" env RELEASE_MODE=release "$staged"

  dir="$(linux_leg no-rpm)"
  rm "$dir"/target/x86_64-unknown-linux-gnu/generate-rpm/paneflow-1.2.3-1.x86_64.rpm
  expect "a Linux leg without its rpm fails the staging" 1 "" in_dir "$dir" "$stage" 1.2.3 x86_64 x86_64-unknown-linux-gnu

  dir="$(linux_leg no-server-deb)"
  rm "$dir"/target/x86_64-unknown-linux-gnu/debian/paneflow-server_*.deb
  expect "a Linux leg without its server deb fails the staging" 1 "" in_dir "$dir" "$stage" 1.2.3 x86_64 x86_64-unknown-linux-gnu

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

asset_the_updater_of_0_20_installs() {
  local arch="$1" suffix="$2" name lowered expected
  expected="$(tr '[:upper:]' '[:lower:]' <<< "-$arch$suffix")"
  while IFS= read -r name; do
    lowered="$(tr '[:upper:]' '[:lower:]' <<< "$name")"
    if [[ "$lowered" == *"$expected" ]]; then
      echo "$name"
      return
    fi
  done
  echo "no asset"
}

updater_asset_cases() {
  local dir="$WORK/release-legs/every-asset" leg arch names order listed key
  key="$(printf 'Ed%040d' 0 | base64 | tr -d '\n')"
  mkdir -p "$dir/release-assets"
  for arch in x86_64 aarch64; do
    leg="$(linux_leg "updater-$arch" "$arch")"
    in_dir "$leg" "$ROOT/scripts/stage-linux-assets.sh" 1.2.3 "$arch" "$arch-unknown-linux-gnu" > /dev/null
    cp "$leg"/release-assets/* "$dir/release-assets/"
  done
  expect "the server install script is staged with the release keys" 0 "" \
    in_dir "$dir" env PANEFLOW_MINISIGN_PUBKEY="$key" PANEFLOW_MINISIGN_PUBKEY_NEXT="$key" "$ROOT/scripts/stage-server-installer.sh" v1.2.3
  expect "the staged install script trusts both keys" 0 "^PUBLIC_KEYS='$key $key'$" grep '^PUBLIC_KEYS=' "$dir/release-assets/paneflow-server-install.sh"
  expect "the staged install script is valid shell" 0 "" sh -n "$dir/release-assets/paneflow-server-install.sh"
  expect "the release names the version the install script takes" 0 "^1\.2\.3$" cat "$dir/release-assets/paneflow-server-latest.txt"
  expect "an install script without a key is not staged" 1 "PANEFLOW_MINISIGN_PUBKEY is empty" \
    in_dir "$dir" env -u PANEFLOW_MINISIGN_PUBKEY "$ROOT/scripts/stage-server-installer.sh" v1.2.3
  for names in paneflow-1.2.3-aarch64-apple-darwin.dmg paneflow-1.2.3-x86_64-pc-windows-msvc.msi paneflow-1.2.3-x86_64-pc-windows-msvc.libghostty-provenance.json; do
    : > "$dir/release-assets/$names"
    : > "$dir/release-assets/$names.sha256"
  done
  names="$(cd "$dir/release-assets" && for listed in *; do
    echo "$listed"
    case "$listed" in *.sha256 | *.zsync) ;; *) echo "$listed.minisig" ;; esac
  done)"
  expect "the full list of assets holds the server and relay packages of both architectures" 0 "^12$" \
    grep -cE '^paneflow-(server|relay)-1\.2\.3-linux-(amd64|arm64)\.(deb|rpm|tar\.gz)$' <<< "$names"
  for order in sort "sort -r"; do
    listed="$($order <<< "$names")"
    for arch in x86_64 aarch64; do
      for suffix in .deb .rpm .tar.gz .AppImage; do
        expect "0.20 on $arch still installs the application from $suffix ($order)" 0 "^paneflow-1\.2\.3-$arch${suffix//./\\.}$" \
          asset_the_updater_of_0_20_installs "$arch" "$suffix" <<< "$listed"
      done
    done
    expect "0.20 on macOS still installs the application ($order)" 0 "^paneflow-1\.2\.3-aarch64-apple-darwin\.dmg$" \
      asset_the_updater_of_0_20_installs aarch64 -apple-darwin.dmg <<< "$listed"
    expect "0.20 on Windows still installs the application ($order)" 0 "^paneflow-1\.2\.3-x86_64-pc-windows-msvc\.msi$" \
      asset_the_updater_of_0_20_installs x86_64 -pc-windows-msvc.msi <<< "$listed"
  done
}

server_release() {
  local site="$1" version="$2" keys="$3" name="paneflow-server-$2-linux-amd64" build="$WORK/server-release"
  rm -rf "$build"
  mkdir -p "$build/$name/bin" "$site/latest/download" "$site/download/v$version"
  printf '#!/bin/sh\nif [ "$1 $2" = "server exchange" ]; then mv "$3" "$3.part" && mv "$4" "$3" && mv "$3.part" "$4"; else echo "paneflow %s"; fi\n' \
    "$version" > "$build/$name/bin/paneflow"
  cp "$ROOT/packaging/server/launch.sh" "$build/$name/launch"
  chmod +x "$build/$name/launch"
  printf '#!/bin/sh\necho "paneflow-server %s"\n' "$version" > "$build/$name/bin/paneflow-server"
  chmod +x "$build/$name"/bin/*
  tar -C "$build" -czf "$site/download/v$version/$name.tar.gz" "$name"
  echo "$version" > "$site/latest/download/paneflow-server-latest.txt"
  "$ROOT/scripts/minisign-with-openssl.sh" sign "$keys" "$site/download/v$version/$name.tar.gz"
  "$ROOT/scripts/minisign-with-openssl.sh" sign "$keys" "$site/latest/download/paneflow-server-latest.txt"
}

server_install_cases() {
  if [ "$(uname -s)" != Linux ] || ! openssl pkeyutl -help 2>&1 | grep -q -- -rawin; then
    echo "skip the packaging/server/install.sh cases: they need Linux and OpenSSL 3"
    return 0
  fi
  local site="$WORK/server-site" keys="$WORK/server-keys" other="$WORK/other-server-keys" home="$WORK/server-home"
  local bin="$WORK/server-bin" file key
  "$ROOT/scripts/minisign-with-openssl.sh" new "$keys"
  "$ROOT/scripts/minisign-with-openssl.sh" new "$other"
  key="$(cat "$keys/public")"
  mkdir -p "$home" "$bin"
  printf '#!/bin/sh\nif [ "$1" = -m ]; then echo "${FAKE_MACHINE:-x86_64}"; else echo Linux; fi\n' > "$bin/uname"
  chmod +x "$bin/uname"
  local bare=(env HOME="$home" PATH="$bin:$PATH" sh "$ROOT/packaging/server/install.sh")
  local run=("${bare[@]}" --user --base-url "file://$site" --public-key)
  server_release "$site" 1.2.3 "$keys"
  file="$site/download/v1.2.3/paneflow-server-1.2.3-linux-amd64.tar.gz"

  expect "an install script that holds no key refuses to run" 1 "holds no public key" "${bare[@]}" --user
  expect "an unknown architecture is refused" 1 "no Paneflow server for riscv64" env FAKE_MACHINE=riscv64 "${run[@]}" "$key"
  expect "a download signed with another key is refused" 1 "a key this script does not trust" "${run[@]}" "$(cat "$other/public")"
  cp "$file" "$WORK/genuine.tar.gz"
  cp "$file.minisig" "$WORK/genuine.minisig"
  printf 'x' >> "$file"
  expect "a download changed after it was signed is refused" 1 "the file is not the one that was signed" "${run[@]}" "$key"
  cp "$WORK/genuine.tar.gz" "$file"
  sed -i '3s/linux-amd64/linux-arm64/' "$file.minisig"
  expect "a signature with a changed comment is refused" 1 "its comment was changed" "${run[@]}" "$key"
  "$ROOT/scripts/minisign-with-openssl.sh" sign "$keys" "$file" paneflow-server-1.2.2-linux-amd64.tar.gz
  expect "a signature made for another file is refused" 1 "it was made for 'paneflow release artifact paneflow-server-1\.2\.2" "${run[@]}" "$key"
  cp "$WORK/genuine.minisig" "$file.minisig"
  expect "a check says what would be installed" 0 "^owner=account program=$home/\.local/bin/paneflow installed= version=1\.2\.3 action=install $" sh -c '"$@" | tr "\n" " "' sh "${run[@]}" "$key" --check
  expect "a check refuses a machine without the Internet" 1 "cannot download .*Nothing was changed" "${bare[@]}" --user --check --base-url "file://$WORK/nowhere" --public-key "$key"
  expect "every refusal and every check leaves the account as it was" 0 "^$" find "$home" -mindepth 1

  expect "the server is installed for the account" 0 "Paneflow server 1\.2\.3 is installed\." "${run[@]}" "$key"
  expect "the installed command answers" 0 "^paneflow 1\.2\.3$" "$home/.local/bin/paneflow" --version
  expect "a check of an installed server has nothing to do" 0 "^installed=1\.2\.3 version=1\.2\.3 action=none $" sh -c '"$@" | tail -n +3 | tr "\n" " "' sh "${run[@]}" "$key" --check
  exec 8<"$home"
  flock 8
  "${run[@]}" "$key" > "$WORK/second-run" 2>&1 8<&- &
  sleep 2
  expect "a run waits for another one of the same account" 0 "^$" cat "$WORK/second-run"
  flock -u 8
  exec 8<&-
  wait $!
  expect "the waiting run then finishes" 0 "already installed" cat "$WORK/second-run"
  local stale="$home/.local/paneflow-server.new.late" marker=.paneflow-server-install
  cp -R "$home/.local/paneflow-server" "$stale"
  sed -i '2s/.*/paneflow-server.new.late/' "$stale/$marker"
  expect "a second run changes nothing" 0 "1\.2\.3 is already installed" "${run[@]}" "$key"
  expect "a second run removes what a late cut left" 0 "^paneflow-server$" ls "$home/.local" --ignore=bin
  cp -R "$home/.local/paneflow-server" "$stale"
  sed -i '2s/.*/paneflow-server.new.late/' "$stale/$marker"
  echo mine > "$stale/bin/notes.txt"
  mkdir "$home/.local/paneflow-server.old" "$home/.local/paneflow-server.new.notes"
  echo mine > "$home/.local/paneflow-server.old/notes.txt"
  echo mine > "$home/.local/paneflow-server.new.notes/file"
  cp -R "$home/.local/paneflow-server" "$home/.local/paneflow-server.new.copy"
  expect "a run names a folder it did not make" 0 "paneflow-server\.old was left as it is" "${run[@]}" "$key"
  expect "a run keeps the files it did not write" 0 "^3$" sh -c 'cat "$1".old/notes.txt "$1".new.notes/file "$1".new.late/bin/notes.txt | grep -c mine' sh "$home/.local/paneflow-server"
  expect "a run removes its own files beside them" 0 "^bin/notes.txt$" sh -c 'cd "$1" && find . -type f | sed "s,^\./,,"' sh "$stale"
  expect "a copy the user made stays whole" 0 "^paneflow 1\.2\.3$" "$home/.local/paneflow-server.new.copy/bin/paneflow" --version
  rm -r "$stale" "$home/.local/paneflow-server.old" "$home/.local/paneflow-server.new.notes" "$home/.local/paneflow-server.new.copy"
  expect "a version on several lines is refused" 1 "is not a version" "${run[@]}" "$key" --version "$(printf '1.2.3\n../other')"
  server_release "$site" 1.3.0 "$keys"
  mv "$home/.local/paneflow-server" "$home/.local/paneflow-server.old"
  sed -i '2s/.*/paneflow-server.old/' "$home/.local/paneflow-server.old/$marker"
  expect "a run cut off during an update is taken up again" 0 "1\.3\.0 is installed, instead of 1\.2\.3" "${run[@]}" "$key"
  expect "the update leaves nothing behind" 0 "^paneflow-server$" ls "$home/.local" --ignore=bin
  expect "the updated command answers" 0 "^paneflow 1\.3\.0$" "$home/.local/bin/paneflow" --version
  server_release "$site" 1.2.3 "$keys"
  expect "an older latest release does not replace a newer server" 0 "Nothing was changed" "${run[@]}" "$key"
  local outside="$WORK/outside" live="$home/.local/paneflow-server"
  mkdir -p "$outside/x"
  echo mine | tee "$outside/deep" "$outside/x/deep" "$outside/part" "$outside/paneflow" > /dev/null
  cp -R "$live" "$stale"
  sed -i '2s/.*/paneflow-server.new.late/' "$stale/$marker"
  ln -s "$outside" "$stale/bin/l"
  ln -s "$outside" "$stale/l"
  ln -sf "$outside/part" "$stale/launch"
  printf '%s\n' bin/l/deep /l/x/deep ./l/x/deep l/x/deep >> "$stale/$marker"
  cp -R "$live" "$home/.local/paneflow-server.new.linked"
  sed -i '2s/.*/paneflow-server.new.linked/' "$home/.local/paneflow-server.new.linked/$marker"
  rm -r "$home/.local/paneflow-server.new.linked/bin"
  ln -s "$outside" "$home/.local/paneflow-server.new.linked/bin"
  expect "a run with a lying marker and links finishes" 0 "already installed" "${run[@]}" "$key" --version 1.3.0
  expect "a lying marker and links delete nothing outside" 0 "^4$" sh -c 'cat "$1/deep" "$1/x/deep" "$1/part" "$1/paneflow" | grep -c mine' sh "$outside"
  expect "a folder whose files are links is removed" 1 "" test -e "$home/.local/paneflow-server.new.linked"
  rm -r "$stale"
  ln -s "$outside/part" "$live/$marker.part"
  echo mine > "$live/notes.txt"
  expect "a server updated in the meantime is not replaced" 1 "1\.3\.0 was installed in the meantime.*Nothing was changed" "${run[@]}" "$key" --version 1.2.3 --replaces 1.1.0
  expect "a named older version is installed" 0 "1\.2\.3 is installed, instead of 1\.3\.0" "${run[@]}" "$key" --version 1.2.3

  expect "an update writes nothing through a planted link" 0 "^mine$" cat "$outside/part"
  expect "an update keeps a file added to the installed folder" 0 "^mine$" sh -c 'cat "$1".new.*/notes.txt' sh "$home/.local/paneflow-server"

  ln -sfn "$home/.local/paneflow.app/bin/paneflow" "$home/.local/bin/paneflow"
  expect "the full archive of the account is not replaced" 1 "belongs to another installation" "${run[@]}" "$key"
  rm "$home/.local/bin/paneflow"
  mkdir -p "$home/.local/paneflow.app/bin"
  printf '#!/bin/sh\necho paneflow 1.1.0\n' > "$home/.local/paneflow.app/bin/paneflow"
  chmod +x "$home/.local/paneflow.app/bin/paneflow"
  expect "a check names the application that already holds the server" 0 "^owner=application program=$home/\.local/paneflow\.app/bin/paneflow installed=1\.1\.0 " sh -c '"$@" | tr "\n" " "' sh "${run[@]}" "$key" --check
  expect "the server is not installed beside the full archive" 1 "the Paneflow application is installed in" "${run[@]}" "$key"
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
  printf 'libghostty-vt-0123abcd\nv1.2.3\nlibghostty-vt-4567ef01\nv1.2.2\n' > "$WORK/release-list-other.txt"
  expect "a newer release of another artifact is never the previous application release" 0 "^old_tag=v1\.2\.2$" env PATH="$gh_bin:$PATH" CANNED_GH_LOG="$WORK/gh.log" CANNED_GH_OUTPUT="$WORK/release-list-other.txt" GITHUB_OUTPUT=/dev/stdout "$previous" v1.2.3
  printf 'libghostty-vt-0123abcd\n' > "$WORK/release-list-only-other.txt"
  expect "only releases of other artifacts leave no previous application release" 0 "No previous stable release found" env PATH="$gh_bin:$PATH" CANNED_GH_LOG="$WORK/gh.log" CANNED_GH_OUTPUT="$WORK/release-list-only-other.txt" GITHUB_OUTPUT=/dev/stdout "$previous" v1.2.3

  expect "the package smoke refuses an unknown distribution" 2 "unknown distribution 'gentoo'" "$smoke" gentoo 1.2.3 "$WORK"
  expect "the server smoke refuses an unknown distribution" 2 "unknown distribution 'gentoo'" "$ROOT/scripts/smoke-linux-server.sh" gentoo 1.2.3 "$WORK"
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
  local root="$1" version="$2" gpg_home="$3" arch package packages sha size
  mkdir -p "$root/apt/dists/stable" "$root/rpm/repodata" "$root/cask"
  {
    printf 'Origin: Paneflow test\nSuite: stable\nCodename: stable\nArchitectures: amd64 arm64\nComponents: main\nSHA256:\n'
    for arch in amd64 arm64; do
      packages="$root/apt/dists/stable/main/binary-$arch"
      mkdir -p "$packages"
      for package in paneflow paneflow-server paneflow-relay; do
        printf 'Package: %s\nVersion: %s-1\nArchitecture: %s\nFilename: pool/main/p/%s/%s_%s-1_%s.deb\n\n' \
          "$package" "$version" "$arch" "$package" "$package" "$version" "$arch"
      done > "$packages/Packages"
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
        for package in paneflow paneflow-server paneflow-relay; do
          printf '<package type="rpm">\n  <name>%s</name>\n  <arch>%s</arch>\n  <version epoch="0" ver="%s" rel="1"/>\n</package>\n' "$package" "$arch" "$release"
        done
      done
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
  expect "the apt check reports the signed InRelease and both architectures" 0 "apt: InRelease signature valid; paneflow paneflow-server paneflow-relay amd64 1\.2\.3-1 arm64 1\.2\.3-1" \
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
  rm -rf "$root/no-server"
  cp -R "$root/current" "$root/no-server"
  printf 'Package: paneflow\nVersion: 1.2.3-1\n\n' | gzip -n -c > "$root/no-server/apt/dists/stable/main/binary-amd64/Packages.gz"
  awk -v sha="$(sha256sum "$root/no-server/apt/dists/stable/main/binary-amd64/Packages.gz" | awk '{print $1}')" \
    '$3 == "main/binary-amd64/Packages.gz" { $1 = " " sha } { print }' "$root/current/apt/dists/stable/Release" > "$root/no-server/apt/dists/stable/Release"
  gpg --homedir "$signer" --batch --quiet --yes --clearsign --output "$root/no-server/apt/dists/stable/InRelease" "$root/no-server/apt/dists/stable/Release"
  expect "a repository without the server package fails" 1 "main/binary-amd64/Packages\.gz lists no paneflow-server package" \
    "${common[@]}" PANEFLOW_PKG_BASE_URL="$base/no-server" PANEFLOW_VERIFY_ATTEMPTS=1 "$verify" --stream apt 1.2.3
  expect "a prerelease version is refused" 2 "is not a stable MAJOR\.MINOR\.PATCH version" "$verify" 1.3.0-rc.1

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

fake_cache_api() {
  local bin="$WORK/fake-cache-api-bin"
  mkdir -p "$bin"
  cat > "$bin/gh" <<'EOF'
#!/usr/bin/env bash
method=GET
filter=.
endpoint=""
while [ "$#" -gt 0 ]; do
  case "$1" in
    api | --paginate) ;;
    -X) method="$2"; shift ;;
    --jq) filter="$2"; shift ;;
    *) endpoint="$1" ;;
  esac
  shift
done
printf '%s %s\n' "$method" "$endpoint" >> "$FAKE_CACHE_LOG"
case "$method $endpoint" in
  "DELETE "*/actions/caches/*)
    if [ "${FAKE_CACHE_DELETE_FAILS:-0}" = 1 ]; then
      echo "gh: Resource not accessible by integration (HTTP 403)" >&2
      exit 1
    fi
    exit 0
    ;;
  "GET "*/actions/runs/*) document="$FAKE_CACHE_RUN" ;;
  "GET "*/actions/cache/storage-limit)
    if [ "${FAKE_CACHE_LIMIT_FORBIDDEN:-0}" = 1 ]; then
      echo '{"message":"Resource not accessible by integration","status":"403"}gh: Resource not accessible by integration (HTTP 403)' >&2
      exit 1
    fi
    document="$FAKE_CACHE_LIMIT"
    ;;
  "GET "*/actions/caches\?*) document="$FAKE_CACHE_LIST" ;;
  *) echo "gh: Not Found (HTTP 404)" >&2; exit 1 ;;
esac
if [ ! -f "$document" ]; then
  echo "gh: HTTP 502: Bad Gateway" >&2
  exit 1
fi
jq -r "$filter" "$document"
EOF
  chmod +x "$bin/gh"
  printf '%s' "$bin"
}

cache_entry() {
  printf '{"id":%s,"ref":"%s","key":"%s","created_at":"%s","last_accessed_at":"%s","size_in_bytes":%s}' "$1" "$2" "$3" "$4" "$4" "$5"
}

cache_listing() {
  local IFS=,
  printf '{"total_count":%s,"actions_caches":[%s]}\n' "$#" "$*"
}

logged() {
  local name="$1" pattern="$2" expected="$3" found
  cases=$((cases + 1))
  if grep -qE -- "$pattern" "$FAKE_CACHE_LOG"; then
    found=yes
  else
    found=no
  fi
  if [ "$found" != "$expected" ]; then
    echo "FAIL $name: /$pattern/ in the gh calls is $found, expected $expected"
    sed 's/^/    /' "$FAKE_CACHE_LOG"
    failures=$((failures + 1))
    return
  fi
  echo "ok   $name"
}

rust_cache_prune_cases() {
  local prune="$ROOT/scripts/prune-rust-cache.sh"
  local bin list="$WORK/caches.json" run="$WORK/run.json"
  bin="$(fake_cache_api)"
  export FAKE_CACHE_LOG="$WORK/fake-cache.log" FAKE_CACHE_LIST="$list" FAKE_CACHE_RUN="$run"
  local call=(env PATH="$bin:$PATH" GITHUB_REPOSITORY=owner/paneflow GITHUB_RUN_ID=77)
  local main=refs/heads/main

  printf '{"id":77,"run_started_at":"2026-12-08T13:09:49Z"}\n' > "$run"
  cache_listing \
    "$(cache_entry 11 "$main" v1-rust-tests-tests-Linux-x64-6349a2b8-3f989aba 2026-12-08T11:11:37.469Z 1774337957)" \
    "$(cache_entry 12 "$main" v1-rust-tests-tests-Linux-x64-6349a2b8-1d0e0f00 2026-12-07T17:08:51.402Z 1763141782)" \
    "$(cache_entry 13 "$main" v1-rust-tests-tests-Linux-x64-6349a2b8-3d5712fd 2026-12-08T13:24:18.985Z 1474019906)" \
    "$(cache_entry 31 refs/pull/7/merge v1-rust-tests-tests-Linux-x64-6349a2b8-0a0b0c0d 2026-12-01T10:00:00.000Z 1000000000)" \
    "$(cache_entry 41 "$main" v1-rust-darwin-macos_check-Darwin-arm64-115b264e-3f989aba 2026-12-06T10:00:00.000Z 1946799269)" \
    > "$list"

  : > "$FAKE_CACHE_LOG"
  expect "a job that saves a new key deletes every entry main saved for it before the run" 0 \
    "pruned 2 superseded entry\(ies\) of v1-rust-tests-tests- \(3373 MiB\)" "${call[@]}" "$prune" v1-rust-tests-tests- false
  logged "the entry the job restored from is deleted before the new key is saved" "DELETE .*/actions/caches/11$" yes
  logged "an older generation is deleted too" "DELETE .*/actions/caches/12$" yes
  logged "an entry a concurrent run saved after this run started stays" "DELETE .*/actions/caches/13$" no
  logged "an entry of a pull request ref stays" "DELETE .*/actions/caches/31$" no
  logged "an entry of another job stays" "DELETE .*/actions/caches/41$" no

  : > "$FAKE_CACHE_LOG"
  expect "a job that restored its exact key keeps the newest entry saved before the run" 0 \
    "keep v1-rust-tests-tests-Linux-x64-6349a2b8-3f989aba \(1692 MiB\): the newest entry" "${call[@]}" "$prune" v1-rust-tests-tests- true
  logged "the exact key the job restored is not deleted" "DELETE .*/actions/caches/11$" no
  logged "the generation before it is deleted" "DELETE .*/actions/caches/12$" yes

  : > "$FAKE_CACHE_LOG"
  expect "an empty cache-hit output reads as a new key" 0 "pruned 2 superseded" "${call[@]}" "$prune" v1-rust-tests-tests- ""

  : > "$FAKE_CACHE_LOG"
  expect "a job with no entry on main deletes nothing" 0 "pruned 0 superseded entry\(ies\) of v1-rust-absent-" \
    "${call[@]}" "$prune" v1-rust-absent- false
  logged "no deletion is sent for a job with no entry" "^DELETE" no

  : > "$FAKE_CACHE_LOG"
  expect "a refused deletion warns and lets the job save its new key" 0 \
    "::warning::could not delete the superseded cache entry v1-rust-tests-tests-Linux-x64-6349a2b8-3f989aba \(id 11\): gh: Resource not accessible" \
    "${call[@]}" FAKE_CACHE_DELETE_FAILS=1 "$prune" v1-rust-tests-tests- false
  expect "the warning counts every surviving entry" 0 "::warning::2 superseded entry\(ies\) of v1-rust-tests-tests- survived" \
    "${call[@]}" FAKE_CACHE_DELETE_FAILS=1 "$prune" v1-rust-tests-tests- false

  : > "$FAKE_CACHE_LOG"
  expect "an unreadable run start warns and deletes nothing" 0 "::warning::could not read when run 77 started" \
    "${call[@]}" FAKE_CACHE_RUN="$WORK/absent-run.json" "$prune" v1-rust-tests-tests- false
  logged "nothing is deleted without the run start" "^DELETE" no

  : > "$FAKE_CACHE_LOG"
  expect "an unreadable cache listing warns and deletes nothing" 0 "::warning::could not list the cache entries of v1-rust-tests-tests-" \
    "${call[@]}" FAKE_CACHE_LIST="$WORK/absent-list.json" "$prune" v1-rust-tests-tests- false
  logged "nothing is deleted without the listing" "^DELETE" no

  expect "a prefix that does not end with a dash is refused" 2 "must end with '-'" "${call[@]}" "$prune" v1-rust-tests false
  expect "a prefix that could break out of the jq filter is refused" 2 "must end with '-'" "${call[@]}" "$prune" 'v1"-' false
  expect "a cache-hit value other than true, false or empty is refused" 2 "cache-hit is 'yes'" "${call[@]}" "$prune" v1-rust-tests-tests- yes
}

cache_budget_cases() {
  local check="$ROOT/scripts/check-actions-cache.sh"
  local bin list="$WORK/budget-caches.json" run="$WORK/budget-run.json" limit="$WORK/limit.json"
  bin="$(fake_cache_api)"
  export FAKE_CACHE_LOG="$WORK/fake-budget.log" FAKE_CACHE_LIST="$list" FAKE_CACHE_RUN="$run" FAKE_CACHE_LIMIT="$limit"
  local call=(env PATH="$bin:$PATH" GITHUB_REPOSITORY=owner/paneflow GITHUB_RUN_ID=78)
  local main=refs/heads/main gib=1073741824
  local linux mac pr stale concurrent
  linux="$(cache_entry 11 "$main" v1-rust-tests-tests-Linux-x64-6349a2b8-3d5712fd 2026-12-08T13:24:18.985Z $((2 * gib)))"
  mac="$(cache_entry 41 "$main" v1-rust-darwin-macos_check-Darwin-arm64-115b264e-3d5712fd 2026-12-08T11:33:54.165Z $((2 * gib)))"
  pr="$(cache_entry 31 refs/pull/7/merge v1-rust-tests-tests-Linux-x64-6349a2b8-0a0b0c0d 2026-12-01T10:00:00.000Z $((1 * gib)))"
  stale="$(cache_entry 12 "$main" v1-rust-tests-tests-Linux-x64-6349a2b8-3f989aba 2026-12-07T17:08:51.402Z $((2 * gib)))"
  concurrent="$(cache_entry 13 "$main" v1-rust-tests-tests-Linux-x64-6349a2b8-77777777 2026-12-08T14:00:00.000Z $((2 * gib)))"
  printf '{"id":78,"run_started_at":"2026-12-08T13:09:49Z"}\n' > "$run"
  printf '{"max_cache_size_gb":10}\n' > "$limit"
  local prefixes=(v1-rust-tests-tests- v1-rust-darwin-macos_check-)

  cache_listing "$linux" "$mac" "$pr" > "$list"
  expect "one entry per job under the budget passes" 0 "every pruned job holds one entry on main, and the cache stays within its budget" \
    "${call[@]}" "$check" "${prefixes[@]}"
  expect "the budget is the limit minus the headroom" 0 "5120 MiB of its 10 GiB limit; the budget is 9728 MiB" \
    "${call[@]}" "$check" "${prefixes[@]}"
  expect "an entry no pruned job owns is listed" 0 "v1-rust-tests-tests-Linux-x64-6349a2b8-0a0b0c0d \(1024 MiB, refs/pull/7/merge\) belongs to no pruned job" \
    "${call[@]}" "$check" "${prefixes[@]}"
  expect "the step summary carries the table of entries" 0 "" "${call[@]}" GITHUB_STEP_SUMMARY="$WORK/summary.md" "$check" "${prefixes[@]}"
  cases=$((cases + 1))
  if grep -qF '| v1-rust-darwin-macos_check- | `v1-rust-darwin-macos_check-Darwin-arm64-115b264e-3d5712fd` | refs/heads/main | 2048 MiB |' "$WORK/summary.md"; then
    echo "ok   the summary names each entry, its owner and its size"
  else
    echo "FAIL the summary does not name the macOS entry"
    sed 's/^/    /' "$WORK/summary.md"
    failures=$((failures + 1))
  fi

  cache_listing "$linux" "$stale" "$mac" > "$list"
  expect "a superseded entry saved before the run warns with the command that deletes it" 0 \
    "::warning::v1-rust-tests-tests-Linux-x64-6349a2b8-3f989aba \(2048 MiB, id 12\) is a superseded entry of v1-rust-tests-tests- .*gh cache delete 12 --repo owner/paneflow" \
    "${call[@]}" "$check" "${prefixes[@]}"
  expect "the result counts the superseded entries" 0 "with 1 superseded entry\(ies\) left for the next prune" "${call[@]}" "$check" "${prefixes[@]}"

  cache_listing "$concurrent" "$linux" "$mac" > "$list"
  expect "an older entry saved by a concurrent run after the start is reported, not warned" 0 \
    "v1-rust-tests-tests-Linux-x64-6349a2b8-3d5712fd \(2048 MiB\) is an older entry of v1-rust-tests-tests- that a concurrent run saved at 2026-12-08T13:24:18" \
    "${call[@]}" "$check" "${prefixes[@]}"

  cache_listing "$linux" "$stale" "$mac" "$concurrent" "$(cache_entry 51 "$main" v1-rust-other-other-Linux-x64-1-2 2026-12-08T03:17:00.000Z 1610612736)" > "$list"
  expect "a cache exactly at its budget passes" 0 "holds 5 entry\(ies\), 9728 MiB of its 10 GiB limit" \
    "${call[@]}" "$check" "${prefixes[@]}"
  cache_listing "$linux" "$stale" "$mac" "$concurrent" "$(cache_entry 51 "$main" v1-rust-other-other-Linux-x64-1-2 2026-12-08T03:17:00.000Z $((2 * gib)))" > "$list"
  expect "ten GiB of entries is over a budget of 9728 MiB" 1 "the Actions cache holds 10240 MiB, above its budget of 9728 MiB\. Past the 10 GiB limit" \
    "${call[@]}" "$check" "${prefixes[@]}"

  cache_listing "$linux" "$mac" > "$list"
  printf '{"max_cache_size_gb":20}\n' > "$limit"
  expect "a raised limit raises the budget" 0 "of its 20 GiB limit; the budget is 19968 MiB" "${call[@]}" "$check" "${prefixes[@]}"
  printf '{"message":"Not Found"}\n' > "$limit"
  expect "a limit that is not a number fails" 1 "the cache storage limit of owner/paneflow reads 'null'" "${call[@]}" "$check" "${prefixes[@]}"
  expect "an unreadable limit fails" 1 "could not read the Actions cache of owner/paneflow \(gh api repos/owner/paneflow/actions/cache/storage-limit\)" \
    "${call[@]}" FAKE_CACHE_LIMIT="$WORK/absent-limit.json" "$check" "${prefixes[@]}"
  expect "a forbidden limit with no declaration fails" 1 "could not read the Actions cache of owner/paneflow .*HTTP 403" \
    "${call[@]}" FAKE_CACHE_LIMIT_FORBIDDEN=1 "$check" "${prefixes[@]}"
  expect "a forbidden limit falls back to the declared one" 0 "of its 20 GiB limit; the budget is 19968 MiB" \
    "${call[@]}" FAKE_CACHE_LIMIT_FORBIDDEN=1 ACTIONS_CACHE_LIMIT_GB=20 "$check" "${prefixes[@]}"
  expect "the fallback names its source and the refusal" 0 "the limit comes from ACTIONS_CACHE_LIMIT_GB, since gh api cannot read .*HTTP 403" \
    "${call[@]}" FAKE_CACHE_LIMIT_FORBIDDEN=1 ACTIONS_CACHE_LIMIT_GB=20 "$check" "${prefixes[@]}"
  expect "a declared limit that is not a number is refused" 2 "ACTIONS_CACHE_LIMIT_GB reads '20GB'" \
    "${call[@]}" ACTIONS_CACHE_LIMIT_GB=20GB "$check" "${prefixes[@]}"
  printf '{"max_cache_size_gb":10}\n' > "$limit"
  expect "a readable limit wins over the declared one" 0 "of its 10 GiB limit; the budget is 9728 MiB" \
    "${call[@]}" ACTIONS_CACHE_LIMIT_GB=20 "$check" "${prefixes[@]}"
  expect "a declaration that differs from the setting warns" 0 "::warning::the Actions settings of owner/paneflow set a cache limit of 10 GiB, but ACTIONS_CACHE_LIMIT_GB declares 20" \
    "${call[@]}" ACTIONS_CACHE_LIMIT_GB=20 "$check" "${prefixes[@]}"
  expect "a readable limit names the settings as its source" 0 "the limit comes from the Actions settings of the repository" \
    "${call[@]}" "$check" "${prefixes[@]}"
  expect "an unreadable listing fails" 1 "could not read the Actions cache of owner/paneflow" \
    "${call[@]}" FAKE_CACHE_LIST="$WORK/absent-list.json" "$check" "${prefixes[@]}"
  expect "no prefix is a usage error" 2 "usage: check-actions-cache\.sh" "${call[@]}" "$check"
  expect "a prefix without its trailing dash is refused" 2 "must end with '-'" "${call[@]}" "$check" v1-rust-tests-tests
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

crate_licenses_metadata() {
  local dir="$1" extra="$2"
  jq -n --arg dir "$dir" --argjson extra "$extra" '
    def pkg($name; $license; $authors): {id: "\($name) 1.0.0", name: $name, version: "1.0.0", license: $license, authors: $authors, manifest_path: "\($dir)/\($name)/Cargo.toml"};
    def normal($id): {pkg: $id, dep_kinds: [{kind: null}]};
    def dev($id): {pkg: $id, dep_kinds: [{kind: "dev"}]};
    ([pkg("paneflow-app"; "GPL-3.0-or-later"; []), pkg("paneflow-server"; "GPL-3.0-or-later"; []),
      pkg("paneflow-cli"; "GPL-3.0-or-later"; []),
      pkg("paneflow-shim"; "GPL-3.0-or-later"; []), pkg("paneflow-ai-hook"; "GPL-3.0-or-later"; []),
      pkg("paneflow-resume"; "GPL-3.0-or-later"; []), pkg("paneflow-config"; "GPL-3.0-or-later"; []),
      pkg("paneflow-relay"; "GPL-3.0-or-later"; [])]) as $members
    | {
        workspace_members: [$members[].id],
        packages: ($members + [pkg("alpha"; "MIT"; []), pkg("alpha-twin"; "MIT"; []),
          pkg("beta"; "MIT OR Apache-2.0"; ["Beta Author <beta@example.com>"]),
          pkg("gamma"; "Apache-2.0"; []), pkg("devonly"; "MIT"; []), pkg("delta"; "GPL-2.0-only"; []),
          pkg("epsilon"; "MIT OR Apache-2.0"; ["Epsilon Author"]), pkg("zeta"; "BSD-3-Clause"; [])]),
        resolve: {nodes: [
          {id: "paneflow-app 1.0.0", deps: ([normal("paneflow-config 1.0.0"), normal("alpha 1.0.0"), dev("devonly 1.0.0")] + (if $extra then [normal("delta 1.0.0")] else [] end))},
          {id: "paneflow-server 1.0.0", deps: [normal("alpha-twin 1.0.0")]},
          {id: "paneflow-cli 1.0.0", deps: [normal("paneflow-config 1.0.0")]},
          {id: "paneflow-shim 1.0.0", deps: [normal("beta 1.0.0")]},
          {id: "paneflow-ai-hook 1.0.0", deps: [normal("gamma 1.0.0")]},
          {id: "paneflow-resume 1.0.0", deps: [normal("paneflow-config 1.0.0")]},
          {id: "paneflow-config 1.0.0", deps: []},
          {id: "paneflow-relay 1.0.0", deps: [normal("epsilon 1.0.0"), normal("zeta 1.0.0")]},
          {id: "epsilon 1.0.0", deps: []}, {id: "zeta 1.0.0", deps: []},
          {id: "alpha 1.0.0", deps: []}, {id: "alpha-twin 1.0.0", deps: []},
          {id: "beta 1.0.0", deps: []}, {id: "gamma 1.0.0", deps: []},
          {id: "devonly 1.0.0", deps: []}, {id: "delta 1.0.0", deps: []}
        ]}
      }'
}

crate_licenses_cases() {
  local dir="$WORK/crate-licenses" out
  mkdir -p "$dir/alpha" "$dir/alpha-twin" "$dir/beta" "$dir/gamma" "$dir/devonly" "$dir/delta" "$dir/epsilon" "$dir/zeta" "$dir/paneflow-config"
  printf 'MIT License\n\nCopyright (c) Alpha\n' > "$dir/alpha/LICENSE"
  cp "$dir/alpha/LICENSE" "$dir/alpha-twin/LICENSE-MIT"
  printf 'MIT License\n\nCopyright (c) Dev only\n' > "$dir/devonly/LICENSE"
  printf 'Copyright (c) Borrowed code\n' > "$dir/epsilon/LICENSE-BSD3"
  printf 'Copyright (c) Zeta\n' > "$dir/zeta/LICENSE-BSD"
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

  local relay="$dir/relay.md"
  expect "the relay has a crate license notice of its own" 0 "2 crates, 3 license texts" \
    "$ROOT/scripts/generate-crate-licenses.sh" x86_64-unknown-linux-gnu "$relay" --relay --metadata "$dir/metadata.json"
  expect "a crate that publishes only a borrowed BSD notice also gets the MIT text it offers" 0 "" \
    grep -Fq 'Used by epsilon 1.0.0 (`MIT text, only a BSD notice published`).' "$relay"
  expect "a crate under a BSD license keeps its own notice alone" 1 "" \
    grep -Fq 'zeta 1.0.0 (`MIT' "$relay"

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
  expect "the relay package refuses to ship without a notice of its own" 1 "RELAY_CRATE_LICENSES.md is missing" \
    "$repo/scripts/require-crate-licenses.sh" x86_64-unknown-linux-gnu --relay
}

vendored_repo() {
  local dir="$WORK/vendored/$1" patch="$2" name="${3:-copied}"
  mkdir -p "$dir/vendor/copy"
  printf '[package]\nname = "%s"\nversion = "1.2.3"\n' "$name" > "$dir/vendor/copy/Cargo.toml"
  printf '[workspace]\n%s\n' "$patch" > "$dir/Cargo.toml"
  touch "$dir/Cargo.lock" "$dir/deny-vendored.toml"
  printf '%s' "$dir"
}

vendored_advisories_cases() {
  local bin="$WORK/vendored-bin"
  mkdir -p "$bin"
  printf '#!/usr/bin/env bash\ncat "$3"\nexit "${FAKE_DENY_STATUS:-0}"\n' > "$bin/cargo"
  chmod +x "$bin/cargo"
  local check=(env PATH="$bin:$PATH" "$ROOT/scripts/check-vendored-advisories.sh")
  local entry='copied = { path = "vendor/copy" }' dir index
  local audited='^copied = "=1\.2\.3"$' refused='vendor/copy: no advisory check knows where copied 1\.2\.3 comes from'

  dir="$(vendored_repo crates-io "[patch.crates-io]
$entry")"
  expect "a crate vendored from crates.io is audited at its published version" 0 "$audited" "${check[@]}" "$dir"
  expect "an advisory against a vendored crate fails" 1 "" env FAKE_DENY_STATUS=1 "${check[@]}" "$dir"
  dir="$(vendored_repo both "[patch.crates-io]
$entry
[patch.\"https://github.com/zed-industries/gpui\"]
$entry")"
  expect "a copy that replaces both crates.io and a Git source is audited" 0 "$audited" "${check[@]}" "$dir"
  for index in https://github.com/rust-lang/crates.io-index{,/,.git,.git/} https://GitHub.com/rust-lang/crates.io-index; do
    dir="$(vendored_repo index "[patch.\"$index\"]
$entry")"
    expect "a crate vendored under $index is audited" 0 "$audited" "${check[@]}" "$dir"
  done
  dir="$(vendored_repo git "[patch.\"https://github.com/zed-industries/gpui\"]
gpui_platform_linux = { path = \"vendor/copy\" }" gpui_platform_linux)"
  expect "a known copy from Git is listed as not audited" 0 "vendor/copy: NOT audited, gpui_platform_linux 1\.2\.3 is copied from Git" "${check[@]}" "$dir"
  dir="$(vendored_repo known-url "[patch.\"https://github.com/zed-industries/gpui\"]
$entry")"
  expect "an unknown crate under a known Git repository fails" 1 "$refused" "${check[@]}" "$dir"
  dir="$(vendored_repo unknown-git "[patch.\"https://example.com/upstream\"]
$entry")"
  expect "a crate vendored from an unknown Git repository fails" 1 "$refused" "${check[@]}" "$dir"
  dir="$(vendored_repo undeclared "")"
  expect "a vendored crate without a declared origin fails" 1 "$refused" "${check[@]}" "$dir"
  dir="$(vendored_repo registry "[patch.elsewhere]
$entry")"
  expect "a crate vendored from another registry fails" 1 "$refused" "${check[@]}" "$dir"
}

test_slice() {
  local dir="$1" slice="$2" name
  shift 2
  mkdir -p "$dir/windows-tests-results-$slice"
  {
    printf '<testsuites name="nextest-run" tests="%s" failures="0" errors="0" time="1.5">' "$(($# + 1))"
    printf '<testsuite name="@setup-script:temporary-folder" tests="1" failures="0" errors="0"><testcase name="temporary-folder"/></testsuite>'
    printf '<testsuite name="crate::integration" tests="%s" failures="0" errors="0">' "$#"
    for name in "$@"; do
      printf '<testcase name="%s" classname="crate::integration" time="0.5"/>' "$name"
    done
    printf '</testsuite></testsuites>'
  } > "$dir/windows-tests-results-$slice/junit.xml"
}

test_slices_cases() {
  local merge="$ROOT/scripts/merge-test-slices.sh"
  local dir="$WORK/test-slices"
  mkdir -p "$dir/whole/windows-tests-list"
  jq -n '{"rust-suites": {"crate::integration": {testcases: {
    first: {ignored: false, "filter-match": {status: "matches"}},
    second: {ignored: false, "filter-match": {status: "matches"}},
    third: {ignored: false, "filter-match": {status: "matches"}},
    left_out: {ignored: true, "filter-match": {status: "mismatch", reason: "ignored"}}
  }}}}' > "$dir/whole/windows-tests-list/tests.json"
  cp -R "$dir/whole" "$dir/short"
  cp -R "$dir/whole" "$dir/twice"
  cp -R "$dir/whole" "$dir/silent"
  test_slice "$dir/whole" 1 first third
  test_slice "$dir/whole" 2 second
  test_slice "$dir/short" 1 first third
  test_slice "$dir/twice" 1 first third
  test_slice "$dir/twice" 2 first second
  test_slice "$dir/unlisted" 1 first

  expect "slices that play the whole list pass" 0 "every one of the 3 listed tests ran in exactly one of 2 slices" \
    "$merge" windows-tests "$dir/whole" "$dir/whole-merged"
  expect "the merged report counts the tests of every slice" 0 "nextest report: 5 tests, 0 failed" \
    "$ROOT/scripts/ci-test-report.sh" "$dir/whole-merged/junit.xml"
  expect "the merged report holds one suite for each test binary" 0 "^1$" \
    grep -o -c '<testsuite name="crate::integration"' "$dir/whole-merged/junit.xml"
  expect "a slice without a report names the tests nobody played" 1 "1 test\(s\) of the list ran in no slice:%0Acrate::integration second" \
    "$merge" windows-tests "$dir/short" "$dir/short-merged"
  expect "the results of the other slices stay published" 0 "" \
    grep -Fq 'name="third"' "$dir/short-merged/junit.xml"
  expect "the full test list is published when a slice is lost" 0 "" \
    grep -Fq '"second"' "$dir/short-merged/tests.json"
  expect "a test played by two slices fails" 1 "1 test\(s\) ran in more than one slice:%0Acrate::integration first" \
    "$merge" windows-tests "$dir/twice" "$dir/twice-merged"
  expect "a list without any report fails" 1 "no slice left a report" \
    "$merge" windows-tests "$dir/silent" "$dir/silent-merged"
  expect "reports without a list fail" 1 "left no list of tests" \
    "$merge" windows-tests "$dir/unlisted" "$dir/unlisted-merged"
  expect "the slices of another platform do not count" 1 "no slice left a report" \
    "$merge" macos-tests "$dir/whole" "$dir/other-merged"
}

required_jobs_cases() {
  local check="$ROOT/scripts/require-jobs-success.sh"
  expect "a platform check whose jobs all succeeded passes" 0 "\* macos_tests: success" \
    env JOBS='{"orchestrate":{"result":"success","outputs":{"rust":"true"}},"macos_tests":{"result":"success","outputs":{}}}' "$check"
  local result
  for result in failure cancelled skipped; do
    expect "a platform check with a $result job fails" 1 "::error::macos_tests is $result, so this check is incomplete" \
      env JOBS="{\"macos_tests\":{\"result\":\"$result\"},\"macos_release\":{\"result\":\"success\"}}" "$check"
  done
  expect "a final check accepts a job that had nothing to do" 0 "\* test-macos: skipped" \
    env JOBS='{"detect-changes":{"result":"success"},"test-macos":{"result":"skipped"}}' "$check" --allow-skipped
  for result in failure cancelled; do
    expect "a final check with a $result job fails" 1 "::error::test-macos is $result, so this check is incomplete" \
      env JOBS="{\"detect-changes\":{\"result\":\"success\"},\"test-macos\":{\"result\":\"$result\"}}" "$check" --allow-skipped
  done
  expect "a platform check that names no job fails" 2 "JOBS must hold the needs context" env JOBS='{}' "$check"
  expect "a platform check without its jobs fails" 2 "JOBS must hold the needs context" env JOBS= "$check"
}

bwrap_cases() {
  local bin="$WORK/bwrap-bin"
  mkdir -p "$bin"
  printf '#!/usr/bin/env bash\necho "${FAKE_RESTRICTION:?}"\n' > "$bin/sysctl"
  printf '#!/usr/bin/env bash\n[ -z "${FAKE_REFUSAL:-}" ] || { echo "$FAKE_REFUSAL" >&2; exit 1; }\n' > "$bin/bwrap"
  chmod +x "$bin/sysctl" "$bin/bwrap"
  expect "a runner that lets bwrap create user namespaces passes" 0 "bwrap can create user namespaces" \
    env PATH="$bin:$PATH" FAKE_RESTRICTION=0 "$ROOT/scripts/allow-bwrap.sh"
  expect "a runner whose bwrap is refused fails with its reason" 1 "the test of a full disk would fail: bwrap: setting up uid map: Permission denied" \
    env PATH="$bin:$PATH" FAKE_RESTRICTION=0 FAKE_REFUSAL="bwrap: setting up uid map: Permission denied" "$ROOT/scripts/allow-bwrap.sh"
}

ci_verdict_checks() {
  local windows="$1" arm="${2:-success}" id name conclusion
  for id in lint-linux test-linux test-linux-aarch64 test-macos build-macos test-windows build-windows audit-dependencies; do
    name="$(awk -v id="  $id:" '{ sub(/\r$/, "") } $0 == id { found = 1 } found && /^    name: / { sub(/^    name: /, ""); print; exit }' "$ROOT/.github/workflows/test.yml")"
    case "$id" in
      test-windows) conclusion="$windows" ;;
      test-linux-aarch64) conclusion="$arm" ;;
      *) conclusion=success ;;
    esac
    jq -n --arg name "$name" --arg conclusion "$conclusion" \
      '{name: $name, status: "completed", conclusion: $conclusion, completed_at: "2026-12-08T13:00:00Z",
        html_url: "https://github.com/owner/paneflow/actions/runs/78/job/5"}'
  done | jq -s '{check_runs: .}'
}

ci_verdict_cases() {
  local bin="$WORK/ci-verdict-bin" checks="$WORK/ci-verdict-checks.json" run="$WORK/ci-verdict-run.json"
  local full_runs="$WORK/ci-verdict-full-runs.json"
  mkdir -p "$bin"
  cat > "$bin/gh" <<'EOF'
#!/usr/bin/env bash
document="$FAKE_CHECKS"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --jq) filter="$2"; shift ;;
    */actions/runs/*) document="$FAKE_RUN" ;;
    */workflows/test.yml/runs*) document="$FAKE_FULL_RUNS" ;;
  esac
  shift
done
[ -f "$document" ] || { echo "gh: Resource not accessible by integration (HTTP 403)" >&2; exit 1; }
jq -r "$filter" "$document"
EOF
  chmod +x "$bin/gh"
  local call=(env PATH="$bin:$PATH" GITHUB_REPOSITORY=owner/paneflow FAKE_CHECKS="$checks" FAKE_RUN="$run" FAKE_FULL_RUNS="$full_runs"
    CI_VERDICT_TIMEOUT_SECONDS=0 "$ROOT/scripts/require-ci-verdict.sh" "$FAKE_COMMIT" main)
  local failed="Required job Test Windows was failure"

  ci_verdict_checks success > "$checks"
  expect "a commit with every required job green passes" 0 "every required Test job is success" "${call[@]}"
  ci_verdict_checks failure > "$checks"
  expect "a failed job fails when its run cannot be read" 1 "$failed" "${call[@]}"
  printf '{"status":"completed","run_started_at":"2026-12-08T14:00:00Z"}\n' > "$run"
  expect "a failure that the next attempt left in place fails" 1 "$failed" "${call[@]}"
  printf '{"status":"in_progress","run_started_at":"2026-12-08T12:00:00Z"}\n' > "$run"
  expect "a failure of the attempt still running fails at once" 1 "$failed" "${call[@]}"
  printf '{"status":"in_progress","run_started_at":"2026-12-08T14:00:00Z"}\n' > "$run"
  expect "a failure that a new attempt is replacing is waited for" 1 "Waiting for Test on $FAKE_COMMIT: 7 of 8 required jobs done" "${call[@]}"

  local skipped="Required job Test Linux aarch64 was skipped"
  printf '{"status":"completed","run_started_at":"2026-12-08T12:00:00Z"}\n' > "$run"
  ci_verdict_checks success skipped > "$checks"
  expect "a job that no full run covers fails" 1 "$skipped" "${call[@]}"
  printf '{"workflow_runs":[{"event":"push","status":"in_progress"},{"event":"workflow_dispatch","status":"completed"}]}\n' > "$full_runs"
  expect "a skipped job is not waited for without an unfinished full run" 1 "$skipped" "${call[@]}"
  printf '{"workflow_runs":[{"event":"workflow_dispatch","status":"queued"}]}\n' > "$full_runs"
  expect "a skipped job waits for the full run that includes it" 1 "Waiting for Test on $FAKE_COMMIT: 7 of 8 required jobs done" "${call[@]}"
  { ci_verdict_checks success; ci_verdict_checks success skipped | jq '.check_runs[].completed_at = "2026-12-08T15:00:00Z"'; } |
    jq -s '{check_runs: (map(.check_runs) | add)}' > "$checks"
  expect "a job skipped after a full run ran it keeps its result" 0 "every required Test job is success" "${call[@]}"
}

check_workflows_cases
action_pin_cases
source_hygiene_cases
release_signature_cases
render_cask_cases
published_stream_cases
release_publication_cases
candidate_manifest_cases
filter_coverage_cases
glibc_floor_cases
release_staging_cases
updater_asset_cases
server_install_cases
signing_detection_cases
release_tag_cases
libghostty_archive_cases
retry_cases
rust_cache_prune_cases
cache_budget_cases
powershell_retry_cases
crate_licenses_cases
vendored_advisories_cases
test_slices_cases
required_jobs_cases
bwrap_cases
ci_verdict_cases

if [ "$failures" -ne 0 ]; then
  echo "::error::$failures of $cases CI script case(s) failed"
  exit 1
fi
echo "$cases CI script case(s) passed"
