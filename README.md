# esh - Embeddable Shell

_Note: This is pre-release / alpha software, use at your own
discretion. The interactive mode is new and basic (no variables or
saved history yet). See
[the issues](https://github.com/lambdanature/esh/issues) for next steps,
[CHANGELOG.md](CHANGELOG.md) for latest news, and [DEVELOPING.md](DEVELOPING.md) for making changes._

A Rust library for building interactive, command-driven CLI
applications. **esh** provides a shell framework that handles argument parsing,
command dispatch, VFS integration, and structured logging -- so you can focus on
defining commands rather than wiring up boilerplate.

The crate ships both a **library** (`esh`) and a reference **binary** (`esh`)
that demonstrates how to assemble a working shell from the library's building
blocks.

### Library

The library is backend-agnostic. It has **no dependency** on any concrete VFS
crate -- it defines a `Vfs` trait that consumers implement.

**Modules:**

- **`shell`** -- The core framework. `ShellConfig` is a builder that registers
  CLI arguments, subcommands, command handlers, and an optional VFS
  lookup. Calling `.build()` produces an `Arc<dyn Shell>` that can be
  `.run_main()`'d from `main()`. Built-in commands: `version` and (when a VFS is configured)
  `pwd`, `ls` and `cat` everywhere, `shell` (or the `-i` / `--interactive` flag) on the command
  line, `exit` (or `quit`), `alias`, `unalias` and (with a VFS) `cd` at the prompt.
- **`vfs`** -- The `Vfs` trait, the `Metadata`, `DirEntry` and `FileKind`
  types it returns, and `resolve()`, which turns a typed path into a full
  VFS path.
- **`parse`** -- The shell parser for lines typed at the prompt, with quoting
  rules like bash/zsh (`Quoting::Posix`) or PowerShell (`Quoting::PowerShell`),
  picked by platform or with `ShellConfig::quoting`. `shell_parse_line()`
  splits a string with the POSIX rules; `shell_parse_arg()` applies C-style
  escapes (`\n`, `\t`, `\xHH`, `\u{H..H}`, `\0ooo`) to a whole string.
  Command-line arguments are used as the calling shell passes them, without
  escape processing.
- **`util`** -- Logging initialization via `tracing` + `tracing-subscriber` with
  `ENV_FILTER` support, the `die!` macro for fatal exits, and `pluralize!` for
  simple English pluralization.

**Key traits:**

- `Shell` -- Run a shell from `env::args()` or a supplied arg iterator.
- `Vfs` -- Backend-agnostic virtual filesystem interface: `metadata`,
  `read_dir`, `open` and `parent`. Implement it for any backend you like
  (see [Plugging in a VFS backend](#plugging-in-a-vfs-backend)). Paths are
  shown in the user's [path style](#path-style).

### Binary

The reference binary demonstrates how to wire up the library:

1. Defines a `-p`/`--path` CLI argument that validates and canonicalizes a directory path.
2. Implements `Vfs` over a host folder with plain `std::fs` (`DirVfs` in `src/dir_vfs.rs`). It only reads; nothing is written into the folder. Paths that lead through a link to a place outside the folder are refused.
3. Registers a VFS lookup function that creates the `DirVfs` from the parsed path.
4. Builds and runs the shell.

## Usage

```bash
# Run a command against a directory
esh -p /some/directory pwd

# List a folder and print a file, inside the VFS
esh -p /some/directory ls
esh -p /some/directory cat sub/notes.txt

# Details (kind, size, last change) and hidden entries; -la combines both
esh -p /some/directory ls -l
esh -p /some/directory ls -a

# The ll and la aliases (ls -l, ls -la) work on the current folder or at the prompt
esh ll

# Print version
esh version

# Interactive mode (or: esh -p /some/directory -i)
esh -p /some/directory shell

# Verbose logging (-v, -vv, -vvv for increasing detail)
esh -v -p . pwd

# Quiet mode (errors only)
esh -q -p . pwd

# Show paths with / or \ between folders (default: \ on Windows, / elsewhere)
esh -p . --path-style windows pwd
ESH_PATH_STYLE=posix esh -p . pwd
```

## Shell Parser

Lines typed at the prompt, and alias bodies, are split into words with the
quoting rules of the shell users most likely know: bash/zsh on Linux and macOS,
PowerShell on Windows. A program can pick the rules itself:

```rust
let cfg = shell_config!().quoting(Quoting::Posix); // or Quoting::PowerShell
```

| Syntax | POSIX (bash, zsh) | PowerShell |
|---|---|---|
| `word` | Plain word, split on whitespace | Same |
| `'...'` | Literal, no escapes | Literal; `''` is one `'` |
| `"..."` | Only `\"` `\\` `\$` `` \` `` are escapes; `"a\tb"` stays `a\tb` | Backtick escapes; `""` is one `"` |
| `$'...'` | C escapes: `\n` `\t` `\xHH` `\u{H..H}` `\0ooo` ... | Not special |
| `\X` unquoted | The character `X`: `\ ` joins words, `C:\Users` is `C:Users` | `\` is ordinary: `C:\Users` stays |
| `` `X `` | Ordinary character | Escape: `` `n `` `` `t `` `` `0 `` `` `u{H..H} `` ...; other `` `X `` is `X` |
| `# comment` | Comment, only at the start of a word | Same |
| Escape + newline | `\` + newline joins lines | `` ` `` + newline joins lines |

With both rules, parts written next to each other form one word: `a"b c"d`
is `ab cd`. (PowerShell itself would split `'a'b` into two words; esh doesn't.)

```rust
use esh::{shell_parse_line, shell_parse_arg, Quoting};

let words = shell_parse_line(r#"echo "hello world" foo\ bar"#)?;
// => ["echo", "hello world", "foo bar"]

let words = Quoting::PowerShell.split(r"cd C:\Users 'it''s'")?;
// => ["cd", "C:\\Users", "it's"]

let arg = shell_parse_arg(r"\x48\x65\x6c\x6c\x6f")?;
// => "Hello"
```

## Extending with Custom Commands

Use the `ShellConfig` builder to register your own arguments, subcommands, and handlers:

```rust
use esh::prelude::*;

fn main() -> ExitCode {
    shell_config!()
        .cli_args(Arc::new(MyArgs::augment_args))
        .shared_cmds(Arc::new(MyCommands::augment_subcommands))
        .shared_handler(Arc::new(my_handler))
        .build()
        .run_main()
}
```

`run_main()` prints an error as one line, `mytool: <message>`, and exits
with 1. Use `run()` instead to handle the `Result` yourself.

`mytool version` and `mytool --version` name the commit the program was built
from, like `cargo --version`: `mytool 1.2.3 (3acc79c0c 2026-11-05)`, with
`-dirty` when tracked files have uncommitted changes. A program installed from
crates.io shows only the hash, and a build outside git shows only `1.2.3`.
This comes from the `git-version` Cargo feature (on by default) and the
[esh-version](https://crates.io/crates/esh-version) crate; turn the feature off for the plain version.

Each builder method comes in three flavours, by where the command is available:

| Methods | Command line (`mytool cmd`) | Prompt (`mytool shell`) |
|---|---|---|
| `shared_args`, `shared_cmds`, `shared_handler` | yes | yes |
| `cli_args`, `cli_cmds`, `cli_handler` | yes | no |
| `shell_args`, `shell_cmds`, `shell_handler` | no | yes |

Most commands belong in `shared_*`. Mode-specific handlers run before shared ones.

Without a command (`mytool` or `mytool -p dir`), esh reports a usage error
(exit code 2). To do something useful instead, register a default handler; it
gets the parsed arguments like any other handler:

```rust
shell_config!()
    .default_handler(Arc::new(|_shell, matches| { /* ... */ HANDLER_SUCCESS }))
```

## Interactive Mode

`mytool shell` starts a prompt that runs your shared and prompt-only commands,
one per line, until `exit` or Ctrl-D. Lines are split with the shell parser
below; an error in one command is reported and the prompt carries on.

`mytool -i` and `mytool --interactive` do the same, and read naturally after
other options (`mytool -p dir -i`); they can't be combined with a command. esh
only adds a name your program doesn't use itself: if your arguments already
define `-i` (say for `--input`), esh adds only `--interactive`, and if both
are taken it adds no flag.

To open the prompt whenever no command is given, register the ready-made
handler: `.default_handler(esh::prompt_handler())`. Then plain `mytool` opens
the prompt too.

Line editing and history come from a line editor, chosen by Cargo feature:

| Feature | Default | Editor |
|---|---|---|
| `rustyline` | on | [rustyline](https://crates.io/crates/rustyline) |
| `reedline` | off | [reedline](https://crates.io/crates/reedline) |

With no editor feature, the prompt reads plain stdin. When more than one input
method is built in, users choose with `mytool shell --line-editor
<stdin|rustyline|reedline>` or the `<NAME>_LINE_EDITOR` environment variable
(e.g. `MYTOOL_LINE_EDITOR`); the flag wins.

When stdin is not a terminal, the prompt always reads plain stdin without
printing a prompt (`--line-editor` and the variable are ignored), so you can run
a file of commands. The exit code is 1 if any line failed:

```bash
mytool shell < commands.txt
```

### Embedding the Prompt

Three `ShellConfig` options adapt the prompt to your program, however it is
opened:

```rust
let shell = shell_config!()
    // Called before every line; the default is "mytool> "
    .prompt_text(Arc::new(move |sh| format!("{} ({})> ", sh.name(), pending())))
    // Called at `exit` and Ctrl-D; here it warns once. Your handlers set
    // `warned` back to false at every change
    .on_prompt_end(Arc::new(move |sh, end| {
        if pending() == 0 || !end.can_continue || warned.swap(true, Ordering::SeqCst) {
            return EndAction::End;
        }
        let _ = sh.write_output(OutputKind::Error, b"not saved; type exit again\n");
        EndAction::Continue
    }))
    // Called for every line that fails, even if no handler saw it. Here your
    // `begin` sets `broken` to false, and your `commit` refuses if it is true
    .on_line_failed(Arc::new(move |_sh, _failed| broken.store(true, Ordering::SeqCst)))
    .build();
```

`end.can_continue` is false for piped input and at the second Ctrl-D in a row;
the prompt then ends whatever the hook returns.

`failed.line` is the line as typed, and `failed.failure` says why it failed: a
line that was rejected or can't be parsed, a broken alias, a usage error, or a
handler that returned an error or a failing exit code. The hook runs after esh
has reported the error, and the prompt goes on as usual. Showing help is not a
failure.

In a handler, `sh.current_line()` returns the prompt line that is running, as
typed, for example to list queued changes the way the user wrote them. It is
`None` for a command given on the command line.

To run the prompt inside a UI of your own, bring the lines and take the output:

```rust
shell.run_prompt_with(&mut my_text_box, true, Some(Arc::new(my_log_pane)))?;
```

- `my_text_box` implements `LineSource`: `read_line(prompt)` returns the next
  line, or `None` at the end of the input.
- `true` means a person is typing. With `false`, the exit code is 1 if any line
  failed.
- `my_log_pane` implements `PromptOutput` and gets everything esh writes, marked
  as normal or error output. With `None`, it goes to stdout and stderr.

Your handlers' own `println!` is not caught. Use `sh.write_output` in them
instead; it writes to the same place, and to stdout or stderr outside an
embedded prompt. Log messages still go to stderr; call `.no_init_tracing()` if
your program does its own logging.

[`examples/embed.rs`](examples/embed.rs) is a complete program:
`cargo run --example embed`.

### Aliases

At the prompt, `alias ll='ls -l'` makes `ll foo` run `ls -l foo`. `alias` lists
all aliases, `alias ll` shows one, and `unalias ll` (or `unalias -a`) removes
them. Only the first word of a line is expanded. An alias may use other aliases
and may reuse the name of the command it wraps (`alias ls='ls -F'`): an alias is
never expanded inside its own expansion, so aliases can't loop.

To run a command an alias has replaced, quote or escape any part of its name:
`'ls'`, `"ls"`, `l's'` or `\ls` (`` `ls `` with PowerShell rules) run `ls` itself,
as in bash and zsh.

Programs can ship aliases of their own:

```rust
let cfg = shell_config!().alias("ll", "ls -l");
```

These are there at the start of every prompt session, and also work on the
command line when they come right after the program name (`mytool ll foo`).
Aliases defined at the prompt last until the prompt ends. A prompt that a command
opens inside another one has aliases of its own.

## Plugging in a VFS Backend

Implement the `Vfs` trait for your storage. Every method has a default, so
implement only what your backend can do; the others return an
`io::ErrorKind::Unsupported` error:

| Method | Used by | Default |
|---|---|---|
| `metadata(path)` | `ls`, `cd` | unsupported |
| `read_dir(path)` | `ls` | unsupported |
| `open(path)` | `cat` | unsupported |
| `parent(path)` | `..` in typed paths | drop the last part; `/` has none |

The shell keeps the current folder and turns what users type into full
paths, so every path your VFS gets starts with `/` and has no `.` or `..`.
Override `parent` when going up means something else in your backend. If
your backend sits on real storage, refuse paths that lead through a link
to a place outside its root.

```rust
use std::io::Read;
use std::path::Path;
use esh::prelude::*;
use esh::vfs::{FileKind, Metadata};

struct MyVfs { /* ... */ }

impl Vfs for MyVfs {
    fn metadata(&self, path: &Path) -> Result<Metadata, ShellError> {
        // look up path in your storage
        Ok(Metadata::new(FileKind::File).with_len(42))
    }

    fn open(&self, path: &Path) -> Result<Box<dyn Read + '_>, ShellError> {
        Ok(Box::new(&b"contents"[..]))
    }
}
```

Register it via `.vfs_lookup()` on `ShellConfig`:

```rust
fn create_my_vfs(matches: &ArgMatches) -> Result<Box<dyn Vfs>, ShellError> {
    let path = matches
        .get_one::<PathBuf>("my_path")
        .ok_or_else(|| ShellError::Internal("missing my_path".into()))?;
    Ok(Box::new(MyVfs::new(path)))
}

let cfg = shell_config!()
    .vfs_lookup(Arc::new(create_my_vfs));
```

When a VFS is configured, the shell adds `pwd`, `ls` and `cat`, and `cd` at
the prompt. The current folder starts at `/` each time the shell runs.

`ls -a` also lists names that start with `.`. `ls -l` shows one line per
entry: its kind (`d` folder, `-` file, `l` link, `?` other), its size and when
it last changed, from `Vfs::metadata`; a `-` stands in for what your VFS
doesn't report. Times are `YYYY-MM-DD HH:MM` in local time with the
`local-time` Cargo feature (on by default, using
[jiff](https://crates.io/crates/jiff)), and in UTC without it.

Your own commands use the VFS the same way the built-ins do, through
`Shell`:

```rust
let handler: Handler = Arc::new(|sh: &dyn Shell, _: &ArgMatches| {
    let path = sh.resolve_path("notes.txt")?; // relative to the current folder
    sh.with_vfs(&mut |fs| {
        let mut text = String::new();
        fs.open(&path)?.read_to_string(&mut text)?;
        println!("{}", text.len());
        Ok(())
    })?;
    HANDLER_SUCCESS
});
```

`with_vfs` locks the VFS while your closure runs; call `resolve_path` before
it, or `esh::vfs::resolve` inside it. `cwd()` and `set_cwd()` read and change
the current folder. The design is recorded in
[ADR-001](docs/ADR-001-vfs-interface.md).

## Platforms

esh is tested on Linux, macOS and Windows in CI. On Windows:

- Command-line arguments and words parsed at the prompt must be valid
  Unicode. Escapes that produce other bytes, such as `$'\xFF'`, are an
  `InvalidUtf8` error there; on Unix they pass through as raw bytes.
- VFS paths are shown with `\` as the separator by default (see
  [Path style](#path-style)).
- The prompt follows PowerShell's quoting rules (see
  [Shell Parser](#shell-parser)): `\` is an ordinary character, so
  Windows paths like `C:\Users\me` can be typed as they are, and the
  escape character is the backtick.

### Path style

A shell with a VFS shows its paths in one of two styles:

| Style | Separator | Example | Default on |
|---|---|---|---|
| `posix` | `/` | `/a/b` | Linux, macOS and other Unix-like systems |
| `windows` | `\` | `\a\b` | Windows |

Users pick the style with `--path-style posix|windows` or the
`<NAME>_PATH_STYLE` environment variable (`ESH_PATH_STYLE` for the
reference binary); the flag wins over the variable. The prompt keeps the
style it was started with.

The style only changes what users see and type. Inside, a VFS keeps its
paths with `/`. Commands that print or take VFS paths should go through
`Shell::path_style()`: `PathStyle::display` shows a path in the chosen
style, and `PathStyle::parse` reads one, accepting both `\` and `/` in the
Windows style.

## Building

```bash
cargo build
cargo test
cargo run -- -p . version
```

## Authors

This library is written by [Michael Wildpaner](https://github.com/lambdanature).

## Acknowledgments

This project is made possible thanks to the incredible work of the Rust
community and the maintainers of the following crates:

* **[clap](https://github.com/clap-rs/clap)** – For providing the gold standard
  in command-line argument parsing.
* **[tracing](https://github.com/tokio-rs/tracing)** – For structured, scoped,
  and async-aware diagnostics.
* **[rustyline](https://github.com/kkawakam/rustyline)** – For readline-style
  line editing and history at the interactive prompt.
* **[reedline](https://github.com/nushell/reedline)** – For the modern line
  editor from the nushell project, as an alternative prompt.

I'm grateful to the authors and contributors of these libraries for their
dedication to the Rust ecosystem.

## License

Licensed under either of

 * Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
 * MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.

### Contribution

Unless you explicitly state otherwise, any contribution intentionally submitted
for inclusion in the work by you, as defined in the Apache-2.0 license, shall be
dual licensed as above, without any additional terms or conditions.
