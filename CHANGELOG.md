# Releases

## 0.2.4 - 2026-12-20

### Features

- **Hear about failed prompt lines.** `ShellConfig::on_line_failed` sets a hook that is called once for every line at the prompt, typed or piped in, that fails. It gets the line as typed and the kind of failure (`LineFailure`), also for lines no handler sees, such as a mistyped command. A program that groups changes can use it to refuse a later `commit` (#100).
- **Handlers can see the line as typed.** The new `Shell::current_line` returns the prompt line that is running, before aliases are expanded, for example to list queued changes the way the user wrote them (#103).

### Fixes

- **Aliases survive a nested prompt.** When a handler opened a prompt inside another prompt, the outer prompt lost the aliases defined in it. They are now back when the inner prompt ends (#95).
- **The VFS works again after a caught panic.** If a handler or a program's `PromptOutput` panicked while the VFS was in use and the program caught it, every later `ls`, `cat`, `cd` or `with_vfs` failed (#94).
- **Ctrl-D ends the line with plain stdin.** With the `stdin` input method on a terminal, output after Ctrl-D, such as a warning from `on_prompt_end`, started right behind the prompt. It now starts on a line of its own, as it did with rustyline (#96).

### Dependencies

- **The optional `reedline` line editor is now version 0.54** (was 0.53). The prompt works as before (#97).

## 0.2.3 - 2026-12-20

### Features

- **Embed the prompt in your program.** The new `Shell::run_prompt_with` runs the prompt on lines from your own `LineSource`, such as a text box, and can send everything esh writes to your own `PromptOutput`. Handlers can write there too with the new `Shell::write_output`. `ShellConfig::prompt_text` sets the prompt text before every line, and `ShellConfig::on_prompt_end` is called at `exit` and end of input and can keep an interactive prompt running, for example to warn about unsaved changes. See `docs/ADR-005-embed-prompt.md` and `examples/embed.rs` (#89).

### Changes

- **No panic when output can't be written.** `--help`, `version` and error messages panicked when stdout or stderr was closed early (`mytool --help | true`); this is now an ordinary error (#89).
- **`exit` in a prompt that a handler opened inside another prompt** ends only the inner one (#89).

## 0.2.2 - 2026-12-12

- **The parts of the version as constants.** The new `esh_version::git_info!(pub mod build)` writes a module with `VERSION`, `LONG_VERSION` (the same text as `git_version!()`), `COMMIT_ID`, `SHORT_COMMIT_ID`, `DIRTY` and `COMMIT_DATE`, all from one run of git and usable in `const` and `static` items. It is for programs that use the commit or the dirty state in code. An unknown dirty state (`git status` failed) is `None`, never reported as clean; the `git_version!()` text is unchanged. See `docs/ADR-004-git-info-module.md` (#82).

## 0.2.1 - 2026-12-11

- **`esh-version` has a README**, so its crates.io page explains what the crate does. Both crates now list a crates.io category. No code changes (#80).

## 0.2.0 - 2026-12-11

### Features

- **Clean error messages.** New `Shell::run_main()` and `run_args_main()` return an `ExitCode` and print errors as one line, `<name>: <error>`, instead of Rust's debug output (`Error: Io(Os { .. })`). The reference binary and `examples/greet.rs` use it. New `Shell::name()` (#28).

- **Interactive mode.** `mytool shell` opens a prompt that runs commands line by line until `exit` or Ctrl-D. Errors are reported and the prompt goes on. Piped input (`mytool shell < commands.txt`) runs without a prompt and exits with 1 if any line failed. Lines over 64 KiB are rejected.
- **Shared command list.** New `ShellConfig::shared_args`, `shared_cmds` and `shared_handler` register commands for both the command line and the prompt. `version` and `pwd` are now shared.
- **Line editors.** New Cargo features `rustyline` (on by default) and `reedline` (off). With both, users pick with `shell --line-editor` or `<NAME>_LINE_EDITOR`.
- **New `ShellError::InvalidInput`** for a rejected line of prompt input.
- **Path style for VFS paths.** Shells with a VFS take `--path-style posix|windows` and `<NAME>_PATH_STYLE`; `pwd` then prints `/a/b` or `\a\b`. The default is `windows` on Windows and `posix` elsewhere, so **`pwd` on Windows now prints `\` instead of `/`**. New `PathStyle` and `Shell::path_style()` let your own commands show and read paths the same way (#8).
- **Quoting that matches your shell.** At the prompt and in alias bodies, quotes and escapes now work like bash/zsh on Linux and macOS and like PowerShell on Windows. With PowerShell rules, `\` is an ordinary character, so `C:\Users\me` can be typed as it is; the backtick escapes (`` `n ``, `` `t ``, `` `u{1f980} ``), `'it''s'` and `"say ""hi"""` work. Programs pick the rules with `ShellConfig::quoting(Quoting::Posix | Quoting::PowerShell)`; handlers can read them with `Shell::quoting()`. New `Quoting::split` and `split_bytes` split a line with either rules (#46).
- **`-i` / `--interactive`** start the prompt like `mytool shell` does (`mytool -p dir -i`). Combined with a command it is a usage error. esh only adds the names the program doesn't use itself, so a program's own `-i` keeps working (#35).
- **Default handler.** New `ShellConfig::default_handler` runs a handler when the command line has no subcommand (`mytool`, `mytool -p dir`) instead of a usage error. The ready-made `esh::prompt_handler()` opens the prompt there; it calls the new `Shell::run_prompt()`, which has a default implementation (#24).
- **Aliases.** At the prompt, `alias ll='ls -l'` makes `ll foo` run `ls -l foo`; `alias` lists them, `alias NAME` shows one and `unalias NAME` (or `unalias -a`) removes them. Programs can ship aliases with `ShellConfig::alias`; these also work as the first argument on the command line. Only the first word is expanded, and an alias is never expanded inside its own expansion, so `ls='ls -F'` works and aliases can't loop. Quoting any part of a command name (`'ls'`, `l's'`) runs the command itself instead of the alias (#34).
- **VFS commands and a usable `Vfs` interface.** Shells with a VFS now have `ls` and `cat`, and `cd` at the prompt; `..` never goes above the VFS root. The `Vfs` trait gets `metadata`, `read_dir`, `open` and `parent`, each with a default, and a new `esh::vfs` module holds `Metadata`, `DirEntry`, `FileKind` and `resolve()`. Your own commands reach the VFS through the new `Shell::with_vfs`, `cwd`, `set_cwd` and `resolve_path`. The reference binary's `DirVfs` refuses links that lead outside its folder. See `docs/ADR-001-vfs-interface.md` (#5).
- **Versions name their commit.** With the new `git-version` Cargo feature (on by default), `shell_config!()` sets the version to `1.2.3 (3acc79c0c 2026-11-05)`, like `cargo --version`: the commit hash, `-dirty` for uncommitted changes to tracked files, and the commit date. Installed from crates.io it is `1.2.3 (3acc79c0c)`, outside git just `1.2.3`. It comes from the new `esh-version` crate. `--version` now always shows the same text as the `version` command (#73).
- **`ls -l`, `ls -a` and the `ll` / `la` aliases.** `ls -l` shows each entry's kind, size and last change time; `ls -a` also lists names starting with `.`; `-la` combines them. Times are local with the new `local-time` Cargo feature (on by default, using `jiff`) and UTC without it. The reference binary ships `ll` (`ls -l`) and `la` (`ls -la`) as aliases (#71).

### Changes

- **Breaking: `Vfs::cwd()` is gone.** The shell now keeps the current folder; read it with `Shell::cwd()`. Remove `cwd` from your `Vfs` implementations. `Vfs` and `VfsLookup` now live in `esh::vfs` and are still exported at the crate root (#5).
- **Fewer dependencies.** esh no longer depends on `tracing-panic`; it logs panics with its own hook, as before. It also turns off `tracing`'s default features, so `tracing-attributes` is no longer built. That let `clap` move to 4.6.10 and `thiserror` to 2.0.21 (#57).
- **Log colors follow the terminal.** Log messages are now colored only when stderr is a terminal, and never with `NO_COLOR` set; piped or redirected logs are plain text. esh colors them itself with `anstyle`, which `clap` already uses, and turns off `tracing-subscriber`'s default features, so `nu-ansi-term` is no longer built (#74).
- **Smaller crate package.** The published `esh` crate now ships only the sources, examples, tests, ADRs, README, CHANGELOG and licenses, not the repo's CI and tooling files (#78).
- **Minimum supported Rust version is now 1.95.0** (needed by the optional `reedline` line editor).
- Built-in commands now have help texts.
- `die!()` no longer logs its message at error level; `run_main()` prints it once (#28).
- `quit` works as another name for `exit` at the prompt (#30).
- **C-style escapes moved from `"..."` to `$'...'`, as in bash.** Inside double quotes only `\"`, `\\`, `\$` and `` \` `` are escapes now; `"a\tb"` stays `a\tb` and `"C:\Users"` keeps its backslash. Write `$'a\tb'` for a tab. This applies to `shell_parse_line` and the POSIX prompt rules; `shell_parse_arg` is unchanged. **Breaking** if you relied on escapes in double quotes (#46).
- **On Windows the prompt uses PowerShell quoting by default**, so `\` is no longer an escape there; use the backtick, or `.quoting(Quoting::Posix)` for the old rules. **Breaking** for Windows scripts that used `\` escapes (#46).
- **Alias names can't contain a backtick**, and `alias` lists bodies quoted for the shell's rules (`'it''s'` with PowerShell rules). New `ShellParseError::TrailingBacktick` (#46).
- **Backslashes outside quotes now work as in POSIX shells**: `\X` is just `X`, so `\version` is `version` and `a\tb` is `atb`. Escape sequences such as `\t`, `\x41` and `\u{1f980}` now only work inside double quotes (`"a\tb"`) and in `shell_parse_arg`. **Breaking** if you relied on unquoted escapes (#4).
- **Command-line arguments are no longer escape-processed.** `Shell::run` passed every argument through `shell_parse_arg`, so `'a\tb'` reached handlers with a tab in it. Arguments are now used exactly as the calling shell passes them (#4).
- **`get_cmd_basename` and `get_cmd_fallback` return `String`** instead of `&'static String`, and no longer cache their result, so each call honours its own fallback. **Breaking** for code that relied on the `'static` reference; `Shell::name()` no longer has a default implementation for the same reason (#10).
- **README states platform support**, including what differs on Windows. All tests now also run on Windows, except one that needs `/tmp` (#9).
- **The 64 KiB line limit for piped input now covers only the line's content.** A line of exactly 64 KiB ending in `\r\n` (as in files written on Windows) was rejected, because the `\r` counted towards the limit (#27).
- **No panic on arguments that aren't valid UTF-8.** `Shell::run` and `get_cmd_basename` now read them with `std::env::args_os`; clap reports such an argument as a usage error (#12).

### Dependencies

- **Removed the unused `test-log` dependency.** Programs that use esh no longer download and build it.
- **Removed `vfs-kit`.** Only the reference binary used it, yet every program using the library built it. The binary now has its own small `std::fs` VFS, which also fixes `Access denied` when two copies start in the same folder, works on read-only folders and no longer writes a check file into the folder it opens (#26).

## 0.1.1 - 2026-02-18

### Safety & Security

- **Removed hidden `expect()` panic** in the `add_sh!` macro handler closures; now returns `ShellError::Internal` instead of panicking.
- **Replaced `process::exit()` in argument parsing** with proper `ExitCode` returns, so the library never silently terminates the host process on clap errors.
- **Refactored `die!` macro** to return `Err(ShellError::Fatal(...))` instead of calling `process::exit(1)`, making it safe to use in library code.
- **Added `#![forbid(unsafe_code)]`** to the reference binary.
- **Sanitized environment variable names** via new `make_env_ident()` function — shell names with hyphens, spaces, or symbols are now cleaned to valid `[A-Z0-9_]` identifiers.
- **Moved clippy lints to `Cargo.toml`** (`[lints.clippy]`) with strict deny rules including `pedantic`, `nursery`, `unwrap_used`, `expect_used`, `panic`, `indexing_slicing`, and more.

### API Changes

- **`Shell::run()` and `Shell::run_args()` now return `Result<ExitCode, ShellError>`** instead of `Result<(), ShellError>`, giving callers control over process exit codes.
- **New `ShellError::Fatal` variant** for errors raised by the `die!` macro.
- **New `ShellError::Clap` variant** for argument parsing errors (already printed to stderr by clap).
- **New `ShellConfig::no_init_tracing()`** method to suppress automatic tracing subscriber setup, useful when creating additional shells in a process that already has a subscriber.
- **Exported `make_env_ident()`** as a public API for sanitizing strings into valid environment variable names.
- **Handler return type** changed to `Result<ExitCode, ShellError>` with a `HANDLER_SUCCESS` constant for convenience.

### Performance

- **ASCII fast path in `push_char`** — the shell parser now pushes ASCII characters directly as a single byte, avoiding `encode_utf8` overhead for the common case.
- **Added `#[inline]` hints** to hot parser helpers (`push_char`, `hex_digit`, `parse_backslash_escape`) for better cross-crate inlining.

### Testing

- **125+ unit tests, 15 integration tests, 4 doc tests** (up from ~30 total in 0.1.0).
- Added **concurrent access tests** for VFS mutex and handler dispatch using scoped threads.
- Added **non-UTF-8 `OsString` tests** on Unix for the `shell_parse_arg` conversion path.
- Added **`die!` macro tests** covering all three invocation forms.
- Added **`shell_config!` macro tests** and `no_init_tracing` tests.
- Added **`make_env_ident` tests** covering edge cases (leading digits, symbols, unicode, empty input).
- Added **code coverage enforcement** via `cargo-tarpaulin` (>80% threshold).

### CI & Tooling

- **GitHub Actions CI** with `rustfmt`, `clippy`, `cargo nextest`, and `cargo audit`.
- **Cross-platform testing** on Ubuntu, macOS, and Windows.
- **Switched to `cargo-nextest`** for faster, more reliable test execution.
- **Pre-commit hook** runs formatting, clippy, and security audit checks.
- Fixed `.rustfmt.toml` edition to match `Cargo.toml` (2021).

### Bug Fixes

- Fixed octal escape overflow in the shell parser (`\0400` no longer silently wraps).
- Fixed silent argument dropping in `Shell::run()`.
- Replaced `OsStringExt` with cross-platform `os_str_bytes` crate.
- Tracing init failure is now non-fatal (warning printed to stderr instead of aborting).

## 0.1.0 - 2026-02-16

Initial release of the **esh** (Embeddable Shell) library and reference binary.

### Library

- **Shell framework** (`ShellConfig` builder pattern) for assembling command-driven CLI applications with pluggable arguments, subcommands, and handlers via `clap` derive integration.
- **`Shell` trait** with `run()` and `run_args()` for executing from `env::args()` or a supplied iterator.
- **`Vfs` trait** -- a backend-agnostic virtual filesystem interface. The library has no dependency on any concrete VFS crate; consumers implement `Vfs` for their chosen backend.
- **Built-in commands**: `version`, `exit`, `pwd` (when a VFS is configured).
- **POSIX-like shell parser** (`shell_parse_line`, `shell_parse_arg`):
  - Single-quoted literals, double-quoted strings with escape processing.
  - Backslash escapes: `\n`, `\t`, `\r`, `\a`, `\b`, `\e`, `\f`, `\v`, `\\`, `\'`, `\"`, `\$`, `` \` ``, `\ `.
  - Hex bytes (`\xHH`), Unicode scalars (`\u{H..H}`), octal (`\0ooo`).
  - Line continuations (`\` + newline) and `#` comments at word boundaries.
- **Structured logging** via `tracing` with configurable verbosity (`-q`, `-v`/`-vv`/`-vvv`) and per-crate env-filter support (`<NAME>_LOG` environment variable).
- **Utility macros**: `die!` (fatal exit with tracing), `pluralize!`, `shell_config!`.

### Reference Binary (`esh`)

- Demonstrates library usage with `vfs-kit`'s `DirFS` as the VFS backend.
- `-p`/`--path` flag to open a VFS rooted at a host directory (validates and canonicalizes the path).
- Thin `DirFsVfs` adapter implementing the library's `Vfs` trait, keeping the backend choice out of the library.

### Known Limitations

- Interactive shell mode is not yet implemented (CLI subcommand dispatch only).
- The `Vfs` trait currently exposes only `cwd()`; additional filesystem operations will be added in future releases.
- Shell parser is Unix-only (`OsStringExt` for raw byte handling); Windows support is planned.
