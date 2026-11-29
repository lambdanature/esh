//! How VFS paths look to users: `/a/b` (POSIX) or `\a\b` (Windows).
//!
//! A VFS keeps its paths in one internal form. The path style only changes
//! how paths are printed for the user and how paths the user gives are read.

use std::path::{Component, Path, PathBuf};

/// The separator users see in VFS paths.
///
/// Shells with a VFS let users pick the style with `--path-style` or the
/// `<NAME>_PATH_STYLE` environment variable; the default is
/// [`PathStyle::native`]. Handlers get the chosen style from
/// [`Shell::path_style`](crate::Shell::path_style).
#[derive(Clone, Copy, Debug, PartialEq, Eq, clap::ValueEnum)]
pub enum PathStyle {
    /// `/` between folders, as on Linux and macOS.
    Posix,
    /// `\` between folders, as on Windows.
    Windows,
}

impl PathStyle {
    /// The style of the platform esh was built for: [`Windows`](Self::Windows)
    /// on Windows, [`Posix`](Self::Posix) everywhere else.
    #[must_use]
    pub const fn native() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else {
            Self::Posix
        }
    }

    /// The separator between folders: `/` or `\`.
    #[must_use]
    pub const fn separator(self) -> char {
        match self {
            Self::Posix => '/',
            Self::Windows => '\\',
        }
    }

    /// Show a VFS path to the user in this style.
    ///
    /// `/a/b` becomes `\a\b` in the Windows style. Parts that aren't valid
    /// Unicode are shown with a replacement character, as
    /// [`Path::display`] does.
    #[must_use]
    pub fn display(self, path: &Path) -> String {
        let sep = self.separator();
        let mut out = String::new();
        // Whether the next part needs a separator before it.
        let mut need_sep = false;
        for part in path.components() {
            match part {
                Component::Prefix(p) => {
                    out.push_str(&p.as_os_str().to_string_lossy());
                    need_sep = false;
                }
                Component::RootDir => {
                    out.push(sep);
                    need_sep = false;
                }
                Component::CurDir | Component::ParentDir | Component::Normal(_) => {
                    if need_sep {
                        out.push(sep);
                    }
                    out.push_str(&part.as_os_str().to_string_lossy());
                    need_sep = true;
                }
            }
        }
        out
    }

    /// Read a path the user gave in this style into a VFS path.
    ///
    /// In the Windows style both `\` and `/` separate folders, so
    /// `\a\b` and `/a/b` mean the same. In the POSIX style only `/`
    /// does, and a `\` is part of a name.
    #[must_use]
    pub fn parse(self, input: &str) -> PathBuf {
        match self {
            Self::Posix => PathBuf::from(input),
            Self::Windows => PathBuf::from(input.replace('\\', "/")),
        }
    }

    /// The name used on the command line: `posix` or `windows`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Posix => "posix",
            Self::Windows => "windows",
        }
    }
}

impl Default for PathStyle {
    fn default() -> Self {
        Self::native()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_matches_the_platform() {
        let expected = if cfg!(windows) {
            PathStyle::Windows
        } else {
            PathStyle::Posix
        };
        assert_eq!(PathStyle::native(), expected);
        assert_eq!(PathStyle::default(), expected);
    }

    #[test]
    fn separators() {
        assert_eq!(PathStyle::Posix.separator(), '/');
        assert_eq!(PathStyle::Windows.separator(), '\\');
    }

    #[test]
    fn names() {
        assert_eq!(PathStyle::Posix.name(), "posix");
        assert_eq!(PathStyle::Windows.name(), "windows");
    }

    #[test]
    fn root_in_each_style() {
        assert_eq!(PathStyle::Posix.display(Path::new("/")), "/");
        assert_eq!(PathStyle::Windows.display(Path::new("/")), "\\");
    }

    #[test]
    fn absolute_path_in_each_style() {
        let p = Path::new("/a/b/c");
        assert_eq!(PathStyle::Posix.display(p), "/a/b/c");
        assert_eq!(PathStyle::Windows.display(p), r"\a\b\c");
    }

    #[test]
    fn relative_path_in_each_style() {
        let p = Path::new("a/../b");
        assert_eq!(PathStyle::Posix.display(p), "a/../b");
        assert_eq!(PathStyle::Windows.display(p), r"a\..\b");
    }

    #[test]
    fn leading_dot_is_kept() {
        assert_eq!(PathStyle::Windows.display(Path::new("./a")), r".\a");
    }

    #[test]
    fn empty_path_stays_empty() {
        assert_eq!(PathStyle::Posix.display(Path::new("")), "");
        assert_eq!(PathStyle::Windows.display(Path::new("")), "");
    }

    #[test]
    fn trailing_separator_is_dropped() {
        assert_eq!(PathStyle::Windows.display(Path::new("/a/b/")), r"\a\b");
    }

    // On Unix a backslash is an ordinary character in a file name.
    #[test]
    #[cfg(unix)]
    fn backslash_in_a_unix_name_is_kept() {
        assert_eq!(PathStyle::Posix.display(Path::new(r"/a\b")), r"/a\b");
    }

    // Windows accepts both separators in a Path, so the POSIX style turns
    // backslashes into slashes there.
    #[test]
    #[cfg(windows)]
    fn posix_style_on_windows_uses_slashes() {
        assert_eq!(PathStyle::Posix.display(Path::new(r"\a\b")), "/a/b");
    }

    #[test]
    fn windows_parse_accepts_both_separators() {
        let want = PathBuf::from("/a/b");
        assert_eq!(PathStyle::Windows.parse(r"\a\b"), want);
        assert_eq!(PathStyle::Windows.parse("/a/b"), want);
        assert_eq!(PathStyle::Windows.parse(r"\a/b"), want);
    }

    #[test]
    #[cfg(unix)]
    fn posix_parse_keeps_backslashes() {
        assert_eq!(PathStyle::Posix.parse(r"/a\b"), PathBuf::from(r"/a\b"));
    }

    #[test]
    fn parse_then_display_round_trips() {
        for style in [PathStyle::Posix, PathStyle::Windows] {
            let shown = style.display(Path::new("/x/y"));
            assert_eq!(style.parse(&shown), PathBuf::from("/x/y"), "{style:?}");
        }
    }
}
