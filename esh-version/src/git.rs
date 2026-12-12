//! Ask git (or Cargo's `.cargo_vcs_info.json`) which commit a crate is built from.

use std::path::{Path, PathBuf};
use std::process::Command;

/// What we know about the commit a crate is built from
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VcsInfo {
    /// Commit id, at least 9 hex characters
    pub sha: String,
    /// Whether tracked files differ from the commit; `None` when git couldn't tell
    pub dirty: Option<bool>,
    /// Commit date as `YYYY-MM-DD`
    pub date: Option<String>,
}

/// Build information plus the files whose changes should trigger a rebuild
#[derive(Debug)]
pub struct Probe {
    /// The commit, if it could be found
    pub info: Option<VcsInfo>,
    /// Absolute paths that exist on disk
    pub tracked: Vec<PathBuf>,
}

const SHORT_SHA_LEN: usize = 9;

/// The text appended to the package version, e.g. ` (3acc79c0c 2026-11-05)`
pub fn format_suffix(info: Option<&VcsInfo>) -> String {
    let Some(info) = info else {
        return String::new();
    };
    let short_sha = short_sha(&info.sha);
    // An unknown state adds no marker, so the text stays what it always was
    let dirty = if info.dirty == Some(true) {
        "-dirty"
    } else {
        ""
    };
    let date = info
        .date
        .as_ref()
        .map_or_else(String::new, |date| format!(" {date}"));
    format!(" ({short_sha}{dirty}{date})")
}

/// The first 9 characters of a commit id, or all of it if shorter
pub fn short_sha(sha: &str) -> &str {
    sha.get(..SHORT_SHA_LEN).unwrap_or(sha)
}

/// Read `git.sha1` and `git.dirty` from Cargo's `.cargo_vcs_info.json`
///
/// Cargo writes this file when packaging a crate. It is small and has a fixed shape,
/// so a key scan is enough and avoids pulling in a JSON parser.
pub fn parse_cargo_vcs_info(json: &str) -> Option<VcsInfo> {
    let sha = string_value(json, "sha1")?;
    if !is_commit_id(sha) {
        return None;
    }
    // Cargo writes `"dirty": true` only for a dirty tree, so a missing key means clean
    let dirty = Some(value_start(json, "dirty").is_some_and(|rest| rest.starts_with("true")));
    Some(VcsInfo {
        sha: sha.to_owned(),
        dirty,
        date: None,
    })
}

fn is_commit_id(s: &str) -> bool {
    s.len() >= SHORT_SHA_LEN && s.chars().all(|c| c.is_ascii_hexdigit())
}

/// The text right after `"key":`, with leading whitespace removed
fn value_start<'s>(json: &'s str, key: &str) -> Option<&'s str> {
    let quoted = format!("\"{key}\"");
    let (_, rest) = json.split_once(quoted.as_str())?;
    let rest = rest.trim_start().strip_prefix(':')?;
    Some(rest.trim_start())
}

fn string_value<'s>(json: &'s str, key: &str) -> Option<&'s str> {
    let rest = value_start(json, key)?.strip_prefix('"')?;
    let (value, _) = rest.split_once('"')?;
    Some(value)
}

/// Find out which commit the crate in `manifest_dir` is built from
pub fn probe(manifest_dir: &Path) -> Probe {
    probe_with(manifest_dir, "git")
}

fn probe_with(manifest_dir: &Path, git: &str) -> Probe {
    // Only packaged crates have this file, so it wins over any repository the crate
    // happens to sit in (e.g. a registry or vendor directory inside another repo).
    let vcs_info = manifest_dir.join(".cargo_vcs_info.json");
    if let Some(info) = std::fs::read_to_string(&vcs_info)
        .ok()
        .and_then(|json| parse_cargo_vcs_info(&json))
    {
        return Probe {
            info: Some(info),
            tracked: vec![vcs_info],
        };
    }
    from_git(manifest_dir, git).map_or_else(
        || Probe {
            info: None,
            tracked: Vec::new(),
        },
        |(info, tracked)| Probe {
            info: Some(info),
            tracked,
        },
    )
}

/// Run `git -C dir <args>`; `None` if it can't start or fails
fn run_git(git: &str, dir: &Path, args: &[&str]) -> Option<String> {
    let output = Command::new(git)
        .arg("-C")
        .arg(dir)
        .args(args)
        // Ask about the crate's own repository, even when run from a git hook
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        // `git status` would otherwise refresh and rewrite the index we tell Cargo to
        // watch, triggering another rebuild, and hold `index.lock` while the IDE expands
        // macros, failing the user's own `git add`/`git commit`
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let stdout = String::from_utf8(output.stdout).ok()?;
    Some(stdout.trim_end().to_owned())
}

fn from_git(dir: &Path, git: &str) -> Option<(VcsInfo, Vec<PathBuf>)> {
    let run = |args: &[&str]| run_git(git, dir, args);

    let sha = run(&["rev-parse", "HEAD"])?;
    if !is_commit_id(&sha) {
        return None;
    }
    let date = run(&["log", "-1", "--format=%cd", "--date=short"]).filter(|d| !d.is_empty());
    let dirty =
        run(&["status", "--porcelain", "--untracked-files=no"]).map(|status| !status.is_empty());

    // Files that change when HEAD moves, a branch advances or the index changes
    let mut git_paths = vec![
        "HEAD".to_owned(),
        "index".to_owned(),
        "packed-refs".to_owned(),
    ];
    if let Some(branch_ref) = run(&["symbolic-ref", "-q", "HEAD"]) {
        git_paths.push(branch_ref);
    }
    let tracked = git_paths
        .iter()
        .filter_map(|name| run(&["rev-parse", "--git-path", name]))
        .map(|path| dir.join(path))
        .filter(|path| path.is_absolute() && path.exists())
        .collect();

    Some((VcsInfo { sha, dirty, date }, tracked))
}

#[cfg(test)]
// Tests may panic on failure.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    fn info(dirty: Option<bool>, date: Option<&str>) -> VcsInfo {
        VcsInfo {
            sha: "3acc79c0c1234567".to_owned(),
            dirty,
            date: date.map(str::to_owned),
        }
    }

    #[test]
    fn suffix_none() {
        assert_eq!(format_suffix(None), "");
    }

    #[test]
    fn suffix_clean_with_date() {
        assert_eq!(
            format_suffix(Some(&info(Some(false), Some("2026-11-05")))),
            " (3acc79c0c 2026-11-05)"
        );
    }

    #[test]
    fn suffix_dirty_with_date() {
        assert_eq!(
            format_suffix(Some(&info(Some(true), Some("2026-11-05")))),
            " (3acc79c0c-dirty 2026-11-05)"
        );
    }

    #[test]
    fn suffix_no_date() {
        assert_eq!(
            format_suffix(Some(&info(Some(false), None))),
            " (3acc79c0c)"
        );
    }

    #[test]
    fn suffix_dirty_unknown() {
        assert_eq!(
            format_suffix(Some(&info(None, Some("2026-11-05")))),
            " (3acc79c0c 2026-11-05)"
        );
    }

    #[test]
    fn short_sha_cuts_to_nine() {
        assert_eq!(short_sha("3acc79c0c1234"), "3acc79c0c");
        assert_eq!(short_sha("abc"), "abc");
    }

    #[test]
    fn suffix_dirty_no_date() {
        assert_eq!(
            format_suffix(Some(&info(Some(true), None))),
            " (3acc79c0c-dirty)"
        );
    }

    const SHA: &str = "3acc79c0c1234567890abcdef1234567890abcde";

    #[test]
    fn vcs_info_clean() {
        let json = format!(
            "{{\n  \"git\": {{\n    \"sha1\": \"{SHA}\"\n  }},\n  \"path_in_vcs\": \"esh\"\n}}"
        );
        assert_eq!(
            parse_cargo_vcs_info(&json),
            Some(VcsInfo {
                sha: SHA.to_owned(),
                dirty: Some(false),
                date: None,
            })
        );
    }

    #[test]
    fn vcs_info_dirty() {
        let json = format!(
            "{{\n  \"git\": {{\n    \"sha1\": \"{SHA}\",\n    \"dirty\": true\n  }},\n  \"path_in_vcs\": \"\"\n}}"
        );
        assert_eq!(parse_cargo_vcs_info(&json).unwrap().dirty, Some(true));
    }

    #[test]
    fn vcs_info_dirty_false() {
        let json = format!("{{\"git\":{{\"sha1\":\"{SHA}\",\"dirty\":false}}}}");
        assert_eq!(parse_cargo_vcs_info(&json).unwrap().dirty, Some(false));
    }

    #[test]
    fn vcs_info_garbage() {
        assert_eq!(parse_cargo_vcs_info("not json"), None);
        assert_eq!(parse_cargo_vcs_info(r#"{"git":{"sha1":"xyz"}}"#), None);
        assert_eq!(parse_cargo_vcs_info(r#"{"git":{"sha1":"abc"}}"#), None);
    }

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=t",
                "-c",
                "user.email=t@t",
                "-c",
                "commit.gpgsign=false",
            ])
            .args(args)
            .env("GIT_COMMITTER_DATE", "2026-11-05T12:00:00+00:00")
            .env("GIT_AUTHOR_DATE", "2026-11-05T12:00:00+00:00")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("clap-git-version-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn temp_repo(name: &str) -> PathBuf {
        let dir = temp_dir(name);
        git(&dir, &["init", "-q", "-b", "main"]);
        dir
    }

    fn commit(dir: &Path, file: &str, contents: &str) {
        std::fs::write(dir.join(file), contents).unwrap();
        git(dir, &["add", file]);
        git(dir, &["commit", "-q", "-m", "c"]);
    }

    fn assert_tracked_exist(p: &Probe) {
        assert_ne!(p.tracked, Vec::<PathBuf>::new());
        for t in &p.tracked {
            assert!(t.is_absolute(), "{t:?} not absolute");
            assert!(t.exists(), "{t:?} does not exist");
        }
    }

    #[test]
    fn clean_repo() {
        let d = temp_repo("clean");
        commit(&d, "a.txt", "1");
        let p = probe(&d);
        assert_tracked_exist(&p);
        let i = p.info.unwrap();
        assert_eq!(i.sha.len(), 40);
        assert_eq!(i.dirty, Some(false));
        assert_eq!(i.date.as_deref(), Some("2026-11-05"));
    }

    #[test]
    fn modified_tracked_file_is_dirty() {
        let d = temp_repo("modified");
        commit(&d, "a.txt", "1");
        std::fs::write(d.join("a.txt"), "2").unwrap();
        assert_eq!(probe(&d).info.unwrap().dirty, Some(true));
    }

    #[test]
    fn untracked_file_is_not_dirty() {
        let d = temp_repo("untracked");
        commit(&d, "a.txt", "1");
        std::fs::write(d.join("b.txt"), "2").unwrap();
        assert_eq!(probe(&d).info.unwrap().dirty, Some(false));
    }

    #[test]
    fn unborn_repo_yields_none() {
        let d = temp_repo("unborn");
        assert_eq!(probe(&d).info, None);
    }

    #[test]
    fn not_a_repo_yields_none() {
        let d = temp_dir("norepo");
        let p = probe(&d);
        assert_eq!(p.info, None);
        assert_eq!(p.tracked, Vec::<PathBuf>::new());
    }

    #[test]
    fn subdirectory_of_repo() {
        let d = temp_repo("subdir");
        commit(&d, "a.txt", "1");
        std::fs::create_dir_all(d.join("sub")).unwrap();
        let p = probe(&d.join("sub"));
        assert!(p.info.is_some());
        assert_tracked_exist(&p);
    }

    #[test]
    fn prefers_cargo_vcs_info_over_git() {
        let d = temp_repo("vcsinfo");
        commit(&d, "a.txt", "1");
        let sha = "1111111111111111111111111111111111111111";
        std::fs::write(
            d.join(".cargo_vcs_info.json"),
            format!("{{\"git\":{{\"sha1\":\"{sha}\"}},\"path_in_vcs\":\"\"}}"),
        )
        .unwrap();
        let p = probe(&d);
        assert_eq!(p.info.unwrap().sha, sha);
        assert_eq!(p.tracked, vec![d.join(".cargo_vcs_info.json")]);
    }

    #[test]
    fn missing_git_binary_yields_none() {
        let d = temp_repo("nogit");
        commit(&d, "a.txt", "1");
        let p = probe_with(&d, "git-does-not-exist-clap");
        assert_eq!(p.info, None);
        assert_eq!(p.tracked, Vec::<PathBuf>::new());
    }

    #[cfg(unix)]
    #[test]
    fn status_failure_is_unknown() {
        use std::os::unix::fs::PermissionsExt;
        let d = temp_repo("statusfail");
        commit(&d, "a.txt", "1");
        let bin = temp_dir("statusfail-bin");
        let wrapper = bin.join("git-no-status");
        std::fs::write(
            &wrapper,
            "#!/bin/sh\nfor a in \"$@\"; do [ \"$a\" = status ] && exit 1; done\nexec git \"$@\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let i = probe_with(&d, wrapper.to_str().unwrap()).info.unwrap();
        assert_eq!(i.sha.len(), 40);
        assert_eq!(i.dirty, None);
        assert_eq!(i.date.as_deref(), Some("2026-11-05"));
        assert_eq!(
            format_suffix(Some(&i)),
            format!(" ({} 2026-11-05)", &i.sha[..9])
        );
    }

    #[test]
    fn worktree_tracked_paths_exist() {
        let d = temp_repo("wtmain");
        commit(&d, "a.txt", "1");
        let wt = temp_dir("wt");
        std::fs::remove_dir(&wt).unwrap();
        git(
            &d,
            &["worktree", "add", "-q", "-b", "wt", wt.to_str().unwrap()],
        );
        let p = probe(&wt);
        assert!(p.info.is_some());
        assert_tracked_exist(&p);
        assert!(
            p.tracked
                .iter()
                .any(|t| t.ends_with("HEAD") && t.to_string_lossy().contains("worktrees")),
            "{:?}",
            p.tracked
        );
    }

    #[test]
    fn packed_refs_tracked_paths_exist() {
        let d = temp_repo("packed");
        commit(&d, "a.txt", "1");
        git(&d, &["pack-refs", "--all"]);
        let p = probe(&d);
        assert_tracked_exist(&p);
        assert!(p.tracked.iter().any(|t| t.ends_with("packed-refs")));
    }

    #[test]
    fn detached_head_still_reports() {
        let d = temp_repo("detached");
        commit(&d, "a.txt", "1");
        commit(&d, "a.txt", "2");
        git(&d, &["checkout", "-q", "--detach", "HEAD~1"]);
        let p = probe(&d);
        assert_tracked_exist(&p);
        assert_eq!(p.info.unwrap().date.as_deref(), Some("2026-11-05"));
    }

    #[test]
    fn probe_does_not_rewrite_index() {
        let d = temp_repo("index");
        commit(&d, "a.txt", "1");
        // Same contents, new mtime: a plain `git status` would refresh and rewrite the index
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(d.join("a.txt"), "1").unwrap();
        let index = d.join(".git/index");
        let before = std::fs::metadata(&index).unwrap().modified().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(50));
        assert_eq!(probe(&d).info.unwrap().dirty, Some(false));
        let after = std::fs::metadata(&index).unwrap().modified().unwrap();
        assert_eq!(before, after, "probe rewrote .git/index");
        assert!(!d.join(".git/index.lock").exists());
    }

    /// Run in a child process by `ignores_git_env_vars`, which sets `GIT_DIR`
    #[test]
    #[ignore = "run by ignores_git_env_vars"]
    fn child_print_probe_sha() {
        let dir = std::env::var_os("CLAP_GIT_VERSION_TEST_DIR").unwrap();
        let info = probe(Path::new(&dir)).info.unwrap();
        println!("SHA={}", info.sha);
    }

    #[test]
    fn ignores_git_env_vars() {
        let ours = temp_repo("envours");
        commit(&ours, "a.txt", "ours");
        let other = temp_repo("envother");
        commit(&other, "a.txt", "other");
        let output = Command::new(std::env::current_exe().unwrap())
            .args([
                "git::tests::child_print_probe_sha",
                "--exact",
                "--ignored",
                "--nocapture",
            ])
            .env("CLAP_GIT_VERSION_TEST_DIR", &ours)
            .env("GIT_DIR", other.join(".git"))
            .env("GIT_WORK_TREE", &other)
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        let ours_sha = probe(&ours).info.unwrap().sha;
        assert!(
            stdout.contains(&format!("SHA={ours_sha}")),
            "expected our sha {ours_sha}, child printed:\n{stdout}"
        );
    }
}
