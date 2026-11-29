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

#[test]
#[cfg(not(target_os = "windows"))]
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
        .assert()
        .success()
        .stdout(predicate::str::contains("/"));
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
#[cfg(unix)]
fn pwd_works_on_a_read_only_folder() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o555)).unwrap();
    let result = esh()
        .args(["-p", dir.path().to_str().unwrap(), "pwd"])
        .assert();
    // restore so the tempdir can be removed
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
    result.success().stdout(predicate::str::contains("/"));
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

// -- shell subcommand ------------------------------------------------------

#[test]
fn shell_runs_piped_commands() {
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin("version\npwd\nexit\nversion --bogus\n")
        .assert()
        .success()
        // pwd prints the VFS's own cwd, which starts at its root
        .stdout(predicate::str::contains(env!("CARGO_PKG_NAME")))
        .stdout(predicate::str::contains("\n/\n"));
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
#[cfg(unix)]
fn broken_input_prints_a_clean_error() {
    // Reading a directory as stdin fails with an I/O error, which ends the prompt.
    use assert_cmd::assert::OutputAssertExt;
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let stdin = std::fs::File::open(dir.path()).unwrap();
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
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    esh()
        .args(["-p", dir.path().to_str().unwrap(), "shell"])
        .write_stdin(
            "alias version='version --bogus'\n'version'\n\"version\"\nver\"sion\"\n\\version\n",
        )
        .assert()
        .success()
        .stdout(predicate::str::contains(env!("CARGO_PKG_VERSION")).count(4));
}

// -- command-line arguments --------------------------------------------------

#[test]
#[cfg(unix)]
fn args_are_used_as_given() {
    // The calling shell already handled escapes; esh must not apply them a
    // second time, so a folder named `a\tb` (backslash, t) is found as is.
    // Read as a tab, the folder wouldn't exist and `-p` would fail.
    let dir = tempfile::tempdir().expect("failed to create tempdir");
    let sub = dir.path().join(r"a\tb");
    std::fs::create_dir(&sub).unwrap();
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
