//! A [`Vfs`] over a folder on the host, using only `std::fs`.
//!
//! The VFS has its own paths: `/` is the root folder given on the command
//! line, and the current directory starts there. Opening it only reads the
//! host folder; nothing is written.

use std::path::{Path, PathBuf};

use esh::prelude::*;

/// A folder on the host, seen as a VFS rooted at `/`.
pub struct DirVfs {
    root: PathBuf,
    cwd: PathBuf,
}

impl DirVfs {
    /// Open `root`, which must be an existing folder.
    ///
    /// # Errors
    ///
    /// `root` doesn't exist or isn't a folder.
    pub fn new(root: &Path) -> Result<Self, ShellError> {
        let meta = std::fs::metadata(root).map_err(|e| {
            ShellError::Internal(format!("can't open VFS at '{}': {e}", root.display()))
        })?;
        if !meta.is_dir() {
            return Err(ShellError::Internal(format!(
                "can't open VFS at '{}': not a directory",
                root.display()
            )));
        }
        Ok(Self {
            root: root.to_path_buf(),
            cwd: PathBuf::from("/"),
        })
    }

    /// The host folder that is the VFS's `/`.
    pub fn root(&self) -> &Path {
        &self.root
    }
}

impl Vfs for DirVfs {
    fn cwd(&self) -> &Path {
        &self.cwd
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn opens_a_folder_at_its_root() {
        let dir = tempfile::tempdir().expect("tempdir");
        let vfs = DirVfs::new(dir.path()).expect("open");
        assert_eq!(vfs.cwd(), Path::new("/"));
        assert_eq!(vfs.root(), dir.path());
    }

    #[test]
    fn opening_writes_nothing() {
        let dir = tempfile::tempdir().expect("tempdir");
        let _vfs = DirVfs::new(dir.path()).expect("open");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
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
        std::fs::write(&file, b"x").unwrap();
        let err = DirVfs::new(&file).err().expect("should fail");
        assert!(err.to_string().contains("not a directory"), "{err}");
    }
}
