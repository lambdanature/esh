# ADR-002: Versions that name the commit they were built from

**Status:** Accepted
**Date:** 2026-12-11
**Issue:** [#73](https://github.com/lambdanature/esh/issues/73)

## Context

`shell_config!()` gave programs their Cargo version only (`1.2.3`). Bug
reports should name the exact build, the way `cargo --version` does:
`cargo 1.100.1 (3acc79c0c 2026-11-05)`.

`shell_config!` expands in the program's crate, so the version has to be the
program's, not esh's. Finding the commit means running git at compile time in
the program's crate folder, which only a procedural macro (or the program's
own `build.rs`) can do.

## Decision

- A new crate, `esh-version`, holds versioning code only. It is a
  procedural macro crate with one macro, `git_version!()`, which expands to a
  `&'static str`:
  - `1.2.3 (3acc79c0c 2026-11-05)` in a git checkout: 9-character hash,
    commit date (not build date, so every build of a commit matches)
  - `1.2.3 (3acc79c0c-dirty 2026-11-05)` when tracked files differ from the
    commit; untracked files don't count
  - `1.2.3 (3acc79c0c)` for packaged crates, from `.cargo_vcs_info.json`,
    checked before git so a crate unpacked inside another repository never
    picks up that repository's hash
  - `1.2.3` otherwise; it never fails the build
- The expansion includes `include_bytes!` of git's `HEAD`, branch ref,
  `packed-refs` and index files, so Cargo rebuilds after a commit or checkout.
- git runs with `GIT_OPTIONAL_LOCKS=0` (so `git status` doesn't rewrite the
  watched index and cause rebuild loops, or hold `index.lock` while an IDE
  expands macros) and without `GIT_DIR` and related variables (so builds
  from git hooks see the program's own repository).
- esh has a `git-version` feature, on by default. `shell_config!` gets its
  version from a hidden helper macro that is defined twice, once per feature
  state. The check has to be on the definition: a `cfg!` inside the body
  would test the program's features.
- `--version` is set from `ShellConfig` after the program's own arguments,
  so it always matches the `version` command.
- `shell_config!` and esh's other macros stay in `esh`.

## Approaches considered

- **Procedural macro in its own crate** (chosen): every esh program gets it
  through `shell_config!()` with no extra setup.
- **A `build.rs` helper** (as Cargo and vergen do): gives a real string
  literal and precise rebuilds, but every program would need its own
  `build.rs`, so `shell_config!()` couldn't do it for them.
- **Inside `esh` itself:** not possible; procedural macros must live in a
  crate of their own.

## Consequences

- The macro's result is a block, not a literal: it can't go inside
  `concat!` or `#[doc = ...]`. Workaround: put it in a `const` and join it
  with `const_format::concatcp!`.
- `-dirty` can be stale after edits to files that are neither Rust sources
  nor staged, until the next rebuild. It covers the whole repository, not
  only the crate.
- A vendored crate without `.cargo_vcs_info.json` inside another repository
  picks up that repository's hash.
- The index file is read on every build of the program's crate, which costs
  time in very large repositories.
- Releases publish `esh-version` before `esh` (see `DEVELOPING.md`).
- Programs that never set `#[command(version)]` now get a `--version` flag.
