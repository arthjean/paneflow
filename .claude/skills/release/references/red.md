# Release recovery

Read the failed job's log (`gh run view <id> --log-failed`) before choosing a move, and record in `state.md` what is already public: GitHub Release state, apt/rpm, cask, site. Every retry targets this tag; confirm it by tag and head SHA, never by "newest run".

## Where the failure sits decides the move

**Before publication.** Confirm the release is absent or still a draft and `Publish Release` has not succeeded for the tag. Only then can you fix and re-tag the same version (R8.3).

```bash
git tag -d "v$VERSION"
git push origin ":refs/tags/v$VERSION"
[ "$(gh release view "v$VERSION" --json isDraft --jq .isDraft 2>/dev/null)" = true ] \
  && gh release delete "v$VERSION" --yes
```

The guard deletes a draft and nothing else. Commit the fix on `main`, rerun the gates, push, then tag again from runbook Step 2 at the fix commit. This is the only tag deletion the mandate covers.

**After publication.** The release is public. A source fix ships under the next version, and choosing it is blocker 2 in the skill: commit and gate the fix on `main`, then stop with the proposed version.

## Build, test, signing, or asset failure

| Evidence | Move |
|---|---|
| `preflight` fails on the tag | The tag is not `v` plus the `Cargo.toml` version. Delete the tag, fix the version, and tag again; no build ran. |
| `Test` or `Audit` red on the tag | Reproduce the failing [check](../../../../AGENTS.md#gates-you-must-not-skip) on the affected target. For `items_after_test_module`, check item order across all target branches. Fix the source and re-tag. |
| `Test Packages` red | The draft holds a package that does not install, run, or update. Fix the source and re-tag. For an infrastructure cause, `gh run rerun <id> --failed`. |
| `Test Packages` never started | `Release` starts it after the draft. Read its `Start Test Packages` job, then `gh workflow run test-packages.yml --ref vX.Y.Z -f source-run-id=<Release run id>`. |
| `Publish Release` refuses | Nothing was published. Its message names the workflow without a green run on the tag's commit, with its URL, or the asset that is not the tested file. Repair that run, then start `Publish Release` again. Files that differ from the tested ones mean the draft changed after its tests: delete it and re-run `Release`. |
| Compile failure in a build leg | Reproduce locally with the exact `AGENTS.md` gate, fix the source, re-tag (before publication). |
| Failure with no source cause: network fetch, runner crash, a known flaky test | `gh run rerun <id> --failed` once. A second identical failure needs diagnosis. Ignoring or deleting a test is never the fix. |
| Other legs show `cancelled` | They were cancelled by the failed leg. Fix that one; check the cancelled legs on the next run. |
| Missing or invalid signing secret | Read the matching `references/*-signing.md` and `references/signing-keys.md`. Restoring a secret is blocker 1 unless you can do it through `gh secret set` with a value you already hold. Never print a secret value. |
| Runner stays queued | Check GitHub status and runner availability. A queue alone is no reason to cancel. |
| Builds green, `Draft Release` red | The asset verification step refused the upload. Compare expected names, sidecars, and uploads in its log; the fix is a source change, so re-tag. |
| Signing, lintian, or GPG `::warning::` | Read it and the verification output. `ENOENT` from the rust-cache post step is noise; a signature or artifact warning is an open row. |

## Distribution workflows

| Evidence | Move |
|---|---|
| Prerelease tag | Expected: `Publish Release` starts no channel. |
| `Publish Release` green, channel run missing or red | Read its `Start the Package Channels` job, then `gh workflow run publish-linux-packages.yml -f tag=vX.Y.Z` or `gh workflow run publish-homebrew.yml -f tag=vX.Y.Z`. |
| `Publish Homebrew Cask` 401 | Known transient: dispatch once with `-f tag=`. A second 401 is a deploy key problem, blocker 1. |
| R2 sync 403 | A credential problem, blocker 1. An empty staging directory must never replace the public repository. |

## Published streams or site

| Evidence | Move |
|---|---|
| apt `InRelease` stale | Cloudflare edge TTL: wait a few minutes and query again. Still stale after about 10 minutes: read the publish and purge logs. |
| `Hash Sum mismatch` or dnf metadata failure | Compare published metadata with package hashes and the publish logs, then dispatch `Publish Linux Packages` again. Keep signature and freshness checks on. |
| Container installs an older version | Caches or a concurrent publish. Check the resolved package version, then retry in a fresh container. |
| A prerelease became latest | Restore the prerelease flag and mark the stable latest (`gh release edit`), then check `releases/latest`. |
| Site post-deploy check fails on production | Promote the previous known-good Vercel deployment first, confirm the site recovered, then fix forward on `main`. |
