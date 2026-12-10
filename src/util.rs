// TODO: use log!() in shell-less fallbacks for die/warn/info macros
// TODO: Enrich log!() output with env!("CARGO_PKG_NAME") / env!("CARGO_PKG_VERSION") /
//       file!() / line!() / column!()

use tracing_subscriber::{
    filter::{Directive, EnvFilter, LevelFilter},
    prelude::*,
    registry::Registry,
};

use std::backtrace::{Backtrace, BacktraceStatus};
use std::path::Path;

use crate::ShellError;

/// Return the basename of the running binary.
///
/// Tries `argv[0]` first, then [`std::env::current_exe`], and falls back to
/// the provided string if neither yields a usable name. Nothing is cached:
/// each call looks again and honours its own `fallback`.
pub fn get_cmd_basename(fallback: impl Into<String>) -> String {
    basename_from(
        std::env::args_os().next().as_deref().map(Path::new),
        std::env::current_exe().ok().as_deref(),
        fallback,
    )
}

/// The logic behind [`get_cmd_basename`], with `argv[0]` and the executable
/// path passed in so tests can supply them.
fn basename_from(arg0: Option<&Path>, exe: Option<&Path>, fallback: impl Into<String>) -> String {
    [arg0, exe]
        .into_iter()
        .flatten()
        .find_map(Path::file_name)
        .map_or_else(
            || fallback.into(),
            |name| strip_exe_suffix(&name.to_string_lossy()).to_owned(),
        )
}

/// Drop the platform's executable suffix (`.exe` on Windows, any case), so
/// the shell is called `mytool` everywhere, not `mytool.exe` on Windows.
fn strip_exe_suffix(name: &str) -> &str {
    let suffix = std::env::consts::EXE_SUFFIX;
    if suffix.is_empty() || name.len() <= suffix.len() {
        return name;
    }
    let split = name.len() - suffix.len();
    match (name.get(..split), name.get(split..)) {
        (Some(stem), Some(tail)) if tail.eq_ignore_ascii_case(suffix) => stem,
        _ => name,
    }
}

/// Convenience wrapper around [`get_cmd_basename`] that uses
/// `CARGO_PKG_NAME` as the fallback.
#[must_use]
pub fn get_cmd_fallback() -> String {
    get_cmd_basename(env!("CARGO_PKG_NAME"))
}

/// Stop with a fatal error: returns [`ShellError::Fatal`](crate::ShellError::Fatal)
/// from a handler, which ends the shell (also the interactive prompt).
///
/// Accepts the same format arguments as [`format!`]. The message is printed
/// once, as `<name>: <message>`, by [`Shell::run_main`](crate::Shell::run_main);
/// `die!` itself only logs it at debug level.
#[macro_export]
macro_rules! die {
    ($fmt:literal, $($arg:tt)*) => {{
        let msg = format!($fmt, $($arg)*);
        tracing::debug!("fatal: {}", msg);
        return Err($crate::ShellError::Fatal(msg.into()))
    }};

    ($msg:literal) => {{
        let msg = format!("{}", $msg);
        tracing::debug!("fatal: {}", msg);
        return Err($crate::ShellError::Fatal(msg))
    }};

    () => {{
        tracing::debug!("fatal: exiting");
        return Err($crate::ShellError::Fatal("Exiting".into()))
    }};
}

/// Simple English pluralisation helper.
///
/// - `pluralize!("item", count)` — appends "s" when `count != 1`.
/// - `pluralize!("child", "children", count)` — uses explicit singular/plural forms.
#[macro_export]
macro_rules! pluralize {
    // Case 1: Word and Count (Simple "s" suffix)
    ($word:expr, $count:expr) => {
        if $count == 1 {
            $word.to_string()
        } else {
            format!("{}s", $word)
        }
    };

    // Case 2: Singular, Plural, and Count (Explicit forms)
    ($singular:expr, $plural:expr, $count:expr) => {
        if $count == 1 {
            $singular.to_string()
        } else {
            $plural.to_string()
        }
    };
}

/// Sanitize an arbitrary string into a valid, uppercase environment variable
/// name using only `[A-Z0-9_]`.
///
/// - Leading non-alphabetic characters are skipped (env var names must start
///   with a letter).
/// - Remaining alphanumeric characters are uppercased.
/// - Any run of non-alphanumeric characters is collapsed into a single `_`.
/// - A trailing `_` is stripped.
/// - Returns an empty string if the input contains no alphabetic characters.
pub fn make_env_ident<T: AsRef<str>>(input: T) -> String {
    let s = input.as_ref();
    let mut result = String::with_capacity(s.len());
    let mut last_was_underscore = false;

    for c in s.chars() {
        if result.is_empty() {
            // First character MUST be alphabetic
            if c.is_alphabetic() {
                result.extend(c.to_uppercase());
            }
            // If it's a digit or symbol while result is empty, we just skip it
        } else if c.is_alphanumeric() {
            result.extend(c.to_uppercase());
            last_was_underscore = false;
        } else if !last_was_underscore {
            result.push('_');
            last_was_underscore = true;
        }
    }

    // Clean up trailing underscores
    if result.ends_with('_') {
        result.pop();
    }

    result
}

/// Work out `(is_verbose, level_filter)` from the `-q` flag and `-v` count.
///
/// Quiet wins over verbose: it logs errors only and is never verbose.
const fn log_levels(quiet: bool, verbose: u8) -> (bool, LevelFilter) {
    if quiet {
        return (false, LevelFilter::ERROR);
    }
    let level_filter = match verbose {
        0 => LevelFilter::WARN,
        1 => LevelFilter::INFO,
        2 => LevelFilter::DEBUG,
        _ => LevelFilter::TRACE,
    };
    (verbose > 0, level_filter)
}

/// Log a panic as an error-level `tracing` event: its message, where it
/// happened and, when `RUST_BACKTRACE` asks for one, a backtrace.
///
/// Does the job of the `tracing-panic` crate, which turned on `tracing`'s
/// default features and with them `tracing-attributes` (see #57).
fn log_panic(info: &std::panic::PanicHookInfo<'_>) {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
    let location = info.location().map(ToString::to_string);
    let backtrace = Backtrace::capture();
    let note = (backtrace.status() == BacktraceStatus::Disabled)
        .then_some("run with RUST_BACKTRACE=1 environment variable to display a backtrace");
    tracing::error!(
        panic.payload = message,
        panic.location = location,
        panic.backtrace = tracing::field::display(&backtrace),
        panic.note = note,
        "A panic occurred",
    );
}

/// Initialise the global tracing/logging subscriber.
///
/// Sets up a compact stderr logger and installs a panic hook that logs panics.  When the
/// `tracing-log` feature is enabled, also bridges the `log` crate to `tracing` so that libraries
/// using `log::*` macros are captured.
///
/// Returns `(is_verbose, level_filter)` on success.
///
/// # Errors
///
/// Returns [`ShellError::Internal`] if a log tracer or tracing subscriber
/// is already set.
pub fn init_tracing<T: AsRef<str>>(
    name: T,
    quiet: bool,
    verbose: u8,
) -> Result<(bool, LevelFilter), ShellError> {
    let (is_verbose, level_filter) = log_levels(quiet, verbose);

    // Bridge log crate macros to tracing (for library code that uses log::*)
    #[cfg(feature = "tracing-log")]
    tracing_log::LogTracer::init()
        .map_err(|e| ShellError::Internal(format!("failed to set log tracer: {e}")))?;

    let registry = Registry::default();

    let log_env_name = format!("{}_LOG", make_env_ident(name));

    let rustyline_directive: Directive = "rustyline=warn"
        .parse()
        .map_err(|e| ShellError::Internal(format!("failed to parse rustyline directive: {e}")))?;

    let env_filter = EnvFilter::builder()
        .with_default_directive(level_filter.into())
        .with_env_var(log_env_name)
        .from_env_lossy()
        .add_directive(rustyline_directive);

    let subscriber = registry.with(env_filter).with(
        tracing_subscriber::fmt::layer()
            .with_writer(std::io::stderr)
            .compact(),
    );

    tracing::subscriber::set_global_default(subscriber).map_err(|e| {
        ShellError::Internal(format!("failed to set default tracing subscriber: {e}"))
    })?;

    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log_panic(info);
        prev_hook(info); // daisy-chain to old panic hook
    }));

    Ok((is_verbose, level_filter))
}

#[cfg(test)]
// Tests may unwrap, and the log_panic tests must panic on purpose.
#[allow(clippy::all, clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;

    // -- strip_exe_suffix ----------------------------------------------------

    #[test]
    fn strip_exe_suffix_removes_platform_suffix() {
        let suffix = std::env::consts::EXE_SUFFIX;
        assert_eq!(strip_exe_suffix(&format!("mytool{suffix}")), "mytool");
        assert_eq!(strip_exe_suffix("my.tool"), "my.tool");
        assert_eq!(strip_exe_suffix(""), "");
    }

    #[test]
    #[cfg(windows)]
    fn strip_exe_suffix_on_windows() {
        assert_eq!(strip_exe_suffix("esh.exe"), "esh");
        assert_eq!(strip_exe_suffix("ESH.EXE"), "ESH");
        assert_eq!(strip_exe_suffix(".exe"), ".exe");
    }

    // -- pluralize! --------------------------------------------------------

    #[test]
    fn pluralize_simple_singular() {
        assert_eq!(pluralize!("item", 1), "item");
    }

    #[test]
    fn pluralize_simple_zero() {
        assert_eq!(pluralize!("item", 0), "items");
    }

    #[test]
    fn pluralize_simple_many() {
        assert_eq!(pluralize!("item", 5), "items");
    }

    #[test]
    fn pluralize_explicit_singular() {
        assert_eq!(pluralize!("child", "children", 1), "child");
    }

    #[test]
    fn pluralize_explicit_zero() {
        assert_eq!(pluralize!("child", "children", 0), "children");
    }

    #[test]
    fn pluralize_explicit_many() {
        assert_eq!(pluralize!("child", "children", 42), "children");
    }

    #[test]
    fn pluralize_with_variable() {
        let n = 1;
        assert_eq!(pluralize!("file", n), "file");
        let n = 2;
        assert_eq!(pluralize!("file", n), "files");
    }

    #[test]
    fn pluralize_with_expression() {
        let v = [1, 2, 3];
        assert_eq!(pluralize!("element", v.len()), "elements");
    }

    #[test]
    fn pluralize_explicit_with_variable() {
        for (n, expected) in [(0, "mice"), (1, "mouse"), (2, "mice")] {
            assert_eq!(pluralize!("mouse", "mice", n), expected);
        }
    }

    // -- get_cmd_basename / get_cmd_fallback --------------------------------

    #[test]
    fn get_cmd_basename_returns_nonempty() {
        let name = get_cmd_basename("test-fallback");
        assert_ne!(name, "");
    }

    #[test]
    fn basename_from_prefers_argv0() {
        let name = basename_from(
            Some(Path::new("/usr/bin/mytool")),
            Some(Path::new("/x/other")),
            "fb",
        );
        assert_eq!(name, "mytool");
    }

    #[test]
    fn basename_from_uses_exe_without_argv0() {
        assert_eq!(
            basename_from(None, Some(Path::new("/x/other")), "fb"),
            "other"
        );
        // argv[0] without a file name (e.g. "/" or "..") also falls through.
        assert_eq!(
            basename_from(Some(Path::new("/")), Some(Path::new("/x/other")), "fb"),
            "other"
        );
    }

    #[test]
    fn basename_from_honours_each_fallback() {
        assert_eq!(basename_from(None, None, "fb1"), "fb1");
        assert_eq!(basename_from(None, None, "fb2"), "fb2");
    }

    #[test]
    fn get_cmd_fallback_returns_nonempty() {
        let name = get_cmd_fallback();
        assert_ne!(name, "");
    }

    #[test]
    fn get_cmd_fallback_same_as_basename() {
        assert_eq!(get_cmd_basename("anything"), get_cmd_fallback());
    }

    // -- make_env_ident ----------------------------------------------------

    #[test]
    fn env_ident_simple_name() {
        assert_eq!(make_env_ident("myapp"), "MYAPP");
    }

    #[test]
    fn env_ident_with_hyphens() {
        assert_eq!(make_env_ident("my-cool-app"), "MY_COOL_APP");
    }

    #[test]
    fn env_ident_with_mixed_case() {
        assert_eq!(make_env_ident("MyApp"), "MYAPP");
    }

    #[test]
    fn env_ident_leading_digits_skipped() {
        assert_eq!(make_env_ident("123app"), "APP");
    }

    #[test]
    fn env_ident_leading_symbols_skipped() {
        assert_eq!(make_env_ident("--app"), "APP");
    }

    #[test]
    fn env_ident_digits_after_alpha_kept() {
        assert_eq!(make_env_ident("app2go"), "APP2GO");
    }

    #[test]
    fn env_ident_consecutive_separators_collapsed() {
        assert_eq!(make_env_ident("a--b__c..d"), "A_B_C_D");
    }

    #[test]
    fn env_ident_trailing_separator_stripped() {
        assert_eq!(make_env_ident("app-"), "APP");
    }

    #[test]
    fn env_ident_empty_input() {
        assert_eq!(make_env_ident(""), "");
    }

    #[test]
    fn env_ident_all_symbols() {
        assert_eq!(make_env_ident("---!!!---"), "");
    }

    #[test]
    fn env_ident_single_char() {
        assert_eq!(make_env_ident("x"), "X");
    }

    #[test]
    fn env_ident_unicode_letters() {
        assert_eq!(make_env_ident("café"), "CAFÉ");
    }

    #[test]
    fn env_ident_spaces_become_underscores() {
        assert_eq!(make_env_ident("my app name"), "MY_APP_NAME");
    }

    #[test]
    fn env_ident_accepts_str_ref() {
        let s = String::from("hello");
        assert_eq!(make_env_ident(&s), "HELLO");
    }

    // -- init_tracing level selection --------------------------------------
    //
    // init_tracing sets a global subscriber, so it can only succeed once per
    // process. The shell tests already exercise the success path. Here we
    // verify that a second call returns an error.

    #[test]
    fn init_tracing_second_call_fails() {
        // First call may or may not have happened in another test.
        // Either way, by the end of this test at least one call succeeded.
        let first = init_tracing("util-test", false, 0);
        let second = init_tracing("util-test2", false, 0);
        // At least one must have failed (global subscriber already set),
        // unless the first call in this process was ours.
        assert!(
            first.is_err() || second.is_err(),
            "global subscriber can only be set once"
        );
    }

    // init_tracing can only succeed once per process, so the level
    // computation is tested through log_levels directly.
    #[test]
    fn log_levels_quiet_overrides_verbose() {
        assert_eq!(log_levels(true, 0), (false, LevelFilter::ERROR));
        assert_eq!(log_levels(true, 3), (false, LevelFilter::ERROR));
    }

    #[test]
    fn log_levels_by_verbosity() {
        assert_eq!(log_levels(false, 0), (false, LevelFilter::WARN));
        assert_eq!(log_levels(false, 1), (true, LevelFilter::INFO));
        assert_eq!(log_levels(false, 2), (true, LevelFilter::DEBUG));
        assert_eq!(log_levels(false, 3), (true, LevelFilter::TRACE));
        assert_eq!(log_levels(false, u8::MAX), (true, LevelFilter::TRACE));
    }

    // -- log_panic -----------------------------------------------------------

    /// A writer that keeps what the subscriber logs, for the test to read.
    #[derive(Clone, Default)]
    struct Captured(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

    impl std::io::Write for Captured {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// Run `f`, which panics, with `log_panic` as the hook and a subscriber
    /// that logs to a buffer; return what was logged. Each test runs in its
    /// own process under nextest, so changing the global hook is safe.
    fn logged_panic(f: impl FnOnce() + std::panic::UnwindSafe) -> String {
        let out = Captured::default();
        let writer = out.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_writer(move || writer.clone())
            .with_ansi(false)
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(log_panic));
        let _ = std::panic::catch_unwind(f);
        std::panic::set_hook(prev);
        let bytes = out.0.lock().unwrap().clone();
        String::from_utf8(bytes).unwrap()
    }

    #[test]
    fn log_panic_logs_message_and_location() {
        let logs = logged_panic(|| std::panic::panic_any("static panic message"));
        assert!(logs.contains("ERROR"), "{logs}");
        assert!(logs.contains("A panic occurred"), "{logs}");
        assert!(logs.contains("static panic message"), "{logs}");
        assert!(logs.contains("util.rs"), "{logs}");
    }

    #[test]
    fn log_panic_logs_formatted_message() {
        let n = 42;
        let logs = logged_panic(move || panic!("formatted {n}"));
        assert!(logs.contains("formatted 42"), "{logs}");
    }

    #[test]
    fn log_panic_mentions_backtrace() {
        // Either a backtrace or the note on how to get one.
        let logs = logged_panic(|| std::panic::panic_any("bt"));
        assert!(logs.contains("backtrace"), "{logs}");
    }
}
