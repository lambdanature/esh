use std::ffi::OsString;
use std::iter::Peekable;
use std::str::Chars;

use os_str_bytes::OsStringBytes;

/// Errors that can occur when parsing a shell line.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ShellParseError {
    /// A single-quoted string was never closed.
    #[error("unmatched single quote")]
    UnmatchedSingleQuote,
    /// A double-quoted string was never closed.
    #[error("unmatched double quote")]
    UnmatchedDoubleQuote,
    /// Input ends with a lone backslash.
    #[error("trailing backslash")]
    TrailingBackslash,
    /// Input ends with a lone backtick ([`Quoting::PowerShell`]).
    #[error("trailing backtick")]
    TrailingBacktick,
    /// A `\xNN` sequence is malformed or incomplete.
    #[error("invalid \\x hex escape sequence")]
    InvalidHexEscape,
    /// A `\u{NNNN}` sequence is malformed or incomplete.
    #[error("invalid \\u{{}} unicode escape sequence")]
    InvalidUnicodeEscape,
    /// The code point in a `\u{NNNN}` escape is not a valid Unicode scalar value.
    #[error("invalid unicode code point: U+{0:04X}")]
    InvalidUnicodeCodePoint(u32),
    /// The resulting byte sequence is not valid UTF-8.
    #[error("invalid UTF-8 in argument")]
    InvalidUtf8,
}

/// Which shell's quoting rules the prompt follows.
///
/// People type at the prompt from habit, so the default matches the shell
/// they most likely use: [`Posix`](Self::Posix) (bash, zsh) on Linux and
/// macOS, [`PowerShell`](Self::PowerShell) on Windows. Programs can pick
/// other rules with [`ShellConfig::quoting`](crate::ShellConfig::quoting).
/// The rules apply to lines typed at the prompt and to alias bodies;
/// command-line arguments are used as the calling shell passes them.
///
/// With both rules, words are split on whitespace, an unquoted `#` at the
/// start of a word begins a comment, and quoted and unquoted parts written
/// next to each other form one word (`a"b c"d` is `ab cd`).
///
/// # Examples
///
/// ```
/// # use esh::{Quoting, ShellParseError};
/// assert_eq!(Quoting::Posix.split(r"cd C:\Users")?, ["cd", "C:Users"]);
/// assert_eq!(Quoting::PowerShell.split(r"cd C:\Users")?, ["cd", r"C:\Users"]);
/// assert_eq!(Quoting::PowerShell.split("say 'it''s' a`tb")?, ["say", "it's", "a\tb"]);
/// # Ok::<(), ShellParseError>(())
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Quoting {
    /// Rules like bash and zsh:
    ///
    /// - `'...'`: everything inside is literal.
    /// - `"..."`: only `\"`, `\\`, `\$` and `` \` `` are escapes, and `\` before a
    ///   newline joins lines; any other `\X` stays `\X`, so `"a\tb"` is
    ///   unchanged.
    /// - `$'...'`: C-style escapes such as `\n`, `\t`, `\x41`, `\0101` and
    ///   `\u{1f980}` (the full list is at [`shell_parse_line`]).
    /// - Outside quotes, `\X` is a literal `X`, and `\` before a newline
    ///   joins lines.
    Posix,
    /// Rules like PowerShell:
    ///
    /// - `` ` `` (backtick) is the escape character. A backslash is an
    ///   ordinary character, so `C:\Users` stays as typed.
    /// - `'...'`: everything inside is literal; `''` stands for one `'`.
    /// - `"..."`: backtick escapes work; `""` stands for one `"`.
    /// - Backtick escapes, inside `"..."` and outside quotes: `` `0 `` (NUL),
    ///   `` `a ``, `` `b ``, `` `e ``, `` `f ``, `` `n ``, `` `r ``, `` `t ``, `` `v `` and
    ///   `` `u{H..H} `` (a Unicode character); any other `` `X `` is a literal `X`.
    ///   Outside quotes, a backtick before a newline joins lines.
    ///
    /// Unlike PowerShell, `'a'b` is one word, `ab`, as with the POSIX rules.
    PowerShell,
}

impl Quoting {
    /// The usual rules of the platform esh was built for:
    /// [`PowerShell`](Self::PowerShell) on Windows, [`Posix`](Self::Posix)
    /// everywhere else.
    #[must_use]
    pub const fn native() -> Self {
        if cfg!(windows) {
            Self::PowerShell
        } else {
            Self::Posix
        }
    }

    /// A short name for the rules: `posix` or `powershell`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Posix => "posix",
            Self::PowerShell => "powershell",
        }
    }

    /// Split a line into words with these rules, returning [`OsString`]
    /// values.
    ///
    /// # Errors
    ///
    /// Returns [`ShellParseError`] on unmatched quotes, a trailing escape
    /// character, or a malformed escape sequence. On Windows, also returns
    /// [`ShellParseError::InvalidUtf8`] when a word contains bytes that
    /// cannot be represented as an `OsString` (e.g. `$'\xFF'`).
    pub fn split(self, input: &str) -> Result<Vec<OsString>, ShellParseError> {
        to_os_strings(self.split_bytes(input)?)
    }

    /// Split a line into words with these rules, returning raw bytes, which
    /// may not be valid UTF-8 (e.g. from `$'\xFF'`).
    ///
    /// # Errors
    ///
    /// The same as [`split`](Self::split), except for
    /// [`ShellParseError::InvalidUtf8`].
    pub fn split_bytes(self, input: &str) -> Result<Vec<Vec<u8>>, ShellParseError> {
        split_line(input, self).map(|(words, _)| words)
    }
}

impl Default for Quoting {
    fn default() -> Self {
        Self::native()
    }
}

/// Apply the C-style escapes of `$'...'` to a whole string, returning an
/// [`OsString`].
///
/// This is a thin wrapper around [`shell_parse_arg_bytes`] — see that
/// function for full documentation on parsing behaviour and supported
/// escape sequences. Use [`shell_parse_arg_bytes`] when you need the raw
/// bytes on all platforms.
///
/// # Errors
///
/// Returns [`ShellParseError`] on malformed input.  On Windows, also
/// returns [`ShellParseError::InvalidUtf8`] when the resulting bytes
/// cannot be represented as an `OsString` (e.g. `\xFF`).
///
/// # Examples
///
/// ```
/// # use esh::{shell_parse_arg, ShellParseError};
/// assert_eq!(shell_parse_arg(r"hello\nworld")?, "hello\nworld");
/// assert_eq!(shell_parse_arg(r"\x41\x42\x43")?, "ABC");
/// assert_eq!(shell_parse_arg(r"\u{1f980}")?, "🦀");
/// # Ok::<(), ShellParseError>(())
/// ```
pub fn shell_parse_arg(input: &str) -> Result<OsString, ShellParseError> {
    let bytes = shell_parse_arg_bytes(input)?;
    OsString::from_io_vec(bytes).ok_or(ShellParseError::InvalidUtf8)
}

/// Apply the C-style escapes of `$'...'` to a whole string, returning raw
/// bytes.
///
/// This is the primary byte-level escape parser. It processes backslash
/// escape sequences in `input` and returns the raw bytes, which may include
/// non-UTF-8 values such as `\xFF`.
///
/// Quotes are not delimiters here: the whole input is read as if it were
/// inside `$'...'`, and quote characters are kept. Unknown `\X` sequences
/// are preserved as `\X`.
///
/// See [`shell_parse_line`] for the full list of supported escape sequences.
///
/// # Errors
///
/// Returns [`ShellParseError`] on trailing backslash or malformed escape
/// sequences.
///
/// # Examples
///
/// ```
/// # use esh::{shell_parse_arg_bytes, ShellParseError};
/// assert_eq!(shell_parse_arg_bytes(r"hello\nworld")?, b"hello\nworld");
/// assert_eq!(shell_parse_arg_bytes(r"\x41\x42\x43")?, b"ABC");
/// assert_eq!(shell_parse_arg_bytes(r"\xFF")?, vec![0xFF]);
/// # Ok::<(), ShellParseError>(())
/// ```
pub fn shell_parse_arg_bytes(input: &str) -> Result<Vec<u8>, ShellParseError> {
    let mut chars = input.chars().peekable();
    // Escapes never make the output longer than the input.
    let mut output = Vec::with_capacity(input.len());
    while let Some(c) = chars.next() {
        match c {
            '\\' => parse_backslash_escape(&mut chars, &mut output)?,
            _ => push_char(&mut output, c),
        }
    }
    Ok(output)
}

/// Split a string into words using the [`Quoting::Posix`] rules, returning
/// [`OsString`] values.
///
/// This is a thin wrapper around [`shell_parse_line_bytes`] — see that
/// function for full documentation on parsing behaviour and supported
/// escape sequences. Use [`Quoting::split`] for other rules.
///
/// # Errors
///
/// Returns [`ShellParseError`] on malformed input.  On Windows, also
/// returns [`ShellParseError::InvalidUtf8`] when a resulting word contains
/// bytes that cannot be represented as an `OsString` (e.g. `$'\xFF'`).
///
/// # Examples
///
/// ```
/// # use esh::{shell_parse_line, ShellParseError};
/// let args = shell_parse_line(r#"hello "world 'foo'" bar"#)?;
/// assert_eq!(args, vec!["hello", "world 'foo'", "bar"]);
///
/// let args = shell_parse_line(r"one\ two three")?;
/// assert_eq!(args, vec!["one two", "three"]);
/// # Ok::<(), ShellParseError>(())
/// ```
pub fn shell_parse_line(input: &str) -> Result<Vec<OsString>, ShellParseError> {
    Quoting::Posix.split(input)
}

/// Split a string into words using the [`Quoting::Posix`] rules, returning
/// raw byte vectors.
///
/// Each word is returned as a `Vec<u8>` that may contain non-UTF-8 bytes
/// (e.g. from `$'\xFF'` escapes). Use [`Quoting::split_bytes`] for other
/// rules.
///
/// ## Parsing rules
///
/// - **Unquoted words** split on whitespace
/// - **Single quotes** (`'...'`): everything inside is literal, no escape processing
/// - **Double quotes** (`"..."`): only `\"`, `\\`, `\$` and `` \` `` are escapes;
///   any other `\X` is kept as `\X`, as in bash, so `"a\tb"` is unchanged
/// - **ANSI-C quotes** (`$'...'`): the escape sequences below work
/// - **Unquoted backslash**: `\X` is a literal `X` for any character, as in
///   POSIX shells, so `\n` is `n` and `\ ` is a space inside the word.
///   Write `$'\n'` for a newline.
/// - **Escape sequences** (inside `$'...'`, and in [`shell_parse_arg`]):
///   - `\\`, `\'`, `\"`, `\$`, `` \` ``, `\ ` (literal versions)
///   - `\a` (bell), `\b` (backspace), `\e`/`\E` (escape 0x1B), `\f` (form feed),
///     `\n` (newline), `\r` (carriage return), `\t` (tab), `\v` (vertical tab)
///   - `\0[ooo]` — octal (up to 3 octal digits after the `0`)
///   - `\x[HH]` — C-style hex byte (1–2 hex digits)
///   - `\u{H..H}` — Rust-style unicode scalar (1–6 hex digits inside braces)
///   - any other `\X` is kept as `\X`
/// - **`\` + newline** is a line continuation (both characters are discarded),
///   outside quotes and inside double quotes
/// - **`#` comments** — an unquoted `#` at word start consumes the rest of the line
///
/// # Errors
///
/// Returns [`ShellParseError`] on unmatched quotes, trailing backslash, or
/// malformed escape sequences.
///
/// # Examples
///
/// ```
/// # use esh::{shell_parse_line_bytes, ShellParseError};
/// let words = shell_parse_line_bytes(r"$'\x41\x42\x43'")?;
/// assert_eq!(words, vec![b"ABC".to_vec()]);
///
/// // Outside quotes, a backslash just takes the next character literally.
/// let words = shell_parse_line_bytes(r"\version")?;
/// assert_eq!(words, vec![b"version".to_vec()]);
///
/// // In double quotes, a backslash before an ordinary character stays.
/// let words = shell_parse_line_bytes(r#""C:\Users""#)?;
/// assert_eq!(words, vec![br"C:\Users".to_vec()]);
///
/// let words = shell_parse_line_bytes(r"$'\xFF'")?;
/// assert_eq!(words, vec![vec![0xFF]]);
/// # Ok::<(), ShellParseError>(())
/// ```
pub fn shell_parse_line_bytes(input: &str) -> Result<Vec<Vec<u8>>, ShellParseError> {
    Quoting::Posix.split_bytes(input)
}

/// A line split into words, ready for alias expansion and dispatch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandLine {
    /// The words, as [`Quoting::split`] returns them.
    pub words: Vec<OsString>,
    /// Whether any part of the first word was quoted or escaped (`'ll'`,
    /// `"ll"`, `\ll`, `l'l'`). Such a word is never looked up as an alias,
    /// as in bash and zsh. A line continuation doesn't count.
    pub first_word_quoted: bool,
}

/// Split a line like [`Quoting::split`], and also report whether the
/// first word was quoted or escaped.
///
/// # Errors
///
/// The same as [`Quoting::split`].
pub fn parse_command_line(input: &str, quoting: Quoting) -> Result<CommandLine, ShellParseError> {
    let (words, first_word_quoted) = split_line(input, quoting)?;
    Ok(CommandLine {
        words: to_os_strings(words)?,
        first_word_quoted,
    })
}

/// Turn split words into `OsString`s.
fn to_os_strings(words: Vec<Vec<u8>>) -> Result<Vec<OsString>, ShellParseError> {
    words
        .into_iter()
        .map(|w| OsString::from_io_vec(w).ok_or(ShellParseError::InvalidUtf8))
        .collect()
}

/// The word splitter behind [`Quoting::split_bytes`] and
/// [`parse_command_line`]: the words, and whether any part of the first
/// word was quoted or escaped.
fn split_line(input: &str, quoting: Quoting) -> Result<(Vec<Vec<u8>>, bool), ShellParseError> {
    match quoting {
        Quoting::Posix => split_posix(input),
        Quoting::PowerShell => split_powershell(input),
    }
}

/// The words of a line while it is being split.
struct Words {
    /// The finished words.
    done: Vec<Vec<u8>>,
    /// One buffer, big enough for any word, reused for every word; each
    /// finished word is copied out at its exact size.
    current: Vec<u8>,
    /// Whether `current` holds a word, which may be empty (`''`).
    in_word: bool,
    /// Whether any part of `current` was quoted or escaped.
    word_quoted: bool,
    first_word_quoted: bool,
}

impl Words {
    fn new(input: &str) -> Self {
        Self {
            done: Vec::new(),
            current: Vec::with_capacity(input.len()),
            in_word: false,
            word_quoted: false,
            first_word_quoted: false,
        }
    }

    /// Add an unquoted character to the current word.
    fn push(&mut self, c: char) {
        self.in_word = true;
        push_char(&mut self.current, c);
    }

    /// Start or go on with a word that has a quoted or escaped part, and
    /// return the buffer that part goes into.
    const fn quoted(&mut self) -> &mut Vec<u8> {
        self.in_word = true;
        self.word_quoted = true;
        &mut self.current
    }

    /// End the current word, if there is one.
    fn end(&mut self) {
        if self.in_word {
            if self.done.is_empty() {
                self.first_word_quoted = self.word_quoted;
            }
            self.done.push(self.current.clone());
            self.current.clear();
            self.in_word = false;
            self.word_quoted = false;
        }
    }

    /// The words, and whether the first was quoted or escaped.
    fn finish(mut self) -> (Vec<Vec<u8>>, bool) {
        self.end();
        (self.done, self.first_word_quoted)
    }
}

/// Split a line with the [`Quoting::Posix`] rules.
fn split_posix(input: &str) -> Result<(Vec<Vec<u8>>, bool), ShellParseError> {
    let mut w = Words::new(input);
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' | '\r' => w.end(),
            '\'' => single_quoted(&mut chars, w.quoted(), false)?,
            '"' => posix_double_quoted(&mut chars, w.quoted())?,
            '$' if chars.peek() == Some(&'\'') => {
                chars.next();
                ansi_c_quoted(&mut chars, w.quoted())?;
            }
            // Unquoted, a backslash takes the next character literally;
            // before a newline it is a line continuation.
            '\\' => match chars.next() {
                Some('\n') => {}
                Some(next) => push_char(w.quoted(), next),
                None => return Err(ShellParseError::TrailingBackslash),
            },
            '#' if !w.in_word => break,
            _ => w.push(c),
        }
    }
    Ok(w.finish())
}

/// Split a line with the [`Quoting::PowerShell`] rules.
fn split_powershell(input: &str) -> Result<(Vec<Vec<u8>>, bool), ShellParseError> {
    let mut w = Words::new(input);
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            ' ' | '\t' | '\n' | '\r' => w.end(),
            '\'' => single_quoted(&mut chars, w.quoted(), true)?,
            '"' => powershell_double_quoted(&mut chars, w.quoted())?,
            // A line continuation.
            '`' if chars.peek() == Some(&'\n') => {
                chars.next();
            }
            '`' => backtick_escape(&mut chars, w.quoted())?,
            '#' if !w.in_word => break,
            _ => w.push(c),
        }
    }
    Ok(w.finish())
}

/// Read the rest of a `'...'` string, after the opening quote, into
/// `output`. With `doubled`, `''` stands for one `'` (PowerShell).
fn single_quoted(
    chars: &mut Peekable<Chars>,
    output: &mut Vec<u8>,
    doubled: bool,
) -> Result<(), ShellParseError> {
    while let Some(c) = chars.next() {
        if c == '\'' {
            if doubled && chars.peek() == Some(&'\'') {
                chars.next();
            } else {
                return Ok(());
            }
        }
        push_char(output, c);
    }
    Err(ShellParseError::UnmatchedSingleQuote)
}

/// Read the rest of a POSIX `"..."` string, after the opening quote, into
/// `output`. Only `\"`, `\\`, `\$` and `` \` `` are escapes, and `\` + newline
/// is removed; any other `\X` is kept as it is, as in bash.
fn posix_double_quoted(
    chars: &mut Peekable<Chars>,
    output: &mut Vec<u8>,
) -> Result<(), ShellParseError> {
    while let Some(c) = chars.next() {
        match c {
            '"' => return Ok(()),
            '\\' => match chars.next() {
                Some('\n') => {}
                Some(next @ ('"' | '\\' | '$' | '`')) => push_char(output, next),
                Some(next) => {
                    output.push(b'\\');
                    push_char(output, next);
                }
                None => break,
            },
            _ => push_char(output, c),
        }
    }
    Err(ShellParseError::UnmatchedDoubleQuote)
}

/// Read the rest of a `$'...'` string, after the opening quote, into
/// `output`, applying C-style escapes.
fn ansi_c_quoted(chars: &mut Peekable<Chars>, output: &mut Vec<u8>) -> Result<(), ShellParseError> {
    while let Some(c) = chars.next() {
        match c {
            '\'' => return Ok(()),
            '\\' => parse_backslash_escape(chars, output)?,
            _ => push_char(output, c),
        }
    }
    Err(ShellParseError::UnmatchedSingleQuote)
}

/// Read the rest of a PowerShell `"..."` string, after the opening quote,
/// into `output`. Backtick escapes work, and `""` stands for one `"`.
fn powershell_double_quoted(
    chars: &mut Peekable<Chars>,
    output: &mut Vec<u8>,
) -> Result<(), ShellParseError> {
    while let Some(c) = chars.next() {
        match c {
            '"' if chars.peek() == Some(&'"') => {
                chars.next();
                output.push(b'"');
            }
            '"' => return Ok(()),
            '`' => backtick_escape(chars, output)?,
            _ => push_char(output, c),
        }
    }
    Err(ShellParseError::UnmatchedDoubleQuote)
}

/// Parse a PowerShell backtick escape, after the backtick, appending the
/// result to `output`. An unknown `` `X `` is a literal `X`, as in PowerShell.
fn backtick_escape(
    chars: &mut Peekable<Chars>,
    output: &mut Vec<u8>,
) -> Result<(), ShellParseError> {
    match chars.next().ok_or(ShellParseError::TrailingBacktick)? {
        '0' => output.push(0),
        'a' => output.push(0x07),
        'b' => output.push(0x08),
        'e' => output.push(0x1B),
        'f' => output.push(0x0C),
        'n' => output.push(b'\n'),
        'r' => output.push(b'\r'),
        't' => output.push(b'\t'),
        'v' => output.push(0x0B),
        'u' if chars.peek() == Some(&'{') => parse_unicode_braces(chars, output)?,
        other => push_char(output, other),
    }
    Ok(())
}

/// Parse the `{H..H}` of a `\u{H..H}` or `` `u{H..H} `` escape: 1–6 hex digits
/// naming a Unicode scalar value, appended to `output` as UTF-8.
fn parse_unicode_braces(
    chars: &mut Peekable<Chars>,
    output: &mut Vec<u8>,
) -> Result<(), ShellParseError> {
    if chars.next() != Some('{') {
        return Err(ShellParseError::InvalidUnicodeEscape);
    }
    let mut value: u32 = 0;
    let mut count = 0u8;
    loop {
        match chars.next() {
            Some('}') => break,
            Some(d) => {
                let h = hex_digit(d).ok_or(ShellParseError::InvalidUnicodeEscape)?;
                count += 1;
                if count > 6 {
                    return Err(ShellParseError::InvalidUnicodeEscape);
                }
                value = (value << 4) | u32::from(h);
            }
            None => return Err(ShellParseError::InvalidUnicodeEscape),
        }
    }
    if count == 0 {
        return Err(ShellParseError::InvalidUnicodeEscape);
    }
    let ch = char::from_u32(value).ok_or(ShellParseError::InvalidUnicodeCodePoint(value))?;
    push_char(output, ch);
    Ok(())
}

/// Append the UTF-8 encoding of `c` to a byte buffer.
#[inline]
fn push_char(output: &mut Vec<u8>, c: char) {
    if c.is_ascii() {
        output.push(c as u8);
    } else {
        let mut buf = [0u8; 4];
        let encoded = c.encode_utf8(&mut buf);
        output.extend_from_slice(encoded.as_bytes());
    }
}

/// Convert an ASCII hex digit to its numeric value (0–15), or `None` if
/// the character is not a hex digit.
#[inline]
const fn hex_digit(c: char) -> Option<u8> {
    match c {
        '0'..='9' => Some((c as u8) - b'0'),
        'a'..='f' => Some((c as u8) - b'a' + 10),
        'A'..='F' => Some((c as u8) - b'A' + 10),
        _ => None,
    }
}

/// Parse a C-style backslash escape inside `$'...'` (or in
/// [`shell_parse_arg_bytes`]), consuming characters from `chars` and
/// appending the result to `output`.
///
/// An unrecognised `\X` is preserved as the two characters `\X`, as bash
/// does in `$'...'`. Backslashes elsewhere are handled in [`split_posix`].
#[inline]
fn parse_backslash_escape(
    chars: &mut Peekable<Chars>,
    output: &mut Vec<u8>,
) -> Result<(), ShellParseError> {
    let next = chars.next().ok_or(ShellParseError::TrailingBackslash)?;

    match next {
        // ---- simple escapes ------------------------------------------------
        'a' => output.push(0x07),
        'b' => output.push(0x08),
        'e' | 'E' => output.push(0x1B),
        'f' => output.push(0x0C),
        'n' => output.push(b'\n'),
        'r' => output.push(b'\r'),
        't' => output.push(b'\t'),
        'v' => output.push(0x0B),
        '\\' => output.push(b'\\'),
        '\'' => output.push(b'\''),
        '"' => output.push(b'"'),
        '$' => output.push(b'$'),
        '`' => output.push(b'`'),
        ' ' => output.push(b' '),

        // ---- line continuation ---------------------------------------------
        '\n' => { /* discard both backslash and newline */ }

        // ---- octal: \0[ooo] -----------------------------------------------
        // Capped at \0377 (255) like POSIX $'...' — digits that would
        // overflow a u8 are left unconsumed.
        '0' => {
            let mut value: u16 = 0;
            let mut count = 0u8;
            while count < 3 {
                match chars.peek() {
                    Some(&d) if ('0'..='7').contains(&d) => {
                        let next_value = value * 8 + (d as u16 - u16::from(b'0'));
                        if next_value > 255 {
                            break;
                        }
                        value = next_value;
                        chars.next();
                        count += 1;
                    }
                    _ => break,
                }
            }
            #[allow(clippy::cast_possible_truncation)] // guarded by the > 255 check above
            output.push(value as u8);
        }

        // ---- C-style hex: \xH[H] ------------------------------------------
        'x' => {
            let mut value: u8 = 0;
            let mut count = 0u8;
            for _ in 0..2 {
                if let Some(h) = chars.peek().and_then(|&c| hex_digit(c)) {
                    value = (value << 4) | h;
                    chars.next();
                    count += 1;
                } else {
                    break;
                }
            }
            if count == 0 {
                return Err(ShellParseError::InvalidHexEscape);
            }
            output.push(value);
        }

        // ---- Rust-style unicode: \u{H..H} ---------------------------------
        'u' => parse_unicode_braces(chars, output)?,

        // ---- fallback ------------------------------------------------------
        // POSIX: in double quotes, unknown \X is kept literally as \X
        other => {
            output.push(b'\\');
            push_char(output, other);
        }
    }

    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::indexing_slicing)]
mod tests {
    use super::*;

    // ---- basic splitting ---------------------------------------------------

    #[test]
    fn empty_input() {
        assert_eq!(shell_parse_line("").unwrap(), Vec::<OsString>::new());
    }

    #[test]
    fn whitespace_only() {
        assert_eq!(
            shell_parse_line("   \t\n  ").unwrap(),
            Vec::<OsString>::new()
        );
    }

    #[test]
    fn simple_words() {
        assert_eq!(
            shell_parse_line("hello world foo").unwrap(),
            vec!["hello", "world", "foo"],
        );
    }

    #[test]
    fn extra_whitespace() {
        assert_eq!(
            shell_parse_line("  hello   world  ").unwrap(),
            vec!["hello", "world"],
        );
    }

    // ---- single quotes -----------------------------------------------------

    #[test]
    fn single_quoted() {
        assert_eq!(
            shell_parse_line("'hello world' foo").unwrap(),
            vec!["hello world", "foo"],
        );
    }

    #[test]
    fn single_quoted_preserves_backslash() {
        assert_eq!(
            shell_parse_line(r"'hello\nworld'").unwrap(),
            vec![r"hello\nworld"]
        );
    }

    #[test]
    fn empty_single_quotes() {
        assert_eq!(shell_parse_line("'' foo").unwrap(), vec!["", "foo"]);
    }

    #[test]
    fn unmatched_single_quote() {
        assert_eq!(
            shell_parse_line("'hello"),
            Err(ShellParseError::UnmatchedSingleQuote),
        );
    }

    // ---- double quotes -----------------------------------------------------

    #[test]
    fn double_quoted() {
        assert_eq!(
            shell_parse_line(r#""hello world" foo"#).unwrap(),
            vec!["hello world", "foo"],
        );
    }

    #[test]
    fn double_quoted_keeps_c_escapes() {
        // As in bash: C escapes only work in $'...'.
        assert_eq!(
            shell_parse_line(r#""hello\nworld" "C:\Users\me""#).unwrap(),
            vec![r"hello\nworld", r"C:\Users\me"],
        );
    }

    #[test]
    fn double_quoted_escapes() {
        assert_eq!(
            shell_parse_line(r#""a\"b" "a\\b" "a\$b" "a\`b" "\'""#).unwrap(),
            vec!["a\"b", r"a\b", "a$b", "a`b", r"\'"],
        );
    }

    #[test]
    fn double_quoted_continuation() {
        assert_eq!(shell_parse_line("\"a\\\nb\"").unwrap(), vec!["ab"]);
    }

    #[test]
    fn double_quoted_trailing_backslash_is_unmatched() {
        assert_eq!(
            shell_parse_line(r#""abc\"#),
            Err(ShellParseError::UnmatchedDoubleQuote),
        );
    }

    // ---- ANSI-C quotes -----------------------------------------------------

    #[test]
    fn ansi_c_quoted() {
        assert_eq!(
            shell_parse_line(r"$'a\tb' x$'\n'y $'it\'s'").unwrap(),
            vec!["a\tb", "x\ny", "it's"],
        );
    }

    #[test]
    fn ansi_c_unknown_escape_preserved() {
        assert_eq!(shell_parse_line(r"$'\z'").unwrap(), vec![r"\z"]);
    }

    #[test]
    fn dollar_without_quote_is_literal() {
        assert_eq!(
            shell_parse_line(r#"$HOME a$ "$'x'" '$'"#).unwrap(),
            vec!["$HOME", "a$", "$'x'", "$"],
        );
    }

    #[test]
    fn unmatched_ansi_c_quote() {
        assert_eq!(
            shell_parse_line(r"$'abc"),
            Err(ShellParseError::UnmatchedSingleQuote),
        );
        assert_eq!(
            shell_parse_line(r"$'abc\"),
            Err(ShellParseError::TrailingBackslash),
        );
    }

    #[test]
    fn ansi_c_quote_marks_first_word() {
        assert!(first_quoted("$'ll'"));
    }

    #[test]
    fn double_quoted_unknown_escape_preserved() {
        // \z is not a known escape, so in double quotes it stays as \z
        assert_eq!(shell_parse_line(r#""\z""#).unwrap(), vec![r"\z"]);
    }

    #[test]
    fn empty_double_quotes() {
        assert_eq!(shell_parse_line(r#""""#).unwrap(), vec![""]);
    }

    #[test]
    fn unmatched_double_quote() {
        assert_eq!(
            shell_parse_line(r#""hello"#),
            Err(ShellParseError::UnmatchedDoubleQuote),
        );
    }

    // ---- unquoted backslash ------------------------------------------------

    #[test]
    fn backslash_space() {
        assert_eq!(
            shell_parse_line(r"hello\ world").unwrap(),
            vec!["hello world"]
        );
    }

    #[test]
    fn backslash_newline_continuation() {
        assert_eq!(
            shell_parse_line("hello\\\nworld").unwrap(),
            vec!["helloworld"]
        );
    }

    #[test]
    fn trailing_backslash() {
        assert_eq!(
            shell_parse_line("hello\\"),
            Err(ShellParseError::TrailingBackslash),
        );
    }

    #[test]
    fn unquoted_unknown_escape_strips_backslash() {
        // In unquoted context, \z becomes z
        assert_eq!(shell_parse_line(r"\z").unwrap(), vec!["z"]);
    }

    // ---- escape sequences --------------------------------------------------

    #[test]
    fn simple_escapes() {
        assert_eq!(shell_parse_line(r"$'\a'").unwrap(), vec!["\x07"]);
        assert_eq!(shell_parse_line(r"$'\b'").unwrap(), vec!["\x08"]);
        assert_eq!(shell_parse_line(r"$'\e'").unwrap(), vec!["\x1B"]);
        assert_eq!(shell_parse_line(r"$'\E'").unwrap(), vec!["\x1B"]);
        assert_eq!(shell_parse_line(r"$'\f'").unwrap(), vec!["\x0C"]);
        assert_eq!(shell_parse_line(r"$'\n'").unwrap(), vec!["\n"]);
        assert_eq!(shell_parse_line(r"$'\r'").unwrap(), vec!["\r"]);
        assert_eq!(shell_parse_line(r"$'\t'").unwrap(), vec!["\t"]);
        assert_eq!(shell_parse_line(r"$'\v'").unwrap(), vec!["\x0B"]);
        assert_eq!(shell_parse_line(r"\\").unwrap(), vec!["\\"]);
        assert_eq!(shell_parse_line(r"\'").unwrap(), vec!["'"]);
        assert_eq!(shell_parse_line(r#"\""#).unwrap(), vec!["\""]);
    }

    #[test]
    fn unquoted_backslash_is_literal() {
        assert_eq!(shell_parse_line(r"\version").unwrap(), vec!["version"]);
        assert_eq!(shell_parse_line(r"a\tb").unwrap(), vec!["atb"]);
        assert_eq!(
            shell_parse_line(r"\x41 \u{41} \0101").unwrap(),
            vec!["x41", "u{41}", "0101"]
        );
        assert_eq!(
            shell_parse_line(r"\$HOME \#x").unwrap(),
            vec!["$HOME", "#x"]
        );
        assert_eq!(shell_parse_line("\\é").unwrap(), vec!["é"]);
    }

    #[test]
    fn unquoted_trailing_backslash_is_an_error() {
        assert_eq!(
            shell_parse_line(r"abc\"),
            Err(ShellParseError::TrailingBackslash)
        );
    }

    #[test]
    fn escapes_work_in_ansi_c_quotes() {
        assert_eq!(
            shell_parse_line(r"$'a\tb' $'\version'").unwrap(),
            vec!["a\tb", "\x0Bersion"]
        );
    }

    #[test]
    fn octal_escape() {
        // \0101 = 'A' (65 decimal)
        assert_eq!(shell_parse_line(r"$'\0101'").unwrap(), vec!["A"]);
    }

    #[test]
    fn octal_max() {
        assert_eq!(
            shell_parse_line_bytes(r"$'\0377'").unwrap(),
            vec![vec![0xFF]],
        );
    }

    #[test]
    fn octal_overflow_stops_early() {
        // \0777: first two digits give \077 = 63 = '?', third '7' would
        // push to 511 which overflows u8, so it stays as literal text.
        assert_eq!(shell_parse_line(r"$'\0777'").unwrap(), vec!["?7"]);
    }

    #[test]
    fn octal_nul() {
        assert_eq!(shell_parse_line(r"$'\0'").unwrap(), vec!["\0"]);
    }

    // ---- hex escape --------------------------------------------------------

    #[test]
    fn hex_escape() {
        assert_eq!(shell_parse_line(r"$'\x41\x42\x43'").unwrap(), vec!["ABC"]);
    }

    #[test]
    fn hex_escape_single_digit() {
        assert_eq!(shell_parse_line(r"$'\xA'").unwrap(), vec!["\n"]); // 0x0A = newline
    }

    #[test]
    fn hex_escape_invalid() {
        assert_eq!(
            shell_parse_line(r"$'\xZZ'"),
            Err(ShellParseError::InvalidHexEscape),
        );
    }

    #[test]
    fn hex_escape_high_byte_in_split() {
        assert_eq!(
            shell_parse_line_bytes(r"$'\xFF'").unwrap(),
            vec![vec![0xFF]],
        );
    }

    // ---- hex escape via shell_parse_arg --------------------------------

    #[test]
    fn dq_hex_raw_byte() {
        assert_eq!(shell_parse_arg_bytes(r"\xFF").unwrap(), vec![0xFF],);
    }

    #[test]
    fn dq_hex_high_bytes() {
        assert_eq!(
            shell_parse_arg_bytes(r"\x80\xFE\xFF").unwrap(),
            vec![0x80, 0xFE, 0xFF],
        );
    }

    // ---- unicode escape ----------------------------------------------------

    #[test]
    fn unicode_escape_ascii() {
        assert_eq!(shell_parse_line(r"$'\u{41}'").unwrap(), vec!["A"]);
    }

    #[test]
    fn unicode_escape_emoji() {
        assert_eq!(shell_parse_line(r"$'\u{1f980}'").unwrap(), vec!["🦀"]);
    }

    #[test]
    fn unicode_escape_missing_brace() {
        assert_eq!(
            shell_parse_line(r"$'\u0041'"),
            Err(ShellParseError::InvalidUnicodeEscape),
        );
    }

    #[test]
    fn unicode_escape_empty_braces() {
        assert_eq!(
            shell_parse_line(r"$'\u{}'"),
            Err(ShellParseError::InvalidUnicodeEscape),
        );
    }

    #[test]
    fn unicode_escape_too_many_digits() {
        assert_eq!(
            shell_parse_line(r"$'\u{1234567}'"),
            Err(ShellParseError::InvalidUnicodeEscape),
        );
    }

    #[test]
    fn unicode_escape_invalid_code_point() {
        assert_eq!(
            shell_parse_line(r"$'\u{D800}'"),
            Err(ShellParseError::InvalidUnicodeCodePoint(0xD800)),
        );
    }

    // ---- comments ----------------------------------------------------------

    #[test]
    fn comment_at_start() {
        assert_eq!(
            shell_parse_line("# this is a comment").unwrap(),
            Vec::<OsString>::new()
        );
    }

    #[test]
    fn comment_after_words() {
        assert_eq!(
            shell_parse_line("hello world # comment").unwrap(),
            vec!["hello", "world"],
        );
    }

    #[test]
    fn hash_inside_word_is_not_comment() {
        assert_eq!(shell_parse_line("foo#bar").unwrap(), vec!["foo#bar"]);
    }

    #[test]
    fn hash_in_quotes_is_not_comment() {
        assert_eq!(
            shell_parse_line(r##""# not a comment""##).unwrap(),
            vec!["# not a comment"]
        );
    }

    // ---- shell_parse_arg ------------------------------------------------

    #[test]
    fn dq_parse_plain() {
        assert_eq!(shell_parse_arg("hello world").unwrap(), "hello world");
    }

    #[test]
    fn dq_parse_escapes() {
        assert_eq!(shell_parse_arg(r"hello\nworld").unwrap(), "hello\nworld");
    }

    #[test]
    fn dq_parse_hex() {
        assert_eq!(shell_parse_arg(r"\x41\x42\x43").unwrap(), "ABC");
    }

    #[test]
    fn dq_parse_unicode() {
        assert_eq!(shell_parse_arg(r"\u{1f980}").unwrap(), "🦀");
    }

    #[test]
    fn dq_parse_quotes_are_literal() {
        assert_eq!(
            shell_parse_arg(r#"hello "world""#).unwrap(),
            r#"hello "world""#,
        );
    }

    #[test]
    fn dq_parse_unknown_escape_preserved() {
        assert_eq!(shell_parse_arg(r"\z").unwrap(), r"\z");
    }

    #[test]
    fn dq_parse_empty() {
        assert_eq!(shell_parse_arg("").unwrap(), "");
    }

    #[test]
    fn dq_parse_trailing_backslash() {
        assert_eq!(
            shell_parse_arg("hello\\"),
            Err(ShellParseError::TrailingBackslash),
        );
    }

    // ---- mixed quoting -----------------------------------------------------

    #[test]
    fn adjacent_quotes_merge() {
        assert_eq!(
            shell_parse_line(r#"hel"lo wo"rld"#).unwrap(),
            vec!["hello world"]
        );
    }

    #[test]
    fn single_inside_double() {
        assert_eq!(
            shell_parse_line(r#""it's a test""#).unwrap(),
            vec!["it's a test"],
        );
    }

    #[test]
    fn double_inside_single() {
        assert_eq!(
            shell_parse_line(r#"'say "hello"'"#).unwrap(),
            vec![r#"say "hello""#],
        );
    }

    #[test]
    fn complex_mixed() {
        assert_eq!(
            shell_parse_line(r#"echo "hello 'world'" foo\ bar 'baz "qux"'"#).unwrap(),
            vec!["echo", "hello 'world'", "foo bar", r#"baz "qux""#],
        );
    }

    #[test]
    fn deeply_nested_quoting() {
        // "a'b\"c'd"e — double-quoted region containing singles and escaped double,
        // then unquoted text appended to the same word
        assert_eq!(
            shell_parse_line(r#""a'b\"c'd"e"#).unwrap(),
            vec!["a'b\"c'de"],
        );
    }

    #[test]
    fn shell_parse_arg_empty_input() {
        assert_eq!(shell_parse_arg("").unwrap(), OsString::from(""));
    }

    #[test]
    fn shell_parse_arg_only_escapes() {
        assert_eq!(shell_parse_arg(r"\n\t\r").unwrap(), "\n\t\r");
    }

    #[test]
    fn max_length_octal() {
        assert_eq!(shell_parse_arg_bytes(r"\0377").unwrap(), vec![0xFF],);
    }

    #[test]
    fn max_length_hex() {
        assert_eq!(shell_parse_arg_bytes(r"\xFF").unwrap(), vec![0xFF],);
    }

    #[test]
    fn max_length_unicode() {
        // \u{10FFFF} is the maximum valid Unicode code point
        assert_eq!(
            shell_parse_line(r"$'\u{10FFFF}'").unwrap(),
            vec!["\u{10FFFF}"],
        );
    }

    #[test]
    fn octal_overflow_all_digits() {
        // \0400 would be 256, which overflows u8. Only \040 (32, space) is
        // consumed; the trailing '0' is literal.
        assert_eq!(shell_parse_line(r"$'\0400'").unwrap(), vec![" 0"]);
    }

    #[test]
    fn multiline_continuation() {
        assert_eq!(
            shell_parse_line("hello\\\nworld").unwrap(),
            vec!["helloworld"],
        );
    }

    #[test]
    fn multiline_continuation_with_whitespace() {
        assert_eq!(
            shell_parse_line("one\\\n  two three").unwrap(),
            vec!["one", "two", "three"],
        );
    }

    #[test]
    fn long_input_string() {
        let long_word = "a".repeat(100_000);
        let result = shell_parse_line(&long_word).unwrap();
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].len(), 100_000);
    }

    #[test]
    fn long_input_many_words() {
        let input = "word ".repeat(10_000);
        let result = shell_parse_line(input.trim_end()).unwrap();
        assert_eq!(result.len(), 10_000);
    }

    // ---- OsString conversion path (non-UTF-8 bytes) -------------------------
    //
    // Unix keeps raw bytes in an OsString as they are. Windows can only hold
    // valid Unicode text there, so the same input is an InvalidUtf8 error.

    #[cfg(unix)]
    #[test]
    fn shell_parse_arg_high_byte_produces_valid_os_string() {
        use std::os::unix::ffi::OsStrExt;
        let os = shell_parse_arg(r"\xFF").unwrap();
        assert_eq!(os.as_os_str().as_bytes(), &[0xFF]);
    }

    #[cfg(unix)]
    #[test]
    fn shell_parse_arg_mixed_utf8_and_raw_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let os = shell_parse_arg(r"hello\x80world").unwrap();
        assert_eq!(os.as_os_str().as_bytes(), b"hello\x80world");
    }

    #[cfg(unix)]
    #[test]
    fn shell_parse_line_high_byte_word() {
        use std::os::unix::ffi::OsStrExt;
        let words = shell_parse_line(r"$'\xFF' $'\xFE'").unwrap();
        assert_eq!(words.len(), 2);
        assert_eq!(words[0].as_os_str().as_bytes(), &[0xFF]);
        assert_eq!(words[1].as_os_str().as_bytes(), &[0xFE]);
    }

    #[cfg(windows)]
    #[test]
    fn shell_parse_arg_high_byte_is_invalid_on_windows() {
        assert_eq!(shell_parse_arg(r"\xFF"), Err(ShellParseError::InvalidUtf8));
    }

    #[cfg(windows)]
    #[test]
    fn shell_parse_arg_mixed_utf8_and_raw_bytes_is_invalid_on_windows() {
        assert_eq!(
            shell_parse_arg(r"hello\x80world"),
            Err(ShellParseError::InvalidUtf8)
        );
    }

    #[cfg(windows)]
    #[test]
    fn shell_parse_line_high_byte_word_is_invalid_on_windows() {
        assert_eq!(
            shell_parse_line(r"$'\xFF' $'\xFE'"),
            Err(ShellParseError::InvalidUtf8)
        );
    }

    #[test]
    fn shell_parse_arg_nul_byte() {
        // NUL is valid UTF-8, so this works on every platform.
        assert_eq!(shell_parse_arg(r"\x00").unwrap(), OsString::from("\0"));
    }

    // ---- parse_command_line ------------------------------------------------

    fn first_quoted(line: &str) -> bool {
        parse_command_line(line, Quoting::Posix)
            .unwrap()
            .first_word_quoted
    }

    #[test]
    fn command_line_words_match_shell_parse_line() {
        for line in ["ll 'a b' c", r#""x" \y"#, "", "  # comment", "l\\\nl"] {
            assert_eq!(
                parse_command_line(line, Quoting::Posix).unwrap().words,
                shell_parse_line(line).unwrap(),
                "{line:?}"
            );
        }
    }

    #[test]
    fn command_line_plain_first_word_is_not_quoted() {
        assert!(!first_quoted("ll"));
        assert!(!first_quoted("ll 'x' \"y\" \\z"));
        assert!(!first_quoted(""));
        assert!(!first_quoted("# just a comment"));
    }

    #[test]
    fn command_line_any_quoting_marks_first_word() {
        for line in [
            "'ll'", "\"ll\"", r"\ll", "l'l'", "l\"l\" x", "'' x", r"l\ l",
        ] {
            assert!(first_quoted(line), "{line:?}");
        }
    }

    #[test]
    fn command_line_continuation_is_not_quoting() {
        let line = parse_command_line("l\\\nl x", Quoting::Posix).unwrap();
        assert_eq!(line.words, ["ll", "x"]);
        assert!(!line.first_word_quoted);
    }

    #[test]
    fn command_line_reports_errors() {
        assert_eq!(
            parse_command_line("'oops", Quoting::Posix),
            Err(ShellParseError::UnmatchedSingleQuote)
        );
    }

    // ---- PowerShell rules --------------------------------------------------

    fn ps(line: &str) -> Vec<OsString> {
        Quoting::PowerShell.split(line).unwrap()
    }

    fn ps_err(line: &str) -> ShellParseError {
        Quoting::PowerShell.split(line).unwrap_err()
    }

    #[test]
    fn ps_backslash_is_ordinary() {
        assert_eq!(
            ps(r#"cd C:\Users\me "C:\Program Files" 'a\nb' \"#),
            vec!["cd", r"C:\Users\me", r"C:\Program Files", r"a\nb", "\\"],
        );
    }

    #[test]
    fn ps_single_quotes() {
        assert_eq!(
            ps("'it''s' '' 'a`tb' 'x\"y'"),
            vec!["it's", "", "a`tb", "x\"y"]
        );
        assert_eq!(ps_err("'abc"), ShellParseError::UnmatchedSingleQuote);
        assert_eq!(ps_err("'abc''"), ShellParseError::UnmatchedSingleQuote);
    }

    #[test]
    fn ps_double_quotes() {
        assert_eq!(
            ps(r#""a b" "say ""hi""" "a`"b" "it's" """#),
            vec!["a b", "say \"hi\"", "a\"b", "it's", ""],
        );
        assert_eq!(ps_err(r#""abc"#), ShellParseError::UnmatchedDoubleQuote);
        assert_eq!(ps_err(r#""abc`""#), ShellParseError::UnmatchedDoubleQuote);
    }

    #[test]
    fn ps_backtick_escapes() {
        let line = "\"`0`a`b`e`f`n`r`t`v\" a`tb";
        assert_eq!(ps(line), vec!["\0\x07\x08\x1B\x0C\n\r\t\x0B", "a\tb"]);
    }

    #[test]
    fn ps_unknown_backtick_escape_is_literal() {
        assert_eq!(
            ps("`q a` b `` `' `$x `#x `u"),
            vec!["q", "a b", "`", "'", "$x", "#x", "u"]
        );
    }

    #[test]
    fn ps_unicode_escape() {
        assert_eq!(ps("`u{41} \"`u{1f980}\""), vec!["A", "🦀"]);
        assert_eq!(ps_err("`u{}"), ShellParseError::InvalidUnicodeEscape);
        assert_eq!(ps_err("`u{1234567}"), ShellParseError::InvalidUnicodeEscape);
        assert_eq!(
            ps_err("`u{D800}"),
            ShellParseError::InvalidUnicodeCodePoint(0xD800)
        );
    }

    #[test]
    fn ps_trailing_backtick() {
        assert_eq!(ps_err("abc`"), ShellParseError::TrailingBacktick);
        assert_eq!(ps_err("\"abc`"), ShellParseError::TrailingBacktick);
    }

    #[test]
    fn ps_line_continuation() {
        assert_eq!(ps("one`\ntwo"), vec!["onetwo"]);
        assert_eq!(ps("one `\n two"), vec!["one", "two"]);
        // Inside double quotes the newline is kept.
        assert_eq!(ps("\"a`\nb\""), vec!["a\nb"]);
    }

    #[test]
    fn ps_comments_and_joined_parts() {
        assert_eq!(ps("a 'b'c\"d\" # rest"), vec!["a", "bcd"]);
        assert_eq!(ps("a#b '#'"), vec!["a#b", "#"]);
    }

    #[test]
    fn ps_dollar_quote_is_not_special() {
        assert_eq!(ps(r"$'a\tb'"), vec![r"$a\tb"]);
    }

    #[test]
    fn ps_first_word_quoted() {
        let quoted = |line| {
            parse_command_line(line, Quoting::PowerShell)
                .unwrap()
                .first_word_quoted
        };
        for line in ["'ll'", "\"ll\"", "`ll", "l`l", "l'l'"] {
            assert!(quoted(line), "{line:?}");
        }
        for line in [r"\ll", "ll 'x'", "l`\nl"] {
            assert!(!quoted(line), "{line:?}");
        }
    }

    // ---- Quoting -----------------------------------------------------------

    #[test]
    fn quoting_native_and_names() {
        let expected = if cfg!(windows) {
            Quoting::PowerShell
        } else {
            Quoting::Posix
        };
        assert_eq!(Quoting::native(), expected);
        assert_eq!(Quoting::default(), expected);
        assert_eq!(Quoting::Posix.name(), "posix");
        assert_eq!(Quoting::PowerShell.name(), "powershell");
    }

    #[test]
    fn posix_split_matches_shell_parse_line() {
        for line in ["a 'b c' \"d\\\"\" $'\\t'", r"x\ y"] {
            assert_eq!(
                Quoting::Posix.split(line).unwrap(),
                shell_parse_line(line).unwrap()
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn ps_split_high_byte_is_invalid_on_windows() {
        // PowerShell rules can't make non-UTF-8 bytes; NUL is fine.
        assert_eq!(
            Quoting::PowerShell.split_bytes("`0").unwrap(),
            vec![vec![0]]
        );
    }
}
