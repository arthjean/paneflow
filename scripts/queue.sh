#!/usr/bin/env bash
set -uo pipefail

if [ $# -eq 0 ]; then
  echo "usage: bash scripts/queue.sh <command> [argument...]" >&2
  exit 2
fi
[ -z "${PANEFLOW_QUEUE_HELD:-}" ] || exec "$@"

if [ -r "/proc/$$/winpid" ]; then
  windows=1
  self=$(cat "/proc/$$/winpid")
  default_lock="$(cygpath -u "$LOCALAPPDATA")/Temp/paneflow-heavy.lock"
else
  windows=0
  self=$$
  default_lock="$HOME/.cache/paneflow/heavy.lock"
fi
lock=${PANEFLOW_QUEUE_LOCK:-$default_lock}
tickets="$lock.queue"
ticket="$tickets/$(date +%s)-$self"

alive() {
  if [ "$windows" -eq 1 ]; then
    ps -W | awk -v pid="$1" '
      { column = ($1 ~ /^[A-Z]$/) ? 5 : 4 }
      $column == pid && /bash/ { found = 1 }
      END { exit !found }'
  else
    kill -0 "$1" 2>/dev/null
  fi
}

owner() {
  cat "$lock/owner" 2>/dev/null
}

release() {
  local held
  held=$(owner)
  rm -f "$ticket"
  if [ "${held%% *}" = "$self" ]; then rm -rf "$lock"; fi
}

is_first() {
  local other
  for other in "$tickets"/[0-9]*-[0-9]*; do
    [ "$other" != "$ticket" ] || return 0
    alive "${other##*-}" && return 1
    rm -f "$other"
  done
  return 0
}

drop_dead_owner() {
  local held
  held=$(owner)
  [ -n "$held" ] || return
  alive "${held%% *}" && return
  if [ "$(owner)" = "$held" ]; then rm -rf "$lock"; fi
}

mkdir -p "$tickets"
trap release EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
: > "$ticket"

announced=
until is_first && mkdir "$lock" 2>/dev/null; do
  held=$(owner)
  if [ -n "$held" ] && [ "$held" != "$announced" ]; then
    echo "queue: waiting for ${held#* }" >&2
    announced=$held
  fi
  drop_dead_owner
  sleep 2
done
echo "$self $(date +%H:%M:%S) $PWD: $*" > "$lock/owner"
rm -f "$ticket"

jobs=$(($(getconf _NPROCESSORS_ONLN) / 4))
[ "$jobs" -ge 2 ] || jobs=2
export PANEFLOW_QUEUE_HELD=1
export CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-$jobs}"
export NEXTEST_TEST_THREADS="${NEXTEST_TEST_THREADS:-$jobs}"
nice -n 10 "$@"
