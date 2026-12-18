#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
root=$(pwd)

mode=gate
case "${1:-}" in
  "") ;;
  --refresh-alloc-baselines) mode=refresh ;;
  *)
    echo "usage: benchmarks/gates.sh [--refresh-alloc-baselines]" >&2
    exit 2
    ;;
esac

for variable in $(compgen -e | grep '^PANEFLOW_' || true); do
  case "$variable" in
    PANEFLOW_PERF_GATES_DIR | PANEFLOW_PERF_GATES_DISPLAY_NUMBER) ;;
    *) unset "$variable" ;;
  esac
done

out="${PANEFLOW_PERF_GATES_DIR:-$root/target/perf-gates}"
mkdir -p "$out"
rm -f "$out"/*.json "$out"/*.log
started=$(date +%s)

export PANEFLOW_BENCH_STAMP
PANEFLOW_BENCH_STAMP=$(date -u +%Y%m%dT%H%M%SZ)
export PANEFLOW_BENCH_SHA
PANEFLOW_BENCH_SHA=$(git rev-parse --short=12 HEAD)
export PANEFLOW_BENCH_DIRTY=false
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  PANEFLOW_BENCH_DIRTY=true
fi

failed_steps=()
run_step() {
  local name=$1
  shift
  echo "== $name"
  set +e
  "$@" 2>&1 | tee "$out/$name.log"
  local status=${PIPESTATUS[0]}
  set -e
  if [ "$status" -ne 0 ]; then
    echo "::error::$name exited with status $status; see $out/$name.log"
    failed_steps+=("$name")
  fi
}

run_suite() {
  local suite=$1 test=$2
  PANEFLOW_BENCH_SKIP_IDLE=1 PANEFLOW_BENCH_OUT="$out/$suite.json" \
    cargo test --profile gates --locked -p paneflow-app --bin paneflow "$test" \
    -- --ignored --exact --nocapture --test-threads=1
}

if [ "$mode" = refresh ] && [ "$PANEFLOW_BENCH_DIRTY" = true ]; then
  echo "the tracked worktree is dirty: commit before refreshing a baseline, so it records a commit that exists. Check with: git status --porcelain --untracked-files=no" >&2
  exit 1
fi

run_step terminal run_suite terminal terminal::perf_bench::terminal_pipeline_benchmark
run_step editor run_suite editor app::diff_dock::code::perf_bench::editor_pipeline_benchmark

if [ "$mode" = refresh ]; then
  for suite in terminal editor; do
    if [ ! -f "$out/$suite.json" ]; then
      echo "the $suite suite wrote no result; no baseline was refreshed" >&2
      exit 1
    fi
  done
  for suite in terminal editor; do
    cp "$out/$suite.json" "benchmarks/$suite-alloc.linux-x86_64.json"
    echo "baseline: benchmarks/$suite-alloc.linux-x86_64.json now points at $PANEFLOW_BENCH_SHA"
  done
  exit 0
fi

run_step hook-burst env TMPDIR=/dev/shm PANEFLOW_GATE_HOOK_BURST_OUT="$out/hook-burst.json" \
  cargo test --profile gates --locked -p paneflow-host --lib \
  host::tests::a_hook_burst_with_slow_durability_loses_nothing_and_never_queues_behind_the_lock \
  -- --exact --nocapture

run_step host-status env PANEFLOW_GATE_HOST_STATUS_OUT="$out/host-status.json" PANEFLOW_GATE_HOST_STATUS_SESSIONS=64 \
  cargo test --profile gates --locked -p paneflow-host --lib \
  host::tests::host_status_bounds_the_memory_reads_of_sixty_four_silent_sessions \
  -- --exact --nocapture

run_step worker-stop env PANEFLOW_GATE_WORKER_STOP_OUT="$out/worker-stop.json" \
  cargo test --profile gates --locked -p paneflow-serve --test worker_follow \
  an_idle_worker_sleeps_until_a_frame_or_deadline_and_ends_promptly_on_shutdown \
  -- --exact --nocapture

run_step status-line env PANEFLOW_GATE_STATUS_LINE_OUT="$out/status-line.json" \
  cargo test --profile gates --locked -p paneflow-ai-hook --test integration \
  the_status_line_relay_exits_zero_when_the_host_is_down_or_silent \
  -- --exact --nocapture

echo "== server round trips"
if ! PANEFLOW_BENCH_OUT="$out/server-round-trip.json" \
  cargo test --profile gates --locked -p paneflow-server --test workspace_view \
  round_trip::server_round_trip_benchmark -- --ignored --exact --nocapture --test-threads=1 \
  >"$out/server-round-trip.log" 2>&1 || [ ! -s "$out/server-round-trip.json" ]; then
  echo "::warning::the server round-trip suite recorded no result; it gates nothing. See $out/server-round-trip.log"
fi
tail -n 3 "$out/server-round-trip.log"

app_exe=$(cargo build --profile gates --locked -p paneflow-app -p paneflow-server --message-format=json-render-diagnostics \
  | { grep -o '"executable":"[^"]*/paneflow"' || true; } | tail -n 1 | sed 's/^"executable":"//; s/"$//')
if [ ! -x "$app_exe" ]; then
  echo "::error::cargo reported no paneflow binary for the gates profile; the startup budgets will fail as missing"
fi
export PANEFLOW_BENCH_EXE="$app_exe"
bin_dir=$(dirname "${app_exe:-$root/target/gates/paneflow}")
harness=$(cargo test --profile gates --locked -p paneflow-server --test persistent_baseline --no-run --message-format=json \
  | grep -o '"executable":"[^"]*persistent_baseline-[^"]*"' | tail -n 1 | sed 's/^"executable":"//; s/"$//')
test -x "$harness"

display_number="${PANEFLOW_PERF_GATES_DISPLAY_NUMBER:-97}"
"${XVFB:-Xvfb}" ":$display_number" -screen 0 1920x1080x24 -nolisten tcp >"$out/xvfb.log" 2>&1 &
xvfb_pid=$!
trap 'kill "$xvfb_pid" 2>/dev/null || true' EXIT
for _ in $(seq 1 100); do
  [ -S "/tmp/.X11-unix/X$display_number" ] && break
  kill -0 "$xvfb_pid" 2>/dev/null || break
  sleep 0.1
done
if [ ! -S "/tmp/.X11-unix/X$display_number" ]; then
  echo "::error::the virtual display :$display_number did not start; the desktop budgets will fail as missing"
  cat "$out/xvfb.log" >&2 || true
fi
export DISPLAY=":$display_number"
unset WAYLAND_DISPLAY
for icd in /usr/share/vulkan/icd.d/lvp_icd.x86_64.json /usr/share/vulkan/icd.d/lvp_icd.json; do
  if [ -f "$icd" ]; then
    export VK_DRIVER_FILES="$icd" VK_ICD_FILENAMES="$icd"
    break
  fi
done
if [ -z "${VK_DRIVER_FILES:-}" ]; then
  echo "::warning::no Mesa lavapipe ICD found; the desktop uses whatever Vulkan adapter the machine has"
fi

run_step startup env PANEFLOW_BENCH_OUT="$out/startup.json" \
  cargo test --profile gates --locked -p paneflow-app --bin paneflow \
  startup_bench::startup_first_frame_benchmark \
  -- --ignored --exact --nocapture --test-threads=1

run_step verifier bash -c 'cd crates/paneflow-host && "$1" gates:: gate_runs:: a_missing_server_is_reported_with_its_startup_error' _ "$harness"

run_step gates env \
  PANEFLOW_PERF_GATES_DIR="$out" \
  PANEFLOW_BENCH_OUT="$out/perf-gates.json" \
  PANEFLOW_BENCH_HOST="$bin_dir/paneflow-server" \
  PANEFLOW_BENCH_FIXTURE="$bin_dir/paneflow-session-fixture" \
  PANEFLOW_BENCH_CONTROLLER="$bin_dir/paneflow" \
  bash -c 'cd crates/paneflow-host && "$1" perf_gates --ignored --exact --nocapture --test-threads=1' _ "$harness"

echo "performance gates finished in $(( $(date +%s) - started )) s; report: $out/perf-gates.json"
if [ "${#failed_steps[@]}" -gt 0 ]; then
  echo "::error::failed steps: ${failed_steps[*]}"
  exit 1
fi
