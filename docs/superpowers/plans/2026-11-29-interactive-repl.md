# Interactive REPL mode Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** `mytool shell` opens a prompt that runs the tool's shared and prompt-only commands line by line.

**Architecture:** A third command list (`shared_*`) is merged into both the CLI and the prompt `Command`. A new private module `src/repl.rs` holds a `LineSource` trait (stdin, rustyline, reedline), the input-method choice and the read–parse–dispatch loop, which `BasicShell` drives.

**Tech Stack:** Rust, clap 4, rustyline 19 (feature, default), reedline 0.53 (feature), cargo-nextest, assert_cmd.

**Spec:** `docs/superpowers/specs/2026-11-29-interactive-repl-design.md` (issue #2, vision #1)

## Global Constraints

- MSRV `rust-version = "1.95.0"` (Task 1 sets it); nothing newer.
- Library code never panics or exits the process: no `unwrap`/`expect`/`panic!`/`process::exit`/`slice[i]`. Return `ShellError`.
- Clippy `all`, `pedantic`, `nursery`, `multiple_crate_versions` denied; `#[allow]` only with a comment saying why.
- Every public item has a doc comment. `cargo fmt` (100 columns).
- Run tests with `make test` (nextest, `--all-features`), never `cargo test`.
- Every commit goes through the pre-commit hook (`make precommit`). Don't use `--no-verify`.
- Commit messages: summary line, blank line, why. No attribution trailers.

## Review Focus

1. A line longer than 64 KiB on piped stdin, including one with no newline at all: rejected with an error, memory stays bounded, the next line still runs.
2. A handler that returns an error, or a clap usage error, mid-script: reported, loop continues, piped exit code is 1.
3. `exit` inside a script followed by more lines: nothing after `exit` runs.
4. `--line-editor` / env var naming a method not compiled in, or garbage: clear error, exit code 2, no prompt.
5. Invalid UTF-8 on piped stdin: that line is rejected with an error, the loop goes on.

---

### Task 1: Raise the MSRV to 1.95.0

**Files:** Modify `Cargo.toml:5`, `AGENTS.md:27`, `CHANGELOG.md` (the `0.1.2 - unreleased` section).

- [ ] Install the toolchain: `rustup toolchain install 1.95.0 --profile minimal`.
- [ ] Set `rust-version = "1.95.0"`; change AGENTS.md's `(1.85.1)` to `(1.95.0)`; add under a `### Changes` heading in `0.1.2 - unreleased`: "**Minimum supported Rust version is now 1.95.0** (needed by the optional `reedline` line editor)."
- [ ] Run: `make check`. Expected: passes. Clippy may raise new lints because it now knows a newer MSRV; fix them.
- [ ] Commit: "Raise the minimum Rust version to 1.95.0" (why: reedline 0.53 needs it).

### Task 2: Shared command list

**Files:** Modify `src/shell.rs` (`CommandGroup` users, `BasicShell`, `add_sh!` call sites, `build_cmd`, `ShellConfig`), tests in `src/shell.rs` `mod tests`.

**Interfaces:**
- Produces: `ShellConfig::shared_args(Augmentor)`, `shared_cmds(Augmentor)`, `shared_handler(Handler)`, each `-> Self`. `BasicShell` field `shared_group: CommandGroup`. `BasicShell::build_cmd()` applies shared then cli args/cmds. Private `BasicShell::build_shell_cmd(&self) -> Command` applies shared then shell args/cmds, with `.no_binary_name(true)`, `.subcommand_required(true)`, `.disable_version_flag(true)`. Handler dispatch on the CLI tries shared then cli handlers; on the prompt shared then shell handlers.
- `version` and `pwd` register in `[shared_group]` only; `shell`, `BasicCliArgs` in `cli_group`; `exit` in `shell_group`. Drop the `#[allow(dead_code)]` on `shell_group` once Task 4 uses it (keep it until then).

- [ ] Write failing tests:
  - `shared_cmds_run_from_cli`: a `shared_cmds`/`shared_handler` pair whose handler bumps an `AtomicUsize`; `run_args([name, "greet"])` → `Ok`, counter 1.
  - `shared_args_apply_to_cli`: `shared_args` adds `--flag`; `run_args([name, "--flag", "version"])` → `Ok`.
  - `shell_cmds_not_on_cli`: a command registered only with `shell_cmds` → `run_args` returns `Ok(ExitCode::from(2))` (usage error).
  - `build_shell_cmd_has_shared_and_shell_not_cli`: on a `BasicShell` (use `build_basic_shell`), `build_shell_cmd()` has subcommands `version`, `exit`, the shared test command, and not `shell` or a `cli_cmds`-only command (check with `get_subcommands()` names).
- [ ] Run `make test`. Expected: the four fail to compile (no `shared_*`).
- [ ] Implement as in Interfaces.
- [ ] Run `make test`. Expected: all pass, including the existing ones.
- [ ] Commit: "Add a shared command list used by both the CLI and the prompt".

### Task 3: Preallocate parser output

**Files:** Modify `src/parse.rs:95` and `:197-198`.

- [ ] In `shell_parse_arg_bytes`, `Vec::with_capacity(input.len())`. In `shell_parse_line_bytes`, give `current` `Vec::with_capacity(input.len())` and when a word ends, move it out with `std::mem::replace(&mut current, Vec::with_capacity(<bytes left>))` (or `take` + reserve) instead of cloning. No behaviour change.
- [ ] Run `make test`. Expected: all parse tests pass unchanged.
- [ ] Commit: "Preallocate parser buffers" (why: avoid growing byte by byte on long REPL lines; #2).

### Task 4: REPL loop with stdin input, entered by `shell`

**Files:** Create `src/repl.rs`; modify `src/lib.rs` (`mod repl;`), `src/shell.rs` (`shell` and `exit` handlers, loop driver), `tests/cli.rs` (replace `shell_subcommand_exits_with_error`), `src/shell.rs` tests (replace `builtin_shell_returns_not_implemented`).

**Interfaces (all `pub(crate)`):**
- `const MAX_LINE_LEN: usize = 64 * 1024;`
- `trait LineSource { fn read_line(&mut self, prompt: &str) -> Result<Option<String>, ShellError>; fn add_history(&mut self, _line: &str) {} }` — `Ok(None)` = EOF; `Err` = this line is bad (too long, invalid UTF-8), the loop reports it and reads on; an I/O error from the reader ends the loop with `Err(ShellError::Io)`. Ctrl-C in editors returns `Ok(Some(String::new()))`.
- To tell "bad line" from "reader broken", add `ShellError::InvalidInput(String)` (public, documented): bad lines use it, the loop continues on it and stops on any other error.
- `struct StdinSource<R: BufRead> { reader: R, prompt: bool }` with `new(reader, prompt)`; reads with `read_until(b'\n')` on `reader.by_ref().take(MAX_LINE_LEN as u64 + 1)`. Over the limit: discard the rest of the line (keep reading in bounded chunks until `\n` or EOF) and return `InvalidInput("line too long ...")`. Strip `\n`/`\r\n`. When `prompt` is true, print the prompt to stdout and flush.
- `fn run_loop(src: &mut dyn LineSource, prompt: &str, mut dispatch: impl FnMut(&[OsString]) -> Result<LoopStep, ShellError>) -> Result<bool, ShellError>` where `enum LoopStep { Continue, Exit }`; returns `Ok(true)` if every line succeeded. Empty / comment-only lines (parse to zero words) are skipped. Parse errors and dispatch errors print `<prompt name>: <error>` to stderr and mark failure. Lines go to `add_history` when non-empty.
- In `shell.rs`: `BasicShell` gets `exit_requested: AtomicBool`; the `exit` handler sets it. `BasicShell::run_repl(&self, src: &mut dyn LineSource, interactive: bool) -> HandlerResult` builds `build_shell_cmd()` once, and per line: `try_get_matches_from_mut`; `DisplayHelp`/`DisplayVersion` → print, `Continue`; other clap error → print `e.render()` to stderr, count as failure; else shared then shell handlers (same fall-through rules as the CLI); after dispatch, `Exit` if `exit_requested` (reset it on entry). Exit code: `SUCCESS`, or `1` when `!interactive` and a line failed.
- The `shell` handler: `interactive = std::io::stdin().is_terminal()`; for now always `StdinSource::new(stdin().lock(), interactive)` (Task 5 adds the choice). Prompt `format!("{}> ", sh.name)`.

- [ ] Write failing tests:
  - `src/repl.rs`: a `VecSource(VecDeque<Result<Option<String>, ShellError>>)` test double. `run_loop` tests: `loop_dispatches_each_line` (2 lines → dispatch called twice with parsed words), `loop_skips_blank_and_comment_lines`, `loop_stops_on_exit` (lines `a`, `exit`, `b` with dispatch returning `Exit` on `exit` → `b` never dispatched), `loop_continues_after_error` (dispatch `Err` on line 1 → line 2 still runs, result `Ok(false)`), `loop_continues_after_invalid_input`, `loop_stops_on_io_error`, `loop_reports_parse_error` (`"unterminated '` → `Ok(false)`, next line runs).
  - `StdinSource` tests over `Cursor`: `stdin_reads_lines_and_strips_newlines` (`"a\nb\r\nc"` → `a`, `b`, `c`, then `None`); `stdin_rejects_long_line_then_continues` (`"x".repeat(MAX_LINE_LEN + 10) + "\nok\n"` → `Err(InvalidInput)`, then `Some("ok")`); `stdin_long_line_without_newline` (`"x".repeat(MAX_LINE_LEN * 3)` → `Err(InvalidInput)` then `None`); `stdin_line_at_limit_is_accepted` (exactly `MAX_LINE_LEN` bytes + `\n`); `stdin_invalid_utf8_is_invalid_input` (`b"\xff\nok\n"` → `Err(InvalidInput)`, then `Some("ok")`).
  - `src/shell.rs`: `repl_runs_shared_and_shell_commands` (counter handler via `shared_handler` and one via `shell_handler`, script `"greet\nping\n"` through `run_repl(&mut StdinSource::new(Cursor::new(..), false), false)` → `Ok(SUCCESS)`, both counters 1); `repl_rejects_cli_only_commands` (`"shell\n"` → `Ok(ExitCode::from(1))`); `repl_exit_stops_reading` (`"exit\ngreet\n"` → counter 0); `repl_failure_sets_exit_code_when_not_interactive` and the same script with `interactive = true` → `SUCCESS`; `repl_help_continues` (`"help\ngreet\n"` → counter 1).
  - `tests/cli.rs`: replace `shell_subcommand_exits_with_error` with `shell_runs_piped_commands` (`esh -p <tmp> shell` with stdin `"version\npwd\nexit\n"` → success, stdout contains the package name and the tmp path), `shell_eof_exits_cleanly` (empty stdin → success), `shell_bad_command_fails_script` (stdin `"nope\nversion\n"` → exit code 1, stdout still has the version).
- [ ] Run `make test`. Expected: the new tests fail (no `repl` module / `shell` still dies).
- [ ] Implement as in Interfaces; remove the `die!` stub and the `#[allow(dead_code)]` on `shell_group`.
- [ ] Run `make test`. Expected: all pass.
- [ ] Commit: "Add the interactive prompt, entered with the shell command".

### Task 5: rustyline and reedline, chosen by flag or env var

**Files:** Modify `Cargo.toml` (`[features]`, `[dependencies]`), `src/repl.rs`, `src/shell.rs` (`shell` subcommand args and handler), possibly create `clippy.toml`.

**Interfaces:**
- Features: `default = ["rustyline"]`, `rustyline = ["dep:rustyline"]`, `reedline = ["dep:reedline"]`; deps `rustyline = { version = "19", optional = true }`, `reedline = { version = "0.53", optional = true }` (trim default features if that avoids duplicates).
- `pub(crate) enum InputMethod { Stdin, #[cfg(feature = "rustyline")] Rustyline, #[cfg(feature = "reedline")] Reedline }` with `fn name(self) -> &'static str` (`"stdin"`, `"rustyline"`, `"reedline"`), `fn available() -> Vec<Self>` (in that order), `fn parse(s: &str) -> Result<Self, String>` (error lists the available names).
- `pub(crate) fn choose_input(explicit: Option<InputMethod>, stdin_is_terminal: bool) -> InputMethod`: explicit wins; else non-terminal → `Stdin`; else first of rustyline, reedline, stdin that is compiled in.
- `pub(crate) fn open_source(m: InputMethod, interactive: bool) -> Result<Box<dyn LineSource>, ShellError>`: `Stdin` → `StdinSource` over locked stdin; rustyline → `DefaultEditor::new()`, `readline` mapping `Interrupted` → `Ok(Some(""))`, `Eof` → `Ok(None)`, other → `ShellError::Io`/`Internal`, `add_history_entry`; reedline → `Reedline::create()` with a prompt whose left text is the given prompt (implement `reedline::Prompt` for a small struct; no right prompt, no indicator), `Signal::Success` → `Some`, `CtrlC` → `Some("")`, `CtrlD` → `None`. Editor lines longer than `MAX_LINE_LEN` → `InvalidInput`. reedline keeps its own history.
- The `shell` subcommand gains, only when `InputMethod::available().len() > 1`, an `--line-editor <METHOD>` arg whose env var is `format!("{}_LINE_EDITOR", make_env_ident(&name))` (enable clap's `env` feature) and whose `value_parser` accepts only available names. Build this arg by hand in an augmentor (the env name is dynamic), so `BasicCliCommands::Shell` gets its args from that augmentor, or give `shell` a hand-built `Command` and match it by name — pick whichever keeps `from_arg_matches` simple, and ledger the choice. Flag beats env var (clap does this).
- An invalid value → clap usage error → exit code 2 (existing CLI path).

- [ ] Write failing tests (`src/repl.rs`): `choose_explicit_wins`, `choose_non_terminal_is_stdin`, `choose_terminal_prefers_rustyline` (`#[cfg(feature = "rustyline")]`), `choose_terminal_reedline_when_only_editor` (`#[cfg(all(feature = "reedline", not(feature = "rustyline")))]`), `parse_known_and_unknown_names` (unknown → error text lists every name in `available()`). `tests/cli.rs`: `shell_line_editor_stdin_flag` (`shell --line-editor stdin` with piped `"version\n"` → success), `shell_line_editor_env_var` (env `ESH_LINE_EDITOR=stdin` → success), `shell_line_editor_unknown_fails` (`--line-editor nope` → exit 2, stderr names the valid values). The cli tests need the default feature (rustyline) on, which nextest `--all-features` gives.
- [ ] Run `make test`. Expected: they fail.
- [ ] Implement as in Interfaces.
- [ ] Run `make check` and `make test`. Expected: pass. If `multiple_crate_versions` fires, add `clippy.toml` with `allowed-duplicate-crates = [...]` listing exactly the crates it names, each with a comment of which dependency pulls which version. Ledger it.
- [ ] Also run `cargo clippy --all-targets --no-default-features` and `cargo clippy --all-targets --no-default-features --features reedline`. Expected: clean (no unused-code warnings in the other configurations).
- [ ] By hand in a terminal (`cargo run -- shell`, then `cargo run --features reedline -- shell --line-editor reedline`): type `version`, an arrow-up, Ctrl-C, `exit`; record what happened in the ledger.
- [ ] Run `make coverage`. Expected: ≥ 80%.
- [ ] Commit: "Add rustyline and reedline line editors, chosen by flag or env var".

### Task 6: Docs

**Files:** `README.md`, `src/lib.rs` (feature table and crate doc), `examples/greet.rs`, `CHANGELOG.md`, `AGENTS.md` (`src/repl.rs` row in "Where things are").

- [ ] `examples/greet.rs`: `shared_cmds`/`shared_handler` instead of `cli_*`. Check: `printf 'hello you\nexit\n' | cargo run --example greet -- shell` prints `Hello, you!`.
- [ ] README: alpha note no longer says the REPL is missing; "Extending" uses `shared_cmds` and explains the three lists in a short table; a "Interactive mode" section with `mytool shell`, `--line-editor`, `<NAME>_LINE_EDITOR`, piping a file of commands; built-in commands list updated (`exit`, `shell`).
- [ ] `src/lib.rs` feature table: `rustyline` (default on), `reedline` (off).
- [ ] CHANGELOG `0.1.2 - unreleased`: the prompt, `shared_*`, the features and the flag, `ShellError::InvalidInput`.
- [ ] Run `make precommit`. Expected: passes. Run `cargo doc --no-deps --all-features`. Expected: no warnings.
- [ ] Commit: "Document the interactive prompt and the shared command list".
