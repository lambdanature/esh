//! The interactive prompt: line sources and the read–parse–dispatch loop.

use std::ffi::OsString;
use std::io::{BufRead, Read, Write};

use crate::shell::ShellError;

/// Longest line the prompt accepts, in bytes (without the newline).
pub const MAX_LINE_LEN: usize = 64 * 1024;

/// What the dispatcher tells the loop after running one line.
pub enum LoopStep {
    /// The command ran; read the next line.
    Continue,
    /// The command failed and already reported why; read the next line.
    Failed,
    /// Stop the loop.
    Exit,
}

/// Where the prompt's lines come from: plain stdin or a line editor.
pub trait LineSource {
    /// Read one line, without its line ending.
    ///
    /// `Ok(None)` means end of input. [`ShellError::InvalidInput`] rejects
    /// just this line; any other error means the source is broken.
    fn read_line(&mut self, prompt: &str) -> Result<Option<String>, ShellError>;

    /// Remember a line the user entered, for editors that keep history.
    fn add_history(&mut self, _line: &str) {}
}

/// Reads lines from any buffered reader, such as stdin, with no editing.
pub struct StdinSource<R> {
    reader: R,
    prompt: bool,
}

impl<R: BufRead> StdinSource<R> {
    /// `prompt`: print the prompt before each line (only useful on a terminal).
    pub const fn new(reader: R, prompt: bool) -> Self {
        Self { reader, prompt }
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
        if self.prompt {
            let mut out = std::io::stdout().lock();
            write!(out, "{prompt}")?;
            out.flush()?;
        }

        // Read at most one byte past the limit, so a huge line can't fill memory.
        let mut buf = Vec::new();
        let limit = u64::try_from(MAX_LINE_LEN + 1).unwrap_or(u64::MAX);
        let read = Read::take(&mut self.reader, limit).read_until(b'\n', &mut buf)?;
        if read == 0 {
            return Ok(None);
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
            if buf.last() == Some(&b'\r') {
                buf.pop();
            }
        } else if buf.len() > MAX_LINE_LEN {
            self.discard_rest_of_line()?;
            return Err(ShellError::InvalidInput(format!(
                "line longer than {MAX_LINE_LEN} bytes"
            )));
        }

        String::from_utf8(buf)
            .map(Some)
            .map_err(|_| ShellError::InvalidInput("line is not valid UTF-8".into()))
    }
}

/// Read lines from `src`, split each into words and hand them to `dispatch`,
/// until end of input or [`LoopStep::Exit`].
///
/// Bad lines and failing commands are reported on stderr as `<name>: <error>`
/// and the loop goes on. Returns `Ok(true)` if every line succeeded.
///
/// # Errors
///
/// Returns the source's error if it can no longer read (not for a single bad line).
pub fn run_loop(
    src: &mut dyn LineSource,
    prompt: &str,
    name: &str,
    mut dispatch: impl FnMut(&[OsString]) -> Result<LoopStep, ShellError>,
) -> Result<bool, ShellError> {
    let mut all_ok = true;
    loop {
        let line = match src.read_line(prompt) {
            Ok(Some(line)) => line,
            Ok(None) => return Ok(all_ok),
            Err(ShellError::InvalidInput(msg)) => {
                eprintln!("{name}: {msg}");
                all_ok = false;
                continue;
            }
            Err(e) => return Err(e),
        };
        if !line.trim().is_empty() {
            src.add_history(&line);
        }

        let words = match crate::parse::shell_parse_line(&line) {
            Ok(words) => words,
            Err(e) => {
                eprintln!("{name}: {e}");
                all_ok = false;
                continue;
            }
        };
        if words.is_empty() {
            continue;
        }

        match dispatch(&words) {
            Ok(LoopStep::Continue) => {}
            Ok(LoopStep::Failed) => all_ok = false,
            Ok(LoopStep::Exit) => return Ok(all_ok),
            Err(e) => {
                eprintln!("{name}: {e}");
                all_ok = false;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic, clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::io::Cursor;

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

    fn words(w: &[OsString]) -> Vec<String> {
        w.iter().map(|s| s.to_string_lossy().into_owned()).collect()
    }

    #[test]
    fn loop_dispatches_each_line() {
        let mut seen = Vec::new();
        let mut src = VecSource::lines(&["a b", "c 'd e'"]);
        let ok = run_loop(&mut src, "t> ", "t", |w| {
            seen.push(words(w));
            Ok(LoopStep::Continue)
        });
        assert!(ok.unwrap());
        assert_eq!(seen, vec![vec!["a", "b"], vec!["c", "d e"]]);
    }

    #[test]
    fn loop_skips_blank_and_comment_lines() {
        let mut calls = 0;
        let mut src = VecSource::lines(&["", "   ", "# just a comment", "x"]);
        let ok = run_loop(&mut src, "t> ", "t", |_| {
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
        let ok = run_loop(&mut src, "t> ", "t", |w| {
            let w = words(w);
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
        let ok = run_loop(&mut src, "t> ", "t", |w| {
            calls += 1;
            if words(w) == ["bad"] {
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
        let ok = run_loop(&mut src, "t> ", "t", |_| {
            calls += 1;
            Ok(if calls == 1 {
                LoopStep::Failed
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
        let ok = run_loop(&mut src, "t> ", "t", |_| {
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
        let res = run_loop(&mut src, "t> ", "t", |_| {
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
        let ok = run_loop(&mut src, "t> ", "t", |_| {
            calls += 1;
            Ok(LoopStep::Continue)
        });
        assert!(!ok.unwrap());
        assert_eq!(calls, 1);
    }

    fn read_all(input: &[u8]) -> Vec<Result<String, String>> {
        let mut src = StdinSource::new(Cursor::new(input.to_vec()), false);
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
            "{got:?}"
        );
    }

    #[test]
    fn stdin_long_line_without_newline() {
        let got = read_all("x".repeat(MAX_LINE_LEN * 3).as_bytes());
        assert!(matches!(got.as_slice(), [Err(_)]), "{got:?}");
    }

    #[test]
    fn stdin_line_at_limit_is_accepted() {
        let mut input = "x".repeat(MAX_LINE_LEN);
        input.push('\n');
        let got = read_all(input.as_bytes());
        assert_eq!(got, vec![Ok("x".repeat(MAX_LINE_LEN))]);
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
