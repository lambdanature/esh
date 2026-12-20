//! The interactive prompt: line sources and the read–parse–dispatch loop.

use std::io::{BufRead, Read, Write};

use crate::embed::{EndAction, EndReason, FailedLine, LineFailure, LineSource, PromptEnd};
use crate::parse::{CommandLine, Quoting};
use crate::shell::ShellError;

/// Longest line the prompt accepts, in bytes (without the newline).
pub const MAX_LINE_LEN: usize = 64 * 1024;

/// What the dispatcher tells the loop after running one line.
pub enum LoopStep {
    /// The command ran; read the next line.
    Continue,
    /// The command failed and already reported why; read the next line.
    Failed(LineFailure),
    /// Stop the loop.
    Exit,
}

/// Reads lines from any buffered reader, such as stdin, with no editing.
pub struct StdinSource<R> {
    reader: R,
    /// Where the prompt is shown, if it is.
    screen: Option<Box<dyn Write>>,
}

impl<R: BufRead> StdinSource<R> {
    /// `screen`: show the prompt there before each line (only useful on a
    /// terminal).
    pub fn new(reader: R, screen: Option<Box<dyn Write>>) -> Self {
        Self { reader, screen }
    }

    /// Show `text`, if this source shows a prompt.
    fn show(&mut self, text: &str) -> Result<(), ShellError> {
        if let Some(screen) = &mut self.screen {
            screen.write_all(text.as_bytes())?;
            screen.flush()?;
        }
        Ok(())
    }

    /// Skip input up to and including the next newline, in bounded chunks.
    fn discard_rest_of_line(&mut self) -> Result<(), ShellError> {
        loop {
            let buf = self.reader.fill_buf()?;
            if buf.is_empty() {
                return Ok(());
            }
            if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                self.reader.consume(pos + 1);
                return Ok(());
            }
            let len = buf.len();
            self.reader.consume(len);
        }
    }
}

impl<R: BufRead> LineSource for StdinSource<R> {
    fn read_line(&mut self, prompt: &str) -> Result<Option<String>, ShellError> {
        self.show(prompt)?;

        // Read at most the limit plus a \r\n ending, so a huge line can't fill
        // memory. The limit covers the line's content, not its ending.
        let mut buf = Vec::new();
        let limit = u64::try_from(MAX_LINE_LEN + 2).unwrap_or(u64::MAX);
        let read = Read::take(&mut self.reader, limit).read_until(b'\n', &mut buf)?;
        if read == 0 {
            // Ctrl-D leaves the cursor behind the prompt.
            self.show("\n")?;
            return Ok(None);
        }
        let complete = buf.last() == Some(&b'\n');
        if complete {
            buf.pop();
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
        }
        if buf.len() > MAX_LINE_LEN {
            if !complete {
                self.discard_rest_of_line()?;
            }
            return Err(ShellError::InvalidInput(format!(
                "line longer than {MAX_LINE_LEN} bytes"
            )));
        }
        if !complete {
            // Ended with Ctrl-D instead of Enter: the cursor is behind the line.
            self.show("\n")?;
        }

        String::from_utf8(buf)
            .map(Some)
            .map_err(|_| ShellError::InvalidInput("line is not valid UTF-8".into()))
    }
}

/// How the prompt reads its lines.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputMethod {
    /// Plain stdin, no editing or history.
    Stdin,
    /// The `rustyline` line editor.
    #[cfg(feature = "rustyline")]
    Rustyline,
    /// The `reedline` line editor.
    #[cfg(feature = "reedline")]
    Reedline,
}

impl InputMethod {
    /// Every method compiled into this build.
    pub const AVAILABLE: &'static [Self] = &[
        Self::Stdin,
        #[cfg(feature = "rustyline")]
        Self::Rustyline,
        #[cfg(feature = "reedline")]
        Self::Reedline,
    ];

    /// The default on a terminal: the first of these compiled in.
    const PREFERRED: &'static [Self] = &[
        #[cfg(feature = "rustyline")]
        Self::Rustyline,
        #[cfg(feature = "reedline")]
        Self::Reedline,
        Self::Stdin,
    ];

    /// The name used on the command line and in the environment variable.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Stdin => "stdin",
            #[cfg(feature = "rustyline")]
            Self::Rustyline => "rustyline",
            #[cfg(feature = "reedline")]
            Self::Reedline => "reedline",
        }
    }

    /// Names of every compiled-in method.
    pub fn names() -> Vec<&'static str> {
        Self::AVAILABLE.iter().map(|m| m.name()).collect()
    }

    /// Look a method up by name.
    ///
    /// # Errors
    ///
    /// Unknown or not compiled in; the message lists the valid names.
    pub fn parse(s: &str) -> Result<Self, String> {
        Self::AVAILABLE
            .iter()
            .copied()
            .find(|m| m.name() == s)
            .ok_or_else(|| {
                format!(
                    "unknown line editor '{s}', expected one of: {}",
                    Self::names().join(", ")
                )
            })
    }
}

/// Pick the input method. Piped input always uses stdin: only that reader
/// bounds line length and rejects bad UTF-8 line by line, and the editors
/// need a terminal anyway. On a terminal an explicit choice wins, else the
/// best editor compiled in.
pub fn choose_input(explicit: Option<InputMethod>, stdin_is_terminal: bool) -> InputMethod {
    if !stdin_is_terminal {
        if let Some(m) = explicit.filter(|m| *m != InputMethod::Stdin) {
            tracing::debug!("stdin is not a terminal, ignoring line editor {}", m.name());
        }
        return InputMethod::Stdin;
    }
    explicit
        .or_else(|| InputMethod::PREFERRED.first().copied())
        .unwrap_or(InputMethod::Stdin)
}

/// Open a [`LineSource`] for `method`. `interactive` controls whether plain
/// stdin prints a prompt.
///
/// # Errors
///
/// The line editor could not be set up (for example, no usable terminal).
// Only the rustyline adapter can fail to start; without it the Result is
// always Ok, which clippy flags.
#[cfg_attr(not(feature = "rustyline"), allow(clippy::unnecessary_wraps))]
pub fn open_source(
    method: InputMethod,
    interactive: bool,
) -> Result<Box<dyn LineSource>, ShellError> {
    match method {
        InputMethod::Stdin => Ok(Box::new(StdinSource::new(
            std::io::BufReader::new(std::io::stdin()),
            interactive.then(|| Box::new(std::io::stdout()) as Box<dyn Write>),
        ))),
        #[cfg(feature = "rustyline")]
        InputMethod::Rustyline => Ok(Box::new(editors::RustylineSource::new()?)),
        #[cfg(feature = "reedline")]
        InputMethod::Reedline => Ok(Box::new(editors::ReedlineSource::new())),
    }
}

/// Reject a line an editor returned if it is over [`MAX_LINE_LEN`].
#[cfg(any(feature = "rustyline", feature = "reedline"))]
fn check_len(line: String) -> Result<Option<String>, ShellError> {
    if line.len() > MAX_LINE_LEN {
        Err(ShellError::InvalidInput(format!(
            "line longer than {MAX_LINE_LEN} bytes"
        )))
    } else {
        Ok(Some(line))
    }
}

/// Adapters for the optional line editors. They need a real terminal, so
/// they are kept thin.
#[cfg(any(feature = "rustyline", feature = "reedline"))]
mod editors {
    use super::check_len;
    use crate::embed::LineSource;
    use crate::shell::ShellError;

    #[cfg(feature = "rustyline")]
    pub struct RustylineSource(rustyline::DefaultEditor);

    #[cfg(feature = "rustyline")]
    impl RustylineSource {
        pub fn new() -> Result<Self, ShellError> {
            rustyline::DefaultEditor::new()
                .map(Self)
                .map_err(|e| ShellError::Internal(format!("can't start rustyline: {e}")))
        }
    }

    #[cfg(feature = "rustyline")]
    impl LineSource for RustylineSource {
        fn read_line(&mut self, prompt: &str) -> Result<Option<String>, ShellError> {
            use rustyline::error::ReadlineError;
            match self.0.readline(prompt) {
                Ok(line) => check_len(line),
                // Ctrl-C drops the current line
                Err(ReadlineError::Interrupted) => Ok(Some(String::new())),
                Err(ReadlineError::Eof) => Ok(None),
                Err(ReadlineError::Io(e)) => Err(ShellError::Io(e)),
                Err(e) => Err(ShellError::Internal(format!("rustyline: {e}"))),
            }
        }

        fn add_history(&mut self, line: &str) {
            if let Err(e) = self.0.add_history_entry(line) {
                tracing::debug!("rustyline: can't add history entry: {e}");
            }
        }
    }

    #[cfg(feature = "reedline")]
    pub struct ReedlineSource(reedline::Reedline);

    #[cfg(feature = "reedline")]
    impl ReedlineSource {
        pub fn new() -> Self {
            Self(reedline::Reedline::create())
        }
    }

    /// Shows just the prompt text: no indicator, no right-hand prompt.
    #[cfg(feature = "reedline")]
    struct PlainPrompt<'a>(&'a str);

    #[cfg(feature = "reedline")]
    impl reedline::Prompt for PlainPrompt<'_> {
        fn render_prompt_left(&self) -> std::borrow::Cow<'_, str> {
            self.0.into()
        }
        fn render_prompt_right(&self) -> std::borrow::Cow<'_, str> {
            "".into()
        }
        fn render_prompt_indicator(
            &self,
            _mode: reedline::PromptEditMode,
        ) -> std::borrow::Cow<'_, str> {
            "".into()
        }
        fn render_prompt_multiline_indicator(&self) -> std::borrow::Cow<'_, str> {
            "".into()
        }
        fn render_prompt_history_search_indicator(
            &self,
            _search: reedline::PromptHistorySearch,
        ) -> std::borrow::Cow<'_, str> {
            "(search) ".into()
        }
    }

    #[cfg(feature = "reedline")]
    impl LineSource for ReedlineSource {
        fn read_line(&mut self, prompt: &str) -> Result<Option<String>, ShellError> {
            use reedline::Signal;
            // reedline keeps its own history
            match self.0.read_line(&PlainPrompt(prompt))? {
                Signal::Success(line) => check_len(line),
                Signal::CtrlD => Ok(None),
                // Ctrl-C and anything else drop the current line
                _ => Ok(Some(String::new())),
            }
        }
    }
}

/// Read lines from `src`, split each into words and hand them to `dispatch`,
/// until end of input or [`LoopStep::Exit`].
///
/// `dispatch` gets the line as typed and split into words. It also learns
/// whether the first word was quoted, which keeps it from being expanded as an
/// alias. `prompt` gives the prompt text and is
/// called before every line.
///
/// `on_failed` is called once for every line that fails, with the message to
/// report unless `dispatch` has already reported it. The loop then goes on,
/// except after [`ShellError::Fatal`] (from `die!`), which ends it without
/// this call.
///
/// `on_end` is asked before the loop ends at `exit` or end of input. It can
/// keep an `interactive` loop going, but not past two ends of input in a row:
/// a closed terminal would report them forever. Returns `Ok(true)` if every line succeeded.
///
/// # Errors
///
/// Returns the source's error if it can no longer read (not for a single bad
/// line), or a handler's [`ShellError::Fatal`].
pub fn run_loop(
    src: &mut dyn LineSource,
    prompt: impl Fn() -> String,
    quoting: Quoting,
    on_failed: impl Fn(FailedLine<'_>, Option<&str>),
    interactive: bool,
    on_end: impl Fn(PromptEnd) -> EndAction,
    mut dispatch: impl FnMut(&str, &CommandLine) -> Result<LoopStep, ShellError>,
) -> Result<bool, ShellError> {
    let ends = |reason, can_continue| {
        let end = PromptEnd {
            reason,
            can_continue,
        };
        on_end(end) == EndAction::End || !can_continue
    };
    let mut all_ok = true;
    let mut fail = |line: Option<&str>, failure, message: Option<&str>| {
        all_ok = false;
        on_failed(FailedLine { line, failure }, message);
    };
    let mut was_end_of_input = false;
    loop {
        let line = match src.read_line(&prompt()) {
            Ok(Some(line)) => line,
            Ok(None) => {
                if ends(EndReason::EndOfInput, interactive && !was_end_of_input) {
                    return Ok(all_ok);
                }
                was_end_of_input = true;
                continue;
            }
            Err(ShellError::InvalidInput(msg)) => {
                fail(None, LineFailure::Read, Some(&msg));
                continue;
            }
            Err(e) => return Err(e),
        };
        was_end_of_input = false;
        if !line.trim().is_empty() {
            src.add_history(&line);
        }

        let cmd_line = match crate::parse::parse_command_line(&line, quoting) {
            Ok(cmd_line) => cmd_line,
            Err(e) => {
                fail(Some(&line), LineFailure::Parse, Some(&e.to_string()));
                continue;
            }
        };
        if cmd_line.words.is_empty() {
            continue;
        }

        match dispatch(&line, &cmd_line) {
            Ok(LoopStep::Continue) => {}
            Ok(LoopStep::Failed(failure)) => fail(Some(&line), failure, None),
            Ok(LoopStep::Exit) => {
                if ends(EndReason::Exit, interactive) {
                    return Ok(all_ok);
                }
            }
            // die!() in a handler ends the shell, as it does on the command line
            Err(e @ ShellError::Fatal(_)) => return Err(e),
            Err(e) => {
                let message = e.to_string();
                fail(Some(&line), LineFailure::HandlerError, Some(&message));
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::ffi::OsString;
    use std::io::Cursor;
    use std::rc::Rc;

    struct VecSource(VecDeque<Result<Option<String>, ShellError>>);

    impl VecSource {
        fn lines(lines: &[&str]) -> Self {
            Self(lines.iter().map(|l| Ok(Some((*l).to_string()))).collect())
        }
    }

    impl LineSource for VecSource {
        fn read_line(&mut self, _prompt: &str) -> Result<Option<String>, ShellError> {
            self.0.pop_front().unwrap_or(Ok(None))
        }
    }

    fn run(
        src: &mut dyn LineSource,
        mut dispatch: impl FnMut(&CommandLine) -> Result<LoopStep, ShellError>,
    ) -> Result<bool, ShellError> {
        run_loop(
            src,
            || "t> ".into(),
            Quoting::Posix,
            |_, _| {},
            false,
            |_| EndAction::End,
            |_, line| dispatch(line),
        )
    }

    fn words(w: &[OsString]) -> Vec<String> {
        w.iter().map(|s| s.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn loop_dispatches_each_line() {
        let mut seen = Vec::new();
        let mut src = VecSource::lines(&["a b", "c 'd e'"]);
        let ok = run(&mut src, |l| {
            seen.push(words(&l.words));
            Ok(LoopStep::Continue)
        });
        assert!(ok.unwrap());
        assert_eq!(seen, vec![vec!["a", "b"], vec!["c", "d e"]]);
    }

    #[test]
    fn loop_skips_blank_and_comment_lines() {
        let mut calls = 0;
        let mut src = VecSource::lines(&["", "   ", "# just a comment", "x"]);
        let ok = run(&mut src, |_| {
            calls += 1;
            Ok(LoopStep::Continue)
        });
        assert!(ok.unwrap());
        assert_eq!(calls, 1);
    }

    #[test]
    fn loop_stops_on_exit() {
        let mut seen = Vec::new();
        let mut src = VecSource::lines(&["a", "exit", "b"]);
        let ok = run(&mut src, |l| {
            let w = words(&l.words);
            let step = if w == ["exit"] {
                LoopStep::Exit
            } else {
                LoopStep::Continue
            };
            seen.push(w);
            Ok(step)
        });
        assert!(ok.unwrap());
        assert_eq!(seen, vec![vec!["a"], vec!["exit"]]);
    }

    #[test]
    fn loop_continues_after_error() {
        let mut calls = 0;
        let mut src = VecSource::lines(&["bad", "good"]);
        let ok = run(&mut src, |l| {
            calls += 1;
            if words(&l.words) == ["bad"] {
                Err(ShellError::Internal("boom".into()))
            } else {
                Ok(LoopStep::Continue)
            }
        });
        assert!(!ok.unwrap());
        assert_eq!(calls, 2);
    }

    #[test]
    fn loop_failed_step_marks_failure() {
        let mut src = VecSource::lines(&["x", "y"]);
        let mut calls = 0;
        let ok = run(&mut src, |_| {
            calls += 1;
            Ok(if calls == 1 {
                LoopStep::Failed(LineFailure::Usage)
            } else {
                LoopStep::Continue
            })
        });
        assert!(!ok.unwrap());
        assert_eq!(calls, 2);
    }

    #[test]
    fn loop_continues_after_invalid_input() {
        let mut src = VecSource(VecDeque::from([
            Err(ShellError::InvalidInput("too long".into())),
            Ok(Some("x".to_string())),
        ]));
        let mut calls = 0;
        let ok = run(&mut src, |_| {
            calls += 1;
            Ok(LoopStep::Continue)
        });
        assert!(!ok.unwrap());
        assert_eq!(calls, 1);
    }

    #[test]
    fn loop_stops_on_io_error() {
        let mut src = VecSource(VecDeque::from([
            Err(ShellError::Io(std::io::Error::other("gone"))),
            Ok(Some("x".to_string())),
        ]));
        let mut calls = 0;
        let res = run(&mut src, |_| {
            calls += 1;
            Ok(LoopStep::Continue)
        });
        assert!(matches!(res, Err(ShellError::Io(_))));
        assert_eq!(calls, 0);
    }

    #[test]
    fn loop_reports_parse_error() {
        let mut src = VecSource::lines(&["unterminated '", "x"]);
        let mut calls = 0;
        let ok = run(&mut src, |_| {
            calls += 1;
            Ok(LoopStep::Continue)
        });
        assert!(!ok.unwrap());
        assert_eq!(calls, 1);
    }

    // -- Input method choice ----------------------------------------------

    #[test]
    fn choose_explicit_wins_on_terminal() {
        assert_eq!(
            choose_input(Some(InputMethod::Stdin), true),
            InputMethod::Stdin
        );
    }

    #[test]
    #[cfg(feature = "rustyline")]
    fn choose_non_terminal_ignores_explicit_editor() {
        assert_eq!(
            choose_input(Some(InputMethod::Rustyline), false),
            InputMethod::Stdin
        );
    }

    #[test]
    fn loop_stops_on_fatal_error() {
        let mut src = VecSource::lines(&["die", "x"]);
        let mut calls = 0;
        let res = run(&mut src, |_| {
            calls += 1;
            Err(ShellError::Fatal("bye".into()))
        });
        assert!(matches!(res, Err(ShellError::Fatal(_))));
        assert_eq!(calls, 1);
    }

    #[test]
    fn choose_non_terminal_is_stdin() {
        assert_eq!(choose_input(None, false), InputMethod::Stdin);
    }

    #[test]
    #[cfg(feature = "rustyline")]
    fn choose_terminal_prefers_rustyline() {
        assert_eq!(choose_input(None, true), InputMethod::Rustyline);
    }

    #[test]
    #[cfg(all(feature = "reedline", not(feature = "rustyline")))]
    fn choose_terminal_reedline_when_only_editor() {
        assert_eq!(choose_input(None, true), InputMethod::Reedline);
    }

    #[test]
    #[cfg(not(any(feature = "rustyline", feature = "reedline")))]
    fn choose_terminal_stdin_without_editors() {
        assert_eq!(choose_input(None, true), InputMethod::Stdin);
    }

    #[test]
    fn parse_known_and_unknown_names() {
        for m in InputMethod::AVAILABLE {
            assert_eq!(InputMethod::parse(m.name()), Ok(*m));
        }
        let err = InputMethod::parse("nope").expect_err("nope should not parse");
        for m in InputMethod::AVAILABLE {
            assert!(err.contains(m.name()), "{err}");
        }
    }

    #[test]
    fn stdin_source_opens() {
        assert!(open_source(InputMethod::Stdin, false).is_ok());
    }

    #[test]
    fn stdin_source_with_prompt_still_reads() {
        let mut src = StdinSource::new(Cursor::new(b"x\n".to_vec()), Some(Box::new(Vec::new())));
        assert_eq!(src.read_line("t> ").unwrap(), Some("x".into()));
        assert_eq!(src.read_line("t> ").unwrap(), None);
    }

    #[test]
    #[cfg(any(feature = "rustyline", feature = "reedline"))]
    fn check_len_limits_editor_lines() {
        assert_eq!(check_len("ok".into()).unwrap(), Some("ok".into()));
        assert!(matches!(
            check_len("x".repeat(MAX_LINE_LEN + 1)),
            Err(ShellError::InvalidInput(_))
        ));
    }

    // Editors are only opened on a terminal (choose_input), so these just
    // check that they start; reading would wait on the console (on Windows
    // even with stdin redirected).

    #[test]
    #[cfg(feature = "rustyline")]
    fn rustyline_source_starts() {
        let mut src = open_source(InputMethod::Rustyline, false).expect("rustyline");
        src.add_history("version");
    }

    #[test]
    #[cfg(feature = "reedline")]
    fn reedline_source_starts() {
        let mut src = open_source(InputMethod::Reedline, false).expect("reedline");
        src.add_history("version");
    }

    /// A screen that tests can look at.
    #[derive(Clone, Default)]
    struct Screen(Rc<RefCell<Vec<u8>>>);

    impl Write for Screen {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().write(buf)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// What the screen shows after reading all of `input`. A terminal echoes
    /// what is typed; that isn't part of it.
    fn shown(input: &str) -> String {
        let screen = Screen::default();
        let reader = Cursor::new(input.as_bytes().to_vec());
        let mut src = StdinSource::new(reader, Some(Box::new(screen.clone())));
        while src.read_line("t> ").expect("read").is_some() {}
        let bytes = screen.0.borrow().clone();
        String::from_utf8(bytes).expect("UTF-8")
    }

    #[test]
    fn stdin_ends_the_prompt_line_at_end_of_input() {
        assert_eq!(shown(""), "t> \n");
        // Enter already moved to the next line after `x`.
        assert_eq!(shown("x\n"), "t> t> \n");
    }

    #[test]
    fn stdin_ends_a_line_typed_without_enter() {
        assert_eq!(shown("x"), "t> \nt> \n");
    }

    fn read_all(input: &[u8]) -> Vec<Result<String, String>> {
        let mut src = StdinSource::new(Cursor::new(input.to_vec()), None);
        let mut out = Vec::new();
        loop {
            match src.read_line("") {
                Ok(Some(l)) => out.push(Ok(l)),
                Ok(None) => return out,
                Err(ShellError::InvalidInput(m)) => out.push(Err(m)),
                Err(e) => panic!("unexpected error: {e}"),
            }
        }
    }

    /// Shows each line read as its length, or the error message, so a failing
    /// test doesn't print a 64 KiB line.
    fn lens(got: &[Result<String, String>]) -> Vec<Result<usize, &str>> {
        got.iter()
            .map(|r| r.as_ref().map(String::len).map_err(String::as_str))
            .collect()
    }

    #[test]
    fn stdin_reads_lines_and_strips_newlines() {
        let got = read_all(b"a\nb\r\nc");
        assert_eq!(got, vec![Ok("a".into()), Ok("b".into()), Ok("c".into())]);
    }

    #[test]
    fn stdin_rejects_long_line_then_continues() {
        let mut input = "x".repeat(MAX_LINE_LEN + 10);
        input.push_str("\nok\n");
        let got = read_all(input.as_bytes());
        assert!(
            matches!(got.as_slice(), [Err(_), Ok(s)] if s == "ok"),
            "{:?}",
            lens(&got)
        );
    }

    #[test]
    fn stdin_long_line_without_newline() {
        let got = read_all("x".repeat(MAX_LINE_LEN * 3).as_bytes());
        assert!(matches!(got.as_slice(), [Err(_)]), "{:?}", lens(&got));
    }

    #[test]
    fn stdin_line_at_limit_is_accepted() {
        let mut input = "x".repeat(MAX_LINE_LEN);
        input.push('\n');
        let got = read_all(input.as_bytes());
        assert!(
            matches!(got.as_slice(), [Ok(s)] if *s == "x".repeat(MAX_LINE_LEN)),
            "{:?}",
            lens(&got)
        );
    }

    #[test]
    fn stdin_crlf_line_at_limit_is_accepted() {
        let mut input = "x".repeat(MAX_LINE_LEN);
        input.push_str("\r\n");
        let got = read_all(input.as_bytes());
        assert!(
            matches!(got.as_slice(), [Ok(s)] if *s == "x".repeat(MAX_LINE_LEN)),
            "{:?}",
            lens(&got)
        );
    }

    #[test]
    fn stdin_line_just_over_limit_is_rejected() {
        for ending in ["\n", "\r\n"] {
            let mut input = "x".repeat(MAX_LINE_LEN + 1);
            input.push_str(ending);
            input.push_str("ok\n");
            let got = read_all(input.as_bytes());
            assert!(
                matches!(got.as_slice(), [Err(_), Ok(s)] if s == "ok"),
                "{ending:?}: {:?}",
                lens(&got)
            );
        }
    }

    #[test]
    fn stdin_keeps_lone_carriage_return() {
        let got = read_all(b"a\rb\nc\r\r\n");
        assert_eq!(got, vec![Ok("a\rb".into()), Ok("c\r".into())]);
    }

    #[test]
    fn stdin_invalid_utf8_is_invalid_input() {
        let got = read_all(b"\xff\nok\n");
        assert!(
            matches!(got.as_slice(), [Err(_), Ok(s)] if s == "ok"),
            "{got:?}"
        );
    }
}
