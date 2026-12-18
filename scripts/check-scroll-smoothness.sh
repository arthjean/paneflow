#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."
root=$(pwd -P)

usage() {
  cat >&2 <<'EOF'
usage: scripts/check-scroll-smoothness.sh [--native-display] [--reduce-motion] [--record-only] [--out <dir>] [--only <regex>] [--policy <name>] [--view <name>] [--idle-seconds <n>] [--keep-running] [--skip-pixels] [--headed-wheel]

Builds the debug desktop, runs it on an Xvfb display with Mesa lavapipe (or on
the machine's own display with --native-display) and an isolated PANEFLOW_HOME,
prints numbered lines into a terminal pane, replays
every trace of the paneflow-scroll suite through client.perform scroll_replay on the window client.list names, scores
the frame probe with scroll-metrics and writes report.json (M1 to M8 per
trace, with the frames that moved and the frames painted off a whole quantum, the measured frame interval and I1, whose window before the suite
starts once the desktop renders at most once in 3 s) under
tasks/evidence/smooth-scroll/<date>/ (local, untracked evidence). The pixel
oracle then reaches one scroll position by two routes (one 6-line wheel notch
moved instantly under reduce_motion, the same notch glided with reduce_motion
off; under the macos policy, whose notches never glide, a 6-line touchpad stroke
resampled instead), requires the probe to show no intermediate frame on the
instant route and at least one on the glided route, captures the display (the
desktop's window with --native-display) at rest after each with agent-desktop
(ImageMagick import, or screencapture on macOS, when agent-desktop cannot
capture, its error code kept as agent-desktop-error.json), once the terminal
scrollbar has held and faded out, and requires 0 differing pixels, counted
exactly per pixel (ImageMagick, or sips and cmp on macOS).

  --native-display  run on the current display instead of Xvfb: macOS, or a Linux
                    X11 or Wayland session. The policy defaults to the platform's own
                    (macos, wayland or x11). On macOS agent-desktop must hold the
                    Accessibility and Screen Recording permissions, or the run stops
                    before it builds and names the app to grant them to
  --reduce-motion   replay the suite with reduce_motion on: every trace must paint no
                    frame off a whole quantum, and a notch moves in one frame as under
                    macos (touchpad strokes are not scored on M2, M3 and M6 then: a
                    whole-row move cannot answer a sub-row delta or follow its rate)
  --record-only     exit 0 once the report is written, even when a target fails (baseline runs)
  --out <dir>       write the evidence there instead
  --only <regex>    replay only the suite traces whose name matches
  --policy <name>   scroll policy of the debug instance: x11 (default on Xvfb, what Xvfb
                    is), wayland, macos or windows (PANEFLOW_SCROLL_POLICY, debug builds
                    only). Under macos and windows the suite also replays strokes followed
                    by an OS momentum tail; under macos a notch must move in one frame
                    (no frame off a whole row, at most one moving frame per notch) and
                    notches are not scored on M2; each trace lists what it leaves unscored;
                    under wayland and x11 each trace gets 2.5 s to settle and a touchpad
                    stroke, which flings, is scored to rest on a whole row at or past what
                    it received (rest rule "beyond")
  --view <name>     the view under the replay: terminal (default), markdown, diff, code,
                    files, settings or shortcuts. Another view than the terminal is opened on
                    a generated git repository (a long markdown file, a 2000-line file whose
                    every line is changed for the diff, 400 files for the tree), starts each
                    trace at its last line and is scored in logical pixels on a whole device
                    pixel
  --idle-seconds n  length of each I1 idle window (default 30)
  --keep-running    leave the instance up after the report, for agent-desktop passes; the
                    script prints its home, display and PIDs and the commands that stop it
  --skip-pixels     do not run the pixel oracle
  --headed-wheel    also send one physical wheel notch with agent-desktop mouse-wheel --headed
                    to the Xvfb display (only with the user's approval of --headed) and require
                    the probe to paint a new terminal position (Xvfb only)

Exit status: 0 every target holds (or --record-only), 1 a target fails or the
desktop did not start on Xvfb with the lavapipe Vulkan adapter or on the native
display (no report is written then), 2 a tool or an agent-desktop permission is
missing or the desktop cannot reload paneflow.json for the pixel oracle.
EOF
}

native_display=false
reduce_motion=false
record_only=false
out=""
only=""
policy=""
view=terminal
idle_seconds=30
keep_running=false
skip_pixels=false
headed_wheel=false
while [ $# -gt 0 ]; do
  case "$1" in
    --native-display) native_display=true; shift ;;
    --reduce-motion) reduce_motion=true; shift ;;
    --record-only) record_only=true; shift ;;
    --out) out=${2:?--out needs a directory}; shift 2 ;;
    --only) only=${2:?--only needs a pattern}; shift 2 ;;
    --policy) policy=${2:?--policy needs a name}; shift 2 ;;
    --view) view=${2:?--view needs a name}; shift 2 ;;
    --idle-seconds) idle_seconds=${2:?--idle-seconds needs a number}; shift 2 ;;
    --keep-running) keep_running=true; shift ;;
    --skip-pixels) skip_pixels=true; shift ;;
    --headed-wheel) headed_wheel=true; shift ;;
    -h | --help) usage; exit 0 ;;
    *) usage; exit 2 ;;
  esac
done
os_name=$(uname -s)
host_display=${DISPLAY:-}
host_wayland_display=${WAYLAND_DISPLAY:-}
host_session_type=${XDG_SESSION_TYPE:-}
if [ -z "$policy" ]; then
  if [ "$native_display" = false ]; then
    policy=x11
  elif [ "$os_name" = Darwin ]; then
    policy=macos
  elif [ -n "$host_wayland_display" ]; then
    policy=wayland
  else
    policy=x11
  fi
fi
if [ "$native_display" = true ] && [ "$headed_wheel" = true ]; then
  echo "::error::--headed-wheel sends a physical notch to the Xvfb display only; run it without --native-display" >&2
  exit 2
fi
if [ "$native_display" = true ] && [ "$os_name" != Darwin ] && [ -z "$host_display" ] && [ -z "$host_wayland_display" ]; then
  echo "::error::--native-display found neither DISPLAY nor WAYLAND_DISPLAY; there is no display to run on" >&2
  exit 1
fi
case "$policy" in
  x11 | wayland | macos | windows) ;;
  *) echo "::error::--policy takes x11, wayland, macos or windows, not $policy" >&2; exit 2 ;;
esac
case "$view" in
  terminal | markdown | diff | code | files | settings | shortcuts) ;;
  *) echo "::error::--view takes terminal, markdown, diff, code, files, settings or shortcuts, not $view" >&2; exit 2 ;;
esac
if [ "$view" != terminal ] && [ "$headed_wheel" = true ]; then
  echo "::error::--headed-wheel checks the terminal pane only; run it without --view" >&2
  exit 2
fi

for variable in $(compgen -e | grep '^PANEFLOW_' || true); do
  unset "$variable"
done
unset WAYLAND_DISPLAY

tools="jq"
[ "$native_display" = false ] && tools="$tools Xvfb"
[ "$view" != terminal ] && tools="$tools git"
[ "$skip_pixels" = false ] && tools="$tools agent-desktop"
[ "$skip_pixels" = false ] && [ "$native_display" = false ] && tools="$tools import"
[ "$skip_pixels" = false ] && [ "$os_name" = Darwin ] && tools="$tools sips cmp screencapture"
[ "$headed_wheel" = true ] && tools="$tools agent-desktop"
for tool in $tools; do
  if ! command -v "$tool" >/dev/null 2>&1; then
    echo "::error::$tool is not installed; the smoothness check cannot run" >&2
    exit 2
  fi
done

launching_app() {
  local pid=$$ command parent
  while [ -n "$pid" ] && [ "$pid" -gt 1 ]; do
    command=$(ps -o comm= -p "$pid" 2>/dev/null) || break
    case "$command" in
      *.app/Contents/*)
        basename "${command%%.app/Contents/*}.app"
        return
        ;;
    esac
    parent=$(ps -o ppid= -p "$pid" 2>/dev/null | tr -d ' ')
    [ "$parent" = "$pid" ] && break
    pid=$parent
  done
  command -v agent-desktop
}

if [ "$skip_pixels" = false ] && [ "$os_name" = Darwin ]; then
  granted=$(agent-desktop permissions 2>&1 || true)
  missing=""
  for permission in accessibility screen_recording; do
    state=$(jq -r --arg permission "$permission" '.data[$permission].state // "unknown"' <<<"$granted" 2>/dev/null || echo unknown)
    if [ "$state" != granted ]; then
      case "$permission" in
        accessibility) missing="$missing Accessibility" ;;
        screen_recording) missing="$missing Screen Recording" ;;
      esac
    fi
  done
  if [ -n "$missing" ]; then
    app=$(launching_app)
    echo "::error::agent-desktop lacks the macOS permission(s):$missing. Grant each to \"$app\" in System Settings > Privacy & Security (the section of the same name), then run the check again; agent-desktop permissions answered: $granted" >&2
    exit 2
  fi
fi

icd=""
if [ "$native_display" = false ]; then
  for candidate in /usr/share/vulkan/icd.d/lvp_icd.x86_64.json /usr/share/vulkan/icd.d/lvp_icd.json /usr/share/vulkan/icd.d/lvp_icd.aarch64.json; do
    if [ -f "$candidate" ]; then
      icd=$candidate
      break
    fi
  done
fi
imagemagick=""
if [ "$skip_pixels" = false ]; then
  for candidate in magick convert; do
    if command -v "$candidate" >/dev/null 2>&1; then
      imagemagick=$candidate
      break
    fi
  done
  if [ -z "$imagemagick" ] && [ "$os_name" != Darwin ]; then
    echo "::error::ImageMagick (magick or convert) is not installed; the pixel oracle cannot run" >&2
    exit 2
  fi
fi

if [ "$native_display" = false ] && [ -z "$icd" ]; then
  echo "::error::no Mesa lavapipe Vulkan ICD found (mesa-vulkan-drivers); the smoothness check cannot run" >&2
  exit 2
fi

day=$(date -u +%Y-%m-%d)
out=${out:-$root/tasks/evidence/smooth-scroll/$day}
mkdir -p "$out"
rm -f "$out/report.json"

echo "== building the debug desktop, host and scroll-metrics"
cargo build --locked -p paneflow-app -p paneflow-server -p paneflow-scroll
target_dir=$(cargo metadata --format-version 1 --no-deps --locked | sed -n 's/.*"target_directory":"\([^"]*\)".*/\1/p')
paneflow="$target_dir/debug/paneflow"
metrics="$target_dir/debug/scroll-metrics"

work=$(mktemp -d "${TMPDIR:-/tmp}/paneflow-scroll-check.XXXXXX")
home="$work/home"
mkdir -p "$home" "$work/suite" "$work/specs"
jq -cn --argjson on "$reduce_motion" '{telemetry: {enabled: false}, terminal: {cursor_blink: "off"}, reduce_motion: $on}' >"$home/paneflow.json"
frames="$work/frames.jsonl"
inputs="$work/inputs.jsonl"
desktop_log="$work/desktop.log"

screen_width=1600
screen_height=1000
display=""
if [ "$native_display" = false ]; then
  for candidate in $(seq 90 140); do
    if [ ! -e "/tmp/.X11-unix/X$candidate" ] && [ ! -e "/tmp/.X$candidate-lock" ]; then
      display=$candidate
      break
    fi
  done
  if [ -z "$display" ]; then
    echo "::error::no free X display number between :90 and :140" >&2
    exit 1
  fi
fi

xvfb_pid=""
desktop_pid=""

base_env=(HOME="$HOME" PATH="$PATH" LANG="${LANG:-C.UTF-8}" XDG_RUNTIME_DIR="${XDG_RUNTIME_DIR:-}")
[ -n "${TMPDIR:-}" ] && base_env+=(TMPDIR="$TMPDIR")
[ -n "${USER:-}" ] && base_env+=(USER="$USER")

pf() {
  env -i "${base_env[@]}" \
    PANEFLOW_HOME="$home" PANEFLOW_IPC_SCRIPTING=1 "$paneflow" "$@"
}

perform_window() {
  local action=$1 args_file=$2 request
  request="$work/perform-$action.json"
  jq -cn --arg client "$window_client" --arg action "$action" --slurpfile args "$args_file" \
    '{client_id: $client, action: $action, args: $args[0], timeout_ms: 30000}' >"$request"
  pf api call client.perform --args "@$request"
}

stop_instance() {
  if [ -n "$desktop_pid" ] && kill -0 "$desktop_pid" 2>/dev/null; then
    kill "$desktop_pid" 2>/dev/null || true
    for _ in $(seq 1 50); do
      kill -0 "$desktop_pid" 2>/dev/null || break
      sleep 0.1
    done
    kill -9 "$desktop_pid" 2>/dev/null || true
  fi
  if [ -d "$home" ]; then
    pf server stop --yes >/dev/null 2>&1 || true
  fi
  if [ -n "$xvfb_pid" ]; then
    kill "$xvfb_pid" 2>/dev/null || true
  fi
}

finish() {
  local status=$?
  for file in "$frames" "$inputs" "$desktop_log" "$work/xvfb.log"; do
    [ -f "$file" ] && cp "$file" "$out/" 2>/dev/null || true
  done
  if [ "$keep_running" = true ] && [ "$status" -eq 0 ]; then
    return
  fi
  stop_instance
  rm -rf "$work"
  exit "$status"
}
trap finish EXIT

fail_start() {
  echo "::error::$1" >&2
  if [ -f "$desktop_log" ]; then
    echo "-- desktop log tail ($desktop_log)" >&2
    tail -n 40 "$desktop_log" >&2 || true
  fi
  if [ -f "$work/xvfb.log" ]; then
    echo "-- Xvfb log" >&2
    tail -n 20 "$work/xvfb.log" >&2 || true
  fi
  rm -f "$out/report.json"
  exit 1
}

display_env=()
if [ "$native_display" = false ]; then
  echo "== starting Xvfb :$display"
  Xvfb ":$display" -screen 0 "${screen_width}x${screen_height}x24" -nolisten tcp >"$work/xvfb.log" 2>&1 &
  xvfb_pid=$!
  for _ in $(seq 1 100); do
    [ -S "/tmp/.X11-unix/X$display" ] && break
    kill -0 "$xvfb_pid" 2>/dev/null || break
    sleep 0.1
  done
  [ -S "/tmp/.X11-unix/X$display" ] || fail_start "the virtual display :$display did not start"
  display_env=(DISPLAY=":$display" VK_DRIVER_FILES="$icd" VK_ICD_FILENAMES="$icd")
  display_name="Xvfb :$display ${screen_width}x${screen_height}x24"
else
  [ -n "$host_display" ] && display_env+=(DISPLAY="$host_display")
  [ -n "$host_wayland_display" ] && display_env+=(WAYLAND_DISPLAY="$host_wayland_display")
  [ -n "$host_session_type" ] && display_env+=(XDG_SESSION_TYPE="$host_session_type")
  display_name="native $os_name display${host_wayland_display:+ $host_wayland_display}${host_display:+ $host_display}"
fi

echo "== starting the debug desktop on the $display_name with home $home"
env -i "${base_env[@]}" SHELL=/bin/sh ${display_env[@]+"${display_env[@]}"} \
  PANEFLOW_HOME="$home" \
  PANEFLOW_IPC_SCRIPTING=1 PANEFLOW_SCROLL_PROBE_OUT="$frames" PANEFLOW_SCROLL_TRACE_OUT="$inputs" \
  PANEFLOW_SCROLL_POLICY="$policy" PANEFLOW_UPDATE_FEED_URL=http://127.0.0.1:9/fixture.json RUST_LOG=info \
  "$paneflow" >"$desktop_log" 2>&1 &
desktop_pid=$!

window_client=""
for _ in $(seq 1 600); do
  kill -0 "$desktop_pid" 2>/dev/null || fail_start "the desktop exited before it joined the server (display or GPU adapter failure?)"
  if pf server status >/dev/null 2>&1; then
    window_client=$(pf api call client.list --args '{"performs":"counters"}' 2>/dev/null | jq -r --argjson pid "$desktop_pid" '[.clients[] | select(.pid == $pid) | .client_id][0] // empty') || window_client=""
  fi
  [ -n "$window_client" ] && break
  sleep 0.1
done
[ -n "$window_client" ] || fail_start "client.list named no window of pid $desktop_pid within 60 s"
echo "== window $window_client (pid $desktop_pid) joined the server"

echo '{}' >"$work/no-args.json"
root_renders() {
  local value
  value=$(perform_window counters "$work/no-args.json" | jq -r '[.. | objects | select(has("root_renders")) | .root_renders][0] | if type == "number" then . else (.value // .count // .total) end')
  if ! [[ "$value" =~ ^[0-9]+$ ]]; then
    echo "::error::client.perform counters returned no root_renders count ($value)" >&2
    exit 1
  fi
  echo "$value"
}

if [ "$native_display" = false ]; then
  adapter=$(grep -o 'Selected GPU adapter: .*' "$desktop_log" | tail -n 1 || true)
  case "$adapter" in
    *"(Vulkan)") ;;
    "") fail_start "the desktop log names no selected GPU adapter, so the Vulkan adapter is unproven" ;;
    *) fail_start "the Vulkan adapter did not start; wgpu fell back to: ${adapter#Selected GPU adapter: }" ;;
  esac
  echo "== ${adapter}"
else
  painted=false
  for _ in $(seq 1 300); do
    kill -0 "$desktop_pid" 2>/dev/null || fail_start "the desktop exited before it painted on the $display_name"
    if [ "$(root_renders 2>/dev/null || echo 0)" -gt 0 ]; then
      painted=true
      break
    fi
    sleep 0.1
  done
  [ "$painted" = true ] || fail_start "the window joined the server but painted no frame on the $display_name within 30 s; the display cannot be opened"
  adapter="native display: the desktop painted on the $display_name"
  echo "== ${adapter}"
fi

fixture="$work/fixture"
make_fixture() {
  mkdir -p "$fixture"
  awk 'BEGIN { print "# Scroll fixture"; for (i = 1; i <= 400; i++) printf "\nParagraph %d of the scroll fixture.\n", i }' >"$fixture/doc.md"
  awk 'BEGIN { for (i = 1; i <= 2000; i++) printf "fixture line %d\n", i }' >"$fixture/code.txt"
  cp "$fixture/code.txt" "$fixture/diffed.txt"
  for i in $(seq -w 1 400); do
    : >"$fixture/file-$i.txt"
  done
  git -C "$fixture" init -q
  git -C "$fixture" add -A
  git -C "$fixture" -c user.name=fixture -c user.email=fixture@example.invalid commit -q -m fixture
  awk '{ print $0 " changed" }' "$fixture/code.txt" >"$fixture/diffed.txt"
}
workspace_cwd=$work
view_open=""
if [ "$view" != terminal ]; then
  make_fixture
  workspace_cwd=$fixture
  case "$view" in
    markdown) view_open="$fixture/doc.md" ;;
    code) view_open="$fixture/code.txt" ;;
    diff) view_open="$fixture" ;;
    settings) view_open=agents ;;
  esac
fi

created=false
for _ in $(seq 1 300); do
  if pf api call workspace.create name=scroll "cwd=$workspace_cwd" >"$work/workspace.json" 2>&1; then
    created=true
    break
  fi
  sleep 0.1
done
[ "$created" = true ] || fail_start "workspace.create failed: $(cat "$work/workspace.json")"
created_index=$(jq -r '.index' "$work/workspace.json")
surface=""
session=""
for _ in $(seq 1 100); do
  workspace_id=$(pf api call workspace.list 2>/dev/null | jq -r --argjson index "$created_index" '[.workspaces[] | select(.index == $index) | .workspace_id][0] // empty')
  if [ -n "$workspace_id" ]; then
    terminal=$(pf api call workspace.view "workspace_id=$workspace_id" 2>/dev/null | jq -c '[.tabs[].panes[].surfaces[] | select(.kind == "terminal" and .session != null)][0] // empty')
    if [ -n "$terminal" ]; then
      surface=$(jq -r '.surface_id' <<<"$terminal")
      session=$(jq -r '.session' <<<"$terminal")
      break
    fi
  fi
  sleep 0.1
done
[ -n "$surface" ] || fail_start "no terminal surface appeared"

suite_flags=()
case "$policy" in macos | windows) suite_flags=(--os-momentum) ;; esac
"$metrics" suite write "$work/suite" ${suite_flags[@]+"${suite_flags[@]}"}
replay_request() {
  jq -c --argjson id "$surface" --arg view "$view" --arg open "$view_open" \
    '{surface_id: $id, from_bottom: true, events: ., view: $view} + (if $open == "" then {} else {open: $open} end)'
}
probe_surface="terminal:$surface"
if [ "$view" != terminal ]; then
  echo "== opening the $view view${view_open:+ on $view_open}"
  replay_request <<<'[]' >"$work/open-request.json"
  opened=$(perform_window scroll_replay "$work/open-request.json" 2>&1) || fail_start "the $view view did not open: $opened"
  probe_surface=$(jq -r '.probe_surface' <<<"$opened")
  view_line_px=$(jq -r '.line_px' <<<"$opened")
  view_travel_px=$("$metrics" suite travel-px --line-px "$view_line_px" ${suite_flags[@]+"${suite_flags[@]}"})
  view_start_px=$(jq -r '.start_px' <<<"$opened")
  if awk -v start="$view_start_px" -v travel="$view_travel_px" 'BEGIN { exit !(start < travel) }'; then
    fail_start "the $view view scrolls ${view_start_px} px, less than the suite's largest travel of ${view_travel_px} px"
  fi
  echo "== $view view: probe surface $probe_surface, ${view_line_px} px a line, ${view_start_px} px of travel"
fi
travel_px=$("$metrics" suite travel-px --line-px 10 ${suite_flags[@]+"${suite_flags[@]}"})
travel_rows=$(( (${travel_px%.*} + 9) / 10 ))
lines=$(( 2 * travel_rows + 100 ))
[ "$view" != terminal ] && lines=0
if [ "$view" = terminal ]; then
echo "== printing $lines numbered lines into surface $surface (largest suite travel: $travel_rows rows or fewer)"
pf api call surface.send_text --args "$(jq -cn --arg session "$session" --arg text "i=1; while [ \$i -le $lines ]; do echo \"scroll line \$i\"; i=\$((i+1)); done" '{session: $session, text: $text, submit: true}')" >/dev/null
printed=false
for _ in $(seq 1 300); do
  if pf api call surface.read --args "{\"session\":\"$session\",\"lines\":5,\"fenced\":false}" 2>/dev/null | jq -e --arg last "scroll line $lines" '.text | contains($last)' >/dev/null; then
    printed=true
    break
  fi
  sleep 0.1
done
[ "$printed" = true ] || fail_start "the numbered lines never reached surface $surface"
fi
sleep 1

idle_window() {
  local before after
  before=$(root_renders)
  sleep "$idle_seconds"
  after=$(root_renders)
  echo $(( after - before ))
}

quiet_probe_s=3
quiet_timeout_s=180
wait_until_quiet() {
  local waited=0 before after
  while [ "$waited" -lt "$quiet_timeout_s" ]; do
    before=$(root_renders)
    sleep "$quiet_probe_s"
    after=$(root_renders)
    waited=$(( waited + quiet_probe_s ))
    if [ $(( after - before )) -le 1 ]; then
      echo "$waited"
      return
    fi
  done
  echo "::error::the desktop kept rendering for ${quiet_timeout_s} s after start, so the idle window before the suite cannot be measured" >&2
  exit 1
}

quiet_after_output=5
echo "== waiting until the desktop renders at most once in ${quiet_probe_s} s, then the idle window before the suite (${idle_seconds} s)"
settled_after_s=$(wait_until_quiet)
echo "== quiet after ${settled_after_s} s"
idle_before=$(idle_window)

results="$work/results.jsonl"
: >"$results"
settle_us=800000
case "$policy" in wayland | x11) settle_us=2500000 ;; esac
for trace in "$work"/suite/*.jsonl; do
  name=$(basename "$trace" .jsonl)
  if [ -n "$only" ] && ! [[ "$name" =~ $only ]]; then
    continue
  fi
  request="$work/specs/$name.request.json"
  jq -cs . "$trace" | replay_request >"$request"
  replay=$(perform_window scroll_replay "$request")
  sleep "$(awk -v us="$settle_us" 'BEGIN { printf "%.3f", us / 1000000 }')"
  started=$(jq -r '.started_us' <<<"$replay")
  finished=$(jq -r '.finished_us' <<<"$replay")
  spec="$work/specs/$name.spec.json"
  jq -cn --arg trace "$inputs" --arg surface "$probe_surface" \
    --argjson from "$started" --argjson until "$((finished + settle_us))" \
    '{trace: $trace, surface: $surface, sign: 1, from_us: $from, until_us: $until}' >"$spec"
  if [ "$view" != terminal ]; then
    jq --argjson replay "$replay" '. + {sign: -1, start: $replay.start_px, line_px: $replay.line_px}' "$spec" >"$spec.tmp" && mv "$spec.tmp" "$spec"
  fi
  instant_notch=false
  if [[ "$name" == notch-* ]] && { [ "$policy" = macos ] || [ "$reduce_motion" = true ]; }; then
    instant_notch=true
  fi
  unscored='[]'
  if [ "$instant_notch" = true ]; then
    unscored='["M2"]'
  elif [ "$reduce_motion" = true ]; then
    unscored='["M2", "M3", "M6"]'
  fi
  if [[ "$name" == stroke-* ]]; then
    case "$policy" in
      wayland | x11) stroke_rest=beyond ;;
      *) stroke_rest="" ;;
    esac
    if [ -n "$stroke_rest" ]; then
      jq --arg rest "$stroke_rest" '. + {rest: $rest}' "$spec" >"$spec.tmp" && mv "$spec.tmp" "$spec"
    fi
  fi
  set +e
  verdict=$("$metrics" "$frames" --expect "@$spec")
  status=$?
  set -e
  if [ "$status" -eq 2 ]; then
    echo "::error::scroll-metrics could not score $name" >&2
    exit 1
  fi
  jq -cn --arg name "$name" --argjson replay "$replay" --argjson verdict "$verdict" \
    --argjson unscored "$unscored" --argjson instant_notch "$instant_notch" --argjson reduce_motion "$reduce_motion" \
    '{name: $name, replay: $replay, verdict: $verdict, unscored: $unscored, checks: ({}
      + (if $instant_notch then {notch_in_one_frame: ($verdict.off_quantum_frames == 0 and $verdict.moving_frames <= $verdict.inputs)} else {} end)
      + (if $reduce_motion then {no_intermediate_frame: ($verdict.off_quantum_frames == 0)} else {} end))}
     | .failures = [$verdict.failures[] | select(. as $failure | $unscored | any(. as $metric | $failure | startswith($metric + " ")) | not)]
     | .pass = ((.failures | length) == 0 and ([.checks[]] | all))' >>"$results"
  printf '%-34s pass=%s m1=%s m2=%s m3=%s m4=%s m5=%s m6=%s m7=%s m8=%s moving=%s off_quantum=%s\n' "$name" \
    $(tail -n 1 "$results" | jq -r '[.pass, .verdict.m1, .verdict.m2, .verdict.m3, .verdict.m4, .verdict.m5, .verdict.m6, .verdict.m7, .verdict.m8, .verdict.moving_frames, .verdict.off_quantum_frames] | map(tostring) | .[]')
done

agent_desktop() {
  if [ "$native_display" = true ]; then
    agent-desktop "$@"
  else
    env -u WAYLAND_DISPLAY XDG_SESSION_TYPE=x11 DISPLAY=":$display" agent-desktop "$@"
  fi
}

desktop_window_id() {
  agent_desktop list-windows 2>/dev/null | jq -r --argjson pid "$desktop_pid" \
    '[.data[]? | select(.pid == $pid and .visible)] | max_by(.bounds.width * .bounds.height) | .id // empty' 2>/dev/null || true
}

last_painted() {
  jq -rs --arg surface "terminal:$surface" '[.[] | select(.surface == $surface)] | last | .painted // empty' "$frames"
}

capture_display() {
  local target=$1
  local reply command window=""
  if [ "$native_display" = true ]; then
    window=$(desktop_window_id)
    command="agent-desktop screenshot --window-id ${window:-<no window of pid $desktop_pid>}"
    if [ -n "$window" ] && reply=$(agent_desktop screenshot --window-id "$window" "$target" 2>&1) && [ -s "$target" ]; then
      echo agent-desktop
      return
    fi
  else
    command="agent-desktop screenshot --screen 0"
    if reply=$(agent_desktop screenshot --screen 0 "$target" 2>&1) && [ -s "$target" ]; then
      echo agent-desktop
      return
    fi
  fi
  jq -cn --arg command "$command" --arg reply "${reply:-}" '{command: $command, reply: ($reply | fromjson? // $reply), code: (($reply | fromjson? | .error.code) // null)}' >"$out/agent-desktop-error.json"
  if [ "$native_display" = false ]; then
    DISPLAY=":$display" import -window root "$target"
    echo import
  elif [ "$os_name" = Darwin ] && [ -n "$window" ] && screencapture -x -o -l "${window#w-}" "$target" && [ -s "$target" ]; then
    echo screencapture
  else
    echo "::error::neither agent-desktop nor a fallback could capture the desktop's window ($command)" >&2
    exit 1
  fi
}

count_differing_pixels() {
  local one=$1 two=$2 diff=$3
  if [ -n "$imagemagick" ]; then
    "$imagemagick" "$one" "$two" -alpha off \
      -compose difference -composite -separate -evaluate-sequence max -threshold 0 \
      -write "$diff" -format '%[fx:round(mean*w*h)]' info: 2>&1 || true
    return
  fi
  local first="$work/compare-one.bmp" second="$work/compare-two.bmp" offset width bpp
  if ! sips -s format bmp "$one" --out "$first" >/dev/null 2>&1 || ! sips -s format bmp "$two" --out "$second" >/dev/null 2>&1; then
    echo "sips could not convert the captures"
    return
  fi
  if [ "$(wc -c <"$first")" -ne "$(wc -c <"$second")" ]; then
    echo "the captures differ in size"
    return
  fi
  offset=$(od -An -t u4 -j 10 -N 4 "$first" | tr -d ' ')
  width=$(od -An -t d4 -j 18 -N 4 "$first" | tr -d ' ')
  bpp=$(od -An -t u2 -j 28 -N 2 "$first" | tr -d ' ')
  { cmp -l "$first" "$second" || true; } | awk -v offset="$offset" -v width="$width" -v bytes="$((bpp / 8))" '
    BEGIN { stride = int((width * bytes + 3) / 4) * 4 }
    {
      relative = $1 - 1 - offset
      if (relative < 0) { header = 1; next }
      column = int((relative % stride) / bytes)
      if (column >= width) next
      seen[int(relative / stride) * width + column] = 1
    }
    END {
      if (header) { print "the captures differ in their headers"; exit }
      count = 0
      for (pixel in seen) count++
      print count
    }'
}

oracle_line_px() {
  if [ "$view" != terminal ]; then
    echo "$view_line_px"
  else
    jq -rs --arg surface "$probe_surface" '[.[] | select(.surface == $surface)] | last | .quantum // empty' "$frames"
  fi
}

glided_route() {
  if [ "$policy" != macos ]; then
    echo "$six_lines"
    return
  fi
  jq -cn --argjson line "$(oracle_line_px)" '
    [{t_us: 0, kind: "pixels", dx: 0, dy: 0, phase: "started", source: "touchpad"}]
    + [range(1; 7) | {t_us: (. * 8000), kind: "pixels", dx: 0, dy: $line, phase: "moved", source: "touchpad"}]
    + [{t_us: 56000, kind: "pixels", dx: 0, dy: 0, phase: "ended", source: "touchpad"}]'
}

replay_at_rest() {
  local events=$1
  replay_request <<<"$events" >"$work/pixel-request.json"
  perform_window scroll_replay "$work/pixel-request.json" >"$work/pixel-replay.json"
  sleep "$rest_after_replay_s"
}

intermediate_frames() {
  local from until
  from=$(jq -r '.started_us' "$work/pixel-replay.json")
  until=$(( $(jq -r '.finished_us' "$work/pixel-replay.json") + 1000000 ))
  jq -s --arg surface "$probe_surface" --argjson from "$from" --argjson until "$until" \
    '[.[] | select(.surface == $surface and .t_us >= $from and .t_us <= $until) | (.painted / .quantum) | select((. - (. | round)) | fabs > 0.001)] | length' "$frames"
}

set_reduce_motion() {
  jq -cn --argjson on "$1" '{telemetry: {enabled: false}, terminal: {cursor_blink: "off"}, reduce_motion: $on}' >"$home/paneflow.json"
  sleep "$config_reload_s"
}

config_reload_s=3
scrollbar_hold_and_fade_s=1.2
rest_after_replay_s=$(awk -v settled="$scrollbar_hold_and_fade_s" 'BEGIN { printf "%.1f", settled + 0.8 }')
six_lines='[{"t_us":0,"kind":"lines","dx":0,"dy":6,"phase":"moved","source":"wheel"}]'
pixels='{"ran": false}'
if [ "$skip_pixels" = false ] && grep -q "config watcher failed to start" "$desktop_log"; then
  echo "::error::the desktop could not watch paneflow.json ($(grep -m1 -o 'config watcher failed to start: .*' "$desktop_log")), so the pixel oracle cannot switch reduce_motion; free inotify instances (fs.inotify.max_user_instances) and run again" >&2
  exit 2
fi
if [ "$skip_pixels" = false ]; then
  if [ "$policy" = macos ]; then
    echo "== pixel oracle: a 6-line notch moved instantly and a 6-line touchpad stroke resampled must rest on identical pixels"
  else
    echo "== pixel oracle: a 6-line notch moved instantly and the same notch glided must rest on identical pixels"
  fi
  set_reduce_motion true
  replay_at_rest "$six_lines"
  instant_intermediate=$(intermediate_frames)
  route_one=$(capture_display "$out/pixels-instant.png")
  set_reduce_motion false
  glided_events=$(glided_route)
  replay_at_rest "$glided_events"
  glided_intermediate=$(intermediate_frames)
  route_two=$(capture_display "$out/pixels-glided.png")
  differing=$(count_differing_pixels "$out/pixels-instant.png" "$out/pixels-glided.png" "$out/pixels-diff.png" || true)
  if ! [[ "$differing" =~ ^[0-9]+$ ]]; then
    echo "::error::the differing pixels could not be counted ($differing)" >&2
    exit 1
  fi
  pixels=$(jq -cn --argjson differing "$differing" --arg one "$route_one" --arg two "$route_two" \
    --argjson instant "$instant_intermediate" --argjson glided "$glided_intermediate" \
    --argjson glided_route "$glided_events" \
    '{ran: true, capture: [$one, $two], glided_route: $glided_route, differing_pixels: $differing, instant_intermediate_frames: $instant, glided_intermediate_frames: $glided, holds: ($differing == 0 and $instant == 0 and $glided > 0)}')
  echo "pixel oracle: $differing differing pixels (captured by $route_one, $route_two); intermediate frames instant=$instant_intermediate glided=$glided_intermediate"
fi

wheel='{"ran": false}'
if [ "$headed_wheel" = true ]; then
  echo "== headed wheel: one physical notch over the terminal pane through agent-desktop"
  wheel_x=$(( screen_width * 5 / 8 ))
  wheel_y=$(( screen_height / 2 ))
  before=$(last_painted)
  set +e
  reply=$(agent_desktop mouse-wheel --headed --x "$wheel_x" --y "$wheel_y" --dy 1 2>&1)
  set -e
  sleep 1
  after=$(last_painted)
  wheel=$(jq -cn --arg reply "$reply" --arg before "$before" --arg after "$after" \
    '($reply | fromjson? // {raw: $reply}) as $r | {ran: true, delivered: ($r.ok // false), code: ($r.error.code // null), painted_before: ($before | tonumber? // null), painted_after: ($after | tonumber? // null)} | .holds = (.delivered and .painted_after != null and .painted_after != .painted_before)')
  echo "headed wheel: $(jq -r '"delivered=\(.delivered) code=\(.code) painted \(.painted_before) -> \(.painted_after)"' <<<"$wheel")"
fi

echo "== idle window after the suite (${idle_seconds} s)"
sleep "$quiet_after_output"
idle_after=$(idle_window)

physical_touchpad=null
if [ "$os_name" = Darwin ]; then
  physical_touchpad=false
  if [ -n "$(ioreg -r -c AppleMultitouchDevice -d 1 2>/dev/null)" ] || ioreg -r -c IOHIDDevice -d 1 2>/dev/null | grep -q '"Product" = ".*Trackpad'; then
    physical_touchpad=true
  fi
fi
os_momentum=false
[ ${#suite_flags[@]} -gt 0 ] && os_momentum=true
displays=null
if [ "$native_display" = true ] && command -v agent-desktop >/dev/null 2>&1; then
  displays=$(agent-desktop list-displays 2>/dev/null | jq -c '.data // null' 2>/dev/null || echo null)
  [ -n "$displays" ] || displays=null
fi

commit=$(git rev-parse --short=12 HEAD)
dirty=false
[ -n "$(git status --porcelain --untracked-files=no)" ] && dirty=true

jq -n \
  --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
  --arg commit "$commit" \
  --argjson dirty "$dirty" \
  --arg display "$display_name" \
  --arg mode "$([ "$native_display" = true ] && echo native || echo xvfb)" \
  --arg os "$os_name" \
  --arg adapter "$adapter" \
  --argjson displays "$displays" \
  --argjson reduce_motion "$reduce_motion" \
  --argjson os_momentum "$os_momentum" \
  --argjson physical_touchpad "$physical_touchpad" \
  --arg icd "$icd" \
  --arg policy "$policy" \
  --arg view "$view" \
  --arg probe_surface "$probe_surface" \
  --argjson surface "$surface" \
  --argjson lines "$lines" \
  --argjson idle_seconds "$idle_seconds" \
  --argjson idle_before "$idle_before" \
  --argjson idle_after "$idle_after" \
  --argjson settled_after_s "$settled_after_s" \
  --argjson pixels "$pixels" \
  --argjson wheel "$wheel" \
  --slurpfile results "$results" \
  --slurpfile frames "$frames" \
  '
  def median: sort | if length == 0 then null else .[(length / 2 | floor)] end;
  ($frames | group_by(.surface) | map(sort_by(.t_us) | [range(1; length) as $i | .[$i].t_us - .[$i - 1].t_us] ) | add // [] | map(select(. > 0 and . < 100000))) as $intervals
  | {
      date: $date,
      commit: $commit,
      dirty: $dirty,
      mode: $mode,
      os: $os,
      display: $display,
      displays: $displays,
      adapter: $adapter,
      vulkan_icd: (if $icd == "" then null else $icd end),
      policy: $policy,
      reduce_motion: $reduce_motion,
      os_momentum: {
        replayed: $os_momentum,
        physical_touchpad: $physical_touchpad,
        verified_by: (if ($os_momentum | not) then "not replayed: this policy has no OS momentum"
          elif $physical_touchpad == false then "replay only: this machine has no physical trackpad"
          else "replay only: the check does not drive a physical trackpad" end)
      },
      view: $view,
      surface: $probe_surface,
      printed_lines: $lines,
      line_px: (if $view == "terminal" then ($frames | map(select(.surface == $probe_surface)) | first | .quantum // null) else ($results | first | .replay.line_px // null) end),
      frame_interval_us: {median: ($intervals | median), samples: ($intervals | length)},
      i1: {
        window_s: $idle_seconds,
        quiet_before_s: $settled_after_s,
        root_renders_before: $idle_before,
        root_renders_after: $idle_after,
        holds: ($idle_after <= $idle_before + 1)
      },
      traces: $results,
      pixels: $pixels,
      headed_wheel: $wheel,
      passed: ([$results[] | select(.pass)] | length),
      failed: ([$results[] | select(.pass | not)] | length)
    }
  ' >"$out/report.json"

echo "== report: $out/report.json"
jq -r '"frame interval median: \(.frame_interval_us.median) us over \(.frame_interval_us.samples) samples; I1 before=\(.i1.root_renders_before) after=\(.i1.root_renders_after) holds=\(.i1.holds); traces passed \(.passed), failed \(.failed)"' "$out/report.json"

if [ "$keep_running" = true ]; then
  cat <<EOF
== the instance keeps running for agent-desktop passes
display=$display_name PANEFLOW_HOME=$home desktop_pid=$desktop_pid xvfb_pid=$xvfb_pid surface=$surface
stop it with:
  kill $desktop_pid; env -i HOME=\$HOME PATH=\$PATH XDG_RUNTIME_DIR=\$XDG_RUNTIME_DIR PANEFLOW_HOME=$home $paneflow server stop --yes; ${xvfb_pid:+kill $xvfb_pid; }rm -rf $work
EOF
fi

failed=$(jq -r '.failed' "$out/report.json")
holds=$(jq -r '.i1.holds' "$out/report.json")
if [ "$record_only" = true ]; then
  exit 0
fi
pixels_hold=$(jq -r 'if .pixels.holds == false then false else true end' "$out/report.json")
wheel_holds=$(jq -r 'if .headed_wheel.holds == false then false else true end' "$out/report.json")
if [ "$failed" -gt 0 ] || [ "$holds" != true ] || [ "$pixels_hold" != true ] || [ "$wheel_holds" != true ]; then
  exit 1
fi
