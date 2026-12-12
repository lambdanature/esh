//! Turn a probe result into the tokens the macros expand to.

use std::path::PathBuf;

use proc_macro2::TokenStream;
use quote::quote;

use crate::git::{self, Probe};

/// `const _` items that make Cargo rebuild when these files change
///
/// `include_bytes!` is how a proc macro tells Cargo about a file it depends on. Paths
/// that aren't valid UTF-8 can't be written as a literal and are skipped.
pub fn rebuild_triggers(tracked: &[PathBuf]) -> TokenStream {
    let tracked = tracked.iter().filter_map(|path| path.to_str());
    quote! {
        #( const _: &[u8] = ::core::include_bytes!(#tracked); )*
    }
}

/// The expansion of `git_version!()`: a block that evaluates to the version text
pub fn git_version(probe: &Probe) -> TokenStream {
    let triggers = rebuild_triggers(&probe.tracked);
    let suffix = git::format_suffix(probe.info.as_ref());
    quote! {{
        #triggers
        ::core::concat!(::core::env!("CARGO_PKG_VERSION"), #suffix)
    }}
}

#[cfg(test)]
// Tests may panic on failure.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn git_version_no_info() {
        let out = git_version(&Probe {
            info: None,
            tracked: Vec::new(),
        })
        .to_string();
        assert!(out.contains("CARGO_PKG_VERSION"), "{out}");
        assert!(out.contains("\"\""), "{out}");
        assert!(!out.contains("include_bytes"), "{out}");
    }

    #[test]
    fn git_version_with_triggers() {
        let out = git_version(&Probe {
            info: None,
            tracked: vec![PathBuf::from("/x/HEAD")],
        })
        .to_string();
        assert!(out.contains("include_bytes"), "{out}");
        assert!(out.contains("\"/x/HEAD\""), "{out}");
    }
}
