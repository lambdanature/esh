# ADR-001: A VFS interface that embedding programs can implement and use

**Status:** Accepted
**Date:** 2026-12-10
**Issue:** [#5](https://github.com/lambdanature/esh/issues/5)

## Context

esh lets a program attach a VFS (a virtual folder tree) through
`ShellConfig::vfs_lookup`. Today that interface is a stub:

- The `Vfs` trait has one method, `cwd()`. An implementation can only
  report a folder name.
- Handlers get `&dyn Shell`, which has no way to reach the VFS. Only the
  built-in `pwd` can, because it reaches into the private `BasicShell`.
- The only implementation is `DirVfs` in the reference binary
  (`src/dir_vfs.rs`), which is not part of the library.

#5 asks for more VFS operations and built-in commands such as `cd`, `ls`
and `cat`. Built on today's trait, those commands would again use private
access, and programs embedding esh still couldn't write their own VFS
commands. Planned features such as dumping protobuf files (#7) need to read
files through the VFS.

Constraints:

- The library must not panic or exit the process.
- The trait is used as `Box<dyn Vfs>` and `&dyn Shell`, so both must stay
  object-safe: no generic methods.
- esh is alpha, so breaking changes are allowed, but each one goes in
  CHANGELOG.md.

## Decision

### 1. esh owns the current folder and resolves paths

The shell, not the VFS, keeps the current folder. It starts at `/` each
time the VFS is created. esh turns what the user typed into a full VFS
path in one place:

1. Parse it with the shell's `PathStyle` (`/` or `\`).
2. If it is relative, join it to the current folder.
3. Drop `.` parts. For each `..` part, ask the VFS for the parent of the
   path so far (`Vfs::parent`, below). If it has none, stay where it is.

What "going up" means is left to the VFS, because it differs between
backends: following a symlink back to where it came from or to the
folder that holds its target, a key prefix in an object store, a folder
inside an archive. The default handles POSIX-style paths: it drops the
last part, and `/` has no parent.

VFS methods only ever receive absolute paths that start with `/` and
have no `.` or `..` parts. esh checks that `parent` keeps to this and
returns an error if it doesn't. `Vfs::cwd()` is removed; this is a
breaking change.

### 2. The trait has a small set of read-only operations

```rust
pub trait Vfs: Send {
    /// The folder that holds `path`, or `None` at the top.
    /// Default: POSIX-style, drop the last part; `/` has no parent.
    fn parent(&self, path: &Path) -> Option<PathBuf>;
    /// Facts about one entry. Default: an `Unsupported` error.
    fn metadata(&self, path: &Path) -> Result<Metadata, ShellError>;
    /// The entries of a folder, without `.` and `..`. Default: `Unsupported`.
    fn read_dir(&self, path: &Path) -> Result<Vec<DirEntry>, ShellError>;
    /// Open a file for reading. Default: `Unsupported`.
    fn open(&self, path: &Path) -> Result<Box<dyn Read + '_>, ShellError>;
}

#[non_exhaustive]
pub struct Metadata { pub kind: FileKind, pub len: Option<u64>, pub modified: Option<SystemTime> }

#[non_exhaustive]
pub struct DirEntry { pub name: OsString, pub kind: FileKind }

#[non_exhaustive]
pub enum FileKind { File, Dir, Symlink, Other }
```

- `parent` has a working default. Every other method has a default that returns a
  `ShellError::Io` with `io::ErrorKind::Unsupported`. An implementation
  provides only what its backend can do, and adding methods later doesn't
  break existing implementations.
- Errors use `ShellError::Io` with the matching `io::ErrorKind`
  (`NotFound`, `PermissionDenied`, ...). There are no new error variants.
- `open` returns a reader instead of the whole file, so large files don't
  have to fit in memory.
- `#[non_exhaustive]` lets fields and kinds be added later without a
  breaking change. Implementations build `Metadata` and `DirEntry` with
  constructors (`Metadata::new(kind)` plus setters).

Writing (`write`, `mkdir`, `remove`, `rename`) is left for later. It will
be added the same way, as methods with defaults.

### 3. Handlers reach the VFS through `Shell`

New methods on the `Shell` trait, each with a default for shells without
a VFS:

```rust
/// Run `f` with the VFS. Errors if there is no VFS, or if it is already in use.
fn with_vfs(&self, f: &mut dyn FnMut(&dyn Vfs) -> Result<(), ShellError>)
    -> Result<(), ShellError>;
/// The current VFS folder.
fn cwd(&self) -> Result<PathBuf, ShellError>;
/// Make `path` (already resolved) the current folder; it must be a folder.
fn set_cwd(&self, path: &Path) -> Result<(), ShellError>;
/// Turn what the user typed into a full VFS path (step 1 above).
fn resolve_path(&self, input: &str) -> Result<PathBuf, ShellError>;
```

`resolve_path` asks the VFS for parents, so it takes the VFS lock
itself. Handlers call it before `with_vfs`, not inside it. For
code that already holds the VFS, the same rule is a public function,
`esh::vfs::resolve(vfs, cwd, style, input)`.

`with_vfs` holds the VFS lock while `f` runs. Other threads wait for
it. The shell remembers which thread holds it, so a handler that calls
`with_vfs` again from inside `f` gets an error instead of a deadlock.

### 4. Built-in commands use only this public interface

`cd`, `ls` and `cat` (and the existing `pwd`) are rewritten to use
only `with_vfs`, `cwd`, `set_cwd` and `resolve_path`. They are
present only when a VFS is configured. If the built-ins need something,
so will an outside command, so this keeps the public interface complete.

### 5. Staying inside the root

With the default `parent`, `..` can't go above `/`, and esh rejects a
custom `parent` that returns a path that isn't absolute.
Symlinks are the implementation's job, because only it knows what a link
points to. The trait docs say so. `DirVfs` follows the link on the host,
and refuses the path if it ends up outside its root folder.

## Options considered

### Who owns the current folder

- **esh (chosen).** One rule for `..` and relative paths in every
  backend. Implementations are stateless and simpler. A backend that has
  its own notion of a current folder can't use it.
- **The VFS (today's design, plus `set_cwd`).** Every implementation
  must handle relative paths and `..` itself, and could get them wrong or
  differently. Needs `&mut self`.

### What `..` means

- **Ask the VFS, with a POSIX default (chosen).** Each backend can decide
  what "up" means, and most get it for free.
- **Always lexical, in esh.** One fixed rule. Wrong for backends where
  going up depends on more than the path text, such as symlinks followed
  on the host.

### How handlers reach the VFS

- **A closure, `with_vfs` (chosen).** Works with `&dyn Shell` and keeps
  the lock scoped to the closure.
- **Return a lock guard.** Simpler to call, but puts `MutexGuard` in the
  public API and lets callers hold the lock across other shell calls.
- **Pass the VFS to every handler.** Changes the `Handler` signature for
  every command, including those that don't use a VFS.

### Reading files

- **`open` returning `Box<dyn Read>` (chosen).** Streams large files.
- **`read` returning `Vec<u8>`.** Simpler, but loads the whole file.

## Consequences

- Programs can write their own VFS-backed commands, and their own VFS
  backends, with the same tools the built-ins use.
- Implementing a VFS gets easier: no path handling unless the backend
  needs its own idea of "up", and only the methods the backend supports.
- Resolving a path with `..` in it takes the VFS lock, so it happens
  outside `with_vfs`, or through `esh::vfs::resolve` inside it.
- Removing `Vfs::cwd()` breaks existing implementations. That's
  acceptable while esh is alpha; it goes in CHANGELOG.md.
- The `vfs_cwd_is_accessible_from_handler` test, which never touched the
  VFS, is replaced by tests that use `with_vfs` from a handler.
- A symlink check is up to each implementation. A careless backend could
  let `cat` read outside its root.
- Write operations, and commands such as `stat`, are still to come.

## Action items

1. Add the trait methods (with the default `parent`), `Metadata`, `DirEntry` and `FileKind`, and the
   `Shell` methods, with unit tests for path resolution.
2. Implement them in `DirVfs`, including the symlink check.
3. Rewrite `pwd` on the public interface; add `cd`, `ls` and `cat`, with
   tests in `tests/cli.rs` against a temporary folder.
4. Update README.md and CHANGELOG.md.
