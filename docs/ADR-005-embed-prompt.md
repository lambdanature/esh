# ADR-005: Let a program embed the prompt

**Status:** Accepted
**Date:** 2026-12-20
**Issue:** [#89](https://github.com/lambdanature/esh/issues/89)

## Context

A program can start esh's prompt only on stdin, rustyline or reedline. esh
prints straight to stdout and stderr, the prompt text is always `{name}> `,
and the program isn't told when the prompt ends.

irsync needs more for its admin shell
([irsync-dev/irsync#300](https://github.com/irsync-dev/irsync/issues/300)):
a prompt that shows the server and any open group of changes, and a warning
before `exit` drops them. The same shell will later be a console inside a
full-screen UI
([irsync-dev/irsync#365](https://github.com/irsync-dev/irsync/issues/365)),
where lines come from a text box and anything printed to the terminal
garbles the screen.

Not goals: async handlers, changes to how `shell` and `-i` pick an input
method, and capturing what handlers print by themselves.

## Decision

### Set once, on `ShellConfig`

These apply however the prompt is opened, including `mytool shell` and `-i`.

- `prompt_text(f)`: `f` gets the shell and returns the prompt. It is called
  before every line. Without it the prompt stays `{name}> `.
- `on_prompt_end(f)`: `f` gets the shell and a `PromptEnd`, which holds the
  reason (`exit` or end of input) and whether the prompt can go on. It
  answers "end" or "continue".

### Given per run

`Shell::run_prompt_with(source, interactive, output)` runs the prompt on the
program's own `LineSource`, now a public trait. Otherwise it works like
`run_prompt`. With `interactive` false, a failed line makes the exit code 1.

`output` is optional. It is an object implementing `PromptOutput`, which
receives bytes marked as normal or error output. Without it, esh writes to
stdout and stderr as before.

### What goes to the output

- Everything esh writes while the prompt runs: help, version, parse errors,
  `alias` and `unalias` output, error lines, and `pwd`, `ls` and `cat`.
- Handlers can write there too, through a new public `Shell` method. This is
  optional. The built-in VFS commands use only public `Shell` methods, and
  this keeps that true.
- A line source prints its own prompt, so that is not esh's output.

### When the end can be refused

| Cause | Interactive | Not interactive |
|---|---|---|
| `exit` | can continue | told only |
| End of input | can continue, but not twice in a row | told only |

The "twice in a row" rule keeps a closed terminal, which reports end of input
forever, from looping. Reading any line in between resets it.

The hook is not called when the prompt stops with an error: `die!` in a
handler, or a source that can no longer read.

## Approaches considered

- **Prompt text and end hook on `ShellConfig`, source and output per run
  (chosen).** The first two describe the program, the other two the place the
  prompt runs in.
- **Everything in the per-run call.** The hooks could borrow local state, but
  `mytool shell` would ignore the prompt text and the warning.
- **Everything on `ShellConfig`.** A line source is used by one run and needs
  `&mut`, so it would have to be locked and shared for no gain.

## Consequences

- irsync's command line can use `run_prompt()` and its console
  `run_prompt_with()`, with the same shell.
- `LineSource` and `PromptOutput` are public, so changing them later can
  break programs.
- esh must not hold its own locks while it calls the program's functions,
  since those may call back into the shell. One exception: `cat` passes a file
  on while it uses the VFS, so the program's output must not use the VFS.
- The VFS is opened by `run` and `run_args`. A program that calls
  `run_prompt_with` without them gets an error from the VFS commands.
- No new dependencies.
