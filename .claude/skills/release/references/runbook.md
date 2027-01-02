# Paneflow release runbook

The mechanical shell blocks behind a release. `.claude/skills/release/SKILL.md`
sequences them, owns the notes and the site, and keeps every recovery move in
`.claude/skills/release/references/red.md`. This file holds only what is
pasted into a shell. The per-platform signing runbooks sit beside
it in this directory; the engine runbooks are in `.agents/skills/maintainer/references/`.

Prerequisites, once: `gh auth status` reports `repo` scope, the signing and
publishing secrets listed in `scripts/configure-release-environment.sh` are
populated in the `release` environment, `POSTHOG_API_KEY` is a repository
secret, and a container runtime (`podman` or `docker`) is installed for
Step 7.

## Supported release targets

Cross-reference `.github/workflows/release-linux.yml`,
`release-macos.yml` and `release-windows.yml`, one per platform.

| Target | Status | Ships | Gate |
|---|---|---|---|
| `x86_64-unknown-linux-gnu` | Active | .deb, .rpm, AppImage, .tar.gz | Hard-required |
| `aarch64-unknown-linux-gnu` | Active | .deb, .rpm, AppImage, .tar.gz | Hard-required |
| `aarch64-apple-darwin` | Active | .dmg | Hard-required |
| `x86_64-pc-windows-msvc` | Active | signed .msi | Hard-required |
| `x86_64-apple-darwin` | Closed | | Reopen only with Intel DMG signing and a widened Homebrew cask |
| `aarch64-pc-windows-msvc` | Closed | | Reopen only with GPUI DX11 ARM64 reliability, signing, and runner coverage |

Hard-required means a failure blocks the release: the
`Draft Release` job waits on every leg. Do not re-add a closed
target as a best-effort leg; reopening one needs an artifact path, a signing
path, a docs update, and a release-gate decision in the same change.

## The `release` environment

Every signing and publishing secret (`APPLE_*`, `AZURE_*`, `GPG_*`, `R2_*`,
`CLOUDFLARE_*`, `HOMEBREW_TAP_DEPLOY_KEY`, and `MINISIGN_SECRET_KEY`) belongs
to the `release` environment, which only the branch `main` and the tags `v*`
may deploy to. The jobs that consume them declare the environment:

- `build` in each of `release-linux.yml`, `release-macos.yml` and
  `release-windows.yml`, only when it is called with `signed: true`.
- `draft` in `release.yml`, `publish` in `publish-release.yml`, and `publish`
  in `publish-linux-packages.yml` and `publish-homebrew.yml`.

`release.yml` runs on a `v*` tag only and always signs: a missing secret
fails its leg. `test-packages.yml` calls the same three build workflows with
`signed: false`, so its builds declare no environment, receive no signing
secret, and produce unsigned packages that no workflow publishes.

The move to the environment is done: on 2026-12-07 the repository level
held only `POSTHOG_API_KEY` and `SCREEN_CATALOG_MINISIGN_SECRET_KEY`.
`scripts/configure-release-environment.sh` holds the exact `gh api` calls,
to check the setup or to apply it again:

```bash
bash scripts/configure-release-environment.sh status
bash scripts/configure-release-environment.sh policy
```

`status` is read-only: it prints the deployment policy and, for each secret,
whether it lives in the repository, the environment, or both, followed by the
commands that would complete the move. Set or rotate a secret only in the
environment, with `gh secret set NAME --repo ... --env release`, which reads
the value from stdin (`< file` for the P12 and the armored GPG key). An
environment secret overrides a repository secret of the same name, so a
value written at the repository level never reaches a signing job, and a
repository copy left behind would be readable by a job without the
environment.

To check the policy after a change:

1. Push an `-rc.N` tag whose version `Cargo.toml` carries, and check that
   every leg signs. The release stays a draft until `publish-release.yml`
   runs: delete the draft and the tag if it was only a check.
2. Dispatch `publish-linux-packages.yml` from a scratch branch and check that GitHub refuses
   the `release` deployment. Run it only after `policy`: without the policy,
   this dispatch publishes.

`MINISIGN_SECRET_KEY` is read only by the `draft` job of `release.yml`. `R2_*`,
`CLOUDFLARE_*` and `HOMEBREW_TAP_DEPLOY_KEY` are read only by `Publish Linux Packages`
and `Publish Homebrew Cask`.

## Draft, digests, attestation, and immutable releases

No user sees a release before its exact files are tested:

1. `scripts/require-unpublished-release.sh` fails when the tag's release is
   already published, so a re-run never replaces a published asset. A draft
   left by an earlier attempt is replaced.
2. Every asset is signed with minisign, then uploaded to a draft release.
3. `scripts/verify-release-digests.sh` compares the `digest` GitHub computed
   for each uploaded asset with the SHA-256 of the file the run built, and the
   two asset sets. On a mismatch the job fails and the draft stays for
   inspection: `gh release view "v$VERSION" --json assets`, then
   `gh release delete "v$VERSION" --yes`, which keeps the tag, and re-run the
   failed jobs.
4. `actions/attest-build-provenance` attests every asset. Users verify a
   download with `gh attestation verify <file> --repo arthjean/paneflow
   --signer-workflow arthjean/paneflow/.github/workflows/release.yml`.
5. `Release` ends there, on a draft, and starts `Test Packages` on its files.
   When every test passes, that run records the SHA-256 of each file it
   tested as the artifact `tested-assets`.
6. `Publish Release`, started by hand, requires green `Test`, `Audit` and
   `Test Packages` runs on the commit of the tag, and a draft that holds
   exactly the files of `tested-assets`. Only then does it publish the draft.

Immutable releases are not enabled yet: on 2026-12-07,
`gh api repos/arthjean/paneflow/immutable-releases` returned
`{"enabled":false,"enforced_by_owner":false}`, and v0.20.0 is not immutable.
Until they are, only `scripts/require-unpublished-release.sh` stops a re-run
from replacing a published asset, and an assets or tag change made by hand
on GitHub is not blocked. Once enabled, a release's assets and its tag can no
longer be changed or deleted after step 6. Arthur enables it once:

```bash
gh api -X PUT repos/arthjean/paneflow/immutable-releases
gh api repos/arthjean/paneflow/immutable-releases
```

The second command prints `{"enabled":true,...}`. The title and the notes of
a published release stay editable, so a mistake in the curated
note can still be corrected after publication. Either way, a tag is deleted and re-created at a fix
commit only while its release is still a draft or absent. A problem found
after publication ships as a patch version.

## Step 1 - Bump and commit

Work on `main`, clean and current, with every change for the release
already merged. Run from the repository root: the `sed` and the changelog
writes use relative paths.

```bash
cd "$(git rev-parse --show-toplevel)"
VERSION="X.Y.Z"
[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-(rc|alpha|beta)\.[0-9]+)?$ ]] \
  || { echo "invalid VERSION='$VERSION'"; return 1 2>/dev/null || exit 1; }
TODAY="$(date -u +%F)"

sed -i "s/^version = \".*\"$/version = \"$VERSION\"/" Cargo.toml

cat > /tmp/paneflow-changelog-entry.txt <<EOF
paneflow ($VERSION-1) stable; urgency=medium

  * Release v$VERSION. See GitHub release notes for the full diff.

 -- Arthur Jean <arthur.jean@strivex.fr>  $(LC_TIME=C date -R)

EOF
cat /tmp/paneflow-changelog-entry.txt debian/changelog > debian/changelog.new
mv debian/changelog.new debian/changelog

cargo check --workspace --offline
```

The `sed` changes the `[workspace.package]` version of the root
`Cargo.toml`, which the crates that declare `version.workspace = true`
inherit. Crates with a literal `version` keep it: `paneflow-api`,
`paneflow-dock-tile`, `paneflow-home`, `paneflow-layout`,
`paneflow-minisign` and `paneflow-script` stay at `0.1.0`.

The Debian stanza format is strict:
`name (VERSION-REVISION) DISTRIBUTION; urgency=LEVEL`, and the trailer needs
two spaces before an RFC 2822 date in the C locale.

Three edits the block does not make:

- `CHANGELOG.md`: rename `## [Unreleased]` to `## [X.Y.Z] - YYYY-MM-DD` and
  open a fresh empty `## [Unreleased]` above it.
- `assets/io.github.arthurdev44.paneflow.metainfo.xml`: prepend a
  `<release version="X.Y.Z" date="YYYY-MM-DD">` entry under `<releases>`,
  with a one-paragraph summary and a short `<ul>`. `audit.yml`
  runs `appstreamcli validate` on it, so validate it locally first when
  `appstreamcli` is installed.
- The GitHub release notes, written by the skill outside the repository.

Then gate, commit, and push:

```bash
cargo fmt --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo nextest run --workspace --locked --profile ci
git add Cargo.toml Cargo.lock debian/changelog CHANGELOG.md \
  assets/io.github.arthurdev44.paneflow.metainfo.xml
git commit -m "chore: bump version to v$VERSION"
git push origin main
```

Read the test output, not just the exit code: nextest exits 0 on a skipped
test.

## Step 2 - Tag and push

```bash
git tag -a "v$VERSION" -m "Release v$VERSION"
git push origin "v$VERSION"
```

The tag push starts three workflows: `Release` builds, signs and leaves a
draft; `Test` runs every job, whatever the commit changed; `Audit` checks the
workflows, the scripts, the sources, the dependencies and the packaging
metadata. A tag with `-rc.N`, `-alpha.N`, or `-beta.N` makes a prerelease,
which never reaches apt, rpm or Homebrew.

`Test Packages` also runs every night, and on a pull request that touches the
packaging, with unsigned packages built from that commit: a packaging defect
shows before the tag. To run it on the head of `main` before tagging:

```bash
gh workflow run test-packages.yml --ref main
```

## Step 3 - Watch the builds and the tests

`Release` fails within a minute, in `preflight`, when the tag is not `v`
followed by the `Cargo.toml` version. Its `draft` job refuses to run if the
tag was moved to another commit while the builds were in flight.

```bash
SHA="$(git rev-parse "v$VERSION^{commit}")"
for wf in release.yml test.yml audit.yml test-packages.yml; do
  gh run list --workflow="$wf" --branch "v$VERSION" --commit "$SHA" --limit=1 \
    --json databaseId,status,conclusion,url \
    --jq ".[] | \"$wf \(.databaseId) \(.status) \(.conclusion) \(.url)\""
done
```

Watch each one with `gh run watch --exit-status <databaseId>`.
`test-packages.yml` appears once `Release` has made its draft. It installs the
signed files on five Linux distributions, macOS and Windows, installs the
server on x86_64 and aarch64, and updates the latest release to the new one
on Linux and Windows. Its build jobs read `skipped` there: it tests the files
of the release instead of building its own.

Read the annotations of a green `Release` run. A missing signing secret fails
its leg, so the warnings a green release can carry come from the network
retries of `scripts/ci-retry-network.sh`. The release declares
`cache-mode: none`, so no cache step runs and none can annotate the run.

## Step 4 - Verify the draft

```bash
gh release view "v$VERSION" --json isDraft,isPrerelease,assets \
  --jq '{draft:.isDraft, pre:.isPrerelease, assets:(.assets|length)}'
gh release view "v$VERSION" --json assets --jq '.assets[].name' | sort
```

Primary artifacts, each with a `.sha256` sidecar and a `.minisig`
signature, each AppImage also with an `.AppImage.zsync`:

```
paneflow-X.Y.Z-aarch64.AppImage
paneflow-X.Y.Z-aarch64.deb
paneflow-X.Y.Z-aarch64.rpm
paneflow-X.Y.Z-aarch64.tar.gz
paneflow-X.Y.Z-x86_64.AppImage
paneflow-X.Y.Z-x86_64.deb
paneflow-X.Y.Z-x86_64.rpm
paneflow-X.Y.Z-x86_64.tar.gz
paneflow-X.Y.Z-aarch64-apple-darwin.dmg
paneflow-X.Y.Z-x86_64-pc-windows-msvc.msi
```

The Linux legs also publish the server and the relay on their own, for a
machine without a screen, for `amd64` and `arm64`, and the script that
installs the server:

```
paneflow-server-X.Y.Z-linux-<amd64|arm64>.<deb|rpm|tar.gz>
paneflow-relay-X.Y.Z-linux-<amd64|arm64>.<deb|rpm|tar.gz>
paneflow-server-install.sh
paneflow-server-latest.txt
```

The Windows leg also publishes the libghostty provenance report, with its
`.sha256` and `.minisig`:

```
paneflow-X.Y.Z-x86_64-pc-windows-msvc.libghostty-provenance.json
```

That makes 77 assets: 10 application artifacts, 12 server and relay packages,
the two install script files and the report, each with its two sidecars, plus
the two `.AppImage.zsync` files. v0.20.0, before the server packages, carried
35.

The updater up to 0.20 installs the first asset whose name ends in
`-<arch><suffix>`, such as `-x86_64.deb`, whatever its beginning. A server or
relay package named that way would replace the application, so those names end
in `-linux-amd64` or `-linux-arm64`. `scripts/test-ci-scripts.sh` applies that
rule to the full list.

The in-app updater matches assets by their `-<arch>.<format>` suffix
(`src-app/src/update/checker.rs`), so a renamed or missing asset breaks
every user's upgrade. `scripts/verify-release-digests.sh` blocks publication
when the draft differs from the tested files, but it does not compare
them with an expected list of names: a step that stopped staging an asset
would pass it. The count and the sorted list here are that check.

To try the release before publishing it, download the installer from the
draft and install it over the current version:

```bash
gh release download "v$VERSION" --pattern '*.msi' --dir <folder>
```

## Step 5 - Publish

Only after Arthur approves the draft:

```bash
gh workflow run publish-release.yml --ref main -f tag="v$VERSION"
gh run list --workflow=publish-release.yml --limit=1 --json databaseId,status,url
```

It refuses, and publishes nothing, unless `Test`, `Audit` and `Test Packages`
are green on the commit of the tag and the draft holds the tested files. For
a stable tag it then starts the two package channels:

```bash
gh api repos/arthjean/paneflow/releases/latest --jq .tag_name
for wf in publish-linux-packages.yml publish-homebrew.yml; do
  gh run list --workflow="$wf" --event=workflow_dispatch --limit=1 \
    --json databaseId,status,conclusion,createdAt \
    --jq ".[] | \"$wf \(.databaseId) \(.status) \(.conclusion) \(.createdAt)\""
done
```

## Step 6 - Verify the published streams

```bash
bash scripts/verify-published-streams.sh "$VERSION"
```

This is the script that `publish-linux-packages.yml` (apt and rpm) and
`publish-homebrew.yml` (cask) run after they publish. It reads every file with a
cache-busting query, so the Cloudflare edge cache cannot hide a stale stream,
and checks:

- apt: `InRelease` verifies against `packaging/paneflow-release.asc`, each
  `binary-<arch>/Packages.gz` matches the SHA-256 that the signed `InRelease`
  lists, and both architectures list `X.Y.Z-1` of `paneflow`,
  `paneflow-server` and `paneflow-relay`;
- rpm: `repomd.xml.asc` verifies, the primary metadata matches the SHA-256 of
  the signed `repomd.xml`, and it lists `X.Y.Z` of the three packages for
  `x86_64` and `aarch64`;
- cask: `Casks/paneflow.rb` in `arthjean/homebrew-paneflow` declares
  `version "X.Y.Z"` and a real `sha256`, read through the GitHub API with
  `GH_TOKEN` or the `gh` login.

A stream still stale after 5 attempts 60 s apart fails with its name. Pass
`--stream apt`, `--stream rpm` or `--stream cask` to check a single stream;
`PANEFLOW_VERIFY_ATTEMPTS` and `PANEFLOW_VERIFY_INTERVAL_SECONDS` change the
retry budget. The script refuses a prerelease version: the chained runs never
publish one, and a prerelease dispatched to `publish-linux-packages.yml` by hand is
checked by hand.

## Step 7 - Install from a user's position

`Test Packages` already installs the built files. This step installs the
published packages off `pkg.paneflow.dev`. The `ubuntu:22.04` and
`fedora:40` tags are mutable; pin by digest only when reproducing a
failure against a specific base image.

```bash
R="$(command -v podman || command -v docker)"

"$R" run --rm ubuntu:22.04 bash -c '
  set -euo pipefail
  apt-get update -qq
  apt-get install -y --no-install-recommends ca-certificates curl
  curl -fsSL https://pkg.paneflow.dev/gpg > /usr/share/keyrings/paneflow-archive.asc
  echo "deb [signed-by=/usr/share/keyrings/paneflow-archive.asc] https://pkg.paneflow.dev/apt stable main" \
    > /etc/apt/sources.list.d/paneflow.list
  apt-get update
  apt-get install -y paneflow
  paneflow --version
'

"$R" run --rm fedora:40 bash -c '
  set -euo pipefail
  cat > /etc/yum.repos.d/paneflow.repo <<EOF
[paneflow]
name=Paneflow
baseurl=https://pkg.paneflow.dev/rpm
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=https://pkg.paneflow.dev/gpg
EOF
  rpm --import https://pkg.paneflow.dev/gpg
  dnf install -y paneflow
  paneflow --version
'
```

There is no hosted `paneflow.repo` descriptor: the RPM's own `%post`
(`packaging/rpm/postinst.sh`) writes `/etc/yum.repos.d/paneflow.repo` after
a first install from a GitHub Release, which is why the Fedora block writes
it by hand. Both commands must exit 0 and print `paneflow X.Y.Z`.

## Workflow layout

Each workflow has one job to do. A release builds, signs and drafts; the
tests and the audits live in their own workflows, and publication reads
their results.

| File | Starts on | What it does |
|---|---|---|
| `test.yml` | push, pull request, `v*` tag, nightly, by hand | Style, tests and rendering of the code. A tag, a nightly and a manual run play every job |
| `audit.yml` | push, pull request, `v*` tag, nightly, by hand | Workflows, CI scripts, sources, dependencies, packaging metadata |
| `test-packages.yml` | pull request that touches packaging, nightly, by hand, and `release.yml` | Installs and updates the packages: unsigned ones it builds, or the files of a release |
| `release.yml` | `v*` tag | `preflight`, one call per platform, `draft`, then starts `test-packages.yml` |
| `publish-release.yml` | by hand | Publishes a tested draft, then starts the two package channels |
| `publish-linux-packages.yml`, `publish-homebrew.yml` | `publish-release.yml`, or by hand | apt and rpm, and the cask |

The builds live in three reusable workflows, which `release.yml` calls with
`signed: true` and `test-packages.yml` with `signed: false`:

| File | Secrets it receives for a release |
|---|---|
| `release-linux.yml` | `POSTHOG_API_KEY`, `GPG_PRIVATE_KEY`, `GPG_PASSPHRASE`, `GPG_KEY_ID` |
| `release-macos.yml` | `POSTHOG_API_KEY`, the five `APPLE_*` secrets |
| `release-windows.yml` | `POSTHOG_API_KEY`, the six `AZURE_*` secrets |

`release.yml` maps each secret by name and never passes `secrets: inherit`,
so a platform never sees the keys of another. The mapping only names the
secret: the value a signing job reads is the one of the `release` environment
it declares. A called workflow gets the tag, the commit and the
`signed` flag as inputs (`release-windows.yml` also gets `msi_version`), because the `env` of the caller does not reach it,
and it may not ask for more permissions than its caller grants: GitHub
refuses to start such a run.

In the run view a called job reads `Windows / Build x86_64-pc-windows-msvc`.
When one platform fails, "Re-run failed jobs" re-runs the failed jobs of that
platform and the jobs that depend on them, and keeps the artifacts of the two
others. `scripts/check-workflows.sh` holds the structure: `release.yml` stays
at 400 lines or fewer, no call inherits secrets, no platform workflow tests
`runner.os`, and all four files declare `cache-mode: none`.

## Release scripts

Most steps of the release workflows call a script under `scripts/`, so a
step can be run and debugged from a checkout. A few short steps stay inline
in the YAML (the draft upload in `release.yml`, the
`.deb` and `.rpm` packaging in `release-linux.yml`, for example). Run every
script from the repository root. A bash script that takes arguments prints
its usage when called with the wrong ones; the PowerShell scripts need
PowerShell 7 and take named parameters. A secret is always read from the
environment, never from an argument.

| Script | Arguments | Environment | What it does |
|---|---|---|---|
| `release-preflight.sh` (fixtures) | `<tag> <sha>` | `GITHUB_REPOSITORY`, `GH_TOKEN` | Fails on a tag that does not match the `Cargo.toml` version of the commit |
| `require-secrets.sh` (fixtures) | `<name>...` | the named variables | Fails, and names them, when a signing secret is missing |
| `check-minisign-pubkeys.sh` | none | `PANEFLOW_MINISIGN_PUBKEY`, `PANEFLOW_MINISIGN_PUBKEY_NEXT` | Fails when the update public key every binary embeds is empty or malformed; the `_NEXT` rotation slot may be empty |
| `build-icons.sh` | none | | Regenerates the icons from the masters, on every leg before packaging |
| `generate-crate-licenses.sh` | `<target> <out-file> [--metadata <json>] [--relay]` | | Writes `CRATE_LICENSES.md`, the license texts of the crates the target's binaries link, which every package must ship. `--relay` covers the relay alone |
| `ci-retry-network.sh` (fixtures) | `<command> [args...]` | | Runs a command and retries it on a transient network failure, with a `::warning::` per retry |

`scripts/test-ci-scripts.sh` runs the scripts marked "fixtures" against
fixtures, on any machine.

### Linux legs (`release-linux.yml`)

The two Linux legs build in the `ubuntu:22.04` image on an `ubuntu-24.04`
host, so every binary and every library the AppImage bundles comes from
Ubuntu 22.04, the floor `packaging/debian/postinst` promises.

The relay builds in a cargo call of its own. In one call with the application,
cargo would merge their features and turn on `ring-ml-kem` and
`platform-verifier` in the application and the server.

The container costs nothing measurable. `cargo build --release` took 13 min
22 s (x86_64) and 11 min 21 s (aarch64) on the `ubuntu-22.04` hosts of run
43070193687, and between 10 min 58 s and 13 min 40 s (x86_64) and between
10 min 48 s and 11 min 29 s (aarch64) in the container, over runs
43173633556, 43177326821 and 43182204818: at most 2 % slower. Preparing the
container adds about 10 s. In run 43182204818 `check-glibc-floor.sh` read
2.35 as the highest glibc symbol version of `paneflow` on both targets, and
2.34 for `paneflow-host` and the three helpers it embedded then (two since
the MCP helper was removed).

| Script | Arguments | Environment | What it does |
|---|---|---|---|
| `check-appstream-version.sh` | none | | Fails when the top `<release>` of the AppStream metainfo is not the workspace version |
| `check-glibc-floor.sh` (fixtures) | `<floor> <elf>...`, for example `2.35 target/<triple>/release/paneflow` | `OBJDUMP` to use another objdump | Fails and names each symbol that needs a glibc newer than the floor |
| `verify-libghostty-package.sh` | `--binary <elf> --notice <file>` | | Checks that the binary links the pinned libghostty statically and that the notice names it |
| `bundle-tarball.sh` | `[version]` | `ARCH`, `TARGET` | Builds the `.tar.gz`; the version defaults to the one in `Cargo.toml` |
| `bundle-appimage.sh` | `<version>` | `ARCH`, `TARGET` | Builds the `.AppImage` and its `.zsync` with the pinned `linuxdeploy` and `appimagetool` |
| `bundle-server.sh` | `<version> <arch> <triple>` | | Builds the server and the relay `.tar.gz` in `target/server-bundle/` |
| `sign-linux-packages.sh` (fixtures, refusals) | `<triple>` | `GPG_PRIVATE_KEY`, `GPG_KEY_ID`, `GPG_PASSPHRASE` | Signs the `.deb` with `dpkg-sig` and the `.rpm` with `rpmsign`, then verifies both |
| `stage-linux-assets.sh` (fixtures) | `<version> <arch> <triple>` | | Copies the tarball, AppImage, `.deb` and `.rpm`, and those of the server and the relay, into `release-assets/` under their release names, with a `.sha256` each |
| `stage-server-installer.sh` (fixtures) | `<version>` | `PANEFLOW_MINISIGN_PUBKEY`, `PANEFLOW_MINISIGN_PUBKEY_NEXT` | Writes the public keys into `packaging/server/install.sh` and stages it with `paneflow-server-latest.txt`, on the x86_64 leg |
| `smoke-linux-package.sh` | `<ubuntu\|debian\|fedora\|opensuse\|arch> <version> <asset-dir>` | | Installs the x86_64 package as the distribution does and checks what it wrote. It runs as root and edits `/etc`: use a throwaway container |
| `smoke-linux-server.sh` | `<ubuntu\|debian\|fedora> <version> <asset-dir>` | | Installs the server with `paneflow-server-install.sh`, from a local copy of the release signed with a throwaway key, and the relay with the package manager. It checks the refusals, `paneflow ls`, a team pane, and that no package overwrites another. Use a throwaway container |
| `minisign-with-openssl.sh` | `new <dir>` or `sign <dir> <file> [name]` | | Makes a throwaway key and signs with it, for the smoke and the fixtures. Never for a release |
| `resolve-previous-release.sh` (fixtures) | `<current-tag>` | `GH_TOKEN` | Writes `old_tag` and `old_version`, the newest stable release other than the current tag, to `$GITHUB_OUTPUT` |
| `run-update-e2e.sh` | `<new-asset-dir> <old-asset-dir>` | `OLD_VERSION` | Runs `test-update-e2e.sh` from the old tarball to the new one |

`sign-linux-packages.sh` keeps three constraints that cost a release each:
`GPG_KEY_ID` must be the 40-character fingerprint, because a short key id can
be forged; `rpmsign` reads `%__gpg /usr/bin/gpg` from `~/.rpmmacros`, because
Ubuntu's rpm otherwise calls a `gpg2` that does not exist; and the signature
is checked against a private rpm database (`rpm --dbpath`), because Ubuntu
ships no initialized system one. A release without the key fails with
"GPG signing failed: key not loaded".

The package smoke on Ubuntu 22.04 runs `paneflow --version`: that is the run
that proves the binary starts on glibc 2.35.

### macOS leg (`release-macos.yml`)

| Script | Arguments | Environment | What it does |
|---|---|---|---|
| `check-xcode-metal.sh` | none | | Fails when the Command Line Tools, the SDK or the Metal compiler is missing |
| `verify-libghostty-macos.sh` | `--binary <macho> --notice <file>` | | The macOS twin of `verify-libghostty-package.sh` |
| `bundle-macos.sh` | `--version <ver> --arch <aarch64\|x86_64> [--target-dir <path>]` | | Assembles `dist/PaneFlow.app` |
| `sign-macos.sh` | `<app> [--entitlements <path>]` | `APPLE_DEVELOPER_CERT_P12`, `APPLE_DEVELOPER_CERT_PASSWORD`, `APPLE_TEAM_ID` | Signs the `.app` with the Developer ID and the hardened runtime |
| `notarize-macos.sh` | `<app>` | `APPLE_ID`, `APPLE_APP_SPECIFIC_PASSWORD`, `APPLE_TEAM_ID` | Notarizes the `.app` and staples the ticket |
| `create-dmg.sh` | `--version <ver> --arch <aarch64\|x86_64> [--app <path>] [--trust <signed\|unsigned>]` | | Packs the `.app` into the `.dmg`; `signed`, the default, first requires a valid signature and a stapled ticket |
| `stage-macos-assets.sh` | `<version> <arch>` | | Copies the `.dmg` into `release-assets/` with its `.sha256` |
| `smoke-macos-dmg.sh` | `<version> <asset-dir> <signed\|unsigned>` | | Installs the app from the `.dmg`, checks what it holds, and removes it. `signed` also asks Gatekeeper. Use a throwaway Mac |

### Windows leg (`release-windows.yml`)

Load the MSVC environment first (`scripts/msvc-dev-env.ps1 -Arch x64`). In
Actions it writes the variables to `$GITHUB_ENV` and `$GITHUB_PATH`; run by
hand, it only prints them, so set them in your shell yourself. An
unsigned MSI exists only as an artifact of `test-packages.yml`: no workflow
publishes one.

| Script | Arguments | Environment | What it does |
|---|---|---|---|
| `check-windows-build-tools.ps1` | none | | Fails when `cl.exe`, `link.exe` or `signtool.exe` cannot be found |
| `build-windows-helpers.ps1` | `-Target <triple>` | | Builds the three embedded helpers, `paneflow-shim`, `paneflow-ai-hook` and `paneflow-resume`, under `release-min`, with no signing secret in the environment |
| `stage-windows-helpers.ps1` | `-Target <triple> [-Sign]` | `AZURE_*` with `-Sign` | Signs the helpers with `-Sign`, and copies them where `rust-embed` and WiX read them |
| `check-wix-helper-set.ps1` | `-Target <triple>` | | Fails when the WiX `HelperBinaries` list and the prepared helpers differ |
| `preflight-wix.ps1` | none | | Finds WiX v3 (`cargo-wix` 0.3.9 has no WiX v4 backend) and adds it to `$GITHUB_PATH` |
| `check-wix-per-machine.ps1` | none | | Fails when a per-machine MSI uses an HKCU key path outside a shortcut-only component |
| `sign-windows.ps1` | `-InputFile <path>` | `AZURE_*` | Signs one `.exe`, `.dll` or `.msi` with Azure Trusted Signing through `signtool` and verifies it; the three signing scripts below call it |
| `sign-windows-executables.ps1` | none | `AZURE_*` | Signs `paneflow.exe` and `paneflow-server.exe` |
| `verify-windows-release-payload.ps1` | `-Target <triple>` | | Checks the static libghostty link and writes the provenance report |
| `build-msi.ps1` | `-Version <semver>` | | Runs `cargo wix --no-build --include packaging/wix/main.wxs`; `cargo wix` has no `build` subcommand |
| `sign-msi.ps1` | `-Tag <tag>` | `AZURE_*` | Signs the single MSI under `target/wix` |
| `verify-msi-signature.ps1` | `-Tag <tag>` | | Requires `signtool verify /pa` to print "Successfully verified" |
| `verify-windows-authenticode.ps1` | `-Target <triple>` | | Requires a valid Authenticode signature on every executable the MSI installs and on the MSI |
| `stage-windows-assets.sh` (fixtures) | `<version>` | | Copies the MSI and the provenance report into `release-assets/` |
| `download-release-msi.ps1` | `-Tag <vX.Y.Z\|latest> -Directory <dir>` | `GH_TOKEN`, `GITHUB_REPOSITORY` | Downloads a published MSI and its `.sha256` |
| `smoke-msi.ps1` | `-Tag -MsiVersion -SmokeDir -BaselineDir [-Unsigned]` | | Fresh install, upgrade from v0.8.0, update relay and uninstall of the MSI in `release-assets/` |
| `smoke-msi-live-host.ps1` | `-SmokeDir -BaselineDir [-Release]` | | Upgrades the latest published release while its host runs |

The two MSI smokes install and remove Paneflow machine-wide. Run them on a
throwaway Windows machine, never on a workstation that has Paneflow
installed.

### Draft, tests and publication

| Script | Arguments | Environment | What it does |
|---|---|---|---|
| `plan-package-tests.sh` (fixtures) | none | `SOURCE_RUN_ID`, `GITHUB_REF_TYPE`, `GITHUB_REF_NAME`, `GITHUB_REPOSITORY`, `GH_TOKEN` | Chooses the versions `test-packages.yml` tests. An unsigned MSI gets a version above the latest release |
| `resolve-draft-release.sh` (fixtures) | `<tag>` | `GITHUB_REPOSITORY`, `GH_TOKEN` | Finds the single draft of the tag and the commit the tag points to |
| `require-green-run.sh` (fixtures) | `<workflow file> <sha> <event>[:<ref>]...` | `GITHUB_REPOSITORY`, `GH_TOKEN` | Fails unless the newest matching run of the workflow on the commit is a success |
| `require-unpublished-release.sh` | `<tag>` | `GITHUB_REPOSITORY`, `GH_TOKEN` | Fails when the tag's release is already published |
| `verify-release-digests.sh` | `<release-id> <asset-dir or sha256sum file>` | `GITHUB_REPOSITORY`, `GH_TOKEN` | Fails when an asset of the draft differs from the built or tested file, or is missing or extra |
| `check-staged-assets.sh` (fixtures) | none | | Fails when `release-assets/` is empty |
| `require-tag-at-commit.sh` (fixtures) | `<tag> <sha>` | `GITHUB_REPOSITORY` | Fails when the tag no longer points at the commit the run built |
| `sign-release-assets.sh` | `<asset-dir>` | `MINISIGN_SECRET_KEY` | Writes a `.minisig` next to every asset |
| `install-minisign.sh` | `<install-dir>` | `GITHUB_PATH`, optional | Installs the pinned minisign as `<install-dir>/minisign`, checked against a pinned SHA-256, on Linux, macOS (arm64 only) and Windows (Git Bash). `sign-release-assets.sh` calls it itself |

## Downstream packagers

A distribution package that must not self-update sets
`PANEFLOW_UPDATE_EXPLANATION` at build time. The in-app updater then treats
the install as externally managed: the title bar shows the update as
system-managed, and the update action copies this text to the clipboard and
shows it in a toast instead of downloading anything. The same variable set at
runtime overrides the built-in text for one launch.

```bash
PANEFLOW_UPDATE_EXPLANATION="Update Paneflow with your package manager: sudo pacman -Syu paneflow" \
  cargo build --release --locked -p paneflow-app
```
