//! `git_info!` used in a real crate; the tests run in a git checkout, so the commit is known.

// Tests may panic on failure.
#![allow(clippy::expect_used, clippy::indexing_slicing)]

esh_version::git_info!(pub mod build);

esh_version::git_info!(pub(crate) mod in_crate);

esh_version::git_info!(
    /// A doc comment given in the call
    pub mod documented
);

esh_version::git_info!(#[no_implicit_prelude] mod no_prelude);

mod inner {
    esh_version::git_info!(mod private);

    pub const LONG_VERSION: &str = private::LONG_VERSION;
}

macro_rules! wrap {
    ($v:vis mod $n:ident) => {
        esh_version::git_info!($v mod $n);
    };
}

wrap!(pub mod wrapped);

macro_rules! wrap_with_attrs {
    ($(#[$m:meta])* $v:vis mod $n:ident) => {
        esh_version::git_info!($(#[$m])* $v mod $n);
    };
}

wrap_with_attrs!(
    /// Forwarded doc
    mod wrapped_private
);

#[test]
fn same_as_git_version() {
    assert_eq!(build::LONG_VERSION, esh_version::git_version!());
}

#[test]
fn every_call_agrees() {
    for long in [
        in_crate::LONG_VERSION,
        documented::LONG_VERSION,
        no_prelude::LONG_VERSION,
        inner::LONG_VERSION,
        wrapped::LONG_VERSION,
        wrapped_private::LONG_VERSION,
    ] {
        assert_eq!(long, build::LONG_VERSION);
    }
}

#[test]
fn parts_rebuild_long_version() {
    let short = build::SHORT_COMMIT_ID.expect("commit known");
    let dirty = if build::DIRTY == Some(true) {
        "-dirty"
    } else {
        ""
    };
    let date = build::COMMIT_DATE
        .map(|d| format!(" {d}"))
        .unwrap_or_default();
    assert_eq!(
        format!("{} ({short}{dirty}{date})", build::VERSION),
        build::LONG_VERSION
    );
}

#[test]
fn known_commit() {
    assert_eq!(build::VERSION, env!("CARGO_PKG_VERSION"));
    let id = build::COMMIT_ID.expect("commit known");
    assert_eq!(id.len(), 40);
    assert!(id.chars().all(|c| c.is_ascii_hexdigit()), "{id}");
    assert_eq!(build::SHORT_COMMIT_ID, Some(&id[..9]));
    assert!(build::DIRTY.is_some());
    let date = build::COMMIT_DATE.expect("date known");
    assert_eq!(date.len(), 10, "{date}");
    assert_eq!(&date[4..5], "-", "{date}");
    assert_eq!(&date[7..8], "-", "{date}");
}

#[test]
fn usable_in_const_and_static() {
    const C: Option<&str> = build::COMMIT_ID;
    static S: &str = build::LONG_VERSION;
    assert_eq!(C, build::COMMIT_ID);
    assert!(S.starts_with(build::VERSION));
}
