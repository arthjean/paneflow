# Linux signature verification (US-025)

End-user runbook for verifying that a downloaded Paneflow Linux artifact
(`.deb` / `.rpm` / `.tar.gz` / `.AppImage`) was genuinely produced by
the Paneflow release pipeline and has not been tampered with in
transit.

This document is **user-facing** and covers verification only.

---

## 1. Trust model (read this first)

The Paneflow release key (`paneflow-release@paneflow.dev`) is published
in **two places**, by design:

1. **Repo-committed copy** - [`keys/paneflow-release.asc`](../../keys/paneflow-release.asc)
   inside this repository. Because it is part of the public git history,
   any change to it shows up as a commit on `main`.
2. **Server-served copy** - `https://pkg.paneflow.dev/gpg`, served from
   the Cloudflare R2 bucket alongside the apt and dnf repositories. The
   repository publish workflow exports it from the signing key itself.

> **The repo-committed copy is the authoritative source.** Prefer it
> for first import. Then cross-check the fingerprint against the
> server-served copy - if they differ, **stop**: the package repository
> is compromised and any artifact downloaded from `pkg.paneflow.dev` is
> suspect until the discrepancy is resolved.

### Expected fingerprint (the trust anchor)

The Paneflow release key fingerprint is:

```
9809 948F 4433 CF93 DD13  2944 9A25 2F0C 183F 2711
```

`pub rsa4096/9A252F0C183F2711` - `PaneFlow Release
<paneflow-release@paneflow.dev>` - expires `2028-04-19`.

This 40-char hex value MUST match the fingerprint printed by both
`curl … | gpg --with-fingerprint` invocations below. If you only
trust a single source for the fingerprint check (just the README, just
the runbook), a coordinated MITM that controls every URL in the chain
could feed you a wrong-but-consistent fingerprint and you would pass
the cross-check. Resist that scenario by also reading the same hex
value off a third independent surface - the GitHub web UI commit
history of `keys/paneflow-release.asc`, the maintainer's social-media
profile, or the upcoming `paneflow.dev` security page - before pasting
any import command from §2.

```bash
# Fingerprint of the repo-committed copy
curl -fsSL https://raw.githubusercontent.com/arthjean/paneflow/main/keys/paneflow-release.asc \
  | gpg --with-fingerprint --with-colons \
  | awk -F: '/^fpr:/ {print $10; exit}'
# Expected: 9809948F4433CF93DD1329449A252F0C183F2711

# Fingerprint of the server-served copy
curl -fsSL https://pkg.paneflow.dev/gpg \
  | gpg --with-fingerprint --with-colons \
  | awk -F: '/^fpr:/ {print $10; exit}'
# Expected: 9809948F4433CF93DD1329449A252F0C183F2711

# Both lines MUST print the same 40-char hex fingerprint AND that value
# MUST match the literal value above. If any of the three diverge,
# STOP - do not run any §2 import command until the discrepancy is
# explained.
```

> **Note on key locations.** A byte-identical copy of the public key
> lives at `packaging/paneflow-release.asc`. The `.deb` installs it as
> `/usr/share/keyrings/paneflow-archive.asc`, the APT keyring its source
> line trusts; the `audit` workflow checks its expiry date; and
> `scripts/verify-published-streams.sh` verifies the published apt and rpm
> repositories against it. Both files must stay in sync; users should
> prefer `keys/paneflow-release.asc`, but either works.

## 2. Import the public key (one-time per workstation)

> **Stop.** Do not run any command in this section until you have
> completed §1 and verified the fingerprint
> `9809948F4433CF93DD1329449A252F0C183F2711` matches what each `curl
> … | gpg --with-fingerprint` invocation prints. Importing first and
> verifying second is too late - once the key is in your trust store,
> later artifact verifications will report `Good signature` against
> the malicious key.

All three paths import the same key, but into different keyrings, and
each verifier reads only its own. The APT keyring serves `apt`, the RPM
import serves `rpm --checksig`, and `dpkg-sig` and `gpg --verify` read your
GnuPG keyring. To verify a `.deb` file (§3), run the bare-GPG import even
on a Debian or Ubuntu system.

### APT (Debian / Ubuntu)

```bash
sudo apt-get install -y curl
curl -fsSL https://raw.githubusercontent.com/arthjean/paneflow/main/keys/paneflow-release.asc \
  | sudo tee /usr/share/keyrings/paneflow-archive.asc >/dev/null
```

The ASCII-armored keyring at `/usr/share/keyrings/paneflow-archive.asc` is
what the apt source-list line references via `signed-by=`. APT pins
trust to that single keyring, so installing untrusted third-party keys
into the global trust store is unnecessary and a known foot-gun (the
deprecated `apt-key add` pattern).

### DNF / RPM (Fedora / RHEL / openSUSE)

```bash
sudo rpm --import \
  https://raw.githubusercontent.com/arthjean/paneflow/main/keys/paneflow-release.asc
```

`rpm --import` deduplicates, so re-running it across releases is safe.

### Bare GPG (for `.deb` verification)

```bash
gpg --import keys/paneflow-release.asc
# Optional sanity: print the imported key
gpg --list-keys paneflow-release@paneflow.dev
```

## 3. Verify a `.deb` signature

The release pipeline signs every `paneflow` `.deb` with `dpkg-sig`
(US-017). The browser runtime package (`paneflow-browser-runtime`) is not
`dpkg-sig` signed. The matching verifier is the same tool:

```bash
sudo apt-get install -y dpkg-sig
dpkg-sig --verify paneflow-X.Y.Z-x86_64.deb
```

> **Ubuntu 24.04 (Noble) and later.** `dpkg-sig` is unmaintained
> upstream (last upstream release 2014) and was dropped from the
> Ubuntu archive entirely - `apt-cache policy dpkg-sig` resolves to
> nothing on 24.04 even with universe enabled (verified on a fresh
> noble container, 2026-06). Use the bare-GPG fallback, which takes two
> checks. The `_gpgbuilder` member is a signed manifest: a `Files:` list
> with the MD5, SHA-1, size, and name of each other member of the
> package. `gpg --verify` proves only that this manifest is genuine, so
> also compare its hashes with the members you extract:
>
> ```bash
> ar x paneflow-X.Y.Z-x86_64.deb
> gpg --verify _gpgbuilder
> # Expected: gpg: Good signature from "PaneFlow Release <paneflow-release@paneflow.dev>"
> gpg --decrypt _gpgbuilder 2>/dev/null
> # Prints the manifest: one "<md5> <sha1> <size> <name>" line per member
> md5sum debian-binary control.tar.* data.tar.*
> sha1sum debian-binary control.tar.* data.tar.*
> # Each hash must equal the one the manifest lists for that member.
> ```

Expected output:

```
GOODSIG _gpgbuilder <40-char-fingerprint> <UNIX-timestamp>
```

Any other status (`BADSIG`, `NOSIG`, missing fingerprint) means the
file was tampered with or is unsigned. Do **not** install it - discard
and re-download.

`apt install ./paneflow-*.deb` does not check `dpkg-sig` signatures, so
the verification above is the only signature check on a downloaded
`.deb`. Run it before you install.

## 4. Verify a `.rpm` signature

`rpm --checksig` validates against the key imported via the §2 RPM
import:

```bash
rpm --checksig -v paneflow-X.Y.Z-x86_64.rpm
```

The packages are built by `cargo-generate-rpm` and signed with
`rpmsign --addsign`, which adds one signature over the header; the
header's payload digest then covers the payload. Expected output, as RPM
6.0.1 prints it for `paneflow-0.20.0-x86_64.rpm`:

```
paneflow-0.20.0-x86_64.rpm:
    Header OpenPGP V4 RSA/SHA512 signature, key fingerprint: 9809948f4433cf93dd1329449a252f0c183f2711: OK
    Header SHA3-256 digest: OK
    Header SHA256 digest: OK
    Payload SHA256 digest: OK
```

Other RPM versions word these lines differently and may list fewer
digests. What matters: the signature line names the release key and ends
in `OK`, and every digest line ends in `OK`. A signature line ending in
`NOKEY` means the key is not imported: re-run the §2 RPM import. Any line
ending in `BAD` or `NOTOK` means the file was tampered with: do **not**
install the package.

## 5. Verify a `.tar.gz` or `.AppImage` artifact

The release publishes no detached GPG signature for these files. Every
release asset, `.deb` and `.rpm` included, instead comes with:

- a SHA-256 sidecar (`<asset>.sha256`);
- a minisign signature (`<asset>.minisig`);
- a GitHub build provenance attestation, signed through Sigstore by the
  `release.yml` workflow and recorded in a public transparency log.

The attestation is the check that proves origin. Verify it with the
GitHub CLI:

```bash
gh attestation verify paneflow-X.Y.Z-x86_64.tar.gz \
  --repo arthjean/paneflow \
  --signer-workflow arthjean/paneflow/.github/workflows/release.yml
```

A zero exit status means the file is byte-for-byte what the release
workflow of `arthjean/paneflow` built. Any failure means the file was not
produced by that workflow: discard it and re-download from the GitHub
Release.

The SHA-256 sidecar only detects corruption in transit:

```bash
sha256sum --check paneflow-X.Y.Z-x86_64.tar.gz.sha256
# Expected: paneflow-X.Y.Z-x86_64.tar.gz: OK
```

It is published next to the asset in the same GitHub Release, so anyone
able to replace the asset there can replace the sidecar too. The
attestation does not have that weakness.

The in-app updater does not read the `.sha256` sidecar: it verifies the
`.minisig` signature against a public key embedded at build time (the
`PANEFLOW_MINISIGN_PUBKEY` repository variable, read in
`src-app/src/update/signature.rs`) before it installs an update. That
public key is not published in this repository or on `paneflow.dev` yet,
so you cannot run `minisign -Vm` yourself; use the attestation.

## 6. AppImage signatures

US-025 planned detached GPG signatures for `.AppImage` artifacts and
rejected Sigstore. Neither part of that decision holds today: the release
produces no `.AppImage.sig`, and the build provenance attestation of §5 is
signed through Sigstore. Verify an AppImage exactly like a `.tar.gz`:

```bash
gh attestation verify paneflow-X.Y.Z-x86_64.AppImage \
  --repo arthjean/paneflow \
  --signer-workflow arthjean/paneflow/.github/workflows/release.yml
sha256sum --check paneflow-X.Y.Z-x86_64.AppImage.sha256
```

The `.zsync` sidecar (`paneflow-*.AppImage.zsync`) provides delta-
update integrity for `appimageupdatetool` but is **not** a signature -
it only catches transport corruption between an old and new AppImage,
not malicious tampering.

## 7. Verifying the verification - end-to-end smoke test

A clean-room smoke test that exercises §2 + §3 on Ubuntu 22.04:

```bash
# 1. Spin up a clean container
docker run --rm -it ubuntu:22.04 bash

# Inside the container:
apt-get update && apt-get install -y curl gnupg dpkg-sig

# 2. Fetch the key, print its fingerprint, and verify against the §1
#    expected value BEFORE importing into the trust store.
curl -fsSL https://raw.githubusercontent.com/arthjean/paneflow/main/keys/paneflow-release.asc \
  -o /tmp/paneflow-release.asc
gpg --with-fingerprint --with-colons /tmp/paneflow-release.asc \
  | awk -F: '/^fpr:/ {print $10; exit}'
# Expected output: 9809948F4433CF93DD1329449A252F0C183F2711
# If it does not match, STOP - do NOT run gpg --import below.
gpg --import /tmp/paneflow-release.asc

# 3. Download a release artifact
curl -fsSLO https://github.com/arthjean/paneflow/releases/download/vX.Y.Z/paneflow-X.Y.Z-x86_64.deb

# 4. Verify
dpkg-sig --verify paneflow-X.Y.Z-x86_64.deb
# Expected: GOODSIG _gpgbuilder <fingerprint> <timestamp>
```

If the GOODSIG line appears, the artifact is genuine and unmodified.
If it does not, file an issue at
<https://github.com/arthjean/paneflow/issues> with the full output -
do not install the package.

## 8. Failure modes

| Symptom | Likely cause | Recovery |
|---|---|---|
| `dpkg-sig --verify` reports `BADSIG` | File modified in transit, or attacker substituted artifact | Discard, re-download from the GitHub Release (not from a mirror), re-verify. |
| `rpm --checksig` reports `NOKEY` | Public key not imported on this host | Re-run §2 RPM import. |
| `rpm --checksig` reports `BAD` or `NOTOK` | File modified in transit, or attacker substituted artifact | Discard, re-download from the GitHub Release, re-verify. |
| `gh attestation verify` fails | The file was not built by the `release.yml` workflow of `arthjean/paneflow`, or was modified afterwards | Discard, re-download from the GitHub Release, re-verify. |
| Repo-committed and server-served fingerprints disagree | Package repo is compromised | **Stop.** File a security issue and do not install any artifact from `pkg.paneflow.dev` until the maintainer confirms the rotation. |
| `apt update` complains "key is stored in legacy trusted.gpg keyring" | Old keyring imported via deprecated `apt-key add` | Remove the legacy entry: `sudo apt-key del <8-char-shortid>`, then re-import per §2 (`signed-by=` keyring path). |

## 9. References

- [`docs/release/macos-signing.md`](macos-signing.md) - equivalent
  runbook for macOS signing & notarization.
- [`docs/release/windows-signing.md`](windows-signing.md) - equivalent
  runbook for Windows signing with Azure Artifact Signing.
- `dpkg-sig(1)` - `man dpkg-sig` for the underlying signing tool.
- `gh attestation verify --help` - the GitHub CLI's attestation verifier.
- `rpm(8)` `--checksig` - `man rpm` and Fedora docs at
  <https://docs.fedoraproject.org/en-US/quick-docs/installing-plugins-for-playing-movies-and-music/#proc_signing>.
