# Desktop tests under Xvfb

For manual Linux checks, use a tagged debug build on its own X display when
the desktop is busy or a control lacks an accessible element. Start
`Xvfb :<n>`, unset `WAYLAND_DISPLAY`, and set `DISPLAY=:<n>`,
`VK_DRIVER_FILES` to the Mesa lavapipe ICD, and `GPUI_X11_SCALE_FACTOR=1` in
the test shell. Direct both `xdotool` and
`import -window root` to that display to keep input off the user's desktop.
On Wayland, GPUI elements report no bounds. Use accessible actions there.
