# Desktop tests under Xvfb

For manual Linux checks, use a tagged debug build on its own X display when
the desktop is busy or a control lacks an accessible element. Follow
`benchmarks/gates.sh`. Start `Xvfb :<n>`, unset `WAYLAND_DISPLAY`, and set
`DISPLAY=:<n>`, `VK_DRIVER_FILES` to the Mesa lavapipe ICD, and
`GPUI_X11_SCALE_FACTOR=1` in the test shell. Direct both `xdotool` and
`import -window root` to that display to keep input off the user's desktop.
On Wayland, GPUI elements report no bounds. Use accessible actions there.

## Release desktop measurements

`desktop_headless_spike` and `desktop_tab_badges_cpu` (ignored, in
`persistent_baseline.rs`) drive the release desktop and read its counters.
Run them on a virtual display with Mesa lavapipe (`mesa-vulkan-drivers`,
`xvfb`, `xauth`), `DISPLAY` set to it and `VK_DRIVER_FILES` on the lavapipe
ICD:

```bash
cargo build --release --locked -p paneflow-app -p paneflow-server
harness=$(cargo test --release --locked -p paneflow-server --test persistent_baseline --no-run --message-format=json \
  | grep -o '"executable":"[^"]*persistent_baseline-[^"]*"' | tail -n 1 | sed 's/^"executable":"//; s/"$//')
cd crates/paneflow-host
PANEFLOW_BENCH_HOST=$PWD/../../target/release/paneflow-server \
PANEFLOW_BENCH_FIXTURE=$PWD/../../target/release/paneflow-session-fixture \
PANEFLOW_BENCH_CONTROLLER=$PWD/../../target/release/paneflow \
PANEFLOW_BENCH_OUT=/tmp/desktop.json PANEFLOW_BENCH_DESKTOP=1 PANEFLOW_SPIKE_DISPLAY=xvfb \
  xvfb-run -a -s "-screen 0 1920x1080x24" \
  "$harness" desktop_headless_spike --ignored --exact --nocapture --test-threads=1
```

Replace `desktop_headless_spike` with `desktop_tab_badges_cpu` for the tab
badge cost, which reads the main thread CPU from `/proc` and so runs on Linux
only.
