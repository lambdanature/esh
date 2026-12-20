//! The built-in `ls` command: list a VFS folder, with `-l` for details and
//! `-a` for hidden entries.

use std::ffi::OsStr;
use std::io;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use clap::Args;

use crate::embed::OutputKind;
use crate::shell::{HandlerResult, Shell, ShellError, HANDLER_SUCCESS};
use crate::vfs::FileKind;
use crate::PathStyle;

#[derive(Args)]
pub struct LsArgs {
    /// Show the kind, size and last change time of each entry
    #[arg(short = 'l')]
    long: bool,

    /// Also show entries whose names start with `.`
    #[arg(short = 'a')]
    all: bool,

    /// The folder or file to list
    #[arg(value_name = "PATH")]
    path: Option<String>,
}

/// One line of `ls` output, before it is formatted.
struct Row {
    kind: FileKind,
    len: Option<u64>,
    modified: Option<SystemTime>,
    name: String,
}

/// Run `ls` with the public [`Shell`] methods only.
pub fn run(sh: &dyn Shell, args: &LsArgs) -> HandlerResult {
    let input = args.path.as_deref().unwrap_or("");
    let path = sh.resolve_path(input)?;
    let style = sh.path_style();
    let mut rows = Vec::new();
    sh.with_vfs(&mut |fs| {
        let meta = fs.metadata(&path)?;
        if !meta.is_dir() {
            rows.push(Row {
                kind: meta.kind,
                len: meta.len,
                modified: meta.modified,
                name: input.to_string(),
            });
            return Ok(());
        }
        let mut entries = fs.read_dir(&path)?;
        entries.retain(|e| args.all || !is_hidden(&e.name));
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        rows = entries
            .iter()
            .map(|e| {
                // Without -l the size and time aren't shown; don't ask for them.
                let meta = if args.long {
                    fs.metadata(&path.join(&e.name)).ok()
                } else {
                    None
                };
                let mut name = e.name.to_string_lossy().into_owned();
                if e.kind == FileKind::Dir {
                    name.push(style.separator());
                }
                Row {
                    kind: e.kind,
                    len: meta.as_ref().and_then(|m| m.len),
                    modified: meta.and_then(|m| m.modified),
                    name,
                }
            })
            .collect();
        Ok(())
    })
    .map_err(|e| at_path(e, style, &path))?;
    let mut text = String::new();
    for line in render(&rows, args.long) {
        text.push_str(&line);
        text.push('\n');
    }
    sh.write_output(OutputKind::Normal, text.as_bytes())?;
    HANDLER_SUCCESS
}

/// Put the path, as the user sees it, in front of an I/O error.
pub fn at_path(err: ShellError, style: PathStyle, path: &Path) -> ShellError {
    match err {
        ShellError::Io(e) => ShellError::Io(io::Error::new(
            e.kind(),
            format!("{}: {e}", style.display(path)),
        )),
        other => other,
    }
}

/// Whether `ls` hides this name without `-a`.
fn is_hidden(name: &OsStr) -> bool {
    name.as_encoded_bytes().first() == Some(&b'.')
}

/// The letter `ls -l` shows for a kind of entry.
const fn kind_letter(kind: FileKind) -> char {
    match kind {
        FileKind::Dir => 'd',
        FileKind::File => '-',
        FileKind::Symlink => 'l',
        FileKind::Other => '?',
    }
}

/// The width of a formatted time, for the `-` shown when there is none.
const TIME_WIDTH: usize = "YYYY-MM-DD HH:MM".len();

/// The output lines: names only, or with `long` the kind, size, time and
/// name, with sizes lined up.
fn render(rows: &[Row], long: bool) -> Vec<String> {
    if !long {
        return rows.iter().map(|r| r.name.clone()).collect();
    }
    let sizes: Vec<String> = rows
        .iter()
        .map(|r| r.len.map_or_else(|| "-".to_string(), |n| n.to_string()))
        .collect();
    let width = sizes.iter().map(String::len).max().unwrap_or(0);
    rows.iter()
        .zip(sizes)
        .map(|(r, size)| {
            let time = r.modified.map_or_else(|| "-".to_string(), format_time);
            format!(
                "{} {size:>width$} {time:<TIME_WIDTH$} {}",
                kind_letter(r.kind),
                r.name
            )
        })
        .collect()
}

/// A time as `YYYY-MM-DD HH:MM`: local time with the `local-time` feature,
/// UTC without it (or if the local time zone can't be used).
fn format_time(t: SystemTime) -> String {
    #[cfg(feature = "local-time")]
    if let Some(s) = local_time(t) {
        return s;
    }
    utc_time(t)
}

#[cfg(feature = "local-time")]
fn local_time(t: SystemTime) -> Option<String> {
    let ts = jiff::Timestamp::try_from(t).ok()?;
    let zoned = jiff::ZonedDateTime::new(ts, jiff::tz::TimeZone::system());
    Some(zoned.strftime("%Y-%m-%d %H:%M").to_string())
}

/// `t` in UTC as `YYYY-MM-DD HH:MM`, without a date library.
fn utc_time(t: SystemTime) -> String {
    let secs = match t.duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_secs()).unwrap_or(i64::MAX),
        Err(e) => {
            // Before 1970: round down to the whole second.
            let d = e.duration();
            let whole = i64::try_from(d.as_secs()).unwrap_or(i64::MAX);
            0_i64
                .saturating_sub(whole)
                .saturating_sub(i64::from(d.subsec_nanos() > 0))
        }
    };
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let rem = secs.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        rem / 3600,
        rem % 3600 / 60
    )
}

/// Year, month and day of the day `days` after 1970-01-01, in the
/// proleptic Gregorian calendar (Howard Hinnant's `civil_from_days`).
const fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    (y, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn at(secs: i64) -> SystemTime {
        if secs >= 0 {
            UNIX_EPOCH + Duration::from_secs(secs.unsigned_abs())
        } else {
            UNIX_EPOCH - Duration::from_secs(secs.unsigned_abs())
        }
    }

    #[test]
    fn utc_times() {
        assert_eq!(utc_time(at(0)), "1970-01-01 00:00");
        assert_eq!(utc_time(at(951_868_800)), "2000-03-01 00:00");
        assert_eq!(utc_time(at(1_709_210_040)), "2024-02-29 12:34");
        assert_eq!(utc_time(at(1_700_000_000)), "2023-11-14 22:13");
        assert_eq!(utc_time(at(-1)), "1969-12-31 23:59");
        assert_eq!(utc_time(at(-86_400 * 365)), "1969-01-01 00:00");
    }

    #[test]
    fn utc_time_before_1970_rounds_down() {
        let t = UNIX_EPOCH - Duration::from_millis(500);
        assert_eq!(utc_time(t), "1969-12-31 23:59");
    }

    #[test]
    fn times_have_a_fixed_width() {
        assert_eq!(format_time(at(1_700_000_000)).len(), TIME_WIDTH);
    }

    #[test]
    fn hidden_names_start_with_a_dot() {
        assert!(is_hidden(OsStr::new(".git")));
        assert!(!is_hidden(OsStr::new("a.txt")));
        assert!(!is_hidden(OsStr::new("")));
    }

    fn row(kind: FileKind, len: Option<u64>, modified: Option<SystemTime>, name: &str) -> Row {
        Row {
            kind,
            len,
            modified,
            name: name.to_string(),
        }
    }

    #[test]
    fn short_output_is_names() {
        let rows = [
            row(FileKind::File, Some(5), None, "a"),
            row(FileKind::Dir, None, None, "d/"),
        ];
        assert_eq!(render(&rows, false), ["a", "d/"]);
    }

    #[test]
    fn long_output_lines_up_and_fills_gaps() {
        let t = at(0);
        let rows = [
            row(FileKind::File, Some(5), Some(t), "a"),
            row(FileKind::Dir, Some(4096), Some(t), "d/"),
            row(FileKind::Symlink, None, None, "l"),
            row(FileKind::Other, Some(0), Some(t), "o"),
        ];
        let time = format_time(t);
        assert_eq!(
            render(&rows, true),
            [
                format!("-    5 {time} a"),
                format!("d 4096 {time} d/"),
                "l    - -                l".to_string(),
                format!("?    0 {time} o"),
            ]
        );
    }
}
