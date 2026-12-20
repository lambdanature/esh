# AGENTS.md

Notes for coding agents (and humans) working on esh.

## What esh is

A Rust library for building command-driven CLI shells, plus a reference
binary that shows how to put one together. See [README.md](README.md).
It is alpha software: the interactive prompt (`mytool shell`) is new and basic.

## Commands

Use the Makefile targets. They match what the pre-commit hook and CI run.
Read [DEVELOPING.md](DEVELOPING.md) for setup and the release checklist.

| Command | What it does |
|---|---|
| `make tools` | Install the cargo tools the targets need (nextest, audit, tarpaulin, msrv, outdated) |
| `make init-git` | Install the pre-commit hook. Once per clone; worktrees share it |
| `make check` | Hook up to date, MSRV check, clippy, `cargo fmt --check` |
| `make test` | Run tests with cargo-nextest. Don't use `cargo test` |
| `make precommit` | Everything the hook runs: check, tests, `cargo audit`, MSRV build |
| `make coverage` | cargo-tarpaulin; fails below 90% line coverage. CI runs it, the pre-commit hook doesn't |
| `make fix` | `cargo fmt` and `clippy --fix` |

The minimum supported Rust version is `rust-version` in `Cargo.toml`
(1.95.0). Don't use language or library features newer than that.

## Code rules

Clippy runs with `all`, `pedantic` and `nursery` denied, plus
`unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, `todo` and
others (see `[lints.clippy]` in `Cargo.toml`). These denied lints fail the
build; plain warnings (such as `missing_docs`) don't, but fix them anyway.

- esh is a library that runs inside other people's programs, so it must
  not panic or exit the process. Return `Result` with a `ShellError`
  (`src/shell.rs`) instead of `unwrap`, `expect`, `panic!`,
  `process::exit` or `slice[i]` (use `.get(i)`).
- Don't silence a lint with `#[allow(...)]` without a comment saying why,
  and mention it in the PR.
- Every public item needs a doc comment.
- New behaviour needs tests: unit tests in the module's `mod tests`,
  end-to-end tests of the binary in `tests/cli.rs`.
- Format with `cargo fmt` (`.rustfmt.toml`: 100 columns).
- Changes users would notice go in [CHANGELOG.md](CHANGELOG.md), in a
  section for the next release (the `-dev` version in `Cargo.toml`).

## Workflow

The backlog is the [GitHub issues](https://github.com/lambdanature/esh/issues).

**Read [#1](https://github.com/lambdanature/esh/issues/1), the vision, first.**
It says what esh is for and what is out of scope. Check new work against
it. #1 stays open and pinned. It is not work: never pick it up, assign it
or close it.

**Always work in a worktree and always submit changes as a pull request.
Never commit to `main` directly**, not even for small fixes or docs.

1. Only take an issue nobody is assigned to. When you start, assign it to
   the maintainer you work for (not to a bot account).
2. Work in a worktree `.claude/worktrees/N-short-name` on a branch of
   the same name, never in the main checkout.
3. Before pushing, `make precommit` must pass (the hook runs it on every
   commit anyway).
4. Open a PR whose description says `Closes #N`. The maintainer reviews
   and merges; don't merge your own PR.

Commit messages: a short summary line, a blank line, then a sentence or
two on why, if that isn't obvious.

## Where things are

| Path | What's there |
|---|---|
| `src/shell.rs` | `ShellConfig` builder (shared / CLI / prompt command lists), `Shell` trait, `ShellError`, command dispatch, built-in commands |
| `src/vfs.rs` | `Vfs` trait, its `Metadata` / `DirEntry` / `FileKind` types, path resolution |
| `src/embed.rs` | What a program brings to embed the prompt: `LineSource`, `PromptOutput`, prompt text and end hook types |
| `src/parse.rs` | POSIX-like line and escape parser |
| `src/alias.rs` | Alias table and first-word expansion |
| `src/repl.rs` | Interactive prompt: input methods (stdin, rustyline, reedline) and the read–parse–dispatch loop |
| `src/util.rs` | Tracing setup, `die!` / `pluralize!` macros, helpers |
| `src/prelude.rs` | One-line imports for library users |
| `src/main.rs` | Reference binary |
| `src/dir_vfs.rs` | The reference binary's `Vfs` over a host folder (`std::fs` only); not part of the library |
| `examples/greet.rs` | Small example of a custom command |
| `examples/embed.rs` | Example of a program that runs the prompt on its own lines and output |
| `tests/cli.rs` | Integration tests of the binary |
| `.github/workflows/` | CI: `make precommit` (fmt, clippy, MSRV, tests, audit) on Linux, macOS and Windows, and `make coverage` on Linux |
