# esh-version

Procedural macros that give your crate's version plus the commit it was
built from, the way `cargo --version` does:

```text
1.2.3 (3acc79c0c 2026-11-05)
```

It is part of [esh](https://crates.io/crates/esh), which uses it for
`mytool version` and `mytool --version` when its `git-version` feature is on
(the default). It works in any crate.

## Usage

```toml
[dependencies]
esh-version = "0.2"
```

```rust
const VERSION: &str = esh_version::git_version!();

fn main() {
    println!("mytool {VERSION}");
}
```

### With clap

Give it to clap as the version, and `--version` shows the commit too:

```rust
use clap::Parser;

const VERSION: &str = esh_version::git_version!();

/// My tool
#[derive(Parser)]
#[command(version = VERSION)]
struct Args {}

fn main() {
    let _args = Args::parse();
}
```

```text
$ mytool --version
mytool 1.2.3 (3acc79c0c 2026-11-05)
```

With clap's builder API, use `Command::new("mytool").version(VERSION)`.
For `-V` and `--version` to show different texts, set `long_version` as well.

## What it gives

`git_version!()` expands to a `&'static str`. The version is the calling
crate's `CARGO_PKG_VERSION`:

| Built from | Result |
|---|---|
| A git checkout | `1.2.3 (3acc79c0c 2026-11-05)` |
| A checkout with uncommitted changes to tracked files | `1.2.3 (3acc79c0c-dirty 2026-11-05)` |
| A packaged crate, such as one installed from crates.io | `1.2.3 (3acc79c0c)`, from Cargo's `.cargo_vcs_info.json` |
| Anything else | `1.2.3` |

- The hash is the first 9 characters of the commit id.
- The date is the commit date, not the build date, so every build of a commit
  gives the same text.
- Untracked files don't count as changes.
- It runs `git` at compile time. If git or the repository isn't there, it falls
  back to a shorter form and never fails the build.

Cargo rebuilds the crate when `HEAD`, the current branch or the git index
change.

The result is a block, not a literal, so it can't go inside `concat!` or
`#[doc = ...]`. Put it in a `const` and join it with other constants using
`const_format::concatcp!`.

The design is in
[ADR-002](https://github.com/lambdanature/esh/blob/main/docs/ADR-002-git-version.md).

## The parts: `git_info!`

When your program uses the commit or the dirty state in code (to decide
whether a build is a release, to send them over the network, or to log them
as separate fields), `git_info!` gives each part as a constant. It writes
a module into your crate:

```rust
esh_version::git_info!(pub mod build);

fn main() {
    println!("{}", build::LONG_VERSION); // same as git_version!()
    let is_release = build::COMMIT_ID.is_some() && build::DIRTY == Some(false);
    println!("release build: {is_release}");
}
```

| Constant | Type | Example |
|---|---|---|
| `VERSION` | `&str` | `"1.2.3"`, the crate's `CARGO_PKG_VERSION` |
| `LONG_VERSION` | `&str` | `"1.2.3 (3acc79c0c-dirty 2026-11-05)"` |
| `COMMIT_ID` | `Option<&str>` | the full commit id |
| `SHORT_COMMIT_ID` | `Option<&str>` | `"3acc79c0c"` |
| `DIRTY` | `Option<bool>` | `Some(true)` |
| `COMMIT_DATE` | `Option<&str>` | `"2026-11-05"` |

`LONG_VERSION` is always the same text as `git_version!()`; all values come
from one run of git. In each case:

| Built from | `COMMIT_ID` | `DIRTY` | `COMMIT_DATE` |
|---|---|---|---|
| A git checkout | `Some` | `Some(false)` or `Some(true)` | `Some` |
| A git checkout where `git status` fails | `Some` | `None` | `Some` |
| A packaged crate | `Some` | `Some(false)` or `Some(true)` | `None` |
| Anything else | `None` | `None` | `None` |

`SHORT_COMMIT_ID` is `Some` exactly when `COMMIT_ID` is. An unknown dirty
state is `None`, never `Some(false)`, and adds no `-dirty` to the text.

You choose the module's name and visibility: `mod git`, `pub mod build`,
`pub(crate) mod version`. Rust doesn't pass attributes written on a macro
call to the macro, so put them, doc comments included, inside the
parentheses:

```rust
esh_version::git_info!(
    /// Where this build comes from
    pub mod build
);
```

Without one, the module gets a default doc comment, so `missing_docs` stays
quiet. The constants work in `const` and `static` items. Each call runs git
again, so call `git_info!` once per crate and use its `LONG_VERSION` rather
than also calling `git_version!()`.

The design is in
[ADR-004](https://github.com/lambdanature/esh/blob/main/docs/ADR-004-git-info-module.md).

## License

Licensed under either of

 * Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
 * MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
