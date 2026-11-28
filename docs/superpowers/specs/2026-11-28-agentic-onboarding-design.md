# Agentic onboarding for esh — design

Size: a small change (three parts, no product code).

## Intent

Make esh ready for agents to work on alone: pick up a free GitHub issue,
implement it in its own worktree, pass the same checks Mike runs, and open
a PR linked to the issue. Mike reviews the PR.

## Goals

1. Commits and `make` targets work inside git worktrees.
2. An `AGENTS.md` that tells an agent how to build, test and check esh,
   which coding rules apply, and the issue → worktree → PR flow.
3. The backlog moves from `TODO.md` to GitHub issues, each one reviewed
   by Mike before it is filed.

## Non-goals

- No changes to the library or binary code.
- No new CI jobs or tools (those are backlog items, filed as issues).

## Anti-goals

- Nothing reaches GitHub (issues, pushes, PRs) before Mike has reviewed it.
- AGENTS.md must not duplicate DEVELOPING.md / Makefile; it points at them,
  so the two can't drift apart.

## Approaches (for reviewing the issues)

- A. Draft each issue as a markdown file, review in batches — **picked**,
  with Mike's variation: the drafts live in the main checkout as uncommitted
  files, and Mike reviews them there.
- B. One issue at a time in chat — more back-and-forth than reviewing files.
- C. File as GitHub issues labelled `draft` — public before review.

## How it's done (as decided)

- Work happens in the main checkout, uncommitted, until worktrees work
  (Mike's call, overriding the usual worktree rule for this job).
- Mike reviews all changes as uncommitted diffs before anything is committed.

### 1. Worktree fix

`Makefile` targets `check-precommit` and `init-git` hard-code
`.git/hooks/pre-commit`. In a worktree `.git` is a file, so both fail
(confirmed in a throwaway worktree: "pre-commit outdated"). Since the hook
runs `make check`, commits from worktrees fail too.
Fix: get the hooks folder from `git rev-parse --git-path hooks`
(it resolves to the shared `.git/hooks` of the main checkout).
Check: run `make check-precommit` and `make init-git` in a throwaway
worktree; both succeed.

### 2. AGENTS.md

Short, at repo root. Covers:
- what esh is (one paragraph, link to README)
- commands: `make check`, `make test` (nextest, not `cargo test`),
  `make precommit`, `make coverage` (≥ 80%), MSRV 1.85.1
- coding rules enforced by clippy (no unwrap/expect/panic/indexing, etc.)
  and why, plus: update CHANGELOG.md for user-visible changes
- workflow: free issue → assign → worktree `.claude/worktrees/N-slug` on a
  branch of the same name → `make precommit` passes → PR that links the issue
- where things live: DEVELOPING.md, Makefile, CI workflows

### 3. TODO.md → GitHub issues

- Drafts go in `issue-drafts/NN-slug.md` (uncommitted), one file per issue:
  title, labels, body with what / why / where in the code / done when.
- Source: the "Missing Features" list in TODO.md (Mike has already cut the
  hardening checklist and old review notes). One issue per top-level item
  (10 issues); the three REPL sub-points go into the REPL issue's body.
- Mike edits/deletes drafts, then says which to file. Filed with `gh issue
  create`, unassigned.
- After all are filed: delete `TODO.md` and `issue-drafts/`, update
  links to TODO.md in README.md.

## Left to the builder

- Wording and exact structure of AGENTS.md.
- Labels (proposed: `feature`, `windows`, `testing`, `cleanup`);
  created on GitHub only when issues are filed.
