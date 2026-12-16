# Brief: Prove on every platform the features already on main

**Why:** eleven features are built and on `main`, but each PRD stayed open on the proofs only one machine can give: Windows hardware checks, a live run on the Scaleway Mac or on Fedora, and a green CI run whose macOS and Windows legs show each platform test passing. Spread across eleven PRDs, the same Windows session and the same CI run were planned eleven times over.

**Built so far:** the code of every feature below is on `main` and was certified on at least one platform; each frozen PRD keeps its record.

| PRD | What is left |
|---|---|
| [antigravity-integration](../prd-antigravity-integration.md) | macOS: hooks through the shim, live resume (EP-005) |
| [fx-integration](../prd-fx-integration.md) | CI (EP-006) |
| [goose-integration](../prd-goose-integration.md) | upstream pull request once issue #14211 is Ready (EP-006), CI (EP-008) |
| [gpui-c016f436-upgrade](../prd-gpui-c016f436-upgrade.md) | Windows: build and tests, clipboard, startup and fonts, system report, visual pass, then CI (EP-004) |
| [grok-integration](../prd-grok-integration.md) | Windows replay of the shim fix (EP-001), CI (EP-006) |
| [mcp-removal](../prd-mcp-removal.md) | Windows: MSI, signing, upgrade purge (EP-007) |
| [opencode-integration](../prd-opencode-integration.md) | CI (EP-005) |
| [program-resume](../prd-program-resume.md) | Windows: owner checks, exit watch, private files, PowerShell handoff (EP-007) |
| [rex-protocol-alignment](../prd-rex-protocol-alignment.md) | Fedora live run, Linux-only checks, changelog, CI (EP-007, EP-008) |
| [smooth-pane-scrolling](../prd-smooth-pane-scrolling.md) | optional: Arthur's own device traces (EP-009) |
| [vibe-integration](../prd-vibe-integration.md) | CI (EP-007) |

**Outcome:** every feature on `main` is proven on each platform it ships on, so the next release carries no unproven platform.

**Done when:**
- Every Windows-only check of grok, program-resume, mcp-removal and the GPUI upgrade passes on Arthur's Windows 11 machine, each with its evidence in its task's notes.
- Antigravity's hooks and its resume pass on the Scaleway Apple silicon Mac.
- Every Rex protocol path passes live on Fedora with real agents, and `CHANGELOG.md` describes the resume model.
- One `run_tests` run on `main` is green, its macOS and Windows logs show a `PASS` line for each platform test the PRDs name, no flake counts as a pass, and the nextest quarantine holds no goose test.

**Not now:** new features or fixes outside these checks (a defect a check finds is fixed in that task, with a test that fails first); the goose release that ships OSC 7577, which waits on goose's maintainers; Arthur's own scroll traces, optional.

## Decisions

| Decision | Choice | Why |
|---|---|---|
| Shape | One feature, its tasks grouped by machine, in place of eleven PRDs | Arthur, 2026-12-16: one Windows session and one CI run each cover several PRDs |
| Evidence | Local and untracked, under `tasks/<feature>-evidence/` on the machine that ran the check; the task's notes name it and quote what it shows | R6.4 keeps screenshots and logs out of the repository |
| GPUI comparisons | "Both pins" means `main` against a build of the old pin `703b5ac3` (`origin/feat/gpui-703b5ac3`) | The PRD compares the upgrade with the pin it replaced |
| Rex documentation | `runtimes/README.md` no longer exists (R6.4), so the resume model is described in `CHANGELOG.md` only | The descriptor guide's criteria of rex-protocol-alignment US-029 have no file left to edit |

**References:** the eleven frozen PRDs above, whose acceptance criteria each task restates in short; `RULES.md` (R3.2 and R3.3 on platforms and real hardware, R7.1 to R7.3 on tests and flakes, R8.1 and R8.2 on attribution and issue links); `.github/workflows/run_tests.yml` for the job names.

**Unknowns:**
- When CI can serve as proof: Arthur ruled on 2026-12-15 that it cannot while the Rex client/server work changes the code (test-suite-speedup PRD, Changelog 1.3). The CI task assumes the same rule here and waits for that work to land; Arthur can lift it.
- The Windows release signing check of mcp-removal needs a release dry-run; whether Arthur wants one before the next real release is his call.
