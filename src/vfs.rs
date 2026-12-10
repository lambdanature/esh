//! The VFS interface: a folder tree a program plugs into its shell.
//!
//! A program implements [`Vfs`] for its storage and registers it with
//! [`ShellConfig::vfs_lookup`](crate::ShellConfig::vfs_lookup). The shell
//! keeps the current folder and turns what users type into full VFS paths
//! (see [`resolve`]), so a [`Vfs`] only ever sees absolute paths that
//! start with `/` and have no `.` or `..` parts. Commands reach the VFS
//! through [`Shell::with_vfs`](crate::Shell::with_vfs).
//!
//! The design is recorded in `docs/ADR-001-vfs-interface.md`.

use std::ffi::OsString;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use clap::ArgMatches;

use crate::path_style::PathStyle;
use crate::shell::ShellError;

/// What kind of entry a VFS path names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FileKind {
    /// A file with contents.
    File,
    /// A folder that holds other entries.
    Dir,
    /// A link to another entry, for backends that report links as such.
    Symlink,
    /// Anything else (a device, a socket, ...).
    Other,
}

/// Facts about one VFS entry, from [`Vfs::metadata`].
///
/// Build one with [`Metadata::new`] and the `with_*` methods; fields may
/// be added in later versions.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Metadata {
    /// What kind of entry this is.
    pub kind: FileKind,
    /// The size in bytes, if the backend knows it.
    pub len: Option<u64>,
    /// When the entry last changed, if the backend knows it.
    pub modified: Option<SystemTime>,
}

impl Metadata {
    /// Metadata of the given kind, with no size or time.
    #[must_use]
    pub const fn new(kind: FileKind) -> Self {
        Self {
            kind,
            len: None,
            modified: None,
        }
    }

    /// The same metadata with its size in bytes.
    #[must_use]
    pub const fn with_len(mut self, len: u64) -> Self {
        self.len = Some(len);
        self
    }

    /// The same metadata with the time the entry last changed.
    #[must_use]
    pub const fn with_modified(mut self, modified: SystemTime) -> Self {
        self.modified = Some(modified);
        self
    }

    /// Whether this is a folder.
    #[must_use]
    pub fn is_dir(&self) -> bool {
        self.kind == FileKind::Dir
    }
}

/// One entry of a folder, from [`Vfs::read_dir`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DirEntry {
    /// The entry's name inside its folder (not a path).
    pub name: OsString,
    /// What kind of entry this is.
    pub kind: FileKind,
}

impl DirEntry {
    /// An entry with this name and kind.
    #[must_use]
    pub fn new(name: impl Into<OsString>, kind: FileKind) -> Self {
        Self {
            name: name.into(),
            kind,
        }
    }
}

/// The error the default methods of [`Vfs`] return.
fn unsupported(what: &str) -> ShellError {
    ShellError::Io(io::Error::new(
        io::ErrorKind::Unsupported,
        format!("this VFS doesn't support {what}"),
    ))
}

/// A folder tree that a shell's commands can work on.
///
/// Every path a method gets is absolute: it starts with `/` and has no `.`
/// or `..` parts. Implement only what the backend can do: each method
/// except [`parent`](Self::parent) returns a [`ShellError::Io`] with
/// [`io::ErrorKind::Unsupported`] unless it is implemented. Report other
/// failures as [`ShellError::Io`] with the matching kind (`NotFound`,
/// `PermissionDenied`, ...).
///
/// A backend over real storage must keep paths inside its root: if a
/// path leads through a link to a place outside it, refuse the path.
pub trait Vfs: Send {
    /// The folder that holds `path`, or `None` when `path` is the top.
    ///
    /// The shell calls this for each `..` in a path the user typed. The
    /// default handles POSIX-style paths: it drops the last part, and `/`
    /// has no parent. Override it when going up means something else in
    /// your backend. The result must again be an absolute path without
    /// `.` or `..` parts; the shell refuses anything else.
    fn parent(&self, path: &Path) -> Option<PathBuf> {
        path.parent().map(Path::to_path_buf)
    }

    /// Facts about the entry at `path`.
    ///
    /// # Errors
    ///
    /// The entry doesn't exist or can't be read, or the VFS doesn't
    /// support this.
    fn metadata(&self, path: &Path) -> Result<Metadata, ShellError> {
        let _ = path;
        Err(unsupported("reading metadata"))
    }

    /// The entries of the folder at `path`, without `.` and `..`, in any
    /// order.
    ///
    /// # Errors
    ///
    /// `path` doesn't exist, isn't a folder or can't be read, or the VFS
    /// doesn't support this.
    fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>, ShellError> {
        let _ = path;
        Err(unsupported("listing folders"))
    }

    /// Open the file at `path` for reading.
    ///
    /// # Errors
    ///
    /// `path` doesn't exist, isn't a file or can't be read, or the VFS
    /// doesn't support this.
    fn open(&self, path: &Path) -> Result<Box<dyn Read + '_>, ShellError> {
        let _ = path;
        Err(unsupported("reading files"))
    }
}

type VfsLookupFn = dyn Fn(&ArgMatches) -> Result<Box<dyn Vfs>, ShellError> + Send + Sync;

/// A shared closure that creates a [`Vfs`] from the parsed command-line arguments.
pub type VfsLookup = Arc<VfsLookupFn>;

/// Whether `path` is a full VFS path: it starts with `/` and has only
/// plain names after that.
fn is_clean(path: &Path) -> bool {
    let mut parts = path.components();
    parts.next() == Some(Component::RootDir) && parts.all(|c| matches!(c, Component::Normal(_)))
}

/// An error unless `path` is a full VFS path.
pub(crate) fn check_clean(path: &Path, what: &str) -> Result<(), ShellError> {
    if is_clean(path) {
        Ok(())
    } else {
        Err(ShellError::Internal(format!(
            "'{}' from {what} isn't a full VFS path",
            path.display()
        )))
    }
}

/// Turn what a user typed into a full VFS path.
///
/// `input` is read in `style` (see [`PathStyle::parse`]). A relative path
/// starts at `cwd`; an empty one is `cwd` itself. `.` parts are dropped,
/// and each `..` goes to [`Vfs::parent`] of the path so far, or stays where
/// it is at the top. [`Shell::resolve_path`](crate::Shell::resolve_path)
/// does the same with the shell's VFS, folder and style; use this one when
/// you already hold the VFS in [`Shell::with_vfs`](crate::Shell::with_vfs).
///
/// # Errors
///
/// `cwd` isn't a full VFS path, `input` has a drive or other prefix
/// (`C:` on Windows), or [`Vfs::parent`] returns a path that isn't a full
/// VFS path.
pub fn resolve(
    vfs: &dyn Vfs,
    cwd: &Path,
    style: PathStyle,
    input: &str,
) -> Result<PathBuf, ShellError> {
    check_clean(cwd, "the current folder")?;
    let typed = style.parse(input);
    let mut path = if typed.has_root() {
        PathBuf::from("/")
    } else {
        cwd.to_path_buf()
    };
    for part in typed.components() {
        match part {
            Component::Prefix(_) => {
                return Err(ShellError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{input}: VFS paths have no drive"),
                )));
            }
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                if let Some(parent) = vfs.parent(&path) {
                    check_clean(&parent, "the VFS's parent()")?;
                    path = parent;
                }
            }
            Component::Normal(name) => path.push(name),
        }
    }
    Ok(path)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// A VFS with only the default methods.
    struct Bare;
    impl Vfs for Bare {}

    /// A VFS where `..` always goes straight to the top.
    struct Flat;
    impl Vfs for Flat {
        fn parent(&self, path: &Path) -> Option<PathBuf> {
            (path != Path::new("/")).then(|| PathBuf::from("/"))
        }
    }

    /// A VFS whose `parent` breaks the rules.
    struct Broken;
    impl Vfs for Broken {
        fn parent(&self, _: &Path) -> Option<PathBuf> {
            Some(PathBuf::from("relative"))
        }
    }

    fn res(vfs: &dyn Vfs, cwd: &str, input: &str) -> PathBuf {
        resolve(vfs, Path::new(cwd), PathStyle::Posix, input).unwrap()
    }

    #[test]
    fn absolute_paths_ignore_the_current_folder() {
        assert_eq!(res(&Bare, "/a/b", "/c/d"), Path::new("/c/d"));
    }

    #[test]
    fn relative_paths_start_at_the_current_folder() {
        assert_eq!(res(&Bare, "/a", "b/c"), Path::new("/a/b/c"));
        assert_eq!(res(&Bare, "/a", ""), Path::new("/a"));
        assert_eq!(res(&Bare, "/a", "."), Path::new("/a"));
        assert_eq!(res(&Bare, "/a", "./b/./c/"), Path::new("/a/b/c"));
    }

    #[test]
    fn dot_dot_goes_up_and_stops_at_the_top() {
        assert_eq!(res(&Bare, "/a/b", ".."), Path::new("/a"));
        assert_eq!(res(&Bare, "/a/b", "../c"), Path::new("/a/c"));
        assert_eq!(res(&Bare, "/a", "../../.."), Path::new("/"));
        assert_eq!(res(&Bare, "/", "/../x"), Path::new("/x"));
    }

    #[test]
    fn dot_dot_asks_the_vfs() {
        assert_eq!(res(&Flat, "/a/b/c", ".."), Path::new("/"));
        assert_eq!(res(&Flat, "/a/b/c", "../d"), Path::new("/d"));
    }

    #[test]
    fn a_bad_parent_is_an_error() {
        let err = resolve(&Broken, Path::new("/a"), PathStyle::Posix, "..").unwrap_err();
        assert!(err.to_string().contains("parent()"), "{err}");
    }

    #[test]
    fn a_bad_current_folder_is_an_error() {
        for cwd in ["a", "/a/../b"] {
            assert!(
                resolve(&Bare, Path::new(cwd), PathStyle::Posix, "x").is_err(),
                "{cwd}"
            );
        }
    }

    #[test]
    fn windows_style_reads_backslashes() {
        let p = resolve(&Bare, Path::new("/a"), PathStyle::Windows, r"b\..\c").unwrap();
        assert_eq!(p, Path::new("/a/c"));
        let p = resolve(&Bare, Path::new("/a"), PathStyle::Windows, r"\x").unwrap();
        assert_eq!(p, Path::new("/x"));
    }

    #[test]
    #[cfg(windows)]
    fn drive_letters_are_refused() {
        let err = resolve(&Bare, Path::new("/"), PathStyle::Windows, r"C:\x").unwrap_err();
        assert!(err.to_string().contains("no drive"), "{err}");
    }

    #[test]
    fn default_methods_are_unsupported() {
        let p = Path::new("/x");
        let errs = [
            Bare.metadata(p).err(),
            Bare.read_dir(p).err(),
            Bare.open(p).err(),
        ];
        for err in errs {
            match err {
                Some(ShellError::Io(e)) => assert_eq!(e.kind(), io::ErrorKind::Unsupported),
                other => panic!("unexpected: {other:?}"),
            }
        }
    }

    #[test]
    fn default_parent_is_posix() {
        assert_eq!(Bare.parent(Path::new("/a/b")), Some(PathBuf::from("/a")));
        assert_eq!(Bare.parent(Path::new("/a")), Some(PathBuf::from("/")));
        assert_eq!(Bare.parent(Path::new("/")), None);
    }

    #[test]
    fn metadata_builder() {
        let t = SystemTime::UNIX_EPOCH;
        let m = Metadata::new(FileKind::File).with_len(3).with_modified(t);
        assert_eq!(
            (m.kind, m.len, m.modified),
            (FileKind::File, Some(3), Some(t))
        );
        assert!(!m.is_dir());
        assert!(Metadata::new(FileKind::Dir).is_dir());
        let e = DirEntry::new("x", FileKind::Dir);
        assert_eq!(e.name, OsString::from("x"));
        assert_eq!(e.kind, FileKind::Dir);
    }
}
