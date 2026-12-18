#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
root=$(pwd -P)

usage() {
  cat >&2 <<'EOF'
usage: scripts/check-scroll-wayland.sh [--out <dir>]

Builds the debug desktop and paneflow-wayland-inject, starts sway headless
(Vulkan renderer on Mesa lavapipe) on a private XDG_RUNTIME_DIR, runs the
desktop on it as a native Wayland client with an isolated PANEFLOW_HOME and the
scroll input recorder on, then sends real wl_pointer traffic through
zwlr_virtual_pointer_v1: one finger stroke (axis_source finger, axis values,
frames, axis_stop) and three wheel notches (axis_discrete). It requires the
recorder trace to show the stroke as Started, at least one Moved, then Ended,
and every notch as a line delta with phase Moved, and writes report.json under
tasks/evidence/smooth-scroll/<date>-wayland/ (local, untracked evidence).

zwlr_virtual_pointer_v1 has no axis_value120 request: sway derives value120
from axis_discrete, so the value120 arithmetic itself is covered by the unit
tests of paneflow_scroll::wayland_axis only.

  --out <dir>  write the evidence there instead

Exit status: 0 the phases hold, 1 they do not or the desktop did not start,
2 a tool is missing ("sway not installed" when sway is absent).
EOF
}

out=""
while [ $# -gt 0 ]; do
  case "$1" in
    --out) out=${2:?--out needs a directory}; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    *) usage; exit 2 ;;
  esac
done

for variable in $(compgen -e | grep '^PANEFLOW_' || true); do
  unset "$variable"
done

if ! command -v sway >/dev/null 2>&1; then
  echo "::error::sway not installed" >&2
  exit 2
fi
for tool in swaymsg jq; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "::error::$tool is not installed; the Wayland scroll check cannot run" >&2
    exit 2
  fi
done
icd=""
for candidate in /usr/share/vulkan/icd.d/lvp_icd.x86_64.json /usr/share/vulkan/icd.d/lvp_icd.json /usr/share/vulkan/icd.d/lvp_icd.aarch64.json; do
  if [ -f "$candidate" ]; then
    icd=$candidate
    break
  fi
done
if [ -z "$icd" ]; then
  echo "::error::no Mesa lavapipe Vulkan ICD found (mesa-vulkan-drivers); the Wayland scroll check cannot run" >&2
  exit 2
fi

day=$(date -u +%Y-%m-%d)
out=${out:-$root/tasks/evidence/smooth-scroll/$day-wayland}
mkdir -p "$out"
rm -f "$out/report.json"

echo "== building the debug desktop, host and paneflow-wayland-inject"
cargo build --locked -p paneflow-app -p paneflow-server -p paneflow-wayland-inject
target_dir=$(cargo metadata --format-version 1 --no-deps --locked | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
paneflow="$target_dir/debug/paneflow"
inject="$target_dir/debug/paneflow-wayland-inject"

work=$(mktemp -d "${TMPDIR:-/tmp}/paneflow-scroll-wayland.XXXXXX")
home="$work/home"
runtime="$work/runtime"
mkdir -p "$home" "$runtime"
chmod 700 "$runtime"
printf '%s\n' '{"telemetry":{"enabled":false},"terminal":{"cursor_blink":"off"}}' >"$home/paneflow.json"
inputs="$work/inputs.jsonl"
desktop_log="$work/desktop.log"
sway_log="$work/sway.log"
width=1600
height=1000
printf 'output * resolution %sx%s\ndefault_border none\n' "$width" "$height" >"$work/sway.config"

sway_pid=""
desktop_pid=""

pf() {
  env -i HOME="$HOME" PATH="$PATH" LANG="${LANG:-C.UTF-8}" XDG_RUNTIME_DIR="$runtime" \
    PANEFLOW_HOME="$home" "$paneflow" "$@"
}

finish() {
  local status=$?
  for file in "$inputs" "$desktop_log" "$sway_log"; do
    [ -f "$file" ] && cp "$file" "$out/" 2>/dev/null || true
  done
  if [ -n "$desktop_pid" ] && kill -0 "$desktop_pid" 2>/dev/null; then
    kill "$desktop_pid" 2>/dev/null || true
    for _ in $(seq 1 50); do
      kill -0 "$desktop_pid" 2>/dev/null || break
      sleep 0.1
    done
    kill -9 "$desktop_pid" 2>/dev/null || true
  fi
  pf server stop --yes >/dev/null 2>&1 || true
  if [ -n "$sway_pid" ]; then
    kill "$sway_pid" 2>/dev/null || true
  fi
  rm -rf "$work"
  exit "$status"
}
trap finish EXIT

fail() {
  echo "::error::$1" >&2
  for log in "$desktop_log" "$sway_log"; do
    if [ -f "$log" ]; then
      echo "-- $(basename "$log") tail" >&2
      tail -n 30 "$log" >&2 || true
    fi
  done
  rm -f "$out/report.json"
  exit 1
}

echo "== starting sway headless on $runtime"
env -i HOME="$HOME" PATH="$PATH" LANG="${LANG:-C.UTF-8}" XDG_RUNTIME_DIR="$runtime" \
  WLR_BACKENDS=headless WLR_RENDERER=vulkan WLR_LIBINPUT_NO_DEVICES=1 \
  VK_DRIVER_FILES="$icd" VK_ICD_FILENAMES="$icd" \
  sway -c "$work/sway.config" >"$sway_log" 2>&1 &
sway_pid=$!
socket=""
for _ in $(seq 1 100); do
  kill -0 "$sway_pid" 2>/dev/null || fail "sway exited during start"
  socket=$(find "$runtime" -maxdepth 1 -name 'wayland-*' -type s -printf '%f\n' | head -n 1)
  swaysock=$(find "$runtime" -maxdepth 1 -name 'sway-ipc.*.sock' -type s | head -n 1)
  [ -n "$socket" ] && [ -n "$swaysock" ] && break
  sleep 0.1
done
[ -n "$socket" ] && [ -n "$swaysock" ] || fail "sway opened no Wayland socket within 10 s"
inject_on_sway() {
  env -i PATH="$PATH" XDG_RUNTIME_DIR="$runtime" WAYLAND_DISPLAY="$socket" "$inject" "$@"
}
sway_msg() {
  env -i PATH="$PATH" SWAYSOCK="$swaysock" swaymsg "$@"
}

echo "== starting the debug desktop on $socket with home $home"
env -i HOME="$HOME" PATH="$PATH" LANG="${LANG:-C.UTF-8}" XDG_RUNTIME_DIR="$runtime" \
  SHELL=/bin/sh WAYLAND_DISPLAY="$socket" XDG_SESSION_TYPE=wayland \
  VK_DRIVER_FILES="$icd" VK_ICD_FILENAMES="$icd" \
  PANEFLOW_HOME="$home" PANEFLOW_SCROLL_TRACE_OUT="$inputs" \
  PANEFLOW_UPDATE_FEED_URL=http://127.0.0.1:9/fixture.json RUST_LOG=info \
  "$paneflow" >"$desktop_log" 2>&1 &
desktop_pid=$!

window_client=""
for _ in $(seq 1 600); do
  kill -0 "$desktop_pid" 2>/dev/null || fail "the desktop exited before it joined the server"
  if pf server status >/dev/null 2>&1; then
    window_client=$(pf api call client.list --args '{"performs":"counters"}' 2>/dev/null | jq -r --argjson pid "$desktop_pid" '[.clients[] | select(.pid == $pid) | .client_id][0] // empty') || window_client=""
  fi
  [ -n "$window_client" ] && break
  sleep 0.1
done
[ -n "$window_client" ] || fail "client.list named no window of pid $desktop_pid within 60 s"
echo "== window $window_client (pid $desktop_pid) joined the server"

rect=""
for _ in $(seq 1 300); do
  rect=$(sway_msg -t get_tree 2>/dev/null | jq -c --argjson pid "$desktop_pid" \
    '[.. | objects | select(.pid? == $pid and .visible? == true) | .rect] | first // empty')
  [ -n "$rect" ] && break
  sleep 0.1
done
[ -n "$rect" ] || fail "sway shows no visible window of the desktop (pid $desktop_pid)"
x=$(jq -r '(.x + .width / 2) | floor' <<<"$rect")
y=$(jq -r '(.y + .height / 2) | floor' <<<"$rect")
echo "== desktop window $rect; pointer at $x,$y"
sleep 2

echo "== finger stroke"
inject_on_sway finger --at "$x,$y" --extent "$width,$height" --frames 10 --step -6 --interval-ms 12 || fail "the injector could not send the finger stroke"
sleep 1
echo "== wheel notches"
inject_on_sway wheel --at "$x,$y" --extent "$width,$height" --notches 3 --direction -1 --interval-ms 250 || fail "the injector could not send the wheel notches"
sleep 1

[ -s "$inputs" ] || fail "the input recorder wrote nothing: no scroll event reached the desktop"

report=$(jq -s --argjson notches 3 '
  def phases(kind): [.[] | select(.kind == kind) | .phase];
  (phases("pixels")) as $stroke
  | ([.[] | select(.kind == "lines")]) as $wheel
  | {
      stroke_phases: $stroke,
      stroke_ok: (
        ($stroke | length) >= 3
        and $stroke[0] == "started"
        and $stroke[-1] == "ended"
        and (($stroke[1:-1] | length) >= 1)
        and ($stroke[1:-1] | all(. == "moved"))
      ),
      wheel_events: ($wheel | map({dy, phase})),
      wheel_ok: (
        ($wheel | length) == $notches
        and ($wheel | all(.phase == "moved" and .dx == 0 and .dy != 0))
      ),
      value120: "zwlr_virtual_pointer_v1 has no axis_value120 request; sway derives value120 from axis_discrete, and the value120 arithmetic is covered by the paneflow-scroll wayland_axis unit tests only"
    }
  | .pass = (.stroke_ok and .wheel_ok)
' "$inputs")
jq --arg socket "$socket" --arg sway "$(sway --version)" '. + {wayland_display: $socket, compositor: $sway}' <<<"$report" >"$out/report.json"
jq . "$out/report.json"
echo "== value120: zwlr_virtual_pointer_v1 cannot send it; it is covered by US-013's unit tests only"
if [ "$(jq -r '.pass' "$out/report.json")" != true ]; then
  echo "::error::the Wayland scroll phases do not hold; see $out/report.json" >&2
  exit 1
fi
echo "== pass: evidence in $out"
