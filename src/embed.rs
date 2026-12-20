//! What a program implements or sets to run the prompt on its own terms.
//! See `docs/ADR-005-embed-prompt.md`.

use std::io::{self, Write};
use std::sync::Arc;

use crate::shell::{Shell, ShellError};

/// Where the prompt's lines come from: plain stdin, a line editor, or a
/// source of the program's own, such as a text box in a full-screen UI.
pub trait LineSource {
    /// Show `prompt` and read one line, without its line ending.
    ///
    /// # Errors
    ///
    /// `Ok(None)` means end of input. [`ShellError::InvalidInput`] rejects
    /// just this line; any other error means the source is broken and ends
    /// the prompt.
    fn read_line(&mut self, prompt: &str) -> Result<Option<String>, ShellError>;

    /// Remember a line the user entered, for sources that keep history.
    /// Called for every line that isn't blank. The default does nothing.
    fn add_history(&mut self, _line: &str) {}
}

/// Returns the prompt text, such as `myserver> `. Set it with
/// [`ShellConfig::prompt_text`](crate::ShellConfig::prompt_text).
pub type PromptText = Arc<dyn Fn(&dyn Shell) -> String + Send + Sync>;

/// What kind of text the shell writes to a [`PromptOutput`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputKind {
    /// What a command prints, such as help or a listing. Goes to stdout by
    /// default.
    Normal,
    /// Error messages. Go to stderr by default.
    Error,
}

/// Receives what esh itself writes while the prompt runs: help, the
/// version, error messages and the output of built-in commands. Pass one to
/// [`Shell::run_prompt_with`].
///
/// What a program's own handlers print with `println!` does not come here,
/// unless they use [`Shell::write_output`]. Neither do log messages; see
/// [`ShellConfig::no_init_tracing`](crate::ShellConfig::no_init_tracing).
pub trait PromptOutput: Send + Sync {
    /// Take `bytes`, which are plain text without color codes, except from
    /// `cat`, which passes a file on as it is.
    ///
    /// A call may hold part of a line, or part of a character. `cat` calls
    /// this while it uses the shell's VFS, so don't use the VFS from here.
    ///
    /// # Errors
    ///
    /// An error fails the command that was writing. The prompt goes on.
    fn write(&self, kind: OutputKind, bytes: &[u8]) -> io::Result<()>;
}

/// Write to stdout or stderr, where the shell's output goes by default.
pub fn write_to_terminal(kind: OutputKind, bytes: &[u8]) -> io::Result<()> {
    fn all(mut out: impl Write, bytes: &[u8]) -> io::Result<()> {
        out.write_all(bytes)?;
        out.flush()
    }
    match kind {
        OutputKind::Normal => all(io::stdout().lock(), bytes),
        OutputKind::Error => all(io::stderr().lock(), bytes),
    }
}

/// The shell's normal output as an [`io::Write`].
pub struct NormalOutput<'a>(pub &'a dyn Shell);

impl Write for NormalOutput<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.0.write_output(OutputKind::Normal, buf) {
            Ok(()) => Ok(buf.len()),
            // `io::copy` would retry "interrupted" forever, but any error
            // from the output has to end the command.
            Err(ShellError::Io(e)) if e.kind() != io::ErrorKind::Interrupted => Err(e),
            Err(e) => Err(io::Error::other(e)),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Why the prompt is about to end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndReason {
    /// The user typed `exit` or `quit`.
    Exit,
    /// There are no more lines: Ctrl-D, or the end of piped input.
    EndOfInput,
}

/// What a [`PromptEndHook`] learns about the end of the prompt.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromptEnd {
    /// Why the prompt is about to end.
    pub reason: EndReason,
    /// Whether [`EndAction::Continue`] has an effect. False when the input
    /// isn't interactive, and at the second end of input in a row, so a
    /// closed terminal can't keep the prompt running forever.
    pub can_continue: bool,
}

/// What a [`PromptEndHook`] decides.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EndAction {
    /// End the prompt.
    End,
    /// Read the next line instead, if [`PromptEnd::can_continue`] is true.
    Continue,
}

/// Called when the prompt is about to end. Set it with
/// [`ShellConfig::on_prompt_end`](crate::ShellConfig::on_prompt_end).
pub type PromptEndHook = Arc<dyn Fn(&dyn Shell, PromptEnd) -> EndAction + Send + Sync>;

/// Why a line at the prompt failed.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LineFailure {
    /// The [`LineSource`] rejected the line with
    /// [`ShellError::InvalidInput`], such as one that is too long.
    Read,
    /// The line can't be split into words, such as one with an open quote.
    Parse,
    /// An alias could not be expanded.
    Alias,
    /// The line doesn't fit the program's commands: an unknown command, or a
    /// bad or missing argument. No handler ran.
    Usage,
    /// The command ended with an error. Usually its handler returned it, but
    /// it can also be esh's own, such as help that can't be written.
    HandlerError,
    /// The handler returned an exit code other than success.
    HandlerExitCode,
}

/// What a [`LineFailedHook`] learns about a failed line.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FailedLine<'a> {
    /// The line as typed, before aliases are expanded. `None` if the source
    /// rejected it ([`LineFailure::Read`]).
    pub line: Option<&'a str>,
    /// Why it failed.
    pub failure: LineFailure,
}

/// Called after a line at the prompt failed. Set it with
/// [`ShellConfig::on_line_failed`](crate::ShellConfig::on_line_failed).
pub type LineFailedHook = Arc<dyn Fn(&dyn Shell, FailedLine<'_>) + Send + Sync>;
