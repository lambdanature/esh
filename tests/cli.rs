#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used)]

use assert_cmd::Command;
use predicates::prelude::*;

fn esh() -> Command {
    assert_cmd::cargo::cargo_bin_cmd!("esh")
}

// -- version ---------------------------------------------------------------

#[test]
fn version_outputs_package_info() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "version"])
        .assert()
        .success()
        .stdout(predicate::str::contains("esh"))
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

// -- pwd -------------------------------------------------------------------

/// The VFS root as `pwd` prints it by default on this platform.
const NATIVE_ROOT: &str = if cfg!(windows) { "\\" } else { "/" };

// `/tmp` only exists on Unix. `pwd_with_tempdir` covers the same on every
// platform.
#[test]
#[cfg(unix)]
fn pwd_with_tmp() {
    esh()
        .args(["-p", "/tmp", "pwd"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty().not());
}

#[test]
fn pwd_with_tempdir() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "pwd"])
        .env_remove("ESH_PATH_STYLE")
        .assert()
        .success()
        .stdout(format!("{NATIVE_ROOT}\n"));
}

#[test]
fn pwd_leaves_the_folder_untouched() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "pwd"])
        .assert()
        .success();
    let entries = std::fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(entries, 0, "esh wrote into the folder it opened");
}

#[test]
fn pwd_works_on_a_read_only_folder() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let original = std::fs::metadata(dir.path()).unwrap().permissions();
    let mut read_only = original.clone();
    read_only.set_readonly(true);
    std::fs::set_permissions(dir.path(), read_only).unwrap();
    let result = esh()
        .args(["-p", dir.path().to_str().unwrap(), "pwd"])
        .env_remove("ESH_PATH_STYLE")
        .assert();
    // restore so the tempdir can be removed
    std::fs::set_permissions(dir.path(), original).unwrap();
    result.success().stdout(format!("{NATIVE_ROOT}\n"));
}

// -- error cases -----------------------------------------------------------

#[test]
fn nonexistent_path_fails() {
    esh()
        .args(["-p", "/nonexistent", "pwd"])
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("cannot open path"));
}

#[test]
fn path_pointing_to_file_fails() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let file_path = dir.path().join("not-a-dir");
    std::fs::write(&file_path, "").expect("failed to create file");
    esh()
        .args(["-p", file_path.to_str().unwrap(), "pwd"])
        .assert()
        .failure()
        .code(2)
        .stderr(
            predicate::str::contains("not a directory")
                .or(predicate::str::contains("cannot open path")),
        );
}

#[test]
fn unknown_subcommand_fails_with_usage() {
    esh()
        .arg("nosuchcmd")
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("unrecognized subcommand"));
}

#[test]
fn no_args_shows_help() {
    esh()
        .assert()
        .failure()
        .code(2)
        .stderr(predicate::str::contains("Usage").and(predicate::str::contains("COMMAND")));
}

// -- flags -----------------------------------------------------------------

#[test]
fn quiet_flag_accepted() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "-q", "version"])
        .assert()
        .success();
}

#[test]
fn verbose_flag_accepted() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "-v", "version"])
        .assert()
        .success();
}

#[test]
fn piped_log_output_has_no_colors() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "-v", "version"])
        .env_remove("CLICOLOR_FORCE")
        .assert()
        .success()
        .stderr(predicate::str::contains(" INFO "))
        .stderr(predicate::str::contains("\x1b").not());
}

#[test]
fn multiple_verbose_flags_accepted() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "-vvv", "version"])
        .assert()
        .success();
}

#[test]
fn help_flag_shows_help() {
    esh().arg("--help").assert().success().stdout(
        predicate::str::contains("Usage")
            .and(predicate::str::contains("Options"))
            .and(predicate::str::contains("Commands")),
    );
}

#[test]
fn version_flag_shows_version() {
    esh()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

/// `esh <version> (<9 hex>[-dirty] YYYY-MM-DD)`: the tests run in a git checkout.
#[cfg(feature = "git-version")]
fn git_version_line() -> predicates::str::RegexPredicate {
    let version = env!("CARGO_PKG_VERSION").replace('.', r"\.");
    predicate::str::is_match(format!(
        r"^esh {version} \([0-9a-f]{{9}}(-dirty)? [0-9]{{4}}-[0-9]{{2}}-[0-9]{{2}}\)\r?\n$"
    ))
    .unwrap()
}

#[cfg(feature = "git-version")]
#[test]
fn version_command_shows_git_commit() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "version"])
        .assert()
        .success()
        .stdout(git_version_line());
}

#[cfg(feature = "git-version")]
#[test]
fn version_flag_shows_git_commit() {
    esh()
        .arg("--version")
        .assert()
        .success()
        .stdout(git_version_line());
}

// -- path style ------------------------------------------------------------

#[test]
fn path_style_flag_picks_the_separator() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    for (style, root) in [("posix", "/\n"), ("windows", "\\\n")] {
        esh()
            .args([
                "-p",
                dir.path().to_str().unwrap(),
                "--path-style",
                style,
                "pwd",
            ])
            .env_remove("ESH_PATH_STYLE")
            .assert()
            .success()
            .stdout(root);
    }
}

#[test]
fn path_style_flag_works_after_the_command() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args([
            "-p",
            dir.path().to_str().unwrap(),
            "pwd",
            "--path-style",
            "windows",
        ])
        .assert()
        .success()
        .stdout("\\\n");
}

#[test]
fn path_style_env_var_picks_the_separator() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    for (style, root) in [("posix", "/\n"), ("windows", "\\\n")] {
        esh()
            .args(["-p", dir.path().to_str().unwrap(), "pwd"])
            .env("ESH_PATH_STYLE", style)
            .assert()
            .success()
            .stdout(root);
    }
}

#[test]
fn path_style_flag_beats_env_var() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args([
            "-p",
            dir.path().to_str().unwrap(),
            "--path-style",
            "posix",
            "pwd",
        ])
        .env("ESH_PATH_STYLE", "windows")
        .assert()
        .success()
        .stdout("/\n");
}

#[test]
fn path_style_unknown_is_a_usage_error() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args([
            "-p",
            dir.path().to_str().unwrap(),
            "--path-style",
            "dos",
            "pwd",
        ])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("possible values: posix, windows"));
}

#[test]
fn path_style_carries_into_the_prompt() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    for (style, root) in [("posix", "/\n"), ("windows", "\\\n")] {
        esh()
            .args([
                "-p",
                dir.path().to_str().unwrap(),
                "--path-style",
                style,
                "shell",
            ])
            .write_stdin("pwd\n")
            .assert()
            .success()
            .stdout(predicate::str::contains(root));
    }
}

// -- shell subcommand ------------------------------------------------------

#[test]
fn shell_runs_piped_commands() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .env_remove("ESH_PATH_STYLE")
        .write_stdin("version\npwd\nexit\nversion --bogus\n")
        .assert()
        .success()
        // pwd prints the VFS's own cwd, which starts at its root
        .stdout(predicate::str::contains(env!("CARGO_PKG_NAME")))
        .stdout(predicate::str::contains(format!("\n{NATIVE_ROOT}\n")));
}

#[test]
fn shell_quit_ends_the_prompt() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin("quit\nversion\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")).not());
}

#[test]
fn quit_is_not_a_command_line_command() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "quit"])
        .assert()
        .code(2);
}

#[test]
fn broken_input_prints_a_clean_error() {
    // Reading stdin fails with an I/O error, which ends the prompt. On Unix,
    // stdin is a directory (EISDIR). Windows can't open a directory as a
    // file, so there stdin is a file opened only for writing. (That doesn't
    // work on Unix: Rust reads EBADF on stdin as end of input.)
    use assert_cmd::assert::OutputAssertExt;
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let stdin = if cfg!(windows) {
        std::fs::File::create(dir.path().join("write-only")).unwrap()
    } else {
        std::fs::File::open(dir.path()).unwrap()
    };
    std::process::Command::new(env!("CARGO_BIN_EXE_esh"))
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .stdin(stdin)
        .assert()
        .code(1)
        .stderr(predicate::str::starts_with("esh: "))
        .stderr(predicate::str::contains("Io(").not());
}

#[test]
fn shell_eof_exits_cleanly() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin("")
        .assert()
        .success();
}

#[test]
fn shell_bad_command_fails_script() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin("nope\nversion\n")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")))
        .stderr(predicate::str::contains("nope"));
}

#[test]
fn shell_line_editor_stdin_flag() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args([
            "-p",
            dir.path().to_str().unwrap(),
            "shell",
            "--line-editor",
            "stdin",
        ])
        .write_stdin("version\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
}

#[test]
fn shell_line_editor_env_var() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .env("ESH_LINE_EDITOR", "stdin")
        .write_stdin("version\n")
        .assert()
        .success();
}

#[test]
fn shell_line_editor_bad_env_var_fails() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .env("ESH_LINE_EDITOR", "nope")
        .write_stdin("version\n")
        .assert()
        .code(2);
}

#[test]
fn piped_input_ignores_editor_env_var() {
    // Piped input always uses the bounded stdin reader, so a bad line is
    // rejected and the next one still runs.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .env("ESH_LINE_EDITOR", "rustyline")
        .write_stdin(b"\xff\nversion\n".to_vec())
        .assert()
        .code(1)
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")))
        .stderr(predicate::str::contains("not valid UTF-8"));
}

#[test]
fn shell_rejects_overlong_line() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let mut input = "x".repeat(64 * 1024 + 10);
    input.push_str("\nversion\n");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin(input)
        .assert()
        .code(1)
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")))
        .stderr(predicate::str::contains("longer than"));
}

#[test]
fn shell_rejects_overlong_line_without_newline() {
    // The reader must stop at the limit instead of buffering the whole input.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin("x".repeat(1024 * 1024))
        .timeout(std::time::Duration::from_secs(10))
        .assert()
        .code(1)
        .stderr(predicate::str::contains("longer than"));
}

#[test]
fn shell_rejects_invalid_utf8() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .env_remove("ESH_LINE_EDITOR")
        .write_stdin(b"\xff\nversion\n".to_vec())
        .assert()
        .code(1)
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")))
        .stderr(predicate::str::contains("not valid UTF-8"));
}

#[test]
fn shell_accepts_crlf_line_at_limit() {
    // The limit covers the line's content, not its \r\n ending. The line is
    // `version` padded with spaces, so running it shows it was accepted.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let mut input = "version".to_string();
    input.push_str(&" ".repeat(64 * 1024 - input.len()));
    input.push_str("\r\nversion\r\n");
    let out = esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin(input)
        .assert()
        .code(0)
        .get_output()
        .stdout
        .clone();
    let text = String::from_utf8_lossy(&out);
    assert_eq!(text.matches(env!("CARGO_PKG_VERSION")).count(), 2, "{text}");
}

#[test]
fn shell_line_editor_unknown_fails() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args([
            "-p",
            dir.path().to_str().unwrap(),
            "shell",
            "--line-editor",
            "nope",
        ])
        .write_stdin("version\n")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("stdin"));
}

// -- combined flags and commands -------------------------------------------

#[test]
fn quiet_and_verbose_together() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "-q", "-v", "version"])
        .assert()
        .success();
}

#[test]
fn flags_after_subcommand() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "version", "-q"])
        .assert()
        .success();
}

// -- aliases ---------------------------------------------------------------

#[test]
fn shell_alias_lifecycle() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin("alias v=version \"q=version -q\"\nv\nalias\nunalias v\nv\n")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")))
        .stdout(predicate::str::contains(
            "alias q='version -q'\nalias v='version'\n",
        ))
        .stderr(predicate::str::contains("unrecognized subcommand 'v'"));
}

#[test]
fn shell_alias_not_found() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin("alias nope\nunalias nope\n")
        .assert()
        .code(1)
        .stderr(predicate::str::contains("alias: nope: not found"))
        .stderr(predicate::str::contains("unalias: nope: not found"));
}

#[test]
fn shell_quoted_command_skips_alias() {
    // With every quoted form running plain `version`, the bogus flag in the
    // alias never runs and the script succeeds.
    // The escape character is ` on Windows (PowerShell rules), \ elsewhere.
    // It goes before the `s`: `v would be a vertical tab in PowerShell.
    let esc = if cfg!(windows) { '`' } else { '\\' };
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin(format!(
            "alias version='version --bogus'\n'version'\n\"version\"\nver\"sion\"\nver{esc}sion\n",
        ))
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")).count(4));
}

// -- quoting at the prompt ------------------------------------------------

#[test]
fn prompt_quoting_follows_the_platform() {
    // The alias body is the word after `=`, so `alias p` shows how the
    // prompt split it. PowerShell rules (Windows) keep the backslashes.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let want = if cfg!(windows) {
        r"alias p='C:\Users\me'"
    } else {
        "alias p='C:Usersme'"
    };
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin("alias p=C:\\Users\\me\nalias p\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(want));
}

#[cfg(not(windows))]
#[test]
fn prompt_posix_c_escapes_only_in_dollar_quotes() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin("alias d=\"a\\tb\" c=$'a\\tb'\nalias\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "alias c='a\tb'\nalias d='a\\tb'\n",
        ));
}

#[cfg(windows)]
#[test]
fn prompt_powershell_backtick_and_doubled_quotes() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin("alias t=\"a`tb\" s='say ''hi''' n=\"say \"\"hi\"\"\"\nalias\n")
        .assert()
        .success()
        .stdout(predicate::str::contains(
            "alias n='say \"hi\"'\nalias s='say ''hi'''\nalias t='a\tb'\n",
        ));
}

// -- command-line arguments --------------------------------------------------

#[test]
fn args_are_used_as_given() {
    // The calling shell already handled escapes; esh must not apply them a
    // second time, so a path containing `a\tb` (backslash, t) is found as is.
    // Read as a tab, the folder wouldn't exist and `-p` would fail.
    // Windows doesn't allow `\` in a file name, but it is the separator
    // there, so folder `tb` inside folder `a` gives the same text.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let sub = if cfg!(windows) {
        dir.path().join("a").join("tb")
    } else {
        dir.path().join(r"a\tb")
    };
    assert!(sub.to_str().unwrap().contains(r"a\tb"));
    std::fs::create_dir_all(&sub).unwrap();
    esh()
        .args(["-p", sub.to_str().unwrap(), "pwd"])
        .assert()
        .success();
}

#[test]
#[cfg(unix)]
fn non_utf8_argument_is_an_error_not_a_panic() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    esh()
        .arg(OsStr::from_bytes(b"\xFFbogus"))
        .assert()
        .code(2)
        .stderr(predicate::str::contains("panicked").not());
}

#[test]
#[cfg(windows)]
fn non_unicode_argument_is_an_error_not_a_panic() {
    // Windows arguments are UTF-16; a lone surrogate is not valid Unicode.
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;
    let mut arg: Vec<u16> = vec![0xD800];
    arg.extend("bogus".encode_utf16());
    esh()
        .arg(OsString::from_wide(&arg))
        .assert()
        .code(2)
        .stderr(predicate::str::contains("panicked").not());
}

#[test]
fn interactive_flag_starts_the_prompt() {
    for flag in ["-i", "--interactive"] {
        let dir = tempfile::tempdir().expect("failed to create tempdir");
        esh()
            .args(["-p", dir.path().to_str().unwrap(), flag])
            .write_stdin("version\n")
            .assert()
            .success()
            .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")));
    }
}

#[test]
fn interactive_flag_fails_script_like_shell() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "-i"])
        .write_stdin("nope\nversion\n")
        .assert()
        .code(1)
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")))
        .stderr(predicate::str::contains("nope"));
}

#[test]
fn interactive_flag_reads_piped_input_with_stdin_reader() {
    // As with `shell`, piped input ignores the editor variable and is bounded.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "-i"])
        .env("ESH_LINE_EDITOR", "rustyline")
        .write_stdin(b"\xff\nversion\n".to_vec())
        .assert()
        .code(1)
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")))
        .stderr(predicate::str::contains("not valid UTF-8"));
}

#[test]
fn interactive_flag_with_subcommand_is_a_usage_error() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "-i", "version"])
        .assert()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("subcommand"));
}

#[test]
fn interactive_flag_bad_line_editor_env_var_fails() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "-i"])
        .env("ESH_LINE_EDITOR", "nope")
        .write_stdin("version\n")
        .assert()
        .code(2)
        .stderr(predicate::str::contains("ESH_LINE_EDITOR"));
}

#[test]
fn options_without_subcommand_fail_with_usage() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap()])
        .assert()
        .code(2)
        .stderr(predicate::str::contains("requires a subcommand"));
}

#[test]
fn help_lists_interactive_flag() {
    esh()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("-i, --interactive"));
}

// -- ls, cat, cd ------------------------------------------------------------

/// A folder with `a.txt` (`hello`) and `sub/b.txt` (`bee`).
fn sample_dir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
    std::fs::create_dir(dir.path().join("sub")).unwrap();
    std::fs::write(dir.path().join("sub").join("b.txt"), "bee").unwrap();
    dir
}

/// `esh -p DIR --path-style posix ARGS...`
fn esh_in(dir: &tempfile::TempDir, args: &[&str]) -> Command {
    let mut cmd = esh();
    cmd.args(["-p", dir.path().to_str().unwrap(), "--path-style", "posix"])
        .args(args);
    cmd
}

#[test]
fn ls_lists_the_current_folder() {
    let dir = sample_dir();
    esh_in(&dir, &["ls"])
        .assert()
        .success()
        .stdout("a.txt\nsub/\n");
}

#[test]
fn ls_lists_a_folder_or_names_a_file() {
    let dir = sample_dir();
    esh_in(&dir, &["ls", "sub"])
        .assert()
        .success()
        .stdout("b.txt\n");
    esh_in(&dir, &["ls", "sub/b.txt"])
        .assert()
        .success()
        .stdout("sub/b.txt\n");
}

#[test]
fn ls_uses_the_path_style() {
    let dir = sample_dir();
    esh()
        .args([
            "-p",
            dir.path().to_str().unwrap(),
            "--path-style",
            "windows",
        ])
        .args(["ls", "\\"])
        .assert()
        .success()
        .stdout("a.txt\nsub\\\n");
}

#[test]
fn ls_missing_folder_fails() {
    let dir = sample_dir();
    esh_in(&dir, &["ls", "nope"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("/nope"));
}

#[test]
fn cat_prints_files_in_order() {
    let dir = sample_dir();
    esh_in(&dir, &["cat", "a.txt", "/sub/b.txt"])
        .assert()
        .success()
        .stdout("hellobee");
}

#[test]
fn cat_needs_a_path() {
    let dir = sample_dir();
    esh_in(&dir, &["cat"]).assert().failure().code(2);
}

#[test]
fn cat_missing_file_fails() {
    let dir = sample_dir();
    esh_in(&dir, &["cat", "nope.txt"])
        .assert()
        .failure()
        .code(1)
        .stderr(predicate::str::contains("/nope.txt"));
}

#[test]
fn cat_a_folder_fails() {
    let dir = sample_dir();
    esh_in(&dir, &["cat", "sub"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("is a folder"));
}

#[test]
fn dot_dot_stops_at_the_vfs_root() {
    let dir = sample_dir();
    esh_in(&dir, &["cat", "../../../a.txt"])
        .assert()
        .success()
        .stdout("hello");
}

#[test]
#[cfg(unix)]
fn links_out_of_the_vfs_root_are_refused() {
    let outside = tempfile::tempdir().expect("failed to create tempdir");
    std::fs::write(outside.path().join("secret"), "s").unwrap();
    let dir = sample_dir();
    std::os::unix::fs::symlink(outside.path(), dir.path().join("out")).unwrap();
    esh_in(&dir, &["cat", "out/secret"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("outside the VFS root"));
}

#[test]
fn ls_and_cat_leave_the_folder_untouched() {
    let dir = sample_dir();
    esh_in(&dir, &["ls"]).assert().success();
    esh_in(&dir, &["cat", "a.txt"]).assert().success();
    let entries = std::fs::read_dir(dir.path()).unwrap().count();
    assert_eq!(entries, 2, "esh changed the folder it opened");
}

#[test]
fn cd_changes_the_folder_at_the_prompt() {
    let dir = sample_dir();
    esh_in(&dir, &["shell"])
        .write_stdin("cd sub\npwd\nls\ncat b.txt\ncd ..\npwd\ncd sub\ncd\npwd\n")
        .assert()
        .success()
        .stdout("/sub\nb.txt\nbee/\n/\n");
}

#[test]
fn cd_to_a_file_or_missing_folder_fails() {
    let dir = sample_dir();
    esh_in(&dir, &["shell"])
        .write_stdin("cd a.txt\ncd nope\npwd\n")
        .assert()
        .failure()
        .code(1)
        .stdout("/\n")
        .stderr(predicate::str::contains("/a.txt: not a folder"))
        .stderr(predicate::str::contains("/nope"));
}

#[test]
fn cd_is_not_a_command_line_command() {
    let dir = sample_dir();
    esh_in(&dir, &["cd", "sub"]).assert().failure().code(2);
}

// -- ls -l / -a and the ll / la aliases ----------------------------------------

/// [`sample_dir`] plus a hidden file `.hidden`, with `a.txt` last changed at
/// 2023-11-14 22:13:20 UTC.
fn sample_dir_with_hidden() -> tempfile::TempDir {
    let dir = sample_dir();
    std::fs::write(dir.path().join(".hidden"), "h").unwrap();
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    std::fs::File::options()
        .write(true)
        .open(dir.path().join("a.txt"))
        .unwrap()
        .set_modified(t)
        .unwrap();
    dir
}

/// A `ls -l` line for an entry of this kind letter, size and name.
fn long_line(kind: &str, size: &str, name: &str) -> String {
    format!(
        r"(?m)^{kind} +{size} \d{{4}}-\d\d-\d\d \d\d:\d\d {}$",
        regex_escape(name)
    )
}

fn regex_escape(s: &str) -> String {
    s.chars()
        .flat_map(|c| {
            if c.is_ascii_alphanumeric() {
                vec![c]
            } else {
                vec!['\\', c]
            }
        })
        .collect()
}

#[test]
fn ls_hides_dot_entries_without_a() {
    let dir = sample_dir_with_hidden();
    esh_in(&dir, &["ls"])
        .assert()
        .success()
        .stdout("a.txt\nsub/\n");
    esh_in(&dir, &["ls", "-a"])
        .assert()
        .success()
        .stdout(".hidden\na.txt\nsub/\n");
}

#[test]
fn ls_l_shows_kind_size_and_time() {
    let dir = sample_dir_with_hidden();
    esh_in(&dir, &["ls", "-l"])
        .assert()
        .success()
        .stdout(predicate::str::is_match(long_line("-", "5", "a.txt")).unwrap())
        .stdout(predicate::str::is_match(long_line("d", r"\d+", "sub/")).unwrap())
        .stdout(predicate::str::contains(".hidden").not());
}

#[test]
fn ls_l_on_a_file() {
    let dir = sample_dir_with_hidden();
    esh_in(&dir, &["ls", "-l", "a.txt"])
        .assert()
        .success()
        .stdout(predicate::str::is_match(r"\A- 5 \d{4}-\d\d-\d\d \d\d:\d\d a\.txt\n\z").unwrap());
}

#[test]
fn ls_flags_combine() {
    let dir = sample_dir_with_hidden();
    esh_in(&dir, &["ls", "-la"])
        .assert()
        .success()
        .stdout(predicate::str::is_match(long_line("-", "1", ".hidden")).unwrap())
        .stdout(predicate::str::is_match(long_line("-", "5", "a.txt")).unwrap());
}

// TZ picks the time zone on Unix; Windows reads it from the system.
#[test]
#[cfg(all(unix, feature = "local-time"))]
fn ls_l_shows_local_time() {
    let dir = sample_dir_with_hidden();
    for (tz, want) in [
        ("UTC", "2023-11-14 22:13"),
        ("Asia/Tokyo", "2023-11-15 07:13"),
    ] {
        esh_in(&dir, &["ls", "-l", "a.txt"])
            .env("TZ", tz)
            .assert()
            .success()
            .stdout(predicate::str::contains(format!(" {want} a.txt")));
    }
}

// On the command line an alias only works right after the program name, so
// these run in the folder (`-p` defaults to `.`) instead of passing `-p`.
#[test]
fn ll_and_la_aliases_on_the_command_line() {
    let dir = sample_dir_with_hidden();
    let run = |alias: &str| {
        let mut cmd = esh();
        cmd.current_dir(dir.path())
            .env("ESH_PATH_STYLE", "posix")
            .arg(alias);
        cmd
    };
    run("ll")
        .assert()
        .success()
        .stdout(predicate::str::is_match(long_line("-", "5", "a.txt")).unwrap())
        .stdout(predicate::str::contains(".hidden").not());
    run("la")
        .assert()
        .success()
        .stdout(predicate::str::is_match(long_line("-", "1", ".hidden")).unwrap());
}

#[test]
fn ll_and_la_aliases_at_the_prompt() {
    let dir = sample_dir_with_hidden();
    esh_in(&dir, &["shell"])
        .write_stdin("alias\nll sub\nla sub\n")
        .assert()
        .success()
        .stdout(predicate::str::contains("ll="))
        .stdout(predicate::str::contains("la="))
        .stdout(predicate::str::is_match(long_line("-", "3", "b.txt")).unwrap());
}

/// `/dev/full` refuses every write. esh can't report anything then, but it
/// must not panic (exit code 101).
#[test]
#[cfg(target_os = "linux")]
fn unwritable_output_is_not_a_panic() {
    let full = || {
        std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/full")
            .expect("open /dev/full")
    };
    for arg in ["version", "--help", "--no-such-flag"] {
        let status = std::process::Command::new(assert_cmd::cargo::cargo_bin!("esh"))
            .arg(arg)
            .stdout(full())
            .stderr(full())
            .status()
            .expect("run esh");
        assert_eq!(status.code(), Some(1), "{arg}");
    }
}
