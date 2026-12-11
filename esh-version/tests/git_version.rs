// Tests may panic on failure.
#![allow(clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

const VERSION: &str = esh_version::git_version!();

/// `<CARGO_PKG_VERSION> (<9 hex>[-dirty] YYYY-MM-DD)`, as this test runs in a git checkout
#[test]
fn shape() {
    let rest = VERSION
        .strip_prefix(env!("CARGO_PKG_VERSION"))
        .expect("starts with the package version");
    let inner = rest
        .strip_prefix(" (")
        .and_then(|r| r.strip_suffix(')'))
        .expect("has a parenthesised suffix");
    let (hash, date) = inner.split_once(' ').expect("hash and date");
    let hash = hash.strip_suffix("-dirty").unwrap_or(hash);
    assert_eq!(hash.len(), 9, "{VERSION}");
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()), "{VERSION}");
    assert_eq!(date.len(), 10, "{VERSION}");
    assert_eq!(&date[4..5], "-", "{VERSION}");
    assert_eq!(&date[7..8], "-", "{VERSION}");
}

#[test]
fn usable_in_a_static() {
    static V: &str = esh_version::git_version!();
    assert_eq!(V, VERSION);
}
