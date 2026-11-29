# Interactive REPL mode (#2) — design

Short design. Issue: https://github.com/lambdanature/esh/issues/2. Vision: #1.

## Intent

esh's reason to exist (#1): turn a tool's existing clap subcommands into an
interactive prompt with a few lines of change. Today esh only runs one
command from argv. This adds the prompt.

## Decisions (maintainer)

- **Three command lists.** `ShellConfig` gets `shared_args`, `shared_cmds`,
  `shared_handler` next to the existing `cli_*` and `shell_*`.
  - Command line = shared + cli. Prompt = shared + shell.
  - Built-ins: `version`, `pwd` → shared; `shell`, `-q`/`-v` → cli;
    `exit` → shell.
  - README and `examples/greet.rs` tell users to register their commands
    with `shared_cmds`.
- **Line editing from existing libraries, both supported,** each behind a
  Cargo feature: `rustyline` (on by default) and `reedline` (off).
  Plain stdin is always available.
- **When more than one input method is compiled in**, the user picks with a
  command-line flag and a matching environment variable.
- **MSRV goes to 1.95.0**, since reedline 0.53 needs it.

## Calls I made (correct me)

- **Entering the prompt:** `mytool shell`. "No subcommand starts the
  prompt" is #24, not this issue.
- **The flag** is `--line-editor <stdin|rustyline|reedline>` on the `shell`
  subcommand, not a global flag, so it can't clash with a tool's own
  top-level flags. Only the compiled-in methods are accepted. The env var is
  `<NAME>_LINE_EDITOR`, `<NAME>` from `make_env_ident(shell name)`. The flag
  wins over the env var. The flag only exists when an editor feature is on.
- **Default choice:** stdin when stdin is not a terminal (pipe, file),
  always, even if the flag or env var names an editor (only the stdin
  reader bounds line length and rejects bad UTF-8 per line; changed after
  review). On a terminal the flag or env var wins, else rustyline, then
  reedline, then stdin, whichever is compiled in.
- **Non-terminal input** has no prompt and no editor, so
  `mytool shell < commands.txt` runs a file of commands. That is also how
  the tests drive the loop.
- **`die!`** in a handler ends the prompt with that error, as on the command
  line (changed after review).
- **Errors:** a failing command prints `<name>: <error>` to stderr and the
  loop goes on. clap usage errors and `help` print clap's text and go on.
  The prompt's exit code is success, except with non-terminal input, where
  it is 1 if any command failed (so scripts notice).
- **Ctrl-C** at the prompt drops the current line; Ctrl-D (EOF) and `exit`
  end the loop.
- **History** is in memory only. Saving it to a file is a follow-up issue.
- **Line limit:** 64 KiB. Over-long lines are rejected with an error; the
  stdin reader never buffers more than the limit + 1 byte per line.
- **Prompt text:** `<name>> `.

## Approaches considered

- Prompt runs the CLI list plus prompt-only commands — rejected by the
  maintainer in favour of an explicit shared list.
- Users register commands twice — duplicate work, against #1.
- Per-command "where allowed" flags — new API, more design, no need yet.
- One line editor only — maintainer wants both, chosen by feature.

## Risks

- `multiple_crate_versions` is denied. rustyline and reedline may pull in
  duplicate versions of shared crates. If so, list them in
  `allowed-duplicate-crates` in `clippy.toml` with a comment, and mention
  it in the PR.
- The rustyline/reedline adapters need a real terminal, so they are thin and
  mostly untested; coverage must stay ≥ 80%.

## Out of scope

Aliases (#3), `$VAR`, `;`, saved history, tab completion, #24.
