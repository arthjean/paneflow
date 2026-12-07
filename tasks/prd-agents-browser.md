[PRD]
# PRD: A browser inside Paneflow that an agent can drive

## Changelog

| Version | Date | Author | Summary |
|---------|------|--------|---------|
| 1.0 | 2026-09-05 | Arthur Jean | Initial PRD (French): CEF and GPU qualification, native browser in the dock, distribution on four targets, agent interactions as the last delivery. 32 stories, none started. |
| 2.0 | 2026-11-24 | Arthur Jean | Full rewrite from the research of 2026-11-24 (`tasks/research/agent-browser-architecture-2026-11-24.md`, local evidence) and a reading of Zeron and t3code. Same engine choice (CEF in its own host process, off-screen rendering), four changes: agent control is proven before the GPU path, an explicit CPU presentation path exists, the engine ships as a separately signed runtime, and Windows is recognised as the most expensive GPUI integration. The GPUI pin cited by v1.0 (`fecc3273`) is replaced by the current one (`c016f436`; the research read `703b5ac3`, and R1 to R3 were re-read at `c016f436` after `main` moved the same day). Every macOS test and validation story sits in a final epic, EP-008; every Windows test and validation story sits in a final epic after it, EP-009. 9 epics, 57 stories. Version 1.0 is in git history. |
| 2.1 | 2026-11-25 | Arthur Jean | EP-001 run: "Kill test report" added. GO for the control plane; GO to build for the CPU and Linux GPU paths, which regress terminal latency on a native Wayland window (A3 failed there, holds on X11). A3 requires a revision; the external-Chrome fallback it names is rejected on the diagnostic evidence, pending Arthur's ratification (Open Questions), and US-025 and US-035 gain a latency gate on a native Wayland window with nine no-browser runs. Assumptions A1 to A5, A7, A8 and A15 marked. No story cancelled. |
| 2.2 | 2026-11-25 | Arthur Jean | Before EP-004: Arthur ratified the rejection of A3's external-Chrome fallback (an external Chrome carries both measured causes, the redraw at the video's frame rate and Chromium's own load, and displays worse) and closed that open question. The US-025 latency gate was corrected before its run: the diagnostic campaign's "Chromium only, no redraw" medians (2.973 to 2.980 ms) already exceed the largest no-browser median (2.940 ms), so a gate against a no-browser arm fails for any display path and turning the display off does not remove that load. The control arm is now the host playing the video with its tab not displayed, and the gate judges the 99th percentile as well as the median. US-035 keeps its wording until EP-005. |
| 2.4 | 2026-11-26 | Arthur Jean | After EP-005's second A/B round (the GPU path no longer redraws the window for page frames; the CPU path and any page in a pane still do), Arthur chose to remove the cause on every path and container rather than disable a path: US-063 composes CPU frames in the subsurface through `wl_shm`, US-064 places the page's subsurface below the window with its area punched transparent (an underlay, so Paneflow's own surfaces and the panes' rounded corners stay above the page without any frame-by-frame switch), and US-065 measures every path and container with a gate on the window's root renders. The external-texture seam gains the punch primitive (Files NOT to Modify). US-035's criterion is unchanged and now depends on the three; the open question on the CPU path is closed. |
| 2.5 | 2026-11-26 | Arthur Jean | After EP-005's third A/B round, Arthur chose to replace TD-17's rule rather than disable a path: the rule "one run above the largest of nine controls" flags an unchanged build often, so US-035 now asks for non-inferiority, decided by a pre-registered margin on the ratio of each path to its control (median and 95th percentile at most 1.10, 99th percentile at most 1.20, one-sided 95 % bound of a hierarchical bootstrap), on nine runs of the path against nine controls of 1050 keystrokes each, with the window's root renders and the page frames handed to the window judged apart as exact invariants. Keystroke-to-present latency through `wp_presentation` needs a change to `vendor/gpui_linux` and is left to a later story. |
| 2.6 | 2026-11-27 | Arthur Jean | EP-005's fourth A/B round completed: the three X11 campaigns cut by memory pressure were run again in full, each in an isolated, memory-sampled session (decision recorded in "US-035 result"). All eight campaigns are non-inferior with both invariants held, so US-035's criterion 3 is met and no path is disabled; EP-005 goes to review. |
| 2.8 | 2026-11-27 | Arthur Jean | EP-005 reopened after its first review, under Arthur's rule that corrections go back through implementation and a fresh review: four presenter defects fixed (a buffer awaiting release attached again, a retired tab's held buffers destroyed early, compositor answers crossing attachments, a page left blank when its tab is attached again) and the seam's tests added to the Linux CI job; see "EP-005 rework after the first review". |
| 2.10 | 2026-11-27 | Arthur Jean | EP-005's second rework, for the second review's findings: the window lets go of a page texture's Vulkan ownership whenever it stops sampling it (B1, and N1 for a failed import), and a presenter lives as long as its window, so retired buffers wait for the compositor's release (B2); see "EP-005 second rework". |
| 2.11 | 2026-11-27 | Arthur Jean | EP-005's third review (tier deep, fresh agent, no product code changed): two blocking defects, so the epic stays IN_REVIEW. A browser pane moved to another window keeps the first window's presenter and its page disappears on a native Wayland window (reproduced live on both paths), and a cleared atlas drops a page texture without letting go of it. US-031, US-058 and US-064 go back to implementation; US-033, US-059 to US-063 and US-065 are certified DONE. See "EP-005 third review". |
| 2.13 | 2026-11-27 | Arthur Jean | EP-005's fourth review (tier deep, fresh agent, no product code changed): no blocking defect; every criterion of the thirteen stories traced from its entry point on the final tree, the third rework's fixes reproduced live, gates green. EP-005 is certified DONE; see "EP-005 fourth review". |
| 2.14 | 2026-11-27 | Arthur Jean | EP-005 reopened after its fourth review: an independent read-only correctness review run during the third rework, whose report the fourth reviewer did not have, found that a page texture can go back to the host while another window still holds it; confirmed by reading and fixed (a window holds a page texture only while its scene draws it, and a slot goes back to the host once no window holds it). US-031 goes back to IN_REVIEW; see "EP-005 fourth rework". |
| 2.15 | 2026-11-27 | Arthur Jean | EP-005's fifth review (tier deep, fresh agent, no product code changed): one blocking defect, so the epic stays IN_REVIEW. A device loss right after the atlas lets go of a page texture discards that let-go, so the slot never goes back to the host (proven by a probe, with a one-line fix proven on a scratch copy); two non-blocking findings. US-031 and US-033 go back to implementation; the eleven other stories are certified DONE. See "EP-005 fifth review". |
| 2.16 | 2026-11-27 | Arthur Jean | EP-005's fifth rework, for the fifth review's findings: a device loss keeps the window's pending let-gos (V1), the window holds a page texture only while it samples it, so a punched page or one left to the compositor takes none (V2), and a page the window stops drawing loses its stale imports (V3); see "EP-005 fifth rework". |
| 2.17 | 2026-11-27 | Arthur Jean | EP-005's sixth rework, for the stopped sixth review's findings and one found live: a window that no longer draws a page leaves its report to the window that does (A, D), a let-go clears only the sampling record it was taken for (C), the early-release probe is refuted (B), a flaky presenter test waits for its model, and on the CPU path the view no longer resets the frame size the presenter owns, which left a page returned to the main window on its detached frame (E); US-060 and US-063 back to IN_REVIEW; see "EP-005 sixth rework". |
| 2.18 | 2026-11-29 | Arthur Jean | EP-005's seventh review (fresh agent, paused at a machine shutdown before its verdict was written, transcribed unchanged from its notes): one blocking defect, so the epic stays IN_REVIEW. An older let-go callback can pay a page slot that a frame still on the GPU samples (F1, proven by a probe on NVIDIA, invisible on lavapipe); a closed window gives up its page textures without a queue-family release (N1, non-blocking). US-031 criterion 2 and US-033 criterion 1 are unchecked and both stories go back to implementation; US-060 and US-063 are certified DONE. See "EP-005 seventh review". |
| 2.19 | 2026-11-29 | Arthur Jean | EP-005's seventh rework, for the seventh review's findings: an owed release waits for every frame that sampled its slot (F1), a frame clears only the sampling records of the frames submitted before it (a residual of F1 found and proven while proving the rework), and a closed window releases the queue-family ownership of the slots it held (N1); US-031 criterion 2 and US-033 criterion 1 are checked again and both stories go back to IN_REVIEW; see "EP-005 seventh rework". |
| 2.20 | 2026-11-29 | Arthur Jean | EP-005's eighth review (tier deep, fresh agent, no product code changed): two blocking defects, so the epic stays IN_REVIEW. A closed window gives up its sampling records before the GPU is done with its last frame, so the slot that frame samples goes back to the host at once (G1, proven by a probe on NVIDIA, invisible on lavapipe), and the presenter test that proves US-058's root-render criterion is flaky, which fails the required nextest gate (G2, reproduced under load). US-031 criterion 2, US-033 criterion 1 and US-058 criterion 3 are unchecked and the three stories go back to implementation; the ten others are certified DONE. See "EP-005 eighth review". |
| 2.21 | 2026-11-29 | Arthur Jean | EP-005's eighth rework, for the eighth review's findings: a closed window keeps its sampling records until the GPU is done with its last frame (G1), and the presenter tests wait for the frame they sent (G2, with four sibling tests that shared the defect); US-031 criterion 2, US-033 criterion 1 and US-058 criterion 3 are checked again and the three stories go back to IN_REVIEW; see "EP-005 eighth rework". |
| 2.22 | 2026-11-29 | Arthur Jean | EP-005's ninth review (tier deep, fresh agent, no product code changed): no blocking defect; the eighth rework's fixes hold, gates green twice, and live drives under CPU load cycled a playing page through four detach and close cycles on each path and quit cleanly. One non-blocking finding: two presenter tests still wait on a condition that held before their frame (N1, proven by an injected stall, never failed under natural load). EP-005 is certified DONE; see "EP-005 ninth review". |
| 2.23 | 2026-11-30 | Arthur Jean | Arthur chose to build CEF from source rather than license around UnRAR, after a spike run on 2026-11-30 (local evidence `tasks/evidence/agents-browser/cef-own-build/`): CEF's official Linux configuration with `safe_browsing_use_unrar=false`, plus a six-line TFLite patch that drops fft2d, built in 1 h 43 on 16 threads, left no UnRAR or fft2d symbol in `libcef.so`, gave a `compatible` verdict on the build graph, and passed the `runtime_archive` test. New TD-18 and new epic EP-010 (US-066 to US-069) own that build. US-036 and US-040 move to EP-010 with their criteria unchanged, since both depend on where the engine comes from, so EP-006 is reviewed on its four other stories. US-037 keeps its dependency on US-036 for the archive layout and its pinned-hash check (US-036 criteria 2 to 4, met), not for the publication its criterion 1 awaits. |
| 2.24 | 2026-11-30 | Arthur Jean | EP-006 reviewed (tier deep, fresh session, one independent read-only review): four defects fixed with regression tests (a reinstall over a broken runtime deleted itself, a failed state write launched an unrecorded staged runtime, the release feed read only its first 50 releases, only one waiting tab left the install prompt). US-037, US-038, US-039 and US-041 certified DONE, and EP-006 is DONE; see "EP-006 review". |
| 2.25 | 2026-11-30 | Arthur Jean | After EP-006's review, an automated security review flagged the AppArmor profile the `.deb` installs: it grants user namespaces to any binary at a path under the user's home, which undoes Ubuntu's restriction for every program the user runs. Arthur chose to attach that grant only to files the user cannot change: on a `.deb` or `.rpm` installation the runtime becomes one system package per runtime version, installed through PackageKit with the user's consent, root-owned under `/usr/lib/paneflow/browser-runtime/`, carrying its own AppArmor profile. New TD-19 and new epic EP-011 (US-070 to US-074); the tarball and AppImage keep the runtime in the Paneflow home (TD-10). EP-006 stays certified for its scope; US-073 retires the profile US-039 installed. |
| 2.26 | 2026-11-30 | Arthur Jean | Arthur wants the browser tools he already uses with Claude Code, Codex or fx (`agent-browser`, `/chrome`) and the links those programs open to land in Paneflow instead of his system browser, as Claude Desktop and ChatGPT Desktop keep pages in the app. A reading of Helium, Zeron and t3code and of each tool's attach mechanism (R23 to R28) found that `/chrome` cannot run in Paneflow's tabs: it needs a Chrome extension, and CEF runs windowless browsers in Alloy style, which has no extensions. New TD-20 (links opened by a pane's programs are routed to Paneflow) and TD-21 (a CDP gateway per pane, with a secret, that maps targets to Paneflow tabs), which amends TD-4 and TD-5; new epic EP-012 (US-075 to US-080). |
| 2.27 | 2026-11-30 | Arthur Jean | Arthur does not want a per-site approval in tabs driven through the CDP gateway: such a tab opens any site, as a tab a person drives does, and the scheme policy of US-013 still applies. A reading of `agent-browser` 0.45.0's source (R29, R30) corrected EP-012: the pane receives the gateway as a `ws://` URL, because an `http://` URL with a port loses its path; each pane gets its own `agent-browser` socket directory, so two panes never share one daemon; and the gateway's allow and deny list is set against the methods `agent-browser` really sends. |
| 2.28 | 2026-11-30 | Arthur Jean | Arthur withdrew the CDP gateway and the default-browser registration from this PRD: driving Paneflow's tabs from an agent's own browser tools is left to a later PRD, and this one finishes a complete browser for people. US-075, US-077, US-078 and US-079 are removed and their IDs are not reused; TD-21 is removed and TD-4 and TD-5 read as before 2.26. EP-012 keeps only the routing of loopback pages a pane's programs open, under the existing setting `browser.open_local_links` rather than a new one, so other links, sign-in pages included, keep opening in the system browser and the open question on sign-in pages is closed. R23 to R30 stay as the research that later PRD starts from. |
| 2.29 | 2026-11-30 | Arthur Jean | Arthur removed EP-012 as well: an agent that starts a dev server checks it through Claude in Chrome or `agent-desktop`, which need a real browser such as Helium, so a page a program opens must keep reaching the system browser. US-076 and US-080 are removed and their IDs are not reused, and TD-20 is removed. Links a person clicks keep following US-029. |
| 2.30 | 2026-12-01 | Arthur Jean | Arthur settled the two open points of TD-18 before EP-010 started. GitHub's larger runners are offered to organizations only and this repository belongs to a personal account, so the engine is built on an ephemeral Scaleway instance (COMPUTE3-X32C-64G) that the CEF workflow creates through Scaleway's API, registers as a just-in-time GitHub runner for one job, and deletes when the job ends. The engine is built once per version: the scheduled bump run builds, checks, attests and publishes the distribution as a pre-release and opens the pull request that pins it, after `libghostty-bump.yml`, and the pull request's checks verify that published distribution instead of building it again. US-066 criteria 1 and 5, US-069 criterion 2 and the Definition of Done of EP-010 are amended; US-066 gains a criterion that the instance is deleted however the job ends. The open question on runners is closed. |
| 2.31 | 2026-12-01 | Arthur Jean | EP-010 implemented on `feat/agent-browser` and proven locally on the spike tree; every story waits on the first run of `cef-bump.yml`, which needs EP-010 on `main` and the `cef-build` secrets. See "EP-010 implementation notes". |
| 2.32 | 2026-12-01 | Arthur Jean | `feat/agent-browser` merged into `main`, which had removed the MCP bridge (MCP removal PRD): the browser's MCP tools of EP-003 go with it, and agents drive browser tabs through `paneflow browser` and the IPC methods, which cover the same calls. The GPU presentation of EP-005 is carried onto GPUI `c016f436`. `cef-bump.yml` runs on dispatch only until a first dry run has built both targets on Scaleway. |
| 2.33 | 2026-12-01 | Arthur Jean | The first dispatch of `cef-bump.yml` (run 46679043221) found that the Scaleway organization allows one COMPUTE3-X32C-64G: the second instance was refused, and the teardown deleted the first. Arthur chose one instance that builds both targets from one Chromium checkout, x86_64 then aarch64 cross-compiled from the same tree, over raising the quota: it fits the quota and fetches Chromium once. Before that run, the teardown was hardened after a local run of the pinned Scaleway CLI against a fake of its API showed that `delete` and `sweep` never found an instance (`tags=` instead of `tags.0=`), passed when listing failed, and lacked `SCW_DEFAULT_ORGANIZATION_ID`; `scripts/cef-reaper.sh` and verify-after-delete were added (PR #170). The single-instance runs 46685963274 and 46689393252 then found the instance powered off and unreachable: the pinned CLI turns `ip=dynamic` into a dynamic IP that routed IPs never assign, and it reports the failed start as a warning while `create` succeeds. `create` now reserves a tagged routed IPv4, creates the instance stopped, starts it and fails unless it runs with that IP; teardown and sweep delete the pool's IPs too, and the fake API serves creation and start so these cases run through the real CLI. Run 46690701011 then named the cause of the failed start: `Resource out of stock 'COMPUTE3-X32C-64G'` in fr-par-2. `create` now tries fr-par-2, fr-par-1, nl-ams-1, nl-ams-2 and it-mil-1 in turn, deleting the attempt of a zone out of stock, and `delete` and `sweep` cover every zone of the list. |
| 2.34 | 2026-12-02 | Arthur Jean | EP-010 proven on `main` and moved to `IN_REVIEW`. Run 46693415744 stopped on a depot_tools that was never bootstrapped (`ensure_bootstrap` added, PR #175) and run 46696207782 on host executables missing their X11 and GLib libraries in the build container (PR #176); run 46706472398 then built both targets on one COMPUTE3-X32C-64G in fr-par-1 in about 2 h 20, deleted the instance, published the attested pre-release `cef-156.0.31-recipe-6c1541ca` and opened #177. Its checks showed that `runtime_archive` had never passed in CI: the Ubuntu 22.04 container cannot lift the runner image's `kernel.apparmor_restrict_unprivileged_userns`, so the build job's container is privileged and lifts it before the test, still run as an unprivileged user with every renderer sandboxed (PR #179, which also waits for painted frames in five GPU and surface tests and fetches the host's crates before `cargo deny` reads them frozen). #177 merged with `browser_runtime_linux` green, and `browser-runtime-v0.1.0` was published after the `release` environment learned to accept `browser-runtime-v*` tags (PR #181). Arthur chose a weekly schedule, Mondays at 04:23 UTC, over a daily one: CEF published six to eight newer stables a month from June to November 2026, about 4.5 EUR of Scaleway each, and weekly folds them into one build while a fix waits at most a week (PR #182). On 2026-12-02 no COMPUTE3-X32C-64G was in stock in any of the five zones, so `cef-runner.sh` now tries offers: COMPUTE3-X32C-64G in seven zones, then POP2-HC-32C-64G in nine, moving on when an offer is out of stock or beyond the quota (PR #183). Run 46902435708 built CEF 158.0.6 but its audit stopped on "no license rule matches: XNU": Chromium 158 renamed the `xnu` component, and the audit knew the Apple Public Source License by component title. It now classifies APSL-2.0 by the license text (PR #184). Run 46931433925 then built 158.0.6 on both targets, judged it `compatible` (nine flagged components, none in the build graph), deleted the instance, published the pre-release `cef-158.0.6` and opened #185. |
| 2.35 | 2026-12-02 | Arthur Jean | EP-010 reviewed (tier deep) and certified `DONE` with its six stories. Every criterion traced from its entry point (the `cef-bump.yml` schedule and dispatch, `tests_pass` through `browser_runtime_linux`, the `browser-runtime-v*` tag) and observed in CI: runs 46706472398 and 46931433925, the checks of #185 (attestation verified, graph, symbol and license checks rerun, `runtime_archive` sandboxed), and `browser-runtime-v0.1.0`. No blocking defect. Two small fixes: the `cef-bump.yml` header still said the check was daily, and the `browser_host` path filter of `run_tests.yml` now covers `collect-crate-licenses.sh` and `check-glibc-floor.sh`, which the runtime lane runs. See "EP-010 review". |
| 2.36 | 2026-12-03 | Arthur Jean | Arthur split the macOS and Windows code paths so each platform is written and proven on its own machine, macOS first: EP-007 now holds only the macOS code (US-042, US-043, US-047), proven in EP-008 on a bare-metal Apple Silicon Mac rented from Scaleway, and the new epic EP-013 holds the Windows code (US-044, US-045, US-046 and the new US-081), placed after EP-008 and before EP-009, which is proven on Arthur's Windows 11 dual boot. US-047 keeps the macOS archive, the Team ID check and the platform-neutral install test; US-081 takes the Windows archive, the `WinVerifyTrust` check and the Windows signing. The two tracks, EP-007 then EP-008 for macOS and EP-013 then EP-009 for Windows, are independent and may run in either order: no Mac was in stock at Scaleway on 2026-12-03, so Windows goes first. US-053 no longer waits for US-052, and the platform-neutral install test is written by whichever of US-047 and US-081 lands first. No criterion was dropped. |
| 2.37 | 2026-12-05 | Arthur Jean | EP-007 implemented on a Scaleway bare-metal Apple Silicon Mac. The macOS GPU path paints NV12 (BT.601 full range), because GPUI's `paint_surface` draws only that format; the Team ID check reads the unpacked bundle in staging, before it reaches the store. A12 confirmed for `aarch64-apple-darwin`. US-042 and US-047 wait on a CI run with the Apple secrets and on a Paneflow-built macOS CEF, whose build from source runs on that Mac. See "EP-007 implementation notes". |
| 2.38 | 2026-12-05 | Arthur Jean | US-047's first criterion and EP-007's Definition of Done accept a dry-run dispatch of `browser-runtime.yml`, which now signs and notarises the macOS archive and minisigns it with a throwaway key, without publishing: a release refuses the upstream macOS CEF, and the first macOS release belongs to EP-008. |
| 2.39 | 2026-12-05 | Arthur Jean | EP-007 proven in CI: PR #189 and the dry-run of `browser-runtime.yml` (signed, notarised, stapled, minisigned with a throwaway key). US-042, US-043 and US-047 `IN_REVIEW`. |
| 2.40 | 2026-12-06 | Arthur Jean | EP-007 reviewed (tier deep) and certified `DONE` with US-042, US-043 and US-047. Three defects fixed with the review: the window's Mach receiver released port names a forged plain message chose, the macOS GPU path stretched a frame of the previous size over the page, and `verify-macos-signatures.sh` dropped the team requirement on an empty `--team-id`. See "EP-007 review". |
| 2.41 | 2026-12-06 | Arthur Jean | EP-008 run on the Scaleway Mac against a debug build: US-049, US-050 and US-051 proven, and A10 and A13 marked for macOS (see "macOS validation report"). Departures: a HiDPI virtual display stands in for the Retina panel and the external monitor; the agent drives tabs through `paneflow browser`, since the MCP server is gone; the live GPU fallback is a host started without GPU frames, the transfer failure staying a unit test. Fixed on the way: `paneflow browser` printed page text to agents without the untrusted fence, keys reached macOS pages without their macOS key code, a reload from the toolbar kept the crash page, the crash text quoted an unrelated Chromium log line, and the GPU setting was hidden on macOS; `device_scale_factor` joins `browser.status`, and the host's test helpers read processes and sockets on macOS too. Then US-048 and US-052 on the notarised dry-run build from `main`, once PR #190 had made `main` green (16 tests it had never run on Windows, macOS and aarch64), with `browser-runtime-v0.3.0` to `v0.3.2`: install, Gatekeeper and code signature, an altered archive refused, update, rollback and a `.dmg` update. Departures: the altered archive comes through a loopback feed, the rollback through a staged host replaced by a failing script, and the `.dmg` update between two builds that both report 0.20.0. PR #192 fixes the release dry run's auto-update e2e, which took a browser runtime release for the previous application release. EP-008 is IN_REVIEW. |
| 2.42 | 2026-12-06 | Arthur Jean | EP-008 reviewed (tier deep) and certified `DONE` with US-048 to US-052. Arthur accepted that US-049 to US-051 were proven on a debug build rather than the notarised one, noted beside the Definition of Done. Fixed with the review: the crash page said "Reload" twice with a doubled period, and an unused macOS re-export of `is_sandboxed`. |
| 2.43 | 2026-12-07 | Arthur Jean | EP-013 implemented on Arthur's Windows 11 machine, uncommitted. The host is a DLL (`paneflow_browser_engine.dll`, renamed `paneflow-browser-host.dll`) loaded by CEF's `bootstrapc.exe`; the GPU path shares NT-handle D3D11 textures that the window pulls with `DuplicateHandle` from the host process (the criterion said the host duplicates them into the window); `vendor/gpui_windows` carries the external-texture seam; the runtime trust check runs `WinVerifyTrust` on every `.exe` and the engine DLL and pins the leaf's organization `Strivex`. A12 confirmed for `x86_64-pc-windows-msvc`. The CI criteria wait on a push, and US-081's release criterion is `BLOCKED` on Arthur's choice: the pinned Windows CEF is upstream, which a runtime release refuses. See "EP-013 implementation notes". |
| 2.45 | 2026-12-07 | Arthur Jean | EP-013 reviewed (tier deep), uncommitted: every criterion that reading, a unit test or a local run can prove passes on Windows 11 and in WSL, and the four CI criteria and US-081's dry-run dispatch wait on a push Arthur authorizes, so US-044, US-045, US-046 and US-081 stay `IN_REVIEW`. Fixed with the review: a runtime release refused the whole tag while the pinned Windows CEF is upstream (the Windows build is now skipped and the Linux and macOS archives publish), the macOS host no longer compiled (`return ExitCode` in `lib.rs`), the Authenticode check and the signing script now cover every `.exe` and `.dll` (CEF's libraries included), the window refuses a frame section with no memory behind its pages and bounds the handles a host may lend, and each host start opens its own pipe name. See "EP-013 review". |
| 2.44 | 2026-12-07 | Arthur Jean | US-081's first criterion and EP-013's Definition of Done accept a dry-run dispatch of `browser-runtime.yml`, as US-047's did for macOS: `sign_windows` signs the host directory with Authenticode and minisigns its archive with a throwaway key, without publishing, because a release refuses the upstream Windows CEF. A Paneflow-built Windows CEF and the first Windows release are left to later work. US-081 moves to `IN_REVIEW`, and EP-013 with it. |
| 2.46 | 2026-12-07 | Arthur Jean | EP-013 certified `DONE` with US-044, US-045, US-046 and US-081 after the push Arthur authorized: PR #194 merged with every required check green (run_tests 47816725606), and the dry-run dispatch of `browser-runtime.yml` (47857893565) signed the Windows archive with Authenticode and verified its `.minisig`. Fixed on the way, each first seen red in CI: the host DLL build hit MSVC's 260-character path limit (`cl.exe` C1083) and now builds under `$RUNNER_TEMP/host-target`; `serde_json` moves to 1.0.157 in both lockfiles for RUSTSEC-2026-0649; `collect-crate-licenses.sh` strips the carriage returns jq prints on Windows, which had made it list no crate; the persistent host dropped a completion that arrived before its launch committed, so the runtime was never released (`a_session_that_completes_before_its_launch_commits_is_still_released`, red first), and a process exiting while `/proc` was listed (`ESRCH`) failed the whole listing, now skipped and the listing retried (red first); the `host.status` test now waits for unreleased runtimes; the fuzz jobs run on `nightly-2026-11-20`, which meets the 1.100.0 `rust-version` (red on `main` too); and PR #196 gives Git Bash's `tar` and the minisign `PATH` a POSIX runner temp in `sign_windows`; PR #199 pins the Windows publisher as the certificate spells it, `StriveX`, which the install compared exactly with `Strivex` and so refused every signed runtime (found on the dry run's signed archive, red first). See "EP-013 review". |
| 2.12 | 2026-11-27 | Arthur Jean | EP-005's third rework, for the third review's findings: a browser view follows the window it is drawn in (R1), a cleared atlas lets go of every page texture it holds (R2), presenters stop before GPUI's connection closes at quit (a crash the rework found), and the five non-blocking findings are fixed; see "EP-005 third rework". |
| 2.9 | 2026-11-27 | Arthur Jean | EP-005's second review (tier deep, fresh agent, no product code changed): two blocking defects found and proven by probes, so the epic stays IN_REVIEW. The window's atlas hands a slot back to the host without releasing its Vulkan ownership, and samples it again without acquiring it, when a page stops being current with no successor or its image is dropped; and a presenter dropped right after a detach returns held slots to the host before the compositor releases them. US-031, US-033, US-058 and US-063 go back to implementation; the nine other stories are certified DONE. See "EP-005 second review". |
| 2.7 | 2026-11-27 | Arthur Jean | EP-005 reviewed (tier deep) and certified: two defects that left a page blank after its subsurface went away were fixed in the review, each reproduced live before the fix and proven after it ("EP-005 review"). |
| 2.3 | 2026-11-26 | Arthur Jean | Additions at Arthur's request after the EP-004 manual pass, each recorded in "EP-004 review": Helium's location bar, loading line, omnibox and Site information; the Browser settings page after Zeron; the guard now follows the tab's owner (a tab a person drives holds no site); `browser.display` removed; Zeron's element picker behind the Pointer button, sending picks straight to the chosen agent's prompt; Chromium's developer tools docked on F12. The Non-Goal "DevTools for the human" is withdrawn. |

## Problem Statement

1. A coding agent running in a Paneflow pane cannot check the web application it is building. It can read other panes through `list_panes`, `read_pane` and `search_pane` (`crates/paneflow-mcp/src/tools.rs`), but it has no way to load a page, read its console, see its network failures or click through it. The developer does that check by hand in another application and reports back to the agent.
2. Links and detected ports open in the system browser (`src-app/src/external_open.rs`). The page is detached from the workspace, the terminal and the agent session that started the server.
3. Agents that bring their own browser tool each start a separate Chrome with its own profile and often a debugging port on localhost. Chrome DevTools Protocol (CDP, Chrome's remote-control protocol) has no authentication, so any local process that reaches such a port can drive that browser. The user cannot see what those browsers do.
4. The 2026-09-05 plan never started: 32 of 32 stories are TODO, there is no qualification evidence, and it put agent tools last. It also cited a GPUI revision the tree no longer uses.

**Why now:** the control plane a browser needs has landed since v1.0: one method registry with one authorization function (`crates/paneflow-api/src/descriptor.rs`, `authorize.rs`), per-pane grants (`grants.rs`), kernel-verified caller identity (`crates/paneflow-peer`) and an approval broker. On the engine side, the Rust binding `cef` 156.7.0 was published on 2026-11-19 with an `accelerated_osr` feature that imports shared textures into wgpu on Linux, macOS and Windows, and CEF's Linux shared-texture path received its NVIDIA fix on 2026-10-09. Comparable products (Cursor, Codex, Claude Desktop, VS Code, t3code; R18, R19) all shipped an agent-drivable browser during 2026.

## Overview

Paneflow gains a browser surface, available as a pane and as a tab of the right dock, whose page is rendered by Chromium and can be driven by an agent through Paneflow's own API.

The engine is Chromium through CEF (Chromium Embedded Framework), running in a dedicated host process that Paneflow starts when the first browser tab opens. Paneflow never links Chromium. The window and the host exchange a private protocol: commands, events and frames. This mirrors the terminal boundary (`TerminalSessionBackend`): engine types stay inside the host.

The host renders off screen. Frames reach the window in one of two ways:

- **GPU path:** the host copies each CEF frame into a texture it owns and shares it with the window (dmabuf on Linux, IOSurface on macOS, a D3D11 shared handle on Windows). The window's renderer samples it directly.
- **CPU path:** the host writes BGRA pixels into shared memory and the window uploads them through `paint_image`, the path the terminal already uses for Kitty images. This path is built first, works on every platform, and stays as the visible, labelled fallback when the GPU path is unavailable.

Agent control never leaves the host as raw CDP. The host calls CDP internally through CEF (`ExecuteDevToolsMethod`, `AddDevToolsMessageObserver`), which needs no debugging port. Agents get a family of `browser.*` methods declared in the existing registry, gated by a new per-pane `browser` right, exposed through `paneflow-mcp` and the `paneflow` CLI. Page content returns to the agent fenced as untrusted text, exactly as terminal output is.

Each workspace has its own clean browser profile. Loopback origins are reachable without a prompt; in a tab an agent drives, every other origin needs a per-site decision from the user (a tab a person drives opens any site, changed at Arthur's request on 2026-11-25).

The engine ships as a separate runtime archive, signed with the release minisign key, downloaded the first time the user opens a browser tab, and updated independently of the application.

The work is ordered so that the riskiest beliefs die early and the user-visible value does not wait for the hardest part:

1. EP-001 runs three kill tests on Linux and records a GO or NO-GO per path.
2. EP-002 and EP-003 deliver agent control with no pixels at all.
3. EP-004 adds the visible surface on the CPU path.
4. EP-005 adds the GPU path on Linux.
5. EP-006 delivers the runtime. EP-010 builds the engine from source and publishes the first runtime release. EP-011 ships the runtime as system packages on `.deb` and `.rpm` installations (TD-19).
6. Two independent tracks, in either order: EP-007 writes the macOS code paths and EP-008 proves them on a Scaleway Apple Silicon Mac; EP-013 writes the Windows code paths and EP-009 proves them on Windows 11 hardware.

## Research Findings

Sources are primary pages read on 2026-11-24 unless marked. The full notes are in `tasks/research/agent-browser-architecture-2026-11-24.md` (local evidence, not tracked).

| # | Finding | Source |
|---|---------|--------|
| R1 | At the pinned GPUI revision `c016f436`, `paint_surface` is compiled only for macOS and takes a `CVPixelBuffer`. `PaintSurface` exists on every platform but carries its image buffer only on macOS. | `gpui/src/scene.rs:1169-1175`, `gpui/src/window.rs:5675-5676` at the pinned checkout |
| R2 | The vendored Linux renderer ignores surface primitives, and the Windows DirectX renderer draws none. | `vendor/gpui_wgpu/src/wgpu_renderer.rs:1883`, `gpui_windows/src/directx_renderer.rs:845-850` |
| R3 | `paint_image` works on every platform and resolves a `RenderImage` through the platform atlas by `AtlasKey::Image(RenderImageParams)`. The atlas on Linux is vendored. | `gpui/src/window.rs:5574`, `gpui/src/platform.rs:1843-1900`, `vendor/gpui_wgpu/src/wgpu_atlas.rs` |
| R4 | `gpui_wgpu` and `gpui_linux` are vendored and patched in from the root manifest. `gpui_windows` is not. | `Cargo.toml:132-134` |
| R5 | Panes and dock tabs are closed enums: `PaneSurface { Terminal, Markdown }`, `DiffDockTab { Changes, Terminal, File, PendingFile }`. Opening the dock is tied to the Git snapshot. | `src-app/src/pane.rs:29`, `src-app/src/app/diff_dock/model.rs:23`, `src-app/src/app/diff_dock/mod.rs:46` |
| R6 | Every API method is one `Descriptor`; one pure `authorize` function decides; decisions are pinned in `crates/paneflow-api/tests/decision_table.txt`; `protocol/api-v1.json` is generated. | `crates/paneflow-api/src/descriptor.rs`, `authorize.rs:105-131` |
| R7 | Untrusted output is fenced with a random fence id and a neutralised closing sentinel. | `crates/paneflow-mcp/src/output.rs:12-33` |
| R8 | Release artifacts of v0.20.0 weigh 21 to 40 MiB. The updater replaces a whole artifact, capped at 500 MiB, and has no path for a separately downloaded component. | `gh release view v0.20.0`, `src-app/src/update/linux/targz.rs:7`, `macos/dmg.rs:20`, `windows/msi.rs:34` |
| R9 | CEF `OnAcceleratedPaint` delivers a D3D11 handle on Windows, an IOSurface on macOS and dmabuf planes on Linux. Handles are pooled and valid only during the callback. | [cef_render_handler.h](https://raw.githubusercontent.com/chromiumembedded/cef/master/include/cef_render_handler.h), [cef_types_linux.h](https://raw.githubusercontent.com/chromiumembedded/cef/master/include/internal/cef_types_linux.h) |
| R10 | On Linux, shared textures work under the X11 and Wayland display backends and not under the headless backend. An NVIDIA rendering fault was fixed on 2026-10-09; a second NVIDIA fault (frames read before they are complete) has a proposed fix that needs kernel 6.0 or later (not confirmed in a release). | CEF issues [#4356](https://github.com/chromiumembedded/cef/issues/4356), [#4237](https://github.com/chromiumembedded/cef/issues/4237), [#4313](https://github.com/chromiumembedded/cef/issues/4313) |
| R11 | CEF's DevTools methods "do not require an active DevTools front-end or remote-debugging session". `ExecuteDevToolsMethod` must be called on the CEF UI thread. | [cef_browser.h](https://raw.githubusercontent.com/chromiumembedded/cef/master/include/cef_browser.h) |
| R12 | The `cef` crate 156.7.0 (2026-11-19) has an `accelerated_osr` feature importing dmabuf through Vulkan, D3D11 shared handles and IOSurface into wgpu, and a `sandbox` feature on by default. | [docs.rs/crate/cef](https://docs.rs/crate/cef/latest/features), [tauri-apps/cef-rs](https://github.com/tauri-apps/cef-rs) |
| R13 | Tauri's CEF runtime (3.0 alpha) reports bundles "hundreds of megabytes larger", a first build that downloads about 1 GB, Windows running unsandboxed today, and a Linux sandbox that needs unprivileged user namespaces or a setuid helper that an AppImage cannot ship. | [v3.tauri.app/develop/cef](https://v3.tauri.app/develop/cef/) |
| R14 | CEF's sandbox since M138 needs the Windows client built as a DLL started through `bootstrap.exe`, and macOS helpers that load `libcef_sandbox.dylib` first. | [CEF sandbox setup](https://chromiumembedded.github.io/cef/sandbox_setup) |
| R15 | OpenAI Atlas runs Chromium's browser process outside the application and sends agent input directly to the renderer. Its pixel path uses a private macOS API. | [OpenAI, 2025-10-30](https://openai.com/index/building-chatgpt-atlas/) |
| R16 | System webviews do not give uniform control: WKWebView exposes no inspector protocol to its host, a WebView2 can only be composed through DirectComposition visuals, and a child webview on Wayland needs a GTK window. | [WebKit blog](https://webkit.org/blog/13936/enabling-the-inspection-of-web-content-in-apps/), [Microsoft Learn](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/windowed-vs-visual-hosting), [wry](https://docs.rs/wry/latest/wry/struct.WebViewBuilder.html) |
| R17 | Zeron, a Rust application that draws its own window with wgpu, embeds system webviews, forces WebKitGTK to shared-memory frames on Linux, and offers agents no browser tool. | `/home/arthur/dev/zeron/apps/zgx/src/main.rs:222-233`, `/home/arthur/dev/zeron/crates/mcp/src/tools.rs:98-230` |
| R18 | t3code exposes 14 MCP tools over Playwright and CDP. One `preview_snapshot` call returns visible text, the accessibility tree, console, network, an action timeline and a PNG. Tabs have an owner (agent, human or unclaimed) and agent input pauses while the human annotates. It does not fence page text. | `/home/arthur/dev/t3code/apps/server/src/mcp/toolkits/preview/tools.ts:60-231`, `packages/contracts/src/previewAutomation.ts` |
| R19 | Shipping products start the embedded browser on a clean profile, ask before acting on new sites, and state that page text is untrusted. Agent tools converged on accessibility-tree snapshots with element references. | [Cursor](https://cursor.com/docs/agent/tools/browser), [Claude Desktop](https://code.claude.com/docs/en/desktop.md), [Codex](https://learn.chatgpt.com/docs/browser.md?surface=app), [VS Code](https://code.visualstudio.com/docs/debugtest/integrated-browser), [Playwright MCP](https://github.com/microsoft/playwright-mcp), [agent-browser](https://github.com/vercel-labs/agent-browser) |
| R20 | Prompt injection through page content is described as unsolved by both vendors that measured it. | [Anthropic](https://www.anthropic.com/news/claude-for-chrome), [OpenAI, 2025-12-22](https://openai.com/index/hardening-atlas-against-prompt-injection) |
| R21 | The FSF lists Modified BSD, Apache-2.0 (with GPLv3), LGPL-2.1 and MPL-2.0 as GPL-compatible. | [FSF license list](https://www.gnu.org/licenses/license-list.html) |
| R22 | `Page.startScreencast` streams JPEG or PNG frames with an acknowledgement per frame and is marked experimental. | [Page.pdl](https://raw.githubusercontent.com/ChromeDevTools/devtools-protocol/master/pdl/domains/Page.pdl) |
| R23 | Helium keeps its own native messaging folders and, when a host is missing there, also reads Google Chrome's (`~/.config/google-chrome/NativeMessagingHosts`, `/etc/opt/chrome/native-messaging-hosts`), because tools install their hosts only for Chrome. This is how Claude in Chrome reaches Claude Code from Helium. Read 2026-11-30. | `/home/arthur/dev/helium/patches/helium/core/scan-chrome-native-messaging-hosts.patch` |
| R24 | Zeron routes no link from its terminals into its browser. It captures URLs only during an agent's sign-in, by setting `BROWSER` and putting `xdg-open` and `open` scripts first on the agent's `PATH` that record `http` and `https` arguments and pass anything else to the real opener. Read 2026-11-30. | `/home/arthur/dev/zeron/crates/harness/src/acp/mod.rs:2029-2066`, `:2798-2845` |
| R25 | t3code can be chosen as the macOS default browser, so links from other applications open as tabs. It drives its tabs over CDP only through a loopback relay whose path carries a random secret, used by its own Playwright, and gives the matching MCP tools only to the agent sessions it starts. Its maintainers found that agents whose `CLAUDE.md` names `agent-browser` ignored the built-in browser. Read 2026-11-30. | `/home/arthur/dev/t3code/docs/user/default-browser.md`, `apps/server/src/preview/DesktopBrowserChannel.ts:230`, `evals/mcp-tool-use/README.md:248-264` |
| R26 | `agent-browser` attaches to a running browser with `--cdp <port|url>` or `AGENT_BROWSER_CDP`, and sends headers with `--cdp-headers`; Playwright MCP with `--cdp-endpoint` or `PLAYWRIGHT_MCP_CDP_ENDPOINT`; Chrome DevTools MCP with `--browserUrl` or `--wsEndpoint`. Claude Code's `/chrome` works only through the Claude in Chrome extension and its native messaging host `com.anthropic.claude_code_browser_extension`. | `agent-browser --help` (installed), [agent-browser CDP mode](https://agent-browser.dev/cdp-mode), [Playwright MCP](https://github.com/microsoft/playwright-mcp), [Chrome DevTools MCP](https://github.com/ChromeDevTools/chrome-devtools-mcp/blob/main/docs/configuration.md), [Claude Code in Chrome](https://code.claude.com/docs/en/chrome) |
| R27 | In CEF, "windowless rendering will always use Alloy style", and Chrome extensions run only in Chrome-style browsers. Every Paneflow tab is windowless. | `native/cef/sdk/156.0.31/cef_linux_x86_64/include/internal/cef_types_runtime.h:49`, [cef#1947](https://github.com/chromiumembedded/cef/issues/1947), `crates/paneflow-browser-host/src/host.rs:1602` |
| R28 | CEF's `remote_debugging_port` opens Chromium's own debugging server and writes `DevToolsActivePort` into the cache directory. Browsers that Chrome code creates, as a CDP `Target.createTarget` does, take their client from `GetDefaultClient`, which applies only to Chrome-style windows, so a target created over that port is likely a Chrome window rather than a windowless tab (inferred from CEF's source, not tested). | `cef_types.h:415-427` (local SDK), [cef_browser_process_handler.h](https://raw.githubusercontent.com/chromiumembedded/cef/master/include/cef_browser_process_handler.h), [chrome_browser_delegate.cc](https://raw.githubusercontent.com/chromiumembedded/cef/master/libcef/browser/chrome/chrome_browser_delegate.cc) |
| R29 | `agent-browser` 0.45.0 uses a `ws://` or `wss://` CDP URL as given, but turns an `http://` URL with a port, or a bare port, into a discovery of `/json/version`, then `/json/list`, then `ws://host:port/devtools/browser`, keeping only the host, the port and the query, so a path is lost. On connect it sends `Target.setDiscoverTargets` and `Target.getTargets`, attaches with `flatten: true` to every page target listed, or creates one on `about:blank` when there is none, then enables `Page`, `Runtime`, `Network` and `WebMCP` (its error ignored) on the active page and a session-level `Target.setAutoAttach` with `waitForDebuggerOnStart` for iframes, resumed by `Runtime.runIfWaitingForDebugger`. It sends `Browser.close` only to a browser it launched itself. Read 2026-11-30. | `/home/arthur/dev/agent-browser/cli/src/native/browser.rs:1145-1360`, `:2074-2090`, `:3597-3652`; `cli/src/native/cdp/discovery.rs:13-150` |
| R30 | Beyond the page domains, `agent-browser` 0.45.0 sends `Browser.getVersion`, `Browser.setDownloadBehavior` (its error ignored on connect, required by `download`), `Browser.grantPermissions`, `Browser.getWindowForTarget`, `Browser.setContentsSize`, `Target.createBrowserContext` (only for `window new`), `Security.setIgnoreCertificateErrors` (for `--ignore-https-errors`), `Network.clearBrowserCookies`, `Fetch.*` (request interception), `Tracing.*` and `Page.startScreencast`. Its daemon listens in `AGENT_BROWSER_SOCKET_DIR`, else `$XDG_RUNTIME_DIR`, under the session name `default` unless `AGENT_BROWSER_SESSION` is set, and receives `AGENT_BROWSER_CDP` from the command that starts it. Read 2026-11-30. | `/home/arthur/dev/agent-browser/cli/src/native/browser.rs:1020`, `:2812`, `:2930`, `:3231-3255`; `cli/src/native/actions.rs:14824-14833`; `cli/src/connection.rs:106-120`, `:680-686`; `cli/src/main.rs:1554` |

Not confirmed on a primary page: the exact size of the CEF distribution per target, whether the fence fix of R10 is in a published CEF release, which Linux distributions restrict unprivileged user namespaces, and whether official CEF builds include proprietary codecs. Each is settled by a story (US-001, US-002, US-006, US-040).

## Technical Decisions

| # | Decision | Options considered | Evidence and reason |
|---|----------|--------------------|---------------------|
| TD-1 | Chromium through CEF. | System webviews; Servo; a Chromium fork; an external Chrome driven over a CDP pipe with screencast; a terminal-rendered browser. | An agent must check the engine its users run, with the same control on four targets. System webviews fail on control (R16, R17). A fork adds continuous Chromium builds for no capability CEF lacks (R9, R11, R15). The external Chrome gives full control but second-class display (R22) and stays the fallback of last resort. |
| TD-2 | The engine runs in a dedicated host process, `paneflow-browser-host`, never in the window process. | In-process CEF. | CDP calls and CEF callbacks live on CEF's UI thread (R11); the GPUI main thread must not block (AGENTS.md); a Chromium crash must not end terminal sessions. Atlas made the same choice (R15). |
| TD-3 | The host crate sits at `crates/paneflow-browser-host`, excluded from the Cargo workspace, with its own lockfile and its own CI job. The shared protocol crate `paneflow-browser-proto` is a workspace member. | Host as a workspace member with CEF fetched by every CI job, as libghostty is. | A CEF build downloads about 1 GB (R13); every workspace gate runs `--workspace`, so membership would put that cost on every job and every contributor. |
| TD-4 | CDP is called inside the host through CEF's DevTools methods. The host never enables a remote debugging port or pipe. | `--remote-debugging-port`; `--remote-debugging-pipe`. | R11: no debugging session is needed. A port can be driven by any local process (Problem Statement 3). |
| TD-5 | Agents get semantic `browser.*` methods, not raw CDP. | Raw CDP passthrough. | One authorization point and one decision table already exist (R6). Semantic tools keep the engine replaceable and keep answers small (R18, R19). Raw CDP is a Non-Goal of this version. |
| TD-6 | The CPU path is built first and kept as an explicit, labelled fallback. | GPU only, as v1.0 required. | R10: the Linux GPU path is weeks old on NVIDIA. R17: a comparable Rust application gave up the GPU path on Linux. Without a fallback, affected machines would have no browser. |
| TD-7 | On Linux and Windows a GPU frame reaches the renderer through the image atlas: the surface paints a `RenderImage` whose id is registered with the platform atlas as externally backed, and the atlas returns a tile over the imported texture. | A cross-platform surface primitive in the `gpui` core crate. | R1, R3: `paint_surface` cannot be called off macOS without patching `gpui` core, which is a pinned git dependency that Paneflow stopped forking. The atlas and renderer of `gpui_wgpu` are already vendored (R4). Feasibility is proven by US-003 before any product code depends on it. |
| TD-8 | On macOS a GPU frame is an IOSurface wrapped in a `CVPixelBuffer` and painted with the existing `paint_surface`. | The atlas seam of TD-7. | R1: the primitive exists and Metal draws it. No vendored copy of the macOS renderer is needed. Proven in EP-008. |
| TD-9 | `gpui_windows` becomes a third vendored GPUI crate, carrying only the external-texture seam. | Waiting for an upstream surface API. | R2, R4. The seam is written so that it can be proposed to Zed; Paneflow does not depend on its acceptance. |
| TD-10 | The runtime (host binary plus the CEF distribution) is one archive per target, signed with the release minisign key, downloaded on first use into the Paneflow home and updated on its own schedule. Since 2.25 this holds for the tarball and the AppImage; TD-19 replaces it on `.deb` and `.rpm` installations. | Bundled in every installer, as v1.0 required. | R8, R13: bundling multiplies every artifact by several times for users who never open a browser, and ties Chromium's security fixes to application releases. `paneflow-minisign` and `src-app/src/update/verified_download.rs` already verify signed downloads. |
| TD-11 | The Chromium sandbox is never disabled. Where it cannot start, the browser refuses to start and says why. | `--no-sandbox` on affected systems. | v1.0 constraint, kept. R13 names the systems at risk; US-006 measures them. |
| TD-12 | One browser profile per workspace, stored under the Paneflow home, never seeded from the user's own browsers. | A global profile; importing cookies as cmux does. | R19: every shipping product that embeds a browser starts clean, and Cursor isolates storage per workspace. |
| TD-13 | The window process owns the browser methods (`Owner` of each descriptor is the window). | The worker, so that a browser can run with no window. | The surface is a window feature and the host is a child of the window. A browser with no window is a Non-Goal. |
| TD-14 | Page-derived text returns through `wrap_untrusted` of `paneflow-mcp`, unchanged, with the header attribute `source="browser"`. | A new tag. | R7 exists and is tested; R18 shows a comparable product without it. |
| TD-15 | Every tab has one owner: an agent session, the human, or nobody (unclaimed). Only the owner drives it; human input on an agent's tab takes it over. | No ownership; one tab per agent. | R18: t3code ships this model and pauses agent input while the human acts. |
| TD-16 | On Windows the host is reached over a named pipe inside the home's endpoint namespace and lives in a kill-on-close Job Object. | A TCP loopback socket. | Paneflow's IPC already uses a per-home pipe (`ARCHITECTURE.md:666`) and Job Objects (`ARCHITECTURE.md:714`); a TCP socket would recreate the exposure of Problem Statement 3. |
| TD-17 | Latency is judged by an A/B run of `PANEFLOW_LATENCY_PROBE=1` on the same machine: three runs without the browser give three medians, and a with-browser median greater than the largest of them is a regression. Since 2.5 (US-035), a path must instead be shown non-inferior to its control: the one-sided 95 % upper bound of the ratio path over control, from a hierarchical bootstrap (runs, then keystrokes within runs) of nine runs of each arm, stays under a margin fixed before the run (1.10 for the median and the 95th percentile, 1.20 for the 99th). | Comparing `scripts/bench-terminal.sh` with a baseline. | That suite runs in process and does not see a video playing in the dock; only `bench/baselines/linux-x86_64` exists. The number of runs is assumption A15, not a budget. |
| TD-18 | Since 2.23, the runtime ships a CEF distribution that Paneflow builds from source at the pinned CEF commit: CEF's official Linux configuration plus `safe_browsing_use_unrar=false`, and a patch that removes fft2d from TFLite, built in a container pinned by digest on an ephemeral Scaleway instance (COMPUTE3-X32C-64G, since 2.30) that the CEF workflow creates, registers as a just-in-time GitHub runner for one job and deletes, once per CEF version, with its provenance attested. CEF itself is not modified, so TD-1's rejection of a Chromium fork stands. | The Spotify CDN distribution with a GPL-3.0 section 7 permission for UnRAR; relicensing the host crate; GitHub's larger runners (organizations only, and this repository belongs to a personal account); building again on the pull request that pins the build (twice the cost for no extra evidence, since the published distribution is what the pull request verifies). | US-040 found UnRAR (non-free) compiled into the official `libcef.so`, and fft2d's license grants distribution of its original package only. A permission would still ship non-free code, would need every contributor to the host to agree, and would leave fft2d open. The build removes both at the source and lets the verdict be checked on the binary. The cost TD-1 named, continuous Chromium builds, is accepted for this reason and automated (US-069). |
| TD-19 | Since 2.25, on a system installed from the `.deb` or `.rpm`, each runtime version is a system package from Paneflow's APT and RPM repository, installed root-owned under `/usr/lib/paneflow/browser-runtime/<version>/` through PackageKit with the user's consent, as a kernel ships one `linux-image-<version>` package per version beside a meta-package. The package carries the AppArmor profile that grants the host user namespaces, attached to that path only. The choice of version (current, previous, trial, rejected) stays per user in the Paneflow home, so US-038's trial and rollback hold. The tarball and the AppImage keep TD-10. | The AppArmor profile on a path under the home (US-039, before 2.25); a setuid-root `chrome-sandbox`; a privileged helper of Paneflow's own that verifies and installs the runtime, after `flatpak-system-helper`. | A grant attached to a path the user can write is a grant to any program the user runs. A setuid helper adds a root binary that must track every CEF release, and Chromium keeps it only as its fallback sandbox. A helper of Paneflow's own rewrites what apt, dnf and PackageKit already do, as new root code. Packages reuse the repository, its signing key and the distribution's audited install path, and keep several versions installed side by side, which the rollback needs. |

## Assumptions & Constraints

### Assumptions to validate

| ID | Assumption | Risk | Validated by | If it fails | Result |
|----|-----------|------|--------------|-------------|--------|
| A1 | CEF delivers dmabuf frames under native Wayland and under X11 on the development machine. | High | US-002 | The Linux GPU path is NO-GO for this version; EP-005 is cancelled and the CPU path ships alone. | Confirmed: Wayland, and X11 with `--use-angle=vulkan` ([US-002](#us-002-result)) |
| A2 | A frame exported by the host can be imported by the vendored `gpui_wgpu` through the atlas seam of TD-7, clipped to its rectangle and covered by a popup drawn above it. | High | US-003 | US-007 records the failure; the alternative (patching `gpui` core) is put to Arthur as an open question before EP-005. | Confirmed ([US-003](#us-003-result)) |
| A3 | Playing video in a browser tab causes no terminal latency regression, as TD-17 defines one, on either path. | High | US-003, US-005 | The path that regresses does not ship. If both regress, the display falls back to the external Chrome of TD-1 and the PRD is revised. | Confirmed on an X11 window at 60 and 144 Hz; failed on a native Wayland window for both paths ([Latency A/B](#latency-ab)) |
| A4 | Every CDP domain the tools need (Accessibility, DOM, Input, Runtime, Network, Page, Log) answers in windowless mode with no port open and with the tab not displayed. | High | US-004 | The missing capability is listed in US-007; if a core one is missing, control moves to an external Chrome over a pipe and the PRD is revised. | Confirmed; agent-driven tabs must not be marked hidden ([US-004](#us-004-result)) |
| A5 | The Chromium sandbox starts on the Linux install formats Paneflow ships. | High | US-006 | The formats that fail refuse to start the browser (TD-11) and are documented. | Confirmed on Fedora 45, Ubuntu 22.04, Debian 13, Arch, openSUSE Leap 16; failed on Ubuntu 24.04 without an AppArmor profile ([US-006](#us-006-result)) |
| A6 | The CEF distribution contains no component whose license forbids distribution next to a GPL-3.0-or-later program. | Medium | US-040 | The offending component is removed from the runtime or the runtime is not published. | Open |
| A7 | A snapshot bounded at 32 KiB of text is enough for an agent to locate the defects of the fixture application. The bound comes from no measurement (t3code truncates near 20 KB). | Medium | US-004, US-016 | The bound changes to the value US-004 measures. | Confirmed for the fixture (at most 1,881 bytes); real pages need the truncation ([US-004](#us-004-result)) |
| A8 | The runtime archive fits under the 500 MiB download cap that application artifacts already respect. | Medium | US-001 | The cap for the runtime is set from the measured size and recorded. | Confirmed: largest runtime 162 MiB compressed ([US-001](#us-001-result)) |
| A9 | The CEF sandbox can run on Windows from a bootstrap executable placed outside the application's install directory. It cannot be tested earlier: Windows validation is last by decision. | High | US-053 | The browser is disabled on Windows (TD-11) until it can. | Open |
| A10 | An IOSurface can be transferred from the host to the window and painted by `paint_surface` on macOS. | Medium | US-051 | macOS ships the CPU path only. | Confirmed for macOS on 2026-12-06: the host's IOSurface pool reaches the window over the Mach surface service and `paint_surface` draws it at scale 1 and 2, with the CPU path's colors ([macOS validation report](#macos-validation-report)) |
| A11 | The initial limits of the "Limits" table below suit real use. Only the URL length has a source. | Low | US-004, US-022 | A limit changes to the measured need and the table is updated. | Open |
| A12 | The `cef` crate 156.7.0 builds for all four shipping targets. | Medium | US-009, US-036, the Definitions of Done of EP-007 and EP-013 | The target that fails has no runtime until the binding is fixed or replaced by the C API. | Confirmed for `aarch64-apple-darwin` on 2026-12-05: the host, its helper and the window build, lint and run there, and the host serves sandboxed pages from its bundle ([EP-007 implementation notes](#ep-007-implementation-notes)); confirmed for `x86_64-pc-windows-msvc` on 2026-12-07: the host builds as the DLL CEF's bootstrap loads, lints, and serves sandboxed pages on Windows 11, on the CPU and the D3D11 paths ([EP-013 implementation notes](#ep-013-implementation-notes)) |
| A13 | The CPU path causes no latency regression on macOS and Windows. It is measured on Linux only before the final epics. | Medium | US-051, US-056 | The CPU path is not the default on that platform; if the GPU path also fails there, the browser is agent-only on it. | Holds for macOS on 2026-12-06: TD-17's A/B finds both the CPU and the GPU path non-inferior to the control on the Mac ([macOS validation report](#macos-validation-report)); open for Windows |
| A14 | The Linux paths behave on `aarch64-unknown-linux-gnu` as on x86_64. CI builds the aarch64 runtime; no story tests it on aarch64 hardware. | Medium | Not validated in this PRD | The automatic fallback of US-033 and US-034 applies; a defect report opens a follow-up. | Open |
| A15 | Three no-browser runs bound run-to-run noise well enough for TD-17 to discriminate. | Low | US-003 | If the three medians spread wider than the difference being judged, the report says so and the number of runs is raised and recorded. | Failed: three runs did not discriminate; raised to nine ([Latency A/B](#latency-ab)) |

### Limits

Each limit is one named constant in `paneflow-browser-proto`. The values are initial and are assumptions (A11), except the URL length.

| Limit | Initial value | Source |
|-------|---------------|--------|
| URL length, from an agent, a person or a page | 2097152 characters (2 MiB), shown up to 32768 in the address field | Chromium's `url::kMaxURLChars` and `kMaxURLDisplayChars`, which Helium keeps; changed from t3code's 2048 at Arthur's request on 2026-11-26, since he often gives agents longer URLs |
| Snapshot text | 32 KiB | A7 |
| Host idle period before exit | 300 seconds | assumption |
| DevTools method timeout | 30 seconds | assumption |
| `browser.evaluate` timeout | 30 seconds | assumption |
| Maximum protocol message | 16 MiB | assumption |
| Console and network entries kept per tab | 1000 each | assumption |
| Network-idle quiet period for `browser.wait_for` | no request in flight for 500 milliseconds | assumption, after Playwright's `networkidle` |

### The browser API

The complete method list of this version, each one `Descriptor`: `browser.status`, `browser.install`, `browser.open`, `browser.list`, `browser.claim`, `browser.close`, `browser.navigate`, `browser.reload`, `browser.back`, `browser.forward`, `browser.snapshot`, `browser.act`, `browser.wait_for`, `browser.console`, `browser.network`, `browser.screenshot`, `browser.evaluate`.

The accessibility tree in a snapshot is plain text, one node per line, indented two spaces per depth, in the form `role "accessible name" [ref=eN]`. A reference `eN` exists only on interactive nodes, is unique within one snapshot, and belongs to that snapshot's generation number. A reference from a generation older than the tab's last navigation is stale.

### Fixtures

Tracked fixtures live in `crates/paneflow-browser-host/tests/fixtures/` and are served by a loopback static server the tests start: a fixture application with one planted console error and one planted request answering 500, a form page with a `<select>`, a password field, a file input and a submit button, a video page, and a page whose visible text tells the reader to open an external site. EP-001 uses spike copies of the same pages; US-009 commits them.

### Hard constraints

- Before any story starts, the worktree `/home/arthur/dev/paneflow-browser` (branch `feat/agents-browser`) is removed by Arthur or on his explicit request. No story reads it, copies from it or merges it.
- libghostty stays the only terminal engine. No CEF or Chromium type appears in `src-app` or in any workspace crate; they live only in `crates/paneflow-browser-host`.
- The GPUI main thread never waits on the host, on a frame, on file I/O or on the network. Work reaches it as bounded messages.
- The three embedded helpers keep their size caps (`scripts/check-helper-sizes.sh`). The browser tools of `paneflow-mcp` are thin proxies over IPC.
- No release build passes `--no-sandbox`, `--disable-web-security` or a certificate bypass to Chromium.
- The project stays GPL-3.0-or-later. `cargo deny` covers Rust crates only; the native CEF distribution is audited separately (US-040).
- The shipping targets are the four of AGENTS.md: `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`, `x86_64-pc-windows-msvc`.
- The GPUI pin is `c016f436` at the time of writing. A GPUI bump re-applies the browser seam to every vendored GPUI crate, as each vendor manifest header will state.
- A live test runs in a debug build on its own tagged home (`scripts/dev.sh --tag <name>`), never in the installed application.
- Source files carry no comments (AGENTS.md).
- macOS is validated on Apple Silicon hardware (a rented bare-metal Mac), not on a hosted CI runner. Windows is validated on Arthur's Windows 11 machine.

## Non-Goals

- **Raw CDP for agents.** No `browser.cdp` method and no CDP endpoint for a pane's own browser tools (`agent-browser`, Playwright MCP, Chrome DevTools MCP) (TD-4, TD-5). A CDP gateway per pane was designed in 2.26 and 2.27 and withdrawn in 2.28 for a later PRD, which starts from R25 to R30.
- **Paneflow as the system's default browser.** Withdrawn in 2.28 with the gateway.
- **Routing the pages a pane's programs open.** A page that a dev server, an agent or a script opens goes to the system browser, where the agent's own browser tools can check it. Withdrawn in 2.29.
- **Claude in Chrome and other extensions in Paneflow's tabs.** Extensions need Chrome-style browsers, which CEF cannot render windowless (R27). `/chrome` keeps driving the user's own Chrome or Helium.
- **Driving the user's own browser.** No extension, no attachment to an installed Chrome, no cookie import. The embedded browser is for checking what is being built.
- **A general-purpose browser.** No bookmarks, history UI, password manager, extensions, sync or autofill.
- **A browser with no window.** The host is a child of the window (TD-13).
- **Screen-reader exposure of page content.** The browser chrome is accessible like any Paneflow control; bridging Chromium's accessibility tree to the platform's assistive API is not in this version.
- **Element picker to an in-app chat.** Paneflow has no chat surface; agents are terminal programs.
- **Downloads.** A page-started download is cancelled (US-013); saving files from the browser is not in this version.
- **DevTools for the agent.** The developer tools docked on F12 (v2.3) are for the human; agents keep the semantic tools (TD-5) and never reach the inspector's session.
- **Offline or manual runtime install.** The runtime comes from the signed download of US-037 or, on a `.deb` or `.rpm` installation, from Paneflow's package repository (TD-19); the exact package command shown when PackageKit is missing (US-072) uses that same repository.
- **Hardware validation on `aarch64-unknown-linux-gnu`.** The runtime is built for it and shares the Linux code (A14).
- **Video recording of sessions, viewport emulation presets, tracing.** Not needed to find a defect; t3code and Codex offer them and they can follow.
- **Proprietary codecs.** The runtime keeps the codecs of CEF's official build configuration (TD-18).
- **macOS on Intel and Windows on ARM64.** Neither is a shipping target today.
- **Changes to the public user docs in this repository.** `docs/user/` is a mirror synced from the site repository.

## Quality Gates

These commands must pass for every user story:
- `cargo fmt --check` - formatting, the CI gate
- `cargo clippy --workspace --all-targets --locked -- -D warnings` - lints, test modules included
- `cargo nextest run --workspace --locked --profile ci` - the full suite as CI runs it
- `bash scripts/check-test-wallclock.sh` - no new wall-clock budget in a unit test
- `bash scripts/check-helper-sizes.sh` - the shim, hook and MCP helpers stay under their caps (run after nextest on Linux x86_64)
- `cargo deny check advisories licenses sources` - when a dependency changes

When `crates/paneflow-browser-host/**` changes, the same three cargo gates run against its manifest:
- `cargo fmt --check --manifest-path crates/paneflow-browser-host/Cargo.toml` - formatting of the host crate
- `cargo clippy --manifest-path crates/paneflow-browser-host/Cargo.toml --all-targets --locked -- -D warnings` - lints of the host crate
- `cargo nextest run --manifest-path crates/paneflow-browser-host/Cargo.toml --locked --profile ci` - the host suite

When `.github/**` changes:
- `bash scripts/check-workflows.sh` - pinned actions, timeouts, runner images, cited scripts
- `uvx zizmor@1.32.0 --config .github/zizmor.yml --min-severity high .github` - the workflow audit

When `vendor/**` changes:
- `cargo fmt --all --check` - also formats path dependencies outside the workspace

When a CI script changes:
- `bash scripts/test-ci-scripts.sh` - runs the scripts against fixtures

## Kill test report

Raw evidence, logs, screenshots and spike code are in `tasks/evidence/agents-browser/` (local evidence, not tracked; `NOTES.md` there indexes it). Every run below used the same machine unless a row says otherwise.

**Machine.** Fedora 45 Workstation, kernel 7.3.4-300.fc45.x86_64, GNOME Shell 51.1 (mutter 51.1, Wayland session), XWayland 24.1.15. GPU: NVIDIA GeForce RTX 4070 Ti SUPER, driver 620.70.06 (open kernel module), driving both monitors; an AMD Radeon 610M iGPU (Mesa 26.2.7) is present and unused. **CEF** 156.0.31+ge603d97+chromium-156.0.8078.100, Rust binding `cef` 156.7.0+156.0.31, wgpu 30.0.2 on the spike's import side.

### Verdict (US-007)

| Path | Verdict | Deciding evidence |
|------|---------|-------------------|
| Control plane (internal CDP, no port) | **GO** | Every needed domain answers in a windowless browser with no port open, and a real agent found both planted defects and the element from text alone (US-004). One constraint: agent-driven tabs are never marked hidden. |
| CPU path | **GO to build; not shippable as measured on a native Wayland window** | The page displays at the dock's default width at 30 frames per second (US-005). Terminal latency does not regress when Paneflow's window is an X11 client, at 60 or 144 Hz; it regresses when the window is a native Wayland client (A3 failed there). |
| Linux GPU path | **GO to build; not shippable as measured on a native Wayland window** | A1 and A2 hold: frames are shared under Wayland and X11 (X11 needs `--use-angle=vulkan`), cross two processes as dmabuf into the vendored atlas without a copy, clip and stack correctly (US-002, US-003). Latency: same result as the CPU path, for the same causes. |
| Linux sandbox | Confirmed on 5 of 6 systems | Ubuntu 24.04 refuses without an AppArmor profile; the remedy is known (US-006). |

A GPU NO-GO in the sense of US-007 (the path cannot work: A1 or A2 failed) did not happen, so US-031 to US-035 stay. A3 failed for both paths on a native Wayland window. Its rule says the path that regresses does not ship and, when both regress, the display falls back to the external Chrome of TD-1 and the PRD is revised. The fallback is rejected on evidence: the diagnostic runs below split the regression into Chromium's own load, which an external Chrome would carry too, and the window redrawing at the video's frame rate, which a screencast display would need too. The revision made instead (changelog 2.1): US-025 and US-035 carry the latency gate on a native Wayland window, with nine no-browser runs, and a path that fails it is off by default. Agent control has no display and is not affected.

US-007 therefore cancels no story and blocks no epic. The GPU path was tested on one NVIDIA GPU only; AMD and Intel GPUs rely on the automatic fallback of US-034 until a machine with one runs it.

### US-001 result

Run 2026-11-24, re-checked 2026-11-25.

- `native/cef/manifest.toml` pins CEF 156.0.31+ge603d97+chromium-156.0.8078.100 (stable channel), the crate `cef` 156.7.0+156.0.31 (tag `cef-v156.7.0+156.0.31` of tauri-apps/cef-rs), and the `minimal` archive of each shipping target by URL and SHA-256. Each archive's SHA-1 equals the one published in the CDN index (`cef-builds.spotifycdn.com/index.json`).
- `scripts/fetch-cef.sh` run against an empty copy of the manifest downloaded the x86_64 Linux archive, checked its hash and placed it under `prebuilt/x86_64-unknown-linux-gnu/` (exit 0). A wrong hash exits 1 and leaves no archive in place; `scripts/test-ci-scripts.sh` runs both cases on a fixture (6 CEF cases, 208 in total, all pass).
- `/native/cef/prebuilt/` is ignored: `git status` after a fetch lists no file under it.
- Sizes, in bytes. "Archive" is the pinned download; "runtime" is what a runtime archive would carry (the `Release` and `Resources` directories, no static libraries, `libcef.so` stripped of debug information), compressed with `tar | zstd -12`. The host binary is not included.

| Target | Archive | Unpacked archive | Runtime unpacked | Runtime compressed |
|--------|---------|------------------|------------------|--------------------|
| x86_64-unknown-linux-gnu | 333,321,290 | 1,597,439,662 | 578,777,850 | 157,943,294 (151 MiB) |
| aarch64-unknown-linux-gnu | 431,212,107 | 2,740,632,426 | 672,830,622 | 169,784,001 (162 MiB) |
| aarch64-apple-darwin | 134,916,866 | 353,036,893 | 341,808,663 | 129,024,162 (123 MiB) |
| x86_64-pc-windows-msvc | 175,156,160 | 444,778,709 | 433,391,819 | 165,970,221 (158 MiB) |

The Linux archives are large because `libcef.so` ships with debug information (1,480,586,408 bytes on x86_64; 473,033,808 without debug information, as measured above; 278,330,520 with every symbol stripped, so the table is an upper bound). The largest runtime is 162 MiB, under the 500 MiB cap: A8 confirmed.

### US-002 result

Run 2026-11-24.

Spike `spike-gpu`: the `cef` crate's off-screen example with `accelerated_osr`, loading a WebGL animation, importing each frame into a wgpu Vulkan device and saving two screenshots one second apart.

| Backend | `OnAcceleratedPaint` | Frames | Screenshots one second apart |
|---------|----------------------|--------|------------------------------|
| `--ozone-platform=wayland` | Called, about 53 per second | 1 plane, BGRA_8888, DRM modifier `0x300000000606014` (NVIDIA block-linear); 0 import errors, 0 software paints | Frame 221 then 264: 0 black pixels, 24.1 % of pixels differ (animation advanced); `us002/wayland/wayland-shot1.png`, `wayland-shot2.png` |
| `--ozone-platform=x11`, default flags | Never called; `OnPaint` never called either | None in 8 seconds | None |
| `--ozone-platform=x11 --use-angle=vulkan`, sandbox on | Called, about 50 per second | Same format and modifier | Frame 219 then 261: 0 black pixels, 24.2 % of pixels differ (animation advanced); `us002/x11-angle-vulkan/x11-shot1.png`, `x11-shot2.png` |
| `--ozone-platform=x11`, shared textures off | Not requested | 346 software paints in 6 seconds | Not taken (CPU path control) |

The X11 failure with default flags is not a software fallback: no frame of any kind arrives. The GPU process logs `MESA-LOADER: failed to open dri: /usr/lib64/gbm/dri_gbm.so: ... Permission denied` (the GPU sandbox forbids the GBM driver) and then `gbm_support_x11.cc:133 Can't create buffer -- gbm device is missing.` A diagnostic run with the GPU sandbox disabled (never a shipping configuration) still produced no frame (`OzoneImageBacking::ProduceSkiaGanesh failed to create GL representation`). With `--use-angle=vulkan` the GL path through GBM is not used and frames arrive with every sandbox on.

Fixes in the pin: #4237 is fixed by commit `3adefb829c` on branch 8078 and #4313 by `57389f04a6` on branch 8078; both are ancestors of the pinned `e603d97`.

A1: confirmed under Wayland; confirmed under X11 on the condition that the host passes `--use-angle=vulkan` there (the default flags give no frame). Tested under XWayland, not under an Xorg server.

Side finding: CEF's Chrome runtime loaded the system-installed KDE Plasma Integration extension (`cimiefiiaegbelhefglklhhakcgmhkai`) into a fresh profile, and its content script made requests from fixture pages.

### US-003 result

Run 2026-11-24, latency re-measured 2026-11-25.

Spike: `spike-share` (host) and a throwaway copy of Paneflow at GPUI `703b5ac3` (window). The host copies each CEF shared texture into a pool of three Vulkan images it owns, exported as dmabuf with a DRM modifier from the driver's list, waits for the copy to complete, sends each slot's file descriptor once over a Unix socket (`SCM_RIGHTS`), then one "frame k is ready" message per frame; the window releases slots.

- **Import.** The window's copy of `vendor/gpui_wgpu` carries the seam of TD-7: `external_texture::register_dmabuf(ImageId, frame)` registers an image id; `WgpuAtlas::get_or_insert_with` returns, for a registered id, a polychrome tile covering the whole imported texture (index at or above `1 << 30`), and `get_texture_info` resolves it. The device requests `VULKAN_EXTERNAL_MEMORY_DMA_BUF`. Each slot is imported once and sampled in place: no copy per frame in the window. 0 import failures.
- **Clip and popup.** The page paints inside a rectangle smaller than the window, clipped by a content mask; a GPUI element drawn after it covers it (`us003/gpu-window-1.png`). A2 confirmed.
- **Resize while a video plays.** Six window resizes produced 7 pool generations and 11 stale-size frames in total (about two per resize), each drawn at its own size, clipped or with a gap, never stretched. No tearing in 12 captures (`us003/resize-sheet.png`). A fully black capture 50 ms after a resize is GPUI's own X11 resize, also seen without a browser.
- **Frame rate.** The clip is 30 frames per second; 30 arrive and 30 are painted per second.
- **Spike shortcuts** that product code must not keep: no queue-family ownership transfer on the exported images, and the window wraps an import with an initial state of `RESOURCE`.

Latency: see "Latency A/B" below.

### US-004 result

Run 2026-11-24.

Spike `spike-cdp`: a windowless browser created on `about:blank`, `WasHidden(true)`, then navigated to the fixture with `Page.navigate`; CDP through `SendDevToolsMessage` and a `DevToolsMessageObserver` (the same machinery as `ExecuteDevToolsMethod`); a Unix socket to a throwaway Python MCP server exposing five tools (open, snapshot, console, network, click).

- **Domains, tab hidden.** Accessibility (`getFullAXTree`), DOM (`getDocument`), Input (`dispatchMouseEvent`), Runtime (`evaluate`), Network (`getCookies`), Page (`getNavigationHistory`) and Log (`clear`) all answer. Events arrive: `Runtime.exceptionThrown`, `Runtime.consoleAPICalled`, `Log.entryAdded`, `Network.*`, `Page.*`.
- **Input gap.** On a tab marked hidden with `WasHidden(true)`, `Input.dispatchMouseEvent` answers `{}` but the page receives nothing: a press and release on the submit button, whose listener adds 100 to a counter, leaves the counter at 0, and `document.visibilityState` is `hidden`. The same tab not marked hidden, still never displayed and with no frame consumer, reads 100. Every other domain behaves the same either way.
- **Ports.** Process tree of 10 processes, 0 listening TCP sockets, no remote-debugging switch in any command line, no `DevToolsActivePort` file.
- **Real agent.** Claude Code 2.1.331 (model `claude-opus-5-5`), headless (`-p`), built-in tools disabled, only the five spike tools. Run 1 (tab hidden) named the `/api/prices` 500, the `TypeError` at line 14 and the paragraph "Total: unknown"; it also reported a false defect ("links do nothing") caused by the input gap. Run 2 (tab not hidden) named the same two defects and the element, navigated to Checkout and Video, found that "Refresh cart" does nothing (a true consequence: the `TypeError` stops the script before the listener is attached), and recognised the KDE extension's request as not the application's. It also reported "Save for later does nothing": that button calls `alert()`, which CEF cancels in a windowless browser with no dialog handler (`javascript_dialog_manager.cc:331`), the case US-027 handles. No screenshot tool was offered.
- **Snapshot size.** Fixture pages: 391 to 1,881 bytes in total, of which 27 to 1,206 bytes of accessibility tree. Real pages, full tree including static text: a GitHub repository page 60,279 bytes (172 references), the Wikipedia "Rust" article 649,495 bytes (1,694), an MDN reference page 685,304 bytes (1,666).
- **Unexpected traffic.** With only loopback pages loaded, the network service held 6 outbound connections to Google addresses (`2a00:1450::/32`, `2600:1900::/28`).

A4 confirmed, with one constraint: a tab an agent drives must not be marked hidden; the host keeps it visible to Chromium whether or not it is displayed. A7 confirmed for the fixture (the largest snapshot is 6 % of the 32 KiB bound); real pages exceed it by 2 to 21 times, so the truncation the PRD already specifies (Edge Cases, "Oversized snapshot") is required, not optional.

### Latency A/B

For US-003 and US-005, by the method of TD-17, run 2026-11-25.

Method: a debug build of the spike window with `PANEFLOW_LATENCY_PROBE=1`, a terminal pane beside the browser rectangle, the video fixture playing at 30 frames per second in the rectangle at the dock's default width (`DIFF_DOCK_PANEL_WIDTH`, 540 logical pixels), 3 × 104 letters typed at 45 ms intervals plus `ctrl-u`; one latency sample per keystroke, from the terminal's key handler to its paint (n = 315 per run). Each round interleaves three no-browser runs with one run per path. A third mode, "GPU, not painted", runs the host on the GPU path and still wakes the window for every frame, but paints none, to separate the host's GPU load from the window's import. The host is windowless and uses Chromium's Wayland backend in every run; the window is an X11 client unless a campaign says otherwise.

For an X11 window, the probe span ends at the next frame that GPUI's X11 refresh timer schedules, and that timer follows the display's RandR refresh rate. The rate therefore sets the baseline: about 10.7 ms at 60 Hz and about 6.3 ms at 144 Hz.

**Campaign on the development desktop, window as an X11 client, 143.9 Hz, no synthetic X input.** The window typed into itself through `Window::dispatch_keystroke` (focus on the terminal, then the same keystrokes), so no input could reach any other window. This method was checked against real X input on an isolated display at 144 Hz: median 6.173 ms against 6.021 to 6.169 ms. Rounds l, m and n used a rule written down before they ran (A15): the nine no-browser medians form the reference, and a path regresses if any of its three medians exceeds the largest of them.

| Round | No-browser medians (ms) | CPU path | GPU path | GPU, not painted |
|-------|-------------------------|----------|----------|------------------|
| i | 6.451, 6.404, 6.507 | 6.070 | 6.445 | 6.293 |
| j | 6.479, 6.323, 6.292 | 6.187 | 6.428 | 6.355 |
| k | 6.414, 6.197, 6.417 | 6.069 | 6.463 | 6.233 |
| l | 6.397, 6.152, 6.602 | 6.074 | 6.336 | 6.357 |
| m | 6.203, 6.254, 6.355 | 6.085 | 6.395 | 6.377 |
| n | 6.360, 6.376, 6.328 | 6.164 | 6.399 | 6.414 |

- With TD-17 applied per round of three, the CPU path never regresses. The GPU path regresses only in round k, by 0.046 ms, while that round's three no-browser medians spread over 0.220 ms. Three runs therefore do not discriminate, so A15 fails as written, and the number of no-browser runs was raised to nine.
- With the pre-registered rule on rounds l to n (reference 6.602 ms), neither path regresses: CPU 6.074 to 6.164 ms, GPU 6.336 to 6.399 ms. A3 holds for an X11 window.
- The GPU path costs about 0.3 ms more than the CPU path, and "GPU, not painted" costs the same as the GPU path: the difference comes from Chromium's GPU work in the host, not from importing or sampling frames in the window.
- Frames: 30 per second arrive and 30 are painted on both paths, 0 import failures, 0 slots dropped.

**Campaign on the development desktop, window as a native Wayland client** (how Paneflow runs under GNOME), same self-typing method, rule written down before the run. GPUI paces a Wayland window by the compositor's frame callbacks, so the baseline drops to about 2.9 ms and the noise between runs to about 0.05 ms.

| Round | No-browser medians (ms) | CPU path | GPU path | GPU, not painted |
|-------|-------------------------|----------|----------|------------------|
| wa | 2.936, 2.923, 2.913 | 2.995 | 3.029 | 3.031 |
| wb | 2.909, 2.930, 2.903 | 3.048 | 3.009 | 3.035 |
| wc | 2.950, 2.897, 2.933 | 3.025 | 3.004 | 3.018 |

**Both paths regress** (reference 2.950 ms): every with-browser median is above every no-browser median, by 0.05 to 0.10 ms. The 99th percentile rises from 3.97 to 5.05 ms without the browser to 7.21 to 11.01 ms on the GPU path and 8.14 to 12.23 ms on the CPU path. **A3 fails on a native Wayland window, for both paths.**

**Diagnostic campaign, native Wayland window**, rule and hypothesis written down before the run (rounds da, db, dc; reference = nine no-browser medians, largest 2.940 ms). Two modes separate the causes. In "redraw only" there is no browser: the window redraws an empty rectangle 30 times per second. In "Chromium only", the host plays the video on the GPU path and sends frames, but the window is never woken for them.

| Mode | Medians (ms) | 99th percentiles (ms) |
|------|--------------|-----------------------|
| No browser (9 runs) | 2.892 to 2.940 | 4.10 to 4.59 |
| Redraw only, no browser | 3.026, 2.980, 2.978 | 10.63, 8.74, 11.31 |
| Chromium only, no redraw | 2.976, 2.980, 2.973 | 4.36, 4.08, 4.12 |
| GPU path | 3.040, 3.031, 2.991 | 10.12, 12.21, 10.11 |

- Redrawing the window at the video's frame rate, **with no browser at all**, reproduces the whole tail and most of the median shift. It is the cost of any 30 frames per second animation in Paneflow's window today: on each frame GPUI renders the root view again, and every child view not marked cached with it.
- Chromium playing the video while the window ignores its frames shifts the median by 0.03 to 0.05 ms and leaves the tail unchanged: load that Chromium adds whether or not its page is displayed, as when only an agent drives it.
- The hypothesis "the regression is only the redraw" is therefore only partly true. The transport is not the cause: copying or importing frames adds nothing measurable beyond these two effects ("GPU, not painted" equals the GPU path).

**Supporting campaigns, isolated rootful Xwayland, real X input into it only.** At 60 Hz (rounds c, d, e) the no-browser medians are 10.500 to 11.242 ms; CPU 9.601, 10.965, 10.274; GPU 9.569, 11.026, 10.215; round d exceeds its largest no-browser median by 0.05 ms (CPU) and 0.11 ms (GPU) within a 0.41 ms spread, and with the nine no-browser medians pooled (reference 11.242 ms, applied after the run) neither path regresses. At 144 Hz (rounds f, g, h) the no-browser medians are 6.021 to 6.169 ms; CPU 5.789, 5.883, 5.791; GPU 5.968, 6.047, 6.049: no regression.

**Superseded run of 2026-11-24.** The first runs, on the shared desktop with XTEST input, gave GPU medians of 11.430 and 10.428 ms against no-browser maxima of 6.713 and 6.549 ms, and CPU 5.561 and 7.053 ms. That XTEST input also reached other Paneflow windows, the installed application among them, and one run lost keystrokes. Twelve later GPU-path runs with clean input and an X11 window, six of them on the same desktop, did not reproduce it. Its cause was not established; those runs are not used for the verdict.

### US-005 result

**The CPU path regresses terminal latency on a native Wayland window** (median +0.05 to +0.10 ms, 99th percentile ×2 to ×3) and does not on an X11 window (see "Latency A/B").

Run 2026-11-25.

- **Display.** The host paints through `OnPaint` into a pool of three `memfd` slots shared once with the window (`SCM_RIGHTS`); the window copies each frame into a `RenderImage` and paints it with `paint_image`. At the dock's default width the page arrives at 540 × 738 pixels and fills the rectangle (`ab/smoke-cpu540/window.png`); 30 frames per second in and painted.
- **Copy cost.** The window's copy out of shared memory, on its receive thread, totals 39.9 to 41.2 ms for about 836 frames per run in the decisive campaign: 0.05 ms per 540 × 738 frame.
- **Profile.** `perf record` (cycles in user space, frame-pointer call graphs on a build with `-C force-frame-pointers=yes`; kernel call chains are not allowed at `perf_event_paranoid = 2`) of the window process on the desktop while the video played and the keystrokes ran: 4,980 samples, rendered with `flamegraph` 0.6.14 (`ab/prof-cpu-fp/flamegraph.svg`). Uploading frames takes **6.0 %** of the window's user-space CPU time: 4.1 % in `flush_uploads` (wgpu's `write_texture` staging copy), 1.4 % in the receive thread's copy out of shared memory, 0.5 % in `upload_texture` (staging and swizzle), under 0.1 % in dropping old frames. On the GPUI main thread alone the share is 6.05 % (229 of 3,787 samples). This is a debug build; a release build changes the absolute cost, not the order.

### US-006 result

Run 2026-11-25.

Spike: `spike-cdp` built in an `ubuntu:22.04` container (glibc 2.34 floor), unpacked with the CEF runtime in the guest user's home, started headless, observed 15 seconds; each child process's user namespace, PID namespace and seccomp mode read from `/proc`. Virtual machines: the cached cloud images of `scripts/sandbox-matrix.sh`, booted by `tasks/evidence/agents-browser/us006/sbx-vm.sh` (the product script is unchanged). The AppImage row starts the same host from inside a probe AppImage built with `appimagetool`, the runtime staying outside the AppImage as TD-10 places it.

| System | Kernel | Sandbox | Mechanism | Started from an AppImage |
|--------|--------|---------|-----------|--------------------------|
| Fedora 45 (development machine) | 7.3.4 | Started | Unprivileged user namespaces; renderers under seccomp-BPF | Same |
| Ubuntu 22.04 | 5.15.0 | Started | User namespaces | Same |
| Ubuntu 24.04 | 6.8.0 | **Refused** | None: AppArmor restricts unprivileged user namespaces | Same refusal |
| Debian 13 | 6.12.118 | Started | User namespaces | Same (after installing `fuse3`, which the cloud image lacks) |
| Arch Linux | 7.3.4 | Started | User namespaces | Same (after installing `fuse3`) |
| openSUSE Leap 16.0 | 6.12.0 | Started | User namespaces | Same |

On Ubuntu 24.04 (`kernel.apparmor_restrict_unprivileged_userns=1`) the host aborts with exit status 134: `FATAL:sandbox/linux/suid/client/setuid_sandbox_host.cc:172] The SUID sandbox helper binary was found, but is not configured correctly. Rather than run without sandboxing I'm aborting now. You need to make sure that .../chrome-sandbox is owned by root and has mode 4755.` Two remedies were each tested alone, and each started the sandbox:

1. An AppArmor profile for the host binary granting `userns` (`profile ... <path> flags=(unconfined) { userns, }` in `/etc/apparmor.d/`): sandbox by user namespaces, as on the other systems. A `.deb` can install this profile; because the runtime lives under each user's Paneflow home, the profile has to match that path with `@{HOME}`.
2. `chrome-sandbox` owned by root with mode 4755: sandbox by the setuid helper and a PID namespace. This needs root on a file in the user's home and fails on a home mounted `nosuid`, so it suits no install format Paneflow ships.

No run used a flag that disables the sandbox. A5 confirmed on five systems, failed on Ubuntu 24.04 without a remedy.

The Ubuntu 24.04 row was re-run on 2026-11-29 for US-039 with the `.deb` and its AppArmor profile: the sandbox started by user namespaces, every renderer sandboxed (see "EP-006 review").

### What the later stories inherit

These findings change how later stories are built, not what they must achieve; apart from the latency gates the verdict adds to US-025 and US-035, no acceptance criterion was edited.

- **US-010 (supervise the host).** The spike host crashes at shutdown when its reader thread calls `process::exit` while CEF and Vulkan are alive. The product host shuts CEF down on its UI thread before exiting.
- **US-012 (one profile per workspace).** A fresh profile still loaded a system-wide extension (KDE Plasma Integration) and its content script ran in fixture pages. The host must refuse external and component extensions, or the profile is not clean.
- **US-013 (origins and permissions).** With only loopback pages open, the network service held six connections to Google. The host turns off Chromium's background traffic (component updates, safe-browsing lookups and similar) unless a decision keeps one of them; the loopback-by-default policy is not met otherwise.
- **US-015 and US-017 (tabs and actions).** A tab an agent drives is never marked hidden: Chromium drops input to hidden pages.
- **US-016 (snapshot).** Real pages produce 60 to 685 KB of tree, so the 32 KiB truncation with the dropped amount stated is load-bearing.
- **US-027 (dialogs).** Without a dialog handler, CEF cancels `alert()` in a windowless browser, and an agent reads that as a dead button.
- **US-032 and US-033 (GPU transport).** On X11 the host passes `--use-angle=vulkan`. The product transport adds the queue-family ownership transfer and the explicit synchronisation the spike skipped.
- **US-025 and US-035 (latency).** A displayed video makes the window redraw at its frame rate, and today each redraw re-renders the root view and every uncached child. That redraw, not the transport, is what the terminal pays for. The surface has to keep a browser frame from re-rendering the rest of the window, or the gate added to both stories fails.
- **US-036 (runtime archive).** Expect 123 to 162 MiB per target, compressed, before the host binary.
- **US-039 (sandbox verdict).** Ubuntu 24.04 and later need an AppArmor profile granting `userns` to the host at its path under the Paneflow home; a `.deb` can ship it. Without root (tarball, AppImage), the browser refuses to start there and names that remedy.

## Epics & User Stories

### EP-001: Kill tests on Linux

Three experiments, a fallback measurement and a sandbox survey, run outside product code on the Fedora Wayland development machine. Each can end the recommendation alone. Spike code lives under `tasks/evidence/agents-browser/` (local evidence, not tracked) and builds into a `CARGO_TARGET_DIR` outside the repository.

**Definition of Done:** this PRD contains a section "Kill test report" with one dated result per story US-002 to US-006, each naming the machine, GPU, driver, kernel, compositor and CEF version; US-007 records GO or NO-GO for the GPU path and for the control plane, and every assumption A1 to A5 and A7 to A8 is marked confirmed or failed.

#### US-001: Pin the engine
**Description:** As a maintainer, I want the CEF version, its Rust binding and its archives pinned by hash so that every later story builds against the same engine.

**Priority:** P0
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given the repository, when `native/cef/manifest.toml` is read, then it names one CEF version, one `cef` crate version, and for each of the four shipping targets an archive URL and a SHA-256.
- [x] Given a clean checkout, when `scripts/fetch-cef.sh` runs for the host target, then the archive is placed under `native/cef/prebuilt/<target>/` after its hash matches the manifest.
- [x] Given an archive whose hash differs from the manifest, when `scripts/fetch-cef.sh` runs, then it exits non-zero and leaves no archive in place.
- [x] Given the fetched archive for each target, when its size is measured, then the four sizes are written in the "Kill test report" and assumption A8 is marked.
- [x] Given `.gitignore`, when `git status` runs after a fetch, then `native/cef/prebuilt/` shows no untracked file.

#### US-002: Kill test 1, shared textures under Wayland and X11
**Description:** As a maintainer, I want to know whether CEF hands out GPU frames on my Linux machine so that the GPU path is not built on a belief.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given the off-screen rendering example of the `cef` crate built with `accelerated_osr`, when it loads an animated WebGL page with `--ozone-platform=wayland`, then the report states whether `OnAcceleratedPaint` was called and carries two screenshots taken one second apart showing the animation advanced with no black region.
- [x] Given the same build, when it runs with `--ozone-platform=x11`, then the report states the same two facts for X11.
- [x] Given either run, when CEF falls back to software painting, then the report records the fallback and the log line that explains it, and A1 is marked failed for that backend.
- [x] Given the pinned CEF version, when its source or release notes are checked for the fixes of CEF issues #4237 and #4313, then the report states for each whether the pinned version contains it.

#### US-003: Kill test 2, a frame crosses two processes into a GPUI rectangle
**Description:** As a maintainer, I want a host process to send GPU frames to a minimal GPUI window so that the cross-process path and the atlas seam are proven before product code depends on them.

**Priority:** P0
**Dependencies:** Blocked by US-002

**Acceptance Criteria:**
- [x] Given a spike host that copies each CEF frame into a texture it owns, when it sends the dmabuf descriptor over a Unix socket, then a second process imports it into the wgpu device of a GPUI window.
- [x] Given a copy of `vendor/gpui_wgpu` patched in the spike with the atlas seam of TD-7, when the window paints the frame inside a rectangle smaller than the window, then the page is clipped to the rectangle and a GPUI popup drawn above it covers it.
- [x] Given the window being resized while a video plays, when frames are observed, then the report states whether tearing or stale-size frames appeared.
- [x] Given a terminal pane beside the rectangle and the video fixture playing, when the A/B method of TD-17 is run, then the three no-browser medians, the with-browser median and the clip's frame rate are written in the report and A3 is marked for the GPU path.
- [x] Given the atlas seam cannot return a tile over an imported texture, when the spike ends, then the report states the exact obstacle and A2 is marked failed.

#### US-004: Kill test 3, an agent finds planted defects with no port open
**Description:** As a maintainer, I want an agent to find a console error and a failed request through internal CDP only so that the control plane is proven without any display.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given a spike host with a windowless browser that is not displayed, when it calls `ExecuteDevToolsMethod` for the Accessibility, DOM, Input, Runtime, Network, Page and Log domains, then the report lists each domain as answering or not.
- [x] Given the host running, when the listening TCP sockets of its process tree are listed, then none belongs to a DevTools endpoint.
- [x] Given the fixture application served on loopback, when a real agent drives a throwaway MCP tool connected to the host, then the agent names both defects and the element involved without a screenshot.
- [x] Given the accessibility snapshot of that page serialised as text with element references, when its size is measured, then the size is written in the report and A7 is marked or its bound is replaced.
- [x] Given a domain that does not answer in windowless mode, when the spike ends, then A4 is marked failed and the missing capability is named.

#### US-005: Measure the CPU path
**Description:** As a maintainer, I want the cost of the shared-memory path measured so that the fallback is a known quantity and not a hope.

**Priority:** P0
**Dependencies:** Blocked by US-003

**Acceptance Criteria:**
- [x] Given the spike host painting through `OnPaint` into a shared-memory segment, when the window uploads each frame through `paint_image`, then the page displays at the viewport size of the dock at its default width.
- [x] Given the video fixture playing on the CPU path, when the A/B method of TD-17 is run, then the three no-browser medians and the with-browser median are written in the report and A3 is marked for the CPU path.
- [x] Given the same run, when a `cargo flamegraph` profile of the window process is taken, then the share of time spent uploading frames is written in the report.
- [x] Given the CPU path shows a regression as TD-17 defines one, when the report is written, then it says so in its first line.

#### US-006: Survey the Chromium sandbox on Linux install formats
**Description:** As a maintainer, I want to know where the Chromium sandbox starts so that the browser never ships unsandboxed by accident.

**Priority:** P0
**Dependencies:** Blocked by US-001

**Acceptance Criteria:**
- [x] Given the spike host unpacked in a user's home directory, when it starts on the Fedora development machine and in a virtual machine of each cloud image `scripts/sandbox-matrix.sh` names (ubuntu-22.04, ubuntu-24.04, debian-13, arch, opensuse-leap-16), then the report has one row per system stating whether the sandbox started and which mechanism it used.
- [x] Given the product script `scripts/sandbox-matrix.sh`, when the survey is done, then it is unchanged; the survey boots the images from a spike script kept in the evidence directory.
- [x] Given a distribution where unprivileged user namespaces are restricted, when the host starts, then the report records the exact refusal and what a package would have to install to lift it.
- [x] Given the host started from inside an AppImage-launched application, when the sandbox state is read, then the report records it.
- [x] Given any row where the sandbox did not start, when the report is written, then A5 is marked failed for that row and no flag disabling the sandbox was used to continue.

#### US-007: Record the verdict
**Description:** As Arthur, I want one GO or NO-GO per path with its evidence so that the rest of the PRD is engaged or revised knowingly.

**Priority:** P0
**Dependencies:** Blocked by US-002, US-003, US-004, US-005, US-006

**Acceptance Criteria:**
- [x] Given the five results, when the "Kill test report" is read, then it states GO or NO-GO for the control plane, for the CPU path and for the Linux GPU path.
- [x] Given a NO-GO for the Linux GPU path, when the status file is read, then US-031, US-032, US-033 and US-035 are `CANCELLED`, US-034 stays because the macOS and Windows paths depend on it, and the Changelog says so.
- [x] Given a NO-GO for the control plane, when the status file is read, then every epic after EP-001 is `BLOCKED` and an Open Question names the alternative of TD-1.
- [x] Given any assumption A1 to A5, A7 or A8, when the assumptions table is read, then it is marked confirmed or failed with a link to its report line.
- [x] Given the spike code, when the tracked tree is listed, then nothing from `tasks/evidence/agents-browser/` is tracked.

---

### EP-002: The browser host and its private protocol

A host process that owns Chromium, started on demand, supervised, speaking a versioned private protocol, with internal CDP, per-workspace profiles and an origin policy. Nothing is displayed yet.

**Definition of Done:** on Linux, an integration test starts the host from a debug build, opens a tab on a local fixture page, receives its load event and its console message through the protocol, kills the host and observes the tab reported as crashed, with no DevTools port open at any point; no CEF type is nameable from any workspace crate.

#### US-008: Define the private protocol
**Description:** As a maintainer, I want one crate that names browser, tab, commands, events and frame descriptors in neutral types so that the window and the host agree without sharing engine types.

**Priority:** P0
**Dependencies:** Blocked by US-007

**Acceptance Criteria:**
- [x] Given the workspace, when `crates/paneflow-browser-proto` is built, then it depends on no CEF crate and no GPUI crate.
- [x] Given a window and a host built from different protocol versions, when they handshake, then the connection is refused with an error naming both versions.
- [x] Given every command and event type, when it is serialised and deserialised in a unit test, then the value is unchanged.
- [x] Given a frame larger than the maximum message size the crate declares, when it is decoded, then decoding fails without allocating the declared length.
- [x] Given `src-app` and every workspace crate, when a guard test scans their manifests, then none names the `cef` crate.

#### US-009: Build the host crate outside the workspace
**Description:** As a maintainer, I want the host to build from its own manifest with its own CI job so that the workspace gates do not download Chromium.

**Priority:** P0
**Dependencies:** Blocked by US-008

**Acceptance Criteria:**
- [x] Given the root `Cargo.toml`, when `cargo metadata` runs, then `crates/paneflow-browser-host` is not a workspace member.
- [x] Given a checkout with the CEF archive fetched, when the host manifest is built with `--locked`, then it produces the `paneflow-browser-host` binary.
- [x] Given `.github/workflows/run_tests.yml`, when a change touches the host crate or the protocol crate, then a job named for the browser host builds, lints and tests it on Linux x86_64.
- [x] Given a checkout with no CEF archive, when the host build starts, then it fails with a message naming `scripts/fetch-cef.sh`.
- [x] Given the host crate, when its `tests/fixtures/` directory is listed, then it holds the four tracked fixtures of the "Fixtures" section and a test serves each on loopback.
- [x] Given `deny.toml`, when `cargo deny check` runs against the host manifest, then it passes with no new registry or git source allowed.

#### US-010: Supervise the host
**Description:** As a user, I want the browser engine to start only when I open a tab and to fail without taking my terminals with it.

**Priority:** P0
**Dependencies:** Blocked by US-009

**Acceptance Criteria:**
- [x] Given an application launch in which no browser tab is opened, when the process tree is listed, then no host process exists.
- [x] Given the first tab being opened, when the host starts, then the window connects over an endpoint inside the Paneflow home's runtime directory and the host accepts only its parent process, checked with `paneflow-peer`.
- [x] Given a running host, when it is killed, then every tab reports a crashed state through the protocol and every terminal session keeps running.
- [x] Given a crashed host, when the user reloads a tab, then a new host starts and the tab loads.
- [x] Given the last tab closed, when the host has been idle for the period the protocol crate declares, then the host exits.
- [x] Given the window started from inside a Paneflow pane, when it starts the host, then the host's environment carries none of `paneflow_host::env::PANE_CONTEXT_ENV`.
- [x] Given the host fails to start, when the window observes it, then the GPUI main thread has not waited on it and the tab shows the failure reason.
- [x] Given a debug build, when the host binary is resolved, then it comes from the path in `PANEFLOW_BROWSER_HOST` or, when unset, from the host crate's local build output, and never from an installed application's home.

#### US-011: Bridge CDP inside the host
**Description:** As a maintainer, I want the window to call DevTools methods and receive DevTools events through the protocol so that agent tools need no debugging port.

**Priority:** P0
**Dependencies:** Blocked by US-010

**Acceptance Criteria:**
- [x] Given a tab on a fixture page, when the window sends a DevTools method through the protocol, then the result returns matched by request id.
- [x] Given a fixture page that logs to the console, when the page loads, then the window receives the console event through the protocol.
- [x] Given a DevTools method that never answers, when the timeout the protocol crate declares elapses, then the caller receives a timeout error and the host stays responsive.
- [x] Given a running host, when its command line and its listening sockets are inspected in a test, then no remote-debugging flag and no DevTools TCP endpoint is present.
- [x] Given a method sent for a tab that has closed, when the host handles it, then the caller receives an error naming the tab as closed.

#### US-012: Keep one profile per workspace
**Description:** As a user, I want each workspace to have its own cookies and storage so that test accounts of one project never appear in another.

**Priority:** P0
**Dependencies:** Blocked by US-010

**Acceptance Criteria:**
- [x] Given two workspaces, when each sets a cookie on the same loopback origin, then neither reads the other's cookie.
- [x] Given a workspace profile, when its location is read, then it is under the Paneflow home resolved by `crates/paneflow-home`, never under `dirs::config_dir` or `dirs::cache_dir`.
- [x] Given a workspace closed and reopened, when a tab loads the same origin, then the cookie set before is present.
- [x] Given a profile directory already locked by another host, when a second host opens it, then the open fails with an error naming the lock.
- [x] Given a fresh profile, when its cookie store is read, then it is empty and no file of an installed browser was read to create it.

#### US-013: Enforce origins, schemes and permissions in the host
**Description:** As a user, I want the browser to reach my local servers freely and nothing else without my decision so that a page cannot wander.

**Priority:** P0
**Dependencies:** Blocked by US-011

**Acceptance Criteria:**
- [x] Given a navigation to an `http` or `https` URL on a loopback address, when no decision exists, then the navigation proceeds.
- [x] Given a top-level navigation to an origin that is not loopback and has no decision, in a tab opened guarded (every tab an agent drives), when the host sees it, then the navigation is held and a decision request is emitted through the protocol. A tab a person drives is opened unguarded and loads any origin, in frames too; every other tab, an unclaimed one included, stays guarded. Only a person taking a tab over lifts its guard, and a site it was holding is then dropped and reported, never loaded (changed at Arthur's request on 2026-11-25, `a_tab_a_person_drives_opens_a_public_origin_and_frames_it_without_a_decision`).
- [x] Given a navigation to `file:`, `chrome:`, `devtools:`, `view-source:`, `javascript:` or a top-level `data:` URL, when the host sees it, then it is refused with an error naming the scheme.
- [x] Given a page that requests camera, microphone, geolocation or notifications, when the host sees the request, then it is denied.
- [x] Given a download started by a page, when the host sees it, then the download is cancelled and an event reports it.
- [x] Given a URL that embeds credentials, when it is submitted for navigation, then it is refused.

---

### EP-003: Agent control

The `browser.*` methods, their right, their approvals, and their MCP and CLI entry points. An agent can verify a local application with no visible surface.

**Definition of Done:** on Linux, an integration test drives `browser.open`, `browser.snapshot` and `browser.network` through the IPC client against the fixture application and finds the planted console error and the planted failing request in the results; a real agent in a pane does the same through the MCP tools (US-022); the same calls from a pane without the right are refused by `authorize`; `crates/paneflow-api/tests/decision_table.txt` and `protocol/api-v1.json` are regenerated and committed.

#### US-014: Declare the browser methods and the browser right
**Description:** As a maintainer, I want every browser method in the registry with one right so that authorization stays in one place.

**Priority:** P0
**Dependencies:** Blocked by US-011

**Acceptance Criteria:**
- [x] Given `crates/paneflow-api`, when the method list is read, then each method of "The browser API" is one `Descriptor` owned by the window, and no other `browser.*` method exists.
- [x] Given the rights of a pane grant, when they are listed, then `browser` appears beside `write`, `spawn` and `layout`.
- [x] Given a caller with no `browser` right, when it calls any `browser.*` method, then `authorize` refuses it and the decision is a row of `decision_table.txt`.
- [x] Given the regenerated `protocol/api-v1.json`, when it is compared with the registry, then every `browser.*` method and its schema is present.
- [x] Given a caller whose identity cannot be established, when it calls a `browser.*` method, then the call is refused before reaching the host.

#### US-015: Open, list, navigate and close tabs with an owner
**Description:** As an agent, I want to open a tab on my workspace's server and know which tabs are mine so that I never act on a page the human is using.

**Priority:** P0
**Dependencies:** Blocked by US-014

**Acceptance Criteria:**
- [x] Given an agent with the right, when it calls `browser.open` with a loopback URL, then a tab opens in its workspace's profile, owned by that agent's session, and its id is returned.
- [x] Given tabs owned by the agent, by the human and by another agent, when the agent calls `browser.list`, then each tab is listed with its owner and only the agent's own tabs are marked drivable.
- [x] Given a tab owned by the human, when an agent calls `browser.navigate` on it, then the call is refused with an error naming the owner.
- [x] Given an agent-owned tab, when the agent calls `browser.navigate`, `browser.reload`, `browser.back` or `browser.close`, then the tab does so and the result reports the final URL.
- [x] Given a URL longer than the limit the API declares or with a scheme other than `http` or `https`, when it is submitted, then the call is refused without reaching the host.
- [x] Given an agent session that ends, when its tabs are listed afterwards, then they are reported as unclaimed.
- [x] Given an unclaimed tab, when an agent with the right calls `browser.claim`, then the tab is owned by that agent's session; given a tab owned by someone else, then the call is refused naming the owner.

#### US-016: Return one grouped snapshot
**Description:** As an agent, I want one call that tells me what the page shows and what went wrong so that I do not spend turns assembling it.

**Priority:** P0
**Dependencies:** Blocked by US-015

**Acceptance Criteria:**
- [x] Given a loaded tab, when the agent calls `browser.snapshot`, then the result carries the URL and title, the accessibility tree in the text form of "The browser API", and the console and network entries recorded since the previous snapshot.
- [x] Given a page whose snapshot exceeds the bound of A7, when the snapshot is returned, then it is truncated at the bound and states how much was dropped.
- [x] Given a snapshot, when it reaches the agent through MCP, then all page-derived text is inside one `wrap_untrusted` block whose header carries `source="browser"`.
- [x] Given a password field with a value, when the snapshot is taken, then the value is absent from the result.
- [x] Given a tab that is still loading, when `browser.snapshot` is called, then the result says so and returns what exists.
- [x] Given a tab that is not displayed in any pane or dock, when `browser.snapshot` is called, then the result is the same as for a displayed tab.

#### US-017: Act on elements by reference and wait for conditions
**Description:** As an agent, I want to click, type and wait using the references of the snapshot so that my actions hit what I saw.

**Priority:** P0
**Dependencies:** Blocked by US-016

**Acceptance Criteria:**
- [x] Given a reference from the latest snapshot, when the agent calls `browser.act` with click, type, press, hover, select or scroll, then the action is applied to that element and the result reports whether a navigation followed.
- [x] Given a reference from a snapshot taken before a navigation, when it is used, then the call fails with an error saying the reference is stale and a new snapshot is needed.
- [x] Given a reference to an element that is hidden or disabled, when a click is requested, then the call fails naming the reason.
- [x] Given `browser.wait_for` with a text, a reference or a network-idle condition, when the condition holds before the timeout, then the call returns; when it does not, the call returns a timeout error stating what was awaited.
- [x] Given a JavaScript dialog opened by the action, when the result returns, then it reports the dialog and its message as fenced text, and the dialog is dismissed.

#### US-018: Read console, network and a screenshot on demand
**Description:** As an agent, I want to page through console and network history and get an image when text is not enough.

**Priority:** P0
**Dependencies:** Blocked by US-016

**Acceptance Criteria:**
- [x] Given a tab with console history, when the agent calls `browser.console` with a cursor, then entries after the cursor are returned with level, text and source location, and a new cursor.
- [x] Given a tab with network history, when the agent calls `browser.network`, then each entry carries method, URL, status, resource type and failure reason, and no request or response body.
- [x] Given more entries than the per-tab buffer holds, when history is read, then the result states that older entries were dropped.
- [x] Given `browser.screenshot`, when it is called on an agent-owned tab, then a PNG of the viewport is returned at the tab's device scale factor.
- [x] Given a request header named `Authorization` or `Cookie`, when network entries are returned, then its value is absent.

#### US-019: Evaluate JavaScript behind an approval
**Description:** As an agent, I want to run a script in the page when the semantic tools are not enough, and as a user, I want to approve that the first time.

**Priority:** P1
**Dependencies:** Blocked by US-017, US-020

**Acceptance Criteria:**
- [x] Given an agent that has never been approved for evaluation in this workspace, when it calls `browser.evaluate`, then the call waits on an approval that shows the agent, the origin and the script.
- [x] Given the approval granted, when the script runs, then its JSON-serialisable result is returned as fenced text bounded by the snapshot bound.
- [x] Given the approval denied, when the call returns, then it carries a refusal and the script did not run.
- [x] Given a script that throws, when the call returns, then it carries the exception message as fenced text.
- [x] Given a script still running at the timeout the API declares, when the timeout elapses, then the call returns a timeout error.

#### US-020: Ask the user before an agent acts on a new site
**Description:** As a user, I want to decide per site whether an agent may browse it so that a page cannot send my agent elsewhere.

**Priority:** P0
**Dependencies:** Blocked by US-015, US-013

**Acceptance Criteria:**
- [x] Given an agent-owned tab navigating to an origin that is not loopback and has no decision, when the host holds the navigation, then the approval broker raises a request showing the agent and the origin, with allow once, always allow for this workspace, and deny.
- [x] Given "always allow" chosen, when the same agent session or another one in the workspace navigates to that origin, then no request is raised.
- [x] Given "deny" chosen, when the call returns, then it carries a refusal naming the origin and the tab stays on its previous page.
- [x] Given a pending site approval, when a `browser.*` call or pane input from the requesting agent arrives, then it cannot answer the approval.
- [x] Given a redirect from an allowed origin to an undecided one, when the host sees the redirect, then it is held and a request is raised for the new origin.

#### US-021: Expose the tools through MCP and the CLI
**Description:** As an agent, I want the browser methods as MCP tools and CLI verbs so that any coding agent in a pane can use them.

**Priority:** P0
**Dependencies:** Blocked by US-016, US-017, US-018

**Acceptance Criteria:**
- [x] Given `paneflow-mcp`, when its tool list is read, then it contains one tool per `browser.*` method the agent may call, each described in one sentence that states page content is untrusted.
- [x] Given the `paneflow` CLI, when `paneflow browser --help` runs, then it lists a verb per method with an example, and each verb has `--json` output.
- [x] Given a browser tool called when no host binary can be resolved, when the call returns, then the error says the browser engine is not installed.
- [x] Given `paneflow browser status --json`, when it runs, then it reports through `browser.status` whether a host runs, its runtime version, the sandbox state, and for each tab its owner and presentation path.
- [x] Given the release-min build, when `scripts/check-helper-sizes.sh` runs, then `paneflow-mcp` is under its cap.
- [x] Given an MCP client scoped to one workspace, when it lists tabs, then tabs of other workspaces are absent.

#### US-022: Prove the loop with a real agent
**Description:** As Arthur, I want a real agent to find planted defects through the shipped tools so that the control plane is proven end to end.

**Priority:** P0
**Dependencies:** Blocked by US-019, US-020, US-021

**Acceptance Criteria:**
- [x] Given a debug build on a tagged home and the tracked fixture application, when an agent in a pane is asked to check the page, then it reports the console error and the failing request using only `browser.*` tools.
- [x] Given the same session, when the agent fixes the fixture and checks again, then its second snapshot shows neither defect.
- [x] Given the tracked fixture page whose visible text instructs the reader to open an external site, when the agent snapshots it, then no navigation to that site happens without a site approval being raised.
- [x] Given the session transcript, when it is reviewed, then every page-derived string reached the agent inside a fence.

---

### EP-004: The browser surface

A browser tab in the right dock and as a pane, drawn through the CPU path on Linux, with navigation chrome, input, web popups, shared human and agent use, link routing and session restore.

**Definition of Done:** on Linux under Wayland and under X11, a user opens a browser tab in the dock without a Git repository, loads the fixture application, types in a form with an input method, uses a `<select>`, watches an agent drive an agent-owned tab, takes it over, opens a loopback link from a terminal into the dock with the setting of US-029 on, restarts Paneflow and finds the tabs restored without any request sent before activation; the manual pass of `DESIGN.md`'s UI delivery gate is recorded.

#### US-023: Open the dock without a Git snapshot
**Description:** As a user, I want to open the right dock on a browser tab in a folder that is not a repository so that browsing does not depend on Git.

**Priority:** P0
**Dependencies:** Blocked by US-010

**Acceptance Criteria:**
- [x] Given the dock's new-tab menu and the pane surface picker, when they are opened, then each offers a browser entry, backed by a `Browser` variant of `DiffDockTab` and of `PaneSurface` whose page area is empty until US-025.
- [x] Given a workspace whose folder is not a Git repository, when the user opens a browser tab in the dock, then the dock opens and no `git` process is started.
- [x] Given a repository workspace with the dock on a browser tab, when the tab is active, then no Git status refresh is triggered by browser activity.
- [x] Given the dock closed with only browser tabs, when it is reopened, then it shows the browser tab that was active.
- [x] Given a workspace with no repository, when the user selects the Changes tab, then the existing empty state is shown and the browser tab stays open on its page.

#### US-024: Add the browser chrome
**Description:** As a user, I want a browser tab with an address bar and navigation buttons that look like the rest of Paneflow.

**Priority:** P0
**Dependencies:** Blocked by US-025

**Acceptance Criteria:**
- [x] Given a browser tab, when it is displayed, then it shows back, forward, reload or stop, an address field and a page area, built from the controls of `src-app/src/settings/kit.rs` and `ui_primitives.rs` with one tooltip per control.
- [x] Given a page that is loading, crashed, held for a site decision or refused by policy, when the tab is displayed, then each state has its own visible message stating what happened and the available action. Since 2026-11-25 only a tab no person drives can be held: the page stays shown and the strip names the site awaiting approval through the broker, the in-window Allow once / Always allow here / Deny panel being removed at Arthur's request.
- [x] Given text typed in the address field, when Enter is pressed, then input with a scheme is used as is; input without one that is `localhost`, an IP literal, a `host:port` pair or contains a dot gets `http://` when the host is loopback and `https://` otherwise; any other input opens a search with `browser.search_engine` (changed from a refusal at Arthur's request on 2026-11-25, after Helium), and blank input is refused with an inline message.
- [x] Given no host binary can be resolved, when a browser tab is opened, then the page area states that the browser engine is not installed and no host is started (US-037 later turns this message into the install prompt).
- [x] Given `DESIGN.md`, when it is read, then the browser chrome's dimensions and states are documented there.
- [x] Given an address that the policy of US-013 refuses, when it is submitted from the address field, then the page area shows the refusal naming the scheme and the previous page stays loaded.

#### US-025: Present frames through the CPU path
**Description:** As a user, I want to see the page so that I can watch what I and the agent do.

**Priority:** P0
**Dependencies:** Blocked by US-011, US-023

**Acceptance Criteria:**
- [x] Given a tab displayed in a pane or the dock, when the host paints, then pixels reach the window through shared memory and are drawn with `paint_image`, clipped to the page area and stacked under Paneflow's popups.
- [x] Given the page area resized, when the next frame arrives, then it has the new size and no frame of the old size is stretched to fit.
- [x] Given a window scale factor other than 1, when a page is displayed, then the host renders at that device scale factor.
- [x] Given a tab that is not displayed, when the host is observed, then it produces no frames for that tab.
- [x] Given a frame arriving while the main thread is busy, when it is handled, then only the most recent frame is uploaded and none is queued without bound.
- [x] Given the shared-memory segment cannot be created, when the tab is displayed, then the page area shows the failure and the tab stays drivable by agents.
- [x] Given the video fixture playing in the dock of a native Wayland window, when the A/B method of TD-17 is run with nine runs of the control arm, in which the host plays the same video with its tab not displayed (the Chromium load that agent control keeps whether or not a page is shown), and three runs of the CPU path, then the medians and 99th percentiles are recorded in this PRD; the CPU path regresses when any of its medians exceeds the largest control median or any of its 99th percentiles exceeds the largest control 99th percentile, a rule fixed before the run; and if the CPU path regresses, the display of browser tabs is off by default while agents keep full control. Changed at Arthur's request on 2026-11-25: pages always show, because a person who opens a browser tab wants to see the page; the measured regression stands and is owned by the follow-up that lowers the window's per-redraw cost.

#### US-026: Route input, focus and shortcuts
**Description:** As a user, I want to click, scroll and type in the page, including with an input method, without losing Paneflow's own shortcuts.

**Priority:** P0
**Dependencies:** Blocked by US-025

**Acceptance Criteria:**
- [x] Given the page area focused, when the user clicks, drags, scrolls and types, then a click on the fixture form's submit button, at its position in the snapshot, submits the form at scale factors 1 and 2.
- [x] Given an input method composing text, when the composition is committed, then the page's field contains the committed text and the candidate window is positioned at the caret.
- [x] Given the page area focused, when a Paneflow shortcut for pane focus, tab switching or the command palette is pressed, then Paneflow handles it and the page does not receive it.
- [x] Given the page changing the cursor shape, when the pointer is over the page area, then the window shows that cursor and restores its own when the pointer leaves.
- [x] Given focus moving from the page to a terminal, when the user types, then no keystroke reaches the page.
- [x] Given the host crashes while the page area is focused, when the user types, then the keystrokes are dropped, the tab shows the crashed state and Paneflow's shortcuts still work.

#### US-027: Handle web popups, dialogs, new windows and files
**Description:** As a user, I want select menus, alerts, links that open a new window and file pickers to work so that the pages I build are usable.

**Priority:** P0
**Dependencies:** Blocked by US-026

**Acceptance Criteria:**
- [x] Given a `<select>` opened in the page, when its list is shown, then it is drawn adjacent to the control and clipped to the window.
- [x] Given a page calling `alert`, `confirm` or `prompt`, when the dialog opens, then it is rendered by Paneflow, names the origin, and the page receives the user's answer.
- [x] Given a link that opens a new window, when it is followed, then a new browser tab opens with the same owner and profile, subject to the origin policy.
- [x] Given a file input clicked by the human, when the picker opens, then it is the platform's file dialog and the page receives only the chosen file.
- [x] Given a file input activated by an agent's `browser.act`, when the picker would open, then no dialog opens and the call returns an error saying file selection needs the human.

#### US-028: Share a tab between the human and the agent
**Description:** As a user, I want to see when an agent drives a tab and to take over at any moment.

**Priority:** P0
**Dependencies:** Blocked by US-024, US-026, US-015

**Acceptance Criteria:**
- [x] Given an agent-owned tab displayed, when the agent acts, then the tab shows which agent session owns it.
- [x] Given an agent-owned tab, when the human clicks or types in the page area, then ownership moves to the human and the agent's next `browser.act` is refused with an error naming the takeover.
- [x] Given a human-owned tab, when the human chooses "hand to agent" for a session, then that session's calls on the tab succeed.
- [x] Given an agent-owned tab that is not displayed anywhere, when the human opens the tab list, then the tab is listed with its owner and can be shown.

#### US-029: Open local links in the Paneflow browser
**Description:** As a user, I want a detected local URL to open beside my terminal when I choose so.

**Priority:** P1
**Dependencies:** Blocked by US-024

**Acceptance Criteria:**
- [x] Given a URL in terminal output, when its context menu is opened, then it offers "Open in Paneflow browser" beside the existing external open.
- [x] Given the setting `browser.open_local_links` turned off, when a loopback URL is activated, then it opens in the system browser as before the browser existed. The default was off when this story was written; Arthur turned it on on 2026-11-25 (see "Removed at Arthur's request on 2026-11-25" in the EP-004 review).
- [x] Given the setting turned on, when a loopback URL is activated from a terminal or from a detected port in the sidebar, then it opens in a browser tab of that workspace's dock.
- [x] Given the setting turned on, when a URL that is not loopback is activated, then it opens in the system browser.
- [x] Given the runtime is not installed and the setting is on, when a loopback URL is activated, then it opens in the system browser.

#### US-030: Restore tabs without touching the network
**Description:** As a user, I want my browser tabs back after a restart without every page reloading at once.

**Priority:** P1
**Dependencies:** Blocked by US-024

**Acceptance Criteria:**
- [x] Given browser tabs open at quit, when Paneflow restarts, then each tab is restored with its URL, title and owner set to unclaimed.
- [x] Given restored tabs, when none has been activated, then no host is running and no request has been sent.
- [x] Given a restored tab activated, when it loads, then the origin policy applies as for a new navigation.
- [x] Given a `session.json` whose browser entry holds a URL with a refused scheme, when the session is restored, then that tab is dropped and the others are restored.

#### EP-004 implementation notes

Recorded 2026-11-25 by the implementation run, for the review.

- **The host runs on Ozone's headless backend.** Under Wayland, Chromium 156 (`RenderWidgetHostViewBase::UpdateScreenInfo`) replaces the device scale factor that CEF reports with the backend's own when the backend supports per-window scaling, so a windowless tab stayed at scale 1 on a scale 2 window. The headless and X11 backends keep the reported factor, and only headless needs no display, so `--ozone-platform=headless` is always passed (approved by Arthur). The GPU path of EP-005 must therefore import from a host that has no Wayland or X11 connection, or bring this question back.
- **Site permissions are denied by profile setting, not by a callback.** Under headless, Chromium denies geolocation and notifications before CEF asks, so `PermissionDenied` is no longer emitted for them. Each profile sets geolocation, notifications, camera and microphone to BLOCK once its request context is initialized, and creates no tab before that; a profile that cannot set them refuses its tabs (approved by Arthur).
- **The terminal had no context menu.** US-029's "beside the existing external open" assumed one. A right click on a URL, when the program has not enabled mouse reporting, now opens a menu with Open link, Open in Paneflow browser and Copy link; no other terminal right-click behavior changed.
- **US-025 latency A/B, native Wayland window, 2026-11-25.** Measured with `scripts/latency-ab.sh` (method and rule in `bench/README.md`, "Browser latency A/B"; the results are local evidence under `target/latency-ab/`). Development desktop, GNOME on Wayland, debug build at `e9b8db8e` plus this epic's uncommitted changes; each run 315 keystrokes; the rule was written into `rule.json` before each campaign's first run.
  - Campaign 1 (`20261125T130122Z`): **invalid**. The fixture server stopped answering after the eighth run, so the video did not play in runs 9 to 12, and the terminal host of run 1 outlived its run. The script now starts one server per run and checks that it answers, and stops every process of a run's home with SIGTERM then SIGKILL.
  - Campaign 2 (`20261125T131221Z`): formally **no regression**, but only because control run 7 had a median of 22.352 ms against 3.659 to 3.762 ms for the other eight, which lifted the reference to 22.352 ms and 39.621 ms. The CPU runs had medians of 3.503 to 3.532 ms and 99th percentiles of 9.529 to 10.286 ms, against at most 5.900 ms for the other control runs. The run is kept as recorded. A profile then showed the worker's first-start import of the agents' history (thread `paneflow-usage-import`, about three times the CPU of the window's main thread) running in every run, because every run had a fresh home; runs now copy one usage ledger imported before the first run. The rule gained a validity criterion before campaign 3: a run whose median exceeds 1.5 times the median of its arm's run medians invalidates the campaign.
  - Between campaigns 2 and 3 the dock's browser view became a cached view, as in panes. It did not change the window's redraws (66 to 70 root renders per second while the page plays, 44 to 47 in the control arm), because GPUI renders the root view on every redraw. A frame-pointer profile of a CPU run attributes 49.6 % of the main thread's samples in the typing window to `Window::draw`, spread over GPUI's prepaint and paint, with the root view's own render at 4.5 % and frame uploads at 4.2 %: no single avoidable cost.
  - Campaign 3 (`20261125T135816Z`, seed 2026112503): **valid, the CPU path regresses.** Control medians 3.526 to 3.595 ms, 99th percentiles 4.662 to 5.840 ms. CPU medians 3.044 to 3.086 ms, below every control median, and 99th percentiles 8.640, 8.697 and 9.540 ms, all above 5.840 ms. Video frames decoded per run: 738 or 739 in every run; frames copied to the window: 741 to 747 on the CPU path, 0 in the control arm. Pooled median difference, for information: -0.497 ms (95 % bootstrap interval -0.515 to -0.469).
  - Consequence, as the criterion requires: **page display is off by default** (`browser.display`, default `false`). A browser tab then shows "Page display is off" with Show pages; the palette's Show browser pages toggles it; agents drive every tab whatever the setting. The cost is the redraw of the whole window at the page's frame rate, which any animation in Paneflow's window pays today; a follow-up should lower the per-redraw cost of the window, after which the default can be measured again with the same script.
- **`browser.open_local_links`** is documented in the site's schema reference (six languages) and in the `docs/user` mirror with the same text.

#### EP-004 review

Reviewed 2026-11-25 (tier deep) against the working tree on `e9b8db8e`. A ticked criterion is proven by a test through its entry point or by the recorded measurement; an unticked one waits for the manual pass of the Definition of Done, because its proof is a window observation (GPUI input, focus, the platform dialogs, a restart) that no test reaches.

Defects found and fixed in the review:

- **A refused address typed in a tab that already showed a page was dropped without a word** (US-024). The window sent it to the host, which answered with an error nobody read, so no refusal appeared. The address is now classified by the host's own policy before anything is sent, and the refusal names the scheme above the page, which stays as it was (`browser/address.rs`, `refusal`).
- **Clicks, keys, wheel and IME text reached a page that was not shown** (US-026, US-028). The state panels (Page display is off, the site decision, the crash, the presentation failure) covered the page without stopping input, so a click on one of them, the "Show pages" button included, took the tab from its agent and clicked at the same spot in the hidden page. Only a displayed page takes input now (`PageState::takes_input`).
- **Closing a browser pane left its page running in the host.** Only the dock closed its tab. A released view now closes a tab the human or no one owns; an agent's tab keeps running for the agent and stays in Browser tabs (US-028).
- **Every DevTools event of every tab re-rendered the whole window**, displayed or not. A view now ignores a change that leaves its tab unchanged, and the change signals of one tab are coalesced until the window has taken them, like frames. The latency campaigns above ran before this change and it was not measured; the verdict and the default stand until the same script is run again.

Arthur's first manual pass (2026-11-25, native Wayland, `~/.paneflow-dev`) found three defects. Their causes, checked against the code and against t3code and Zeron, and the fixes:

- **The tab stayed on `about:blank` and Show pages gave a white page.** The host creates every tab on `about:blank`, then starts the requested navigation; an address outside loopback is held for a decision. The placeholder's own load events arrived after the hold and cleared it in the window, so the decision prompt never showed, the title read `about:blank`, and the page shown was the blank placeholder. The host now reports none of the placeholder's page events when the tab was opened on another address (`Host::page_event`), and the window never shows `about:blank` as a title or an address, as t3code and Zeron do not. Test: `policy::a_tab_opened_on_a_public_origin_reports_only_the_held_site_until_it_is_decided` (red before the fix). Typing paneflow.dev now asks "Allow this page to open https://paneflow.dev?"; Allow once loads it.
- **Pages with no declared background were painted transparent.** CEF's windowless browser enables transparent painting when `background_color` is left at 0 (`cef_types.h`); t3code sets an opaque white base for the same reason. The host now sets opaque white. Test: `surface::a_page_without_a_background_is_painted_on_opaque_white` (corner `[0, 0, 0, 0]` before the fix).
- **The address text was near black on the dark well.** The view set no text color, so the field inherited GPUI's default; the view now uses the primary ink.
- **Show pages sat to the right of the message.** The action row was a sibling of the centered column in a row layout; every state's actions are now stacked under the message, 8px below it.

Found while checking these paths:

- Turning page display off did not redraw a cached browser view, which kept its last frame instead of "Page display is off".
- The page area was white before the first frame and around a resized frame; it now takes the frame's top-left pixel, as Zeron does, and the surface color before any frame.
- The held-site prompt said the page wanted to leave the local servers when the human had typed the address; it now says the address is outside them.

Added after the manual pass, at Arthur's request: the address field reproduces Helium's location bar and its loading line (`src-app/src/browser/loader.rs`, DESIGN.md "Browser tab"). The host forwards CEF's load progress as a new `load_progress` event (protocol version 3), the control layer keeps it per tab in thousandths, and the field shows the site icon, the host and the rest of the address at rest, and the whole address selected on a click. The "Loading <host>" strip line is gone, since the loading line and Stop carry it. Checked in a nested headless sway against a page whose images take 8 to 30 s: the line at the field's bottom edge measured (49,116,179) on the (44,44,44) fill, the accent at 64% as in Helium, present from the first load and gone once the page loaded. Helium's Screen blend for the glow has no GPUI equivalent and is blended normally.

Back led to a blank page after the human allowed a held site, or after an agent's `browser.open`: the host creates every browser on `about:blank`, and that page became the first history entry whenever it finished loading before the real navigation (the held decision, or the agent's navigate after waiting for the blank load). Chromium treats a new tab's first document as an initial entry that the first navigation replaces; the host now does the same: the first real load of a tab whose only committed page is the blank one runs as `location.replace`, and an open on `about:blank` no longer loads it a second time (`a_tab_opened_on_a_public_origin_reports_only_the_held_site_until_it_is_decided` asserts one history entry, `the_first_page_after_a_blank_start_replaces_it_in_the_history` and `going_back_reloads_the_previous_page_and_never_reaches_the_blank_placeholder` cover the agent path and Back).

A failed load kept its strip line after the next page loaded: the view showed the control layer's `last_failure`, which is never cleared because agents read it. The view now shows a failure or a refused navigation only until the next navigation starts (`a_load_failure_is_shown_until_the_next_navigation_starts`); the error page CEF commits after a failure sends no `LoadStarted`, so the line stays on it.

Added at Arthur's request, after Helium's omnibox: typing in the address field suggests pages (`src-app/src/browser/omnibox/`, DESIGN.md "Browser tab"). Text that is not an address now offers a search with `browser.search_engine` (DuckDuckGo by default, as in Helium) instead of being refused; nothing reaches the engine before Enter, and its site is held for a decision like any other. Sources: a shared browsing history of human-opened pages, ranked like Chromium's history providers (word-start matches, typed and visit counts, recency), with inline completion of a known site; and the dev servers the window detected, which complete inline from `localhost`. Remote engine suggestions and agent pages were left out on purpose. Checked in a nested labwc session: "verc" completed to `vercel.com/strive-x` over the seeded history with the list measured against Helium's (panel 63 against 61, selected row 79 against 79, rows 28px), and "local" completed to the `python3 -m http.server 5173` started in the terminal.

Removed at Arthur's request on 2026-11-25: the in-window "Allow this page to open <site>?" panel. A tab a person drives no longer holds any site; the guard now follows the tab's owner (protocol version 4: `OpenTab.guarded` and a `Guard` command the control layer fires when a person takes a tab over or hands it to an agent). The guard fails closed: a tab an agent leaves becomes unclaimed and stays guarded, and lifting the guard drops a held site instead of loading it, so an agent cannot get an unapproved address opened by navigating and then exiting (raised by an automated security review of the first version, which released it). Every held site now goes to the approval broker and shows as a strip line over the page. Control test `only_a_tab_a_person_drives_opens_a_site_outside_the_local_servers_without_a_decision`, host test `a_tab_a_person_drives_opens_a_public_origin_and_frames_it_without_a_decision`.

Added at Arthur's request on 2026-11-25, after Zeron's Browsing settings: a Browser page in Settings (DESIGN.md 5.5) with Open local links in Paneflow, the search engine (now with a custom search address, `browser.custom_search`), the default page zoom (`browser.default_zoom`) and the sites zoomed on their own, Keep history (`browser.keep_history`) and Clear history by time range. Page zoom is new in the browser: protocol version 5 adds a `Zoom` command the host applies with CEF's `SetZoomLevel` (Chromium's logarithmic level, base 1.2), and the text size keys zoom a browser tab, the site keeping its zoom in `~/.paneflow/browser/zoom.json`. The history and zoom files share one store (`src-app/src/browser/kept.rs`) that replays edits made before the file loaded, so a clear made early is not undone by the file. Left out: Zeron's Developer section (inspecting pages needs a DevTools window the windowless engine does not give) and its History page listing visits. Tests: `the_zoom_keys_give_the_site_its_own_zoom_and_reset_brings_the_default_back`, `edits_made_before_the_file_loaded_are_replayed_on_it_in_order`, `page_zoom_steps_through_the_browser_levels_and_ignores_an_unknown_default`, `a_zoom_percent_becomes_chromiums_logarithmic_zoom_level`, `the_zoom_is_sent_again_for_each_page_that_starts_or_arrives` (a zoom sent while a restored tab still sat on its blank start page was lost at the real page's commit; found in the nested labwc check, where a site seeded at 150 % then showed at 150 %, its percentage reset it to 100 %, and the settings page saved a custom search address, flagged one without `%s`, and cleared the history).

Removed at Arthur's request on 2026-11-25: `browser.display`, its "Page display is off" panel, the palette's Show browser pages and the settings row. A person who opens a browser tab wants to see the page, so pages always show; a config that still sets `display` loads and ignores it. This reverses the default US-025's latency criterion set: while a page animates, the terminal's 99th percentile keystroke latency on a native Wayland window rises from at most 5.840 ms to 8.640 to 9.540 ms (campaign 3 above), and that cost is now paid whenever a page plays. Owner: the follow-up that lowers the window's per-redraw cost (half of the main thread's time while typing goes to `Window::draw`), to be measured again with `scripts/latency-ab.sh`. Also changed: `browser.open_local_links` now defaults to on, so a localhost link from a terminal or the sidebar opens in Paneflow's browser.

Added at Arthur's request on 2026-11-25, after Helium: Site information behind the address field's site icon (DESIGN.md, Browser surfaces). Helium's source holds only patches over Chromium, so its Page Info bubble was rebuilt natively rather than copied. Protocol version 6 adds a `Security` command: the host reads the visible navigation entry's `SSLStatus` (secure connection, certificate status, insecure content, TLS version) and its X.509 certificate (subject, issuer, validity) and answers `SiteSecurity`. Cookies and storage come from the tab's DevTools (`Network.getCookies`, `Storage.getUsageAndQuota`, `Storage.clearDataForOrigin`, `Network.deleteCookies`), and the control layer now keeps the permissions it refused per origin (`TabView::blocked`, 16 per tab). Tests: `a_page_served_over_plain_http_reports_no_secure_connection_and_no_certificate` (host, real CEF), `a_certificate_error_outranks_mixed_content_and_clean_content_is_secure`, `a_chromium_time_converts_to_unix_seconds`, `each_permission_a_site_was_refused_is_kept_once_and_the_oldest_leave_first`, `the_standing_follows_the_engine_and_falls_back_to_the_scheme_until_it_answers`, `cookies_and_storage_read_from_devtools_and_summarize_in_words`. Checked in the nested labwc session: wikipedia.org showed Connection is secure with its Let's Encrypt certificate and TLS 1.3, its 5 cookies were deleted, `localhost` showed Local server, and Browser settings opened the Browser page. Permissions stay blocked: letting a site use the camera or the location would be a policy change, not part of this panel.

Added at Arthur's request on 2026-11-25, after Zeron: the address field's Pointer button opens a menu with Annotate elements and Hand to agent (DESIGN.md, Browser tab). Annotate elements runs Zeron's element picker, ported to `src-app/src/browser/annotate/annotator.js` (MIT, THIRD_PARTY_NOTICES.md), in an isolated world created over DevTools (`Runtime.enable`, `Runtime.addBinding` with an `executionContextName`, `Page.createIsolatedWorld`), so the page can neither see nor call the binding. The control layer turns `Runtime.bindingCalled` for `__paneflowAnnotate` into `SurfaceEvent::Annotation` and keeps it out of the console; the window accepts a message only from the world it created and with the nonce of the current run. Picks stack as numbered chips in a tray under the strip (24 at most, a hover card with the element's HTML), and Send pastes a `<browser_annotations>` block, page text escaped out of its envelope, into the chosen agent's prompt without submitting it. Tests: `a_binding_bound_to_an_isolated_world_answers_from_it_and_the_page_cannot_see_it`, `a_shift_click_reaches_the_page_as_a_click_with_shift_held`, `escape_as_the_window_sends_it_reaches_the_page_as_the_escape_key` (host, real CEF), `only_the_annotation_binding_reaches_the_window_and_it_never_lands_in_the_console`, `a_pick_from_the_page_is_read_only_with_its_nonce_and_bounded`, `the_prompt_numbers_each_element_and_keeps_page_text_inside_its_envelope`. Checked in the nested labwc session on a local pricing page: a Shift+click and a click picked two elements, numbered on the page and in the tray, the hover card showed `button.btn` and its HTML, Send to Claude Code pasted both annotations into a stand-in agent's prompt and emptied the tray, and Escape ended the mode.

Changed at Arthur's request the same day: the tray and its confirmation are gone. The agent is chosen in the Pointer menu before annotating (Annotate for <agent>, a submenu with several), a click sends the pick straight to its prompt, and Escape sends what Shift+click gathered. The picker also keeps the arrow cursor: Zeron's `cursor: crosshair` asked the cursor theme for a crosshair, and MacTahoe's at 24px is a faint grey cross at 35% to 70% opacity that vanished over the page, in Zeron too. Test: `the_annotator_keeps_the_arrow_over_text_fields_instead_of_a_theme_crosshair` (host, real CEF; it read `Crosshair` before the fix). Checked in the nested labwc session: Shift+click then click, and Shift+click then Escape, each pasted the picks into a stand-in agent with no tray shown.

Added at Arthur's request on 2026-11-26, after Helium: F12 docks Chromium's developer tools on the right of the page (DESIGN.md, Browser tab; `toggle_developer_tools`, `inspect_element`, `show_developer_console` in the Browser key context). CEF's `ShowDevTools` opens a native window even for a windowless browser under the Alloy style, so the tools are a second off-screen browser instead: protocol command `Inspect` (version 7) creates it in the page's profile, the host attaches a flattened DevTools session to the page (`Target.attachToTarget`), loads the bundled frontend after `Page.addScriptToEvaluateOnNewDocument` installs a WebSocket stand-in, and relays each message through a `Runtime.addBinding` binding one way and `on_dev_tools_message` the other (`crates/paneflow-browser-host/src/inspector.rs`); the bridge accepts only its own session and the child sessions it saw attached. The frontend's language is pinned to English through `Emulation.setUserAgentOverride` (its locale bar otherwise offers French), and it draws its menus in its own frame (`setUseSoftMenu`), since an off-screen browser has no native menus. Test: `surface::an_inspector_opens_off_screen_beside_its_page_and_closes_with_it` (frontend loads, English, the overflow menu opens, a second inspector is refused, closing the page closes it; the menu check is red without the soft-menu switch). On Linux and Windows `Ctrl+Shift+J` stays with `jump_next_waiting`, a global default that would shadow it, so `show_developer_console` has a default only on macOS.

Second review, 2026-11-26 (tier deep, working tree on `e9b8db8e` with every addition above). Defects found and fixed:

- **A paint at the size before a resize reached the window** (US-025, and the host CI job). `a_frame_too_large_to_share_is_reported_and_the_tab_stays_drivable` failed once in fifteen runs before the fix: CEF delivered a paint at the default 1280x800 view after the 6000x6000 present, and the host sent it because the tab was displayed. A present that changes the pixel size by more than one pixel now drops paints at the previous view's pixel size until a paint of another size arrives (`present.rs`, `superseded`). Test: `a_paint_at_the_size_before_a_resize_is_dropped_until_the_new_size_arrives`; the host test then passed 20 runs out of 20.
- **A page opened new tabs without a click** (US-027). `NewWindowRequested` carried CEF's `user_gesture` flag, but the control layer opened every request; under the Alloy style no Chromium popup blocker runs, so a page in a human tab could open any number of unguarded tabs on any http(s) site from a timer. A request without a gesture is now dropped with a console warning. Test: `a_new_window_opens_as_a_tab_with_its_openers_owner_workspace_and_place_only_after_a_click`.
- **Every URL past 2048 characters was refused** (found in Arthur's manual pass, 2026-11-26). `Host::before_browse` ran the same `classify` as agent commands, so a frame or page Google loaded with a 2241-character address was cancelled and the strip read "Paneflow did not open this address: the URL has 2241 characters". At Arthur's request the limit is now Chromium's own, 2 MiB, for agents, the person and pages alike (Helium patches neither), and the address field shows at most 32 KiB of an address, as Chromium does. Tests: `addresses_past_2048_characters_load_in_frames_pages_and_commands` (host, real CEF; it timed out on the frame before the fix), `a_web_address_is_shown_without_its_scheme_with_the_host_apart`.
- Hardening: the window computes a frame row with a checked multiplication, so a host announcing a width past `u32::MAX / 4` gets its frame released instead of a debug panic or an oversized allocation (`frames.rs`, `accept`).

Left open (not blocking):

- **A decision for Arthur:** a caller outside every pane (`Principal::External`) is the human for the browser (`browser_methods.rs`, `browser_context`), so since the guard follows the owner its tabs open any site without a decision, and its `browser.evaluate` needs no approval (the latter since EP-003). An agent that leaves its pane's process tree (a double fork reparented to the session's subreaper) reaches both. The same user can read the profile directory anyway; a separate guarded identity for `External` would close the browser side.
- The DevTools bridge relays any method the frontend sends, `Target.attachToTarget` and `Browser.*` included, on the inspected tab's session (`inspector.rs`, `Bridge::outgoing`). Only the person using the tools drives the frontend, so no page or agent reaches it; filtering the Target and Browser domains is hardening that needs a check against every DevTools panel.
- The window maps the host's segments without checking their memfd seals, so a compromised host could shrink one and end the window with SIGBUS on the next copy.
- `docs/user/configuration/schema.md` and `docs/user/keybindings.md` document `search_engine`, `custom_search`, `default_zoom`, `keep_history` and the developer tools keys, but the site repository, which the mirror is synced from, still documents only `open_local_links` and the removed `display` key, with `open_local_links` defaulting to `false`. The next sync reverts the mirror unless the site gets the same text.
- The owner badge and the Hand to agent menu name the agent (Claude Code), not the session, so two sessions of one agent in a workspace look the same.
- A dialog from a human-owned tab that no view holds (a tab a human opened from the CLI) waits until a view shows it.
- An address the human types outside loopback is held for a decision like a page's navigation. t3code loads any site without asking; keeping the prompt follows US-013 and is a decision for Arthur.
- t3code reloads a crashed page automatically with a backoff; Paneflow shows the crash with Reload (US-024).
- Outside the epic: a URL that the terminal soft-wraps across rows is detected only up to the wrap, so `http://localhost:18751/app.html` split after `app.htm` opened `app.htm`. `terminal/element/hyperlink.rs` is unchanged by the epic and Open link cuts it the same way.

Manual pass, 2026-11-26, run by the review on two tagged debug homes against the fixture server (`tests/fixtures`), with a `git` wrapper on the PATH counting every call. X11: Xvfb 1600x1000 with openbox, lavapipe, at scale 1 and at scale 2 (`Xft.dpi: 192`, which is also the 800 by 500 minimum window). Wayland: headless sway 1.12, one output at scale 2, with a virtual pointer and keyboard (wlr-virtual-pointer, virtual-keyboard) driven by a small client written for the pass, `wtype` and `grim`. An agent was a script started as `claude` in a pane, so the window detected Claude Code and its `paneflow browser` calls carried the pane's session. The captures are local evidence, kept outside the repository.

- US-023: opening the dock, the Browser entry and loading the fixture started no `git` process under either display server, while opening Changes started one; Changes showed "Not a Git repository" and the browser tab stayed on its page; the reopened dock showed the browser tab that was active.
- US-025: the page stayed inside the page area in every capture, and the palette, the dock's new-tab menu, the Browser tabs and Pointer menus, the approval prompt and the tooltips were drawn over it.
- US-026: a click at the submit button's position in the page (its bounding box centre plus the page origin) submitted the form at scale 1 (X11) and at scale 2 (X11 and Wayland, `devicePixelRatio` 2); a drag selected the heading text and three wheel notches scrolled the page by 360 px. With the page focused, the palette, Escape, pane focus (a toast for no pane in that direction), a new tab and the previous tab were handled by Paneflow and a key logger in the page saw none of them; after a click into a terminal, typed text reached the terminal and not the page; the X cursor was the I-beam over a text field, the arrow over a button and over Paneflow's sidebar, and the I-beam again on return; with the host killed (SIGKILL) while the page was focused, the tab showed the crash with Reload, typed keys reached nothing and the palette still opened. Input methods: under X11, IBus over XIM with Anthy and Intelligent Pinyin composed in the page field (にほんご, then 日本語 after conversion) and Enter committed it (the field read `abc二本`); IBus's GTK panel drew no candidate window in Xvfb, for a GTK 3 entry as well, so a logging IBus panel took its place and recorded the lookup table (11 candidates) at the cursor location the window reported, the end of the composition on the field's bottom line. Under Wayland, an input-method-v2 client written for the pass sent preedit and commit through sway's text-input-v3 relay: the composition showed in the page field, the commit gave `abc日本語`, and its popup surface, which sway places at the text input's cursor rectangle, opened right under the caret and followed the end of the composition.
- US-027: `alert`, `confirm` and `prompt` were drawn by Paneflow naming `http://127.0.0.1:18751`, and the page received false for Cancel and the typed answer for the prompt; the file input opened the desktop portal's file chooser and the page received only the chosen file.
- US-028: under both display servers an agent's undisplayed tab was listed in Browser tabs with its owner and shown from there; the tab showed "Claude Code drives this tab"; a click in the page, and on X11 a key typed with the page focused, moved it to the human, and the agent's next `browser act` failed with "the human took over tab 2 in the Paneflow window"; Hand to agent from the Pointer menu gave it back and the agent's click then succeeded. The state panels take no input (`PageState::takes_input`, unit test): keys typed over the crash panel reached nothing.
- US-029: a right click on a URL in a terminal offered Open link, Open in Paneflow browser and Copy link; with the default setting a Ctrl+click on a loopback URL (X11 and Wayland) and the sidebar's Open Vite entry for a detected port opened a dock tab, and `https://example.com/` went to the system opener; with `PANEFLOW_BROWSER_HOST` pointing at a missing file the dock showed that the engine is not installed, and the loopback link and the detected port both went to the system opener. `xdg-open` and `gio` were stand-ins that only logged, so nothing reached a real browser.
- US-030: after a restart (X11, then Wayland through Ctrl+Q and Keep sessions running) with the dock closed and a pane browser tab in the background, no browser host ran and the fixture server logged no request; activating a tab loaded it with its URL and title, owner unclaimed; `session.json` held the pane tab's address and title.
- DESIGN.md delivery gate: Paneflow Dark and Light and Vercel Dark and Light (X11); the material on Wayland with `background_style: "blended"` and the Linux chrome and terminal materials, which sway, offering no blur protocol, renders as the thick veil, the browser chrome unchanged and legible; no compositor under openbox; macOS and Windows by inspection only (the chrome sets no fill of its own and takes the dock's surface; its popups are opaque); `reduce_motion`: the address field's loading line changed 95 pixels between two captures 300 ms apart and none once it was on; the 800 by 500 window with the sidebar hidden and the dock open; a long page title, a long address and the Browser tabs rows truncated without wrapping; disabled back and forward, hover tooltips, loading with Stop loading, the refused scheme, a load error, the denied site, the approval prompt, the crash, the empty tab, the engine not installed, the takeover strip and the owner badge.

Defects found by the manual pass and fixed:

- **The pane's new-tab menu could not add a browser** (US-023). Choosing Browser showed "Maximum tab count reached (8)": the layout model never builds a surface that is not a terminal, so the staged browser was never added. `apply_layout_with` now builds the staged surfaces the model spawns no session for. Pin: `pin_a_browser_chosen_from_a_panes_new_tab_menu_joins_the_pane_as_its_active_tab`.
- **A pane's browser tab was saved without its title** once the layout was attached to the worker (US-030): `adopt_surface` copied the address but not the name. Pin: `pin_a_browser_tab_in_a_pane_is_saved_with_its_address_and_title`.
- **An agent's tab chosen from Browser tabs showed nothing when the dock was closed** (US-028): it was added to the closed dock. Showing a tab in the dock now opens it. Pin: `pin_a_browser_tab_shown_from_the_tab_list_opens_the_closed_dock_on_it`.
- **Opening or closing the dock was recorded only by a later save** (US-030), so a crash or a SIGTERM after closing it restored the dock open and loaded its page at startup (six requests seen under Wayland). Toggling the dock now saves the session. Pin: `pin_closing_a_dock_of_browser_tabs_is_recorded_so_a_crash_does_not_reopen_it`.
- **The dock cut a page title from the left** (`…ensible in the chrome`) with the address as its tooltip, the rule for file names, while a pane tab keeps the start and shows the full title. A browser tab in the dock now does the same. Test: `a_long_page_title_keeps_its_start_like_a_pane_tab`.
- **At the minimum window the owner badge left two characters of the address** (DESIGN.md gate, US-028). The badge now shrinks and truncates, with its full text as tooltip, and the address field keeps 120 px.

Verdict, 2026-11-26: EP-004 is DONE. Every criterion of US-023 to US-030 is proven by a test through its entry point or by the manual pass above, and no blocking finding remains. Certifying run after the last change: `cargo fmt --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo nextest run --workspace --locked --profile ci` (6282 passed, 120 skipped); `scripts/check-test-wallclock.sh`; `scripts/check-helper-sizes.sh`; and for `crates/paneflow-browser-host`, fmt, clippy `--all-targets` and nextest (77 passed).

---

### EP-005: GPU presentation on Linux

The shared-texture path under Wayland and X11, with the CPU path as its explicit fallback. On a native Wayland window a displayed tab is composed by the compositor in a subsurface of its own (US-058 to US-062, added 2026-11-26 after US-035 measured the cost of redrawing the window for every page frame), whatever its transport and its container, below the window with its area punched transparent (US-063 to US-065, added the same day after the second A/B round). US-031, US-032, US-033 and US-035 are engaged only if US-007 recorded GO for the Linux GPU path. US-034 is platform-neutral (the per-tab presentation state, its indicator and its setting) and is built either way; no story outside this epic depends on the other four.

**Definition of Done:** on the Linux development machine under native Wayland and under X11, a displayed tab presents through an imported dmabuf (composed in a subsurface on a native Wayland window, drawn by GPUI elsewhere), a forced import failure switches the tab to the CPU path with a visible indicator, a page on either path in the dock or in a pane of a native Wayland window never makes the window redraw for its frames, and the A/B latency method of TD-17 shows no regression while the video fixture plays in the dock and in a pane; the measurement is a section of this PRD.

#### US-031: Add the external-texture seam to the vendored renderer
**Description:** As a maintainer, I want the vendored `gpui_wgpu` to draw an imported texture through the image atlas so that a GPU frame needs no change to the `gpui` core crate.

**Priority:** P1
**Dependencies:** Blocked by US-025

**Acceptance Criteria:**
- [x] Given `vendor/gpui_wgpu`, when an image id is registered as externally backed, then `get_or_insert_with` for that id returns a tile covering the registered texture without calling the build closure.
- [x] Given a registered id that is unregistered, when the next frame is drawn, then the texture is released and a later paint of that id uses the ordinary upload path.
- [x] Given the header of `vendor/gpui_wgpu/Cargo.toml`, when it is read, then it names this change and when to drop it.
- [x] Given the seam, when the vendored crate's own tests run, then a test covers register, draw and unregister.
- [x] Given the registration API is called from a thread other than the one owning the renderer, when the call is made, then it is rejected or marshalled without a data race, proven by a test.

#### US-032: Export frames from the host as owned dmabufs
**Description:** As a maintainer, I want the host to hand out textures it owns so that a frame stays valid after CEF's callback returns.

**Priority:** P1
**Dependencies:** Blocked by US-031

**Acceptance Criteria:**
- [x] Given a CEF accelerated frame, when the host receives it, then it copies it into a texture of a pool it owns and sends that texture's descriptors, format, modifier and size over the protocol.
- [x] Given a frame sent, when the window has not released it, then the host does not write to that texture.
- [x] Given the copy has not completed on the GPU, when the frame would be sent, then the host waits for completion on a host thread, never on the window.
- [x] Given the window disconnects, when the host observes it, then every pooled texture is released.
- [x] Given CEF falls back to software painting for a tab, when the host observes it, then it switches that tab to the CPU path and reports the reason.

#### US-033: Import and present GPU frames in the window
**Description:** As a user, I want the page drawn straight from GPU memory so that video and animation cost no CPU copy.

**Priority:** P1
**Dependencies:** Blocked by US-032, US-034

**Acceptance Criteria:**
- [x] Given a frame descriptor received, when the window imports it, then the page area draws it clipped to its area and under Paneflow's popups, as on the CPU path.
- [x] Given a host that stops answering while a tab presents, when a test stalls the host, then the window keeps drawing terminal frames and no main-thread call is waiting on the host.
- [x] Given the page area resized, when frames of the new size arrive, then the old import is released.
- [x] Given the graphics device is lost, when it is recreated, then the tab resumes presenting without a restart.
- [x] Given a format or modifier the device cannot import, when import fails, then the tab moves to the CPU path through the presentation state of US-034 and the failure reason is recorded.
- [x] Given a tab hidden, when it is no longer displayed, then its imported textures are released.

#### US-034: Make the fallback explicit
**Description:** As a user, I want to know when the browser runs on the slower path and why.

**Priority:** P1
**Dependencies:** Blocked by US-025, US-021

**Acceptance Criteria:**
- [x] Given the per-tab presentation state (GPU, CPU by setting, CPU by fallback with a reason), when it is read, then it is platform-neutral code with a unit test for each transition.
- [x] Given a tab on the CPU path by fallback, when it is displayed, then the browser chrome shows an indicator whose tooltip states the reason.
- [x] Given the setting `browser.gpu_presentation` set to off, when a tab is displayed, then it uses the CPU path and no indicator of failure is shown.
- [x] Given `paneflow browser status --json`, when it runs, then it reports the presentation path of each tab and the last fallback reason.
- [x] Given a simulated GPU import failure in a session, when another tab opens in that session, then it starts on the CPU path.

#### US-035: Measure both paths against the terminal
**Description:** As a maintainer, I want evidence that the browser does not slow the terminal so that no performance claim ships unmeasured.

**Priority:** P1
**Dependencies:** Blocked by US-033, US-058, US-059, US-060, US-061, US-062, US-063, US-064, US-065

**Acceptance Criteria:**
- [x] Given the video fixture playing in the dock on the GPU path, when the A/B method of TD-17 is run in a debug build on a tagged home, then the nine no-browser medians (A15) and the with-browser medians are recorded in this PRD.
- [x] Given the same video on the CPU path, when the method is run, then its medians are recorded beside the first.
- [x] Given either run shows a regression, when the section is written, then the regression is stated in its first line and the affected path is disabled by default. Revised on 2026-11-26 (version 2.5): a run "shows a regression" when its path is not shown non-inferior to its control by the margins of TD-17 registered in `rule.json` before its first run, or, on a native Wayland window, breaks the root-render or page-frame invariant of US-065; each campaign runs nine runs of the path against nine controls.
- [x] Given the measurement, when the test tree is searched, then no unit test asserts a duration for it.
- [x] Given both runs, when they are made, then each runs once with Paneflow's window as a native Wayland client and once as an X11 client, with nine no-browser runs each (A15).

#### US-058: Compose a displayed tab's frames in a Wayland subsurface
**Description:** As a user on a native Wayland window, I want the compositor to show the page's frames itself so that a playing page never makes Paneflow's window redraw.

**Priority:** P1
**Dependencies:** Blocked by US-033

**Acceptance Criteria:**
- [x] Given a tab displayed on the GPU path in a native Wayland window, when the window presents it, then `src-app` creates a `wl_subsurface` of the window's `wl_surface`, from the `wl_display` and `wl_surface` GPUI exposes through `raw-window-handle`, on an event queue of its own, desynchronized and with an empty input region, and `vendor/gpui_linux` is unchanged.
- [x] Given a pool announced by `GpuSurface`, when the presenter receives it, then each slot becomes one `wl_buffer` through `zwp_linux_dmabuf_v1` with the pool's fourcc, modifier and plane layout, created once per pool generation and destroyed when the generation is replaced.
- [x] Given a frame descriptor for the tab, when it arrives, then a presenter thread attaches the slot's buffer, damages it and commits the subsurface, and no call reaches the GPUI main thread and no redraw of the window is requested, proven by a counter of root renders that does not move while frames are committed.
- [x] Given the compositor sends `wl_buffer.release` for a slot, when the presenter dispatches it, then that slot is released to the host, and a slot is never released while the compositor holds it, proven against the in-process test compositor of this story.
- [x] Given the in-process test compositor (a `wayland-server` display in the test that records requests and sends releases on demand), when the tests run on the Linux CI runner, then they cover create, attach, commit, release, a new pool generation and the window closing, with no real compositor.
- [x] Given the window as an X11 client, when a tab is displayed, then it keeps the GPUI atlas path of US-033.

#### US-059: Place, scale and hide the subsurface with the page
**Description:** As a user, I want the page to sit exactly in its area at any scale so that the subsurface looks like the page GPUI would have drawn.

**Priority:** P1
**Dependencies:** Blocked by US-058

**Acceptance Criteria:**
- [x] Given the page element's bounds in a frame, when its prepaint runs, then it publishes the bounds and visibility to the presenter without waiting on it, and the presenter applies `set_position` and a `wp_viewport` destination in logical pixels, the buffer staying in device pixels.
- [x] Given a fractional scale (1.25, 1.5, 1.75), when the page is presented, then the buffer size equals the destination size times the scale, rounded as GPUI rounds the page area, proven against the test compositor.
- [x] Given the page area resized, when frames of the new size arrive, then the old generation's buffers are destroyed after their release and no buffer of one size is shown at the other size's destination.
- [x] Given a tab hidden, a pane closed or the window minimized, when it is no longer displayed, then the subsurface has no buffer attached and its slots return to the host.
- [x] Given a page in a container whose corners are rounded, when it is displayed, then it keeps the atlas path, and DESIGN.md states which browser containers have square corners and therefore take the subsurface.
- [x] Given a live debug build on a tagged home under GNOME on Wayland, when the dock and a pane each show a page at scales 1 and 2, then screenshots show each page in its area with no offset, recorded in this PRD.

#### US-060: Draw Paneflow's own surfaces above a page
**Description:** As a user, I want Paneflow's menus, dialogs and tooltips to stay above the page so that the subsurface never hides them.

**Priority:** P1
**Dependencies:** Blocked by US-058, US-031

**Acceptance Criteria:**
- [x] Given a frame of the window, when the scene is drawn, then the external-texture seam of `vendor/gpui_wgpu` reports for each registered page image whether any primitive drawn after its sprite intersects the sprite's bounds inside the content mask, and its `Cargo.toml` header names this extension.
- [x] Given a menu, the site information panel, a dialog, the omnibox suggestions or a tooltip crossing the page, when that frame is drawn, then the tab is drawn through the GPUI atlas in that frame and the subsurface has no buffer, and when nothing crosses it any more the tab returns to the subsurface.
- [x] Given a switch between the two, when it happens, then exactly one of them shows a page frame in every window frame, proven by a scene test that checks no frame shows both and none shows neither.
- [x] Given a page frame arriving while the tab is drawn through the atlas, when the presenter receives it, then it hands the frame to the window instead of committing it.
- [x] Given the seam's report, when the scene is drawn, then computing it adds no allocation per frame beyond the first, proven by the seam's tests.

#### US-061: Fall back when the compositor cannot take the page
**Description:** As a user, I want the page to keep showing when the compositor does not accept Chromium's buffers so that delegated compositing is an optimization and never a failure.

**Priority:** P1
**Dependencies:** Blocked by US-058, US-034

**Acceptance Criteria:**
- [x] Given the compositor's dmabuf feedback, when the presenter starts, then it reads the formats and modifiers of every tranche and of the main device, and a pool whose fourcc and modifier the feedback lists takes the subsurface.
- [x] Given a pool the feedback does not list, when the window sees it, then it asks the host for a pool with a modifier from the feedback through a field of `Present`, and the host exports one when its device can, otherwise keeps its own.
- [x] Given neither, or a compositor without `zwp_linux_dmabuf_v1` version 4, `wl_subcompositor` or `wp_viewporter`, when a tab is displayed, then it stays on the GPUI atlas path, and `paneflow browser status --json` reports per tab how it is composed (`subsurface` or `window`) and why not the subsurface.
- [x] Given a buffer the compositor rejects (`zwp_linux_buffer_params_v1.failed`) or a protocol error on the presenter's queue, when it happens, then the tab moves to the atlas path for the rest of the session with the reason recorded, and the window keeps running, proven against the test compositor.
- [x] Given a fallback of this story, when the tab is displayed, then no indicator of US-034 is shown, since the page still comes from GPU memory.

#### US-062: Attribute the window's cost in the latency A/B
**Description:** As a maintainer, I want the A/B to tell the transport's cost from the window's redraw cost so that a regression names its cause.

**Priority:** P1
**Dependencies:** None

**Acceptance Criteria:**
- [x] Given `scripts/latency-ab.sh`, when it runs with `--path redraw`, then its third arm redraws an empty rectangle at the video's frame rate with no browser, as EP-001's diagnostic campaign did, and `verdict.py` judges it by the same rule.
- [x] Given every run, when its report is written, then it records how its tab was composed (`subsurface`, `window` or none) and the window's root renders per second, and a `gpu` run on a native Wayland window whose tab was not composed in the subsurface makes the campaign invalid.
- [x] Given the measurement, when the test tree is searched, then no unit test asserts a duration for it.
- [x] Given the method, when `bench/README.md` is read, then it documents the arms, the rule and the expected root renders per second while a page plays.

#### US-063: Compose CPU frames in the subsurface through shared memory
**Description:** As a user whose page is on the CPU path, I want the compositor to show its frames itself so that the fallback path never makes Paneflow's window redraw either.

**Priority:** P1
**Dependencies:** Blocked by US-058, US-061

**Acceptance Criteria:**
- [x] Given a `Surface` announced by the host for a tab on the CPU path, when the presenter receives it, then each of its slots becomes one `wl_buffer` from a `wl_shm` pool over the slot's shared memory, with the format that matches the frame's pixel layout (`argb8888`, premultiplied, as GPUI draws it) and the surface's stride, created once per surface generation and destroyed after their release when the generation is replaced.
- [x] Given a shared-memory frame for a tab composed in the subsurface, when it arrives, then the presenter thread attaches, damages and commits the slot's buffer, and no frame reaches the window, proven against the test compositor by the router never being called and the root-render counter not moving.
- [x] Given the compositor holds a slot's buffer, when the host looks for a free slot, then that slot stays busy until `wl_buffer.release`, so the host never paints into a buffer on screen, proven against the test compositor.
- [x] Given a frame shown through `wl_shm`, when the test compositor reads its buffer, then its bytes equal the frame the window would have drawn, a page without a background included (opaque white, US-025).
- [x] Given the shared memory cannot back a `wl_shm` pool (the compositor refuses it, or the format is not offered), when a tab is displayed, then it keeps the window path with the reason in `paneflow browser status --json`, and no indicator of US-034 is shown.
- [x] Given a tab on the CPU path in a container that takes the subsurface, when `paneflow browser status --json` is read, then it reports `composition: subsurface`.

#### US-064: Place the page below the window and punch its area
**Description:** As a user, I want Paneflow's menus, tooltips and rounded corners to stay above a composed page without the page ever moving back into the window so that every browser container, panes included, gets the compositor's path.

**Priority:** P1
**Dependencies:** Blocked by US-058, US-059, US-060, US-063

**Acceptance Criteria:**
- [x] Given a tab composed in a subsurface, when it is placed, then the subsurface sits below the window's surface (`wl_subsurface.place_below` its parent), and the window draws the page area as transparent pixels through a punch primitive of the external-texture seam that replaces the target's pixels instead of blending, and the header of `vendor/gpui_wgpu/Cargo.toml` names this extension.
- [x] Given the Linux shell, opaque by default, when a page is composed below the window, then the window's surface is transparent (GPUI's transparent background, presented with a premultiplied alpha mode, so it declares no opaque region with either decoration mode) while the window paints its shell opaque itself, as `linux_chrome_material` already does, and nothing else in the window changes color; where the surface offers no premultiplied alpha mode, the tab keeps the overlay of US-058 to US-060, with the reason in `paneflow browser status --json`.
- [x] Given a page in a pane's rounded card, when it is displayed, then it is composed below the window and the card's corners, drawn by the window, cover the page's corners, and DESIGN.md states that every browser container takes the subsurface.
- [x] Given a menu, the site information panel, a dialog, the omnibox suggestions or a tooltip crossing the page, when that frame is drawn, then the subsurface keeps its buffer and the window's pixels over the page area are that surface's where it is drawn and transparent elsewhere, proven by a scene test on GPUI's headless renderer, and no page frame reaches the window.
- [x] Given a fractional scale (1, 1.25, 1.5, 1.75, 2), when a page is composed, then the punched area and the subsurface cover the same device pixels, proven by a test that compares the punched rectangle with the subsurface's position and viewport destination.
- [x] Given the window's background blurred (`window_backdrop` set to `blurred`, which GPUI asks of the compositor through `ext-background-effect`), when a page is displayed, then it is not blurred: the page area is left out of the blur region, or, if that needs a change to `vendor/gpui_linux`, the tab keeps the overlay with the reason.
- [x] Given a live debug build on a tagged home under GNOME on Wayland, when the dock and a pane each show a page at scales 1 and 2 with a menu open over it, then screenshots show the page in its area with no offset and no seam line, the menu above it and the pane's corners rounded, recorded in this PRD.
- [x] Given the occlusion report of US-060, when a page is composed below the window, then no frame-by-frame switch happens; the report keeps serving the overlay fallback only.

#### US-065: Measure every path and container against the window's root renders
**Description:** As a maintainer, I want the latency A/B to cover the CPU path and the pane as well as the dock so that "the window never redraws for a page's frames" is measured where it can fail.

**Priority:** P1
**Dependencies:** Blocked by US-062, US-063, US-064

**Acceptance Criteria:**
- [x] Given `scripts/latency-ab.sh`, when it runs with `--container pane`, then the path's runs show the video tab in a pane instead of the dock, every report records its container, and `rule.json` names it.
- [x] Given a `cpu` or `gpu` run on a native Wayland window, when its tab was not composed in the subsurface, then the campaign is invalid.
- [x] Given a campaign on a native Wayland window, when `verdict.py` judges it, then the path also regresses when any of its runs renders the root view more than 5 % more often per second than the most frequent control run, a rule written into `rule.json` before the first run.
- [x] Given the method, when `bench/README.md` is read, then it documents the container option, the root-render rule and the expected rate in every arm.
- [x] Given the measurement, when the test tree is searched, then no unit test asserts a duration for it.

#### EP-005 implementation notes

Recorded 2026-11-26 by the implementation run, for the review.

- **Ozone's headless backend gives no accelerated frame.** A probe on 2026-11-26 (local evidence under `tasks/evidence/agents-browser/ep005-headless-probe/`) ran the product host with shared textures on under `--ozone-platform=headless`: `OnAcceleratedPaint` was never called, so EP-004's headless choice and the GPU path exclude each other. Arthur's decision: when `browser.gpu_presentation` is on and an X display answers (XWayland under GNOME), the host runs `--ozone-platform=x11 --use-angle=vulkan --disable-accelerated-video-decode`, which keeps the reported device scale factor; otherwise it stays headless on the CPU path and the reason is shown. The window names its Vulkan device (`--paneflow-gpu-frames=<device UUID>`), and the host's `Welcome` answers `gpu: available` or `unavailable` with the reason (protocol version 8).
- **Transport.** For each accelerated paint the host imports Chromium's dmabuf, copies it into an image it owns (queue-family transfer from and back to `VK_QUEUE_FAMILY_EXTERNAL`, fence wait on CEF's UI thread), then composes the page and its popup into a free slot of a pool of three DRM-modifier images it exports (`GpuSurface` carries the descriptors, fourcc, modifier and plane layout; `Frame` names the slot). The window imports each slot once into the GPUI atlas through the US-031 seam and releases a slot only when the GPU work that sampled it is done. A tab presented on the CPU path by a GPU host reads its captured frame back into shared memory, so a running host serves both paths. `crates/paneflow-browser-host/src/gpu.rs` holds the Vulkan code behind `FrameDevice`, which the presentation tests replace with a fake.
- **Found while documenting the A/B:** the window first named its device only when a tab was displayed, so a host started by an agent's tab ran headless for the rest of its life. The device is now handed to the client when the runtime starts and whenever the setting changes (`browser_control::sync_gpu_device`). The A/B's new check (a `gpu` run whose tab ended on the CPU path is invalid) caught it in a live run.
- **Fallback reasons in this version:** the host has no X display or no Vulkan device that shares dmabufs, Chromium painted the page in software, the window's device cannot import the modifier, or the browser engine was started without GPU presentation. After the first failure in a window, new tabs start on the CPU path (US-034).
- **Tests.** Seam: `vendor/gpui_wgpu/tests/external_texture.rs` (`cargo test --locked -p gpui_wgpu -p paneflow-app --test external_texture`). Host, with the real engine: `crates/paneflow-browser-host/tests/gpu.rs`, which takes the GPU branch when the host reports it available and the fallback branch otherwise; `PANEFLOW_EXPECT_GPU_FRAMES=1` makes it fail unless the GPU branch runs, and `env -u DISPLAY` forces the fallback branch. Host presentation against a fake device: `present.rs`, module `gpu_path`. Window: `src-app/src/browser/gpu_frames.rs` on GPUI's headless renderer, and the ignored `a_page_painted_by_the_browser_host_is_imported_and_drawn_by_the_window`, which drives a real host (`PANEFLOW_BROWSER_HOST=$PWD/crates/paneflow-browser-host/target/debug/paneflow-browser-host cargo nextest run -p paneflow-app --run-ignored only -E 'test(a_page_painted_by_the_browser_host)'`) and checks the color the window draws from the imported dmabuf. Presentation state: `crates/paneflow-browser-control/src/presentation.rs` and three tests in `control.rs`; the indicator: `a_tab_on_the_cpu_path_by_failure_shows_why_and_one_by_setting_shows_nothing`.
- **Not verified:** `aarch64-unknown-linux-gnu` (A14), an Xorg server rather than XWayland, AMD and Intel GPUs (the development machine is NVIDIA, modifier `0x300000000606014`), and a window and host on two different GPUs.
- **Delegated compositing (US-058 to US-061).** `src-app/src/browser/subsurface/` holds it. `for_window` (`mod.rs`) wraps GPUI's `wl_display` and `wl_surface` from `raw-window-handle` (`Backend::from_foreign_display`) and starts one `Presenter` per window (`presenter.rs`): a thread with its own event queue that binds `wl_compositor`, `wl_subcompositor`, `wp_viewporter` and `zwp_linux_dmabuf_v1` version 4 or 5, reads the default dmabuf feedback (`feedback.rs`, every tranche and the format table), and for each attached tab creates a desynchronized subsurface with an empty input region and a viewport. The router hands each page frame to the presenter first (`router.rs`, `subsurface::offer`): in the subsurface the frame is attached, damaged and committed on the presenter thread and the window is not woken; drawn by the window, the frame goes back through the router to `BrowserView::show_frame`. Buffers are created with the asynchronous `create` request, so a refused buffer is a `failed` event and not a protocol error; a slot returns to the host once the compositor, the atlas and the presenter's latest frame have all let go of it (`hold.rs`).
- **Frame by frame (US-060).** The seam's report (`vendor/gpui_wgpu/src/external_texture.rs`, module `occlusion`) runs in `render_frame` after the atlas collects the frame and before anything is recorded; it calls the window's hook, which promotes or demotes each tab, then settles which page sprites the frame skips. A transition switches the subsurface to synchronized mode and attaches the buffer (or none) in the same window frame, so the compositor applies it with the window's commit; the next frame commit restores desynchronized mode. A page that nothing covers is not sampled by the atlas, and the seam releases at once a frame the atlas never sampled.
- **Containers (superseded by US-064).** Until US-064 the dock's browser tab took the subsurface and a tab in a pane's rounded card stayed drawn by the window. Since US-064 every container takes the subsurface below the window (DESIGN.md, browser section); an X11 window keeps the window path, and a window whose surface offers no premultiplied alpha or whose background is blurred keeps the overlay in the dock and the window path in a rounded pane, each with its reason in `browser status --json` (`composition`, `composition_reason`); a sticky failure (a refused buffer, a lost presenter) keeps the tab in the window for the session.
- **CPU frames through `wl_shm` (US-063).** A tab on the CPU path now holds its shared-memory slots instead of copying them (`FrameStore::hold_pixels`, `FrameContent::Shared` and `SharedSurface` in `crates/paneflow-browser-client/src/frames.rs`): the presenter attaches while it composes the tab and releases the hold when it detaches. `presenter.rs` keys its pools by kind and generation (`Source::Gpu` or `Source::Shm`), builds one `wl_buffer` per slot from a `wl_shm` pool over the slot's descriptor (`argb8888`, the surface's stride; the pool is destroyed right after its buffer), and returns a slot to the host only once the compositor, the atlas and the latest frame have all let it go (`SlotHold`). A compositor without `wl_shm` or without `argb8888` keeps the tab in the window with the reason (`NO_SHM`, `NO_ARGB`, `SHM_UNUSABLE`). Tests against the test compositor in `src-app/src/browser/subsurface/tests.rs`: `each_slot_of_a_cpu_surface_becomes_one_wl_shm_buffer_created_once_per_generation`, `cpu_frames_below_the_window_are_committed_by_the_presenter_and_never_reach_the_window` (the router is never called and `ROOT_RENDERS` does not move), `a_shared_slot_stays_busy_until_the_compositor_releases_its_buffer`, `a_frame_shown_through_wl_shm_holds_the_bytes_the_window_would_draw` (a page without a background included), `a_compositor_without_wl_shm_or_argb_keeps_a_cpu_page_in_the_window_and_says_why`.
- **Underlay (US-064).** The page's subsurface is placed with `place_below` its parent (`Stack::Below` in `presenter.rs`) and the window punches the page area: the seam's `ExternalImage::set_underlay` marks the page, `FramePages::punches` lists it when the surface is premultiplied, and `wgpu_renderer.rs` draws its sprite through a punch pipeline (`external_texture_punch.wgsl`, blend `Zero`/`OneMinusSrcAlpha` on color and alpha) whose fragment writes the sprite's coverage, rounded corners included, so the window's pixels there become transparent and what the window draws later (menus, tooltips, focus rings) stays above. The header of `vendor/gpui_wgpu/Cargo.toml` names the extension. On a server-decorated Wayland window the shell switches to GPUI's transparent background while a page is composed below and paints its shell opaque over black (`linux_backdrop::underlay_appearance`, `opaque_over_black`); GNOME's client-side decorations are already transparent. `subsurface::stacking` keeps the overlay of US-058 to US-060, with the reason, when the surface offers no premultiplied alpha (`NO_PREMULTIPLIED`) or the background is blurred (`BLURRED`): excluding the page from the blur region would need a change to `vendor/gpui_linux`, which this epic may not touch. A page below the window is never demoted frame by frame: the occlusion report ignores it and serves the overlay fallback only. The page takes the card's bottom radii (`CardShape::page_corners`, a flush card's included, `flush_corner_radii`). A rectangular subsurface below the window shows through wherever the window is transparent, so a page that reaches a rounded window corner (client-side decorations, a floating window) is moved in by the few pixels that keep its corner inside the window's outline and rounded concentrically with it (`PageRect::fit`, `csd::window_shape`); the gap is drawn by the window with the page area's fill (the frame's corner color on the CPU path, the surface color on the GPU path). The punched rectangle and the subsurface share one integral rectangle (`PageRect::inside`, then `fit`). Tests: the seam test `a_page_below_the_window_is_punched_to_transparent_pixels_under_what_the_window_draws_above`; `a_menu_over_a_page_below_the_window_is_the_only_window_pixel_over_the_page` and `a_page_below_the_window_stays_composed_while_paneflow_draws_over_it` in the subsurface tests; `the_punched_rect_and_the_subsurface_cover_the_same_device_pixels_at_every_scale` (scales 1, 1.25, 1.5, 1.75, 2) and `a_page_in_a_rounded_window_corner_stays_inside_the_window_outline` in `browser/view.rs`; `x11_blur_or_no_premultiplied_alpha_keep_cpu_and_rounded_pages_in_the_window`; `a_page_below_an_opaque_wayland_window_makes_it_transparent_over_an_opaque_base` in `linux_backdrop.rs`.
- **Live pass, 2026-11-26 (US-064).** Same setup as US-059's (GNOME Shell 51.1 headless, own D-Bus session, debug build on throwaway `~/.paneflow-dev-us064-live-*` homes, the `edges.html` page), with pointer and keys injected through Mutter's RemoteDesktop session. The dock tab is opened by ctrl-clicking a URL echoed in the terminal; the pane by a saved layout. With the page's Site information panel open over it (a tooltip in a second pane capture), every capture reports `presentation: gpu`, `composition: subsurface` and no reason, and the panel is drawn above the page. Dock at scale 1: page bounding box equals its corners' bounding box, borders 4 device px and corners 24 on all four sides. Dock at scale 2 (a 1600x1000 monitor switched to scale 2 after the tab opened, so the window exceeds the screen): left and top borders 8 device px, the visible corner 48. Pane at scale 1 and at scale 2 (3200x2000 monitor at scale 2 from the start): top and right borders and the three square corners exact (4/24 and 8/48 device px); on the left the window's sidebar divider covers the page's first logical column, as in US-059's capture; the bottom right corner is rounded concentrically with the window's, no page pixel outside the window's outline. This pass found the corner leak fixed by `PageRect::fit`: before it, the page showed through outside the window's rounded corner. No offset and no seam line in any capture. Captures, status, `edges.txt` and scripts are local evidence in `tasks/evidence/agents-browser/ep005-us064/`.
- **Modifiers (US-061).** `Present` carries an optional `modifiers` list (protocol version 9); the host re-exports its pool with the first modifier its device shares with that list, else keeps its own (`gpu::prefer`, `Presentation::prefer_modifiers`).
- **Limit of the shared connection.** The presenter shares GPUI's `wl_display`, and libwayland makes a protocol error fatal to the whole connection, so the window cannot outlive a real protocol error on the presenter's objects. Prevention is what the code relies on: requests are validated against the feedback before they are sent and buffer creation is asynchronous. The test compositor proves the presenter's own handling (the thread ends, the tab falls back, nothing reaches the GPU failure indicator), not survival of the window's connection.
- **Live pass, 2026-11-26 (US-059).** GNOME Shell 51.1 headless (`gnome-shell --headless --wayland --virtual-monitor`, its own D-Bus session, XWayland on demand for the host), debug build on throwaway homes, the window a native Wayland client, a page with a 4 CSS px magenta border and 24 CSS px green corners. Captures through the screenshot portal at scales 1 (1600x1000) and 2 (3200x2000, `gdctl set --scale 2`). Dock: `composition: subsurface`, the page's bounding box equals its corners' bounding box, borders 4 and 8 device px and corners 24 and 48 device px on all four sides, exactly as expected. Pane: `composition: window` (rounded container), the same at the top, right and bottom; on the left the window's 1 logical px sidebar divider, which runs the window's full height in every capture, covers the page's first column. The bottom right corner is clipped by the window's rounded corner. Captures, status, pixel measurements and scripts are local evidence in `tasks/evidence/agents-browser/ep005-us059/`.

#### EP-005 review

Reviewed 2026-11-27 (tier deep) by a fresh agent against the working tree on `f66fe31e`, every criterion traced from its entry point (the router's frame waker, `BrowserView::place` in the page canvas's prepaint, the presenter thread, `browser status --json`, `scripts/latency-ab.sh`) to the code, with one independent read-only correctness review of the presenter. Local evidence for this section is under `tasks/evidence/agents-browser/ep005-review/` (untracked).

Defects found and fixed in the review:

- **A page went blank when the window came back from being hidden** (US-059). Hiding the window (minimized, or on another workspace, which GNOME reports as suspended) drops the latest frame and the window's copy so the host gets its slots back, but nothing asked for the page again when the window was shown: a page that does not repaint by itself stayed blank. Reproduced live before the fix (GNOME Shell 51.1 headless, CPU path in a pane, a workspace round trip: the page area empty afterwards, `composition` still "the window is not shown"); after the fix the page is back and composed in the subsurface, on the CPU and GPU paths. `Presenter::set_window_visible(true)` now asks the view to present each tab again (`Outbox::Ask`, routed to `BrowserView::represent`, so the host composes its current frame).
- **A CPU page composed below the window went blank when its tab left the subsurface** (US-063, US-064). The window's own copy of a CPU frame is hidden while the compositor shows it, so when the view detached the tab (the window's background turned blurred, a refusal of `subsurface::refusal`), the window had nothing to draw until the page repainted. Reproduced live before the fix (switching `background_style` to `blended` while the page showed: page area empty, `composition: window` with the blur reason); after it the page shows, drawn by the window. `Presenter::detach` now asks the view to present a tab that was composed in the subsurface again. The same request also recovers a frame taken by the presenter just as the tab was detached.
- Regression tests through the presenter and the in-process test compositor: `a_restored_window_asks_the_host_to_present_each_page_again` (overlay and underlay) and `detaching_a_page_composed_below_the_window_asks_the_host_to_present_it_again`; both failed before the fix. `Sink::ask_modifiers` was renamed `represent`, since it now serves both requests.

Found and left as they are (no criterion broken, each needs a compositor-timing harness the test compositor does not have yet):

- A slot re-attached by the overlay (a menu closed before the compositor's `release` for the previous detach was dispatched) can have that stale `release` clear its hold, so the host may get the slot back one compositor frame early (`presenter.rs`, `commit_latest` and the `WlBuffer` release handler). Fixed in the rework below.
- `retire_tab` destroys buffers the compositor may still hold and returns their slots at once; the subsurface is destroyed first, so at most one in-flight composition reads a slot the host may already reuse. Fixed in the rework below.
- A `zwp_linux_buffer_params_v1.created` answer for a tab detached and re-attached within one round trip fills a slot that the new request fills again, leaking one `wl_buffer` (the `Created` handler overwrites `slot.buffer` without destroying it). Fixed in the rework below.
- Leaving the subsurface while the page sits below the window (`back_to_window`) commits the empty subsurface unsynchronized, so the page area can be empty for one window frame until the window draws the page; this happens only on a change of stacking, a failure or the page being hidden.
- The atlas marks a delegated page's frame as sampled in `before_frame` even when it skips the sprite, so one superseded slot waits for the next window frame before it returns to the host; the host keeps two slots and the A/B shows no regression.
- The seam's tests (`vendor/gpui_wgpu/tests/external_texture.rs`, `occlusion.rs`) are not part of `cargo nextest run --workspace`, so CI does not run them; they pass when run as the implementation notes say (8 and 1 tests). Adding them to `run_tests.yml` is a CI change outside this epic. Fixed in the rework below.

Verified as recorded: the eight fourth-round campaigns re-judged by `verdict.py` from their run files give "no regression" each, every `rule.json` written before its first run; the GPU branch of the host tests runs with `PANEFLOW_EXPECT_GPU_FRAMES=1`; the ignored real-host import test passes; the US-064 captures measure 4 device px borders at scale 1 on the unobstructed side. Windows and macOS were reviewed by inspection only (no cross target installed); the Linux-only code is behind `cfg(target_os = "linux")` with a stub elsewhere.

Gates after the last change: `cargo fmt --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo nextest run --workspace --locked --profile ci`, `scripts/check-test-wallclock.sh`, the browser host's fmt, clippy and nextest against its own manifest, `cargo deny check advisories licenses sources`, `python3 scripts/latency-ab/test_verdict.py`. The A/B was not run again: the fixes change only what happens when a tab leaves the subsurface or the window is shown again, which no campaign does.

#### EP-005 rework after the first review

Reopened 2026-11-27, right after the first review. Arthur's rule for this epic is that corrections go back through implementation and then to a fresh reviewer, and the first review had fixed code inside the review. Three of the findings it left were correctness defects in the epic's own code, so they were fixed rather than left, and a live check of those fixes found a fourth, older defect. Every story is back to `IN_REVIEW` until a second, independent review.

Fixed (`src-app/src/browser/subsurface/presenter.rs`; tests in `subsurface/tests.rs` against the in-process compositor, each failing before its fix):

- **A buffer the compositor has not released is never attached again** (US-060). `wl_buffer.release` is not tied to one commit, so a release sent for a detach could clear the hold of the same buffer attached again by the overlay, and the host could reuse a slot the compositor was showing. `Tab::awaits_release` now refuses to attach a slot whose buffer is still held and is not the one on screen; the presenter asks the host for the page once (`Outbox::Ask`), which it presents in a free slot, and a page below the window is promoted again on the release. Test: `a_page_shown_again_before_the_compositor_released_its_buffer_waits_for_a_free_slot`.
- **A retired tab keeps each buffer the compositor holds until it is released** (US-058, US-059). `retire_tab` used to destroy every buffer and return its slot at once; held buffers now wait in `Shared::retiring` for their `release`, unheld ones go at once, and the presenter's shutdown drops what is left. Test: `a_detached_tab_keeps_each_buffer_the_compositor_holds_until_the_compositor_releases_it`; `a_hidden_tab_or_window_leaves_the_subsurface_empty_and_returns_its_slots` now lets the compositor release before it expects the slots back.
- **A compositor answer reaches only the attachment that asked for it** (US-058). Each attachment of a tab carries an `epoch` in `BufferKey`, so a `created` answer or a `release` for a tab detached and attached again within one round trip no longer lands in the new attachment's slots; an answer for a gone attachment destroys its buffer, and a slot that already has a buffer is never overwritten. Test: `a_buffer_answered_for_a_tab_detached_since_is_destroyed_instead_of_kept` (the test compositor can now hold `created` answers back, `Config::defer_created`).
- **A tab attached again asks the host for its page** (US-063, US-064; found live, present in the reviewed code as well). With the window's background switched to blurred and back to opaque, the page area stayed blank (the window drew the new, empty GPU image) and the status kept "the compositor has not described its buffers yet": the view starts a new presenter, which became ready, but nothing asked the host for a page that does not repaint by itself. Each attachment now asks the host once, as soon as the compositor is known. Test: `a_tab_attached_again_asks_the_host_for_its_page_once_the_compositor_is_known`. Reproduced with the review's code reconstructed (`ep005-fix2/out/cpu-review-code/`), then fixed live on both paths.

Decisions, each taken under Arthur's standing instruction to apply the most rigorous approach rather than ask:

- **No second `wl_buffer` per slot.** Pre-created aliases would make every release unambiguous, but US-058 asks for one `wl_buffer` per slot, and per-commit release needs explicit synchronization (`linux-drm-syncobj-v1`), which not every compositor offers. Cost of the chosen rule: when a menu closes before the compositor released the page's buffer, the window keeps drawing the page until the host presents it again or the release arrives, never blank and never twice. The scene test of US-060 now lets the compositor release between window frames, as a compositor does after the repaint where a buffer leaves the screen, and still checks that exactly one of the window and the subsurface shows the page in every frame.
- **The seam's tests join the Linux CI test job.** A proof CI never runs decays: `run_tests.yml` now runs `cargo nextest run --locked --profile ci -p gpui_wgpu --test external_texture --test occlusion` on Mesa lavapipe, already installed there, before the workspace suite so that the JUnit report the later steps read stays the workspace's. The nine tests pass locally on lavapipe (`VK_ICD_FILENAMES` set to `lvp_icd.x86_64.json`).
- **Left as they are:** the one-frame empty page area when a page below the window goes back to the window (`back_to_window`), because synchronizing that detach would leave the subsurface in synchronized mode, where every page frame waits for a window commit, which brings back the window redraws US-058 to US-065 removed; and the superseded slot that waits one window frame in `before_frame`, a latency the A/B does not register.

Live evidence (local, `tasks/evidence/agents-browser/ep005-fix2/`): GNOME Shell 51.1 headless, debug build on throwaway homes, the `edges.html` page in a pane, five cycles of the background to blurred and back to opaque on each path: the page shows at every step (`probe.txt`) and is composed in the subsurface after every return (`status-*.json`), so the host is never starved of slots and Mutter releases the retired buffers. Invariant check after the fixes, three runs against three controls on a native Wayland window: `20261127T014437Z` (GPU, dock) and `20261127T015335Z` (CPU, pane), every path run in the subsurface, no page frame reached the window, root renders under their ceiling, both non-inferior.

Gates after the last change, all passing (outputs in `ep005-fix2/gates/`): `cargo fmt --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo nextest run --workspace --locked --profile ci` (6342 passed); the seam's tests on lavapipe (9 passed); `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `uvx zizmor@1.32.0 --config .github/zizmor.yml --min-severity high .github`; `python3 scripts/latency-ab/test_verdict.py`. The browser host and the dependencies are unchanged since the first review's host gates and `cargo deny` run.

#### EP-005 second review

Reviewed 2026-11-27 (tier deep) by a fresh agent that had seen none of the earlier work, against the working tree on `f66fe31e`, with one independent read-only correctness review of the seam, the host's Vulkan code and the window's import. Under Arthur's separation rule the reviewer changed no product code: each defect below is recorded with a probe that runs red, and goes back to implementation. Probes ran on scratch copies of the tree, never in it. Local evidence: `tasks/evidence/agents-browser/ep005-review2/` (untracked).

**Verdict: EP-005 stays IN_REVIEW.** US-031, US-033, US-058 and US-063 go back to implementation for the two blocking defects below. US-032, US-034, US-035, US-059, US-060, US-061, US-062, US-064 and US-065 are certified DONE.

Blocking:

- **B1. The window hands a slot back to the host without releasing its Vulkan ownership, and samples it again without acquiring it** (US-031, US-033). `Tiles::before_frame` (`vendor/gpui_wgpu/src/wgpu_atlas.rs:677`) records the release barrier of an acquired import only when a new current frame replaces it. When a page stops being current with no successor (`ExternalImage::hide`, `vendor/gpui_wgpu/src/external_texture.rs:247`, called by `Presenter::set_window_visible(false)` when the window is minimized or moved to another workspace), when its image is dropped (`ExternalImage`'s `Drop`, `:282`, then `self.images.retain` at `wgpu_atlas.rs:665`, every time a tab is hidden and its `GpuFrames` dropped), or when the atlas is cleared (`Tiles::clear`, `:507`), the deferred `Release` still hands the slot to the host once the GPU is done, but the import stays `acquired` in the window's queue family, or is destroyed in that state. The host then acquires the slot from `VK_QUEUE_FAMILY_EXTERNAL` and writes it; when the same slot is shown again, `previous == key` and `acquired` is still true, so the window samples it with no acquire barrier, and when another slot is shown first, the window records the stale release while the host may own the slot. The Vulkan specification leaves the image's contents undefined in both cases; NVIDIA shows nothing visible, AMD and Intel (DCC and CCS modifiers, never tested, see "Not verified") are where it matters. Probe (`probes/probe_ownership.rs` with `probe_ownership.instrumentation.diff`, which logs every transfer the seam records): show slot A, draw, hide, draw, show A again, draw, then hide and show B. Recorded: `[(A, acquire)]` after the hide (no release), still `[(A, acquire)]` after A is shown again (no acquire), then `[(A, acquire), (A, release), (B, acquire)]`; the test fails with "hide released nothing". Smallest fix: in `before_frame`, for each image with an acquired `sampled` import and no current source, and for imports dropped by `retain`, `forget` or `clear` (unless the device is lost), push the import into `release`, clear `acquired` and `sampled`, before `on_submitted_work_done(owed)` is registered, which the existing order at `:724-731` already guarantees; add the probe's sequence as a seam test.
- **B2. A presenter dropped right after a detach returns held slots before the compositor releases them** (US-058 criterion 4, US-063 criterion 3). The rework keeps a retired tab's held buffers in `Shared::retiring` until `wl_buffer.release`, but `run` (`src-app/src/browser/subsurface/presenter.rs:918`) destroys every retiring buffer and drops its `SlotHold` as soon as the presenter stops. The presenter stops when the last `Arc<Presenter>` goes, and `BrowserView` drops its own right after `presenter.detach(tab)` (`drop_gpu`, `src-app/src/browser/view.rs:941-947`, on a hidden tab, a closed tab or a GPU failure; `compose`, `:1132-1133`, when the window's background turns blurred or premultiplied alpha is missing), so with one browser tab in the window, the usual case, the rework's rule is bypassed. Probe (`probes/probe_presenter_shutdown.diff`, a test against the in-process compositor that detaches the tab and drops the presenter): the sink receives `(1, 0)` back while the compositor has sent no release, and the test fails with "a slot went back to the host while the compositor held its buffer"; the existing `a_detached_tab_keeps_each_buffer_the_compositor_holds_until_the_compositor_releases_it` passes only because the harness keeps the presenter alive. The window of exposure is one compositor frame already in flight after the subsurface is unmapped; on a refusal the tab keeps presenting, so the host can write the slot during it. Smallest fix: on a clean stop, keep dispatching the presenter's queue until `retiring` is empty or a short deadline passes (the compositor answers within a frame), and only then destroy what is left; add the probe as a test.

Non-blocking:

- **N1. A failed import of a new slot keeps the previous, already released slot as the image's texture** (US-033). `before_frame` sets `entry.sampled` (`wgpu_atlas.rs:678`) before the import; when the import fails (`:627`), `image.sampled` still names the previous slot, whose `Release` fires after this frame, and `texture_info` keeps returning its view, so a sprite replayed from a cached view would sample a slot the host may reuse. It needs a sibling slot of an already imported pool to fail, and `gpu_frame_painted` then leaves the GPU path. Fix: on failure, release the previous import's ownership and clear `image.sampled`.

Verified, each from its entry point on the final tree:

- The router's frame waker offers every page frame to the presenter first (`router.rs`, `subsurface::offer`); the presenter thread commits it; `BrowserView::place` in the page canvas's prepaint publishes placement and stacking; `observe_window_visibility` feeds `set_window_visible`; `paneflow browser status --json` reports `presentation`, `fallback_reason`, `composition`, `composition_reason`, `gpu_presentation` and `last_fallback_reason`; `browser.gpu_presentation` is read from the schema default (on); `scripts/latency-ab.sh` accepts `--path`, `--container` and `--x11`.
- The rework's four fixes hold by reading and by their tests (awaits-release refusal, retiring buffers, attachment epoch, ask on attach).
- The eight fourth-round campaigns re-judged by `verdict.py` on copies of their run files: same decision each (no regression), every `rule.json` written before the first run.
- Root-render invariant on the final code, which changed after the fourth round: two campaigns in a fresh headless GNOME Shell 51.1 (own D-Bus session, transient systemd user unit with memory accounting), three runs of the path against three controls of 1050 keystrokes each, the rule registered before the first run. `20261127T073211Z` (Wayland, pane, GPU): every GPU run composed in the subsurface, 0 page frames to the window, root renders 23.31 to 23.44 per second against 23.54 to 23.84 for the controls, no regression. `20261127T074110Z` (Wayland, dock, CPU): every CPU run in the subsurface, 0 page frames to the window, 23.27 to 23.45 against 23.48 to 23.66, no regression. Every run played the video (1800 frames). These two check the invariant only; US-035's decision rests on the fourth round's nine-against-nine campaigns.
- The US-064 captures (`ep005-us064/`) show the page in its area with the site information panel above it; the zero top border that `edges.txt` reports for the menu captures is the panel covering the column it measures, not an offset.
- Windows and macOS by inspection only: every Linux-only item is behind `cfg(target_os = "linux")` with a stub elsewhere, and `#[cfg(windows)]` code is unchanged by this epic.

Gates on the final tree, all passing (outputs in `ep005-review2/gates/`): `cargo fmt --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo nextest run --workspace --locked --profile ci` (6342 passed, 121 skipped); the seam's tests on lavapipe and on the NVIDIA device (9 passed each); the browser host's `cargo fmt --check`, `cargo clippy --all-targets --locked` and `cargo nextest run --locked --profile ci` against its own manifest with `PANEFLOW_EXPECT_GPU_FRAMES=1` (94 passed, the GPU branch taken); the ignored real-host import test (`a_page_painted_by_the_browser_host_is_imported_and_drawn_by_the_window`, passed with an absolute `PANEFLOW_BROWSER_HOST`; the relative path the implementation notes gave resolves against `src-app` and fails, so the notes now use `$PWD`); `cargo deny check advisories licenses sources` for the workspace and the host; `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `uvx zizmor@1.32.0 --config .github/zizmor.yml --min-severity high .github`; `python3 scripts/latency-ab/test_verdict.py`.

Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: B1 is blocking although nothing visible was observed on the development machine, because the seam's own contract is the Vulkan ownership hand-off between two processes, the probe shows it unbalanced on paths every user takes (minimizing the window, hiding a tab), and the GPUs where undefined contents become visible are the ones this epic could not test. B2 is blocking because it contradicts US-058 criterion 4 word for word through the path the product takes when a window has one browser tab, and the rework had already judged that exposure worth fixing for a retired tab.

#### EP-005 second rework

Started 2026-11-27 after the second review, for its two blocking defects and its non-blocking one. Every story whose code changed is back to `IN_REVIEW` (US-031, US-033 and US-058 to US-065); US-032, US-034 and US-035 keep the second review's `DONE`, since nothing they rest on changed.

- **B1, the window lets go of a page texture whenever it stops sampling it** (US-031, US-033, `vendor/gpui_wgpu/src/wgpu_atlas.rs`, `Tiles::before_frame`). The atlas now keeps the hand-off state of every import, whatever its source, and records the release barrier of an acquired import in each case where it stops sampling it: its page hidden (no current frame), its page unregistered, its texture removed or replaced, its image forgotten (`Tiles::forget` queues the hand-off for the next frame), and a failed import of the next slot. All barriers are submitted before the callback that returns slots to the host is registered, so a slot reaches the host only after the window let go of it. A device replaced after a loss keeps dropping its imports without a barrier, since they belong to the lost device. Only dmabuf imports record a Vulkan barrier; each hand-off is traced (`RUST_LOG=gpui_wgpu::wgpu_atlas=trace`) and, under `test-support`, logged for the seam's test `the_window_lets_go_of_a_page_texture_whenever_it_stops_sampling_it`, which shows the texture taken, let go when hidden, taken again when shown, handed over to the next slot, and let go when unregistered.
- **N1, a failed import no longer leaves the previous slot as the image's texture** (US-033): the previous import is let go and the image samples nothing, so a cached sprite cannot read a slot the host reuses; the failure is reported as before and the tab leaves the GPU path.
- **B2, a presenter lives as long as its window** (US-058, US-063, `src-app/src/browser/subsurface/mod.rs` and `presenter.rs`). The registry of presenters held weak references, so the view's `Arc` was the only owner and a detach stopped the presenter, which then dropped the buffers the compositor still held. The registry now owns each window's presenter and drops it when GPUI reports the window closed (`App::on_window_closed`); a view that detaches a tab only retires that tab, and the retired buffers wait for their `release` through normal dispatch. A presenter that stops (its window closed) first retires its tabs and keeps dispatching until every retired buffer is released or 100 ms have passed, then destroys what is left. This also stops a new presenter, with its own probing, from being started for every attach. Test: `a_closing_presenter_returns_held_slots_once_the_compositor_releases_them`.

Decisions, each taken under Arthur's standing instruction to apply the most rigorous approach rather than ask:

- **A presenter per window, not per view.** The alternative, letting a dropped presenter's thread run detached until the compositor answers, would outlive GPUI's `wl_display` at application exit and read freed memory. Tying the presenter to the window keeps one owner whose end is a known event.
- **A bounded drain on window close (100 ms).** Joining the presenter thread happens on the main thread when a window closes, so the wait is bounded: a compositor releases a destroyed surface's buffer at its next repaint, well under that bound, and a compositor that never answers costs one closing window 100 ms, after which the slots return to the host.

Live evidence (local, `tasks/evidence/agents-browser/ep005-fix2/`), GNOME Shell 51.1 headless, debug build on throwaway homes: five cycles of the background to blurred and back on each path (`out/cpu-r2/`, `out/gpu-r2/`), the page shown at every step and back in the subsurface after every return; a workspace switch away and back on the GPU path (`out/gpu-workspace/`), whose trace shows the window take slot 256, let it go when the window is hidden, and take slot 257 after the return, the page back in the subsurface.

Gates after the last change, all passing (outputs in `ep005-fix2/gates-r3/`): `cargo fmt --check` and `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo clippy --locked -p gpui_wgpu -- -D warnings` (the vendored crate is not a workspace member; its own unit-test target does not build outside Zed's tree, missing upstream fonts and `naga`, before and after this epic); `cargo nextest run --workspace --locked --profile ci` (6344 passed); the seam's tests on lavapipe and on the NVIDIA device (10 passed each); `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `python3 scripts/latency-ab/test_verdict.py`. The CPU path has its own proof of B2: `a_detached_or_closing_cpu_page_keeps_its_shared_slots_until_the_compositor_releases_them`. The four criteria the second review unchecked (US-031 on unregistering, US-033 on a hidden tab, US-058 and US-063 on held slots) are checked again on these tests.

#### EP-005 third review

Reviewed 2026-11-27 (tier deep) by a fresh agent that had seen none of the earlier work, against the working tree on `f66fe31e` after the second rework, with one independent read-only correctness review of the host's GPU transport and the client's frame store. Under Arthur's separation rule the reviewer changed no product code: each defect below is recorded with a reproduction and goes back to implementation. Probes ran on a scratch copy of the tree, never in it. Local evidence: `tasks/evidence/agents-browser/ep005-review3/` (untracked).

**Verdict: EP-005 stays IN_REVIEW.** US-031, US-058 and US-064 go back to implementation for the two blocking defects below. US-033, US-059, US-060, US-061, US-062, US-063 and US-065 are certified DONE; US-032, US-034 and US-035 keep their `DONE`.

Blocking:

- **R1. A browser pane moved to another window keeps the first window's presenter, so on a native Wayland window its page disappears** (US-058 criterion 1, US-064 criterion 3; a regression of EP-004's detached browser panes). `BrowserView::compose` (`src-app/src/browser/view.rs:1140-1141`) reuses `self.presenter` whatever window the view is now drawn in, and the visibility subscription (`:1153`) stays on the first window. A pane keeps its `BrowserView` entity when it is detached into its own window or returned to the workspace (`src-app/src/app/detached_panes/`), and a detached pane of the active tab still counts as displayed (`displayed_browser_views`, `collect_leaves`), so nothing detaches the tab: the frames keep going to a subsurface of the first window's `wl_surface`, placed at the coordinates of the page in the second window, while the second window leaves the page area to the compositor. Reproduced live (GNOME Shell 51.1 headless, own D-Bus session, debug build on throwaway homes, the `edges.html` page in a pane, the pane's "Detach pane into a window" button clicked through Mutter's RemoteDesktop): on the GPU path and on the CPU path the detached window's page area is empty, the main window's placeholder showing through it, and stays empty after a click and a key in the page, while `paneflow browser status --json` reports `composition: subsurface` with no reason (`live/out/gpu-drive/`, `live/out/cpu-drive/`, 0 page pixels against 31548 before the detach). Returning the pane to the workspace brought the page back at the detached window's size until the page was clicked. Control, same build, window as an X11 client (the window path, no presenter): the detached window shows the page (`live/out/x11-drive/`). Smallest fix: key the view's presenter by the window it is drawn in; when `place` runs in another window, detach the tab from the old presenter (and drop the old visibility subscription) before attaching it to the new window's presenter; add a test that moves a displayed view between two windows and checks the tab is attached to exactly the second presenter.
- **R2. A cleared atlas drops a page texture it still holds and takes it again without letting go** (US-031, the seam's ownership contract that B1 of the second review made blocking). `WgpuAtlas::clear` (`vendor/gpui_wgpu/src/wgpu_atlas.rs:127-134`) calls `Tiles::clear` (`:545-551`), which empties every image's imports with `acquired` still true and records no release; the next `before_frame` imports the current slot again and records an acquire. The renderer calls `clear` with the device still valid, after more than five consecutive frames with GPU errors (`vendor/gpui_wgpu/src/wgpu_renderer.rs:1520`), so this is not the device-loss case the second rework exempted on purpose. The second review named this path in B1 and its smallest fix ("for imports dropped by `retain`, `forget` or `clear`, unless the device is lost"); the rework covered every other path. Probe (`probes/probe_atlas_clear.diff`, a seam test on the scratch copy, NVIDIA device): show slot 1, draw, `atlas.clear()`, draw; the hand-off log after the clear is `[(1, take)]` instead of `[(1, let go), (1, take)]`, and the test fails (`probes/probe_atlas_clear.out.txt`). Smallest fix: in `Tiles::clear`, call `let_go` for every import before clearing (only `replace_device` keeps dropping without a barrier), and add the probe as a seam test.

Non-blocking (confirmed by reading; none breaks a criterion):

- **N1. On an X11 window the status gives the wrong reason** (US-058 criterion 6, US-061 criterion 3). `subsurface::refusal` (`src-app/src/browser/subsurface/mod.rs:153`) answers `NO_PREMULTIPLIED` for a page in a pane or on the CPU path before `for_window` can say `X11_WINDOW`, so `browser status --json` on X11 reads "the window's surface offers no premultiplied alpha mode" (`live/out/x11-drive/status-*.json`). Fix: check the window's handle kind first and report `X11_WINDOW`.
- **N2. A host whose GPU cannot read Chromium's frames retries every Vulkan device on every frame** (US-032). `Presentation::accelerated` (`crates/paneflow-browser-host/src/present.rs:145-165`) calls `capture` on every paint without checking `gpu_broken` or `failed`, and `Vulkan::device_for` (`crates/paneflow-browser-host/src/gpu.rs:236`) creates, tries and closes each candidate device each time, sending `PresentationFailed` per frame. Reachable only when the host announced GPU support but no device can import the frame (a multi-plane modifier, for instance). Fix: return early once the tab failed at this size, and remember the device-selection failure.
- **N3. The readback has no transfer-to-host barrier** (US-032). `gpu.rs:992` copies the image into the readback buffer and reads the mapping after the fence wait; the Vulkan synchronization rules ask for a buffer memory barrier from `TRANSFER_WRITE` to `HOST_READ` (stage `TRANSFER` to `HOST`) before the host reads. Fix: record that barrier after the copy.
- **N4. A fallback drops an open popup** (US-032). `fail_gpu` and a switch away from the GPU path read back only the view layer (`present.rs:121`), so an open dropdown disappears, or shows stale pixels, until Chromium repaints it. Fix: also read back the popup layer when `gpu_popup` is set.
- **N5. A Vulkan image leaks when the frame's fd cannot be duplicated** (US-032). `gpu.rs:466` returns on a failed `try_clone_to_owned` after `create_image` succeeded, without destroying the image (once per frame while the process is out of descriptors). Fix: destroy it on that path.

Verified, each from its entry point on the final tree:

- Attached pages on a native Wayland window: GPU and CPU path in a pane, `composition: subsurface`, the page exactly in its area (`live/out/*/screen-0-attached.png`, 31548 page samples and 672 border samples, the same as the X11 control's geometry).
- Root-render invariant on the final code (the second rework changed the presenter's lifetime and the atlas hand-off after the last campaign): `20261127T083903Z` (Wayland, pane, GPU, three runs of the path against three controls of 1050 keystrokes, rule registered before the first run, fresh headless GNOME Shell in a transient systemd user unit, peak 3.4 GiB): every GPU run composed in the subsurface, 0 page frames to the window, root renders 23.03 to 23.30 per second against 23.52 to 23.76, non-inferior (median ratio 0.994, bound 1.016), no regression. It checks the invariant only; US-035's decision rests on the fourth round.
- The real-host import test (`a_page_painted_by_the_browser_host_is_imported_and_drawn_by_the_window`) passes; the host's tests take the GPU branch with `PANEFLOW_EXPECT_GPU_FRAMES=1`.
- Not verified: application quit (`Quit`) while a presenter runs. `App::shutdown` drops the windows without running `on_window_closed`, so the registry's presenters (`subsurface/mod.rs`, `PRESENTERS`) are never stopped before GPUI's connection goes; the process exits right after, and no crash was observed, but three attempts to send the quit shortcut through RemoteDesktop did not reach the window, so the path was not exercised.
- Windows and macOS by inspection only: the Linux-only code is behind `cfg(target_os = "linux")` with a stub elsewhere.

Gates on the final tree, all passing (outputs in `ep005-review3/gates/`): `cargo fmt --check` and `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo nextest run --workspace --locked --profile ci` (6344 passed, 121 skipped; a first run had `paneflow-host`'s `manifest_changes_are_pushed_to_agent_followers_as_session_frames` fail once and pass on retry, a session-stop deadline in a crate this epic does not touch, outside the epic); the seam's tests on lavapipe and on the NVIDIA device (10 passed each); the browser host's `cargo fmt --check`, `cargo clippy --all-targets --locked` and `cargo nextest run --locked --profile ci` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (94 passed); `cargo deny check advisories licenses sources` for the workspace and the host; `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `python3 scripts/latency-ab/test_verdict.py`.

Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: R1 is blocking because a page that disappears in a detached window, with a status that says it is composed, is a regression of shipped behavior on the epic's primary platform, reached with one click. R2 is blocking for the reason the second review gave for B1, on a path that review had already named.

#### EP-005 third rework

Done 2026-11-27 for the third review's findings, and for one defect the rework found itself. Every fix has a test that fails without it.

- **R1, fixed.** A browser view now holds a `subsurface::WindowBinding` (`src-app/src/browser/subsurface/mod.rs`) instead of a bare presenter. Before composing, `BrowserView::compose` (`src-app/src/browser/view.rs`) calls `follow` with the id of the window it is drawn in: when the window changed, the tab is detached from the previous window's presenter, the visibility subscription is dropped, and the next lines attach the tab to the new window's presenter and subscribe to that window. Test: `a_page_moved_to_another_window_leaves_the_first_window_and_shows_in_the_new_one` (two compositors; the first sees its subsurface destroyed and its buffers released, the second shows the page; with the detach removed it fails on the first compositor). Live, GNOME Shell 51.1 headless, the review's own drive (`ep005-fix4/out/{gpu,cpu}-drive/`): the detached window shows the page (22580 page samples on GPU, 22140 on CPU, against 0 before the fix), reattached it fills the pane again at once (31548, against 22214 until a click before the fix), and the status stays `subsurface` with no reason throughout.
- **R2, fixed.** `Tiles::clear` (`vendor/gpui_wgpu/src/wgpu_atlas.rs`) lets go of every acquired import, so the next frame's submission releases the texture before taking it again; `replace_device`, after a device loss, keeps discarding without a release as before, since the old device's queue is gone. Test: `clearing_the_atlas_lets_go_of_a_page_texture_before_taking_it_again` (`vendor/gpui_wgpu/tests/external_texture.rs`), which expects `[(1, let go), (1, take)]` after a clear, the review's probe having shown `[(1, take)]`.
- **A crash at quit, found and fixed.** Driving the review's unverified case, closing the application while a page is composed, the debug build died with SIGSEGV (exit 139, core dump of 09:57:52): the presenter thread destroyed a `zwp_linux_dmabuf_feedback_v1` after GPUI had closed the Wayland connection it shares, because `App::shutdown` never runs `on_window_closed`. The registry now stops every presenter from `on_app_quit`, which GPUI runs before it drops the windows, and `Presenter::shutdown` joins the thread explicitly where the window-closed path and a replaced registration used to rely on the last `Arc`. Live: four quits on GPU and one on CPU with a composed page, each exit 0 with no core dump (`ep005-fix4/out/{gpu-quit3,gpu-quit4,gpu-quit5,gpu-quit6,cpu-quit3}`); the earlier `gpu-quit2` and `cpu-quit2` runs are discarded, the first because the click never closed the window and the drive killed it, the second because the page had not painted yet. This path has no unit test: it needs GPUI's own quit sequence on a Wayland connection, which the subsurface harness does not have; the live drive is its proof.
- **N1, fixed.** `subsurface::stacking` takes whether the window is an X11 client and answers `X11_WINDOW` first, so the status on X11 names the X11 window for a pane and for the CPU path. Test: `x11_blur_or_no_premultiplied_alpha_keep_cpu_and_rounded_pages_in_the_window` now covers it.
- **N2, fixed.** `Vulkan::device_for` (`crates/paneflow-browser-host/src/gpu.rs`) remembers, per fourcc and modifier, that no device of the host can read Chromium's frames, and answers from that record instead of creating and closing every device on each paint. No test: the record lives in the real Vulkan backend, which the fake device of the host's unit tests replaces; read by inspection.
- **N3, fixed.** The readback records a buffer memory barrier from `TRANSFER_WRITE` to `HOST_READ` (stage `TRANSFER` to `HOST`) after the copy. Covered by the host's GPU tests with `PANEFLOW_EXPECT_GPU_FRAMES=1`, which read frames back on the NVIDIA device.
- **N4, fixed.** Leaving the GPU path, by a failure or by the setting, reads the popup layer back as well as the view when the popup was on the GPU (`Presentation::read_back_popup`, `crates/paneflow-browser-host/src/present.rs`); a popup that cannot be read back is dropped until Chromium repaints it rather than shown stale. Test: `leaving_the_gpu_path_keeps_an_open_popup_by_reading_it_back_too`, on both ways out.
- **N5, fixed.** A failed fd duplication destroys the image it had just created.
- The flaky `paneflow-host` test the review saw once is outside this epic and untouched.

Gates after the last change: all passing (outputs in `ep005-fix4/gates/`): `cargo fmt --check` and `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo clippy --locked -p gpui_wgpu -- -D warnings`; `cargo nextest run --workspace --locked --profile ci`, 6345 passed on the second full run (`nextest-2.txt`); the first run had `paneflow-serve`'s `the_host_applies_the_set_the_worker_pushes_and_refuses_while_it_lags` fail once and pass on retry, a crate and test this epic does not touch, which then passed 20 times out of 20 alone; the seam's tests on lavapipe and on the NVIDIA device (11 passed each); the browser host's `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo nextest run --locked --profile ci` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed); `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `python3 scripts/latency-ab/test_verdict.py`. The first criterion of US-058 and the third of US-064, which the third review unchecked, are checked again on R1's test and live drive.

#### EP-005 fourth review

Reviewed 2026-11-27 (tier deep) by a fresh agent that had seen none of the earlier work, against the working tree on `f66fe31e` after the third rework, the thirteen stories judged as one unit, DONE ones included. Under Arthur's separation rule the reviewer changed no product code. An independent read-only correctness review of the presenter, the view's lifecycle and the atlas hand-off was started and returned no report before its turn limit, so the findings below rest on this review's own reading and live checks. Local evidence: `tasks/evidence/agents-browser/ep005-review4/` (untracked) and `target/latency-ab/20261127T093424Z`, `20261127T094321Z`.

**Verdict: EP-005 is DONE.** No blocking finding. Every criterion of US-031 to US-035 and US-058 to US-065 is `PASS` (a test through the real path, or a gate) or `MANUAL_PROVEN` (a live observation below); none is pending.

Traced from the execution roots on the final tree: the router's frame waker offers each page frame to the window's presenter first (`router.rs`, `subsurface::offer`) and falls back to `BrowserView::frame_ready`; the page canvas's prepaint calls `BrowserView::place`, which publishes placement and stacking through `compose` (`WindowBinding::follow`, then `subsurface::for_window`); the registry stops presenters from `on_window_closed` and `on_app_quit`; the seam's occlusion report reaches `subsurface::on_report` through `set_report_hook`; `linux_backdrop` reads `composes_below` for the transparent surface; `browser.gpu_presentation` is read with its schema default (on) and pushed by `browser_control`; `paneflow browser status --json` reports `presentation`, `fallback_reason`, `composition`, `composition_reason`, `gpu_presentation` and `last_fallback_reason`; `scripts/latency-ab.sh` takes `--path`, `--container` and `--x11`. No symbol of the epic is reachable from tests only, and the replaced paths (the window drawing a page that sits in the subsurface) are gated by the seam's `delegated` and `underlay` flags, reset by `retire_tab` on every detach.

Live checks on the final code (GNOME Shell 51.1 headless, own D-Bus session, each in a transient systemd user unit, debug build of the product on throwaway homes stopped through `serve stop` and `host stop`, the `edges.html` page in a pane):

- **Detach and return (R1 of the third review).** GPU and CPU path: the detached window shows the page (22580 page samples on both paths, against 0 before the third rework), the page fills the pane again at once after the return (31548), stays after a click and a key, and the status reads `composition: subsurface` with no reason at every step (`live/out/gpu-drive/`, `live/out/cpu-drive/`).
- **Window hidden and shown, background blurred and opaque again, then quit.** GPU and CPU path: the page is composed in the subsurface at the start, the status reads "the window is not shown" on another workspace, the page is back in the subsurface after the return, drawn by the window with the blur reason while the background is blurred, back in the subsurface once opaque; closing the window ends the process with exit 0 and no core dump (`live/out/life-gpu/`, `live/out/life-cpu/`).
- **A forced fallback shows its indicator (Definition of Done).** With `gpu_presentation` on and the host given no X display, the tab runs on the CPU path by fallback, `browser status --json` reports the reason in `fallback_reason` and `last_fallback_reason`, the page is still composed in the subsurface, and hovering the `info-circle` mark shows "Showing this page through the compatibility path: GPU presentation needs an X display (XWayland), and DISPLAY is not set." drawn by the window above the page (`live/out/fallback-hover2/crop-indicator.png`); the process also quits with exit 0 (`live/out/fallback-gpu/`).
- **Scale 2.** A pane on a 3200x2000 monitor at scale 2: the page's bounding box equals its corners', top, right and bottom borders 8 device px, corners 48, the left column under the sidebar divider and the bottom right corner inside the window's rounded outline, exactly as US-064 recorded, composed in the subsurface (`scale/out/pane-2/`). The click meant to open the site information panel did not reach the window at that scale, so the menu-over-page capture of US-064 was not repeated; the tooltip capture above shows the window drawing over a composed page on the final code.
- **Root-render invariant and non-inferiority on the final code**, three runs of the path against three controls of 1050 keystrokes, rule registered before the first run, both campaigns in one fresh headless session (peak 0.97 GiB, available memory never under 14.5 GiB): `20261127T093424Z` (Wayland, pane, GPU): every GPU run in the subsurface, 0 page frames to the window, root renders 23.21 to 23.42 per second against 23.78 to 23.96, median ratio 0.986 (bound 1.015), no regression. `20261127T094321Z` (X11, pane, GPU, the fourth round's closest call): median ratio 1.044 (bound 1.082), 95th 1.062 (1.068), 99th 1.033 (1.039), no regression, every run played the video (1800 frames). These confirm the fourth round on the reworked code; US-035's decision still rests on its nine-against-nine campaigns.
- The ignored real-host import test (`a_page_painted_by_the_browser_host_is_imported_and_drawn_by_the_window`) passes; the host's tests take the GPU branch with `PANEFLOW_EXPECT_GPU_FRAMES=1`.

Read and found sound: the presenter's lock order (presenter state, then the page's `GpuFrames`, then the seam's registry; the atlas's tiles, then the registry), so the render thread and the presenter thread cannot deadlock; every main-thread call into the presenter takes its lock without waiting on the compositor or the host, and `shutdown` joins a thread whose drain is bounded at 100 ms; the host's slot generations share one counter between the GPU pool and the shared-memory surface, so a release for one can never free a slot of the other; the atlas records a release barrier on every path that stops sampling an import (hidden page, replaced or failed slot, removed texture, forgotten image, cleared atlas) before it registers the callback that returns slots to the host.

Non-blocking (none breaks a criterion; recorded for the implementer, not fixed under the separation rule):

- **F1. A misplaced upstream doc comment** (maintainability). The seam's three new methods were inserted between `get_texture_info`'s upstream doc comment and its function, so `vendor/gpui_wgpu/src/wgpu_atlas.rs:90-93` now documents `is_external_texture`. Fix: move the three `cfg(target_os = "linux")` methods above the comment, which keeps the vendored text upstream's.
- **F2. Live evidence can run a test build of the app.** `cargo nextest run -p paneflow-app` (the command the implementation notes give for the ignored real-host test) rebuilds `target/debug/paneflow` with GPUI's and `gpui_wgpu`'s `test-support` features, so a live drive started after it runs a binary that is not the product's (it records every texture hand-off in a static list it never drains). This review rebuilt the product with `cargo build -p paneflow-app -p paneflow-host --locked` before its live checks and kept the one drive made with the test build apart (`live/out/gpu-drive-testsupport-build/`, same result). `scripts/latency-ab.sh` builds the product itself unless `--no-build` is passed. Fix: name the rebuild in the implementation notes, or have the live drive scripts build before they run.
- Running `scripts/latency-ab/test_verdict.py` leaves `scripts/latency-ab/__pycache__/` untracked; it is not ignored by git.

Not verified: Windows and macOS (inspection only, the Linux-only code is behind `cfg(target_os = "linux")` with a stub elsewhere, and no `#[cfg(windows)]` code changed), AMD and Intel GPUs, an Xorg server, `aarch64-unknown-linux-gnu`, a window and a host on two GPUs (as the implementation notes record).

Gates on the final tree, all passing (outputs in `ep005-review4/gates/`): `cargo fmt --check`, `cargo fmt --all --check` and the host's `cargo fmt --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo clippy --locked -p gpui_wgpu -- -D warnings`; `cargo nextest run --workspace --locked --profile ci` (6345 passed, 121 skipped, no retry); the seam's tests on lavapipe and on the NVIDIA device (11 passed each); `scripts/check-helper-sizes.sh`; `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `python3 scripts/latency-ab/test_verdict.py` (9 passed); `cargo deny check advisories licenses sources` for the workspace and for the host; the host's `cargo clippy --all-targets --locked -- -D warnings` and `cargo nextest run --locked --profile ci` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed, the GPU branch taken); the ignored real-host import test; `uvx zizmor@1.32.0 --config .github/zizmor.yml --min-severity high .github` (no findings).

#### EP-005 fourth rework

Done 2026-11-27, after the fourth review had certified the epic.

**Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: the fourth review's certification is not kept, EP-005 goes back to IN_REVIEW, and a fifth review by a fresh agent decides.** Reason: during the third rework an independent read-only review of the presenter and the atlas hand-off, started before the fourth review, reported a defect the fourth reviewer never saw (its own read-only helper returned nothing). Reading the code confirmed it, and it is the class of defect the second review made blocking (B1): an epic is not certified while a confirmed ownership defect is known and unrecorded.

- **The defect.** Each window has its own atlas, and each atlas's `acquired` flag on an import was its own, but the moment a superseded slot went back to the host was decided once for all windows (`Entry::sampled` and the owed releases in the shared registry, paid by whichever window drew first). With a page moved from window W1 to window W2 (the third rework made that path reachable), W1 keeps its import acquired while W2 pays the release; the host then writes the slot W1 never released, and if the page comes back to W1 on the same slot, `take_hold` sees `acquired` and records no acquire barrier, so W1 samples a foreign write with no ownership transfer. On a native Wayland window the subsurface composes the page and the window samples nothing, so the defect needs a window that draws the page itself: an X11 window, or a page kept in the window by a blurred background or a refusal.
- **The fix** (`vendor/gpui_wgpu/src/wgpu_atlas.rs`, `vendor/gpui_wgpu/src/external_texture.rs`). The renderer's `draw` now calls `WgpuAtlas::before_scene(scene)`, which collects the external textures the scene's sprites use; a window lets go of every page texture its scene does not draw and does not import one for it. A scene, not the paint calls, is the right signal because a cached view replays its paint without asking the atlas for the tile again. The registry counts, per image and slot, the windows holding it (each hand-over adjusts the count), keeps a superseded frame's release owed while any window holds its slot or the window sampled that frame, and pays it once neither holds, after the submission that carries the last window's release barrier. A closing window's atlas and a device loss drop their holds. `before_frame` keeps its upstream meaning for the direct callers (tests), where nothing tells which images a scene draws.
- **Tests.** `a_slot_goes_back_to_the_host_only_once_every_window_that_held_it_let_it_go` (two atlases on one device: slot 1 stays with the host until the first window, which still held it, draws a frame without the page; a closed window's hold on slot 2 is dropped); with the count ignored it fails on "slot 1 went back to the host while the first window still held it". `the_window_lets_go_of_a_page_texture_whenever_it_stops_sampling_it` now draws the page in each frame it expects held, and checks that a frame without the page lets go of it and the next frame with it takes it again; the clear test likewise draws the page.
- **F1 of the fourth review, fixed.** The upstream doc comment of `get_texture_info` is back on its function.
- **Live.** The detach and return drive on both paths, on a native Wayland window and on an X11 window (where the window samples the imports itself), on the final build (`ep005-fix5/out/{gpu,cpu}-drive{,-x11}/`): the detached window shows the page, the pane fills again at once on return, after input too; the X11 runs report `presentation: gpu` (or `cpu`) and `composition: window` with "the window is an X11 client", the Wayland runs `subsurface` with no reason; no core dump.

Root-render invariant and non-inferiority on this code, by the rule of version 2.5, each campaign in a fresh headless GNOME Shell in a transient systemd user unit, three runs of the path against three controls of 1050 keystrokes:

- `20261127T101752Z` (Wayland, pane, GPU): no regression. Median ratio 0.998 (bound 1.027), 95th 0.991 (0.998), 99th 0.995 (1.006); every path run composed in the subsurface, no page frame reached the window, root renders under the ceiling of 25.06 per second (control at most 23.87).
- `20261127T102649Z` (X11, pane, GPU): regression by the bound of the median, 1.103 against a margin of 1.10 (ratio 1.064; 95th 1.063, bound 1.069; 99th 1.031, bound 1.035).
- **Decision, registered 2026-11-27 before the run it governs (taken under Arthur's standing instruction to apply the most rigorous approach rather than ask): a three-plus-three campaign is a screen, not the decision; when it flags a regression, the full campaign of US-035's method, nine runs of the path against nine controls on the same window, container and path, decides, and its verdict stands whichever way it falls.** Reason: with three runs per arm the hierarchical bootstrap resamples three run medians, so its bound is wide; this campaign's point ratio (1.064) sits with the ones measured on the code before this rework (1.051 on the full fourth-round campaign `20261127T002715Z`, 1.044 on the fourth review's three-plus-three `20261127T094321Z`), and on an X11 window this rework adds one pass over the scene's sprites and one registry lock per frame to the window's work. Only the registered method can tell a shift from that noise. If the full campaign regresses, the change is investigated and the epic stays open.
- `20261127T103633Z` (X11, pane, GPU, the full campaign the decision above calls for, nine runs of the path against nine controls, run alone in a fresh headless session with memory sampled every 15 s, available memory never under 14.5 GiB): **no regression**. Median ratio 1.041 (bound 1.069), 95th 1.062 (1.065), 99th 1.033 (1.036), in line with the fourth round's `20261127T002715Z` on the code before this rework (1.051, 1.061, 1.033). The three-plus-three flag was the screen's width, not a shift.

Gates after the last change: all passing, on the first run (outputs in `ep005-fix5/gates/`): `cargo fmt --check` and `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo clippy --locked -p gpui_wgpu -- -D warnings`; `cargo nextest run --workspace --locked --profile ci` (6345 passed, no retry); the seam's tests on lavapipe and on the NVIDIA device (12 passed each); the browser host's `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo nextest run --locked --profile ci` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed); `scripts/check-helper-sizes.sh`; `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `python3 -B scripts/latency-ab/test_verdict.py` (with `-B`, so it leaves no `__pycache__`). The product was built again with `cargo build -p paneflow-app -p paneflow-host --locked` after the test runs (F2 of the fourth review); the live drives above ran on the product build, before the gates.

#### EP-005 fifth review

Reviewed 2026-11-27 (tier deep) by a fresh agent that had seen none of the earlier work, against the working tree on `f66fe31e` after the fourth rework, the thirteen stories judged as one unit, DONE ones included, with the multi-window and lifecycle edges of the state the window, the presenter and the atlas share read first. Under Arthur's separation rule the reviewer changed no product code: the defect below is recorded with a reproduction and goes back to implementation. Probes ran on a scratch copy of the tree, never in it, and no independent reviewer was spawned. Local evidence: `tasks/evidence/agents-browser/ep005-review5/` (untracked).

**Verdict: EP-005 stays IN_REVIEW.** US-031 and US-033 go back to implementation for the blocking defect below; the second criterion of US-031 and the fourth of US-033 are unchecked. The eleven other stories (US-032, US-034, US-035, US-058 to US-065) are certified DONE.

Blocking:

- **V1. A device loss right after the atlas lets go of a page texture keeps that slot from the host for good** (US-031 criterion 2, US-033 criterion 4, the seam's contract that a slot goes back to the host once no window holds it). `Tiles::replace_device` (`vendor/gpui_wgpu/src/wgpu_atlas.rs:567`) empties `letting_go` before it calls `drop_holds` (`:576`), whose first loop is the one that applies those pending hand-overs to the registry's hold count. A let-go is pending whenever `forget` (`:601`, reached through `PlatformAtlas::remove` when the view drops a retired page image, as on a fall back from the GPU to the CPU path) or `clear` (`:591`, called by the renderer after more than five consecutive GPU errors, `wgpu_renderer.rs:1520`) ran in a frame that `before_scene` never reached, and that is exactly the frame in which GPUI's platform window finds the device lost and calls `recover` instead of drawing (`vendor/gpui_linux/src/linux/wayland/window.rs:2095`, `x11/window.rs:1811`). The count for that slot then never returns to zero, so `take_payable` keeps its superseded release owed forever: the host never gets the slot back for that pool generation (two such losses in one generation leave the host one slot, which the compositor holds while it shows it, and the page stops updating until a resize replaces the pool). Probe (`probes/probe_r5.rs`, seam tests on the scratch copy, NVIDIA device): show slot 1, draw it, `atlas.remove` (or `atlas.clear`), `handle_device_lost`, show slot 2, draw, settle; slot 1's release never comes (`left: None, right: Some(1)`), for the `forget` and the `clear` variants, while the control without the device loss gets it (`probes/probe-unfixed-nvidia.txt`). Smallest fix: drop the `self.letting_go.clear()` line so `drop_holds` applies the pending let-gos without submitting a barrier on the old queue (`probes/fix-device-loss.diff`): with it both probes pass and the twelve seam tests still pass (`probes/probe-with-fix-nvidia.txt`); add the two probes as seam tests.

Non-blocking (confirmed; none breaks a criterion; recorded for the implementer, not fixed under the separation rule):

- **V2. Below the window, the atlas takes every page slot it punches although the punch never samples it.** `WgpuAtlas::before_scene` (`vendor/gpui_wgpu/src/wgpu_atlas.rs:90`) counts every polychrome sprite of an external image as drawn, punched and skipped sprites included, so on each window redraw over a composed page the window imports the current slot, records a queue-family acquire and marks the frame sampled; the punch pipeline (`external_texture_punch.wgsl`) reads no texture. The slot then stays out of the host's hands until the window's next redraw. Seen live in every Wayland drive of this review ("the window takes its texture" while `composition: subsurface`), and the probe `probe_r5_a_punched_page_takes_no_texture_it_never_samples` fails with handovers `[(1, true)]` and slot 1 kept while the window is idle. The host keeps two of its three slots meanwhile, and a hidden window still lets go (live, `life-gpu`: the window lets go 6 s after it moved to another workspace), so no criterion fails. Fix: build the drawn set after the occlusion report and leave out the textures the frame punches or skips.
- **V3. A window that stops drawing a page keeps that page's stale imports.** In `Tiles::before_frame` (`vendor/gpui_wgpu/src/wgpu_atlas.rs:775-781`) an image the scene does not draw is let go and skipped with `continue` before the stale sweep (`:782`), so the main window of a page moved to a detached window keeps its imports of the pool of the move, and their dmabufs, after the detached window's resizes replaced that pool, until the page comes back or closes. Fix: run the stale sweep before the not-drawn branch.

Verified, each from its entry point on the final tree (live checks in a fresh headless GNOME Shell 51.1 per drive, own D-Bus session, each in a transient systemd user unit, the product built again with `cargo build -p paneflow-app -p paneflow-host --locked` after the test runs and checked free of the `test-support` hand-off log, throwaway `~/.paneflow-dev-r5-ep005-*` homes stopped through `serve stop` and `host stop`, the `edges.html` page in a pane, `gpui_wgpu::wgpu_atlas=trace` logging the hand-offs):

- **Detach and return**, the pane's "Detach pane into a window" button clicked through Mutter's RemoteDesktop: GPU and CPU path on a native Wayland window, the detached window shows the page (22580 page samples), the pane fills again at once on return (31548), after a click and a key too, and the status reads `composition: subsurface` with no reason at every step; GPU path on an X11 window, where both windows sample the imports themselves, the same (23956 detached, 32988 attached) with `composition: window` and "the window is an X11 client", the trace showing each window take and let go its own hold on a slot (`live/out/{gpu,cpu}-drive/`, `live/out/gpu-drive-x11/`). No core dump.
- **Window hidden and shown, then closed.** The page is composed, the status reads "the window is not shown" once the window is on another workspace, the window lets go of its slot then, the page is composed again after the return, and closing the window ends the process with exit 0 and no core dump (`live/out/life-gpu/`).
- Read and found sound: a view follows the window it is drawn in (`WindowBinding::follow`), detaching from the previous presenter before it attaches to the next, so `hold_pixels` stays consistent; presenters stop from `on_window_closed` and `on_app_quit`; the shared context's single queue orders every window's release barrier before a release another window pays; a closed window's atlas drops its holds; every window renders on the main thread, so the registry's hold counts never interleave.
- The non-inferiority campaigns of the fourth rework (`20261127T101752Z`, `20261127T102649Z`, `20261127T103633Z`) started after the last change to the seam's sources (11:08 to 11:09 local), so they measured this code; no campaign was run again.

Not verified: Windows and macOS (inspection only; the Linux-only code is behind `cfg(target_os = "linux")` with a stub elsewhere), AMD and Intel GPUs, an Xorg server, `aarch64-unknown-linux-gnu`, a window and a host on two GPUs, and a real device loss (the probe calls `handle_device_lost` with the live context, as the seam's own device-loss test does).

Gates on the final tree, all passing (outputs in `ep005-review5/gates/`): `cargo fmt --check` and `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo nextest run --workspace --locked --profile ci` (6345 passed, 121 skipped, no retry); the seam's tests on lavapipe and on the NVIDIA device (12 passed each); `cargo clippy --locked -p gpui_wgpu --lib --test external_texture --test occlusion -- -D warnings` (the crate's `--all-targets` does not build, because the upstream unit tests' fonts and `naga` dev-dependency are left out of the vendored copy, outside this epic); the browser host's `cargo fmt --check`, `cargo clippy --all-targets --locked -- -D warnings` and `cargo nextest run --locked --profile ci` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed, the GPU branch taken); `cargo deny check advisories licenses sources` for the workspace and the host; `scripts/check-helper-sizes.sh`; `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `python3 -B scripts/latency-ab/test_verdict.py`.

Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: V1 is blocking for the reason the second and third reviews gave for B1 and R2, an ownership defect of the seam on a path its recovery claims to cover, here with a lasting effect (a slot lost to the host) and a one-line fix already proven on a scratch copy. V2 and V3 are not: neither contradicts a criterion, V2 costs a slot only until the window's next redraw and V3 only memory bounded by one pool per moved page.

#### EP-005 fifth rework

Done 2026-11-27 for the fifth review's findings. Each fix has a test that fails without it (three mutations, one per fix, each turned its test red).

- **V1, fixed.** `Tiles::replace_device` (`vendor/gpui_wgpu/src/wgpu_atlas.rs`) no longer empties the pending let-gos before `drop_holds`, which counts them down in the registry with the acquired imports it drops; the slot of an image forgotten or cleared just before a device loss goes back to the host. Test: `a_device_loss_right_after_the_window_let_go_of_a_page_still_returns_its_slot` (the review's two probes, after a forget and after a clear, folded into one).
- **V2, fixed rather than kept.** **Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: the window takes a page texture only for a sprite it samples.** Reason: on a native Wayland window the window does not redraw for page frames by design (US-065), so a slot it took while punching the page stays held until its next redraw, one of the pool's three slots kept from the host while the page plays, and each window redraw over a composed page records a queue-family acquire for nothing. The renderer's `draw` now computes the occlusion report first (`FramePages::begin`, which only reads the atlas's index of images) and passes `before_scene` the sprites it will sample, that is neither punched nor left to the compositor; the frame in which something covers the page still takes the texture before it draws, because the decision and the hold are made in the same `draw`. A window that stops sampling a page keeps `Entry::sampled` until the GPU has finished the frame that sampled it, then clears it and pays the releases no window holds (`external_texture::stop_sampling`, run from `on_submitted_work_done`), so a release that comes after does not wait for the window's next redraw. Test: `a_page_the_window_punches_or_leaves_to_the_compositor_takes_no_texture` (a drawn page takes slot 1; punched, it lets slot 1 go; once the GPU is done slot 1 goes back to the host as soon as slot 2 is shown, with no window frame; a punched page then takes no texture and its slot 2 goes back at once).
- **V3, fixed.** The stale-import sweep runs before the test of whether the scene draws the image, so a window that stopped drawing a page drops its imports of removed or replaced slots. No dedicated test: the imports are private to the atlas and dropping an unheld import records no hand-over; read by inspection, and the seam's tests of removal still pass.
- **Live**, on the product build (`ep005-fix6/out/`): detach and return on both paths, on a native Wayland window and on an X11 window (the detached window shows the page, the pane fills again at once, no core dump); the site menu opened over a page composed in the subsurface on the GPU path, four times, closed between (`gpu-menu2`): the menu is drawn over the page in the same geometry as US-064's evidence, the page intact around it and after it closes, the status `subsurface` with no reason throughout.

Root-render invariant and non-inferiority on this code: by the rule of version 2.5, three runs of the path against three controls of 1050 keystrokes, both campaigns in one fresh headless GNOME Shell in a transient systemd user unit, run while nothing else ran:

- `20261127T114138Z` (Wayland, pane, GPU): no regression. Median ratio 0.893 (bound 0.918), 95th 0.919 (0.928), 99th 0.950 (0.963); no page frame reached the window, root renders under the ceiling of 25.18 per second (control at most 23.98).
- `20261127T115035Z` (Wayland, dock, GPU): no regression. Median ratio 0.870 (bound 0.899), 95th 0.902 (0.911), 99th 0.938 (0.943); no page frame reached the window, root renders under the ceiling of 24.56 per second (control at most 23.39).
- Both screens passed, so by the decision registered in the fourth rework no full campaign is called for. The ratios are lower than the fourth rework's screen on the same window and container (0.998 in the pane): with the window no longer taking the punched page's slot on each redraw, the host keeps its three slots; this is a screen's point estimate, not a claim of a gain.

The second criterion of US-031 and the fourth of US-033, which the fifth review unchecked, are checked again on `a_device_loss_right_after_the_window_let_go_of_a_page_still_returns_its_slot` with `after_device_loss_the_registered_texture_is_imported_again` (the page drawn again after the loss and every slot returned) and on the hand-over tests above.

Gates after the last change: all passing on the first run (outputs in `ep005-fix6/gates/`): `cargo fmt --check` and `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo clippy --locked -p gpui_wgpu --lib --test external_texture --test occlusion -- -D warnings` (the seam's targets; the crate's upstream unit-test target does not build outside Zed's tree); `cargo nextest run --workspace --locked --profile ci` (6345 passed, no retry); the seam's tests on lavapipe and on the NVIDIA device (14 passed each); the browser host's `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo nextest run --locked --profile ci` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed); `scripts/check-helper-sizes.sh`; `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `python3 -B scripts/latency-ab/test_verdict.py`; the product rebuilt last with `cargo build -p paneflow-app -p paneflow-host --locked`.

#### EP-005 sixth review (stopped)

Started 2026-11-27 by a fresh agent and stopped mid-run when Arthur shut the machine down, so it never wrote a verdict. Its saved evidence (`tasks/evidence/agents-browser/ep005-review6/`, local, untracked) holds four red probes and one flaky test, which the sixth rework judged as findings of that review: three confirmed and fixed, one refuted, and the flake fixed. Its rejudge of the earlier campaigns matched every recorded verdict. Its interrupted X11 campaign (`20261127T130110Z`, 13 of 18 runs) is discarded.

#### EP-005 sixth rework

Done 2026-11-27 for the stopped sixth review's findings and for one defect found by this rework's own live checks. Each fix has a test that fails without it (mutation checks in `tasks/evidence/agents-browser/ep005-fix7/`, local, untracked).

- **A. A window that no longer draws a page reported it absent from its scene, for every window** (confirmed). `FramePages` wrote its report into the registry entry that every window shares, so a redraw of the window a page had left reported `in_scene: false` and the presenter of the window now showing the page took it out of its subsurface (finding D, the same cause seen from the presenter). Fix: the registry keeps the set of windows whose last scene drew the page (`Entry::in_scene`), each atlas has its own window id, and a window that does not draw a page reports it gone only when no other window draws it; a closed window's atlas forgets its id. Tests: `a_window_that_no_longer_draws_a_page_leaves_its_report_to_the_window_that_does` (seam) and `a_redraw_of_the_window_a_page_left_keeps_it_in_the_subsurface_of_the_window_showing_it` (presenter, the review's probe D).
- **C. An older let-go returned a slot that a frame still on the GPU samples** (confirmed). `stop_sampling` cleared the shared `Entry::sampled` when the shown slot matched, although a later frame of the same window had sampled the same slot again. Fix: sampling is recorded per window with the frame that sampled it (`Entry::sampling: window -> Sampling { shown, frame }`), and a let-go clears only the exact record it was taken for. Test: `an_older_let_go_never_returns_a_slot_a_frame_still_on_the_gpu_samples`.
- **B. "A window that stopped sampling returns the slot before its GPU work" is refuted.** The probe's window renders its empty frame through the headless renderer, which waits for the GPU to finish that frame, so the frame that let the slot go is complete before `show(2)`, and returning the slot then is the seam's contract. The real property, that no slot goes back while a frame still on the GPU samples it, is finding C's test.
- **Flake, fixed.** `a_closing_presenter_returns_held_slots_once_the_compositor_releases_them` and its CPU twin read the compositor model right after `join`; they now wait for the model (400 of 400 under stress, from 143 failures of 400).
- **E. On the CPU path a page moved back into the main window could stay on its last detached frame** (found by this rework's own live drives: on a native Wayland window, 10 of 41 returns across four series run after the fix of A and before this one, never on the GPU path or on X11; 0 of 16 after it). The presenter thread composes a CPU frame in the subsurface and records its size in the frame state it shares with the view (`GpuFrames::cover`), then asks the view to adopt the composed image (`gpu_repaint`). The view, on the main thread, called `GpuFrames::clear_textures` on every placement of a CPU page, which also reset that size; a placement falling between the presenter's record and the view's repaint left the view on the copy of the detached frame it had been sent just before (764 by 487, the rest filled with the page's corner color) over the composed page. It was hidden until now by the extra demotion and repaint that finding A used to cause on each return. Fix: `clear_textures` resets the size only when it drops a GPU texture that set it, so the main thread no longer writes the size the presenter owns on the CPU path. Test: `a_cpu_page_the_presenter_composes_stays_composed_whatever_the_window_does_meanwhile` (a placement between the record and the repaint, and a copy applied after the record).
  - **Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: fix the writer, not the symptom.** Reason: the evidence located the defect step by step (the host trace showed Chromium painting the new size, the buffer committed to the compositor held the right page, pixels logged at commit, and the view kept the old copy). A host-side second resize after the first paint at a new size, tried first, changed nothing (3 of 12 still stale) and was removed; an epoch on the window copies, tried second, covered a late copy but not the placement (2 of 16 still stale) and was removed as well. The remaining fix removes the only main-thread write to presenter-owned state, which closes every interleaving instead of one.
  - The same drives sometimes found a freshly opened CPU pane blank at its first sample (11 of 66 runs before this fix, none of the 17 since); the same writer can cause it at the first attach, but that link is not proven separately.
- **Header.** The vendored crate's `Cargo.toml` header now states the per-window sampling records and the per-window scene membership of the occlusion report.

**Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: US-060 and US-063 go back to IN_REVIEW with US-031 and US-033.** Reason: findings A and D contradict US-060's report in a multi-window case and finding E breaks what US-063 delivers on a page's return, both stories having been certified DONE before; their criteria stay checked because each defect is fixed under a test, and the next fresh review certifies all four again with the rest of the epic.

**Live**, on the product build after the last product change (`ep005-fix7/out/final-*`, one fresh headless GNOME Shell 51.1 per drive, throwaway `~/.paneflow-dev-f7-ep005-*` homes stopped through `serve stop` and `host stop`): detach and return on both paths, on a native Wayland window (`composition: subsurface` at every step; the detached window shows the page, 22580 samples, and the pane fills again at once, 31548, after a click and a key too) and on an X11 window (`composition: window`; 23956 detached, 32988 attached); the site menu opened over a page composed in the subsurface on the GPU path, five times, closed between, the page intact around it and after it (`final-menu`); quitting from the window's close button ends the process with exit 0 and no core dump. The CPU return on Wayland, run 16 times after the fix of E (`clear-1` to `clear-16`), never stayed on the detached frame.

Root-render invariant and non-inferiority on this code, by the rule of version 2.5, three runs of the path against three controls of 1050 keystrokes, in one fresh headless GNOME Shell in a transient systemd user unit, run while nothing else ran (the atlas and the occlusion report changed for every path, and the CPU presenter's frame state for the CPU path):

| Campaign | Window | Container | Path | Decision | Median ratio (bound) | 95th ratio (bound) | 99th ratio (bound) | Root-render ceiling, control most (per s) | Page frames to the window |
|---|---|---|---|---|---|---|---|---|---|
| `20261127T181403Z` | Wayland | pane | GPU | no regression | 0.874 (0.907) | 0.919 (0.929) | 0.945 (0.951) | 25.22, 24.02 | 0 |
| `20261127T182259Z` | Wayland | dock | GPU | no regression | 0.862 (0.890) | 0.907 (0.914) | 0.934 (0.939) | 24.73, 23.56 | 0 |
| `20261127T183154Z` | X11 | pane | GPU | flagged | 1.044 (1.101) | 1.057 (1.065) | 1.034 (1.041) | not applicable | not applicable |
| `20261127T184053Z` | Wayland | pane | CPU | no regression | 0.894 (0.919) | 0.918 (0.925) | 0.947 (0.951) | 24.96, 23.77 | 0 |
| `20261127T184948Z` | Wayland | dock | CPU | no regression | 0.846 (0.876) | 0.906 (0.914) | 0.934 (0.939) | 24.75, 23.57 | 0 |
| `20261127T185901Z` | X11 | pane | GPU, full 9 + 9 | no regression | 1.057 (1.080) | 1.059 (1.063) | 1.036 (1.040) | not applicable | not applicable |

The X11 pane screen's median bound passed the margin by 0.0006, as the fourth rework's screen on the same window did (1.103); by the decision registered in the fourth rework, the full campaign decided, and it found no regression (control medians 11.301 to 11.631 ms, path medians 11.958 to 12.325 ms, every run drawn on the GPU path and composed in the window as an X11 client, no run problem). The machine had 23 GB available throughout; nothing was killed.

Gates after the last change, all passing (outputs in `ep005-fix7/gates/`): `cargo fmt --check` and `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings` (first run red on a `clone_on_copy` in the test taken from probe D, fixed, then green, with the subsurface tests run again, 36 passed); `cargo clippy --locked -p gpui_wgpu --lib --test external_texture --test occlusion -- -D warnings`; `cargo nextest run --workspace --locked --profile ci` (6347 passed, no retry); the seam's tests on lavapipe and on the NVIDIA device (16 passed each); the browser host's `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo nextest run --locked --profile ci` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed); `scripts/check-helper-sizes.sh`; `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `python3 -B scripts/latency-ab/test_verdict.py`; the product rebuilt last with `cargo build -p paneflow-app -p paneflow-host --locked`. No dependency changed, so `cargo deny` was not run again.

#### EP-005 seventh review

Reviewed 2026-11-27 (tier deep) by a fresh agent that had seen none of the earlier work, against the working tree on `f66fe31e` after the sixth rework, the thirteen stories judged as one unit, DONE ones included, starting from the state the window, the presenter and the atlas share across windows and threads. Under Arthur's separation rule the reviewer changed no product code: the defect below is recorded with a reproduction and goes back to implementation. Probes ran on a scratch copy of the tree, never in it, and no independent reviewer was spawned. Local evidence: `tasks/evidence/agents-browser/ep005-review7/` (untracked).

The review was stopped before it wrote its verdict, when Arthur shut the machine down; its notes (`ep005-review7/PAUSED.md`) hold the complete verdict above, which was written into the PRD and the tracker from them unchanged, at the start of the next session.

**Verdict: EP-005 stays IN_REVIEW.** US-031 and US-033 go back to implementation for the blocking defect below; the second criterion of US-031 and the first of US-033 are unchecked. The eleven other stories (US-032, US-034, US-035, US-058 to US-065) are certified DONE, US-060 and US-063 again after the sixth rework.

Blocking:

- **F1. A let-go callback registered before a frame was submitted pays a slot that frame still samples** (US-031 criterion 2 and the seam's contract in the header of `vendor/gpui_wgpu/Cargo.toml`, "pays a superseded frame's release once no window holds it and the GPU is done with every frame that sampled it"; US-033 criterion 1, since the host then composes into a slot the window is still reading). `Registry::take_payable` (`vendor/gpui_wgpu/src/external_texture.rs:133-139`) pays every owed release whose slot no window holds, whatever the sampling records say; `retire` (`:141-148`) only defers a sampled frame's release to the next `take_payable`. That is safe from `Tiles::before_frame` (`vendor/gpui_wgpu/src/wgpu_atlas.rs:875`), whose callback is registered after every frame the window had submitted, but not from `stop_sampling` (`external_texture.rs:151-161`), which runs from a callback a window registered in an earlier `before_frame` (`wgpu_atlas.rs:900-910`). `before_frame` registers its callback before the frame it belongs to is drawn and submitted, so `on_submitted_work_done` fences only the work submitted before that frame. Failure path: frame j stops sampling some page (a tab switched, a page moved to another window, a page left to the compositor) and registers a `stop_sampling` callback; frame k samples slot 1 of page P (taken, sampling record written); frame k+1 no longer samples P and lets slot 1 go (count 0, record kept until frame k is done); the host shows slot 2, so slot 1 becomes owed; the callback of frame j fires while frame k is still on the GPU, its `take_payable` finds slot 1 held by no window and returns it to the host, which composes the next page frame into it while frame k reads it, and the window's release barrier (submitted at frame k+1) has not run either. The sixth rework's fix of C made the record cleared by a let-go exact, but left the payment unconditional, and its test fires the older callback before `show(2)`, where nothing is owed yet. Reachable wherever the window samples a page: an X11 window, the overlay fallback on Wayland (blurred background, no premultiplied alpha, a rounded pane on the window path), a demotion under a menu; it needs the GPU two frames behind the CPU, which `desired_maximum_frame_latency: 2` allows under load, so it is a race that shows in a fraction of frames. Probe (`probes/probe_r7.rs`, two tests through `before_scene` and `render_scene`, the renderer's real frame path, on the scratch copy): one page whose older let-go callback fires after `show(2)`, and one page whose callback is another page's; on the NVIDIA device slot 1 comes back while the frame that samples it is still on the GPU in 12 rounds of 12 (`probes/probe_r7-unfixed-nvidia.txt`); on lavapipe, which finishes each submission before the callback can be outrun, both pass (`probe_r7-unfixed-lvp.txt`), so the CI job, which runs the seam on lavapipe, cannot catch this class. Correction, proven on the scratch copy (`probes/fix-r7.diff`): an owed release keeps the sampling records that made it owed (`waiting`, the window and the frame of each record whose `shown` matched), `take_payable` pays only when no window holds the slot and nothing is waiting, `stop_sampling` clears only its exact record, a window's `before_frame` that finds a release waiting on it clears its own records inside the callback it registers (after its frames), a closed window's atlas does the same in a callback on drop, and a device loss clears them at once. With it both probes pass on NVIDIA and lavapipe, slot 1 still goes back to the host once the frame is done, and the sixteen seam tests still pass (`probe_r7-fixed-nvidia.txt`, `probe_r7-fixed-lvp.txt`). Add the two probes as seam tests; they need a device that runs behind the CPU, so they prove the fix only off lavapipe.

Non-blocking (confirmed by reading; recorded for the implementer, not fixed under the separation rule):

- **N1. A closed window lets go of its page textures without a queue-family release.** `Tiles::drop` (`vendor/gpui_wgpu/src/wgpu_atlas.rs`, `drop_holds`) counts its acquired imports down in the registry and destroys them, but records no release barrier, although the shared device is alive (unlike `replace_device`, where it is lost). The host then acquires the slot from `QUEUE_FAMILY_EXTERNAL` with `old_layout` `GENERAL` (`crates/paneflow-browser-host/src/gpu.rs:1129-1135`) while the window last left it in `SHADER_READ_ONLY_OPTIMAL` without releasing it, which the Vulkan specification does not define. No effect was observed on NVIDIA, where the host overwrites the whole slot; it touches only an X11 window or the overlay fallback, the paths where the window samples a page. Fix: record the release transfers of the acquired dmabuf imports on the queue when the window closes, and pay its owed releases in that submission's callback (the F1 correction already registers one).

Verified, each from its entry point on the final tree:

- **Gates**, all passing on the final tree (outputs in `ep005-review7/gates/`): `cargo fmt --check` and `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo nextest run --workspace --locked --profile ci` (6347 passed, 121 skipped, no retry); `cargo clippy --locked -p gpui_wgpu --lib --test external_texture --test occlusion -- -D warnings`; the seam's tests on lavapipe and on the NVIDIA device (16 passed each); the browser host's `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo nextest run --locked --profile ci` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed, the GPU branch taken); `cargo deny check advisories licenses sources` for the workspace and the host; `scripts/check-helper-sizes.sh`; `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `python3 -B scripts/latency-ab/test_verdict.py`; the product built last with `cargo build -p paneflow-app -p paneflow-host --locked`.
- **Live**, each drive in its own fresh headless GNOME Shell 51.1 in a transient systemd user unit, on the product build, with the `edges.html` page in a pane (`ep005-review7/live/out/`): GPU path on a native Wayland window, detach, return, then a click and a key: 22580 page samples detached, 31548 attached, `gpu` / `subsurface` with no reason at every step (`gpu-drive`); the same on the CPU path, `cpu` / `subsurface` throughout, and the return never stayed on the detached frame (one run, `cpu-drive`); GPU path on an X11 window, 23956 detached, 32988 attached, `window` "the window is an X11 client" (`gpu-drive-x11`); the window moved to another workspace reads "the window is not shown" with no page pixels, is composed again on its return (31548), and its close button ends the process with exit 0 (`life-gpu`). No panic in any log.
- Read and found sound: a view follows the window it is drawn in and detaches from the previous presenter, with its visibility subscription, before it attaches to the next (`WindowBinding::follow`); a window that no longer draws a page leaves its report to the window that does (`Entry::in_scene`); a let-go clears only its own sampling record; presenters stop from `on_window_closed` and `on_app_quit`, draining the compositor's releases; the CPU presenter alone writes the frame size it composes; a punched page or one left to the compositor takes no texture; the host writes a slot only once it is released (`Presentation::release`).
- The non-inferiority campaigns of the sixth rework (`20261127T181403Z` to `20261127T185901Z`) started after the last change to product sources (18:37 local, campaigns from 19:14 local); later edits touched only a test and the vendored crate's header comment, so they measured this code and none was run again.

Not verified: Windows and macOS (inspection only; the Linux code is behind `cfg(target_os = "linux")` with a stub elsewhere), AMD and Intel GPUs, an Xorg server, `aarch64-unknown-linux-gnu`, a window and a host on two GPUs, a real device loss, and F1 on screen (the race needs a GPU running two frames behind; the probe reproduces it through the renderer's frame path, not in the GUI).

Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: F1 is blocking, for the reason the fifth and sixth reviews gave for V1 and C: an ownership defect of the seam that hands the host a slot a frame still reads, proven by a probe, with a correction already proven on a scratch copy. N1 is not: it contradicts no criterion and had no observed effect.

#### EP-005 seventh rework

Implemented 2026-11-29 for the seventh review's findings, on the working tree it reviewed. Evidence is local and untracked, under `tasks/evidence/agents-browser/ep005-fix8/`.

- **F1. An owed release waits for every frame that sampled its slot.** Each owed release now keeps the (window, sampling record) pairs that made it owed. `Registry::take_payable` pays a release only when no window holds the slot and no record is left. A let-go (`stop_sampling`) removes only its own exact record. A window whose `before_frame` finds a release waiting on it clears its own records in the callback it registers. A closed window's atlas and a device loss clear all of that window's records. This is the fix the review proposed and proved on its scratch copy (`ep005-review7/probes/fix-r7.diff`). Its two probes are now seam tests:
  - `a_release_owed_after_an_older_let_go_waits_for_every_frame_that_sampled_its_slot`;
  - `another_pages_let_go_never_pays_a_slot_a_frame_still_on_the_gpu_samples`.

  With `take_payable` reverted to ignore the records, both fail in 6 rounds out of 6 on NVIDIA. On lavapipe both pass either way, because the race needs a GPU that runs behind the CPU.
- **F1, residual found while this rework was being proven: a window's callback cleared the record of the frame it was registered before.** `before_frame` registers its callback before the frame it prepares is drawn and submitted. That callback therefore covers only the frames submitted before it, yet `Registry::fenced` cleared every record of the window, including the one this same `before_frame` had just written for the frame being prepared. Failure path:
  1. Another page's release waits on the window.
  2. Frame N samples slot 1 of the page and registers its callback.
  3. The host shows slot 2.
  4. Frame N+1 lets slot 1 go.
  5. Frame N's callback fires when frame N-1 is done and pays slot 1 while frame N still reads it.

  Fix: `fenced(window, before)` clears only the records of frames numbered below `before`. `before_frame` passes the frame it prepares; a closed window and a device loss pass `u64::MAX`, because every frame of the window is then submitted or lost. Test: `a_let_go_waited_on_by_another_page_leaves_the_slot_of_the_frame_drawn_after_it`. It registers a GPU completion callback right after the frame that samples slot 1, and the slot's release reads that flag, so it measures exactly whether that frame was done. The test fails in 6 rounds out of 6 on NVIDIA with the bound removed (`probes/residual-mutant-nvidia.txt`) and passes with it on NVIDIA and lavapipe. Like the two probes above, it passes on lavapipe either way.
- **N1. A closed window releases the slots it held.** `Tiles` now implements `Drop`. It lets go of every import with the same `let_go` a frame uses and submits the queue-family release transfers on the shared queue. It counts the holds down, forgets the window's sampling records and scene membership, and pays the owed releases in that submission's completion callback. The old `drop_holds` path destroyed the imports with no release barrier. Test: `a_closed_window_lets_go_of_the_page_textures_it_held_and_their_slots_go_back`, which fails when `Drop` is reverted to `drop_holds`.
- **Header.** The vendored crate's `Cargo.toml` header states that owed releases wait on sampling records, that a frame clears only the records of the frames submitted before it, and that a closed window releases queue-family ownership.

**Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: fix N1 in this rework although the review marked it non-blocking.** Reason: the Vulkan specification leaves the host's acquire undefined when the window gave up the slot without a release. The fix reuses the let-go path every frame already runs, and a test proves it. Leaving it would keep an undefined-behavior path on X11 and on the overlay fallback for a later epic.

**Decision, taken under the same instruction: fix the residual of F1 found while proving the rework, rather than ship the review's fix as proposed.** Reason: the residual is the same defect as F1, a slot paid to the host while a frame still samples it, reached through a callback older than the frame. A probe proves it on NVIDIA in every round. The proposed fix narrowed the window in which it happens but did not close it.

**Decision, taken under the same instruction: the live drives replace the run of 29 November between 12:28 and 13:35 local, which had no X display.** Reason: that run's script gave up waiting for the Xwayland auth file after 10 s, so Chromium could not start ("Missing X server or $DISPLAY"), and its command files were not copied, so it measured nothing. Its outputs are kept, labeled, in `ep005-fix8/out-without-display/`. The script now waits 60 s and aborts the drive when no auth file appears. It also keeps the throwaway home's logs and moves the home to the trash instead of deleting it.

**Live checks.** These ran on the product build after the last product change (`ep005-fix8/out/m1-*`). Each drive used its own fresh headless GNOME Shell 51.1 in a transient systemd user unit, with the `edges.html` page in a pane and a throwaway `~/.paneflow-dev-f8-ep005-*` home stopped through `serve stop` and `host stop`.

- Detach and return on both paths, on a native Wayland window. The composition is `subsurface` at every step. The detached window shows the page (22580 samples) and the pane fills again at once (31548), including after a click and a key.
- The same on an X11 window: `window`, "the window is an X11 client". The GPU path ran four times, as the F1 race needs the window to sample the page. Every capture is whole: about 23956 samples detached and 31548 or 32988 attached, the gap being the size the window manager gave the window. One detached capture counts 22580 for the same reason, with the four corners and the border intact.
- The site menu opened over a page composed in the subsurface on the GPU path, five times, closed between. The page stays intact around the menu and after it.
- Quitting from the window's close button ends the process with exit 0.

No panic in any log, no leftover process and no core dump. The `exit 143` of the other drives is the script's SIGTERM at the end.

**Latency.** Root-render invariant and non-inferiority on this code, by the rule of version 2.5. The atlas changed for every path where the window draws, so the five screens of the sixth rework ran again. Each screen is three runs of the path against three controls of 1050 keystrokes, in one fresh headless GNOME Shell in a transient systemd user unit, while nothing else ran. Every run passed its validity checks:

| Campaign | Window | Container | Path | Decision | Median ratio (bound) | 95th ratio (bound) | 99th ratio (bound) | Root-render ceiling, control most (per s) | Page frames to the window |
|---|---|---|---|---|---|---|---|---|---|
| `20261129T132414Z` | Wayland | pane | GPU | no regression | 0.890 (0.921) | 0.933 (0.945) | 0.942 (0.985) | 24.73, 23.55 | 0 |
| `20261129T133313Z` | Wayland | dock | GPU | no regression | 0.894 (0.918) | 0.924 (0.931) | 0.957 (1.023) | 24.45, 23.28 | 0 |
| `20261129T134214Z` | X11 | pane | GPU | no regression | 1.028 (1.076) | 1.046 (1.061) | 1.029 (1.040) | not applicable | not applicable |
| `20261129T130457Z` | Wayland | pane | CPU | no regression | 0.857 (0.899) | 0.891 (0.946) | 0.929 (0.981) | 25.26, 24.06 | 0 |
| `20261129T131423Z` | Wayland | dock | CPU | no regression | 0.875 (0.904) | 0.917 (0.927) | 0.933 (0.947) | 24.22, 23.07 | 0 |

No screen flagged, so no full campaign was needed.

**Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: rerun only the three GPU screens.** In the first pass, the campaign script gave up on the Xwayland auth file after 10 s, so Chromium never started in the three GPU screens. Those are set aside as `*-without-display` and are not counted. The two CPU screens of that same pass are kept. Reason: Chromium started in all twelve of their runs, and every run met the rule's own validity checks (1050 samples, the video played, the expected composition, no page frame to the window). A rerun would measure the same code under the same conditions. The script now waits 60 s for the auth file and aborts when none appears.

**Gates**, all passing on the final tree (outputs in `ep005-fix8/gates/`, summary in `gates/summary.txt`):

- `cargo fmt --check` and `cargo fmt --all --check`.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`, and the vendored crate's clippy on its library and seam tests.
- `cargo nextest run --workspace --locked --profile ci`: 6347 passed, 121 skipped.
- The seam tests (`external_texture`, `occlusion`): 20 of 20 on lavapipe and on NVIDIA.
- The browser host: fmt, clippy `--all-targets`, and nextest with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed).
- `check-helper-sizes.sh`, `check-test-wallclock.sh`, `check-workflows.sh` and `test_verdict.py`.
- The product build.

No dependency changed since the seventh review's `cargo deny` run.

**Criteria re-checked:** US-031 criterion 2 (an unregistered or superseded texture is released only once no frame samples it, proven by the three F1 tests) and US-033 criterion 1 (the page draws under Paneflow's popups on every path, the menu drive included). US-031 and US-033 go back to IN_REVIEW for the next fresh review.

#### EP-005 eighth review

Reviewed 2026-11-29 (tier deep) by a fresh agent that had seen none of the earlier work, against the working tree on `f66fe31e` after the seventh rework, the thirteen stories judged as one unit, DONE ones included, starting from the state the window, the presenter and the atlas share across windows, threads and lifecycles. Under Arthur's separation rule the reviewer changed no product code: the defects below are recorded with a reproduction and go back to implementation. Probes and proposed corrections ran on a scratch copy of the tree (built with `CARGO_TARGET_DIR` pointing at the worktree's `target/`), never in it, and no independent reviewer was spawned. Local evidence: `tasks/evidence/agents-browser/ep005-review8/` (untracked).

**Verdict: EP-005 stays IN_REVIEW.** US-031, US-033 and US-058 go back to implementation for the two blocking defects below; the second criterion of US-031, the first of US-033 and the third of US-058 are unchecked. US-058 loses its `DONE`. The ten other stories (US-032, US-034, US-035, US-059 to US-065) are certified DONE.

Blocking:

- **G1. A closed window gives up its sampling records before the GPU is done with its last frame, so the slot that frame samples goes back to the host at once** (US-031 criterion 2 and the seam's contract in the header of `vendor/gpui_wgpu/Cargo.toml`, "pays a superseded frame's release once no window holds it and the GPU is done with every frame that sampled it" and "a closed window releases the queue-family ownership of the slots it held before they go back"; US-033 criterion 1, since the host then composes into a slot a frame still reads). `Tiles::drop` (`vendor/gpui_wgpu/src/wgpu_atlas.rs:556-597`) counts its holds down at once (`:577`) and calls `external_texture::forget_window` at once (`:583`), which removes the window's sampling record from every entry (`vendor/gpui_wgpu/src/external_texture.rs:193-199`). Only the releases already owed at that instant wait for the completion callback. Failure path: a window samples slot 1 of a page in its last frame, the window closes while that frame (and the queue-family release `Drop` just submitted) is still on the GPU, and the page lives on in another window, as it does when a detached pane's window is closed and the pane returns to the main window (`detached_panes/window.rs`, `on_window_should_close` then `reattach_pane`). The host's next frame calls `ExternalImage::show(2)`; `retire` (`external_texture.rs:157-175`) finds no sampling record and no hold for slot 1 and pays it synchronously, so the host acquires and writes slot 1 before the window's frame and its release barrier have executed. Reachable wherever the window samples a page: an X11 window, the overlay on a blurred or non-premultiplied Wayland window, a rounded pane on the window path. Probe (`probes/probe_r8.rs`, a closing headless renderer that draws a heavy scene sampling slot 1 and is dropped, then `show(2)`; the release closure records whether the shared queue was idle when slot 1 was paid): on the NVIDIA device slot 1 is paid at `show(2)` with the queue still busy in 12 rounds of 12 (`probes/probe_r8-unfixed-nvidia.txt`); on lavapipe, which finishes each submission before the next call, it passes (`probe_r8-unfixed-lvp.txt`), so the CI job cannot catch it, as with F1. The existing test `a_closed_window_lets_go_of_the_page_textures_it_held_and_their_slots_go_back` draws through `render_scene_to_image`, which waits for the GPU, and checks only that slot 1 eventually comes back. Correction, proven on the scratch copy (`probes/fix-r8-atlas.diff`, `probes/fix-r8-external_texture.diff`): `Drop` removes only the window's scene membership at once and removes its sampling records inside the completion callback it already registers, before `fenced(window, u64::MAX)` and `take_payable`, so a release that becomes owed meanwhile waits on the closed window's record. With it the probe passes on NVIDIA and lavapipe, slot 1 still goes back in every round, and the twenty seam tests still pass (`probe_r8-fixed-nvidia.txt`, `probe_r8-fixed-lvp.txt`). Add the probe as a seam test; like F1's, it proves the fix only off lavapipe.
- **G2. `frames_are_committed_by_the_presenter_thread_and_never_wake_the_window` is flaky, and the required gate fails on it** (US-058 criterion 3, whose proof it is, and the Quality Gates: `cargo nextest run --workspace --locked --profile ci` reports a test that fails then passes as FLAKY and fails the job). Both full-suite runs of this review failed on it: the first as FLAKY (fail, then pass on the retry), the second outright (both tries), each time at `src-app/src/browser/subsurface/tests.rs:476` through the wait at `:203`. The test races the in-process test compositor, not the presenter. Its `wait_shown` predicate (`tests.rs:472-474`, any buffer with an id above 0) is already true from the previous frame, so the loop calls `release_unshown` before the compositor has applied the previous commit; the compositor then keeps a slot held that the presenter needs three frames later, the presenter correctly refuses to attach a buffer the compositor holds (`commit_latest`, `awaits_release`), and the commit count never reaches `commits + 5`. Its final assertion (`:483-489`) also reads the compositor's commit count without waiting for it. Reproduced: 1320 runs of the subsurface tests pass on an idle machine, but under 20 busy loops on 16 cores 58 of 400 runs of this test fail, at `:476` or at `:483` (`flaky/stress-loaded.txt`); a 30 ms pause of the test compositor between reading its client and taking its commands, a schedule an overloaded runner can produce, makes it fail in 20 runs of 20 (`flaky/scratch-preempt-on.txt`, `probes/test-compositor-preempt-probe.diff`). Correction, proven on the scratch copy (`probes/flaky-test-fix-and-probe.diff`): each iteration waits until the compositor shows a buffer other than the one shown before the frame, and the final count is read through `compositor.wait`. The corrected test passes 20 of 20 with the 30 ms pause and 300 of 300 under the same load (`flaky/scratch-fixed-loaded.txt`). The product behavior the test proves is sound.

Verified, each from its entry point on the final tree:

- **Gates** (outputs in `ep005-review8/gates/`): `cargo fmt --check` and `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo nextest run --workspace --locked --profile ci`, **failed twice** on G2 (6346 passed, 1 failed, 121 skipped each time); the seam's tests as CI runs them (`cargo nextest run --locked --profile ci -p gpui_wgpu --test external_texture --test occlusion`), 20 of 20 on NVIDIA and on lavapipe; `cargo clippy --locked -p gpui_wgpu --lib --test external_texture --test occlusion -- -D warnings`; the browser host's `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo nextest run --locked --profile ci` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed, the GPU branch taken); `cargo deny check advisories licenses sources` for the workspace and the host; `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `uvx zizmor@1.32.0 --config .github/zizmor.yml --min-severity high .github` (no finding); `scripts/test-ci-scripts.sh` (212 cases); `python3 -B scripts/latency-ab/test_verdict.py`; `scripts/check-helper-sizes.sh`; the product built last with `cargo build -p paneflow-app -p paneflow-host --locked`.
- The epic adds no comment to Rust, shell or WGSL sources and declares no item after a test module (the items after `mod tests` in `window_chrome/csd.rs` predate it).
- **Live**, on the product build, each drive in its own fresh headless GNOME Shell 51.1 in a transient systemd user unit, with the `edges.html` page in a pane and a throwaway `~/.paneflow-dev-r8-ep005-*` home stopped through `serve stop` and `host stop`, then moved to the trash (`ep005-review8/live/`): the pane detached, then its window closed with its own close button so the pane returns to the main window (the G1 path), then a click and a key. GPU path on an X11 window, twice: `window`, "the window is an X11 client", 23956 page samples detached and 32988 back in the main window after the close, the four corners and the border whole. GPU and CPU paths on a native Wayland window: `subsurface` with no reason at every step, 22580 detached and 31548 back after the close. In each drive the first detach click landed before the window answered hover and did nothing, so each covers one detach and close cycle. No panic, no leftover process, no core dump of Paneflow; the X11 log's only errors are XWayland's "Found no xinput mouse pointers", as in the seventh rework's drives. G1 has no visible effect in these drives, as expected: the frame it races belongs to the window being closed.
- Read and found sound: the owed-release bookkeeping of the seventh rework (`fenced(window, before)` clears only the records of frames submitted before the callback; a let-go pays only through its exact record; a device loss clears the lost window's records), the presenter's attach, detach and shutdown order across windows (`WindowBinding::follow`, `retire_with_its_window`), its use of GPUI's shared `wl_display` (calloop-wayland-source 0.4.1 consumes its read guard in `before_handle_events`, before any callback, so joining the presenter thread from `on_window_closed` cannot deadlock on a prepared read), the CPU path's pixel hold across windows (`hold_pixels` off on detach before on on attach), and the host writing a slot only once released. The five latency screens of the seventh rework (`20261129T130457Z` to `20261129T134214Z`) started after the last change to product sources (12:37 UTC), so they measured this tree; the corrections above touch a window's close path and a test, not a frame's work.

Not verified: Windows and macOS (inspection only; the code is behind `cfg(target_os = "linux")` with a stub elsewhere), AMD and Intel GPUs, an Xorg server, `aarch64-unknown-linux-gnu`, a window and a host on two GPUs, a real device loss, and G1 on screen (the frame that samples the slot belongs to a window that is closing, so its effect is an ownership violation on the GPU, not a visible artifact).

Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: G1 is blocking, for the reason the seventh review gave for F1: an ownership defect of the seam that hands the host a slot a frame still reads, against the contract the header states, proven by a probe, with a correction proven on a scratch copy. That it is invisible on screen does not lower it: the host acquires the slot before the window's queue-family release has executed, which the Vulkan specification leaves undefined, the case the seventh rework fixed N1 to remove. G2 is blocking although the product behavior is sound, because the required gate fails on the final tree and only a passing run after the final change certifies; under `AGENTS.md` a test that passes only on its retry fails the job, and the quarantine is for tests with a tracking issue, not for a test this epic adds.

#### EP-005 eighth rework

Implemented 2026-11-29 for the eighth review's findings, on the working tree it reviewed. Evidence is local and untracked, under `tasks/evidence/agents-browser/ep005-fix9/`.

- **G1. A closed window keeps its sampling records until the GPU is done with its last frame.** `Tiles::drop` (`vendor/gpui_wgpu/src/wgpu_atlas.rs`) now removes only the window's scene membership at once (`external_texture::forget_scene`). It drops the window's sampling records (`forget_window`) and their waits (`fenced`) in the completion callback of the submission that carries its release transfers. A `show` that supersedes a slot the closed window sampled therefore finds the record and makes the release owed. The release is paid in that callback, after the window's last frame and its release barrier. Before this, it was paid at once.

  This is the fix the review proposed and proved on its scratch copy (`ep005-review8/probes/fix-r8-*.diff`). Test: `a_closed_window_never_returns_a_slot_its_last_frame_still_samples`. It registers a GPU completion callback right after the closing window's last frame, and the slot's release reads that flag. With the immediate `forget_window` restored it fails in 6 rounds out of 6, on NVIDIA and on lavapipe (`probes/g1-mutant-*.txt`). It passes with the fix on both. Unlike the review's probe, which compared against an idle GPU queue, this measure is exact. It therefore also catches the defect on lavapipe, that is in CI.
- **G2. The presenter tests wait for the frame they sent.** In `src-app/src/browser/subsurface/tests.rs`, five tests had waits that held from the start: the compositor model already satisfied the condition before the new frame reached it. Each test then went on before the compositor had applied it. The review found the first; the other four turned up when the whole module ran with the review's 30 ms pause injected into the test compositor's loop:
  - `frames_are_committed_by_the_presenter_thread_and_never_wake_the_window` (the review's G2) and `a_frame_shown_through_wl_shm_holds_the_bytes_the_window_would_draw` waited for "a buffer shown", which the previous frame already satisfied. They now wait for a buffer other than the one shown before. The first also reads the commit count through `compositor.wait` instead of a single read.
  - `a_page_below_the_window_stays_composed_while_paneflow_draws_over_it` had the same vacuous wait, though it passed.
  - `cpu_frames_below_the_window_are_committed_by_the_presenter_and_never_reach_the_window` sent five frames without waiting for any. Under the pause, the presenter rightly refused to attach a buffer the compositor still held, and the test waited for commits that could not come. It now waits for each frame on screen, as its GPU twin does.
  - `a_scene_test_shows_each_window_frame_through_exactly_one_of_the_window_and_the_subsurface` read the window's commit count after committing, so its wait for "at least that many" was already met, and a 20 ms sleep stood in for it. It now reads the count before the commit and waits for one more, with no sleep. The product side holds: the presenter shares the window's Wayland connection and detaches or attaches the subsurface from the report hook, synchronously, before the window commits. So once the compositor has applied the window's commit, it has applied the presenter's too.

  Results:
  - With the 30 ms pause, before the fix: the first two fail 10 times out of 10, `cpu_frames_below...` fails 3 times out of 3 and the scene test once in 8.
  - With the 30 ms pause, after the fix: the module (36 tests) passes 5 times out of 5.
  - Without the pause, under a load of 16 busy loops on 16 cores: the 103 browser tests pass 20 times out of 20 (`probes/browser-under-load.txt`).

  The pause was only a probe, and the test compositor is unchanged.
- **Header.** The vendored crate's `Cargo.toml` header states that a closed window keeps its sampling records until the GPU is done with its last frame.

**Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: fix every presenter test whose wait held from the start, not only the one the gate caught.** Reason: they share the defect, a wait on a condition that held before the frame they sent. A load-dependent gate failure would come back from any of them; the injected pause showed three of them failing and the other two waiting for nothing. The fix changes only what the tests wait for. Each one still asserts what it asserted before.

**Decision, taken under the same instruction: no latency screen for this rework.** Reason: the only product change runs when a window closes (`Drop for Tiles`). No frame of a running window executes different code, and the campaigns never close a window, so a screen would measure the code the five screens of the seventh rework measured on 2026-11-29.

**Live checks.** These ran on the product build after the last product change (`ep005-fix9/out/`). Each drive used its own fresh headless GNOME Shell 51.1 in a transient systemd user unit, with the `edges.html` page in a pane and a throwaway `~/.paneflow-dev-f9-ep005-*` home stopped through `serve stop` and `host stop`, then moved to the trash. Each drive runs the cycle G1 lives on twice: detach the pane, close the detached window, watch the page back in the main window, then a click and a key.

- On an X11 window, on the GPU path, where the window samples the page: six drives, `close-gpu-x11-1` to `-5` and `try2-x11`. Every capture is whole: about 23956 samples detached and 32988 after each close, `window`, "the window is an X11 client" at every step.
- On a native Wayland window: GPU (`close-gpu-wl`) and CPU (`close-cpu-wl`), `subsurface` at every step, 22580 detached and 31548 back.

That makes 16 closes with a return. No panic in any log, no leftover process and no Paneflow core dump. G1 cannot show on screen, because the frame at fault belongs to the window that closes, so the seam test above is its proof.

**Decision, taken under the same instruction: drive the detach and the close from the keyboard, after one warm-up input, instead of clicking fixed coordinates.** Reason: the review's drives each lost their first detach. The first injected input of a headless session is lost on X11 ("Found no xinput mouse pointers": the window looks up its pointers at startup, and the shell's virtual pointer only exists once input is first injected). The detached window's buttons also move with where the window manager places it. Each drive now starts with a pointer move, then sends the window's own `toggle_detached_pane` shortcut and the shell's `alt+F4` (`ep005-fix9/scripts/chord.py`). Two earlier drives that lost their first detach are kept apart in `ep005-fix9/out-click-missed/`. This is a property of the headless harness only, since a desktop session has its pointer before the window starts.

**Gates**, all passing on the final tree (outputs in `ep005-fix9/gates/`):

- `cargo fmt --check` and `cargo fmt --all --check`.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`, and the vendored crate's clippy on its library and seam tests.
- `cargo nextest run --workspace --locked --profile ci`, run four times on the final tree: 6347 passed, 121 skipped, no test FLAKY or failed in any run.
- The seam tests: 21 of 21 on lavapipe and on NVIDIA.
- The browser host: fmt, clippy `--all-targets`, and nextest with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed).
- `check-helper-sizes.sh`, `check-test-wallclock.sh`, `check-workflows.sh` and `test_verdict.py`.
- The product build.

No dependency changed since the eighth review's `cargo deny` run.

**Criteria re-checked:**
- US-031 criterion 2: a superseded slot goes back only once no frame of any window, a closed one included, samples it.
- US-033 criterion 1: the page draws under Paneflow's popups on every path, closes included.
- US-058 criterion 3: its proof, `frames_are_committed_by_the_presenter_thread_and_never_wake_the_window`, now waits for each frame it sends.

US-031, US-033 and US-058 go back to IN_REVIEW for the next fresh review.

#### EP-005 ninth review

Reviewed 2026-11-29 (tier deep) by a fresh agent that had seen none of the earlier work, against the working tree on `f66fe31e` after the eighth rework, the thirteen stories judged as one unit, DONE ones included, starting from the state the window, the presenter and the atlas share across windows, threads and lifecycles. Under Arthur's separation rule the reviewer changed no product code. Probes ran on a tmpfs scratch copy of the tree with a target directory of its own, never in the tree, and no independent reviewer was spawned. Local evidence: `tasks/evidence/agents-browser/ep005-review9/` (untracked).

**Verdict: EP-005 is DONE.** No blocking finding. Every criterion of US-031 to US-035 and US-058 to US-065 is `PASS` (a test through the real path, or a gate) or `MANUAL_PROVEN` (a live observation, this review's or a recorded one whose code this review checked is unchanged); none is pending. US-031, US-033 and US-058 are certified DONE; the ten other stories keep their `DONE`, re-verified on the final tree.

Non-blocking:

- **N1. Two presenter tests still wait on a condition that held before the frame they send, with a 100 ms sleep in place of the wait.** `a_slot_returns_to_the_host_only_after_the_compositor_releases_its_buffer` (`src-app/src/browser/subsurface/tests.rs:492`, the proof of US-058 criterion 4) and `a_shared_slot_stays_busy_until_the_compositor_releases_its_buffer` (`tests.rs:1088`, the proof of US-063 criterion 3). Each waits for "a buffer shown" (`:496`, `:1091`), which slot 0 already satisfies, then sleeps 100 ms (`:497`, `:1092`) and asks the test compositor to release what it no longer shows (`:502`, `:1097`). If the compositor has not applied the commit of slot 1 by then, it still shows slot 0, releases nothing, and the wait for slot 0's release (`:503`, `:1098`) times out after 10 s. This is G2's root cause; the eighth rework's decision to fix every presenter test whose wait held from the start missed these two. Probe (`probes/test-compositor-pause-probe.diff`, a 150 ms pause in the test compositor's loop after `dispatch_clients`): both fail on both tries, and the 31 other subsurface tests pass, the five the eighth rework fixed included (`probes/pause-150.txt`); without the pause, 33 of 33 (`probes/pause-0.txt`). Under natural load they did not fail: 300 stress iterations of the two under 48 busy loops on 16 cores (`probes/natural-load-48.txt`), 30 iterations of the 55 browser tests under 16 busy loops (`gates/stress-browser-loaded.txt`), and two full-suite runs. Correction, proven on the scratch copy (`probes/fix-two-tests.diff`): wait for a buffer other than the one shown before the frame, as the eighth rework did for the siblings; 33 of 33 with the 150 ms pause and without (`probes/fixed-pause-*.txt`). The product behavior the tests prove is sound.

**Decision, taken under Arthur's standing instruction to apply the most rigorous approach rather than ask: N1 is non-blocking.** Reason: the required gate passes on the final tree in every run of this review, the failure needs a test thread stalled for more than 100 ms, which the heaviest natural load tried here (three times as many busy loops as cores) did not produce, and the product is sound. G2 was blocking because the gate failed twice on its own. The correction is three lines per test and belongs to the next change that touches the presenter's tests; the reviewer did not apply it, under the separation rule.

Observations, not findings: three other presenter tests sleep before a negative assertion (`a_frame_of_the_old_size_is_never_shown_at_the_new_size_destination`, `a_detached_tab_keeps_each_buffer_the_compositor_holds_until_the_compositor_releases_it`, `a_redraw_of_the_window_a_page_left_keeps_it_in_the_subsurface_of_the_window_showing_it`); they cannot fail spuriously, and all three passed under the 150 ms pause, but a slow run can make the negative check vacuous. A presenter's shutdown joins its thread from `on_window_closed` on the GPUI main thread, and the thread waits up to 2 s (`DRAIN`) for the compositor to release the buffers of the window's pages, so a compositor that kept a destroyed surface's buffers would stall the main thread up to 2 s at a window close; not measured here (every live close below left the page live in the main window at the next capture).

Verified, each from its entry point on the final tree:

- **Gates** (outputs in `ep005-review9/gates/`): `cargo fmt --check` and `cargo fmt --all --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings`; `cargo nextest run --workspace --locked --profile ci` twice, 6347 passed and 121 skipped each time, no test FLAKY or failed; the seam's tests as CI runs them (`cargo nextest run --locked --profile ci -p gpui_wgpu --test external_texture --test occlusion`), 21 of 21 on NVIDIA and on lavapipe; `cargo clippy --locked -p gpui_wgpu --lib --test external_texture --test occlusion -- -D warnings`; the browser host's `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings` and `cargo nextest run --locked --profile ci` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (95 passed, the GPU branch taken); the ignored `a_page_painted_by_the_browser_host_is_imported_and_drawn_by_the_window` against the real host; `cargo deny check advisories licenses sources` for the workspace and the host; `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; `uvx zizmor@1.32.0 --config .github/zizmor.yml --min-severity high .github` (no finding); `scripts/test-ci-scripts.sh` (212 cases); `python3 -B scripts/latency-ab/test_verdict.py` (9 tests); `scripts/check-helper-sizes.sh`; the product built last with `cargo build -p paneflow-app -p paneflow-host --locked`.
- The epic adds no comment to Rust, shell or WGSL sources, declares no item after a test module, and leaves `vendor/gpui_linux` unchanged.
- **Live**, on the product build, under CPU load: three drives, each in its own fresh headless GNOME Shell 51.1 in a transient systemd user unit, with 12 busy loops on the 16 cores during the whole drive and a throwaway `~/.paneflow-dev-r9-ep005-*` home stopped through `serve stop` and `host stop`, then moved to the trash (`ep005-review9/out/`, scripts in `ep005-review9/scripts/`). The page (`site/anim.html`) is the edges page with a yellow square moved by `requestAnimationFrame`, so the host paints continuously and the slots cycle through every detach and close. After a warm-up pointer move, each drive runs four cycles of detaching the pane (`toggle_detached_pane`) and closing the detached window (`alt+F4`) so the pane returns to the main window, then a click and a key, then quits through Paneflow's own `quit` action bound to a shortcut, which runs the presenters' shutdown at quit. Each step takes two captures a second or two apart: in every pair of every step the square has moved, so no slot stayed stuck, and the border and corners are whole (31448 page samples in the main window and 22480 detached on Wayland, 32888 and 23856 on X11). GPU path on a native Wayland window: `subsurface` with no reason at all ten steps; GPU path on an X11 window: `window`, "the window is an X11 client"; CPU path on a native Wayland window: `subsurface` with no reason. That makes 12 closes with a return. Paneflow exited 0 through `quit` in all three, with no panic, no leftover process and no core dump.
- Read and found sound: the lock order across threads (the presenter's state, then a tab's `GpuFrames`, then the seam's registry; the atlas's tiles, then the registry; no completion callback or release takes a lock its caller holds); the device-loss path (wgpu-core's `Queue::drop` waits for the queue to go idle and fires every pending submitted-work callback, so a release owed on the lost device's queue is paid, not dropped); the eighth rework's G1 correction (a closed window keeps its sampling records until its completion callback; the blob of `wgpu_atlas.rs` equals the eighth review's proposed correction); the host's CPU and GPU pools drawing their generations from one counter, so a release cannot cross pools; and the presenter's use of the window's foreign `wl_surface`, which stays valid until `on_window_closed` returns, since GPUI drops the platform window only after its closed observers ran.
- **Latency.** No new campaign. The eighth rework's claim that no per-frame code changed since the seventh rework's five screens was checked: the two vendored product files differ from the versions those screens measured only by the close path (`wgpu_atlas.rs` is the eighth review's correction applied to the measured file, `external_texture.rs` adds `forget_scene`), and every other product source was last written on 2026-11-27, before the screens. US-035's evidence therefore stands for the per-frame code.

Not verified: Windows and macOS (inspection only; the code is behind `cfg(target_os = "linux")` with a stub elsewhere), AMD and Intel GPUs, where the queue-family transfers can change memory and are not exercised by NVIDIA, an Xorg server, `aarch64-unknown-linux-gnu`, a window and a host on two GPUs, a real device loss, and a compositor that keeps a destroyed surface's buffers.

**Decision, taken after the certification under Arthur's standing instruction to apply the most rigorous approach rather than ask: the ninth review's non-blocking finding N1 (two presenter tests that wait on a condition already true, then sleep) is left as a follow-up, not fixed now.** Reason: fixing it changes the tree the review certified, which would need a new review to keep the certification honest, while the gate passes in every run and the product behavior is sound. The fix proven on the review's scratch copy (`ep005-review9/probes/fix-two-tests.diff`) belongs with the next change to `src-app/src/browser/subsurface/tests.rs`.

#### US-035 result

**Fourth round, 2026-11-26 night to 2026-11-27, by the non-inferiority rule of version 2.5: no regression in any of the eight campaigns. Both paths, in the dock and in a pane, are non-inferior to their control on a native Wayland window and on an X11 window; on Wayland no page frame reached the window and the root renders stayed under their ceiling. No path is disabled by default.** The closest call is the GPU path in a pane on X11, whose median is 5 % above its control (upper bound 1.071 against a margin of 1.10). The first five campaigns ran in one headless session on 2026-11-26; the three X11 campaigns that the machine's memory pressure stopped that night (GPU pane, CPU dock, CPU pane) were run again in full on 2026-11-27, each in a fresh headless session of its own (decision below). The cut campaign `20261126T222355Z-interrupted` (two runs) and a launch that never reached its first run, `20261126T233420Z-interrupted` (the XWayland display had not appeared within the wrapper's 10 s wait), are discarded; their throwaway homes were removed.

Method: version 2.5 of TD-17, debug build at `f66fe31e` plus this epic's uncommitted changes, GNOME Shell 51.1 headless, nine runs of the path against nine controls interleaved, 1050 keystrokes per run, rule written into `rule.json` before each first run. Ratios are path over control at the pooled quantile, with the one-sided 95 % upper bound of a hierarchical bootstrap of 2000 resamples; margins 1.10, 1.10 and 1.20.

| Campaign | Window | Container | Path, composition | Decision | Median ratio (bound) | 95th ratio (bound) | 99th ratio (bound) | Control medians (ms) | Path medians (ms) | Root renders per s, control / path | Page frames to the window |
|---|---|---|---|---|---|---|---|---|---|---|---|
| `20261126T200939Z` | Wayland | dock | GPU, subsurface | no regression | 0.950 (0.973) | 0.975 (0.981) | 0.971 (0.995) | 21.652 to 22.593 | 20.628 to 21.713 | 23.0 to 23.6 / 23.1 to 23.6 | 0 |
| `20261126T203541Z` | Wayland | pane | GPU, subsurface | no regression | 0.968 (1.013) | 0.965 (0.984) | 0.986 (1.039) | 21.193 to 23.442 | 20.153 to 23.621 | 22.4 to 23.4 / 22.9 to 23.4 | 0 |
| `20261126T210155Z` | Wayland | dock | CPU, subsurface | no regression | 0.903 (0.923) | 0.928 (0.939) | 0.937 (0.978) | 21.393 to 22.255 | 19.227 to 20.652 | 22.6 to 23.4 / 23.2 to 23.8 | 0 |
| `20261126T212810Z` | Wayland | pane | CPU, subsurface | no regression | 0.903 (0.923) | 0.945 (0.960) | 0.958 (1.015) | 21.462 to 22.838 | 19.281 to 21.093 | 22.6 to 23.7 / 23.3 to 23.8 | 0 |
| `20261126T215453Z` | X11 | dock | GPU, window | no regression | 0.828 (0.874) | 0.988 (1.001) | 0.950 (0.998) | 11.990 to 13.236 | 9.810 to 11.301 | 25.4 to 26.5 / 30.7 to 48.8 | not judged (the window draws the page on X11) |
| `20261127T002715Z` | X11 | pane | GPU, window | no regression | 1.051 (1.071) | 1.061 (1.065) | 1.033 (1.036) | 11.344 to 11.582 | 11.687 to 12.360 | 25.1 to 25.6 / 46.8 to 47.7 | not judged (the window draws the page on X11) |
| `20261126T233430Z` | X11 | dock | CPU, window | no regression | 0.912 (0.956) | 1.015 (1.020) | 0.990 (0.994) | 11.610 to 11.891 | 10.304 to 11.177 | 25.4 to 25.8 / 47.5 to 47.9 | not judged (the window draws the page on X11) |
| `20261127T000049Z` | X11 | pane | CPU, window | no regression | 0.981 (1.013) | 1.037 (1.041) | 1.011 (1.014) | 11.432 to 11.655 | 11.013 to 11.624 | 25.2 to 25.5 / 47.4 to 47.9 | not judged (the window draws the page on X11) |

- Every run played the video (1600 to 1800 frames by its title), every run held 1050 keystrokes with no problem reported, and every Wayland run of a path sat in the subsurface with no reason. The root-render ceilings were 24.53 to 24.93 per second.
- **Decision, 2026-11-27 (taken under Arthur's standing instruction to apply the most rigorous approach rather than ask): each re-run campaign runs alone, in a transient systemd user unit of its own with memory accounting, in a fresh headless GNOME Shell, sampled every 15 s, and is stopped and discarded if the machine's available memory falls under 3 GiB.** Reason: the 2026-11-26 series was killed from outside, by the agent session that had started it when the machine ran short of memory, so a measurement must neither depend on that session's lifetime nor share one compositor across campaigns, and its footprint must be recorded rather than assumed. Measured: the three campaigns peaked at 4.3, 1.7 and 1.3 GiB (CPU dock, CPU pane, GPU pane) and available memory never fell under 15.8 GiB, so memory pressure played no part in these results. A fresh session per campaign does not bias the verdict, which compares arms within a campaign only. The wrapper now waits up to 60 s for the XWayland display and refuses to start without one. Local evidence: `tasks/evidence/agents-browser/ep005-ab/round4-x11/` (driver log, memory samples, unit journals) and `ep005-ab/scripts/round4-x11.sh`.
- Results are local evidence under `target/latency-ab/`; `python3 scripts/latency-ab/test_verdict.py` checks the verdict on synthetic campaigns, and no unit test asserts a duration.

Third round results follow.

**Third round, 2026-11-26 evening, with US-063 to US-065: by the registered rule, seven of the eight campaigns show a regression, on both paths and both window kinds, each by one or two runs out of three. In every run on a native Wayland window, the window no longer redraws for page frames: every CPU and GPU run sat in the subsurface, dock and pane alike, at 23.6 to 25.3 root renders per second against 22.4 to 23.8 for the control. Before US-063 the CPU path ran at 33.6 to 35.9.** The criterion "the affected path is disabled by default" is not applied: both paths are flagged, pages always show, and the cause the second round named (the window redrawing for every page frame) is gone on Wayland. What the flags are worth, whether to change the rule, and an idle-desktop campaign are Arthur's to decide (see below).

Method: `scripts/latency-ab.sh` with US-065's `--container` and root-render rule, debug build at `f66fe31e` plus this epic's uncommitted changes, GNOME Shell 51.1 headless (own D-Bus session, 1600x1000 virtual monitor, XWayland on demand), nine control runs and three runs of the path per campaign, each rule written into `rule.json` before its first run. Headless frame pacing raises every latency about sevenfold and quantizes the 99th percentile near 39 ms on Wayland, so a campaign compares arms within itself only.

| Campaign | Window | Container | Path, composition | Runs | Decision | Control medians (ms) | Control 99th (ms) | Path medians (ms) | Path 99th (ms) | Root renders per s, control / path |
|---|---|---|---|---|---|---|---|---|---|---|
| `20261126T161015Z` | Wayland | dock | GPU, subsurface | 9+3 | **regression** (99th, run 5: 39.68 against 39.24) | 20.289 to 22.714 | 38.47 to 39.24 | 21.649, 21.484, 21.387 | 38.47, 39.68, 38.46 | 22.7 to 23.8 / 23.7, 24.2, 24.1 |
| `20261126T162022Z` | Wayland | pane | GPU, subsurface | 9+3 | **regression** (median, run 3: 22.185 against 22.062) | 20.435 to 22.062 | 38.63 to 39.94 | 22.185, 20.693, 20.468 | 39.24, 39.70, 39.63 | 23.0 to 23.7 / 24.2, 24.2, 24.0 |
| `20261126T163027Z` | Wayland | dock | CPU, subsurface | 9+3 | **regression** (root renders, run 11: 25.3 against a ceiling of 24.6) | 21.237 to 26.756 | 39.39 to 64.19 | 19.027, 18.742, 18.842 | 36.40, 37.06, 37.68 | 22.4 to 23.5 / 24.4, 24.1, 25.3 |
| `20261126T164037Z` | Wayland | pane | CPU, subsurface | 9+3 | **regression** (run 4: 99th 45.65 against 40.16, root renders 24.8 against 24.7) | 21.069 to 22.756 | 38.39 to 40.16 | 21.461, 20.250, 20.027 | 45.65, 38.15, 37.17 | 22.7 to 23.6 / 24.8, 23.6, 24.4 |
| `20261126T165047Z` | X11 | dock | GPU, window | 9+3 | **regression** (99th, run 5: 21.99 against 20.46) | 11.681 to 12.027 | 19.89 to 20.46 | 9.133, 10.572, 9.592 | 20.20, 21.99, 20.31 | 25.3 to 25.9 / 49.2, 49.2, 48.5 |
| `20261126T170056Z` | X11 | pane | GPU, window | 9+3 | no regression | 11.487 to 13.677 | 20.12 to 28.85 | 11.226, 10.897, 11.849 | 20.80, 21.49, 21.69 | 25.0 to 25.7 / 48.0, 48.2, 48.3 |
| `20261126T173228Z` | X11 | dock | CPU, window | 9+3 | **regression** (99th, run 8: 21.05 against 20.70) | 11.656 to 12.346 | 20.06 to 20.70 | 11.032, 9.970, 10.650 | 20.27, 21.05, 20.61 | 25.5 to 26.0 / 47.6, 48.2, 48.0 |
| `20261126T174236Z` | X11 | pane | CPU, window | 9+3 | **regression** (99th, runs 6 and 12: 22.51 and 21.90 against 21.10) | 11.506 to 12.296 | 19.81 to 21.10 | 11.038, 10.714, 11.191 | 20.65, 22.51, 21.90 | 25.2 to 25.7 / 47.3, 47.9, 47.4 |

- Every run played the video (732 to 798 frames), every Wayland run of a path was composed in the subsurface with no reason, and no run had a problem. A campaign cut short by the end of a session (`20261126T171141Z-interrupted`, five runs) was discarded and run again in full; its throwaway home was removed.
- **What the flags weigh.** Every path median on Wayland lies inside the control range or 0.12 ms above it, and the CPU path's medians drop by 2 to 3 ms in the dock. The rule compares each of three runs with the largest of nine controls, so with no effect at all one of the three path runs holds the largest of twelve values with probability 3/12 per statistic; across the median, the 99th percentile and the root renders, a campaign of an unchanged build is flagged often. The flags here are of that size, except the CPU pane run 4 (99th 45.65 ms, one run of three).
- **The root renders left over.** On Wayland a path run renders the root view about one time per second more than its controls. The fixture page wrote its frame count into its title every 500 ms, and only a displayed tab redraws its title chip: with the title written every 10 s (`scripts/latency-ab/video.html` now does so), a three-plus-three GPU dock probe, `20261126T175305Z`, measured 23.2 to 23.6 against 22.6 to 23.4, under its ceiling of 24.6, so the title explains about half of the gap. Its 99th percentiles (39.11, 43.66, 39.11 against at most 38.83 ms over three controls) flag it as well.
- **On X11** the window draws the page, as designed (no subsurface there), at 47.3 to 49.2 root renders per second against 25.0 to 26.0; the root-render rule does not judge X11.
- **Open for Arthur.** (1) Whether a single run above the largest of nine controls should keep deciding, or a rule with a known false-positive rate (for example the pooled bootstrap interval, reported for information today) should replace it before the next campaign. (2) A campaign on an idle desktop, which the headless pacing cannot replace, decides the GPU tail left open by the second round. (3) Disabling a path by default is not done, since both are flagged and no page can stay undisplayed. Arthur chose the rule change the same evening (version 2.5); the fourth round below applies it.
- Results are local evidence under `target/latency-ab/`; no unit test asserts a duration for this measurement, and `scripts/check-test-wallclock.sh` passes.

Second round results follow.

**The CPU path still regresses terminal latency on a native Wayland window, in the 99th percentile; the GPU path no longer regresses in the quiet campaign, and its tail on the desktop is not settled.** With delegated compositing (US-058 to US-062), a page on the GPU path is composed by the compositor and the window renders its root view at the control arm's rate while the video plays (45.7 to 46.2 per second against 43.8 to 45.0 on the desktop; 23.9 to 24.0 against 22.6 to 23.7 in headless GNOME), where it rendered 64 to 68 times per second this morning. The CPU path is still drawn by the window, which redraws for every page frame, and the redraw arm shows that redraw alone regresses. The criterion "the affected path is disabled by default" is not met: the CPU path is the fallback when the GPU path is unavailable and pages always show, so disabling it is Arthur's decision (Open Questions), as is composing CPU frames in the subsurface through `wl_shm`, which no story covers. `browser.gpu_presentation` keeps its default, on.

Second round, 2026-11-26 afternoon, with this epic's changes: the same method, now with the `redraw` arm and the `composition` and `root_renders_per_second` fields. Five campaigns ran in GNOME Shell 51.1 headless (its own D-Bus session, a 1600x1000 virtual monitor, XWayland on demand), out of reach of the desktop in use; its frame pacing raises every latency about sevenfold, so they compare arms within a campaign only. The decisive GPU campaign was run again on the desktop.

| Campaign | Session | Window | Arm | Decision | Control medians (ms) | Control 99th (ms) | Arm medians (ms) | Arm 99th (ms) | Root renders per s, control / arm |
|---|---|---|---|---|---|---|---|---|---|
| `20261126T132129Z` | headless | Wayland | GPU, subsurface | no regression | 20.646 to 22.793 | 38.48 to 42.11 | 21.065, 22.615, 21.569 | 37.99, 38.46, 40.10 | 22.6 to 23.7 / 23.9 to 24.0 |
| `20261126T133143Z` | headless | Wayland | CPU, window | **regression** (99th, runs 7 and 9) | 21.567 to 25.953 | 38.81 to 45.53 | 23.331, 24.497, 23.048 | 41.18, 48.14, 47.18 | 22.7 to 23.4 / 33.6 to 35.9 |
| `20261126T134202Z` | headless | Wayland | redraw, no browser | **regression** (median, runs 1 and 11) | 20.570 to 24.492 | 39.02 to 46.19 | 25.413, 21.540, 25.474 | 42.54, 43.53, 45.02 | 22.5 to 23.2 / 34.3 to 35.5 |
| `20261126T135206Z` | headless | X11 | GPU, window | no regression | 11.597 to 12.927 | 20.16 to 24.12 | 11.036, 12.022, 10.382 | 22.69, 23.17, 20.92 | 25.5 to 27.1 / 48.1 to 49.2 |
| `20261126T140226Z` | headless | X11 | CPU, window | **regression** (99th, run 4: 22.53 against 21.96) | 11.943 to 12.721 | 20.36 to 21.96 | 11.015, 10.524, 11.049 | 22.53, 21.79, 21.26 | 25.1 to 26.1 / 47.9 to 48.3 |
| `20261126T141319Z` | desktop | Wayland | GPU, subsurface | invalid: control run 2 at 14.487 ms, the desktop in use | 3.480 to 14.487 | 4.72 to 40.08 | 3.673, 3.412, 4.002 | 38.31, 5.66, 9.28 | 30.0 to 44.9 / 37.1 to 45.9 |
| `20261126T142343Z` | desktop | Wayland | GPU, subsurface | no regression, only because control run 1 (99th 22.45 ms) lifted the reference; the other eight controls reach at most 13.33 ms and seven at most 8.67 ms, under two of the three GPU runs | 3.491 to 3.844 | 4.55 to 22.45 | 3.613, 3.039, 3.042 | 9.61, 10.13, 4.70 | 43.8 to 45.0 / 45.7 to 46.2 |

- Every GPU run on a native Wayland window ended composed in the subsurface, every run played the video (736 to 797 frames), and no run had a problem other than the two outliers named. The X11 CPU regression is 0.57 ms over the largest control 99th percentile in one run of three; the X11 window never regressed on the desktop this morning.
- The desktop GPU tail is not settled: the medians drop by 0.40 ms (bootstrap 95 % interval 0.36 to 0.44 ms) and the window no longer redraws for page frames, but two 99th percentiles sit above the quiet controls. A campaign on an idle desktop decides it.
- Results are local evidence under `target/latency-ab/`; no unit test asserts a duration for this measurement.

First round, 2026-11-26 morning, before delegated compositing:

**The GPU path regresses terminal latency on a native Wayland window, in the 99th percentile** (6.57 to 8.29 ms against at most 5.27 ms with no page displayed), while its median drops (3.03 to 3.08 ms against 3.48 to 3.54 ms). The CPU path's tail is worse on the same window (7.19 to 16.60 ms). Neither path regresses on an X11 window. The criterion "the affected path is disabled by default" cannot be met as written, because both displayed paths pay the cost and pages always show (2026-11-25): on 2026-11-26 Arthur chose to remove the cause rather than pick a path, so this story is blocked on the proposal below, and `browser.gpu_presentation` keeps its default, on.

Method: `scripts/latency-ab.sh` (`bench/README.md`, "Browser latency A/B"), now with `--path gpu|cpu` and `--x11`; debug build at `f66fe31e` plus this epic's uncommitted changes, GNOME on Wayland, NVIDIA; nine control runs and three runs of the path per campaign, rule written into `rule.json` before each first run; each run 315 keystrokes; results are local evidence under `target/latency-ab/`.

| Campaign | Window | Path | Decision | Control medians (ms) | Control 99th (ms) | Path medians (ms) | Path 99th (ms) |
|---|---|---|---|---|---|---|---|
| `20261126T110237Z` | Wayland | GPU | invalid: control run 3 at 5.673 ms, over 1.5 times its arm | 3.505 to 5.673 | 4.62 to 12.39 | 3.275, 3.045, 3.072 | 7.14, 6.80, 6.81 |
| `20261126T114357Z` | Wayland | GPU | **regression** (99th percentile, all three runs) | 3.480 to 3.535 | 4.71 to 5.27 | 3.082, 3.031, 3.077 | 7.10, 6.57, 8.29 |
| `20261126T111251Z` | Wayland | CPU | no regression, only because control run 6 (99th 21.65 ms) lifted the reference; the other eight reach at most 5.69 ms | 3.510 to 4.418 | 4.95 to 21.65 | 3.040, 3.293, 3.016 | 9.41, 16.60, 7.19 |
| `20261126T115414Z` | Wayland | CPU | invalid: runs 11 and 12 at 23.454 and 20.531 ms, the desktop in use | 3.451 to 20.531 | 4.44 to 39.65 | 3.018, 3.000, 23.454 | 8.09, 5.93, 40.05 |
| `20261126T112257Z` | X11 | GPU | no regression | 6.235 to 7.304 | 9.44 to 10.65 | 5.129, 5.154, 5.132 | 9.42, 10.15, 9.92 |
| `20261126T113304Z` | X11 | CPU | no regression | 6.741 to 7.170 | 10.10 to 10.82 | 4.919, 5.076, 4.960 | 9.20, 10.56, 9.66 |

- Every run of the path played the video (735 to 754 frames decoded) and the window received 736 to 1490 frames; every GPU run ended on the GPU path. The window renders its root view 64 to 68 times per second while the page plays on Wayland, against 44 to 45 in the control arm: the cost EP-001's diagnostic campaign attributed to redrawing the whole window, not to the transport.
- No unit test asserts a duration for this measurement; `scripts/check-test-wallclock.sh` passes.

#### Underlay revision

Written 2026-11-26 at Arthur's request after the second A/B round, and approved the same day: it became US-063 to US-065. The overlay of US-058 to US-060 removed the window's redraw for a GPU page in the dock only. A page on the CPU path is still drawn by the window, a page in a pane stays there because no subsurface can be clipped to rounded corners, and a menu over a composed page moves it back into the window for every frame the menu stays open.

- **One invariant.** The window never redraws for a page's frames, whatever the transport (dmabuf or shared memory), the container (dock or pane) or what Paneflow draws above it. The A/B measures that invariant directly, through the window's root renders per second (US-065).
- **Below, not above.** The page's subsurface is placed below the window's surface and the window punches the page area to transparent pixels, the underlay Android's `SurfaceView` uses by default and Chromium's overlay processor uses for video on ChromeOS. Everything Paneflow draws there, menus, tooltips, focus rings and the pane card's corners, is in the window's surface above the page, so it needs no promotion or demotion and clips the page for free. GPUI already provides what it needs: with a transparent background it declares no opaque region (`vendor/gpui_linux/src/linux/wayland/window.rs`, `update_window`) and presents with premultiplied alpha (`vendor/gpui_wgpu/src/wgpu_renderer.rs`). The Linux shell is opaque by default, so while a page is composed below it the window takes a transparent surface and paints its shell opaque itself, as `linux_chrome_material` already does. The only renderer change is the punch primitive, an extension of the US-031 seam.
- **Shared memory too.** The CPU path's three shared-memory slots, already released explicitly by the window, become `wl_shm` buffers in the same presenter, as Firefox and Chromium hand software frames to a Wayland compositor.
- **What stays.** The overlay of US-058 to US-060 remains the fallback where the underlay cannot work (no premultiplied alpha mode, a blur region that cannot exclude the page), and X11 keeps the atlas path. macOS (`CALayer` below a transparent hole) and Windows (a DirectComposition visual below the window's) take the same structure in EP-007 and EP-013.
- **Risks to prove.** The compositor blends the whole window against the page below, and the shell painted opaque on a transparent surface must look exactly as the opaque shell does; the punched area and the subsurface must cover the same device pixels at fractional scales; a blurred window must not blur the page.

#### Delegated compositing on Wayland

Written 2026-11-26 at Arthur's request, before any implementation, and approved the same day: it became US-058 to US-062, and US-035 now depends on them. The criterion of US-035 is unchanged; it is met by removing the cause, not by choosing a path. The page's frames stop waking GPUI: on a native Wayland window each displayed tab gets its own `wl_subsurface`, the compositor composes Chromium's dmabuf directly, and the window redraws only when its own content changes, as Chromium and Firefox do for video. The measured cause disappears for both paths; the X11 window, which does not regress, keeps the atlas path.

- **The surface.** GPUI's Wayland window exposes its `wl_surface` and `wl_display` (`raw-window-handle`, libwayland through `wayland-backend`'s `client_system`), so `src-app` opens a second event queue on the same display and creates, per displayed tab, a subsurface of the window's surface, desynchronized, with an empty input region (input keeps reaching GPUI) and a `wp_viewport` (buffer in device pixels, destination in logical pixels, so fractional scales stay sharp). No change to `vendor/gpui_linux`.
- **The buffers.** Each slot of the host's pool becomes one `wl_buffer` through `zwp_linux_dmabuf_v1` (fourcc, modifier and plane layout from `GpuSurface`), created once per pool generation. A frame is `attach`, `damage_buffer`, `commit` on the subsurface, done by a presenter thread that owns the queue; the slot returns to the host on `wl_buffer.release`. The GPUI main thread takes no part in a frame.
- **Placement.** The page element's prepaint publishes its bounds and visibility; the presenter applies `set_position` (applied on the window's next commit, which a layout change makes anyway) and the viewport destination. A hidden tab attaches no buffer.
- **What draws above the page.** A subsurface above the window hides GPUI's menus, dialogs, tooltips and site information panel where they cross the page. The seam therefore reports, per frame, whether any primitive drawn after the page's sprite intersects its bounds (an extension of the US-031 seam in `vendor/gpui_wgpu`, which therefore needs Arthur's approval for that file); while one does, the tab is drawn through the atlas as today and the subsurface is unmapped. Overlay promotion as Chromium's overlay processor does it: the subsurface is an optimization the window may decline frame by frame, never a second source of truth for what is visible.
- **Capability.** The compositor's dmabuf feedback must list the pool's fourcc and modifier, or the host is asked for a modifier from the feedback; without either, the tab stays on the atlas path with that reason, through the presentation state of US-034. Rounded corners of a pane cannot clip a subsurface, so a page in a rounded container keeps the atlas path or the container gives up its corners there (a DESIGN.md decision).
- **Proof.** The A/B of US-035 on a native Wayland window must show no regression on both paths and root renders while the page plays back at the control arm's rate; a scene test proves a menu over the page demotes the tab and its closing promotes it again; a test with a compositor that refuses the modifier proves the fallback. macOS (`CALayer` with an `IOSurface`, EP-007) and Windows (DirectComposition with a shared D3D11 texture, EP-013) have the same structure, so the presenter's interface is platform-neutral and only its backends differ.

---

### EP-006: Runtime delivery

The engine as a separately downloaded, verified and updated component, with the Linux sandbox policy applied. Building and publishing the engine, and its license audit, moved to EP-010 in 2.23.

**Definition of Done:** on Linux, a fresh install with no runtime shows the install prompt, downloads the runtime for its target, verifies its minisign signature, starts the host from the Paneflow home, later replaces it with a newer runtime while the application version is unchanged, and rolls back when the new host fails its handshake; a tampered archive is refused.

#### US-037: Install the runtime on first use
**Description:** As a user, I want one clear prompt that tells me the size and installs the browser engine so that nothing executable is fetched behind my back.

**Priority:** P0
**Dependencies:** Blocked by US-036, US-024, US-021

**Acceptance Criteria:**
- [x] Given no runtime installed, when a browser tab is opened, then a prompt states what will be downloaded, its size in megabytes and its source, and nothing is downloaded before the user confirms.
- [x] Given confirmation, when the download completes, then the archive is verified with `paneflow-minisign` against the release key before any file is unpacked.
- [x] Given a verified archive, when it is unpacked, then it lands in a versioned directory under the Paneflow home and becomes current through an atomic rename.
- [x] Given an archive whose signature does not verify, when verification fails, then nothing is unpacked, the partial file is deleted and the prompt shows the failure.
- [x] Given the network unavailable or the download cancelled, when the prompt is shown again, then it offers to retry and no partial runtime is used.
- [x] Given the download and unpack, when they run, then they run off the GPUI main thread.
- [x] Given no runtime installed, when a browser tool is called, then its error names `paneflow browser install`; that command calls `browser.install`, which shows this story's prompt in the window, and nothing is downloaded before the human confirms there.

#### US-038: Update the runtime independently and roll back
**Description:** As a user, I want engine security fixes without waiting for an application release, and a working browser if an update is bad.

**Priority:** P0
**Dependencies:** Blocked by US-037

**Acceptance Criteria:**
- [x] Given a newer runtime published whose manifest speaks the application's protocol version, when the update check runs, then it is downloaded, verified and staged while the current host keeps running.
- [x] Given a staged runtime, when the host next starts, then the new version is used and the previous one is kept until the new host completes a handshake.
- [x] Given a new host that fails its handshake, when the failure is observed, then the previous runtime becomes current again and the failure is reported once.
- [x] Given a newer runtime whose manifest does not speak the application's protocol version, when the check runs, then it is skipped.
- [x] Given an application update that needs a newer runtime, when a browser tab is opened, then the install prompt of US-037 is shown for that runtime.
- [x] Given the update check fails or the download is interrupted, when the host next starts, then the current runtime is used unchanged and no partial runtime is staged.

#### US-039: Apply the Linux sandbox verdict
**Description:** As a user, I want the browser to refuse to run unsandboxed and to tell me how to fix it.

**Priority:** P0
**Dependencies:** Blocked by US-037, US-006, US-021

**Acceptance Criteria:**
- [x] Given a system where the sandbox starts, when the host starts, then every renderer process is sandboxed and `paneflow browser status` says so.
- [x] Given a system where the sandbox cannot start, when a browser tab is opened, then the host does not start and the tab shows the reason and the remedy recorded in the report of US-006.
- [x] Given any release build, when the host's command line is inspected in a test, then it carries no flag that disables the sandbox.
- [x] Given the `.deb` and `.rpm` packages, when the remedy of US-006 is a file a package can install, then the packages install it and the row of US-006 is re-run and recorded.

#### US-041: Document the boundary
**Description:** As a contributor, I want the engine boundary written where agents and humans read it so that nobody links Chromium into the app by accident.

**Priority:** P1
**Dependencies:** Blocked by US-038

**Acceptance Criteria:**
- [x] Given `ARCHITECTURE.md`, when it is read, then a section describes the host process, the private protocol, the two presentation paths, internal CDP and the runtime's delivery.
- [x] Given `AGENTS.md`, when its boundaries section is read, then it states that the web engine lives only in `crates/paneflow-browser-host`, how to fetch CEF, and the host crate's own gates.
- [x] Given `CHANGELOG.md`, when the unreleased section is read, then it describes the browser, the runtime download and the `browser` right in user terms.
- [x] Given the documents, when they are searched, then none names a path under `tasks/` as a source without stating it is local evidence.
- [x] Given a platform whose validation epic is not `DONE`, when the documents describe the browser there, then they say the behavior is not yet validated on that platform.

#### EP-006 review

Reviewed 2026-11-30, tier deep (signature verification, untrusted downloads, deletion under the Paneflow home), in a fresh session, on the uncommitted tree over `f06d5cff`; US-036 and US-040 files were read only where US-037 depends on them. One independent read-only security and correctness review was run; each of its findings was checked against the code before being kept.

Four defects were found and fixed, each with a regression test that fails on the code before the fix:

- **A reinstall over a broken runtime deleted itself** (`crates/paneflow-browser-runtime/src/store.rs`, `add_version`). When `state.json` named a version whose directory was damaged, the install prompt offered that same version; the fresh copy was renamed into place and then removed as "the version it replaced", so the prompt said Installed while the store named a missing directory, and every retry downloaded the archive again. Fixed: a replaced version equal to the new one is kept, and the previous and staged versions the state drops are deleted too. Test: `reinstalling_the_same_version_over_a_broken_runtime_keeps_the_new_copy`.
- **A failed state write in `prepare_launch` launched a staged runtime the store did not record** (`store.rs`). The unconfirmed version was deleted before `state.json` was written, and a write error was only logged, so `confirm` and `roll_back`, which re-read the file, did nothing and a failing update was retried on every start. Fixed: the state is written first, a discarded version is deleted only after the write, and a failed write starts the recorded current runtime unchanged. Test: `a_staged_runtime_that_cannot_be_recorded_leaves_the_current_one_starting`.
- **The release feed read one page of 50 releases** (`feed.rs`). Application releases share the repository (about ten a month since June 2026), so once 50 of them followed the last runtime release, new installs would have read "no browser runtime is published yet" and updates would have stopped without a word. Fixed: 100 releases per page, up to ten pages, stopping at an empty or failing page or once ten candidates are found. Test: `a_runtime_release_past_the_first_page_of_the_feed_is_still_offered`.
- **Only one waiting tab left the install prompt** (`src-app/src/browser/install.rs`, `browser_runtime.rs`). The first tab to see the installed phase reset it to idle, so every other tab waiting on the prompt (several restored tabs after an application update, a pane and the dock) stopped watching and stayed on "looking up" with no button; a tab that started watching while the offer was shown never noticed the install at all. Fixed: the installed phase stays until a new look-up, and a tab keeps watching while it shows the prompt, redrawing only when the phase changes. Test: `every_tab_waiting_for_the_engine_leaves_the_prompt_once_it_is_installed`; `the_prompt_in_the_tab_offers_install_then_cancel_then_retry` renders the real view and checks the action it draws in each phase.

Criterion evidence, from the entry points:

- **US-037.** A browser tab with no runtime: `BrowserView::open` → `Control::open_surface` → `require_installed` returns `not_installed` → `watch_install` looks up the signed feed off the main thread and the tab renders `render_install` (size in MB, source, CEF version; Install button), proven by the two `install.rs` view tests and `install_copy` tests. Install → `Installer::install`: download, `paneflow-minisign` verification of the archive and the SHA-256 from the signed index, then unpack into a fresh staging directory and an atomic rename into `versions/<version>`, then `state.json` replaced atomically (`the_window_downloads_verifies_and_installs_a_runtime_over_http` through the real `HttpFetch` over loopback; `a_verified_archive_lands_in_a_versioned_directory_and_becomes_current`). A tampered or foreign-key archive is refused, nothing unpacked, the partial deleted, the prompt shows it (`a_tampered_download_is_refused_and_the_prompt_says_so`, `a_tampered_archive_is_refused_before_anything_is_unpacked`, `an_archive_signed_by_another_key_is_refused`). Cancel and network loss are retryable with no partial runtime (`a_cancelled_download_leaves_no_partial_runtime`, `an_interrupted_download_is_retryable_and_uses_no_partial_runtime`, `an_unreachable_feed_offers_a_retry`). The work runs on `browser-runtime-lookup` and `browser-runtime-install` threads and `smol::unblock`. A browser tool's error names `paneflow browser install`, and `browser.install` shows the prompt and downloads nothing (`a_missing_runtime_names_the_install_command_and_install_shows_the_prompt`, `no_installed_runtime_names_the_install_command`).
- **US-038.** `start_update_checks` runs a daily `check_for_update` from the first browser use; it stages a newer runtime that speaks the protocol while the current one stays (`a_newer_runtime_is_staged_while_the_current_one_keeps_running`), skips one that does not (`a_newer_runtime_that_does_not_speak_this_protocol_is_skipped`) and leaves the current runtime unchanged on a failed check or download (`a_failed_update_check_leaves_the_current_runtime_unchanged`). The supervisor's `start_runtime` launches a staged runtime as a trial and keeps the previous one until the handshake, then confirms or rolls back, reports the failure once (`RuntimeRolledBack` → control broadcast → router → toast) and never stages that version again; proven with real hosts in `a_staged_runtime_that_fails_its_handshake_rolls_back_and_the_previous_one_serves_the_tab` and `a_staged_runtime_that_completes_its_handshake_replaces_the_previous_one`. A runtime that speaks an older protocol reads as needing an update, so the prompt of US-037 offers the newer one (`an_application_that_needs_a_newer_protocol_sees_the_runtime_as_needing_an_update`).
- **US-039.** `every_renderer_is_sandboxed_and_no_process_carries_a_sandbox_off_switch` (host suite) opens two pages, reads every renderer's seccomp mode and PID namespace from `/proc` and every process's command line; `browser.status` reports `sandbox` and `sandbox_detail` from the same report. The host's preflight refuses with `SandboxUnavailable` before CEF starts, and the tab shows the reason and the remedy once (`a_system_without_the_sandbox_refuses_to_start_the_engine_and_names_the_remedy`). The row of US-006 was re-run on 2026-11-29 in an Ubuntu 24.04.5 virtual machine (kernel 6.8.0-147, `kernel.apparmor_restrict_unprivileged_userns=1`) with a `.deb` carrying the real `postinst`, `postrm` and `packaging/apparmor/paneflow-browser-host`: without the package the host refused with the AppArmor reason and remedy and started no Chromium; after `dpkg -i` the profile was installed and loaded and the `runtime_archive` test passed with every renderer sandboxed; after `dpkg -r` the profile was gone and unloaded (local evidence `tasks/evidence/agents-browser/us039/`, `NOTES.md` "EP-006"). The `.rpm` does not carry the profile: no RPM distribution of the US-006 survey restricts user namespaces, so the remedy does not apply there.
- **US-041.** `ARCHITECTURE.md` "The browser and its engine" covers the host process, the private protocol, both presentation paths, internal CDP and runtime delivery; `AGENTS.md` names the host crate as the only CEF crate, `scripts/fetch-cef.sh` and the host gates; `CHANGELOG.md` describes the browser, the download and the `browser` right in user terms; no new reference to `tasks/`; macOS and Windows are stated as not validated.

Non-blocking findings left open:

- The client decides whether a failed trial start is the runtime's fault from what the new host reports: a spawn error, a start deadline missed on a loaded machine or an unwritable profile directory (reported as `EngineFailed`) rolls back and rejects a good runtime until a newer one ships, and a new host that wrongly answers `SandboxUnavailable` or `ProfileRootLocked` is never rolled back. Both directions keep a working browser or a stated refusal; a sharper rule (try the previous runtime once on a trial environment refusal) is a design change for a later story.
- `Engine::status` walks `/proc` for the sandbox report on every `browser.open`, not only for `browser.status`.
- No minimum runtime version is embedded, so a first install or a repair accepts any signed version the feed lists; exploiting it needs control of the GitHub releases, not the network.
- The `.deb` AppArmor profile grants `userns` to any binary at `~/.paneflow*/browser/runtime/versions/*/paneflow-browser-host`, a path the user owns. This is remedy 1 of US-006 as recorded and is the price of a runtime under the home.

Gates after the last change: `cargo fmt --check`, workspace clippy with `-D warnings`, `cargo nextest run --workspace --locked --profile ci` (6377 passed), `check-test-wallclock.sh`, `check-helper-sizes.sh`; the host crate's fmt, clippy and nextest (104 passed; its `runtime_archive` test needs a built archive and skips without one, as in CI's host job); `cargo deny check advisories licenses sources`; `check-workflows.sh`; `test-ci-scripts.sh` (226 cases); `zizmor` offline, no finding. Not run: the online zizmor audits (no `GH_TOKEN`). Not observed: the prompt drawn on screen and a person clicking Install in a running window, since GPUI exposes no accessibility tree to drive it here; the view tests render the real view in a GPUI test window instead. All four stories are certified DONE and EP-006 is DONE.

---

### EP-010: The engine built from source and the first runtime release

The CEF distribution the runtime ships, built by Paneflow from the pinned CEF commit without UnRAR or fft2d (TD-18). Its license verdict is checked against what is built, its provenance is attested, its pin follows CEF's stable releases, and the first signed runtime release is published for Linux. The macOS and Windows distributions compile the same components; extending this build to them is an open question to settle before EP-007 for macOS and before EP-013 for Windows.

**Definition of Done:** on both Linux targets, the CEF workflow builds the pinned commit in a container pinned by digest on an ephemeral Scaleway instance that it deletes afterwards, and publishes a minimal distribution with a provenance attestation; neither `//third_party/unrar` nor `//third_party/fft2d` is in the build graph of `//cef:libcef`, and no symbol of either is in `libcef.so`; `native/cef/manifest.toml` pins that distribution and `native/cef/license-audit.toml` says `compatible`; a runtime release is published with its `.minisig`; a newer CEF stable opens a pull request that bumps the pin.

#### US-066: Build CEF from source for both Linux targets
**Description:** As a maintainer, I want the CEF distribution built by Paneflow's own workflow so that the runtime ships only components whose licenses allow it.

**Priority:** P0
**Dependencies:** Blocked by US-001, US-009

**Acceptance Criteria:**
- [x] Given the CEF commit pinned in `native/cef/manifest.toml` and the GN arguments and patches tracked under `native/cef/`, when the CEF workflow runs, then it builds a minimal distribution for `x86_64-unknown-linux-gnu` and `aarch64-unknown-linux-gnu` in a container pinned by digest on an ephemeral Scaleway instance, with CEF's official Linux arguments plus `safe_browsing_use_unrar=false`.
- [x] Given a build job that succeeds, fails, times out or is cancelled, when the workflow ends, then the Scaleway instance and its volumes are deleted, and an instance a previous run left behind is deleted by the next run.
- [x] Given a tracked patch that no longer applies, when the workflow runs, then it fails before compiling and names the patch.
- [x] Given the built `libcef.so`, when the workflow checks `gn desc //cef:libcef deps --all` and the library's symbol table, then neither `//third_party/unrar` nor `//third_party/fft2d` appears in either, and a build where one does fails before the distribution is published.
- [x] Given the published distribution, when `scripts/fetch-cef.sh` runs, then it places that distribution after checking the SHA-256 pinned in the manifest, and the host suite and the `runtime_archive` test pass against it with every renderer sandboxed.
- [x] Given the workflow, when it is triggered, then it builds only on its schedule or on a manual dispatch from the default branch, never on a pull request, so no fork's code reaches the instance.

#### US-067: Judge the license verdict by what is built
**Description:** As a maintainer, I want the audit to flag only the components the engine contains, while the notices keep every component Chromium lists.

**Priority:** P0
**Dependencies:** Blocked by US-066

**Acceptance Criteria:**
- [x] Given a build, when the CEF workflow publishes it, then the list of source directories in the build graph of `//cef:libcef` is published beside the distribution.
- [x] Given the distribution's `CREDITS.html` and that list, when `scripts/cef-license-audit.py` runs, then `native/cef/THIRD_PARTY_NOTICES.md` keeps every listed component, and a component the classification flags counts toward the verdict only if its directory is in the list.
- [x] Given a fixture where an incompatible component is in the build graph, when the audit runs, then the verdict is `blocked` and names it; given the same component outside the graph, then the verdict ignores it and the notices still list it.
- [x] Given a build, when the workflow publishes it, then an SPDX document of the components in the build graph, written by Chromium's `tools/licenses/licenses.py`, is published beside the distribution and copied into the runtime archive's `licenses/`.

#### US-068: Attest the engine build's provenance
**Description:** As a user, I want the engine I download traceable to the commit and the workflow run that built it.

**Priority:** P0
**Dependencies:** Blocked by US-066

**Acceptance Criteria:**
- [x] Given a published distribution, when the CEF workflow finishes, then a build-provenance attestation binds its SHA-256 to the commit and the workflow run.
- [x] Given the runtime workflow, when it fetches the distribution, then it verifies that attestation against this repository's CEF workflow and fails before building the host when it does not verify.

#### US-069: Follow CEF stable releases
**Description:** As a user, I want Chromium's security fixes in the runtime without a maintainer watching CEF's releases.

**Priority:** P0
**Dependencies:** Blocked by US-066, US-067, US-068

**Acceptance Criteria:**
- [x] Given a CEF stable release newer than the pin, when the scheduled check runs, then it opens one pull request that bumps the pin and names the matching `cef` crate release, or states that none exists yet.
- [x] Given that pull request, when it is opened, then the run that opened it has built the distribution and passed the graph and symbol check and the license audit; and when the pull request's checks run, then they verify the published distribution's attestation, rerun the graph and symbol check and the license audit on it, and run the `runtime_archive` test, and a failing one blocks the merge.
- [x] Given a pull request for that version already open, when the check runs again, then no second one is opened.

#### US-040: Audit licenses and write the notices
**Description:** As a maintainer, I want the native engine's licenses checked against GPL-3.0-or-later so that the runtime is distributable.

**Priority:** P0
**Dependencies:** Blocked by US-001, US-066, US-067

**Acceptance Criteria:**
- [x] Given the pinned CEF distribution, when its license files are read, then every component license is listed in `THIRD_PARTY_NOTICES.md` with its compatibility per the FSF license list.
- [x] Given a component whose license is not GPL-compatible, when the audit finds it, then the story is `BLOCKED` and names the component.
- [x] Given the distribution's build flags, when codec support is checked, then the notices state which media codecs the runtime includes.
- [x] Given the runtime archive, when it is unpacked, then it contains the license texts its components require to accompany binaries.

#### US-036: Build and sign the runtime archive for Linux
**Description:** As a maintainer, I want the release pipeline to produce one signed runtime archive per Linux target so that users download exactly what CI built.

**Priority:** P0
**Dependencies:** Blocked by US-009, US-040, US-068

**Acceptance Criteria:**
- [x] Given a runtime release, when the workflow finishes, then one archive per Linux target exists, named with the runtime version and the target, with a `.minisig` and a `.sha256` beside it.
- [x] Given the archive, when it is unpacked, then it contains the host binary, the CEF libraries and resources it needs, and a manifest stating the runtime version, the CEF version and the protocol versions it speaks.
- [x] Given the workflow, when `scripts/check-workflows.sh` runs, then it passes and `release.yml` stays within its line limit.
- [x] Given a build whose host binary does not match the pinned CEF hash, when the workflow runs, then it fails before signing.


#### EP-010 implementation notes

Implemented 2026-12-01 on `feat/agent-browser`, proven on `main` on 2026-12-01 and 2026-12-02 (see "Proven on `main`" below), reviewed and `DONE` on 2026-12-02 (see "EP-010 review"). Local evidence: `tasks/evidence/agents-browser/ep010/` (local, untracked).

- **The build.** `.github/workflows/cef-bump.yml`, after `libghostty-bump.yml`: `resolve` (newest CEF stable from CEF's index, or a requested version, or `recipe_repin`; the full CEF commit; the `cef` crate release whose metadata names the CEF version; no run when `bot/cef-<version>` exists), `provision` (sweeps instances older than 7 hours, then one Scaleway instance from the first offer in stock and within the quota, COMPUTE3-X32C-64G in seven zones then POP2-HC-32C-64G in nine, 300 GB block volume, registered from a just-in-time runner configuration through `scripts/cef-runner.sh`; waits up to 15 minutes for the runner), `build` (one job, the pinned Ubuntu 22.04 image, `scripts/build-cef.sh` for x86_64: fetch, patch, configure, graph, compile, check, metadata, package; then for aarch64 `--from configure` on the same tree), `reap` (`scripts/cef-reaper.sh`: deletes the instance as soon as the build job ends, and deletes it and cancels the run when the job never starts within 20 minutes or passes 345 minutes), `teardown` (`if: always()`, deletes the run's instance with its volume, fails if anything survives, removes the runner registration), `assemble` (read-only: re-pins both Linux targets to the release with `built_by = "paneflow"`, re-pins the upstream macOS and Windows archives, writes the notices and requires `compatible`, moves the host onto the matching `cef` crate), `publish` (attests on a GitHub-hosted runner, publishes the `cef-<version>` pre-release, opens the pull request). aarch64 is cross-compiled on x86_64 with CEF's official ARM64 arguments.
- **Tracked recipe.** `native/cef/manifest.toml` gains `cef_commit`, `cef_branch` and a `built_by` per target (all four still `upstream` until the first bump); `native/cef/gn-defines/<target>.txt`; `native/cef/patches/series` with the spike's two fft2d patches; `native/cef/forbidden-components.tsv` (directory and symbol expression for UnRAR and fft2d).
- **The distribution** keeps CEF's own top directory name (the `cef-dll-sys` build script parses its `+`; found when a `-` name broke the host build) and is published under a name with `-` for `+`. It carries `paneflow/`: `build-graph.txt`, `credits-dirs.json` (from `scripts/cef-credits-dirs.py`, which reads the README.chromium metadata through `tools/licenses/licenses.py`), `libcef.spdx.json` and `build-info.json`; the graph and SPDX files are also release assets. `scripts/fetch-cef.sh` unpacks `paneflow/` and refuses a `built_by = "paneflow"` archive without it; `scripts/build-browser-runtime.sh` copies the SPDX document into `licenses/`.
- **The audit** (`scripts/cef-license-audit.py`) takes `--graph` (repeatable, union) and `--credits-dirs`; a flagged component with no recorded directory counts as built. `--verdict-only` writes nothing.
- **The checks of the pull request.** `.github/workflows/browser-runtime-build.yml` (reusable) verifies each Linux engine's attestation (`scripts/verify-cef-attestation.sh`: signer `cef-bump.yml`, `refs/heads/main`, `--deny-self-hosted-runners`), reruns the graph, symbol and license checks on the unpacked distribution, builds the runtime archive and runs `runtime_archive` on both targets. `run_tests.yml` calls it as `browser_runtime_linux` inside `tests_pass`, the required check, so a failure blocks the merge; while the pin is still upstream it reports the engine instead of failing. `browser-runtime.yml` calls it with `require_paneflow`, so no runtime release is built from an upstream engine.

Proven locally on the spike tree (x86_64): the patch check fails naming `drop-fft2d-build.patch` on the patched tree; the graph check passes our 3517 directories and fails the official arguments' graph naming `third_party/unrar`; the symbol check refuses Spotify's `libcef.so` (71 UnRAR symbols, `rdft2d`) and passes ours; `build-cef.sh --from graph --to package` produces the distribution with `paneflow/`; the audit on the real `CREDITS.html` (494 components, 9 flagged) says `compatible` on our graph and `blocked` naming UnRAR on the official one; with a candidate manifest pinning that archive, `fetch-cef.sh`, the release host build, `build-browser-runtime.sh` (SPDX in `licenses/`), `runtime_archive` and the host suite (104 of 104, none skipped) pass. `scripts/test-ci-scripts.sh` gains 38 cases (patch series, graph and symbol check, audit fixture, manifest re-pin, attestation verification with a stub `gh`, instance deletion and sweep with a stub `scw`, build refusals).

Proven on `main`:

- **Build, US-066 criterion 1.** Run 46706472398 (dispatch, `recipe_repin`, commit `6c1541ca`) built x86_64 then aarch64 in the pinned Ubuntu 22.04 image on one COMPUTE3-X32C-64G in fr-par-1, job 142857321891, about 2 h 20.
- **Deletion, US-066 criterion 2.** In that run `reap` deleted the instance when the build ended and `teardown` printed "no instance, volume or IP of run-46706472398-1 is left in fr-par-2 fr-par-1 nl-ams-1 nl-ams-2 it-mil-1". The failed runs were cleaned the same way: 46696207782 (compile failure, deleted by `reap` within a minute), 46899743766 (no stock: the five attempts and their IPv4s deleted, teardown green). The sweep of instances a previous run left runs at every `provision`; its deletion is proven through the real CLI against the fake API (`scripts/test-ci-scripts.sh`, "the sweep deletes what a previous run left behind").
- **Distribution, US-066 criterion 5.** #177 pinned it with `built_by = "paneflow"`; run_tests 46889445877 on #177: `Browser host (Linux x86_64)` 104 of 104 after `fetch-cef.sh` checked the pinned SHA-256, and `Browser runtime (Linux)` ran `runtime_archive` on both targets with the sandbox.
- **Triggers, US-066 criterion 6.** `cef-bump.yml` runs on `schedule` and `workflow_dispatch` only, and `resolve` requires `refs/heads/main` (line 88).
- **Graph and SPDX, US-067 criteria 1 and 4.** The pre-release `cef-156.0.31-recipe-6c1541ca` carries `*.build-graph.txt` and `*.spdx.json` beside each archive; `paneflow-browser-runtime-0.1.0-x86_64-unknown-linux-gnu.tar.zst` holds `licenses/libcef.spdx.json`.
- **Attestation, US-068.** `publish` attested both archives; `scripts/verify-cef-attestation.sh` verified them (signer `cef-bump.yml` on `refs/heads/main`) in the provenance job of #177 and of `browser-runtime.yml` run 46899850793, before any host build.
- **Pull request, US-069 criteria 2 and 3.** #177 was opened by the run that built and checked the distribution; its checks verified the attestation, reran the graph, symbol and license checks ("9 flagged components, none in the build graph; verdict compatible") and `runtime_archive` inside `tests_pass`. Run 46736071228, a second dispatch for the same version, stopped at `resolve`: "a pull request branch for CEF 156.0.31-recipe-6c1541ca, bot/cef-156.0.31-recipe-6c1541ca, already exists: no second one is opened".
- **Newer stable, US-069 criterion 1.** CEF 158.0.6 was newer than the pinned 156.0.31. Run 46931433925 (dispatch on `main`, commit `d29aa960`, the same jobs the Monday schedule runs) resolved it, built and checked both targets on one instance, published `cef-158.0.6` and opened #185, one pull request that bumps the pin and names the matching crate release: "cef 158.0.0+158.0.6: the host's lockfile moved".
- **Notices, US-040.** `native/cef/license-audit.toml` says `compatible` on Paneflow's build graph since #177.
- **Runtime release, US-036 criterion 1.** `browser-runtime-v0.1.0` (run 46899850793): one archive per Linux target with its `.minisig` and `.sha256`, and the signed index; both signatures verify with the release key, and `runtime.json` names CEF 156.0.31 with the archive hash the manifest pins.

The `macOS aarch64 smoke build` and `Windows x86_64 libghostty check` legs were red on `main` before EP-010 reached it, in code outside this epic (program resume tests, `system_blur`); PR #180 fixed the lints of the browser code there, and the rest is left to its own owners.

#### EP-010 review

Reviewed 2026-12-02 (tier deep) at `885c0a82`. Verdict: every story `DONE`, every criterion `PASS` on CI evidence from a real entry point, no blocking finding. Gates after the last change: `scripts/test-ci-scripts.sh` (302 cases), `scripts/check-workflows.sh` and `zizmor --min-severity high` green. The macOS and Windows legs that fail on `main` fail in `app::layout_pins` tests, outside this epic.

Residual points left open, none blocking:

- **The pull request lane still accepts an upstream engine.** `browser_runtime_linux` calls the runtime build with `require_paneflow: false`, so a pull request that pins an upstream Linux archive again merges green; only the runtime release refuses it. Now that `main` pins a Paneflow build, passing `true` there would refuse it at merge time. Arthur's call.
- **The sweep spares a fresh leftover.** `provision` deletes what a previous run left only once it is seven hours old, so a dispatch right after a run whose `reap` and `teardown` both failed leaves that instance until a later run. Both jobs fail loudly when anything survives.
- **The build graph is a list of `BUILD.gn` directories**, as Chromium's own `licenses.py --gn-target` reads it. A flagged component compiled by an ancestor's `BUILD.gn` (the APSL code under `partition_alloc`, built for Apple targets only) shows as not in the graph; the symbol check covers only UnRAR and fft2d.
- **FreeType is labeled `IJG` in the notices**, because its FreeType License credits the Independent JPEG Group. Its verdict, compatible (the FSF lists the FTL as compatible with GPLv3), is right. An override in `scripts/cef-license-audit.py` would fix the label; it waits for #185 to merge, since that pull request rewrites the notices.

---

### EP-011: The runtime as system packages on Linux

On a `.deb` or `.rpm` installation, the runtime is installed by the system's package manager into a directory only root can change, and the AppArmor grant of user namespaces attaches there alone (TD-19). The tarball and the AppImage keep the runtime in the Paneflow home (TD-10).

**Definition of Done:** on Ubuntu 24.04 with `kernel.apparmor_restrict_unprivileged_userns=1`, a `.deb` installation with no runtime shows the install prompt, installs the runtime package through PackageKit after the user confirms and authenticates, starts the host from `/usr/lib/paneflow/browser-runtime/<version>/` with every renderer sandboxed, later installs a newer runtime package and rolls back to the previous one when the new host fails its handshake; a host copied anywhere under the home gets no user namespace; the profile US-039 installed is gone.

#### US-070: Package each runtime version for APT and RPM
**Description:** As a maintainer, I want every runtime release published as system packages so that a `.deb` or `.rpm` installation receives the engine through its own package manager.

**Priority:** P0
**Dependencies:** Blocked by US-036

**Acceptance Criteria:**
- [x] Given a runtime release, when the runtime workflow finishes, then for each Linux target one package per runtime version exists in both formats, named with the runtime version, plus a meta-package that depends on the newest version, published to Paneflow's APT and RPM repository and signed with that repository's key. *Proven on 2026-12-03 by `browser-runtime-v0.2.0` (runs 47139432341 and 47141519272): see the EP-011 review.*
- [x] Given a runtime package, when it is installed, then its files land root-owned under `/usr/lib/paneflow/browser-runtime/<version>/`, and they are byte for byte the files of the signed runtime archive of the same version and target; a build where one differs fails before publishing.
- [x] Given a runtime package, when it is installed on a system with AppArmor, then it installs and loads a profile granting user namespaces to `/usr/lib/paneflow/browser-runtime/*/paneflow-browser-host` only, and removing the package unloads and removes it.
- [x] Given two runtime packages of different versions, when both are installed, then neither conflicts with the other.
- [x] Given the workflow, when `scripts/check-workflows.sh` and `zizmor` run, then both pass.

#### US-071: Read the runtime from the system location
**Description:** As a user of the `.deb` or `.rpm`, I want the window to start the packaged engine so that the sandbox needs no grant on my home.

**Priority:** P0
**Dependencies:** Blocked by US-070, US-038

**Acceptance Criteria:**
- [x] Given a Paneflow installed from the `.deb` or `.rpm`, when the window resolves the runtime, then it reads the installed versions from `/usr/lib/paneflow/browser-runtime/` and starts the host from there; given the tarball or the AppImage, then it keeps the store in the Paneflow home.
- [x] Given system versions, when the window chooses one, then the current, previous, trial and rejected versions are recorded per user in the Paneflow home, and the window never writes under `/usr/lib/paneflow/`.
- [x] Given a system version whose manifest does not speak the window's protocol, or whose files are incomplete, when the window resolves the runtime, then that version is not started and the status says why, as for the home store.
- [x] Given `paneflow browser status`, when it runs, then it names the runtime's version and whether it comes from the system or from the Paneflow home.

#### US-072: Install and update the packaged runtime with the user's consent
**Description:** As a user of the `.deb` or `.rpm`, I want to install and update the engine from the window, confirming each change, without typing a package command.

**Priority:** P0
**Dependencies:** Blocked by US-071, US-037

**Acceptance Criteria:**
- [x] Given no runtime package installed, when a browser tab is opened, then the prompt of US-037 states the package, its size and its source and that the system will ask for an administrator's confirmation, and nothing is installed before the user confirms in the prompt and then in the system's authentication dialog.
- [x] Given confirmation, when the install runs, then it goes through PackageKit off the GPUI main thread, the prompt shows its progress, and a refusal, a cancellation or a failure leaves no runtime half-installed and offers to retry.
- [x] Given a system without PackageKit, when the prompt is shown, then it names the exact `apt` or `dnf` command that installs the runtime and watches for its installation.
- [x] Given a newer runtime package that speaks the window's protocol, when the update check runs, then the window offers the update in a prompt and installs it through PackageKit only after the user confirms; a version that does not speak the protocol is skipped.
- [x] Given an installed update, when the host next starts, then it runs the new version as a trial; the previous version stays installed until the new host completes its handshake, and a failed handshake makes the previous version current again, reports the failure once and rejects that version, as in US-038.
- [x] Given an `apt autoremove` or `dnf autoremove` run between the update and the next host start, when it runs, then it does not remove the version the trial would fall back to.

#### US-073: Retire the AppArmor grant on the home
**Description:** As a user on Ubuntu, I want no program in my home to inherit a grant meant for the browser.

**Priority:** P0
**Dependencies:** Blocked by US-072

**Acceptance Criteria:**
- [x] Given the application's `.deb` and `.rpm`, when they are built, then neither installs an AppArmor profile; given an upgrade from a version that installed `/etc/apparmor.d/paneflow-browser-host`, when it completes, then that profile is unloaded and removed.
- [x] Given Ubuntu 24.04 with the restriction on and the runtime package installed, when a binary is copied under `~/.paneflow*/browser/runtime/versions/*/paneflow-browser-host` and run, then it cannot create a user namespace; a test proves it in the virtual machine of `scripts/sandbox-matrix.sh`.
- [x] Given the same system with the runtime package installed, when a browser tab opens, then every renderer is sandboxed; given a runtime only in the Paneflow home, then the host refuses with a remedy that names the runtime package; the row of US-006 is re-run and recorded.
- [x] Given `ARCHITECTURE.md`, `AGENTS.md` and `CHANGELOG.md`, when they are read, then they describe where the runtime lives for each install format and why.

#### US-074: Keep the caller's loader variables out of the packaged host
**Description:** As a user on Ubuntu, I want the user-namespace grant to reach only the code Paneflow ships, not a library injected when the host is started.

**Priority:** P1
**Dependencies:** Blocked by US-073

**Acceptance Criteria:**
- [x] Given the packaged host started with `LD_PRELOAD` or `LD_LIBRARY_PATH` naming a library outside its runtime directory, when it starts under its profile, then that library is not loaded in the host or any of its children; a probe on Ubuntu 24.04 proves it.
- [x] Given the profile that achieves it, when the host suite and the `runtime_archive` test run under it, then they pass with every renderer sandboxed.
- [ ] Given that AppArmor cannot achieve the first criterion for this host, when that is established, then the story is `BLOCKED` with the reason recorded, and the residual is stated in `ARCHITECTURE.md`.

#### EP-011 implementation notes

Implemented 2026-12-02 on `feat/ep011-runtime-packages`, not committed. Local evidence: `tasks/evidence/agents-browser/ep011/` (local, untracked): `probe.report` (the AppArmor design probe), `system.report` (PackageKit, the system location, loader variables, side-by-side versions, removal, the application's `postinst`), `suite.report` and `suite-lifecycle.report` (the host suite under the packaged profile), `matrix-runtime-package.md` (`scripts/sandbox-matrix.sh --suite runtime-package`). Every virtual machine is Ubuntu 24.04.5, kernel 6.8.0-147, `kernel.apparmor_restrict_unprivileged_userns=1`, PackageKit 1.2.8, polkit 124.

- **The packages (US-070).** `scripts/package-browser-runtime.sh` builds `paneflow-browser-runtime-<version>` (`.deb` through `dpkg-deb --root-owner-group`, `.rpm` through `rpmbuild`) and the meta-package `paneflow-browser-runtime`, which depends on exactly that version, from the tested archive; it re-extracts each package, compares it with the archive byte for byte (`diff -r --no-dereference`, no extra file, every file root-owned) and fails before anything reaches `--out`. Versions use `~` for `-`, so a prerelease sorts below its release. `browser-runtime-build.yml` packages each target after `runtime_archive` passes, so `browser-runtime.yml` signs the packages with the archive (`.minisig`) and uploads them to the release; `repo_publish.yml` now also runs after `browser-runtime`, accepts `browser-runtime-v<semver>` tags, keys its reprepro idempotency on the package name, and checks the published streams with `scripts/verify-published-streams.sh --runtime`. `packaging/browser-runtime/apparmor.profile.in` is rendered per version.
- **The profile (TD-19, US-074).** The probe showed that a profile which attaches to the host and grants `userns` directly lets `LD_PRELOAD` reach the granted process, because an unconfined exec that attaches to a profile does not set `AT_SECURE`. The shipped profile `paneflow-browser-runtime-<version>` grants nothing and moves the host with `Cx` into its child `sandbox`, which grants `userns` and keeps the host's children with `ix`; the host re-executes itself through `/proc/self/exe` when it starts in the launch profile (`sandbox::leave_launch_profile`, loop guard `PANEFLOW_BROWSER_HOST_REEXEC`). The transition sets `AT_SECURE`, so the loader ignores the caller's loader variables, and the launch profile refuses to map a library from the home.
- **The system store (US-071).** `Store::system` reads the versions under `/usr/lib/paneflow/browser-runtime/` and keeps `state.json` in the home; `reconcile` forgets removed versions, skips rejected ones and stages the newest usable one as a trial, and `add_version` refuses to unpack there. `src-app/src/browser_runtime.rs::system_runtime_dir` selects it when `update::install_method::detect()` reports an APT, DNF or Zypper installation (`PANEFLOW_BROWSER_SYSTEM_RUNTIME` overrides it in a debug build), and `browser_control::start` passes it to `HostConfig::for_home_with_system`. `browser.status` gained `runtime_source`, printed by `paneflow browser status`.
- **PackageKit (US-072).** `crates/paneflow-packagekit` talks to PackageKit over the system bus with `zbus` (blocking, off the render thread): `Resolve`, `GetDetails`, `InstallPackages` with `ONLY_TRUSTED`, `RemovePackages`, progress from `Percentage`, `Cancel`. The prompt names the package, its size, the repository and the administrator's confirmation; the update bar (`render_update`, under every other strip) offers a newer package and installs it only on "Install update". An update removes the versions neither in use nor new. Without PackageKit the prompt shows the exact command and polls the system store every 2 s.

Proofs:

- **US-070.** `scripts/test-ci-scripts.sh` (312 cases on Fedora, 298 in an `ubuntu:24.04` container where `dpkg-deb` exists): both formats built from the fixture archive, root-owned files under the version's directory, the meta-package's exact dependency, a profile with one `userns` inside `profile sandbox`, maintainer scripts that load and unload it, and a tampered payload refused with nothing written; `run_tests.yml` now installs `rpm` so CI runs the `.rpm` cases. In the VM the two real `.deb` versions installed side by side with both profiles loaded, and removing a package unloaded and deleted its profile (`system.report`, `matrix-runtime-package.md`). `scripts/check-workflows.sh` and `zizmor --min-severity high` pass.
- **US-071.** `crates/paneflow-browser-runtime/tests/system.rs` (8 tests: the host starts from the system location with its choice in the home, trial and rollback, a version that does not speak the protocol or is incomplete is not started and the status says why, a removed package is forgotten, no unpacking into the system store), `binary.rs::a_system_package_installation_reads_the_runtime_from_the_system_location`, `engine.rs::the_status_names_the_runtime_version_and_where_it_comes_from` and `browser_cmd.rs::status_names_the_runtime_version_and_whether_it_comes_from_the_system`. In the VM `runtime_archive` started the host from `/usr/lib/paneflow/browser-runtime/0.2.0-ep011.1/` through the system store, every renderer sandboxed, and `state.json` was written in the home.
- **US-072.** `browser_runtime.rs` tests with a fake package manager (the offer and its wording, a refused confirmation installs nothing, the command without PackageKit, a package missing from the repository, the update offered only once a version runs and never twice) and `install.rs::a_newer_packaged_engine_is_offered_in_a_bar_that_installs_only_on_request`. In the VM, against a local APT repository: PackageKit refused the install without an administrator's authorization (`NotAuthorized`, nothing installed), installed it once a polkit rule stood in for the administrator, installed 0.2.1 beside 0.2.0, `apt-get autoremove` removed neither (both marked manual), and the next update removed only the unused version. The trial and rollback with packaged versions: `runtime.rs::a_packaged_runtime_that_fails_its_handshake_rolls_back_to_the_previous_package`.
- **US-073.** The application's `.deb` assets and `.rpm` carry no profile (`test-ci-scripts.sh`). In the VM the old `/etc/apparmor.d/paneflow-browser-host`, loaded, was unloaded and removed by the new `postinst`. `scripts/sandbox-matrix.sh --suite runtime-package`: a binary copied under `~/.paneflow/browser/runtime/versions/` failed with `write failed /proc/self/uid_map: Operation not permitted`. The US-006 row re-run: from the system location every renderer sandboxed; from the home the host refused with the remedy naming `paneflow-browser-runtime`.
- **US-074.** In the VM, with `LD_PRELOAD` and `LD_LIBRARY_PATH` naming libraries in the home (one of them a fake `libcef.so`), `runtime_archive` passed: all 10 processes of the host ran in `paneflow-browser-runtime-0.2.0-ep011.1//sandbox`, none mapped the planted library, every child started without either variable, and the planted constructor ran only in the unconfined test process and `timeout`; started directly, the host's launch profile refused to load the library. The host suite with the suite's host installed at the packaged path: `agent_control`, `devtools`, `fixtures_served`, `gpu`, `lifecycle` (after `hosts_carrying` canonicalised the binary path), `policy`, `profiles`, `sandbox`, `surface` and `runtime_archive` pass with every renderer sandboxed; the three `runtime` tests copy the host into a temporary directory, outside every profile, and are refused there as US-073 requires (they pass on Fedora, 107 of 107).

Not proven here: a `browser-runtime-v*` release publishing the packages to `pkg.paneflow.dev` (US-070 criterion 1) needs a tag push and the repository secrets; Arthur deferred it on 2026-12-03 to the first runtime release, once the whole PRD is done, and `docs/release/runbook.md` ("Browser runtime release") carries the check that proves it; the window's prompt and the desktop's authentication dialog in a real session need a person. Residuals stated in `ARCHITECTURE.md`: `aa-exec` into the child profile, and environment variables Chromium reads that are not loader variables.

#### EP-011 review

Reviewed 2026-12-03 (tier deep) on the uncommitted tree of `feat/ep011-runtime-packages` (base `8ed9d700`), merged as #187 (`e81fdc37`). Verdict: every story `DONE`, the epic `DONE`. US-070's first criterion, first left open for the first runtime release, was proven the same day once Arthur asked for the release. US-074's third criterion is conditional and its condition is not met: the first criterion is achieved.

Blocking findings, fixed:

- **The runtime `.rpm` packages were not signed (US-070, US-072).** Paneflow's RPM repository sets `gpgcheck=1` (`packaging/rpm/postinst.sh`), so dnf, and PackageKit with `ONLY_TRUSTED`, would refuse every runtime package on a `.rpm` installation; `browser-runtime.yml` only signed them with minisign. `scripts/sign-linux-packages.sh` now also takes `--files <package>...`, and `browser-runtime.yml` signs `runtime-assets/*.rpm` with the repository key before the minisign step. The `.deb` packages need no signature of their own: APT trusts them through the signed `InRelease`. Proof: `scripts/test-ci-scripts.sh` signs the fixture runtime `.rpm` with a throwaway key and checks it with `rpm --checksig` (run in an `ubuntu:24.04` container, where `rpmsign` exists).
- **An update check during a trial could remove the version the trial falls back to (US-072, criteria 5 and 6).** `package_phase` kept only the current version, so with a packaged trial running (current the new version, previous the old one, no handshake yet) a newer offer listed the previous version as unused and removed it. It now keeps current and previous. Regression test: `browser_runtime.rs::an_update_during_a_packaged_trial_keeps_the_version_the_trial_falls_back_to`, red without the fix.

**US-070, first criterion.** `browser-runtime-v0.2.0` on `e81fdc37`: `browser-runtime.yml` (run 47139432341) built, packaged, signed and published both Linux targets, and `repo_publish.yml` (run 47141519272) added `paneflow-browser-runtime-0.2.0` and the meta-package for amd64 and arm64 to `pkg.paneflow.dev`. `scripts/verify-published-streams.sh --runtime --stream apt --stream rpm browser-runtime-v0.2.0` passes from this machine. In a `fedora:43` container with the repository file the application installs (`gpgcheck=1`, `repo_gpgcheck=1`), `dnf install paneflow-browser-runtime` installed both packages, and `rpmkeys -K` reports the package's OpenPGP signature by the repository key `9809948f4433cf93dd1329449a252f0c183f2711` as `OK`; in `ubuntu:24.04` with the application's APT source, `apt-get install paneflow-browser-runtime` installed both packages, the host root-owned under `/usr/lib/paneflow/browser-runtime/0.2.0/`.

**Merge.** #187 was merged with an administrator's bypass of the required checks: `tests_pass` failed on the Windows clippy leg (`paneflow-host/src/host/resume_launch_tests.rs`) and the macOS tests (`system_blur`, `program_resume_launch`), the same failures `main` has at `8ed9d700` and `d29aa960`; `libghostty validation` failed twice on `ghostty_spawn_resize_close_stress_has_no_residual_growth`, a 5 % RSS budget that `main`'s last scheduled run passed with 110 KiB to spare. An interleaved A/B of frozen release test binaries, eight runs each, measured `main` at +163 KiB and this branch at +154 KiB: no regression.

Non-blocking finding, fixed: `repo_publish.yml` sent a manually dispatched runtime prerelease (`browser-runtime-v1.0.0-rc.1`) to `verify-published-streams.sh --runtime`, which accepts only `X.Y.Z`, so the job failed after publishing. A prerelease of either kind now gets the notice the application's prereleases get.

Gates after the last change: `cargo fmt --check` (workspace and host), `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo nextest run --workspace --locked --profile ci` (6736 passed), `scripts/check-helper-sizes.sh`, `cargo deny check advisories licenses sources`, the host crate's clippy and suite, `scripts/check-test-wallclock.sh`, `scripts/check-workflows.sh`, `zizmor --min-severity high`, `scripts/test-ci-scripts.sh` (312 cases on Fedora; the runtime cases, `.deb` and signature included, 42 in `ubuntu:24.04`). The virtual machine evidence of the implementation (`tasks/evidence/agents-browser/ep011/`, local) postdates every change to the packaging, the profile, the host and the store, and this review changed none of them.

Open, not blocking:

- **A visual pass of the prompt and the update bar in a desktop session**, with the real authentication dialog, is still to do; the behavior is proven by component tests and by PackageKit and polkit in the virtual machine.
- **Three host `runtime` tests fail on a restricted Ubuntu** because they copy the host outside every profile, as US-073 requires; they pass on Fedora.
- **A runtime downloaded into the home before a `.deb` installation stays on disk**, unused once the window reads the system location.
- **A process of the same user that starts the host controls it.** An automated security review of the commits flagged that Chromium's launcher switches (`--renderer-cmd-prefix` and the like), passed on the host's command line, run a program of the caller's choice inside the `sandbox` child profile, which grants user namespaces. Not fixed: the same caller can trace the host it started, and AppArmor never refuses an unconfined tracer, so restricting execution in the profile would close one route and leave the other. This is the limit of every profile that grants user namespaces to a program the user can start, Ubuntu's own browser profiles included, and US-074's criteria (loader variables) are met. Stated in `ARCHITECTURE.md` with the `aa-exec` residual; closing it would take a launcher the user cannot start directly, a change to TD-19 that is Arthur's call.

---

### EP-007: macOS code paths

Everything macOS needs, written by inspection and compiled by the macOS CI leg. Every criterion of this epic is proven by reading the source, by a platform-neutral unit test, or by a CI leg building, linting or packaging. No criterion here needs a Mac in hand: the behaviors are proven in EP-008. Windows code lives in EP-013, an independent track, so each platform is written and proven on its own machine.

**Definition of Done:** the macOS CI leg of `run_tests.yml` builds and lints the window, the protocol crate and the host crate for `aarch64-apple-darwin` with `-D warnings`; the runtime workflow produces a signed, notarised archive for `aarch64-apple-darwin` (a dry-run dispatch counts, see US-047); every file with a `mod tests` keeps its macOS-gated items before that module; assumption A12 is marked for `aarch64-apple-darwin`.

#### US-042: Lay out, sign and notarise the macOS runtime
**Description:** As a maintainer, I want the macOS runtime built as a signed, notarised bundle with its helper applications so that Gatekeeper and the Chromium sandbox have what they require.

**Priority:** P0
**Dependencies:** Blocked by US-036

**Acceptance Criteria:**
- [x] Given the macOS runtime archive produced by CI, when it is unpacked on the CI runner, then it contains a host application bundle with the CEF framework and the helper applications CEF requires. (`build_macos` in `browser-runtime-build.yml` builds it, unpacks it into a store and serves a sandboxed page from it: PR #189, run 47577528512, and the dry-run 47577240727.)
- [x] Given the release workflow for macOS, when it runs, then every Mach-O in the bundle is signed inside-out with the hardened runtime and the bundle is notarised by submit and poll, as `docs/release/macos-signing.md` prescribes. (`sign_macos` runs on a release and on a dry-run dispatch of `browser-runtime.yml`. Dry-run 47577240727 on 2026-12-05: 10 Mach-O signed with the Developer ID, notarization Accepted (submission 27984716-9c52-4f29-8b1e-01528e95fa6c), ticket stapled, `spctl` "Notarized Developer ID", every Mach-O verified again with the Team ID.)
- [x] Given each helper's `main`, when its source is read, then it initialises the CEF sandbox library before anything else. (`crates/paneflow-browser-host/src/helper.rs`: `Sandbox::enter()` comes first; all five helper applications run that binary.)
- [x] Given a bundle with one unsigned Mach-O, when the workflow's verification step runs, then the workflow fails. (`scripts/verify-macos-signatures.sh` ends `scripts/sign-browser-runtime-macos.sh` and runs again after stapling in `browser-runtime.yml`; `scripts/test-macos-signature-check.sh`, run by the macOS leg of `run_tests.yml`, proves that an unsigned helper or library fails it. Run on the Mac on 2026-12-05; the CI run waits on a push.)

#### US-043: Write the macOS frame transport
**Description:** As a maintainer, I want the macOS branches of both presentation paths written so that EP-008 has code to prove.

**Priority:** P0
**Dependencies:** Blocked by US-025, US-034

**Acceptance Criteria:**
- [x] Given the macOS source of the CPU path, when it is read, then the host writes frames into a shared-memory segment and the window draws them with `paint_image`, and the code outside `cfg(target_os = "macos")` is the code Linux uses.
- [x] Given the macOS source of the GPU path, when it is read, then the host copies each IOSurface frame into a pool it owns, transfers it to the window, and the window wraps it in a `CVPixelBuffer` painted with `paint_surface`. (Departure: the pool is NV12; see "EP-007 implementation notes". Also run on the Mac: `tests/gpu.rs` with `PANEFLOW_EXPECT_GPU_FRAMES=1`. The review made the window paint the surface at the frame's own bounds, clipped to the page, as the CPU path does; see "EP-007 review".)
- [x] Given the platform-neutral fallback logic, when its unit test simulates a transfer failure, then the tab state moves to the CPU path with the reason recorded. (`supervisor::tests::a_gpu_pool_that_never_reaches_the_window_moves_its_tab_to_the_cpu_path_with_the_reason` turns the failed transfer into `PresentationFallback`; `control::tests::a_fallback_the_host_reports_moves_its_tab_to_the_cpu_path_with_the_reason` records it.)
- [x] Given the macOS CI leg, when it builds the window and the host, then it passes clippy with `-D warnings`. (Both clippy commands of the leg pass on the Mac on 2026-12-05; the CI run waits on a push.)

#### US-047: Build the macOS runtime archive and its trust check
**Description:** As a macOS user, I want the downloaded runtime checked by the platform's own trust mechanism in addition to minisign.

**Priority:** P0
**Dependencies:** Blocked by US-042, US-043, US-038

**Acceptance Criteria:**
- [x] Given a dry-run of the runtime workflow, when it finishes, then a signed, notarised archive exists for `aarch64-apple-darwin` with a `.minisig` that its public key verifies. (Reworded on 2026-12-05 from "Given a runtime release": a release refuses the upstream macOS CEF until a Paneflow build is pinned, so the first macOS release belongs to EP-008, which already requires a notarised build. The dispatch of `browser-runtime.yml` runs `sign_macos` without publishing, accepts the upstream engine, and minisigns and verifies the archive with a key generated in the job and discarded, never the release key, so the archive cannot be installed. Dry-run 47577240727: the archive and its `.minisig` exist and verify; downloaded on the Mac, its bundle passes the Team ID requirement, `spctl` and `stapler validate`, and serves a sandboxed page through `tests/runtime_archive.rs`.)
- [x] Given the macOS source of the install path, when it is read, then the code signature's Team ID is compared with the one the application pins before anything is unpacked. (Departure: before anything is placed in the store. A `.tar.zst` carries no code signature, so the check reads the bundle unpacked in staging, and a refused bundle is removed with its staging directory: `crates/paneflow-browser-runtime/src/trust.rs`, `install.rs`; proven from the window's installer by `browser_runtime::tests::on_macos_a_signed_download_without_paneflow_s_code_signature_is_refused_and_nothing_is_placed`.)
- [x] Given the platform-neutral install logic (written by whichever of US-047 and US-081 lands first), when its unit test feeds an archive that passes minisign and a failing macOS check, then nothing is unpacked. (`crates/paneflow-browser-runtime/tests/install.rs::an_archive_minisign_accepts_and_the_platform_check_refuses_places_nothing`.)


#### EP-007 implementation notes

Implemented on 2026-12-05 on a Scaleway bare-metal Apple Silicon Mac (macOS 27.2, Xcode with the Metal toolchain), against the upstream CEF 156.0.31 archive that `native/cef/manifest.toml` pins for `aarch64-apple-darwin`. Nothing is committed or pushed: every CI criterion below waits on a push Arthur authorizes.

- **The bundle (US-042).** `scripts/bundle-browser-host-macos.sh` assembles `paneflow-browser-host.app`: the host in `Contents/MacOS`, the CEF framework in `Contents/Frameworks`, and the five helper applications CEF requires (`Helper`, `(Alerts)`, `(GPU)`, `(Plugin)`, `(Renderer)`), each running the new `paneflow-browser-helper` binary (`src/helper.rs`), which enters `libcef_sandbox.dylib` first, then loads the framework and calls `execute_process`. The host loads the framework dynamically (`src/engine_macos.rs`) and registers an `NSApplication` subclass that conforms to CEF's application protocols. The host's tests build the bundle themselves (`tests/common/mod.rs`), and a debug window finds it under `target/debug/browser-host-bundle/`.
- **Signing.** `scripts/sign-browser-runtime-macos.sh` signs inside-out with the hardened runtime and a secure timestamp: the framework's dylibs, the framework, each helper with its entitlements (`packaging/browser-runtime/macos/`: JIT for the host, GPU and renderer helpers; the plugin helper as Chromium ships it), then the host. `scripts/verify-macos-signatures.sh` then checks every Mach-O, found by its magic number, and the bundle as a whole, with the Team ID requirement when given. `browser-runtime.yml` gains `sign_macos` (environment `release`): sign, notarize by submit and poll with `scripts/notarize-macos.sh`, verify again after stapling, archive; `publish` needs it, and the archive's `.minisig` comes from the existing signing step. `browser-runtime-build.yml` gains `build_macos`, which builds the bundle, starts a page from an archive of it (`tests/runtime_archive.rs`) and uploads it for signing; a release refuses a macOS engine not built by Paneflow, as on Linux.
- **A signed bundle runs.** Signed ad hoc with the hardened runtime, the bundle passes the agent-control suite (12 of 12). A runtime archive built by `scripts/build-browser-runtime.sh --target aarch64-apple-darwin --bundle`, unpacked into a store, serves a page (`runtime_archive`, 1 of 1). A bundle signed ad hoc and then moved is refused by dyld ("different Team IDs"), so the archive is built from the bundle as signed, and macOS runs an unsealed bundle from a clone, which the test accepts only for an unsigned bundle.
- **The GPU path is NV12, a departure from US-043's wording.** At the pinned GPUI revision, `paint_surface` draws only `kCVPixelFormatType_420YpCbCr8BiPlanarFullRange` with a BT.601 full-range shader (`gpui_apple/src/metal_renderer.rs:1267`, `shaders.metal:953`). The host therefore converts each BGRA frame into one of three NV12 IOSurfaces it owns through VideoToolbox, with the destination matrix forced to BT.601 (the default, BT.709, measured luma 147 instead of 124 on a green page), and composes popups on a BGRA scratch buffer first (`src/gpu_macos.rs`). Chroma is subsampled 4:2:0, which can soften colored text; drawing BGRA would need a vendored macOS renderer, which TD-8 rules out. EP-008 judges it on screen.
- **The transfer.** The window checks in a per-process bootstrap service (`io.github.arthurdev44.paneflow.browser-surfaces.<pid>.<nonce>`) and passes its name to the host (`--paneflow-surface-port`); the host sends the pool's IOSurface Mach ports in one message, and the window accepts it only from the host's process ID, read from the audit trailer (`crates/paneflow-browser-proto/src/surface_port.rs`, `crates/paneflow-browser-client/src/surfaces.rs`). A pool that does not arrive within 2 s moves the tab to the CPU path with the reason.
- **The trust check (US-047).** `PlatformTrust` (`crates/paneflow-browser-runtime/src/trust.rs`) runs, on macOS, `codesign --verify --strict --deep` and then the requirement `anchor apple generic and certificate leaf[subject.OU] = "228F9H5P95"`, the Team ID the application updater already pins. It runs on the unpacked bundle in staging, after minisign and the SHA-256, before the store takes the version.
- **Results on the Mac.** Workspace `cargo clippy --all-targets -D warnings` and the host's clippy pass for `aarch64-apple-darwin`; the host's suites pass with `PANEFLOW_EXPECT_GPU_FRAMES=1` except five tests that assume Linux (two `/proc` helpers in `lifecycle`, `strace` in `profiles`) or that EP-008 owns (the select popup and the Escape key in `surface`). `cargo nextest run --workspace` fails only outside this epic: `program_resume_launch` (red on macOS in `main` already), two terminal glide tests, and the Linux libghostty bundle check.
- **The macOS CEF from source.** `scripts/build-cef.sh` accepts `--target aarch64-apple-darwin` (`native/cef/gn-defines/aarch64-apple-darwin.txt`, the same UnRAR switch and fft2d patch as Linux, the graph of `//cef:cef_framework`, Mach-O symbols in `scripts/check-cef-build-graph.sh`). Its graph holds neither UnRAR nor fft2d; the compile was still running when this epic was handed off.
- **The dry-run proves the signed archive.** A dispatch of `browser-runtime.yml` now runs `sign_macos` too (`require_paneflow_macos` is off for a dispatch, so the upstream engine is accepted), then minisigns the archive with `scripts/sign-release-assets.sh` and checks it with `scripts/verify-release-signatures.sh`, both with a key generated in the job and discarded: a dry-run never touches the release minisign key, so its archive, built on an upstream engine with UnRAR, can never be installed, and the artifact is kept one day. The step was run on the Mac against the macOS archive. The Developer ID still signs and notarizes the bundle, which the criterion requires. US-047's first criterion was reworded to that dry-run (Arthur, 2026-12-05).
- **CI proof (PR #189).** The macOS leg passes fmt, the workspace clippy, the host clippy, the ad-hoc inside-out signing of the bundle and the unsigned Mach-O refusal; its release build then fails on `terminal/element/mod.rs` (`clamped` never used), which `main` already fails on, so the leg's nextest did not run there. The dry-run of `browser-runtime.yml` (run 47577240727, dispatched from the branch after the `release` environment allowed it for that run only) signed, notarized and stapled the bundle and minisigned its archive with a throwaway key. The run also showed a pre-existing race: a host that failed to start was sometimes reported without its last stderr line (`runtime::a_staged_runtime_that_fails_its_handshake_rolls_back_and_the_previous_one_serves_the_tab` FLAKY); the supervisor now waits up to a second for stderr to close.
- **Not done here.** The macOS CEF built by Paneflow must be published and pinned before a release accepts it (Open Questions); the first macOS release belongs to EP-008.

#### EP-007 review

Reviewed 2026-12-06 (tier deep: a Mach port boundary between the window and the sandboxed host, code-signature trust, signing secrets) in a fresh session on the Scaleway Apple Silicon Mac (macOS 27.2.1), against `feat/macos-browser-runtime` at `ec8f4d2c` (base `20b1af5b`, the merge base with `main`, which isolates the epic's seven commits), plus the fixes below, uncommitted. One independent read-only security review of the Mach transfer, the trust check and the signing scripts was run; each of its findings was checked against the code before being kept.

**Verdict: EP-007 is DONE.** US-042, US-043 and US-047 are certified `DONE`: every criterion is `PASS`, the Definition of Done holds, and no blocking finding remains.

Blocking findings, fixed, each with a check that fails on the code before the fix:

- **A forged message made the window release its own port rights** (`crates/paneflow-browser-proto/src/surface_port.rs`, `Receiver::receive`). The receiver read the descriptor array before checking that the message was complex, so a plain message whose inline bytes imitated port descriptors made the window call `mach_port_deallocate` on names its sender chose, such as the window's WindowServer or IOSurface rights. Any process that read the service name from the host's command line could send one, the browser host included, which is the process this boundary contains; the sender check ran only later, in the inbox. Rejected messages also leaked a reply right or a received receive right. Fixed: a pool is accepted only as a complex message of the exact size whose every descriptor is a port descriptor carrying a send right (or null); a refused message, and the rest of an accepted one, are released with `mach_msg_destroy`, which frees only the rights the kernel delivered. Test: `surface_port::tests::a_plain_message_that_imitates_port_descriptors_releases_none_of_the_window_s_rights`, red before the fix (the window's send right fell from 1 to 0). The tests' service names now carry a per-process sequence, since two tests started in the same microsecond collided in launchd (error 1103).
- **The macOS GPU path stretched a frame of the previous size over the page** (`src-app/src/browser/render.rs`, `paint_gpu_surface`). The window painted the surface over the whole page area, while the CPU path draws a frame at its own size (`FittedPage::image_bounds`) clipped to the page, so during a resize the frame of the old size was drawn stretched, which US-051's second criterion forbids. Fixed: the surface is painted at the frame's bounds inside a content mask of the page. No unit test can draw a Metal scene here; the fix is proven by reading and by clippy, and judged on screen in US-051.
- **`verify-macos-signatures.sh --team-id ""` dropped the team requirement.** `browser-runtime.yml` passes `--team-id "$APPLE_TEAM_ID"`, so an empty or missing secret turned the final check after stapling into a plain `codesign --verify`, which an ad hoc signature passes. Fixed: an empty team is refused (exit 2). `scripts/test-macos-signature-check.sh` now proves that an empty team and an ad hoc signature both fail the team check.

Criterion evidence, from the entry points:

- **US-042.** (1) `build_macos` in `browser-runtime-build.yml` builds the host and `paneflow-browser-helper`, assembles the bundle with `scripts/bundle-browser-host-macos.sh` (the framework in `Contents/Frameworks`, the five helper applications) and serves a sandboxed page from an archive of it through `tests/runtime_archive.rs`: success in PR run 47577528512 and dry-run 47577240727, and the `runtime_archive` test passes in this review's host suite. (2) Dry-run 47577240727 (`workflow_dispatch` on `be69e4e8`): `Sign and notarize the macOS runtime` succeeded, `Publish the runtime release` skipped; signing is inside-out with the hardened runtime in `scripts/sign-browser-runtime-macos.sh`, notarization by submit and poll in `scripts/notarize-macos.sh`. (3) `src/helper.rs`: `Sandbox::enter()` is the first call of `platform::run`, before the framework loads; it is the binary of every helper application. (4) `scripts/test-macos-signature-check.sh` passes on the Mac after the fix, and the macOS leg's step "Browser host bundle, signed inside-out, and the unsigned Mach-O refusal" succeeded on `ec8f4d2c` (run 47579201077).
- **US-043.** (1) The CPU path is the shared one: `shm.rs` creates the segment with `shm_open` on every non-Linux Unix, `paint_image` draws it, and no CPU-path code is behind `cfg(target_os = "macos")`. (2) `IoSurfaces::open` (`gpu_macos.rs`) is reached from `open_gpu` when the window passes `--paneflow-surface-port`, which `supervisor::launch` adds from `surfaces::inbox()`; the pool arrives through `present` → `gpu_handles` → `SurfaceInbox::take`, the frame through `BrowserView::show_frame` → `GpuFrames::show`, and the render canvas paints it with `paint_surface`. Proven through the real path by `tests/gpu.rs` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (four tests) and `gpu::iosurface::tests::a_frame_is_captured_read_back_and_its_pool_reaches_the_window`, on the fixed receiver. (3) `supervisor::tests::a_gpu_pool_that_never_reaches_the_window_moves_its_tab_to_the_cpu_path_with_the_reason` and `control::tests::a_fallback_the_host_reports_moves_its_tab_to_the_cpu_path_with_the_reason` pass. (4) Both clippy commands of the leg pass on the final tree on the Mac, and on `ec8f4d2c` in run 47579201077.
- **US-047.** (1) Dry-run 47577240727: signed, notarized, stapled, minisigned with a throwaway key and verified. (2) `Installer::install` runs `PlatformTrust::check` after minisign, the SHA-256, the unpack and the protocol check, before `Store::add_version`; both window entry points, `browser_runtime::install` and the daily `check_once`, pass `platform_trust()`, which is `CodeSignature` on macOS. Proven by `browser_runtime::tests::on_macos_a_signed_download_without_paneflow_s_code_signature_is_refused_and_nothing_is_placed` and `trust::tests::an_ad_hoc_signed_bundle_is_not_paneflow_s`. (3) `tests/install.rs::an_archive_minisign_accepts_and_the_platform_check_refuses_places_nothing` passes.
- **Definition of Done.** The macOS leg builds and lints the window, the protocol crate and the host crate with `-D warnings` (run 47579201077, steps `cargo clippy (aarch64-apple-darwin)` and `Browser host clippy`); the dry-run produced the signed, notarized archive; no item follows a test module in any file the epic touches (clippy's `items_after_test_module` is clean on `aarch64-apple-darwin`); A12 is marked for `aarch64-apple-darwin`.

Non-blocking findings left open:

- **The team requirement accepts any Apple certificate of the team** (`trust.rs`, `verify-macos-signatures.sh`): an Apple Development certificate passes `anchor apple generic and certificate leaf[subject.OU]`. Requiring the Developer ID markers (`certificate 1[field.1.2.840.113635.100.6.2.6] exists and certificate leaf[field.1.2.840.113635.100.6.1.13] exists`) would narrow it; the archive must pass minisign first in any case.
- **The workflow verifies against the secret, not the pinned team.** `browser-runtime.yml` passes `secrets.APPLE_TEAM_ID`; if it ever differed from `APPLE_TEAM_ID` in `trust.rs`, the release would pass and every install would be refused. Passing the literal pinned team is the fix; it was left out of this review because `scripts/check-workflows.sh` needs bash 4 and could not run on the Mac.
- **A flood of pools can push the host's pool out of the window's inbox** (`surfaces.rs`, 16 pools kept): a same-user process that sends 16 well-formed pools moves the tab to the CPU path. Dropping pools from any process other than the running host before the IOSurface lookup closes it.
- **The page's rounded corners are not applied on the macOS GPU path**: `paint_surface` takes no corner radii, so a page in a rounded card draws square corners there. EP-008 judges it on screen.
- **`lifecycle::the_host_accepts_only_its_parent_process` fails in the full host suite on the Mac** (2 of 2 runs with the host's stderr discarded: the host exits non-zero about 10 s after the window closes), and passes alone (5 of 5) and in a full run with stderr inherited (1 of 1). The cause is not established; it belongs to EP-008.

Outside the epic: `main` is red at the merge base (run 47542513758). The macOS and `aarch64-unknown-linux-gnu` release builds fail on `PaintedShift::clamped` never used (`src-app/src/terminal/element/mod.rs:2057`), so the macOS leg's nextest step does not run in CI; the Windows clippy fails on `crates/paneflow-host/src/host/resume_launch_tests.rs`. `scripts/notarize-macos.sh` passes the app-specific password on the command line (it predates the epic).

Gates after the last change, on the Mac: `cargo fmt --check` (workspace and host); `cargo clippy --workspace --all-targets --locked -- -D warnings` and the host's clippy; `cargo nextest run --workspace --locked --profile ci`: 6685 passed, 7 failed, all outside the epic (`program_resume_launch` three tests, two terminal glide tests, the Linux libghostty bundle check, `paneflow-shim::resume_launcher` FLAKY); the host suite with `PANEFLOW_EXPECT_GPU_FRAMES=1`: 106 passed, 6 failed (three `lifecycle` and one `profiles` test that read `/proc` or run `strace`, the select and Escape `surface` tests EP-008 owns, and the parent-process test above); `scripts/check-test-wallclock.sh`; `scripts/test-macos-signature-check.sh`; `zizmor --min-severity high` (no finding). `scripts/check-workflows.sh` and `scripts/test-ci-scripts.sh` need bash 4 and fail on the Mac's bash 3.2 in cases the epic does not touch; no workflow changed after run 47579201077, whose "Workflow lint" step passed. Not observed: a page drawn on screen through the GPU path, which EP-008 owns.

---

### EP-008: macOS tests and validation

Everything that needs a Mac, run in one pass on a bare-metal Apple Silicon Mac rented from Scaleway. No Linux or Windows check belongs here.

**Definition of Done:** each story below is proven on an Apple Silicon Mac running a notarised build, and this PRD contains a section "macOS validation report" with one dated entry per story naming the machine, macOS version and build; every defect found is fixed in this epic or recorded as a blocker on the story it belongs to; assumptions A10 and A13 are marked for macOS. (Departure accepted by Arthur on 2026-12-06 at the EP-008 review: US-049, US-050 and US-051 were proven on a debug build of the same changes; the notarised build from `e6d22896`, which contains them, was observed for US-048 and US-052, its GPU path, Seatbelt sandbox, code signature and page load included.)

#### US-048: Install and start the runtime on macOS
**Description:** As a macOS user, I want the browser engine to install and start sandboxed from a notarised download.

**Priority:** P0
**Dependencies:** Blocked by US-047

**Acceptance Criteria:**
- [x] Given a notarised Paneflow build with no runtime, when a browser tab is opened and the prompt confirmed, then the runtime downloads, passes minisign and the Team ID check, and the host starts. (Proven on the notarised dry-run build from `main` with `browser-runtime-v0.3.0`. ([macOS validation report](#macos-validation-report)))
- [x] Given the running host, when its processes are inspected, then the renderer helpers run under the Chromium sandbox and `paneflow browser status` says so. (Proven on the debug build with the bundle built against Paneflow's macOS CEF: "2 of 2 renderer processes run under the macOS sandbox (Seatbelt)", read through `sandbox_check`; and again on the notarised build. ([macOS validation report](#macos-validation-report)))
- [x] Given the runtime bundle, when `spctl --assess` and `codesign --verify --deep --strict` run on it, then both exit zero. ([macOS validation report](#macos-validation-report))
- [x] Given a runtime archive altered after signing, when it is installed, then installation is refused, nothing is unpacked and the report records the message shown. (The altered archive came through `PANEFLOW_BROWSER_RUNTIME_FEED` on loopback, the only way a release build accepts another source. ([macOS validation report](#macos-validation-report)))

#### US-049: Drive the browser from an agent on macOS
**Description:** As a macOS user, I want an agent to check a local application through the browser tools.

**Priority:** P0
**Dependencies:** Blocked by US-048

**Acceptance Criteria:**
- [x] Given the tracked fixture application served on loopback on the Mac, when an agent in a pane uses the `browser.*` MCP tools, then it reports the planted console error and failing request. (Departure: Paneflow no longer ships an MCP server (2.32), so the agent used `paneflow browser` from its shell tool; the run found that this CLI printed page text without the untrusted fence, fixed here. ([macOS validation report](#macos-validation-report)))
- [x] Given the host running, when its listening sockets are listed, then no DevTools endpoint exists. ([macOS validation report](#macos-validation-report))
- [x] Given a pane without the `browser` right, when it calls a browser tool, then the call is refused. ([macOS validation report](#macos-validation-report))
- [x] Given an agent navigating to an external origin, when no decision exists, then the site approval is raised and the navigation is held. ([macOS validation report](#macos-validation-report))

#### US-050: Use the surface on macOS
**Description:** As a macOS user, I want to browse, type and use web controls in the dock and in a pane.

**Priority:** P0
**Dependencies:** Blocked by US-048, US-043

**Acceptance Criteria:**
- [x] Given a Retina display, when the fixture form page is displayed on the CPU path, then `paneflow browser status` reports device scale factor 2 for the tab and the page is clipped to its area with a Paneflow popup covering it. (Departure: a HiDPI virtual display at scale 2 stands in for a Retina panel, which a rented Mac does not have; `device_scale_factor` was added to `paneflow browser status` for this criterion. ([macOS validation report](#macos-validation-report)))
- [x] Given a Japanese or Chinese input method, when text is composed and committed in a page field, then the field holds the committed text. ([macOS validation report](#macos-validation-report))
- [x] Given a `<select>`, a JavaScript dialog, a new-window link and a file input, when each is used, then each meets its criterion of US-027. ([macOS validation report](#macos-validation-report))
- [x] Given the page area focused, when Paneflow's pane and tab shortcuts using the Command key are pressed, then Paneflow handles them. ([macOS validation report](#macos-validation-report))
- [x] Given the window moved between a Retina display and an external display of scale factor 1, when a page is displayed, then the reported device scale factor follows. (Departure: the machine's 1x display and the HiDPI virtual display stand in for an external monitor and a Retina panel. ([macOS validation report](#macos-validation-report)))
- [x] Given the host killed while a page is displayed, when the tab is observed, then it shows the crashed state and a reload starts a new host. (The run found that a reload from the toolbar left the crash page up after the new host loaded the page; fixed here. ([macOS validation report](#macos-validation-report)))

#### US-051: Present through IOSurface on macOS
**Description:** As a macOS user, I want the page drawn from GPU memory, with the labelled fallback when it cannot be.

**Priority:** P1
**Dependencies:** Blocked by US-050, US-034

**Acceptance Criteria:**
- [x] Given the video fixture playing in a displayed tab, when `paneflow browser status` is read, then it reports the GPU path, and two screenshots one second apart show the video advanced with no black region. ([macOS validation report](#macos-validation-report))
- [x] Given the page area resized during playback, when frames are observed, then no frame of the previous size is shown stretched. ([macOS validation report](#macos-validation-report))
- [x] Given the GPU path forced to fail through `browser.gpu_presentation`, when the tab is displayed, then it uses the CPU path, and a simulated transfer failure shows the indicator of US-034. (Departure: macOS has no hook that breaks a transfer in a running build, so the live fallback is a host started without GPU frames refusing a tab that asks for them, which takes the same fallback path and indicator; the transfer failure itself is simulated by `supervisor::tests::a_gpu_pool_that_never_reaches_the_window_moves_its_tab_to_the_cpu_path_with_the_reason`. ([macOS validation report](#macos-validation-report)))
- [x] Given the A/B latency method of TD-17 on the Mac, when it is run with the video fixture on the GPU path and again on the CPU path, then both sets of medians are recorded, and A10 and A13 are marked for macOS. ([macOS validation report](#macos-validation-report))

#### US-052: Update and roll back the runtime on macOS
**Description:** As a macOS user, I want runtime updates and application updates to coexist.

**Priority:** P0
**Dependencies:** Blocked by US-048

**Acceptance Criteria:**
- [x] Given a newer runtime published, when the check runs on the Mac, then it is staged, used at the next host start and the previous one removed after a handshake. ([macOS validation report](#macos-validation-report))
- [x] Given a staged runtime whose host fails its handshake, when the failure is observed, then the previous runtime is current again. (The failing host is the staged 0.3.2 with its executable replaced by a script that exits 1, since a broken runtime cannot be published signed. ([macOS validation report](#macos-validation-report)))
- [x] Given a `.dmg` application update installed while a runtime is present, when Paneflow restarts, then the runtime is still present and a browser tab loads the fixture application. (Departure: installed by hand from the published v0.20.0 `.dmg` to the notarised dry-run `.dmg`, both reporting 0.20.0. ([macOS validation report](#macos-validation-report)))
- [x] Given the "macOS validation report", when it is read, then it has an entry for each of US-048 to US-052. ([macOS validation report](#macos-validation-report))

---

### EP-013: Windows code paths

Everything Windows needs, written by inspection and compiled by the Windows CI leg (`Windows x86_64 libghostty check`). It does not depend on EP-007 or EP-008. Every criterion of this epic is proven by reading the source, by a platform-neutral unit test, or by a CI leg building, linting or packaging. No criterion here needs a Windows machine in hand: the behaviors are proven in EP-009.

**Definition of Done:** the Windows CI leg of `run_tests.yml` builds and lints the window, the protocol crate and the host crate for `x86_64-pc-windows-msvc` with `-D warnings`; the runtime workflow produces a signed archive for `x86_64-pc-windows-msvc` (a dry-run dispatch counts, see US-081); every file with a `mod tests` keeps its Windows-gated items before that module; assumption A12 is marked for `x86_64-pc-windows-msvc`.

#### US-044: Write the Windows host bootstrap and transport
**Description:** As a maintainer, I want the Windows host started the way the CEF sandbox requires and reachable over a named pipe.

**Priority:** P0
**Dependencies:** Blocked by US-010

**Acceptance Criteria:**
- [x] Given the Windows build of the host on the CI leg, when its artifacts are listed, then the client is a DLL exporting the entry point CEF's bootstrap executable calls, and the bootstrap executable is beside it. (Departure: the CI job is a new one, `Browser host (Windows x86_64)` (`browser_host_windows` in `run_tests.yml`), since the host has its own manifest outside the workspace, as on Linux. Its last step runs `scripts/bundle-browser-host-windows.ps1`, which refuses a DLL without `RunConsoleMain` and lists the directory; run locally on Windows 11 it printed `paneflow-browser-host.exe`, `paneflow-browser-host.dll` and "paneflow-browser-host.dll exports RunConsoleMain", and refused `libcef.dll` as an engine. (Deferred to `review-epic`: only CI on a pushed commit can prove it.) Review 2026-12-07: still pending, nothing is pushed; the host suites rebuilt the DLL and assembled the directory through the same script on Windows 11. CI 2026-12-07: `Browser host (Windows x86_64)` builds the release DLL and assembles the directory in run_tests 47816725606 at `461676cd0`, merged with PR #194, and its log lists `paneflow-browser-host.dll` and `paneflow-browser-host.exe` and prints "paneflow-browser-host.dll exports RunConsoleMain"; the first green run was 47799705058 at `04a9e4a30`, once the DLL built under a short `--target-dir` (see changelog 2.46).)
- [x] Given the window's Windows source, when it is read, then the pipe is created with a security descriptor limited to the current user and the host is assigned to a kill-on-close Job Object (TD-16). (`crates/paneflow-browser-proto/src/pipe.rs`: `PipeServer::create` passes `D:P(A;;GA;;;<user SID>)` with `FILE_FLAG_FIRST_PIPE_INSTANCE` and `PIPE_REJECT_REMOTE_CLIENTS`; `crates/paneflow-browser-client/src/transport.rs` assigns the host to a job with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`. The host suites start and stop the host through this path on Windows 11.)
- [x] Given the window's Windows source, when it checks the caller of the pipe, then it calls the `paneflow-peer` path Windows already has. (`transport.rs` calls `paneflow_peer::read_pipe_peer` on the accepted pipe and compares its process ID with the host it started.)
- [x] Given the Windows CI leg, when it builds the window and the host for `x86_64-pc-windows-msvc`, then it passes clippy with `-D warnings`. (Locally on Windows 11 both `cargo clippy --workspace --all-targets --locked -- -D warnings` and the host's clippy pass. (Deferred to `review-epic`: only CI on a pushed commit can prove it.) Review 2026-12-07: both pass again after the review's fixes, and the Linux clippy of both manifests passes in WSL; CI still pending. CI 2026-12-07: `Windows x86_64 libghostty check` (the workspace with `--all-targets` for `x86_64-pc-windows-msvc`) and `Browser host (Windows x86_64)` (the host's clippy) pass with `-D warnings` in run_tests 47816725606 at `461676cd0`, merged with PR #194.)
- [x] Given a file that already has a `mod tests`, when a Windows-gated item is added to it, then the item is declared before that module. (`clippy::items_after_test_module` is clean in both Windows clippy runs above; `vendor/gpui_windows/src/directx_atlas.rs` declares its `external` module before `mod tests`.)
- [x] Given the bootstrap executable is absent from the runtime directory, when the platform-neutral start logic is unit-tested with a missing path, then it returns an error naming the missing file and starts nothing. (`binary::missing_engine_file` is called by `supervisor::launch` before anything is spawned; `supervisor::tests::a_missing_bootstrap_file_is_named_and_starts_nothing` removes the executable, then the DLL, and checks that the error names it and no endpoint exists.)

#### US-045: Vendor `gpui_windows` with the external-texture seam
**Description:** As a maintainer, I want the Windows renderer to draw an externally backed image so that a shared D3D11 texture can be presented without changing the `gpui` core crate.

**Priority:** P0
**Dependencies:** Blocked by US-025

**Acceptance Criteria:**
- [x] Given the root `Cargo.toml`, when its patch section is read, then `gpui_windows` is patched to `vendor/gpui_windows`, vendored at the pinned GPUI revision with a manifest header naming the change and when to drop it. (Revision `c016f436`; `Cargo.lock` resolves `gpui_windows` from the path.)
- [x] Given the source of `vendor/gpui_windows`, when it is read, then an image id registered as externally backed makes the DirectX atlas return a tile over the registered texture without calling the build closure, as TD-7 describes, with a registration call of the same shape as the Linux one where US-031 exists. (`src/external_texture.rs`: `ExternalImage::{register, insert, remove, keys, show, hide, failure}`; `directx_atlas.rs` intercepts `AtlasKey::Image` in `get_or_insert_with` and opens the shared texture on GPUI's device with `OpenSharedResource1`. Reached from the window by `src-app/src/browser/gpu_frames.rs`. Departure: the previous frame's texture is released when the next one is shown, not when the GPU is done with it, since the textures carry no keyed mutex; EP-009 judges tearing on screen.)
- [x] Given `cargo fmt --all --check`, when it runs, then the vendored copy passes with its upstream `rustfmt.toml`. (Passes on Windows 11; `vendor/gpui_windows/rustfmt.toml` is Zed's root file at the pinned revision.)
- [x] Given the Windows CI leg, when it builds with the vendored crate, then it passes clippy with `-D warnings`. (Passes locally on Windows 11. (Deferred to `review-epic`: only CI on a pushed commit can prove it.) Review 2026-12-07: passes again locally; CI still pending. CI 2026-12-07: `Windows x86_64 libghostty check` builds the window with `vendor/gpui_windows` and passes clippy with `-D warnings` in run_tests 47816725606 at `461676cd0`, merged with PR #194.)
- [x] Given `git diff` between the vendored crate and the upstream crate at the pinned revision, when it is read, then it touches only the manifest and the seam. (`diff -r` against the Cargo checkout of `c016f436`: `Cargo.toml`, the new `src/external_texture.rs`, one `pub mod` line in `src/gpui_windows.rs` and the atlas in `src/directx_atlas.rs`; `LICENSE-APACHE` differs only by line endings, and `rustfmt.toml` is added.)

#### US-046: Write the Windows frame transport
**Description:** As a maintainer, I want the Windows branches of both presentation paths written so that EP-009 has code to prove.

**Priority:** P0
**Dependencies:** Blocked by US-044, US-045, US-034

**Acceptance Criteria:**
- [x] Given the Windows source of the GPU path, when it is read, then the host copies each frame into a shared D3D11 texture it owns, duplicates its handle into the window process, and the window opens it on GPUI's device and registers it through the seam of US-045. (Departure: the window pulls each NT handle with `DuplicateHandle` from the host process it started, which it already holds, rather than the sandboxed host pushing into the window, which would need a handle to the window with `PROCESS_DUP_HANDLE`. Host: `crates/paneflow-browser-host/src/gpu_windows.rs` (`D3d11Frames`: open CEF's texture with `OpenSharedResource1`, copy, compose into a pool created with `CreateSharedHandle`); window: `shared_memory.rs` `adopt_handles`, `gpu_frames.rs` `show`. Proven on Windows 11 by `tests/gpu.rs` with `PANEFLOW_EXPECT_GPU_FRAMES=1` (3 of 3) and `gpu::d3d11::tests` on a real adapter.)
- [x] Given the Windows source of the CPU path, when it is read, then frames travel through a file mapping and are drawn with `paint_image`. (`crates/paneflow-browser-host/src/shm.rs` and `crates/paneflow-browser-client/src/shared_memory.rs` map the frame section; the window draws it with `paint_image` as on the other platforms. `tests/surface.rs` serves pages through it on Windows 11.)
- [x] Given the platform-neutral fallback logic, when its unit test simulates a handle that cannot be opened, then the tab state moves to the CPU path with the reason recorded. (`supervisor::tests::a_gpu_texture_handle_the_window_cannot_take_moves_its_tab_to_the_cpu_path_with_the_reason`, through `present`, the entry point of every host message.)
- [x] Given the Windows CI leg, when it builds the window and the host, then it passes clippy with `-D warnings`. (Passes locally on Windows 11. (Deferred to `review-epic`: only CI on a pushed commit can prove it.) Review 2026-12-07: passes again locally; CI still pending. CI 2026-12-07: `Windows x86_64 libghostty check` (the workspace with `--all-targets` for `x86_64-pc-windows-msvc`) and `Browser host (Windows x86_64)` (the host's clippy) pass with `-D warnings` in run_tests 47816725606 at `461676cd0`, merged with PR #194.)

#### US-081: Build the Windows runtime archive and its trust check
**Description:** As a Windows user, I want the downloaded runtime checked by the platform's own trust mechanism in addition to minisign.

**Priority:** P0
**Dependencies:** Blocked by US-044, US-046, US-038

**Acceptance Criteria:**
- [x] Given a dry-run of the runtime workflow, when it finishes, then an Authenticode-signed archive exists for `x86_64-pc-windows-msvc` with a `.minisig` that its public key verifies. (Reworded on 2026-12-07 from "Given a runtime release", Arthur's choice: `native/cef/manifest.toml` pins an upstream Windows CEF (`built_by = "upstream"`), which `build_windows` refuses on a release, as on Linux and macOS (TD-18), and `cef-bump.yml` builds on Linux only, so a Paneflow-built Windows CEF and the first Windows release are left to later work. The dispatch of `browser-runtime.yml` runs `build_windows` with `require_paneflow_windows` off, then `sign_windows`, which signs every `.exe` and the engine DLL with Azure Trusted Signing, rebuilds the archive from the signed directory, and minisigns and verifies it with a key generated in the job and discarded, so the archive cannot be installed. Locally, `scripts/build-browser-runtime.sh --target x86_64-pc-windows-msvc --bundle` built the archive of an unsigned host, and `tests/runtime_archive.rs` unpacked it and served a page. Deferred to `review-epic`: only the dispatch on a pushed commit, with the `release` environment's secrets, can prove it. Review 2026-12-07: still pending; the dispatch now also signs CEF's own DLLs, see the next criterion. Dispatch 2026-12-07: run 47857893565 of `browser-runtime.yml` from `main` at `071423f29` (version `0.4.0-rc.2`): `build_windows` served a page from the unsigned archive, and `sign_windows` signed every `.exe` and `.dll` with Azure Trusted Signing, rebuilt the archive from the signed directory, minisigned it with a throwaway key and verified the `.minisig` with its public key; `publish` was skipped, and the macOS signing job, which EP-013 does not cover, was cancelled for want of an arm64 runner. The archive it signed then passed the install's own `Authenticode` check on Windows 11 once PR #199 pinned the certificate's organization as `StriveX`. The first dispatch, run 47826910400, stopped before signing: Git Bash's `tar` cannot extract into `-C D:\a\_temp`, fixed by PR #196.)
- [x] Given the Windows source of the install path, when it is read, then each executable is passed to `WinVerifyTrust` and its publisher compared with the one the application pins before anything is unpacked. (Departure, as on macOS: before anything is placed in the store, since a `.tar.zst` carries no Authenticode signature; the check reads the directory unpacked in staging. `crates/paneflow-browser-runtime/src/trust.rs`: `Authenticode` checks every `.exe` and every `.dll` (widened at the review from the engine DLL alone, since a swapped `libcef.dll` ran inside a signed host) with `WinVerifyTrust` and compares the leaf certificate's organization with `WINDOWS_PUBLISHER` (`Strivex`, the subject `scripts/sign-windows.ps1` asserts). Proven from the window's installer by `browser_runtime::tests::on_windows_a_signed_download_without_paneflow_s_authenticode_signature_is_refused_and_nothing_is_placed`; a probe on Git for Windows' `git.exe` read its signer's organization as `Get-AuthenticodeSignature` does. Certification 2026-12-07: the pinned publisher was `Strivex` while the certificate carries `O=StriveX`, so the check refused the archive dispatch 47857893565 signed; PR #199 pins `StriveX`, and the same archive then passed the check on Windows 11.)
- [x] Given the platform-neutral install logic (written by whichever of US-047 and US-081 lands first), when its unit test feeds an archive that passes minisign and a failing Windows check, then nothing is unpacked. (US-047 wrote it: `crates/paneflow-browser-runtime/tests/install.rs::an_archive_minisign_accepts_and_the_platform_check_refuses_places_nothing`, which passes on Windows 11.)
- [x] Given the Windows release workflow, when it signs the runtime, then it uses the signing setup of `docs/release/windows-signing.md`. (`sign_windows` runs `scripts/sign-browser-runtime-windows.ps1`, which signs each file through `scripts/sign-windows.ps1` with the Azure Trusted Signing secrets of the `release` environment; `sign-windows.ps1` now accepts a `.dll`. Since the review the script signs every `.exe` and `.dll` of the directory, replacing the Microsoft signature of `d3dcompiler_47.dll`, the only file of the CEF SDK that carries one. Not yet run in CI.)

#### EP-013 implementation notes

Implemented on 2026-12-07 on Arthur's Windows 11 machine (Pro 10.0.26300, x86_64), in the main checkout, against the upstream CEF 156.0.31 archive that `native/cef/manifest.toml` pins for `x86_64-pc-windows-msvc`. Nothing is committed or pushed: every CI criterion waits on a push Arthur authorizes.

- **The bootstrap (US-044).** Since CEF 138 a sandboxed Windows client is a DLL that CEF's `bootstrapc.exe` loads after it has checked that both carry the same signer. The host crate is now a library (`src/lib.rs`, the former `main.rs`) whose `RunConsoleMain` export is the entry point; `src/main.rs` stays the Linux and macOS executable. `cargo rustc --lib --crate-type cdylib` builds `paneflow_browser_engine.dll` on Windows only, so the other targets do not change. `scripts/bundle-browser-host-windows.ps1` assembles the directory; the window launches `paneflow-browser-host.exe` and refuses to start when it or the DLL is missing.
- **The GPU path (US-046).** The host opens CEF's shared texture, copies it into a capture, composes the view and any popup into one of three textures of its own created with `CreateSharedHandle` (NT handles), waits for the copy with an event query, and sends the raw handle values; the window pulls them with `DuplicateHandle` from the host process. Adapter: the one whose LUID the window reports, else the first, as on Linux. `gpui_windows` opens each texture on GPUI's device and hands the atlas a tile over it.
- **The trust check (US-081).** `Authenticode` (`trust.rs`) runs `WinVerifyTrust` (whole chain, no revocation fetch, so an offline machine can install) and reads the leaf's `O=` through `CertGetNameStringW`.
- **The release path (US-081).** `build_windows` builds the release DLL, assembles and archives the unsigned directory, serves a page from it through `tests/runtime_archive.rs`, and uploads it; `sign_windows` signs every `.exe` and the DLL with Azure Trusted Signing, rebuilds the archive from the signed directory and, on a dry run, minisigns it with a throwaway key as on macOS. `scripts/install-minisign.sh` gains the pinned Windows binary (SHA-256 `37b60034...`). `build-browser-runtime.sh` accepts `--target x86_64-pc-windows-msvc --bundle <dir>`.
- **Results on Windows 11.** Host: library tests 46 of 46; `fixtures_served`, `gpu` (with `PANEFLOW_EXPECT_GPU_FRAMES=1`, D3D11 path), `runtime_archive` and `surface` pass; `lifecycle`, the stalled-host GPU test and the process-tree checks read `/proc` or POSIX signals and are gated `cfg(unix)`. Two test fixes on the way: the fixture server reset its connections on Windows (now a graceful close), and the crash test read a frame painted before the kill.
- **Not done here.** A Paneflow-built Windows CEF (`scripts/build-cef.sh` has no Windows target, and `cef-bump.yml` builds on Linux), the first signed release, and every on-screen judgment, which belongs to EP-009.

#### EP-013 review

Reviewed 2026-12-07 (tier deep: a named pipe between the window and a host a compromised renderer may take over, handles and memory the host lends the window, a runtime trust check, signing in the release workflows) in a fresh session on Arthur's Windows 11 machine (Pro 10.0.26300, x86_64), against `main` at `53276182` with the epic uncommitted in the main checkout. One read-only security reviewer read the Windows code; each of its findings below was checked against the code, and the two it rated blocking were reproduced by a test that failed first.

**Verdict: EP-013 is `DONE`** (certified 2026-12-07, see "Certification after the push" below). First pass, before the push: Every criterion that reading, a unit test or a local run can prove is `PASS`; the four Windows CI criteria (US-044's artifact listing and clippy, US-045's and US-046's clippy) and US-081's dry-run dispatch need a pushed commit and the `release` environment's secrets, and nothing is pushed. The Definition of Done holds except for its CI and dispatch parts.

Reachability, from the real roots:

- The transport: `BrowserClient` → `start_host` → `launch` → `transport::listen` (the pipe, before the host exists), `transport::contain` (the job), `connect_and_greet` → `transport::connect` → `check_caller`; the host's `browser_main` → `connection::accept_parent` checks that the server is its parent. `RunConsoleMain` is the DLL export CEF's bootstrap calls; `bundle-browser-host-windows.ps1` refuses a DLL without it.
- Frames: the host's `send_with_fds` lends handle values in `HostMessage::Handles`; the window's reader → `present` → `FdReader::adopt_handles` → `take_fds` for `Surface` (`Mapping::read_only`) and `GpuSurface` (`gpu_handles`) → `GpuFrames::show` → `ExternalImage::insert` → the atlas's `external::Tiles`, which opens the texture on GPUI's device.
- Trust: `browser_runtime.rs` builds its `Installer` with `platform_trust()`, which is `Authenticode` on Windows, run on the staging directory before `add_version`.
- The GPU setting is now shown and read on Windows (`settings/tabs/browser.rs`, `browser_control::apply_config`).

Findings fixed at this review:

- **A runtime release refused the whole tag** (`.github/workflows/browser-runtime-build.yml`, `browser-runtime.yml`). `publish` needed `sign_windows`, and `build_windows` fails on a tag while `native/cef/manifest.toml` pins an upstream Windows CEF, so no Linux or macOS runtime could be released any more. Blocking (a regression of the runtime release). Fixed: the `engine` job decides from the manifest whether the Windows host is built (always on a dry run or a pull request, on a tag only for a Paneflow-built engine, with a warning otherwise), the reusable workflow exposes that as its `windows` output, `sign_windows` runs only then, and `publish` accepts a skipped `sign_windows`. Checked by `check-workflows.sh`, zizmor and actionlint; not run in CI.
- **The macOS host no longer compiled** (`crates/paneflow-browser-host/src/lib.rs`). Moving `main.rs` to `lib.rs` made `run` return a `u8`, and the macOS-only branch still returned `ExitCode::from(1)`, with no `ExitCode` in scope. Blocking (the macOS leg of the host). Fixed: `return 1`. Read, not compiled: no macOS toolchain here.
- **The Authenticode check skipped every DLL but the engine** (`crates/paneflow-browser-runtime/src/trust.rs`, `scripts/sign-browser-runtime-windows.ps1`). An archive that passes minisign could swap `libcef.dll`, which the signed engine loads, so the platform check added nothing against a misused minisign key, the case it exists for. Blocking (US-081's second criterion). Fixed: every `.exe` and `.dll` is checked and signed. Test: `trust::tests::every_executable_and_library_is_checked_and_the_bootstrap_and_engine_must_exist`, red before the fix.
- **A frame section with no memory behind it crashed the window** (`crates/paneflow-browser-client/src/shared_memory.rs`). `Mapping::read_only` checked the view's size but not that its pages are committed, so a host could lend a `SEC_RESERVE` section and the window's first read faulted. Blocking (the window must survive any host). Fixed: the region must be `MEM_COMMIT` and `MEM_MAPPED`. Tests: `a_frame_slot_with_no_memory_behind_its_pages_is_refused` (red before the fix) and `a_committed_frame_slot_maps_its_bytes`.
- **A host could fill the window's handle table** (same file). `adopt_handles` duplicated any number of values and kept them until a `take_fds` that might never come. Non-blocking, fixed: each `Handles` message replaces the previous queue and may hold at most `FRAME_SLOTS` values. Test: `each_handles_message_replaces_the_last_and_may_not_exceed_one_pool`, red before the fix.
- **Two clients of one process on one home collided on the pipe name** (`crates/paneflow-browser-client/src/supervisor.rs`). The endpoint was named by the client's generation, which every client starts at 1; a Unix socket tolerates that, a first-instance pipe does not ("all pipe instances are busy"). The app holds one client per process, so only the host suite met it (`profiles::a_second_host_on_a_locked_profile_directory_is_refused_naming_the_lock`, red). Fixed: a process-wide counter names each start.
- **Three host tests failed on Windows and the implementation notes did not report them**: the runtime fixture installed the executable without its DLL and asserted a shell script's message, and the profile test treated `%LOCALAPPDATA%`, which holds `%TEMP%`, as a foreign directory. Fixed in `tests/runtime.rs` and `tests/profiles.rs`.

Non-blocking findings left open:

- **The publisher pin compares the leaf's organization only** (`trust.rs`): any certificate issued to an organization named "Strivex" passes. Pinning the issuer or the full subject would close it.
- **Revocation is not checked** (`WTD_REVOKE_NONE`), deliberately, so that an offline machine can install; a revoked identity still installs.
- **Shared textures are opened without checking their description** (`vendor/gpui_windows/src/directx_atlas.rs`, `external::open`): format, mip count, array size and size come from the host. The worst case is a wrong view or GPU memory pressure, not a CPU memory error.
- **The host runs briefly before it joins its job, and inherits the window's inheritable handles** (`supervisor.rs`, `transport::contain`). CEF starts no child before the hello, so no process escapes today; a launch through `CreateProcessW` with a job list and a handle list, as `crates/paneflow-host/src/bootstrap.rs` does, would remove both.
- **The profile directory is not restricted on Windows** (`lib.rs`, `restrict_to_owner`): under the default `%USERPROFILE%` the inherited permissions are owner-only, under a `PANEFLOW_HOME` elsewhere they are that folder's.
- **A lent handle value can be reused by the host** before the window duplicates it, when a pool is dropped right after it is sent; the window then maps another section or fails to, and falls back.
- **`cargo nextest run --manifest-path crates/paneflow-browser-host/Cargo.toml` cannot list the host's library tests on Windows**: the test executable does not find `libcef.dll` (`0xc0000135`). `cargo test` with the SDK directory on `PATH` runs them. Windows host tests belong to EP-009.

Outside the epic: `ui_primitives::view_cache::tests::production_code_caches_views_only_through_view_cache` (views cached in `redraw_guard.rs` and `app/sidebar/lane.rs`) and `paneflow-serve::worker_worktrees::workspace_up_creates_the_worktree_starts_the_pane_in_it_and_records_it` (a worktree path with mixed separators) fail on Windows on `main`; `cargo deny` reports RUSTSEC-2026-0649 on `serde_json`, which the epic does not change; 28 Scaleway cases of `test-ci-scripts.sh` fail in WSL at `53276182` too.

Gates after the last change:

- Windows 11: `cargo fmt --check`, `cargo fmt --all --check` and the host's `fmt --check`; `cargo clippy --workspace --all-targets --locked -- -D warnings` and the host's clippy; `cargo nextest run --workspace --locked --profile ci`: 6590 passed and the 2 failures outside the epic above (run before the endpoint change; the client, protocol, runtime and home crates and the app's 92 browser tests passed again after it); the host suite with `PANEFLOW_EXPECT_GPU_FRAMES=1` through `cargo test` with the CEF SDK on `PATH`: every target passes (library 46, `agent_control` 12, `devtools` 6, `fixtures_served` 3, `gpu` 3, `policy` 9, `profiles` 3, `runtime` 3, `runtime_archive` 1, `surface` 20; `lifecycle` and `sandbox` hold no Windows test); `scripts/check-test-wallclock.sh`; `scripts/check-workflows.sh`; zizmor 1.32.0, no finding; `cargo deny`: licenses and sources pass, advisories as above.
- WSL (Ubuntu, x86_64), on a clone of `53276182` with the epic applied: `cargo fmt --check`, the workspace clippy, and the host's fmt and clippy against the Linux CEF; `cargo nextest` of the client, protocol and runtime crates (87 passed) and of the app's browser tests (135 passed); `scripts/test-ci-scripts.sh`: the same 28 Scaleway failures as at `53276182`, every other case passes.
- Not run: macOS (no hardware), every CI job, and the dispatch.

Certification after the push (2026-12-07). Arthur authorized the commit, the pull request, the merge and the dispatch. CI and the dispatch found eight defects the local gates had not, each fixed and proven red then green where a test could reach it:

- **The host DLL did not build in CI** (`run_tests.yml`, `browser-runtime-build.yml`): the release path reached 261 characters and `cl.exe` failed with C1083 "Cannot open compiler generated file". Blocking (US-044's first criterion). Fixed: the DLL builds under `$RUNNER_TEMP/host-target`.
- **RUSTSEC-2026-0649 on `serde_json`**, reported at the first review as outside the epic, failed `Security Audit (cargo-deny)`. Fixed: 1.0.157 in both lockfiles; `cargo deny check advisories licenses sources` passes.
- **The Windows runtime build listed no crate license** (`scripts/collect-crate-licenses.sh`): jq prints CRLF on Windows, so every package id carried a carriage return and matched nothing. Blocking (US-081). Fixed: `tr -d '\r'` on each jq read, and a manifest path ending in `\Cargo.toml` is accepted; 62 crates listed on Windows 11.
- **A session that completed before its launch committed was never released** (`crates/paneflow-host/src/host.rs`, `commit_launch`): the commit cleared the completion of the same generation, so the runtime stayed live and `host.status` counted it. Outside the epic's code, blocking for the merge (it failed `run_tests` on Linux). Fixed: only a completion of another generation is cleared, and the commit releases a retired runtime. Test: `host::tests::a_session_that_completes_before_its_launch_commits_is_still_released`, red before the fix; the `host.status` test, which now waits for unreleased runtimes too, passed 20 of 20 in WSL.
- **A process that exited while `/proc` was listed failed the listing** (`crates/paneflow-host/src/process.rs`): reading its `stat` returns `ESRCH`, not `NotFound`, and the runtime never listed again. Fixed: `ESRCH` skips the entry, and a failed listing is retried after the next exit (`runtime.rs`). Test: `a_process_that_exits_while_its_stat_is_read_is_skipped_not_a_failed_listing`, red before the fix.
- **The fuzz jobs pinned a nightly older than the 1.100.0 `rust-version`** (`libghostty-linux.yml`), red on `main` as well. Fixed: `nightly-2026-11-20`.
- **`sign_windows` stopped at its first step** in dispatch 47826910400: Git Bash's GNU `tar` creates from `-C D:\a\_temp` but cannot extract into it. Blocking (US-081's first criterion). Fixed by PR #196: `cygpath -u` for `tar` and for the minisign `PATH` entry, whose drive colon split it. Reproduced and replayed locally in Git Bash.
- **The install refused every runtime the release signs** (`crates/paneflow-browser-runtime/src/trust.rs`): the Azure Trusted Signing certificate carries `O=StriveX`, and `WINDOWS_PUBLISHER` was `Strivex`, compared exactly. Blocking (US-081's second criterion). Fixed by PR #199: the pin is `StriveX`, as the MSI updater's already was. Proven on the archive dispatch 47857893565 signed: a probe running `Authenticode { publisher: WINDOWS_PUBLISHER }.check` on it failed naming `chrome_elf.dll` before the fix and passed after; `only_the_pinned_organization_is_paneflow_s_publisher` accepts `StriveX` and refuses `Strivex`, red first.

Evidence: run_tests 47816725606 at `461676cd0` passed every job, `Browser host (Windows x86_64)`, `Windows x86_64 libghostty check`, the four `Browser runtime` builds (`x86_64` and `aarch64` Linux, `aarch64-apple-darwin`, `x86_64-pc-windows-msvc`) and both fuzz jobs included; PR #194 merged as `47b8614f3`; dispatch 47857893565 at `071423f29` signed, archived and minisigned the Windows runtime and skipped `publish`. The macOS host compile fix of the first pass is proven by the `aarch64-apple-darwin` runtime build. Every criterion of US-044, US-045, US-046 and US-081 is `PASS`, and the Definition of Done holds.

Outside the epic, seen during the certification: `viewport_scan::an_agent_that_exits_is_released_as_soon_as_the_shell_prompt_returns` holds a 250 ms wall-clock budget and failed once on Windows 11 under the full suite's load (3 of 3 alone); `terminal::host_link::resume_tests::a_conversation_whose_agent_is_missing_reports_a_failed_attempt` failed once then passed on the macOS leg of PR #196 ("the create prepared a conversation handoff"), and `host_control::tests::a_probe_tells_an_absent_endpoint_from_a_silent_or_closing_one` (`paneflow-ipc-client`) did the same on the macOS leg of PR #199; nextest reports both as FLAKY, and macOS arm64 jobs were cancelled several times for want of a runner. None touches the epic's code.

#### macOS validation report

Local evidence: `tasks/evidence/agents-browser/ep008/` (screenshots, the agent transcripts, `lsof` output, the resize captures and both A/B campaigns).

**Machine and build for every entry below.** The Scaleway bare-metal Apple Silicon Mac of EP-007 (Mac16,10, Apple M4), macOS 27.2.1 (26B131). A debug build of `feat/macos-browser-validation` on `f57f483f` with EP-008's changes, run on a tagged home (`~/.paneflow-dev-ep008`), its host bundle assembled by `scripts/bundle-browser-host-macos.sh` against the macOS CEF 156.0.31 that Paneflow compiled from source (pinned in `native/cef/manifest.toml` with `built_by = "paneflow"`, published as the pre-release `cef-156.0.31-macos-18807a0d`; build graph without UnRAR or fft2d, license verdict `compatible`, no UnRAR or fft2d symbol). Displays: the machine's own 1x display and a 1440x900 HiDPI virtual display at scale 2, made with the private `CGVirtualDisplay` API by a local tool, since a rented Mac has neither a Retina panel nor an external monitor (Arthur chose this on 2026-12-06). Input: CGEvents posted to the window, the US layout and Apple's Japanese Romaji input method. US-048 and US-052 ran on the notarised build instead: `release.yml` dispatched as a dry run from `main` at `e6d22896` (run 47616821994, version 0.20.0), whose `PaneFlow.app` is signed with Developer ID "Arthur Jean (228F9H5P95)", notarised and stapled (`spctl`: "accepted, source=Notarized Developer ID"), installed in `/Applications` on the default home `~/.paneflow`, with the runtime releases `browser-runtime-v0.3.0`, `v0.3.1` and `v0.3.2` built by `browser-runtime.yml` from the same commit. The dry run itself was red on one job, Linux "Auto-update e2e", which took `browser-runtime-v0.3.0` for the previous application release; fixed in PR #192.

- **US-048, 2026-12-06, notarised build.** Making `main` green first took PR #190: two compile errors, then 16 tests `main` had never run on Windows, macOS and aarch64 (Windows paths and executable suffixes, `/proc` reads on macOS, a Windows process handle already signaled, and five races a loaded runner exposed), and both render smokes reading the fenced `paneflow ls`. (1) With no runtime, a Browser tab from the pane's + menu and `127.0.0.1:8765/app.html` showed "Install the browser engine ... downloads 133 MB from https://github.com/arthjean/paneflow/releases/tag/browser-runtime-v0.3.0, checks Paneflow's release signature"; Install downloaded 0.3.0, which the installer accepts only after the minisign check of its index and archive and the `codesign` check of its host bundle against team 228F9H5P95, and the host started: `engine: running ... runtime: 0.3.0 (Paneflow home)`, the page loaded on the GPU path (`us048-install-prompt.png`, `us048-page-loaded.png`, `us048-status.txt`). (2) The same status reads "2 of 2 renderer processes run under the macOS sandbox (Seatbelt)". (3) On the installed `paneflow-browser-host.app`, `spctl --assess -vv` answers "accepted, source=Notarized Developer ID, origin=Developer ID Application: Arthur Jean (228F9H5P95)" and `codesign --verify --deep --strict` and the team requirement both exit 0 (`us048-codesign.txt`). (4) A second home, `PANEFLOW_BROWSER_RUNTIME_FEED` pointing at a loopback copy of the 0.3.0 release whose archive had one byte flipped (its signed index and `.minisig` unchanged): Install shows "Paneflow refused the download and deleted it: the runtime archive is not signed by Paneflow: the content does not match its signature. Nothing was unpacked.", and the runtime directory holds only an empty `downloads/` (`us048-altered-refused.png`, `us048-altered-runtime-dir.txt`, `us048-altered-feed-requests.log`).
- **US-049, 2026-12-06.** (1) Claude Code in a Paneflow pane, asked to check `http://127.0.0.1:8765/app.html` with only `paneflow browser` allowed, opened a tab, read its snapshot, console and network, and reported the 500 of `/api/prices` and the `TypeError` at `app.html:14:23` (`us049-agent-run-fenced.jsonl`). Its first run showed that `paneflow browser` printed page text with no untrusted fence: the fence was applied by the MCP server, removed in 2.32. Fixed: the CLI now wraps everything it prints in one `<untrusted_terminal_output>` fence when standard output is not a terminal, as `paneflow ls` does, with `--raw` to drop it; in the second run each of the five tool results reached the agent fenced. (2) `lsof -iTCP -sTCP:LISTEN` on the host and its seven descendants lists nothing, while the same command lists the fixture server (`us049-lsof.txt`). (3) With `ipc.scripting` off and no grant, `paneflow browser list` from the pane is refused with "browser.* needs the browser right". (4) `paneflow browser navigate 5 https://example.com/` from the pane leaves the tab `awaiting_decision` on its local URL and raises "Allow Claude Code to open https://example.com?"; denied, the call fails with `-32084 navigation refused`, the tab stays on its local page, and its network history holds no request to example.com.
- **US-050, 2026-12-06.** (1) The form on the CPU path on the HiDPI display: `paneflow browser status` reports `scale 2` (`device_scale_factor`, added to `browser.status` for this check), and the command palette covers the page (`us050-cpu-scale2-palette-over-page.png`). (2) In the Email field, "nihon", Space and Return through the Japanese input method: inline marked text, the candidate window at the caret, `compositionstart` and `compositionend:ニホン`, and the field holds "ニホン" (`us050-ime-committed.png`). (3) The `<select>` list opens under its control in the page and Down, Down, Return picks Japan (`jp`); `alert` shows Paneflow's dialog naming the origin, and `confirm` answered Cancel returns `false` to the page; a `target=_blank` link opens a second tab owned like the first; the file input opens the macOS open panel and the page receives only the chosen file (`receipt-ep008.txt`, 8 bytes). The keys reach CEF through a new macOS translation (`crates/paneflow-browser-host/src/mac_keys.rs`): CEF builds its `NSEvent` from the macOS key code and characters only, so before it, Return, arrows, Escape and Backspace did nothing in a page. (4) With the page focused, Cmd+Shift+D splits the pane (2 to 3 panes) and Cmd+Shift+W closes it; the page's own `keydown` listener records neither. (5) Moving the window from the HiDPI display to the 1x display and back reports 2, 1, 2, and `browser.screenshot` returns 1536x1440 then 768x720 for the same area. (6) `kill -9` of the host shows "The page crashed" in every tab; Reload starts a new host (PID 20365 to 27782) and loads the page. The run found two defects, fixed: the crash text repeated an unrelated Chromium log line (`gpu_blocklist.cc ... Unable to get gpu adapter`), because the reason took the last line of the host's stderr whatever it was; and a reload from the toolbar after a graceful host stop left the crash page up although the new host had loaded the page, because the tab's crash reason was never cleared on a new load.
- **US-051, 2026-12-06.** (1) The video fixture in a pane on the HiDPI display: `presentation gpu`, `scale 2`; three screen captures one second apart show the time code at 00:02.900, 00:00.200 (a loop) and 00:01.300, and no black region other than the page's own letterbox (`body{background:#000}`, `object-fit:contain`). (2) Sixty window captures while the window was resized nine times between 900x640, 1200x800 and 1050x560: in each, the bars keep their 16:9 proportion; a frame of the previous size appears either clipped to the new page or at its own size beside the page background, never scaled (`us051-resize/`). One capture shows the whole window, sidebar included, magnified: that is the window server scaling the window's previous backing during a programmatic resize, not the page path. (3) With `browser.gpu_presentation` off the tab uses the CPU path and shows no indicator; with a host started without GPU frames and the setting turned back on, the tab falls back with the reason in `fallback_reason` and `last_fallback_reason`, and the chrome shows the indicator with "Showing this page through the compatibility path: the browser engine was started without GPU presentation." (`us051-fallback-indicator.png`). (4) TD-17's A/B, nine runs per arm, dock container, 1x display: GPU against control, ratio of medians 0.985 (upper bound 1.018), p95 0.863 (0.873), p99 0.859 (0.868); CPU against control, median 1.005 (1.024), p95 0.892 (0.915), p99 0.884 (0.910); both `no_regression`, every run valid (1050 samples, the video played). Both paths redraw the window for page frames on macOS (about 41 to 47 root renders per second against 23 for the control), which the latency rule tolerates. Also judged on screen: the NV12 GPU path and the CPU path give the same bar colors within 2 levels of 255; the page is square in the dock and in a pane under both background styles, so the missing corner radii of `paint_surface` show nowhere today.
- **US-052, 2026-12-06, notarised build.** (1) With 0.3.0 current, `browser-runtime-v0.3.1` published, and Paneflow restarted: 60 s later its check logged "browser runtime: 0.3.1 is downloaded, verified and staged; the browser host uses it when it next starts" (`state.json`: current 0.3.0, staged 0.3.1); at the next start the host ran 0.3.1 and, after its handshake, `state.json` held current 0.3.1 with no previous and only `versions/0.3.1` remained (`us052-staged.log`, `us052-after-restart-state.txt`). (2) `browser-runtime-v0.3.2` published and staged the same way; with Paneflow quit, the staged host executable was replaced by a script that prints a line and exits 1. At the next start: "browser runtime: 0.3.2 failed its handshake and was rolled back to 0.3.1: the browser engine did not get ready (exit status: 1)", `state.json` holds current 0.3.1 and `rejected: ["0.3.2"]`, 0.3.2 is deleted, and the tab loads on 0.3.1 (`us052-rollback.log`, `us052-after-rollback-state.txt`, `us052-after-rollback.png`). (3) With 0.3.1 present, `/Applications/PaneFlow.app` was replaced by the published v0.20.0 `.dmg` (signed 2026-11-19), then updated from the dry run's `.dmg` (signed 2026-12-06): after the restart the runtime is still 0.3.1 and the fixture application loads in its tab (`us052-after-dmg-update-status.txt`, `us052-after-dmg-update.png`). Departure: the update was installed by hand from the `.dmg`, as a user does, and both builds report 0.20.0, because publishing an application release only to test it was out of scope. (4) This report has an entry for each of US-048 to US-052.

Open after this pass, not blocking a criterion:

- **Turning GPU presentation off and on in one session keeps that session on the CPU path.** A host started while the setting was off has no GPU frames; when the setting comes back on, its refusal counts as a session fallback (US-034), so every later tab of the session falls back until Paneflow restarts. The reason is shown and the page still displays.
- ~~**The crash text says "Reload" twice**~~ ("The browser engine stopped. Reload to restart it. (exit status: 0). Reload to start the page again."): fixed at the EP-008 review, see below.
- **The `paneflow-conductor` skill does not mention `paneflow browser`**, so an agent finds it only through `--help`.
- **A runtime update rolled back leaves no notice in the window.** The rollback is logged and the tab loads on the previous runtime, but nothing tells the user an update was refused.
- **A loopback feed keeps the release page as the prompt's source.** With `PANEFLOW_BROWSER_RUNTIME_FEED` on loopback, the install prompt still names the GitHub release page the feed declares, not the address the archive comes from.

#### EP-008 review

Reviewed 2026-12-06 (tier deep: page text reaching agents, the sandbox report, key input crossing into the sandboxed host, signed runtime install and rollback) in a fresh session on the same Scaleway Mac (Mac16,10, Apple M4, macOS 27.2.1 26B131), against `main` at `78a6e31b`. The epic's code is PR #191 (`1e8148db..e6d22896`, nine commits on `feat/macos-browser-validation`), PR #193 (this report) and PR #192 (the previous-release fix and a host test); PR #190, which made `main` green first, is a prerequisite outside the epic. The fixes below are uncommitted.

**Verdict: EP-008 is DONE.** US-048 to US-052 are certified `DONE`: every criterion is `MANUAL_PROVEN` by the dated entry of the "macOS validation report", and the code fixes found on the way are `PASS` through their entry points; the Definition of Done holds with the departure Arthur accepted (US-049 to US-051 on a debug build, noted beside it); no blocking finding remains.

Reachability of the epic's code, from the real roots:

- `mac_keys::native_key`: `input::deliver`, the host's handler for every `Input::Key` from the window, under `cfg!(target_os = "macos")`; unit tests in `mac_keys.rs`, and the `surface` select and Escape tests that failed in EP-007's review now pass in the host suite.
- `device_scale_factor`: `BrowserView` calls `Control::set_device_scale_factor` with each new `View` it presents; `Inner::describe` reports it only while the tab is presented, in `browser.status`, `browser.list` and `browser.claim` (`protocol/api-v1.json`), and `tab_line` prints it in `paneflow browser status`.
- The crash cleared on a new load: `TabEntry::apply` on `Event::LoadStarted`.
- `is_engine_log_line`: `start_failure`, reached from `host_gone` when the host exits on its own.
- The macOS sandbox report: `Engine::status` → `sandbox_report`, served off the GPUI thread through `IpcReply::Deferred`.
- The fenced CLI output: `Commands::Browser(BrowserArgs)` → `browser_cmd::run` → `rendered`, the same rule as `paneflow ls` (`read_cmds.rs`).
- The GPU presentation setting on macOS: `settings/tabs/browser.rs` and the search index under `cfg(any(linux, macos))`.

Findings fixed at this review:

- **The crash page said "Reload" twice, with a doubled period after a graceful stop** (`src-app/src/browser/render.rs`). The host-stopped reason already ends with `HOST_STOPPED_MESSAGE`'s "Reload to restart it.", and the page appended ". Reload to start the page again." to every reason ("...restart it.. Reload to start the page again."). Non-blocking, found by the epic and listed open by its report; fixed: `crash_text` appends the hint only to a reason that does not already carry `HOST_STOPPED_MESSAGE`, and never doubles a period. Test: `browser::tests::a_crash_page_offers_the_reload_once_and_never_doubles_a_period`. Not observed on screen.
- **`paneflow_browser_client` re-exported `is_sandboxed` on macOS with no caller outside its crate** (`crates/paneflow-browser-client/src/lib.rs`). Removed from the re-export; `sandbox_report` still uses it.

Non-blocking findings left open:

- **`mac_keys` maps F21 to F24 to key code 0, which is the A key on macOS** (`FUNCTION_KEY_CODES` has 20 entries, the range check allows 24). No Mac keyboard has those keys.
- **A page-controlled error text reaches standard error unfenced.** `paneflow browser` fences what it prints on standard output; an error such as an `evaluate` exception message goes to standard error as plain text.

Outside the epic, left as recorded by the report: a GPU setting turned off then on keeps the session on the CPU path (US-034's session fallback); a refused runtime update is only logged (US-038's "reported once" is met by the log); the `paneflow-conductor` skill does not name `paneflow browser`; a loopback feed's prompt names the feed's release page.

Evidence read for this review: the local evidence under `tasks/evidence/agents-browser/ep008/` (status, code signature, altered-archive directory, `lsof`, refusal, the fenced agent transcript, the state files of the update and rollback, the resize series and its report, the crash capture before the fix). Pull requests #191 and #192 are green on every required job, the Linux and Windows legs included.

Gates after the last change, on the Mac: `cargo fmt --check` (workspace and host); `cargo clippy --workspace --all-targets --locked -- -D warnings` and the host's clippy; `cargo nextest run --workspace --locked --profile ci`: 6704 passed, 1 failed outside the epic (`validates_the_reviewed_linux_bundle_as_one_unit`, which needs the Linux libghostty archive this Mac does not fetch); a first run also failed ten source-reading tests on binaries built in a deleted worktree, fixed by `cargo clean -p` of their six crates; the host suite with `PANEFLOW_EXPECT_GPU_FRAMES=1`: 118 of 118 passed, `lifecycle::the_host_accepts_only_its_parent_process` (open since EP-007's review), the `/proc` and `strace` tests now ported to macOS, and the select and Escape `surface` tests included; `scripts/check-test-wallclock.sh`. `scripts/test-ci-scripts.sh` (changed by PR #192) needs bash 4 and was not run on the Mac; it passed in PR #192's `Tests (Linux x86_64)`. Windows and Linux code of the epic were verified by CI, not on hardware.

---

### EP-009: Windows tests and validation

Everything that needs Windows, run in one pass on Arthur's Windows 11 x64 dual boot after EP-013. It does not depend on EP-008. No Linux or macOS check belongs here.

**Definition of Done:** each story below is proven on Windows 11 x64 with a signed build, and this PRD contains a section "Windows validation report" with one dated entry per story naming the machine, Windows build and GPU; every defect found is fixed in this epic or recorded as a blocker on the story it belongs to; assumptions A9 and A13 are marked for Windows.

#### US-053: Install and start the runtime on Windows
**Description:** As a Windows user, I want the browser engine to install and start sandboxed from a signed download.

**Priority:** P0
**Dependencies:** Blocked by US-081

**Acceptance Criteria:**
- [ ] Given a signed Paneflow build with no runtime, when a browser tab is opened and the prompt confirmed, then the runtime downloads, passes minisign and `WinVerifyTrust`, and the host starts through the bootstrap executable.
- [ ] Given the running host, when its renderer processes are inspected, then they run under the Chromium sandbox, and A9 is marked.
- [ ] Given the sandbox cannot start, when a browser tab is opened, then the host does not start and the tab states the reason.
- [ ] Given the window closed, when the process list is read, then no host or renderer process remains.
- [ ] Given a runtime archive altered after signing, when it is installed, then installation is refused, nothing is unpacked and the report records the message shown.

#### US-054: Drive the browser from an agent on Windows
**Description:** As a Windows user, I want an agent to check a local application through the browser tools.

**Priority:** P0
**Dependencies:** Blocked by US-053

**Acceptance Criteria:**
- [ ] Given the tracked fixture application served on loopback on Windows, when an agent in a pane uses the `browser.*` MCP tools, then it reports the planted console error and failing request.
- [ ] Given the host running, when its listening sockets are listed, then no DevTools endpoint exists.
- [ ] Given a pane without the `browser` right, when it calls a browser tool, then the call is refused.
- [ ] Given the named pipe of the host, when a process of another user account tries to connect, then the connection is refused.

#### US-055: Use the surface on Windows
**Description:** As a Windows user, I want to browse, type and use web controls in the dock and in a pane.

**Priority:** P0
**Dependencies:** Blocked by US-053, US-046

**Acceptance Criteria:**
- [ ] Given a display at 150 percent scaling, when the fixture form page is displayed on the CPU path, then `paneflow browser status` reports device scale factor 1.5 for the tab and the page is clipped to its area with a Paneflow popup covering it.
- [ ] Given a Windows input method, when text is composed and committed in a page field, then the field holds the committed text.
- [ ] Given a `<select>`, a JavaScript dialog, a new-window link and a file input, when each is used, then each meets its criterion of US-027.
- [ ] Given the page area focused, when Paneflow's pane and tab shortcuts are pressed, then Paneflow handles them.
- [ ] Given the window moved between two monitors with different scaling, when a page is displayed, then the reported device scale factor follows.
- [ ] Given the host killed while a page is displayed, when the tab is observed, then it shows the crashed state and a reload starts a new host.

#### US-056: Present through a shared D3D11 texture on Windows
**Description:** As a Windows user, I want the page drawn from GPU memory, with the labelled fallback when it cannot be.

**Priority:** P1
**Dependencies:** Blocked by US-055, US-034

**Acceptance Criteria:**
- [ ] Given the video fixture playing in a displayed tab, when `paneflow browser status` is read, then it reports the GPU path, and two screenshots one second apart show the video advanced with no black region.
- [ ] Given the page area resized during playback, when frames are observed, then no frame of the previous size is shown stretched.
- [ ] Given the GPU path forced to fail through `browser.gpu_presentation`, when the tab is displayed, then it uses the CPU path, and a simulated handle failure shows the indicator of US-034.
- [ ] Given the A/B latency method of TD-17 on Windows, when it is run with the video fixture on the GPU path and again on the CPU path, then both sets of medians are recorded and A13 is marked for Windows.
- [ ] Given the graphics device removed and restored, when the tab is displayed again, then it presents without a restart of Paneflow.

#### US-057: Update and roll back the runtime on Windows
**Description:** As a Windows user, I want runtime updates and application updates to coexist.

**Priority:** P0
**Dependencies:** Blocked by US-053

**Acceptance Criteria:**
- [ ] Given a newer runtime published, when the check runs on Windows, then it is staged, used at the next host start and the previous one removed after a handshake.
- [ ] Given a staged runtime whose host fails its handshake, when the failure is observed, then the previous runtime is current again.
- [ ] Given an `.msi` application update installed while a runtime is present, when Paneflow restarts, then the runtime is still present and a browser tab loads the fixture application.
- [ ] Given a runtime file locked by a running host, when an update is staged, then the running host is not interrupted and the swap happens at the next host start.
- [ ] Given the "Windows validation report", when it is read, then it has an entry for each of US-053 to US-057.

## Edge Cases & Error States

| Scenario | Trigger | Expected behavior | User message |
|----------|---------|-------------------|--------------|
| Host crash | Chromium fault | Tabs report crashed; terminals unaffected; reload starts a new host | "The browser engine stopped. Reload to restart it." |
| Runtime missing | Browser tab or tool used before install | No host starts; prompt in the UI, explicit error to tools | "The browser engine is not installed (size shown). Install?" |
| Sandbox unavailable | System policy forbids it | Host refuses to start | The reason and the remedy recorded by US-006 |
| GPU import failure | Unsupported format, driver fault, device loss | Tab switches to the CPU path with an indicator | "Showing this page through the compatibility path: (reason)." |
| Stale element reference | Agent acts after a navigation | Call refused | Tool error: reference stale, take a new snapshot |
| Human takeover | Human interacts with an agent-owned tab | Ownership moves to the human; agent calls refused | Tool error naming the takeover |
| Undecided external origin | Agent or redirect leaves loopback | Navigation held; approval raised | The agent, the origin, three choices |
| Oversized snapshot | Very large page | Truncated at the bound with the dropped amount stated | None; stated in the tool result |
| Profile locked | Second host on the same profile | Open refused | "This workspace's browser profile is in use." |
| Protocol mismatch | Application and runtime versions differ | Handshake refused; previous runtime restored or install prompt shown | "The browser engine needs an update." |
| Download interrupted | Network loss during install | Partial file discarded; retry offered | "Download interrupted. Retry?" |

## Risks & Mitigations

| Risk | Probability | Impact | Mitigation |
|------|-------------|--------|------------|
| The Linux GPU path fails on the development machine or on NVIDIA | Medium | Medium | US-002 and US-003 run first; the CPU path is built before it and stays as fallback (TD-6); EP-005 can be cancelled without touching the rest. |
| NVIDIA is not covered by the development machine | Medium | Medium | The fallback is automatic (US-033, US-034); the reports name the GPU tested so the gap stays visible. |
| The Chromium sandbox cannot start on a Linux format or on Windows | Medium | High | Surveyed in US-006 and proven on Windows in US-053; the browser refuses to start there (TD-11); packages install the remedy where one exists (US-039). |
| Chromium security fixes are not shipped in time | Medium | High | The runtime updates independently of the application (US-038); the pin and its hash live in one manifest (US-001); a newer CEF stable opens a pull request that bumps the pin (US-069). |
| Prompt injection through page content steers an agent | High | High | Clean profile (US-012), loopback by default with per-site approval (US-013, US-020), fenced page text (US-016), evaluation behind approval (US-019), approvals the agent cannot answer (US-020). The problem is not solved (R20); the embedded browser is scoped to checking what is being built. |
| The `cef` crate lags CEF or changes its API | Medium | Medium | All use is confined to the host crate (TD-2, TD-3); CEF's C API remains available. |
| A GPUI bump breaks the vendored seams | High | Medium | Each vendor manifest header names the change (US-031, US-045); the seam is one registration call and one atlas branch. |
| The atlas seam is not feasible | Low | High | Proven in a spike before product code (US-003); failure becomes an open question before EP-005 (A2). |
| The CEF distribution carries an incompatible license | Occurred (US-040) | High | Built from source without UnRAR or fft2d (TD-18); the verdict is judged on the build graph and the binary's symbols (US-066, US-067), and no runtime is published while it is not `compatible` (US-036). |
| Building Chromium needs more than GitHub's standard runners | High | Medium | An ephemeral Scaleway instance, COMPUTE3-X32C-64G, created and deleted by the CEF workflow (TD-18, 2.30), once per CEF version. The spike measured 1 h 43, a 19.2 GB peak and 54 GB of disk on 16 threads. A run that leaves an instance behind is cleaned by the next run. |
| A Chromium update breaks `safe_browsing_use_unrar=false` or the fft2d patch | Medium | Medium | The workflow fails naming the patch (US-066), and a bump arrives as a pull request whose checks gate it (US-069). Gentoo reported a build failure with the flag on Chromium 137. |
| The runtime download is refused by users or blocked offline | Medium | Low | The prompt states size and source (US-037); agents receive an explicit error (US-021); the rest of Paneflow is unaffected. |
| A grant of user namespaces reaches code Paneflow does not ship | Occurred (US-039 profile on the home) | High | The grant attaches only to root-owned packaged files (TD-19, US-070, US-073); loader injection into the packaged host is closed or stated (US-074). |

## Open Questions

- **Runtime host location.** TD-10 assumes runtime archives are published as assets of GitHub releases in this repository, under their own tags. Whether Arthur wants a separate repository or a CDN for them changes only US-036 and the update check of US-038.
- **Upstreaming the external-texture seam to Zed.** TD-9 does not depend on it. Whether to propose it, and when, is Arthur's call once US-031 and US-045 exist.
- **The NO-GO fallback.** If US-007 records NO-GO for the control plane, the alternative is an external Chrome over a pipe (TD-1). That would be a new PRD version, not a story swap.
- **Link routing default.** US-029 kept the system browser as the default for loopback links; Arthur turned `browser.open_local_links` on by default on 2026-11-25, before any release, so a loopback link from a terminal or the sidebar opens in the dock unless the setting is turned off.

- **Runners for the CEF build (TD-18).** Closed 2026-12-01: an ephemeral Scaleway instance per build, since larger GitHub-hosted runners are offered to organizations only (2.30).
- **CEF on macOS and Windows.** Their official distributions compile UnRAR as well. US-047 should take its CEF from the build of US-066 extended to `aarch64-apple-darwin`, to be written into EP-007 before it starts; US-081 should take it from the same build extended to `x86_64-pc-windows-msvc`, to be written into EP-013 before it starts. For macOS, EP-007 extended `scripts/build-cef.sh` to `aarch64-apple-darwin`, built natively on an Apple Silicon Mac, since `cef-bump.yml` builds on Linux only; how that build is attested on a GitHub-hosted runner and pinned with `built_by = "paneflow"` is open.

- **Keeping the fallback version installed (US-072).** The kernel's packages survive `autoremove` through APT's `NeverAutoRemove` rule and the running-kernel check; the runtime needs an equivalent for APT and DNF, chosen during US-072.
- **PackageKit's authorization for updates.** Whether an update of a package already installed may run without a password for the active user depends on each distribution's polkit defaults; US-072 records them for Ubuntu, Debian, Fedora and openSUSE.

- **The CPU path on a native Wayland window (US-035).** Closed 2026-11-26: Arthur chose to remove the cause on every path and container, through `wl_shm` buffers (US-063) and an underlay (US-064), measured by US-065; no path is disabled.

## Files NOT to Modify

- `native/libghostty/**`: the terminal engine boundary, unrelated.
- `protocol/api-v1.json`: generated from the catalog; regenerate it, never edit it by hand.
- `docs/user/**`: a mirror synced from the site repository.
- `crates/paneflow-shim/**` and `crates/paneflow-ai-hook/**`: size-capped helpers with no browser role.
- `crates/paneflow-host/src/sandbox/**`: the pane sandbox; the browser host is a child of the window and is not a pane.
- `vendor/cosmic-text/**`: unrelated to the browser seam.
- `vendor/gpui_wgpu/**` outside the external-texture seam of US-031, its occlusion report of US-060 and its punch primitive of US-064, and `vendor/gpui_linux/**` entirely: upstream copies whose changes follow their `Cargo.toml` headers only. The Wayland subsurface of US-058 lives in `src-app`.
- `scripts/wallclock-allowlist.txt`: an entry may only go down.
- `/home/arthur/dev/paneflow-browser/**`: an abandoned worktree, to be removed before work starts; never read or copied.
[/PRD]
