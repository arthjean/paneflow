# macOS signing & notarization runbook (US-023)

One-time setup, secret rotation, and expiration tracking for the PaneFlow
macOS release pipeline. The macOS leg (`release-macos.yml`, called by
`release.yml`) signs and notarizes every `aarch64-apple-darwin` `.app`
produced by `scripts/bundle-macos.sh` with the five `APPLE_*` secrets of the
`release` environment. When a secret is missing, `detect-macos-signing.sh`
fails a tag-push release outright. Only a `workflow_dispatch` dry-run
continues, builds an unsigned `.app`, and records it in the job summary.

This document is operator-only. Application code never reads from any of
the files described here.

---

## 1. What gets signed

`scripts/bundle-macos.sh` produces a flat bundle:

```
dist/PaneFlow.app/Contents/
  MacOS/paneflow
  MacOS/paneflow-host
  PlugIns/PaneflowDockTile.docktileplugin
  Info.plist
  Resources/PaneFlow.icns
  Resources/LICENSE
  Resources/APP_THIRD_PARTY_NOTICES.md
  Resources/THIRD_PARTY_NOTICES.md
  Resources/CRATE_LICENSES.md
```

`scripts/sign-macos.sh` runs in two passes:

1. **Inside-out walk** under `Contents/MacOS`, `Contents/Frameworks`,
   `Contents/Helpers`, `Contents/PlugIns`, and `Contents/XPCServices`. A
   `.docktileplugin` is signed as a whole bundle, with the hardened runtime
   and without entitlements; the walk skips the files inside it. The Dock
   tile plug-in is the only one today. Every `.framework`, every `.xpc`,
   and every file with the user-execute bit (other than a `.dylib`) is then
   signed with the hardened runtime and `--entitlements`. That covers
   `paneflow` and `paneflow-host`: files are picked by their execute bit,
   not by their Mach-O type.
2. **Top-level sign** - the `.app` bundle itself, with `--entitlements`
   bound and the hardened runtime enabled.

`scripts/notarize-macos.sh` then submits the bundle to `notarytool`,
waits, staples the ticket, and runs `spctl --assess --type exec --verbose`
as a Gatekeeper smoke test.

### The browser runtime

The browser runtime ships apart from the app (`browser-runtime.yml`, on a
`browser-runtime-v<semver>` tag) and is signed with the same Developer ID.
`scripts/bundle-browser-host-macos.sh` builds `paneflow-browser-host.app`:
the host, the Chromium Embedded Framework under `Contents/Frameworks`, and
five helper applications (`paneflow-browser-host Helper`, `Helper (Alerts)`,
`Helper (GPU)`, `Helper (Plugin)`, `Helper (Renderer)`).
`scripts/sign-browser-runtime-macos.sh` signs it inside-out with the hardened
runtime and a secure timestamp: the framework's dylibs, the framework, each
helper with its entitlements from `packaging/browser-runtime/macos/`, then the
host with `host.entitlements`. It ends with
`scripts/verify-macos-signatures.sh`, which fails on any Mach-O without a
valid signature; the workflow runs it again with `--team-id` after
`scripts/notarize-macos.sh` has notarized and stapled the bundle. The app
installs a runtime only when `codesign` finds a valid signature whose leaf
names Team ID `228F9H5P95` (`crates/paneflow-browser-runtime/src/trust.rs`).
Sign a local bundle ad hoc with `--identity -`; it never passes that check.
A dispatch of `browser-runtime.yml` (Actions, "Run workflow", with a
version) is a dry-run: it signs and notarizes the macOS bundle with the
Developer ID, minisigns the archive with a key generated in the job and
discarded (never the release key, so no application installs it), and keeps
it for one day as the workflow artifact `browser-runtime-aarch64-apple-darwin`,
without publishing anything. It runs in the `release` environment, so that
environment must allow the branch dispatched from.

## 2. Entitlements files

Two entitlements plists live under `packaging/macos/`. Only the release
variant ships to users. **The dev variant is local-only and must never be
sent to notarytool.**

| File | When to use | Notable keys |
|---|---|---|
| `paneflow.entitlements` | Tagged `v*` releases (default for `sign-macos.sh`). | `app-sandbox=false`, `automation.apple-events`, `cs.allow-jit`, `cs.allow-unsigned-executable-memory`, `device.audio-input`. |
| `paneflow.dev.entitlements` | **Local only.** Use when you need to attach `lldb` to a signed build on your own machine. | Adds `com.apple.security.get-task-allow=true` and `cs.allow-dyld-environment-variables`. **Notarization rejects any bundle carrying `get-task-allow`** - never use for distribution. |

The `cs.*` block is required for any GPUI / wgpu app under the hardened
runtime: GPUI compiles `MTLComputePipelineState` objects at first use,
which Apple classifies as JIT.

`device.audio-input` lets programs run in a pane record from the
microphone: macOS attributes their requests to PaneFlow, and the hardened
runtime denies audio input without this key. It pairs with
`NSMicrophoneUsageDescription` in `assets/Info.plist`, without which macOS
denies the request without prompting.

## 3. One-time onboarding

1. **Apple Developer account.** Decided 2026-04-18: **Individual / Sole
   Proprietor**, owner email `arthur.jean@strivex.fr`. Membership active,
   D-U-N-S not required for this account type.
2. **Generate a Developer ID Application certificate.**
   - Xcode → Settings → Accounts → Manage Certificates → `+` → "Developer
     ID Application".
   - Common name will be `Developer ID Application: <your name> (TEAMID)`.
   - Note the **Created** and **Expires** dates. Set a calendar reminder
     for 60 days before expiry - Gatekeeper rejects releases signed with
     an expired certificate.
3. **Export to `.p12`.** Keychain Access → Login → expand the cert → right-
   click the private key (the disclosure-triangle child) → Export. Choose
   `.p12`, set a strong password, save to a temp file. Memorize the
   password into your password manager **before** you upload anything.
4. **Encode it into the `release` environment.** The signing jobs
   (`release-macos.yml` and the `sign_macos` job of `browser-runtime.yml`)
   run in the `release` environment and read their secrets from it. An
   environment secret overrides a repository secret of the same name, so a
   value set at the repository level is never used. Prefer the `gh` CLI to
   avoid putting the encoded `.p12` in the system clipboard (Universal
   Clipboard syncs to every signed-in Apple device, and most clipboard
   managers retain history):
   ```bash
   gh secret set APPLE_DEVELOPER_CERT_P12 --env release < <(base64 -i developer-id.p12)
   ```
   If `gh` is unavailable, write to a temp file, paste it into
   Settings → Environments → `release` → Environment secrets, and shred:
   ```bash
   base64 -i developer-id.p12 > /tmp/cert.b64
   # Open https://github.com/<owner>/<repo>/settings/environments,
   # choose `release`, and paste the contents into APPLE_DEVELOPER_CERT_P12.
   shred -u /tmp/cert.b64   # or `rm -P /tmp/cert.b64` on macOS
   ```
5. **Generate an app-specific password** at
   <https://account.apple.com/account/manage> → Sign-In and Security →
   App-Specific Passwords. Label it "PaneFlow Notarization". Save the
   16-character output to your password manager.
6. **Locate your Team ID** at <https://developer.apple.com/account>
   under Membership Details → Team ID. 10 alphanumeric characters.
7. **Populate the five secrets** of the `release` environment, with
   `gh secret set <NAME> --env release` or under Settings → Environments →
   `release`:

   | Secret | Source | Notes |
   |---|---|---|
   | `APPLE_DEVELOPER_CERT_P12` | The base64 `.p12` from step 4 | Base64. |
   | `APPLE_DEVELOPER_CERT_PASSWORD` | The password set during `.p12` export | |
   | `APPLE_ID` | `arthur.jean@strivex.fr` | The account that owns the membership. |
   | `APPLE_APP_SPECIFIC_PASSWORD` | App-specific password from step 5 | NOT the Apple ID login password. |
   | `APPLE_TEAM_ID` | From step 6 | Plain text, no quotes, no spaces. |
8. **Re-run the release workflow** (Actions → `release` → "Re-run failed
   jobs" on the tag's run). The `Detect macOS signing secrets` step should
   now log `All 5 Apple signing secrets are present - will sign + notarize.`
   and the sign and notarize steps should run.
9. **First-time verification.** Download the published `.dmg` on a clean
   macOS machine, open it, drag to `/Applications`, double-click. Expected:
   no Gatekeeper prompt, app launches. If you see a prompt, the
   notarization ticket is missing - look at the `Notarize + staple macOS
   .app bundle` step's `notarytool log` output for the cause.

## 4. Local dev signing (no CI)

If you need to sign a build on your own machine - typically when
attaching `lldb` to a hardened-runtime binary - use the `.dev`
entitlements:

`bundle-macos.sh` requires both binaries, the crate license file, and a
`--version` equal to the version the binaries report (`paneflow --version`
prints `paneflow <workspace version>`):

```bash
cargo build --release --target aarch64-apple-darwin -p paneflow-app -p paneflow-host
scripts/generate-crate-licenses.sh aarch64-apple-darwin target/licenses/CRATE_LICENSES.md
VERSION="$(target/aarch64-apple-darwin/release/paneflow --version | cut -d' ' -f2)"
bash scripts/bundle-macos.sh --version "$VERSION" --arch aarch64

# Provide your secrets via env (replace with real values):
export APPLE_DEVELOPER_CERT_P12="$(base64 -i ~/secrets/dev-id.p12)"
export APPLE_DEVELOPER_CERT_PASSWORD='...'
export APPLE_TEAM_ID='ABCDE12345'

bash scripts/sign-macos.sh \
    --entitlements packaging/macos/paneflow.dev.entitlements \
    dist/PaneFlow.app

# DO NOT notarize a dev build - get-task-allow guarantees rejection.
```

Once signed with the dev entitlements you can `lldb -- dist/PaneFlow.app/Contents/MacOS/paneflow`.

## 5. Periodic maintenance

| Cadence | Task |
|---|---|
| **Every 12 months** | Rotate `APPLE_APP_SPECIFIC_PASSWORD`. App-specific passwords have no hard expiry but a yearly rotation matches the cert renewal cycle and limits credential blast radius. |
| **Per cert expiry (typically 1-3 years)** | Re-run §3 steps 2-4 to mint a new `.p12`, then update `APPLE_DEVELOPER_CERT_P12` and `APPLE_DEVELOPER_CERT_PASSWORD`. **Releases already in the wild keep working** - notarization tickets are timestamped and remain valid past cert expiry. |
| **On Apple ID password change** | Old app-specific passwords are NOT auto-revoked by an Apple ID password change (Apple's design), but rotate to be safe: revoke at account.apple.com → Sign-In and Security → App-Specific Passwords → trash icon, generate a new one, update `APPLE_APP_SPECIFIC_PASSWORD`. |
| **On Team ID change** | Should never happen for an individual account, but if you migrate to a Company account later, regenerate the cert under the new team and update both `APPLE_TEAM_ID` and `APPLE_DEVELOPER_CERT_P12`. |

## 6. Troubleshooting

- **`notarytool submit` returns `Invalid` with `The binary is not signed`.**
  The bundle reached Apple but a nested binary was unsigned. Run
  `codesign --verify --deep --strict --verbose=2 dist/PaneFlow.app` on the
  pre-submitted bundle to find the offender. If a new helper was added,
  confirm it lives under `Contents/Frameworks` / `Contents/Helpers` /
  `Contents/PlugIns` / `Contents/XPCServices` so the inside-out walk in
  `sign-macos.sh` picks it up automatically.
- **`The signature does not include a secure timestamp`.** The signing
  step ran but `--timestamp` was missing or Apple's TSA was unreachable.
  Re-run the leg; transient TSA failures usually clear within minutes.
- **`The executable requests the com.apple.security.get-task-allow
  entitlement`.** A dev build was sent to notarytool by accident - the
  `.dev` entitlements made it into CI. Verify the `Sign macOS .app bundle`
  step of `release-macos.yml` passes no `--entitlements` flag, so
  `sign-macos.sh` falls back to its default, `paneflow.entitlements`.
- **`error reading entitlements`** during codesign. The `.entitlements`
  file is malformed XML. `plutil -lint packaging/macos/*.entitlements`
  on the affected file. The sign script `plutil`-lints before signing,
  so a clean local run will surface the same error before CI.
- **`spctl --assess` returns `rejected`** after a successful staple. The
  ticket attached but Apple's revocation feed considers the cert
  invalid. Check certificate validity at developer.apple.com and your
  local clock (a desynchronized runner clock can spuriously reject
  valid tickets).

## 7. Related files

- `scripts/sign-macos.sh` - codesign driver (inside-out walk + parent sign).
- `scripts/notarize-macos.sh` - notarytool + staple + `spctl --assess`.
- `scripts/bundle-macos.sh` - produces the `.app` consumed by the two scripts above.
- `.github/workflows/release-macos.yml` - `Detect macOS signing secrets` /
  `Sign macOS .app bundle` / `Notarize + staple macOS .app bundle` /
  `Record unsigned macOS build in job summary` steps.
- `packaging/macos/paneflow.entitlements` (shipped) and
  `paneflow.dev.entitlements` (local only) - the two entitlements variants.
- `assets/Info.plist` - release bundle ID `io.github.arthurdev44.paneflow`.
- `scripts/sign-browser-runtime-macos.sh`, `scripts/verify-macos-signatures.sh`,
  `scripts/test-macos-signature-check.sh` and `packaging/browser-runtime/macos/` -
  the browser runtime's signing, its per-Mach-O check and that check's self-test.
