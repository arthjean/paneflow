#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
Usage: benchmarks/worker.sh [--help]

Runs the server benchmark under the gates profile and writes
benchmarks/results/server-<stamp>-<sha>.json. Each scenario reports median,
p95, and maximum over two runs of 1,000 requests. The suite measures
system.ping on /api/control, client.key to PTY echo, and layout.apply to
the updated workspace view. Median drift above 10% triggers a retry.
No budget is gated.

Environment:
  PANEFLOW_BENCH_OUT    Result file the suite writes. Set by this script.
  PANEFLOW_BENCH_SHA    Short commit the result records. Set by this script.
  PANEFLOW_BENCH_DIRTY  Whether the tracked worktree is dirty.
  PANEFLOW_BENCH_STAMP  UTC stamp the result records.
USAGE
}

cd "$(dirname "$0")/.."

case "${1:-}" in
  --help | -h)
    usage
    exit 0
    ;;
  "") ;;
  *)
    usage >&2
    exit 2
    ;;
esac

for variable in $(compgen -e | grep '^PANEFLOW_' || true); do
  unset "$variable"
done

sha=$(git rev-parse --short=12 HEAD)
dirty=false
if [ -n "$(git status --porcelain --untracked-files=no)" ]; then
  dirty=true
fi
stamp=$(date -u +%Y%m%dT%H%M%SZ)
mkdir -p benchmarks/results
root=$(pwd)
out="$root/benchmarks/results/server-${stamp}-${sha}.json"

export PANEFLOW_BENCH_OUT="$out"
export PANEFLOW_BENCH_SHA="$sha"
export PANEFLOW_BENCH_DIRTY="$dirty"
export PANEFLOW_BENCH_STAMP="$stamp"

cargo test --profile gates --locked -p paneflow-server --test workspace_view \
  round_trip::server_round_trip_benchmark -- --ignored --exact --nocapture --test-threads=1

if [ ! -s "$out" ]; then
  echo "benchmark produced no result file: $out" >&2
  exit 1
fi
echo "result: $out"
