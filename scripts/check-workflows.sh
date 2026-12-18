#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
REMOTE_MODE="${CHECK_WORKFLOWS_REMOTE:-auto}"
XTRACE_RE='(^|[[:space:];&|(])(set|bash|sh)([[:space:]]+(-[A-Za-z]+|[+-]o[[:space:]]+[a-z]+))*[[:space:]]+(-[A-Za-z]*x[A-Za-z]*|-o[[:space:]]+xtrace)([[:space:]]|$)'
GHOSTTY_PIN_RE='^[[:space:]]*-?[[:space:]]*GHOSTTY_SHA:[[:space:]]*(.*)$'
RUST_CACHE_RE='^([[:space:]]*)(-[[:space:]]+)?uses:[[:space:]]*Swatinem/rust-cache@'
SAVE_ON_MAIN="save-if:\${{github.ref=='refs/heads/main'}}"
RUNS_ON_RE='^[[:space:]]*(-[[:space:]]+)?runs-on:[[:space:]]*(.*)$'
SECRETS_INHERIT_RE='^[[:space:]]*secrets:[[:space:]]*inherit[[:space:]]*(#.*)?$'
RUNNER_OS_RE='^[[:space:]]*[^#[:space:]].*runner\.os'
MAX_ORCHESTRATOR_LINES=400
CHECKOUT_RE='^[[:space:]]*(-[[:space:]]+)?uses:[[:space:]]*actions/checkout@'
PRUNE_RE='scripts/prune-rust-cache\.sh'
SCRIPT_RE='(^|[^A-Za-z0-9_-])((scripts|benchmarks)/[A-Za-z0-9_./-]*[A-Za-z0-9_-]\.(sh|ps1))($|[^A-Za-z0-9_.-])'

case "$REMOTE_MODE" in
  auto | required | off) ;;
  *) echo "::error::CHECK_WORKFLOWS_REMOTE must be auto, required, or off, not '$REMOTE_MODE'"; exit 2 ;;
esac

if [ "$#" -gt 0 ]; then
  pin_files=("$@")
  trace_files=("$@")
else
  pin_files=("$ROOT"/.github/workflows/*.yml)
  for composite in "$ROOT"/.github/actions/*/action.yml; do
    pin_files+=("$composite")
  done
  trace_files=("${pin_files[@]}")
fi

status=0

relative() {
  printf '%s' "${1#"$ROOT"/}"
}

checked=0
declare -A pin_locations=()
for file in "${pin_files[@]}"; do
  if [ ! -f "$file" ]; then
    echo "::error::$file does not exist"
    status=1
    continue
  fi
  line_number=0
  while IFS= read -r line || [ -n "$line" ]; do
    line_number=$((line_number + 1))
    if ! [[ "$line" =~ ^[[:space:]]*(-[[:space:]]+)?uses:[[:space:]]*(.*)$ ]]; then
      continue
    fi
    reference="${BASH_REMATCH[2]}"
    reference="${reference%%#*}"
    reference="${reference//\"/}"
    reference="${reference//\'/}"
    reference="${reference%"${reference##*[![:space:]]}"}"
    checked=$((checked + 1))
    case "$reference" in
      ./*) continue ;;
    esac
    if ! [[ "$reference" =~ ^([A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+)(/[A-Za-z0-9_./-]+)?@([0-9a-f]{40})$ ]]; then
      echo "::error file=$(relative "$file"),line=$line_number::$(relative "$file"):$line_number: action '$reference' must be pinned to a full commit SHA, with the exact version in a trailing comment (RULES.md R4.5)"
      status=1
      continue
    fi
    object="${BASH_REMATCH[1]}@${BASH_REMATCH[3]}"
    pin_locations["$object"]="${pin_locations[$object]:-} $(relative "$file"):$line_number"
  done < "$file"
done

if [ "$checked" -eq 0 ]; then
  echo "::error::no action reference found, the pin check scanned nothing"
  exit 1
fi

api_status() {
  local output
  if output="$(gh api "$1" --silent 2>&1)"; then
    echo 200
  elif [[ "$output" == *"(HTTP 404)"* ]]; then
    echo 404
  else
    printf 'error %s' "${output//$'\n'/ }"
  fi
}

remote_checked=0
remote_enabled=1
if [ "$REMOTE_MODE" = off ]; then
  remote_enabled=0
elif ! command -v gh >/dev/null; then
  if [ "$REMOTE_MODE" = required ]; then
    echo "::error::CHECK_WORKFLOWS_REMOTE=required but the gh CLI is not installed"
    exit 1
  fi
  remote_enabled=0
elif [ "$REMOTE_MODE" = auto ] && [ -z "${GH_TOKEN:-}${GITHUB_TOKEN:-}" ] && ! gh auth status >/dev/null 2>&1; then
  remote_enabled=0
fi
if ((remote_enabled == 0)); then
  echo "::notice::pinned SHAs not resolved against GitHub (CHECK_WORKFLOWS_REMOTE=$REMOTE_MODE, gh unavailable or unauthenticated); CI runs this check with CHECK_WORKFLOWS_REMOTE=required"
else
  mapfile -t objects < <(printf '%s\n' "${!pin_locations[@]}" | LC_ALL=C sort)
  for object in "${objects[@]}"; do
    [ -n "$object" ] || continue
    repository="${object%@*}"
    sha="${object#*@}"
    read -r -a locations <<< "${pin_locations[$object]}"
    remote_checked=$((remote_checked + 1))
    commit_status="$(api_status "repos/$repository/git/commits/$sha")"
    [ "$commit_status" = 200 ] && continue
    problem=""
    if [ "$commit_status" = 404 ]; then
      if target="$(gh api "repos/$repository/git/tags/$sha" --jq .object.sha 2>/dev/null)" && [ -n "$target" ]; then
        problem="$sha is an annotated tag object, not a commit; pin the commit it points to, $target"
      else
        problem="$sha is not a commit of $repository"
      fi
    else
      problem="could not resolve $sha in $repository: ${commit_status#error }"
    fi
    for location in "${locations[@]}"; do
      echo "::error file=${location%:*},line=${location##*:}::$location: $repository@$problem"
    done
    status=1
  done
fi

traced=0
runner_lines=0
declare -A script_state=()
for file in "${trace_files[@]}"; do
  [ -f "$file" ] || continue
  line_number=0
  while IFS= read -r line || [ -n "$line" ]; do
    line_number=$((line_number + 1))
    line="${line%$'\r'}"
    if [[ "$line" =~ ^[[:space:]]*# ]]; then
      continue
    fi
    if [[ "$line" =~ $XTRACE_RE ]]; then
      echo "::error file=$(relative "$file"),line=$line_number::$(relative "$file"):$line_number: shell xtrace (-x, set -x, set -o xtrace) writes secrets into the public log; use bash -euo pipefail {0}"
      status=1
    fi
    if [[ "$line" =~ $GHOSTTY_PIN_RE ]] && [[ "${BASH_REMATCH[1]}" != '${{'* ]]; then
      echo "::error file=$(relative "$file"),line=$line_number::$(relative "$file"):$line_number: literal GHOSTTY_SHA pin; read source_sha from native/libghostty/manifest.toml through .github/actions/libghostty-manifest"
      status=1
    fi
    rest="$line"
    while [[ "$rest" =~ $SCRIPT_RE ]]; do
      cited="${BASH_REMATCH[2]}"
      rest="${rest#*"$cited"}"
      if [ -z "${script_state[$cited]:-}" ]; then
        if [ -f "$ROOT/$cited" ]; then
          script_state["$cited"]=present
        else
          script_state["$cited"]=absent
        fi
      fi
      if [ "${script_state[$cited]}" = absent ]; then
        echo "::error file=$(relative "$file"),line=$line_number::$(relative "$file"):$line_number: $cited does not exist: $(relative "$file") still calls a script that was removed or renamed"
        status=1
      fi
    done
    if [[ "$line" =~ $RUNS_ON_RE ]]; then
      labels="${BASH_REMATCH[2]%%#*}"
      labels="${labels//[/ }"
      labels="${labels//]/ }"
      labels="${labels//,/ }"
      labels="${labels//\"/ }"
      labels="${labels//\'/ }"
      runner_lines=$((runner_lines + 1))
      for label in $labels; do
        case "$label" in
          ubuntu-22.04 | ubuntu-22.04-arm | macos-14)
            echo "::error file=$(relative "$file"),line=$line_number::$(relative "$file"):$line_number: runner image '$label' is deprecated and GitHub is retiring it; use ubuntu-24.04, ubuntu-24.04-arm or macos-15. A build that needs the Ubuntu 22.04 userland runs in 'container: ubuntu:22.04' on a 24.04 host"
            status=1
            ;;
          *-latest)
            echo "::error file=$(relative "$file"),line=$line_number::$(relative "$file"):$line_number: runner label '$label' floats to whichever image GitHub maps it to; name the image, for example ubuntu-24.04"
            status=1
            ;;
        esac
      done
    fi
  done < "$file"
  traced=$((traced + 1))
done

cache_steps=0
jobs_checked=0
pruned_jobs=0
for file in "${trace_files[@]}"; do
  [ -f "$file" ] || continue
  mapfile -t lines < "$file"
  total=${#lines[@]}
  is_release=0
  is_orchestrator=0
  is_platform=0
  cache_mode_none=0
  case "$(basename "$file")" in
    release.yml)
      is_release=1
      is_orchestrator=1
      ;;
    release-*.yml)
      is_release=1
      is_platform=1
      ;;
  esac
  if ((is_orchestrator == 1 && total > MAX_ORCHESTRATOR_LINES)); then
    echo "::error file=$(relative "$file"),line=$((MAX_ORCHESTRATOR_LINES + 1))::$(relative "$file"):$((MAX_ORCHESTRATOR_LINES + 1)): the release orchestrator holds $total lines, above its cap of $MAX_ORCHESTRATOR_LINES; move the steps into a script or into the workflow of their platform"
    status=1
  fi
  for ((i = 0; i < total; i++)); do
    line="${lines[i]%$'\r'}"
    if [[ "$line" =~ ^cache-mode:[[:space:]]*none[[:space:]]*$ ]]; then
      cache_mode_none=1
    fi
    if [[ "$line" =~ $SECRETS_INHERIT_RE ]]; then
      echo "::error file=$(relative "$file"),line=$((i + 1))::$(relative "$file"):$((i + 1)): 'secrets: inherit' hands every secret of the caller to the called workflow; map the secrets it needs by name"
      status=1
    fi
    if ((is_platform == 1)) && [[ "$line" =~ $RUNNER_OS_RE ]]; then
      echo "::error file=$(relative "$file"),line=$((i + 1))::$(relative "$file"):$((i + 1)): a platform release workflow runs on one platform; move this step to the workflow of its platform instead of testing runner.os"
      status=1
    fi
    if ! [[ "$line" =~ $RUST_CACHE_RE ]]; then
      continue
    fi
    step_indent=${#BASH_REMATCH[1]}
    if [ -z "${BASH_REMATCH[2]}" ]; then
      step_indent=$((step_indent - 2))
    fi
    cache_steps=$((cache_steps + 1))
    if ((is_release == 1)); then
      echo "::error file=$(relative "$file"),line=$((i + 1))::$(relative "$file"):$((i + 1)): a release workflow builds without a cache; remove this Swatinem/rust-cache step"
      status=1
      continue
    fi
    saves_on_main=0
    for ((j = i + 1; j < total; j++)); do
      next="${lines[j]%$'\r'}"
      if [[ "$next" =~ ^[[:space:]]*(#.*)?$ ]]; then
        continue
      fi
      [[ "$next" =~ ^([[:space:]]*) ]]
      if ((${#BASH_REMATCH[1]} <= step_indent)); then
        break
      fi
      if [ "${next//[[:space:]]/}" = "$SAVE_ON_MAIN" ]; then
        saves_on_main=1
        break
      fi
    done
    if ((saves_on_main == 0)); then
      echo "::error file=$(relative "$file"),line=$((i + 1))::$(relative "$file"):$((i + 1)): Swatinem/rust-cache must declare save-if: \${{ github.ref == 'refs/heads/main' }} so that only main writes the cache"
      status=1
    fi
  done
  if ((is_release == 1 && cache_mode_none == 0)); then
    echo "::error file=$(relative "$file"),line=1::$(relative "$file"):1: a release workflow must declare cache-mode: none at the top level"
    status=1
  fi

  in_jobs=0
  job=""
  job_line=0
  job_bounded=0
  close_job() {
    if [ -n "$job" ] && ((job_cache_line > 0)) && ((is_release == 0)); then
      if ((job_pruned == 0)); then
        echo "::error file=$(relative "$file"),line=$job_cache_line::$(relative "$file"):$job_cache_line: job '$job' keeps a Swatinem/rust-cache entry without pruning it; end the job with a step that runs scripts/prune-rust-cache.sh on main, after the cache step, so that a new key replaces the entry it supersedes instead of waiting for GitHub to evict one"
        status=1
      else
        pruned_jobs=$((pruned_jobs + 1))
      fi
    fi
    if [ -n "$job" ] && ((job_bounded == 0)); then
      echo "::error file=$(relative "$file"),line=$job_line::$(relative "$file"):$job_line: job '$job' declares no timeout-minutes; set at most 1.5 times its longest observed run, or 60 for a job with no history (RULES.md R4.5)"
      status=1
    fi
    if [ -n "$job" ]; then
      jobs_checked=$((jobs_checked + 1))
    fi
    job=""
  }
  for ((i = 0; i < total; i++)); do
    line="${lines[i]%$'\r'}"
    if [[ "$line" =~ ^jobs:[[:space:]]*(#.*)?$ ]]; then
      in_jobs=1
      continue
    fi
    if ((in_jobs == 0)); then
      continue
    fi
    if [[ "$line" =~ ^[^[:space:]#] ]]; then
      close_job
      in_jobs=0
      continue
    fi
    if [[ "$line" =~ ^\ \ ([A-Za-z0-9_-]+):(.*)$ ]]; then
      close_job
      job="${BASH_REMATCH[1]}"
      job_line=$((i + 1))
      job_bounded=0
      job_checkout=0
      job_cache_line=0
      job_pruned=0
      if [[ "${BASH_REMATCH[2]}" =~ ^[[:space:]]*\* ]]; then
        job_bounded=1
      fi
      continue
    fi
    if [[ "$line" =~ $CHECKOUT_RE ]]; then
      job_checkout=1
    fi
    if [ -n "$job" ] && [[ "$line" =~ $RUST_CACHE_RE ]]; then
      job_cache_line=$((i + 1))
    fi
    if [ -n "$job" ] && ((job_cache_line > 0)) && ! [[ "$line" =~ ^[[:space:]]*# ]] && [[ "$line" =~ $PRUNE_RE ]]; then
      job_pruned=1
    fi
    if [ -n "$job" ] && ((job_checkout == 0)) && ! [[ "$line" =~ ^[[:space:]]*# ]] && [[ "$line" =~ $SCRIPT_RE ]]; then
      echo "::error file=$(relative "$file"),line=$((i + 1))::$(relative "$file"):$((i + 1)): job '$job' cites ${BASH_REMATCH[2]} before any actions/checkout step, so the script is not on the runner; check out the repository first, a sparse checkout of scripts is enough"
      status=1
    fi
    if [[ "$line" =~ ^\ \ \ \ timeout-minutes:[[:space:]]*[^[:space:]#] ]] || [[ "$line" =~ ^\ \ \ \ uses:[[:space:]] ]]; then
      job_bounded=1
    fi
  done
  close_job
done

contract_error() {
  echo "::error file=$(relative "$1"),line=$2::$(relative "$1"):$2: $3"
  status=1
}

first_line() {
  local found
  found="$(grep -n -F -m 1 -- "$2" "$1" | cut -d: -f1 || true)"
  printf '%s' "${found:-1}"
}

occurrences() {
  local rest="$1" count=0
  while [[ "$rest" == *"$2"* ]]; do
    rest="${rest#*"$2"}"
    count=$((count + 1))
  done
  printf '%s' "$count"
}

offset_of() {
  local prefix="${1%%"$2"*}"
  if [ "$prefix" = "$1" ]; then
    printf '%s' -1
  else
    printf '%s' "${#prefix}"
  fi
}

job_block() {
  tr -d '\r' < "$1" | awk -v header="  $2:" 'found && /^  ([^ ]|$)/ { exit } $0 == header { found = 1 } found { print }'
}

check_perf_gates_job() {
  local file="$1" job tests_pass line
  job="$(job_block "$file" perf_gates)"
  if [ -z "$job" ]; then
    contract_error "$file" 1 "no perf_gates job; the perf gates run on every pull request inside tests_pass (HS061)"
    return
  fi
  line="$(grep -n -x -F '  perf_gates:' <(tr -d '\r' < "$file") | head -n 1 | cut -d: -f1)"
  if [[ "$job" == *"Swatinem/rust-cache"* ]]; then
    contract_error "$file" "$line" "the perf_gates job restores a Swatinem/rust-cache; remove it, the gates build without a cache (HS061)"
  fi
  local required
  for required in "timeout-minutes: 45" "uses: ./.github/actions/fetch-libghostty" "benchmarks/gates.sh" "retention-days: 14"; do
    if [[ "$job" != *"$required"* ]]; then
      contract_error "$file" "$line" "the perf_gates job must contain '$required' (HS061)"
    fi
  done
  tests_pass="$(job_block "$file" tests_pass)"
  line="$(grep -n -x -F '  tests_pass:' <(tr -d '\r' < "$file") | head -n 1 | cut -d: -f1)"
  if [[ "$tests_pass" != *$'\n      - perf_gates\n'* ]]; then
    contract_error "$file" "${line:-1}" "tests_pass must list perf_gates in its needs (HS061)"
  fi
  if [[ "$tests_pass" != *"needs.perf_gates.result"* ]]; then
    contract_error "$file" "${line:-1}" "tests_pass must read needs.perf_gates.result (HS061)"
  fi
}

check_perf_ab_workflow() {
  local file="$1" text required count cache install
  text="$(tr -d '\r' < "$file")"$'\n'
  for required in "src-app/src/terminal/**" "src-app/src/app/**" "crates/paneflow-host/**" "crates/paneflow-serve/**" "crates/paneflow-server/**" "Cargo.lock"; do
    if [[ "$text" != *"      - \"$required\""$'\n'* ]]; then
      contract_error "$file" 1 "the A/B workflow must run on pull requests that touch \"$required\"; list it under paths (HS062)"
    fi
  done
  for required in "  pull_request:" "  schedule:" "  workflow_dispatch:"; do
    if [[ "$text" != *"$required"$'\n'* ]]; then
      contract_error "$file" 1 "the A/B workflow must keep its '${required#  }' trigger (HS062)"
    fi
  done
  if [[ "$text" != *$'permissions:\n  contents: read\n'* ]]; then
    contract_error "$file" 1 "the A/B workflow must declare permissions: contents: read (HS062)"
  fi
  for required in 'prefix-key: "perf-ab-"' "timeout-minutes: 60" 'instructions=$(cat target/perf-ab/instructions-verdict' "benchmarks/ab.sh" "extra-packages: valgrind" 'cargo install gungraun-runner --version "$version" --locked'; do
    if [[ "$text" != *"$required"* ]]; then
      contract_error "$file" 1 "the A/B workflow must contain '$required' (HS062)"
    fi
  done
  if [[ "$text" != *"retention-days: 90"* ]]; then
    contract_error "$file" 1 "the A/B workflow must keep its results for 90 days, so every result.json of the three-week promotion window outlives its count (HS062)"
  fi
  count="$(occurrences "$text" 'PERF_AB_BLOCKING: "false"')"
  if [ "$count" -ne 1 ]; then
    contract_error "$file" "$(first_line "$file" 'PERF_AB_BLOCKING:')" "the real-time verdict stays in shadow behind one workflow variable: PERF_AB_BLOCKING: \"false\" appears $count time(s), expected 1 (HS062)"
  fi
  count="$(occurrences "$text" 'PERF_AB_INSTRUCTIONS_BLOCKING: "true"')"
  if [ "$count" -ne 1 ]; then
    contract_error "$file" "$(first_line "$file" 'PERF_AB_INSTRUCTIONS_BLOCKING:')" "the instruction verdict blocks behind its own workflow variable: PERF_AB_INSTRUCTIONS_BLOCKING: \"true\" appears $count time(s), expected 1 (HS062)"
  fi
  cache="$(offset_of "$text" "Swatinem/rust-cache")"
  install="$(offset_of "$text" "cargo install gungraun-runner")"
  if ! ((cache < install)); then
    contract_error "$file" "$(first_line "$file" "cargo install gungraun-runner")" "the cache restores the installed runner before the install step: put the Swatinem/rust-cache step before 'cargo install gungraun-runner' (HS062)"
  fi
}

contract_files=0
for file in "${trace_files[@]}"; do
  [ -f "$file" ] || continue
  case "$file" in
    */action.yml) continue ;;
  esac
  contract_files=$((contract_files + 1))
  while IFS=: read -r line_number _; do
    contract_error "$file" "$line_number" "a workflow never triggers on pull_request_target, which runs untrusted pull request code with the repository's secrets; use pull_request (HS061)"
  done < <(grep -n -F "pull_request_target" "$file" || true)
  case "$(basename "$file")" in
    run_tests.yml) check_perf_gates_job "$file" ;;
    perf-ab.yml) check_perf_ab_workflow "$file" ;;
    release.yml | release-linux.yml | release-macos.yml | release-windows.yml)
      while IFS=: read -r line_number _; do
        contract_error "$file" "$line_number" "a release workflow names a perf-ab artifact; the A/B results stay out of the release (HS062)"
      done < <(grep -n -F "perf-ab-" "$file" || true)
      ;;
  esac
done
if [ "$#" -eq 0 ]; then
  for required in run_tests.yml perf-ab.yml; do
    if [ ! -f "$ROOT/.github/workflows/$required" ]; then
      echo "::error::.github/workflows/$required is gone; the perf gates and A/B contracts of scripts/check-workflows.sh read it (HS061, HS062)"
      status=1
    fi
  done
fi

if [ "$status" -eq 0 ]; then
  echo "every action in ${#pin_files[@]} file(s) is pinned by SHA ($checked references checked)"
  if ((remote_enabled == 1)); then
    echo "every pinned SHA is a commit of its repository ($remote_checked distinct pin(s) resolved through the GitHub API)"
  fi
  echo "no shell xtrace and no literal GHOSTTY_SHA pin in $traced workflow or composite action file(s)"
  echo "no deprecated or floating runner image in $runner_lines runs-on line(s)"
  echo "every script a workflow or composite action cites exists (${#script_state[@]} script(s)), and no job cites one before its checkout"
  echo "every Swatinem/rust-cache step saves from main only ($cache_steps step(s)), every job that keeps an entry prunes the one it supersedes ($pruned_jobs job(s)), and no release workflow uses a cache"
  echo "the release orchestrator holds at most $MAX_ORCHESTRATOR_LINES lines, no call passes 'secrets: inherit', and no platform release workflow tests runner.os"
  echo "every job declares timeout-minutes ($jobs_checked job(s))"
  echo "no workflow triggers on pull_request_target, and the perf gates and A/B workflow contracts hold ($contract_files workflow file(s))"
fi
exit "$status"
