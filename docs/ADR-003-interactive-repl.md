# ADR-003: An interactive prompt built from the program's own commands

**Status:** Accepted (written after the fact)
**Date:** 2026-11-29
**Issue:** [#2](https://github.com/lambdanature/esh/issues/2)
**Pull request:** [#25](https://github.com/lambdanature/esh/pull/25)

## Context

esh's reason to exist ([#1](https://github.com/lambdanature/esh/issues/1))
is to turn a tool's existing clap subcommands into an interactive prompt
with a few lines of change. Before #2, esh only ran one command from the
command line (argv). This adds the prompt.

Open questions were:

- Which commands belong on the command line, which at the prompt, and
  which in both, without making users register a command twice.
- Which line-editing library to use, and how users pick one.
- How the prompt behaves with piped input, errors, Ctrl-C and long lines.

## Decision

### Three command lists

`ShellConfig` has `shared_args`, `shared_cmds` and `shared_handler` next to
the existing `cli_*` and `shell_*` lists.

- Command line = shared + cli. Prompt = shared + shell.
- Built-ins: `version` and `pwd` are shared; `shell` and `-q`/`-v` are
  cli only; `exit` is prompt only.
- README and `examples/greet.rs` tell users to register their commands
  with `shared_cmds`.

### Entering the prompt

`mytool shell` starts the prompt. Starting it when no subcommand is given
is a separate issue
([#24](https://github.com/lambdanature/esh/issues/24)).

### Input methods

- Line editing comes from existing libraries, each behind a Cargo feature:
  `rustyline` (on by default) and `reedline` (off). Reading plain stdin
  is always available.
- When more than one method is compiled in, the user picks with
  `--line-editor <stdin|rustyline|reedline>` on the `shell` subcommand, or
  the environment variable `<NAME>_LINE_EDITOR` (`<NAME>` from
  `make_env_ident(shell name)`). The flag wins over the variable. Only
  compiled-in methods are accepted.
- The flag sits on `shell`, not at the top level, so it can't clash with
  a tool's own top-level flags.
- When stdin is not a terminal (a pipe or a file), esh always reads plain
  stdin, even if the flag or variable names an editor: only the stdin
  reader limits line length while reading and rejects bad UTF-8 line by
  line. On a terminal the flag or variable wins, else rustyline, then
  reedline, then stdin, whichever is compiled in.
- The minimum Rust version goes to 1.95.0, because reedline 0.53 needs it.

### Behaviour of the loop

- **Non-terminal input** has no prompt and no editor, so
  `mytool shell < commands.txt` runs a file of commands. The tests drive
  the loop this way.
- **Errors:** a failing command prints `<name>: <error>` to stderr and the
  loop goes on. clap usage errors and `help` print clap's text and go on.
- **`die!`** in a handler ends the prompt with that error, as it does on
  the command line.
- **Exit code:** success, except with non-terminal input, where it is 1 if
  any command failed, so scripts notice.
- **Ctrl-C** drops the current line. **Ctrl-D** (end of input) and `exit`
  end the loop.
- **History** is kept in memory only.
- **Line limit:** 64 KiB (`MAX_LINE_LEN` in `src/repl.rs`). Longer lines
  are rejected with an error; the stdin reader never buffers more than the
  limit plus one byte per line.
- **Prompt text:** `<name>> `.

## Approaches considered

- **An explicit shared list (chosen):** each command is registered once,
  and where it is available is clear.
- **The prompt runs the CLI list plus prompt-only commands:** rejected by
  the maintainer in favour of an explicit shared list.
- **Users register commands twice:** duplicate work, against #1.
- **A per-command "where allowed" flag:** new API and more design, with no
  need for it yet.
- **One line editor only:** the maintainer wanted both, chosen by feature.
- **A global `--line-editor` flag:** could clash with a tool's own
  top-level flags.

## Consequences

- Programs get a prompt by moving their commands to `shared_cmds` and
  running `mytool shell`.
- Command files can be run with `mytool shell < file`, and their failures
  show in the exit code.
- The rustyline and reedline adapters need a real terminal, so they are
  kept thin and are mostly untested; line coverage must still stay at or
  above 80%.
- The editor crates could pull in duplicate versions of shared crates,
  which `multiple_crate_versions` denies; any such duplicate has to be
  allowed explicitly, with a comment.
- MSRV 1.95.0 applies to everyone, not only reedline users.
- Left for later: aliases ([#3](https://github.com/lambdanature/esh/issues/3)),
  `$VAR`, `;`, saved history, tab completion and #24.
