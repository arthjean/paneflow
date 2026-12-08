---
name: technical-writer
description: Write and review the prose of a Paneflow contribution. Use for an issue, a pull request title or description, a commit message, a reply to review, or a change to AGENTS.md, ARCHITECTURE.md, DESIGN.md, or a manual page.
---

# Technical writer

Every sentence you write for Paneflow is published under a human's name and
read by people who know the code. Write it so they can act on it: what
changed, why, how it was checked, and what is still unknown.

## Ground every claim

Check each statement against the code, a command you ran, or a source you can
link before you write it.

- Describe behavior from the code as it is on `main` or on your branch, not
  from memory or from a document that may be stale. When a report describes
  behavior that is intended, say so and point to the code; do not promise to
  investigate it.
- List under Validation only the commands that ran on the final commit, with
  their result. A check you skipped is stated as skipped, with the reason.
- Name the platform each result comes from. A change verified on Linux is
  verified on Linux; say how Windows and macOS are covered (CI, a fallback, or
  not yet).
- Give a number only when you measured it, with what it measures and on which
  machine.
- Separate what you observed from what you suspect. "The host logs X" is a
  fact; "the race seems to come from Y" is a hypothesis and reads as one.

## Write plainly

- San Francisco US English, sentence-case headings, the Oxford comma.
- Short, direct sentences in the active voice. Lead with the result.
- Use the exact name of each thing: the CLI verb, the setting key, the menu
  label in bold, the file path and identifier in backticks. Keep one name per
  thing across the whole text.
- Use colons, parentheses, or a new sentence where an em dash would go. Write
  no em dashes.
- State the mechanism instead of a quality: "the sidebar redraws once per
  status change" rather than "a much smoother sidebar".
- Write facts, not reassurance or salesmanship. Leave out hype words
  (seamless, robust, powerful, game changer), filler (it's worth noting, in
  order to), and closing summaries that repeat the text.
- The human author signs the work. Commits and pull requests carry no
  generated-by line and no agent `Co-authored-by` trailer.

## Issue

- **Title**: the scope, then the symptom, as a plain sentence:
  `Windows: Ctrl+V does not paste in a terminal pane`. No bracketed prefix;
  labels carry the type.
- **First line**: how the problem was actually found, such as a failing CI
  job, a user report, or reading the code around a feature. Never stage a
  scenario that did not happen.
- **Body**: the reproduction steps, current and expected behavior, and the
  evidence (System Info block, log excerpt, failing test name). End with what
  is known and what is not.

## Pull request

- **Title**: a Conventional Commit, `type(scope): imperative summary`, such as
  `fix(sidebar): keep the agent status after a rename`. A squash merge can
  use it as the commit subject, so it describes the whole change.
- **Description**: follow the pull request template. Summary says what
  changed and why in a few sentences. User-visible behavior says what a user
  notices, or "None". Validation and Platforms follow
  [Ground every claim](#ground-every-claim). Docs lists each manual page that
  needs a change, with the section and the exact text.
- Link issues with `Refs #123`. The maintainer closes them.

## Commit message

- Subject: `type(scope): description`, imperative, without a trailing period.
  Add the story ID when the work maps to a tracked task:
  `feat(agents): US-004 - adapt paneflow-hook for the Codex PID env var`.
- Body, when the subject is not enough: why the change was needed and what it
  deliberately leaves out.
- One coherent intent per commit.

## Reply to review

Answer the point raised, in a few plain sentences. Say what you changed and
in which commit, or why you kept the code as it is, with the evidence. One
thank-you at most; skip restating the reviewer's comment.

## Repository documents

`AGENTS.md` holds rules for agents, `ARCHITECTURE.md` how the code works, and
`DESIGN.md` the visual rules. Edit the one that owns the fact, in the same
pull request as the behavior it describes, and keep each fact in one place.
The user manual at paneflow.dev/docs lives in a private repository: describe
the change it needs in the pull request's Docs section.

## Before you post

Read the whole text once as the reviewer will. Check that every claim traces
to code, a command, or a link; that Validation matches what ran; that the
title alone tells what the change does; and that nothing is repeated.
