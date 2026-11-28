# Agentic Onboarding Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make esh workable by agents: worktree-safe `make` targets and hook, an AGENTS.md, and the TODO.md backlog moved to reviewed GitHub issues.

**Architecture:** One Makefile fix, one new doc, and a two-phase issue migration (draft files Mike reviews → `gh issue create` on his go-ahead). No library or binary code changes.

**Tech Stack:** GNU Make, git, bash, `gh` CLI, Markdown.

**Spec:** `docs/superpowers/specs/2026-11-28-agentic-onboarding-design.md`

## Global Constraints

- Work in the main checkout (`/home/mike/work/esh`). Do **not** commit: every change stays uncommitted for Mike to review as a diff.
- Nothing reaches GitHub (issues, labels, pushes, PRs) before Mike says which drafts to file.
- AGENTS.md points at DEVELOPING.md / Makefile / CI instead of copying their contents.
- No changes under `src/`, `tests/`, `examples/`.
- No attribution lines (Co-Authored-By, "Generated with…") anywhere, including issue bodies.

## Review Focus

1. **Main checkout still works after the Makefile change** — `make check-precommit` and `make init-git` must behave exactly as before there (Task 1, step 4).
2. **Hook out of date in a worktree** — must still fail with the "pre-commit outdated" box, not pass silently (Task 1, step 5).
3. **Path with spaces** — the scratchpad path has none, but the Makefile must quote the hook path so a checkout under a path with spaces works (Task 1, step 3: quote `"$(HOOK)"`).
4. **Committing from a worktree end to end** — the hook runs `make check` from the worktree; a real `git commit` in a throwaway worktree must get past `check-precommit` (Task 1, step 6).
5. **Draft that Mike deleted or edited** — filing must use the file as it is on disk at filing time, and skip missing numbers, never a cached copy (Task 3, step 3).

---

### Task 1: Worktree-safe hook path in Makefile

**Files:**
- Modify: `Makefile` (variables block at top; targets `check-precommit`, `precommit`, `init-git`)

**Interfaces:**
- Produces: Make variable `HOOK` = path to the active pre-commit hook, valid in main checkout and in worktrees.

- [ ] **Step 1: Show the failure (baseline)**

Run:
```bash
WT=$SCRATCH/wt-probe; git worktree add --detach "$WT" HEAD
(cd "$WT" && make check-precommit); echo EXIT=$?
```
Expected: "pre-commit outdated" box, `EXIT=2`. Remove the worktree: `git worktree remove --force "$WT"`.

- [ ] **Step 2: Add the variable**

Under `# Variables`:
```make
HOOK=$(shell git rev-parse --git-path hooks)/pre-commit
```

- [ ] **Step 3: Use it in the three targets**

Replace every `.git/hooks/pre-commit` in `check-precommit`, `precommit`, `init-git` with `"$(HOOK)"` (quoted). Also update the success message text in `check-precommit` to print `$(HOOK)`.

- [ ] **Step 4: Verify main checkout unchanged**

Run: `make check-precommit && make -n init-git`
Expected: "✅ Up to date", and `install -m 755 .git-pre-commit-template ".git/hooks/pre-commit"`.

- [ ] **Step 5: Verify in a worktree (the new copy of the Makefile is uncommitted, so copy it in)**

```bash
git worktree add --detach "$WT" HEAD && cp Makefile "$WT/"
(cd "$WT" && make check-precommit); echo EXIT=$?          # expect ✅, EXIT=0
(cd "$WT" && make -n init-git)                              # expect path /home/mike/work/esh/.git/hooks/pre-commit
(cd "$WT" && echo '# x' >> .git-pre-commit-template && make check-precommit); echo EXIT=$?   # expect outdated box, EXIT=2
```

- [ ] **Step 6: Verify a real commit from the worktree passes the hook**

In a fresh throwaway worktree with the new Makefile copied in: `git -C "$WT" commit -am probe` (on a detached HEAD, nothing is pushed). Expected: hook runs all checks and the commit succeeds. Then `git worktree remove --force "$WT"` and `git worktree prune`. No branch is left behind (detached).

---

### Task 2: AGENTS.md

**Files:**
- Create: `AGENTS.md`

**Interfaces:**
- Consumes: Task 1 (worktrees now work, so AGENTS.md describes the worktree flow).

- [ ] **Step 1: Write AGENTS.md** — at most ~80 lines, sections in this order:
  1. *What esh is* — two sentences, link README.md. Alpha; REPL not built yet.
  2. *Commands* — `make check` (clippy + fmt + hook up to date + MSRV), `make test` (cargo-nextest; don't use `cargo test`), `make precommit` (everything the hook runs; must pass before a PR), `make coverage` (tarpaulin, fails under 80%), `make tools` to install. MSRV 1.85.1 from `Cargo.toml`.
  3. *Code rules* — clippy denies `all`, `pedantic`, `nursery`, `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `todo` (see `[lints.clippy]` in Cargo.toml): return `Result`/`ShellError` instead; never add `#[allow]` to silence these without saying why in the PR. Library must never exit the process. Public items need docs. New behaviour needs tests (unit in `mod tests`, CLI in `tests/cli.rs`). User-visible change → CHANGELOG.md entry under the current `-dev` version.
  4. *Workflow* — backlog is GitHub issues. Take only unassigned issues; assign to yourself/the user when starting. Worktree `.claude/worktrees/N-slug` on branch `N-slug`. Run `make init-git` once per clone. `make precommit` passes → push → PR whose body says `Closes #N`. Commit messages: short summary line, blank line, why.
  5. *Where things are* — `src/shell.rs` (ShellConfig, dispatch), `src/parse.rs` (parser), `src/util.rs` (logging, macros), `src/main.rs` (reference binary), `DEVELOPING.md` (setup, release checklist), `.github/workflows/` (CI on Linux/macOS/Windows + MSRV).

- [ ] **Step 2: Check every claim** — each command named runs (`make -n <target>`), each path exists, lint list matches `Cargo.toml`.

---

### Task 3: Issue drafts, filing, TODO.md removal

**Files:**
- Create: `issue-drafts/01-…md` … `issue-drafts/10-…md` (uncommitted, deleted at the end)
- Delete: `TODO.md`, `issue-drafts/` (after filing)
- Modify: `README.md:6` (TODO.md link → issues link)

**Draft file format:**
```markdown
---
title: <imperative, ≤ 70 chars>
labels: [enhancement, ...]
---
## What
## Why
## Where in the code
## Done when
- [ ] ...
## Open questions   (only if any)
```

**The ten drafts** (one per top-level TODO item, in TODO order; labels: `enhancement` (existing label, used instead of the planned `feature`), `windows`, `testing`, `cleanup`):

| # | Item | Labels | Notes for the body |
|---|------|--------|--------------------|
| 01 | Default handler for args with no command | enhancement | where clap dispatch falls through in `src/shell.rs` (`run_args`, ~l.331) |
| 02 | Interactive REPL | enhancement | sub-points as Done-when: line length limit (OOM), `Vec::with_capacity`, build `Command` once (`build_cmd`, `src/shell.rs:295`) |
| 03 | Real alias support (`ll='ls -l'`) | enhancement | depends on 02; parse via `shell_parse_line` |
| 04 | Parsing / escape cleanliness | cleanup | Open question: what's unclean? |
| 05 | Additional VFS features and commands | enhancement | `Vfs` trait has only `cwd`; Open question: which commands first? |
| 06 | Test with real-life applications | testing | |
| 07 | Dynamic Protobuf dump via prost-reflect | enhancement | behind a feature flag (pattern: `tracing-log` feature) |
| 08 | Windows VFS mode: backslash separator | windows | |
| 09 | Windows port | windows | note CI already runs windows-latest; Open question: what's still missing? |
| 10 | Remove BASENAME cache in `get_cmd_basename` | cleanup | `src/util.rs:19`: `OnceLock` keeps only the first fallback; test `get_cmd_basename_is_cached` encodes the current behaviour |

- [ ] **Step 1: Write the ten drafts.** Read the referenced code for each before writing "Where in the code". Unclear intent goes in *Open questions*, not guessed.

- [ ] **Step 2: Stop. Hand over to Mike** with `git status` and the list of draft files. Wait for "file N, M, …".

- [ ] **Step 3: File the approved drafts** — for each approved number, read the file from disk at that moment; skip numbers whose file is gone. Create missing labels first (`gh label create windows|testing|cleanup`). `gh issue create --title … --label … --body-file <body without front matter>`. Unassigned. Record issue numbers.

- [ ] **Step 4: Clean up** — once all remaining drafts are filed (or Mike drops them): delete `TODO.md` and `issue-drafts/`; in `README.md:6` replace `[TODO.md](TODO.md)` with `[the issues](https://github.com/lambdanature/esh/issues)`. Verify: `gh issue list` shows the filed issues; `grep -rn TODO.md README.md DEVELOPING.md AGENTS.md` finds nothing.

- [ ] **Step 5: Hand over** the full uncommitted diff (`git status`, `git diff`) for Mike's review. No commit.
