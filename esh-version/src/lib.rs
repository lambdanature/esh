//! Version strings with the git commit hash, dirty state and commit date.
//!
//! [`git_version!`] gives the version of the crate it is used in, formatted like
//! `cargo --version`: `1.2.3 (3acc79c0c 2026-11-05)`. esh's `shell_config!` uses it when
//! esh's `git-version` feature is on (the default).
//!
//! [`git_info!`] gives the same information as separate constants (version, commit id,
//! dirty state, commit date) in a module of the calling crate, for programs that use the
//! parts in code.

use std::path::Path;

use proc_macro::TokenStream;
use quote::quote_spanned;

mod expand;
mod git;

/// The package version plus the commit it was built from, like `cargo --version`
///
/// Expands to a `&'static str` such as:
///
/// - `"1.2.3 (3acc79c0c 2026-11-05)"` in a git checkout
/// - `"1.2.3 (3acc79c0c-dirty 2026-11-05)"` when tracked files have uncommitted changes
///   (untracked files don't count)
/// - `"1.2.3 (3acc79c0c)"` for a packaged crate (e.g. installed from crates.io), read from
///   `.cargo_vcs_info.json`
/// - `"1.2.3"` when neither is available; it never fails the build
///
/// The version is the calling crate's `CARGO_PKG_VERSION`. The hash is the first 9
/// characters of the commit id and the date is the commit date, so every build of a commit
/// gets the same text. Cargo rebuilds the crate when `HEAD`, the current branch or the git
/// index change. Edits to tracked files that aren't Rust sources and aren't staged only show
/// up as `-dirty` after the next rebuild.
///
/// The result is a block, not a literal, so it can't go inside `concat!` or `#[doc = ...]`.
/// Put it in a `const` and join it with other constants using `const_format::concatcp!`.
///
/// # Examples
///
/// ```
/// const VERSION: &str = esh_version::git_version!();
/// assert!(VERSION.starts_with(env!("CARGO_PKG_VERSION")));
/// ```
#[proc_macro]
pub fn git_version(input: TokenStream) -> TokenStream {
    let input = proc_macro2::TokenStream::from(input);
    if let Some(first) = input.into_iter().next() {
        return quote_spanned! {first.span()=>
            ::core::compile_error!("`git_version!` takes no arguments")
        }
        .into();
    }
    expand::git_version(&probe()).into()
}

/// The parts of the version as constants in a module of the calling crate
///
/// `git_info!(pub mod build)` writes a module `build` with these constants, all from one
/// probe, the same one [`git_version!`] uses:
///
/// | Constant | Type | Example |
/// |---|---|---|
/// | `VERSION` | `&str` | `"1.2.3"`, the calling crate's `CARGO_PKG_VERSION` |
/// | `LONG_VERSION` | `&str` | `"1.2.3 (3acc79c0c-dirty 2026-11-05)"`, same as [`git_version!`] |
/// | `COMMIT_ID` | `Option<&str>` | the full commit id |
/// | `SHORT_COMMIT_ID` | `Option<&str>` | `"3acc79c0c"`, its first 9 characters |
/// | `DIRTY` | `Option<bool>` | whether tracked files differed from the commit |
/// | `COMMIT_DATE` | `Option<&str>` | `"2026-11-05"` |
///
/// `COMMIT_ID` is `None` when neither git nor `.cargo_vcs_info.json` names the commit;
/// `SHORT_COMMIT_ID`, `DIRTY` and `COMMIT_DATE` are then `None` too. `DIRTY` is also
/// `None` when git found the commit but couldn't tell whether the tree is clean, so unknown
/// is never mistaken for clean. A packaged crate has no `COMMIT_DATE`.
///
/// The visibility is yours to choose (`mod`, `pub mod`, `pub(crate) mod`, ...). Attributes,
/// doc comments included, go inside the parentheses, before the visibility; without a doc
/// comment the module gets a default one. Each call runs git again, so call it once per crate
/// and use `LONG_VERSION` instead of a separate [`git_version!`].
///
/// # Examples
///
/// ```
/// esh_version::git_info!(
///     /// Where this build comes from
///     pub mod build
/// );
///
/// assert_eq!(build::LONG_VERSION, esh_version::git_version!());
/// assert!(build::LONG_VERSION.starts_with(build::VERSION));
/// let is_release = build::COMMIT_ID.is_some() && build::DIRTY == Some(false);
/// # let _ = is_release;
/// ```
///
/// Anything but `[attributes] [visibility] mod <name>` is a compile error:
///
/// ```compile_fail
/// esh_version::git_info!(pub mod build {});
/// ```
#[proc_macro]
pub fn git_info(input: TokenStream) -> TokenStream {
    match expand::parse_mod_spec(input.into()) {
        Ok(spec) => expand::git_info(&spec, &probe()).into(),
        Err(err) => err.to_compile_error().into(),
    }
}

/// Probe the crate being compiled; an empty probe when Cargo didn't say where it is
fn probe() -> git::Probe {
    std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(
        || git::Probe {
            info: None,
            tracked: Vec::new(),
        },
        |dir| git::probe(Path::new(&dir)),
    )
}
