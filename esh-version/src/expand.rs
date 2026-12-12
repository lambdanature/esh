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
                TokenTree::Group(group) => matches!(
                    group.stream().into_iter().next(),
                    Some(TokenTree::Ident(ident)) if ident == "doc"
                ),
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
}
