//! A [`Vfs`] over a folder on the host, using only `std::fs`.
//!
//! The VFS has its own paths: `/` is the root folder given on the command
//! line. It only reads; nothing is written. Paths that lead through a link
//! to a place outside the root folder are refused.

use std::fs;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use esh::prelude::*;
use esh::vfs::{DirEntry, FileKind, Metadata};

/// A folder on the host, seen as a VFS rooted at `/`.
pub struct DirVfs {
    root: PathBuf,
    /// `root` with all links followed, to check that paths stay inside it.
    real_root: PathBuf,
}

impl DirVfs {
    /// Open `root`, which must be an existing folder.
    ///
    /// # Errors
    ///
    /// `root` doesn't exist or isn't a folder.
    pub fn new(root: &Path) -> Result<Self, ShellError> {
        let open_err = |e: &dyn std::fmt::Display| {
            ShellError::Internal(format!("can't open VFS at '{}': {e}", root.display()))
        };
        let meta = fs::metadata(root).map_err(|e| open_err(&e))?;
        if !meta.is_dir() {
            return Err(open_err(&"not a directory"));
        }
        let real_root = root.canonicalize().map_err(|e| open_err(&e))?;
        Ok(Self {
            root: root.to_path_buf(),
            real_root,
        })
    }

    /// The host folder that is the VFS's `/`.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The host path for a VFS path, with links followed. Refuses paths
    /// that end up outside the root folder.
    fn host_path(&self, path: &Path) -> Result<PathBuf, ShellError> {
        let not_full =
            || ShellError::Internal(format!("'{}' isn't a full VFS path", path.display()));
        let mut parts = path.components();
        if parts.next() != Some(Component::RootDir) {
            return Err(not_full());
        }
        let mut host = self.real_root.clone();
        for part in parts {
            match part {
                Component::Normal(name) => host.push(name),
                _ => return Err(not_full()),
            }
        }
        let real = host.canonicalize()?;
        if real.starts_with(&self.real_root) {
            Ok(real)
        } else {
            Err(ShellError::Io(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "leads outside the VFS root",
            )))
        }
    }
}

fn kind_of(t: fs::FileType) -> FileKind {
    if t.is_dir() {
        FileKind::Dir
    } else if t.is_file() {
        FileKind::File
    } else if t.is_symlink() {
        FileKind::Symlink
    } else {
        FileKind::Other
    }
}

impl Vfs for DirVfs {
    // `parent` keeps the default: `..` after a link goes back to the folder
    // the link is in, as `cd ..` does in bash.

    fn metadata(&self, path: &Path) -> Result<Metadata, ShellError> {
        let meta = fs::metadata(self.host_path(path)?)?;
        let mut out = Metadata::new(kind_of(meta.file_type())).with_len(meta.len());
        if let Ok(t) = meta.modified() {
            out = out.with_modified(t);
        }
        Ok(out)
    }

    fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>, ShellError> {
        let mut out = Vec::new();
        for entry in fs::read_dir(self.host_path(path)?)? {
            let entry = entry?;
            out.push(DirEntry::new(
                entry.file_name(),
                kind_of(entry.file_type()?),
            ));
        }
        Ok(out)
    }

    fn open(&self, path: &Path) -> Result<Box<dyn Read + '_>, ShellError> {
        let host = self.host_path(path)?;
        if fs::metadata(&host)?.is_dir() {
            return Err(ShellError::Io(io::Error::new(
                io::ErrorKind::IsADirectory,
                "is a folder",
            )));
        }
        Ok(Box::new(fs::File::open(host)?))
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A folder with `a.txt` and `sub/b.txt`, and the VFS over it.
    fn sample() -> (tempfile::TempDir, DirVfs) {
        let dir = tempfile::tempdir().expect("tempdir");
        fs::write(dir.path().join("a.txt"), b"hello").unwrap();
        fs::create_dir(dir.path().join("sub")).unwrap();
        fs::write(dir.path().join("sub").join("b.txt"), b"bee").unwrap();
        let vfs = DirVfs::new(dir.path()).expect("open");
        (dir, vfs)
    }

    fn kind(err: ShellError) -> io::ErrorKind {
        match err {
            ShellError::Io(e) => e.kind(),
            other => unreachable!("not an I/O error: {other}"),
        }
    }

    #[test]
    fn opens_a_folder_at_its_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vfs = DirVfs::new(dir.path()).expect("open");
        assert_eq!(vfs.root(), dir.path());
        assert!(vfs.metadata(Path::new("/")).unwrap().is_dir());
    }

    #[test]
    fn opening_writes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _vfs = DirVfs::new(dir.path()).expect("open");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn rejects_a_missing_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let missing = dir.path().join("nope");
        assert!(matches!(
            DirVfs::new(&missing),
            Err(ShellError::Internal(_))
        ));
    }

    #[test]
    fn rejects_a_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        let file = dir.path().join("f");
        fs::write(&file, b"x").unwrap();
        let err = DirVfs::new(&file).err().expect("should fail");
        assert!(err.to_string().contains("not a directory"), "{err}");
    }

    #[test]
    fn metadata_of_files_and_folders() {
        let (_dir, vfs) = sample();
        let m = vfs.metadata(Path::new("/a.txt")).unwrap();
        assert_eq!((m.kind, m.len), (FileKind::File, Some(5)));
        assert!(m.modified.is_some());
        assert!(vfs.metadata(Path::new("/sub")).unwrap().is_dir());
        let err = vfs.metadata(Path::new("/nope")).unwrap_err();
        assert_eq!(kind(err), io::ErrorKind::NotFound);
    }

    #[test]
    fn lists_a_folder() {
        let (_dir, vfs) = sample();
        let mut entries = vfs.read_dir(Path::new("/")).unwrap();
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        assert_eq!(
            entries,
            vec![
                DirEntry::new("a.txt", FileKind::File),
                DirEntry::new("sub", FileKind::Dir)
            ]
        );
        let inner = vfs.read_dir(Path::new("/sub")).unwrap();
        assert_eq!(inner, vec![DirEntry::new("b.txt", FileKind::File)]);
    }

    #[test]
    fn reads_a_file() {
        let (_dir, vfs) = sample();
        let mut text = String::new();
        vfs.open(Path::new("/sub/b.txt"))
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "bee");
    }

    #[test]
    fn opening_a_folder_fails() {
        let (_dir, vfs) = sample();
        let err = vfs.open(Path::new("/sub")).err().expect("should fail");
        assert_eq!(kind(err), io::ErrorKind::IsADirectory);
    }

    #[test]
    fn refuses_paths_that_are_not_full() {
        let (_dir, vfs) = sample();
        assert!(vfs.metadata(Path::new("sub")).is_err());
        assert!(vfs.metadata(Path::new("/sub/../a.txt")).is_err());
    }

    #[test]
    #[cfg(unix)]
    fn refuses_links_out_of_the_root() {
        let outside = tempfile::tempdir().expect("tempdir");
        fs::write(outside.path().join("secret"), b"s").unwrap();
        let (dir, vfs) = sample();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("out")).unwrap();
        std::os::unix::fs::symlink(dir.path().join("sub"), dir.path().join("in")).unwrap();
        let err = vfs
            .open(Path::new("/out/secret"))
            .err()
            .expect("should fail");
        assert_eq!(kind(err), io::ErrorKind::PermissionDenied);
        assert!(vfs.read_dir(Path::new("/out")).is_err());
        // A link that stays inside works.
        assert!(vfs.open(Path::new("/in/b.txt")).is_ok());
    }
}
