# Sync paneflow.dev

Stable releases only. The site is `../paneflow-web` (remote `arthjean/paneflow-web`); read its `AGENTS.md` before editing, it rules there. The checkout often holds Arthur's uncommitted work: stage by explicit pathspec, never `git add -A`.

## Prepare (during step 5)

Model the change on the previous release-sync commit:

```bash
git -C ../paneflow-web log --oneline -3 --grep='chore(release): publish Paneflow'
git -C ../paneflow-web show --stat <previous-sync-commit>
```

Surfaces that move on every release:

- `src/lib/release.ts`: `LATEST_VERSION`, the single source for every download URL.
- `messages/*.json`, all six locales: the hero `availability` line, translated, edited in place (key order is contractual for `check:i18n`; FR copy says "Espaces de travail", never "Workspace").
- `content/docs/installation/windows*.mdx`, six files: the version appears several times in each, and `check:semantic` fails until every one matches `LATEST_VERSION`.

Surfaces that move when the release changed them:

- `content/docs/configuration/schema*.mdx`: a row per new or changed key of `../paneflow/schemas/paneflow.schema.json` (`check:docs` enforces coverage). Write each row from the key's `description` in that schema and from the code that reads it.
- `content/docs/features*.mdx` and other docs pages whose described behavior changed. Trace each claim to the release ledger or `../paneflow/README.md`. Edit the EN source and its locale twins in the same commit, bump `dateModified`, keep `lastSyncedFrom`.
- `src/lib/commands-reference.ts` for new keybinding actions.

Paneflow is GPL-3.0-or-later in all copy; no em dash glyph.

## Publish (step 8, after the streams are verified)

The changelog is built from `data/releases.json`, the site's copy of the GitHub release notes. Sync it once the release is published with its final title and notes (step 6), never by hand:

```bash
bun run sync:releases
git diff --stat data/releases.json
```

The command reads through `gh` and prints what it added and updated: `vX.Y.Z` must be under `added`. Versions under `updated` had their notes corrected on GitHub since the last sync; they ship in the same commit. It refuses to drop a version GitHub no longer lists: stop and ask Arthur, since that removes a public page.

Until the sync, `bun run build` and the tests fail on purpose, because `LATEST_VERSION` names a version the copy lacks. Then:

```bash
bun run check
bun run build
git add data/releases.json <the other files of this change>
git commit -m "chore(release): publish Paneflow vX.Y.Z"
git push origin main
```

Vercel deploys `main`. Wait for the deployment of that exact commit to be ready: `gh api repos/arthjean/paneflow-web/commits/<sha>/status --jq '.statuses[] | "\(.context): \(.state)"'` reports the Vercel context. Then confirm the download page:

```bash
curl -fsSL https://paneflow.dev/download | grep -o "paneflow-X.Y.Z[^\"<]*" | sort -u
```

Then confirm the changelog carries the notes, not "No detailed notes":

```bash
curl -fsSL https://paneflow.dev/changelog.md | sed -n '/^## vX\.Y\.Z\b/,/^## v/p' | head -40
```

If the GitHub notes change after this point, sync, commit `data/releases.json`, and push again: editing them on GitHub alone no longer updates the site.

The release stops there. Do not run `bun run check:seo` against production or `scripts/post-deploy-i18n-check.sh`, and do not change the site's SEO tooling during a release: Arthur owns those checks and runs them himself.

Run `bun run indexnow` only when public URLs were added or removed.

**Criterion:** `bun run check` and `bun run build` passed, the commit is on `origin/main`, its Vercel deployment is ready, `/download` links `X.Y.Z` artifacts, and `/changelog.md` carries the notes of `vX.Y.Z`.
