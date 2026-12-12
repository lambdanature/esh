//! Turn a probe result into the tokens the macros expand to.

use std::path::PathBuf;

use proc_macro2::{Delimiter, Ident, Span, TokenStream, TokenTree};
use quote::{quote, quote_spanned};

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

/// Error message when the call doesn't have the shape `[vis] mod <name>`
pub const EXPECTED_MOD: &str = "expected `mod <name>`, e.g. `git_info!(pub mod build)`";
/// Error message when `mod` isn't followed by a name
pub const EXPECTED_NAME: &str = "expected a module name after `mod`";
/// Error message for anything after the module name
pub const TRAILING: &str =
    "unexpected tokens after the module name; git_info! writes the module body itself";

/// The parsed arguments of `git_info!`: `#[attrs] <vis> mod <name>`
pub struct ModSpec {
    /// Each attribute whole, `#` and its bracket group, `///` comments included
    pub attrs: Vec<TokenStream>,
    /// The visibility as written, empty for a private module
    pub vis: TokenStream,
    /// The module name
    pub name: Ident,
}

impl ModSpec {
    /// Whether the caller gave the module a doc comment or `#[doc]` attribute
    pub fn has_doc(&self) -> bool {
        self.attrs.iter().any(|attr| {
            attr.clone().into_iter().any(|tt| match tt {
                TokenTree::Group(group) => {
                    // A wrapping macro's `$m:meta` arrives as an invisible group
                    let mut inner = Vec::new();
                    flatten(group.stream(), &mut inner);
                    matches!(inner.first(), Some(TokenTree::Ident(ident)) if ident == "doc")
                }
                _ => false,
            })
        })
    }
}

/// Why the arguments of `git_info!` were rejected
pub struct ParseError {
    /// Where to point the error
    pub span: Span,
    /// What is wrong, one of the constants above
    pub message: &'static str,
}

impl ParseError {
    fn at(token: Option<&TokenTree>, message: &'static str) -> Self {
        Self {
            span: token.map_or_else(Span::call_site, TokenTree::span),
            message,
        }
    }

    /// A `compile_error!` pointing at the offending token
    pub fn to_compile_error(&self) -> TokenStream {
        let message = self.message;
        quote_spanned! {self.span=> ::core::compile_error!(#message); }
    }
}

/// Unwrap invisible groups, which appear when the arguments come from another macro's
/// `$v:vis` or `$n:ident`
fn flatten(input: TokenStream, out: &mut Vec<TokenTree>) {
    for tt in input {
        match tt {
            TokenTree::Group(group) if group.delimiter() == Delimiter::None => {
                flatten(group.stream(), out);
            }
            other => out.push(other),
        }
    }
}

/// Parse `#[attrs] [pub [(..)]] mod <name>`, with nothing after the name
pub fn parse_mod_spec(input: TokenStream) -> Result<ModSpec, ParseError> {
    let mut tokens = Vec::new();
    flatten(input, &mut tokens);
    let mut tokens = tokens.into_iter().peekable();

    let mut attrs = Vec::new();
    while let Some(TokenTree::Punct(hash)) = tokens.peek() {
        if hash.as_char() != '#' {
            break;
        }
        let hash = tokens.next();
        match tokens.next() {
            Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Bracket => {
                attrs.push(quote!(#hash #group));
            }
            other => return Err(ParseError::at(other.as_ref(), EXPECTED_MOD)),
        }
    }

    let mut vis = TokenStream::new();
    if matches!(tokens.peek(), Some(TokenTree::Ident(ident)) if ident == "pub") {
        vis.extend(tokens.next());
        if matches!(
            tokens.peek(),
            Some(TokenTree::Group(group)) if group.delimiter() == Delimiter::Parenthesis
        ) {
            vis.extend(tokens.next());
        }
    }

    match tokens.next() {
        Some(TokenTree::Ident(ident)) if ident == "mod" => {}
        other => return Err(ParseError::at(other.as_ref(), EXPECTED_MOD)),
    }
    let name = match tokens.next() {
        Some(TokenTree::Ident(name)) => name,
        other => return Err(ParseError::at(other.as_ref(), EXPECTED_NAME)),
    };
    if let Some(extra) = tokens.next() {
        return Err(ParseError::at(Some(&extra), TRAILING));
    }
    Ok(ModSpec { attrs, vis, name })
}

/// The values of a `git_info!` module, before they become tokens
#[derive(Debug, PartialEq, Eq)]
pub struct InfoValues {
    /// `COMMIT_ID`
    pub commit_id: Option<String>,
    /// `SHORT_COMMIT_ID`
    pub short_commit_id: Option<String>,
    /// `DIRTY`
    pub dirty: Option<bool>,
    /// `COMMIT_DATE`
    pub commit_date: Option<String>,
    /// What `LONG_VERSION` adds to the package version, the same as `git_version!()`
    pub suffix: String,
}

/// Work out the module's values from what the probe found
pub fn info_values(info: Option<&git::VcsInfo>) -> InfoValues {
    InfoValues {
        commit_id: info.map(|i| i.sha.clone()),
        short_commit_id: info.map(|i| git::short_sha(&i.sha).to_owned()),
        dirty: info.and_then(|i| i.dirty),
        commit_date: info.and_then(|i| i.date.clone()),
        suffix: git::format_suffix(info),
    }
}

fn opt_str(value: Option<&str>) -> TokenStream {
    value.map_or_else(
        || quote!(::core::option::Option::None),
        |s| quote!(::core::option::Option::Some(#s)),
    )
}

fn opt_bool(value: Option<bool>) -> TokenStream {
    value.map_or_else(
        || quote!(::core::option::Option::None),
        |b| quote!(::core::option::Option::Some(#b)),
    )
}

/// The expansion of `git_info!`: the caller's module filled with the constants
pub fn git_info(spec: &ModSpec, probe: &Probe) -> TokenStream {
    let ModSpec { attrs, vis, name } = spec;
    let default_doc = (!spec.has_doc()).then(
        || quote!(#[doc = "Build information for this crate, from `esh_version::git_info!`"]),
    );
    let triggers = rebuild_triggers(&probe.tracked);
    let values = info_values(probe.info.as_ref());
    let suffix = &values.suffix;
    let commit_id = opt_str(values.commit_id.as_deref());
    let short_commit_id = opt_str(values.short_commit_id.as_deref());
    let dirty = opt_bool(values.dirty);
    let commit_date = opt_str(values.commit_date.as_deref());
    quote! {
        #(#attrs)*
        #default_doc
        #vis mod #name {
            #triggers

            #[doc = "The package version, from `CARGO_PKG_VERSION`"]
            pub const VERSION: &str = ::core::env!("CARGO_PKG_VERSION");
            #[doc = "The version with the commit, the same text as `esh_version::git_version!()`"]
            pub const LONG_VERSION: &str =
                ::core::concat!(::core::env!("CARGO_PKG_VERSION"), #suffix);
            #[doc = "The full commit id, `None` when unknown"]
            pub const COMMIT_ID: ::core::option::Option<&str> = #commit_id;
            #[doc = "The first 9 characters of the commit id, as used in `LONG_VERSION`"]
            pub const SHORT_COMMIT_ID: ::core::option::Option<&str> = #short_commit_id;
            #[doc = "Whether tracked files differed from the commit, `None` when unknown"]
            pub const DIRTY: ::core::option::Option<bool> = #dirty;
            #[doc = "The commit date as `YYYY-MM-DD`, `None` when unknown"]
            pub const COMMIT_DATE: ::core::option::Option<&str> = #commit_date;
        }
    }
}

#[cfg(test)]
// Tests may panic on failure.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use proc_macro2::Group;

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

    fn parse_ok(input: TokenStream) -> ModSpec {
        match parse_mod_spec(input) {
            Ok(spec) => spec,
            Err(e) => panic!("rejected: {}", e.message),
        }
    }

    fn parse_err(input: TokenStream) -> &'static str {
        parse_mod_spec(input)
            .err()
            .expect("should be rejected")
            .message
    }

    fn none_group(inner: TokenStream) -> TokenStream {
        TokenTree::Group(Group::new(Delimiter::None, inner)).into()
    }

    #[test]
    fn parses_private_mod() {
        let spec = parse_ok(quote!(mod git));
        assert!(spec.vis.is_empty());
        assert_eq!(spec.name.to_string(), "git");
        assert!(spec.attrs.is_empty());
    }

    #[test]
    fn parses_visibilities() {
        assert_eq!(parse_ok(quote!(pub mod build)).vis.to_string(), "pub");
        assert_eq!(
            parse_ok(quote!(pub(crate) mod v)).vis.to_string(),
            "pub (crate)"
        );
        let spec = parse_ok(quote!(pub(in crate::a) mod b));
        assert_eq!(spec.vis.to_string(), "pub (in crate :: a)");
        assert_eq!(spec.name.to_string(), "b");
    }

    #[test]
    fn parses_raw_name() {
        assert_eq!(parse_ok(quote!(mod r#type)).name.to_string(), "r#type");
    }

    #[test]
    fn parses_attributes() {
        let spec = parse_ok(quote!(#[doc = "x"] #[allow(dead_code)] pub mod b));
        assert_eq!(spec.attrs.len(), 2);
        assert!(spec.has_doc());
        let spec = parse_ok(quote!(#[allow(dead_code)] mod b));
        assert_eq!(spec.attrs.len(), 1);
        assert!(!spec.has_doc());
    }

    #[test]
    fn finds_doc_forwarded_by_another_macro() {
        // `$(#[$m:meta])*` in a wrapping macro hands over `#[<invisible group>]`
        let inner = none_group(quote!(doc = "x"));
        let attr: TokenStream = quote!(#[#inner]);
        let mut input = attr;
        input.extend(quote!(mod b));
        assert!(parse_ok(input).has_doc());
    }

    #[test]
    fn unwraps_invisible_groups() {
        let mut input = none_group(quote!(pub));
        input.extend(quote!(mod));
        input.extend(none_group(quote!(build)));
        let spec = parse_ok(input);
        assert_eq!(spec.vis.to_string(), "pub");
        assert_eq!(spec.name.to_string(), "build");
    }

    #[test]
    fn rejects_bad_input() {
        assert_eq!(parse_err(quote!()), EXPECTED_MOD);
        assert_eq!(parse_err(quote!(build)), EXPECTED_MOD);
        assert_eq!(parse_err(quote!(pub build)), EXPECTED_MOD);
        assert_eq!(parse_err(quote!(mod)), EXPECTED_NAME);
        assert_eq!(parse_err(quote!(mod 3)), EXPECTED_NAME);
        assert_eq!(
            parse_err(quote!(
                mod build {}
            )),
            TRAILING
        );
        assert_eq!(
            parse_err(quote!(
                mod build;
            )),
            TRAILING
        );
        assert_eq!(parse_err(quote!(mod a b)), TRAILING);
    }

    #[test]
    fn compile_error_names_the_problem() {
        let err = parse_mod_spec(quote!(build)).err().expect("rejected");
        let out = err.to_compile_error().to_string();
        assert!(out.contains("compile_error"), "{out}");
        assert!(out.contains("expected"), "{out}");
    }

    const FULL: &str = "3acc79c0c1234567890abcdef1234567890abcde";

    fn vcs(dirty: Option<bool>, date: Option<&str>) -> git::VcsInfo {
        git::VcsInfo {
            sha: FULL.to_owned(),
            dirty,
            date: date.map(str::to_owned),
        }
    }

    fn values(dirty: Option<bool>, date: Option<&str>, suffix: &str) -> InfoValues {
        InfoValues {
            commit_id: Some(FULL.to_owned()),
            short_commit_id: Some("3acc79c0c".to_owned()),
            dirty,
            commit_date: date.map(str::to_owned),
            suffix: suffix.to_owned(),
        }
    }

    #[test]
    fn values_git_clean() {
        assert_eq!(
            info_values(Some(&vcs(Some(false), Some("2026-11-05")))),
            values(Some(false), Some("2026-11-05"), " (3acc79c0c 2026-11-05)")
        );
    }

    #[test]
    fn values_git_dirty() {
        assert_eq!(
            info_values(Some(&vcs(Some(true), Some("2026-11-05")))),
            values(
                Some(true),
                Some("2026-11-05"),
                " (3acc79c0c-dirty 2026-11-05)"
            )
        );
    }

    #[test]
    fn values_dirty_unknown() {
        assert_eq!(
            info_values(Some(&vcs(None, Some("2026-11-05")))),
            values(None, Some("2026-11-05"), " (3acc79c0c 2026-11-05)")
        );
    }

    #[test]
    fn values_packaged() {
        assert_eq!(
            info_values(Some(&vcs(Some(false), None))),
            values(Some(false), None, " (3acc79c0c)")
        );
        assert_eq!(
            info_values(Some(&vcs(Some(true), None))),
            values(Some(true), None, " (3acc79c0c-dirty)")
        );
    }

    #[test]
    fn values_unknown() {
        assert_eq!(
            info_values(None),
            InfoValues {
                commit_id: None,
                short_commit_id: None,
                dirty: None,
                commit_date: None,
                suffix: String::new(),
            }
        );
    }

    fn empty_probe() -> Probe {
        Probe {
            info: None,
            tracked: Vec::new(),
        }
    }

    #[test]
    fn module_gets_a_default_doc() {
        let out = git_info(&parse_ok(quote!(pub mod build)), &empty_probe()).to_string();
        assert_eq!(out.matches("# [doc").count(), 7, "{out}");
        assert!(out.contains("Build information for this crate"), "{out}");
        assert!(out.contains("pub mod build"), "{out}");
    }

    #[test]
    fn caller_doc_replaces_default() {
        let spec = parse_ok(quote!(#[doc = "Mine"] mod build));
        let out = git_info(&spec, &empty_probe()).to_string();
        assert_eq!(out.matches("# [doc").count(), 7, "{out}");
        assert!(!out.contains("Build information for this crate"), "{out}");
        assert!(out.contains("\"Mine\""), "{out}");
    }

    #[test]
    fn module_values_are_literals() {
        let probe = Probe {
            info: Some(vcs(Some(true), Some("2026-11-05"))),
            tracked: vec![PathBuf::from("/x/HEAD")],
        };
        let out = git_info(&parse_ok(quote!(mod build)), &probe).to_string();
        for needle in [
            "include_bytes",
            "\" (3acc79c0c-dirty 2026-11-05)\"",
            FULL,
            "\"3acc79c0c\"",
            "Some (true)",
            "\"2026-11-05\"",
        ] {
            assert!(out.contains(needle), "{needle} missing in {out}");
        }
    }
}
