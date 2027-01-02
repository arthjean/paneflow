# Sync paneflow.dev

Stable releases only. The site is `../paneflow-web` (remote `arthjean/paneflow-web`); read its `AGENTS.md` before editing, it rules there. The checkout often holds Arthur's uncommitted work: stage by explicit pathspec, never `git add -A`.

## Prepare (during step 5)

Model the change on the previous release-sync commit:

```bash
git -C ../paneflow-web log --oneline -3 --grep='chore(release): publish Paneflow'
git -C ../paneflow-web show --stat <previous-sync-commit>
```

The site ships in English only: one `messages/en.json`, one MDX file per page.

Surface that moves on every release:

- `src/lib/release.ts`: `LATEST_VERSION`, the single source for every download URL.

Surfaces that move when the release changed them:

- `messages/en.json`: the home page `news` line (`New in vX.Y.Z:` and its text), for a release with a headline feature. A patch release leaves it alone. Edit in place: key order is editorial.
- `content/docs/configuration/schema.mdx`: a row per new or changed key of `../paneflow/schemas/paneflow.schema.json` (`check:docs` enforces coverage). Write each row from the key's `description` in that schema and from the code that reads it. Keys marked **Unreleased** that this release ships become **Available since vX.Y.Z.**, and the sentence at the top that names the last release moves with them.
- Any other page under `content/docs/` whose described behavior changed. Trace each claim to the release ledger or `../paneflow/README.md`, and bump `dateModified`. Several pages name the version they describe (`git -C ../paneflow-web grep -nE "Paneflow [0-9]+\.[0-9]+\.[0-9]+" -- content/docs`): move that number only on a page you checked against this release.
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

The release stops there. Do not run `bun run check:seo` against production, and do not change the site's SEO tooling during a release: Arthur owns those checks and runs them himself.

Run `bun run indexnow` only when public URLs were added or removed.

**Criterion:** `bun run check` and `bun run build` passed, the commit is on `origin/main`, its Vercel deployment is ready, `/download` links `X.Y.Z` artifacts, and `/changelog.md` carries the notes of `vX.Y.Z`.
