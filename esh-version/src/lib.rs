//! Version strings with the git commit hash, dirty state and commit date.
//!
//! [`git_version!`] gives the version of the crate it is used in, formatted like
//! `cargo --version`: `1.2.3 (3acc79c0c 2026-11-05)`. esh's `shell_config!` uses it when
//! esh's `git-version` feature is on (the default).

use std::path::Path;

use proc_macro::TokenStream;
use quote::{quote, quote_spanned};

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
    expand().into()
}

/// Expand `git_version!()` for the crate being compiled
fn expand() -> proc_macro2::TokenStream {
    let probe = std::env::var_os("CARGO_MANIFEST_DIR").map_or_else(
        || git::Probe {
            info: None,
            tracked: Vec::new(),
        },
        |dir| git::probe(Path::new(&dir)),
    );
    let suffix = git::format_suffix(probe.info.as_ref());
    // `include_bytes!` makes Cargo rebuild when these files change; paths that aren't
    // valid UTF-8 can't be written as a literal and are skipped.
    let tracked = probe.tracked.iter().filter_map(|path| path.to_str());
    quote! {{
        #( const _: &[u8] = ::core::include_bytes!(#tracked); )*
        ::core::concat!(::core::env!("CARGO_PKG_VERSION"), #suffix)
    }}
}
