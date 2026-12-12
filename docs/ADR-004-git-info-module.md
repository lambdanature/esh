# ADR-004: The parts of the version as a module of constants

**Status:** Proposed
**Date:** 2026-12-12
**Issue:** [#82](https://github.com/lambdanature/esh/issues/82)

## Context

[ADR-002](ADR-002-git-version.md) added `git_version!()`, which gives one
string: `0.4.0 (3acc79c0c-dirty 2026-11-05)`. irsync wants to replace vergen
with esh-version, but it also uses the *parts* of that string in code:

- it puts version, commit and dirty flag into protocol messages and logs as
  separate fields;
- it treats a build as a release only when the commit is known and the tree
  was clean, so it must tell clean, dirty and unknown apart.

Parsing the parts back out of the string is fragile. irsync needs them
directly, from the same probe as the text, usable in `const` and `static`
items, from every crate of its workspace.

A procedural macro crate can export only macros, not types, so esh-version
can't hand over a `GitInfo` struct without becoming two crates.

## Decision

Add a second macro, `git_info!`, to the existing `esh-version` crate. It
runs the same probe as `git_version!()` once and writes a module of named
constants into the calling crate.

```rust
esh_version::git_info!(pub mod build);
```

expands to (in a dirty checkout):

```rust
/// Build information for this crate, from `esh_version::git_info!`
pub mod build {
    // rebuild triggers, the same files as git_version!()
    const _: &[u8] = ::core::include_bytes!("/…/.git/HEAD");
    // …

    /// The package version, from `CARGO_PKG_VERSION`
    pub const VERSION: &str = ::core::env!("CARGO_PKG_VERSION");
    /// The version with the commit, the same text as `git_version!()`
    pub const LONG_VERSION: &str =
        ::core::concat!(::core::env!("CARGO_PKG_VERSION"), " (3acc79c0c-dirty 2026-11-05)");
    /// The full commit id, `None` when unknown
    pub const COMMIT_ID: Option<&str> = Some("3acc79c0c1234567890abcdef1234567890abcde");
    /// The first 9 characters of the commit id, as used in `LONG_VERSION`
    pub const SHORT_COMMIT_ID: Option<&str> = Some("3acc79c0c");
    /// Whether tracked files differed from the commit, `None` when unknown
    pub const DIRTY: Option<bool> = Some(true);
    /// The commit date as `YYYY-MM-DD`, `None` when unknown
    pub const COMMIT_DATE: Option<&str> = Some("2026-11-05");
}
```

All constants are `&'static str`, `bool` or `Option`s of them, so they work
in `const` and `static` items.

### The call

- The caller writes an optional visibility (`pub`, `pub(crate)`, `pub(in …)`
  or none), the keyword `mod` and a name. The macro writes the module body.
- Attributes, including `///` doc comments, go inside the parentheses and
  are copied onto the module: `git_info!(/// Build info  pub mod build)`.
  Rust does not pass attributes written on a macro call to the macro.
  Without a doc attribute, the macro adds a default one, so callers with
  `missing_docs` get no warnings.
- Anything else (no `mod`, a body, a bad name, extra tokens) is a
  `compile_error!` pointing at the offending token. The macro never panics.
- The arguments are parsed by hand from the token stream. The grammar is
  tiny, and `syn` would roughly double the crate's compile time for users.

### The values in each case

| Case | `COMMIT_ID` / `SHORT_COMMIT_ID` | `DIRTY` | `COMMIT_DATE` | `LONG_VERSION` |
|---|---|---|---|---|
| git, clean | `Some` | `Some(false)` | `Some` | `0.4.0 (3acc79c0c 2026-11-05)` |
| git, dirty | `Some` | `Some(true)` | `Some` | `0.4.0 (3acc79c0c-dirty 2026-11-05)` |
| git, `git status` fails | `Some` | `None` | `Some` | `0.4.0 (3acc79c0c 2026-11-05)` |
| `.cargo_vcs_info.json`, no `dirty` key | `Some` | `Some(false)` | `None` | `0.4.0 (3acc79c0c)` |
| `.cargo_vcs_info.json`, `"dirty": true` | `Some` | `Some(true)` | `None` | `0.4.0 (3acc79c0c-dirty)` |
| neither | `None` | `None` | `None` | `0.4.0` |

`COMMIT_ID` and `SHORT_COMMIT_ID` are always both `Some` or both `None`.
`DIRTY` and `COMMIT_DATE` are `None` whenever `COMMIT_ID` is.

### Changes to the existing code

- `git::VcsInfo.dirty` becomes `Option<bool>`. Today a failing
  `git status` counts as clean, which would tell irsync an unknown tree is
  clean. An unknown state adds no `-dirty` to the text, so
  `git_version!()`'s output stays exactly as it is.
- `format_suffix` stays in `git.rs` and builds the text for both macros, so
  `LONG_VERSION` and `git_version!()` can't drift apart.
- A new `src/expand.rs` turns a probe result into tokens: the shared rebuild
  triggers, the `git_version!()` block (moved from `lib.rs`) and the
  `git_info!` module, plus the argument parser. `lib.rs` keeps only the two
  macro entry points and their docs.
- Dependencies stay `proc-macro2` and `quote`. No dev-dependencies.

Everything ADR-002 guarantees still holds for both macros: never failing the
build, `.cargo_vcs_info.json` winning over an enclosing repository, the
same rebuild triggers, `GIT_OPTIONAL_LOCKS=0`, the `GIT_DIR` family
removed, worktrees, and all host platforms including cross-compiling.

### Tests

- `git.rs`: the existing probe tests, updated for `Option<bool>`, plus a
  case where `git status` fails but `rev-parse` works (dirty is `None`).
- `expand.rs`: the generated module for each row of the table above, and
  the argument parser's accepted and rejected inputs.
- `tests/git_info.rs`: `LONG_VERSION == git_version!()`; `LONG_VERSION` can
  be rebuilt from the parts; the constants work in `const` and `static`;
  `pub mod`, `pub(crate) mod` and private `mod` compile; a doc attribute
  passed in the call ends up on the module.
- README and rustdoc examples for `git_info!`.

## Approaches considered

- **A module of named constants** (chosen): one probe for text and parts,
  named values, no new crate, and new constants can be added later without
  breaking callers.
- **Split into a library and a macro crate**: `esh-version` would hold a
  `GitInfo` type and re-export the macros from a new `esh-version-macros`.
  The cleanest API, and one type shared by all crates of a workspace, but
  one more crate to publish and a more complex release.
- **One macro returning a tuple**: one probe and no new crate, but values go
  by position (`sha` and `short_sha` are both `&str` and easy to swap),
  every caller has to write out the tuple type, and adding a field breaks
  them all.
- **One macro per part** (`git_sha!()`, `git_dirty!()`, …): each call runs
  git again, and nothing guarantees the parts agree with each other or with
  `git_version!()`.

## Consequences

- There is no shared type. Each crate that calls `git_info!` gets its own
  module with its own `CARGO_PKG_VERSION`; a workspace like irsync that
  wants a struct builds it from the constants.
- "Commit known" is `COMMIT_ID.is_some()`; there is no separate flag that
  could disagree with it.
- Each `git_info!` or `git_version!()` call runs the probe again. Calling
  `git_info!` once per crate and using `LONG_VERSION` instead of
  `git_version!()` avoids that.
- The doc-attribute-inside-the-call syntax is unusual and needs to be shown
  in the README.
- `git_info!` is an addition; `git_version!()` and `esh` are unchanged.
  esh users get `git_info!` through esh's existing `pub use esh_version`.
