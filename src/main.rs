// Be very strict about safety
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]
#![forbid(unsafe_code)]

mod dir_vfs;

use esh::prelude::*;
// Note that in this example, the `-p` flag is trusted input —
// do not expose it to untrusted users for security sandboxing.
use std::path::PathBuf;

use dir_vfs::DirVfs;

fn parse_vfs_root(os_str: &str) -> Result<PathBuf, String> {
    let native_path = match PathBuf::from(os_str).canonicalize() {
        Ok(p) => p,
        Err(e) => {
            return Err(format!("cannot open path '{os_str}': {e}"));
        }
    };
    if !native_path.is_dir() {
        return Err(format!("not a directory: '{os_str}'"));
    }
    Ok(native_path)
}

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct CliArgs {
    #[arg(short='p', long="path", default_value=".", value_parser = parse_vfs_root,
          help="Path to open a VFS on")]
    vfs_path: PathBuf,
}

fn create_vfs(matches: &ArgMatches) -> Result<Box<dyn Vfs>, ShellError> {
    let root_path = matches
        .get_one::<PathBuf>("vfs_path")
        .ok_or_else(|| ShellError::Internal("missing vfs_path argument".into()))?;
    let vfs = DirVfs::new(root_path)?;
    info!("Opened VFS with root {:?}", vfs.root());
    Ok(Box::new(vfs))
}

fn main() -> ExitCode {
    shell_config!()
        .cli_args(Arc::new(CliArgs::augment_args))
        .vfs_lookup(Arc::new(create_vfs))
        .alias("ll", "ls -l")
        .alias("la", "ls -la")
        .build()
        .run_main()
}
