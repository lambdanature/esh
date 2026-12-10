use std::path::{Path, PathBuf};

use clap::{
    error::ErrorKind, Arg, ArgAction, ArgMatches, Args, Command, FromArgMatches, Parser, Subcommand,
};
use thiserror::Error;

use std::ffi::OsString;
use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::thread::ThreadId;

use tracing::info;

use crate::alias::{self, Aliases};
use crate::parse::CommandLine;
use crate::parse::Quoting;
use crate::path_style::PathStyle;
use crate::repl::{choose_input, open_source, InputMethod, LineSource, LoopStep};
use crate::vfs::{self, FileKind, Vfs, VfsLookup};

/// Errors returned by shell operations.
#[derive(Error, Debug)]
pub enum ShellError {
    /// An internal error that needs higher-level handling
    #[error("Internal error: {0}")]
    Internal(String),

    /// Fatal error signalled by user supplied handler function
    #[error("Fatal error: {0}")]
    Fatal(String),

    /// The handler did not recognize the subcommand (try the next handler)
    #[error("Command not found")]
    CommandNotFound,

    /// The supplied arguments could not be parsed
    #[error("Argument error: {0}")]
    ArgumentError(#[from] clap::Error),

    /// One line of interactive input was rejected (too long, not UTF-8);
    /// the prompt reports it and reads the next line
    #[error("Invalid input: {0}")]
    InvalidInput(String),

    /// Catch-all for standard IO issues
    #[error("IO Error: {0}")]
    Io(#[from] std::io::Error),
}

/// Core trait for running the shell.
///
/// Implementations handle argument parsing, command dispatch, and VFS setup.
pub trait Shell {
    /// Parse arguments from the process environment and run the shell.
    ///
    /// # Errors
    ///
    /// Returns [`ShellError`] if argument parsing, tracing initialisation,
    /// VFS setup, or command dispatch fails.
    fn run(&self) -> Result<ExitCode, ShellError>;

    /// Run the shell with the given pre-parsed argument list.
    ///
    /// # Errors
    ///
    /// Returns [`ShellError`] if tracing initialisation, VFS setup, or
    /// command dispatch fails.
    fn run_args(&self, args: &[OsString]) -> Result<ExitCode, ShellError>;

    /// The shell's name, used as the prefix of error messages.
    fn name(&self) -> &str;

    /// How VFS paths are shown to and read from the user.
    ///
    /// Commands that print or take VFS paths should use this with
    /// [`PathStyle::display`] and [`PathStyle::parse`]. Users of a shell
    /// with a VFS pick it with `--path-style` or `<NAME>_PATH_STYLE`. The
    /// default is [`PathStyle::native`].
    fn path_style(&self) -> PathStyle {
        PathStyle::native()
    }

    /// The quoting rules for lines typed at the prompt and for alias
    /// bodies, set with [`ShellConfig::quoting`]. The default is
    /// [`Quoting::native`].
    fn quoting(&self) -> Quoting {
        Quoting::native()
    }

    /// Start the interactive prompt, as `mytool shell` and `mytool -i` do,
    /// with the input method from `<NAME>_LINE_EDITOR` or the default.
    /// [`prompt_handler`] calls this.
    ///
    /// # Errors
    ///
    /// The default implementation is for shells without a prompt and
    /// always returns [`ShellError::Internal`]. Shells built with
    /// [`ShellConfig`] return the prompt's result, or
    /// [`ShellError::ArgumentError`] when `<NAME>_LINE_EDITOR` names no
    /// input method.
    fn run_prompt(&self) -> HandlerResult {
        Err(ShellError::Internal(format!(
            "{} has no interactive prompt",
            self.name()
        )))
    }

    /// Run `f` with the shell's [`Vfs`].
    ///
    /// The VFS is locked while `f` runs: other threads wait, and calling
    /// `with_vfs` again from inside `f` is an error rather than a
    /// deadlock. Resolve paths with [`resolve_path`](Self::resolve_path)
    /// before calling this, or with [`vfs::resolve`] inside `f`.
    ///
    /// # Errors
    ///
    /// The shell has no VFS, the VFS is already in use by this thread, or
    /// `f` fails. The default implementation is for shells without a VFS.
    fn with_vfs(
        &self,
        f: &mut dyn FnMut(&dyn Vfs) -> Result<(), ShellError>,
    ) -> Result<(), ShellError> {
        let _ = f;
        Err(no_vfs(self.name()))
    }

    /// The current VFS folder, a full VFS path. It is `/` when the VFS
    /// is opened.
    ///
    /// # Errors
    ///
    /// The shell has no VFS. The default implementation is for shells
    /// without a VFS.
    fn cwd(&self) -> Result<PathBuf, ShellError> {
        Err(no_vfs(self.name()))
    }

    /// Make `path`, a full VFS path (see [`resolve_path`](Self::resolve_path)),
    /// the current folder.
    ///
    /// # Errors
    ///
    /// The shell has no VFS, `path` isn't a full VFS path, or it isn't a
    /// folder. The default implementation is for shells without a VFS.
    fn set_cwd(&self, path: &Path) -> Result<(), ShellError> {
        let _ = path;
        Err(no_vfs(self.name()))
    }

    /// Turn what a user typed into a full VFS path, starting at the
    /// current folder and in the shell's [`path_style`](Self::path_style).
    /// See [`vfs::resolve`]. This uses the VFS, so don't call it inside
    /// [`with_vfs`](Self::with_vfs).
    ///
    /// # Errors
    ///
    /// The shell has no VFS, or [`vfs::resolve`] fails.
    fn resolve_path(&self, input: &str) -> Result<PathBuf, ShellError> {
        let cwd = self.cwd()?;
        let style = self.path_style();
        let mut out = None;
        self.with_vfs(&mut |fs| {
            out = Some(vfs::resolve(fs, &cwd, style, input)?);
            Ok(())
        })?;
        out.ok_or_else(|| ShellError::Internal("VFS path not resolved".into()))
    }

    /// Like [`run`](Self::run), for `main()`: on error, prints
    /// `<name>: <error>` to stderr and returns exit code 1.
    ///
    /// ```rust,ignore
    /// fn main() -> ExitCode {
    ///     shell_config!().build().run_main()
    /// }
    /// ```
    fn run_main(&self) -> ExitCode {
        report(self.name(), self.run())
    }

    /// Like [`run_args`](Self::run_args), with the error handling of
    /// [`run_main`](Self::run_main).
    fn run_args_main(&self, args: &[OsString]) -> ExitCode {
        report(self.name(), self.run_args(args))
    }
}

/// The error for VFS methods on a shell without a VFS.
fn no_vfs(name: &str) -> ShellError {
    ShellError::Internal(format!("{name} has no VFS"))
}

/// The one-line message for `err`: `<name>: <error>`. A [`ShellError::Fatal`]
/// (from [`die!`](crate::die)) shows just its message.
fn error_message(name: &str, err: &ShellError) -> String {
    match err {
        ShellError::Fatal(msg) => format!("{name}: {msg}"),
        other => format!("{name}: {other}"),
    }
}

fn report(name: &str, result: Result<ExitCode, ShellError>) -> ExitCode {
    result.unwrap_or_else(|e| {
        eprintln!("{}", error_message(name, &e));
        ExitCode::FAILURE
    })
}

type AugmentorFn = dyn Fn(Command) -> Command + Send + Sync;

/// A shared closure that augments a [`clap::Command`] with additional
/// subcommands or arguments.
pub type Augmentor = Arc<AugmentorFn>;

/// Result type returned by command handlers.
pub type HandlerResult = Result<ExitCode, ShellError>;
type HandlerFn = dyn Fn(&dyn Shell, &ArgMatches) -> HandlerResult + Send + Sync;
/// Convenience constant for a successful handler return (`Ok(ExitCode::SUCCESS)`).
pub const HANDLER_SUCCESS: HandlerResult = Ok(ExitCode::SUCCESS);

/// A shared closure that handles a parsed command.
///
/// Return `HANDLER_SUCCESS` on success, [`ShellError::CommandNotFound`] to pass
/// control to the next handler, or another [`ShellError`] to abort.
pub type Handler = Arc<HandlerFn>;

#[derive(Default, Clone)]
struct CommandGroup {
    args: Vec<Augmentor>,
    cmds: Vec<Augmentor>,
    hnds: Vec<Handler>,
}

struct BasicShell {
    name: String,
    pkg_name: String,
    version: String,
    shared_group: CommandGroup,
    cli_group: CommandGroup,
    shell_group: CommandGroup,
    vfs_lookup: Option<VfsLookup>,
    vfs: Mutex<Option<Box<dyn Vfs>>>,
    /// The thread inside `with_vfs`, if any, to refuse nested calls.
    vfs_owner: Mutex<Option<ThreadId>>,
    /// The current VFS folder; `/` each time the VFS is opened.
    cwd: Mutex<PathBuf>,
    /// Set from `--path-style` on each run; true for [`PathStyle::Windows`].
    windows_paths: AtomicBool,
    init_tracing: bool,
    /// How prompt lines and alias bodies are split into words.
    quoting: Quoting,
    /// Set by the `exit` command; ends the interactive prompt.
    exit_requested: AtomicBool,
    /// Aliases from [`ShellConfig::alias`]; each prompt session starts with these.
    config_aliases: Aliases,
    /// The first invalid alias in the config, reported when the shell runs.
    alias_error: Option<String>,
    /// Runs when the command line has no subcommand ([`ShellConfig::default_handler`]).
    default_handler: Option<Handler>,
    /// The aliases of the running prompt session (`alias`, `unalias`).
    aliases: Mutex<Aliases>,
}

/// DSL for registering subcommands, arguments, and handlers
///
/// No locks are required — all registration happens before the groups are moved into the
/// `BasicShell` struct.
///
///   - `CMDS <Type> [groups..]` — registers `<Type>::augment_subcommands`
///   - `ARGS <Type> [groups..]` — registers `<Type>::augment_args`
///   - `HNDS <fn>   [groups..]` — wraps `<fn>` in a `Handler` closure that
///     captures a `Weak<BasicShell>` (must be called inside `Arc::new_cyclic`)
///
/// # Example
///
/// ```ignore
/// add_sh!(weak => {
///     CMDS BasicSharedCommands          [ shared_group ],
///     HNDS handle_basic_shared_command  [ shared_group ],
///     ARGS BasicCliArgs                 [              cli_group ],
/// });
/// ```
macro_rules! add_sh {
    // Did anybody ask for a DSL here? No. But was it fun to build? YES! - @lambdanature

    // Top-level entry: $weak is a &Weak<BasicShell> from Arc::new_cyclic
    ($weak:ident => {
        $($method:ident $what:path [$($group:ident),* $(,)?] ),* $(,)?
    }) => {{
        $( add_sh!(@add $weak, $method $what [ $( $group )* ] ); )*
    }};

    // CMDS — no Weak needed
    (@add $weak:ident, CMDS $what:path [ $( $group:ident )* ] ) => {{
        type What = $what;
        let aug = Arc::new(What::augment_subcommands);
        $( $group.cmds.push(aug.clone()); )*
    }};

    // ARGS — no Weak needed
    (@add $weak:ident, ARGS $what:path [ $( $group:ident )* ] ) => {{
        type What = $what;
        let aug = Arc::new(What::augment_args);
        $( $group.args.push(aug.clone()); )*
    }};

    // HNDS — captures a Weak clone, upgrades when called
    (@add $weak:ident, HNDS $what:path [ $( $group:ident )* ] ) => {{
        let w = Weak::clone(&$weak);
        let hnd: Handler = Arc::new(move |_, m| {
            let sh = w.upgrade().ok_or(ShellError::Internal(
                "shell dropped while handler active".into(),
            ))?;
            $what(&sh, m)
        });
        $( $group.hnds.push(hnd.clone()); )*
    }};
}

#[derive(Subcommand)]
enum BasicCliCommands {
    /// Start the interactive shell
    Shell(ShellCmdArgs),
}

#[derive(Args)]
struct ShellCmdArgs {
    /// How to read input lines (env and allowed values are set in `build_cmd`)
    #[arg(long)]
    line_editor: Option<String>,
}

fn handle_basic_cli_command(sh: &BasicShell, matches: &ArgMatches) -> HandlerResult {
    match BasicCliCommands::from_arg_matches(matches) {
        Ok(BasicCliCommands::Shell(args)) => {
            let explicit = args
                .line_editor
                .as_deref()
                .map(InputMethod::parse)
                .transpose()
                .map_err(ShellError::Internal)?;
            sh.start_prompt(explicit)
        }
        Err(_) => Err(ShellError::CommandNotFound),
    }
}

/// What a parsed command line asks for.
enum CliAction {
    /// Run the subcommand's handler.
    Dispatch,
    /// Start the prompt (`-i`), with this input method if one was chosen.
    Prompt(Option<InputMethod>),
    /// No subcommand: run this [`ShellConfig::default_handler`].
    Default(Handler),
}

/// A ready-made [`Handler`] that opens the interactive prompt, for
/// [`ShellConfig::default_handler`]: then `mytool` (or `mytool -p dir`)
/// without a command opens the prompt, like `mytool shell`.
///
/// ```rust,no_run
/// use esh::prelude::*;
///
/// fn main() -> ExitCode {
///     shell_config!("mytool")
///         .default_handler(esh::prompt_handler())
///         .build()
///         .run_main()
/// }
/// ```
#[must_use]
pub fn prompt_handler() -> Handler {
    Arc::new(|sh, _| sh.run_prompt())
}

/// Id of the `-i` / `--interactive` flag esh adds to the command line. Not
/// `interactive`, so it can't clash with an id the program uses.
const INTERACTIVE_ID: &str = "esh_interactive";

/// The `-i` / `--interactive` flag, with only the names no argument of `cmd`
/// uses yet (aliases included). `None` when both are taken.
fn interactive_arg(cmd: &Command) -> Option<Arg> {
    let short_taken = cmd.get_arguments().any(|a| {
        a.get_short() == Some('i') || a.get_all_short_aliases().is_some_and(|s| s.contains(&'i'))
    });
    let long_taken = cmd.get_arguments().any(|a| {
        a.get_long() == Some("interactive")
            || a.get_all_aliases()
                .is_some_and(|l| l.contains(&"interactive"))
    });
    if short_taken && long_taken {
        return None;
    }
    let arg = Arg::new(INTERACTIVE_ID)
        .action(ArgAction::SetTrue)
        .help("Start the interactive shell, like the `shell` command");
    let arg = if short_taken { arg } else { arg.short('i') };
    Some(if long_taken {
        arg
    } else {
        arg.long("interactive")
    })
}

#[derive(Parser, Debug)]
struct BasicCliArgs {
    /// Suppress all output except for errors. This overrides the -v flag.
    #[arg(short, long, global = true)]
    quiet: bool,

    /// Turn on verbose output. Supply -v multiple times to increase verbosity.
    #[arg(short, long, action = ArgAction::Count, global = true)]
    verbose: u8,
}

#[derive(Subcommand)]
enum BasicShellCommands {
    /// Leave the interactive shell
    #[command(visible_alias = "quit")]
    Exit,
    /// Define aliases (NAME=VALUE), show one (NAME) or list them all
    Alias(AliasArgs),
    /// Remove aliases
    Unalias(UnaliasArgs),
}

#[derive(Args)]
struct AliasArgs {
    /// Aliases to define (NAME=VALUE) or show (NAME)
    #[arg(value_name = "NAME[=VALUE]")]
    defs: Vec<String>,
}

#[derive(Args)]
struct UnaliasArgs {
    /// Remove all aliases
    #[arg(short, long, conflicts_with = "names")]
    all: bool,

    /// Aliases to remove
    #[arg(value_name = "NAME", required_unless_present = "all")]
    names: Vec<String>,
}

fn handle_basic_shell_command(sh: &BasicShell, matches: &ArgMatches) -> HandlerResult {
    match BasicShellCommands::from_arg_matches(matches) {
        Ok(BasicShellCommands::Exit) => {
            sh.exit_requested.store(true, Ordering::SeqCst);
            HANDLER_SUCCESS
        }
        Ok(BasicShellCommands::Alias(args)) => sh.alias_command(&args.defs),
        Ok(BasicShellCommands::Unalias(args)) => sh.unalias_command(args.all, &args.names),
        Err(_) => Err(ShellError::CommandNotFound),
    }
}

#[derive(Subcommand)]
enum BasicSharedCommands {
    /// Print the version
    Version,
}

fn handle_basic_shared_command(sh: &BasicShell, matches: &ArgMatches) -> HandlerResult {
    match BasicSharedCommands::from_arg_matches(matches) {
        Ok(BasicSharedCommands::Version) => {
            println!("{} {}", sh.pkg_name, sh.version);
            HANDLER_SUCCESS
        }
        Err(_) => Err(ShellError::CommandNotFound),
    }
}

#[derive(Parser, Debug)]
struct VfsCliArgs {
    /// How paths are shown (env and help are set in `build_cmd`)
    #[arg(long, global = true, value_enum)]
    path_style: Option<PathStyle>,
}

#[derive(Subcommand)]
enum VfsSharedCommands {
    /// Print the current folder
    Pwd,
    /// List a folder (the current one by default); folders end in a separator
    Ls(LsArgs),
    /// Print the contents of files
    Cat(CatArgs),
}

#[derive(Args)]
struct LsArgs {
    /// The folder or file to list
    #[arg(value_name = "PATH")]
    path: Option<String>,
}

#[derive(Args)]
struct CatArgs {
    /// The files to print, in order
    #[arg(value_name = "PATH", required = true)]
    paths: Vec<String>,
}

#[derive(Subcommand)]
enum VfsShellCommands {
    /// Change the current folder (to the top without a path)
    Cd(CdArgs),
}

#[derive(Args)]
struct CdArgs {
    /// The folder to change to
    #[arg(value_name = "PATH")]
    path: Option<String>,
}

fn handle_vfs_shared_command(sh: &BasicShell, matches: &ArgMatches) -> HandlerResult {
    match VfsSharedCommands::from_arg_matches(matches) {
        Ok(VfsSharedCommands::Pwd) => vfs_pwd(sh),
        Ok(VfsSharedCommands::Ls(args)) => vfs_ls(sh, args.path.as_deref()),
        Ok(VfsSharedCommands::Cat(args)) => vfs_cat(sh, &args.paths),
        Err(_) => Err(ShellError::CommandNotFound),
    }
}

fn handle_vfs_shell_command(sh: &BasicShell, matches: &ArgMatches) -> HandlerResult {
    match VfsShellCommands::from_arg_matches(matches) {
        Ok(VfsShellCommands::Cd(args)) => vfs_cd(sh, args.path.as_deref()),
        Err(_) => Err(ShellError::CommandNotFound),
    }
}

// The VFS commands use only the public [`Shell`] methods, so a program's
// own commands can do everything they do.

/// Put the path, as the user sees it, in front of an I/O error.
fn at_path(err: ShellError, style: PathStyle, path: &Path) -> ShellError {
    match err {
        ShellError::Io(e) => ShellError::Io(io::Error::new(
            e.kind(),
            format!("{}: {e}", style.display(path)),
        )),
        other => other,
    }
}

fn vfs_pwd(sh: &dyn Shell) -> HandlerResult {
    let cwd = sh.cwd()?;
    writeln!(io::stdout().lock(), "{}", sh.path_style().display(&cwd))?;
    HANDLER_SUCCESS
}

fn vfs_cd(sh: &dyn Shell, input: Option<&str>) -> HandlerResult {
    let path = sh.resolve_path(input.unwrap_or("/"))?;
    sh.set_cwd(&path)?;
    HANDLER_SUCCESS
}

fn vfs_ls(sh: &dyn Shell, input: Option<&str>) -> HandlerResult {
    let input = input.unwrap_or("");
    let path = sh.resolve_path(input)?;
    let style = sh.path_style();
    let mut lines = Vec::new();
    sh.with_vfs(&mut |fs| {
        if !fs.metadata(&path)?.is_dir() {
            lines.push(input.to_string());
            return Ok(());
        }
        let mut entries = fs.read_dir(&path)?;
        entries.sort_by(|a, b| a.name.cmp(&b.name));
        lines = entries
            .iter()
            .map(|e| {
                let mut name = e.name.to_string_lossy().into_owned();
                if e.kind == FileKind::Dir {
                    name.push(style.separator());
                }
                name
            })
            .collect();
        Ok(())
    })
    .map_err(|e| at_path(e, style, &path))?;
    let mut out = io::stdout().lock();
    for line in lines {
        writeln!(out, "{line}")?;
    }
    HANDLER_SUCCESS
}

fn vfs_cat(sh: &dyn Shell, inputs: &[String]) -> HandlerResult {
    let style = sh.path_style();
    for input in inputs {
        let path = sh.resolve_path(input)?;
        sh.with_vfs(&mut |fs| {
            let mut file = fs.open(&path)?;
            let mut out = io::stdout().lock();
            io::copy(&mut file, &mut out)?;
            out.flush()?;
            Ok(())
        })
        .map_err(|e| at_path(e, style, &path))?;
    }
    HANDLER_SUCCESS
}

impl BasicShell {
    fn new(cfg: ShellConfig) -> Arc<Self> {
        let ShellConfig {
            name,
            pkg_name,
            version,
            mut shared_group,
            mut cli_group,
            mut shell_group,
            vfs_lookup,
            init_tracing,
            aliases: alias_defs,
            quoting,
            default_handler,
        } = cfg;
        let has_vfs = vfs_lookup.is_some();

        let mut config_aliases = Aliases::new(quoting);
        let mut alias_error = None;
        for (name, body) in &alias_defs {
            if let Err(e) = config_aliases.set(name, body) {
                alias_error.get_or_insert_with(|| format!("invalid alias in ShellConfig: {e}"));
            }
        }

        // Build the Arc with new_cyclic so handler closures can capture a
        // Weak reference to the shell being constructed. The Weak is
        // guaranteed to upgrade successfully whenever a handler runs,
        // because the Arc owns the shell and handlers only run while it
        // is alive.
        Arc::new_cyclic(|weak: &Weak<Self>| {
            add_sh!(weak => {
                CMDS BasicSharedCommands           [ shared_group ],
                HNDS handle_basic_shared_command   [ shared_group ],

                CMDS BasicShellCommands            [ shell_group            ],
                HNDS handle_basic_shell_command    [ shell_group            ],

                CMDS BasicCliCommands              [              cli_group ],
                ARGS BasicCliArgs                  [              cli_group ],
                HNDS handle_basic_cli_command      [              cli_group ],
            });

            if has_vfs {
                add_sh!(weak => {
                    CMDS VfsSharedCommands         [ shared_group            ],
                    HNDS handle_vfs_shared_command [ shared_group            ],
                    CMDS VfsShellCommands          [ shell_group             ],
                    HNDS handle_vfs_shell_command  [ shell_group             ],
                    ARGS VfsCliArgs                [              cli_group ],
                });
            }

            Self {
                name,
                pkg_name,
                version,
                shared_group,
                cli_group,
                shell_group,
                vfs_lookup,
                vfs: Mutex::new(None),
                vfs_owner: Mutex::new(None),
                cwd: Mutex::new(PathBuf::from("/")),
                windows_paths: AtomicBool::new(PathStyle::native() == PathStyle::Windows),
                init_tracing,
                quoting,
                exit_requested: AtomicBool::new(false),
                aliases: Mutex::new(config_aliases.clone()),
                config_aliases,
                alias_error,
                default_handler,
            }
        })
    }

    fn lock_cwd(&self) -> Result<MutexGuard<'_, PathBuf>, ShellError> {
        self.cwd
            .lock()
            .map_err(|e| ShellError::Internal(format!("cwd mutex poisoned: {e}")))
    }

    fn lock_vfs_owner(&self) -> Result<MutexGuard<'_, Option<ThreadId>>, ShellError> {
        self.vfs_owner
            .lock()
            .map_err(|e| ShellError::Internal(format!("vfs owner mutex poisoned: {e}")))
    }

    /// The command-line `Command`: shared plus CLI-only args and subcommands.
    fn build_cmd(&self) -> Command {
        let cmd = Command::new(self.name.clone())
            .subcommand_required(true)
            .arg_required_else_help(true);
        let cmd = Self::augment(cmd, &[&self.shared_group, &self.cli_group]);

        // `shell --line-editor`: only the compiled-in methods, also read from
        // <NAME>_LINE_EDITOR; hidden when stdin is the only choice.
        let env_name = format!("{}_LINE_EDITOR", crate::make_env_ident(&self.name));
        let single = InputMethod::AVAILABLE.len() < 2;
        let cmd = if self.vfs_lookup.is_some() {
            // `--path-style`: also read from <NAME>_PATH_STYLE.
            let env_name = format!("{}_PATH_STYLE", crate::make_env_ident(&self.name));
            cmd.mut_arg("path_style", |arg| {
                arg.env(env_name)
                    .value_name("STYLE")
                    .default_value(PathStyle::native().name())
                    .help("How paths are shown: / (posix) or \\ (windows) between folders")
            })
        } else {
            cmd
        };
        let cmd = cmd.mut_subcommand("shell", |sub| {
            sub.mut_arg("line_editor", |arg| {
                arg.env(env_name)
                    .value_name("METHOD")
                    .value_parser(clap::builder::PossibleValuesParser::new(
                        InputMethod::names(),
                    ))
                    .help("How to read input lines")
                    .hide(single)
            })
        });
        // A default handler runs without a subcommand, even with no
        // arguments at all.
        let cmd = if self.default_handler.is_some() {
            cmd.subcommand_required(false).arg_required_else_help(false)
        } else {
            cmd
        };
        // `-i` / `--interactive` stands in for the subcommand, so with it
        // a subcommand is no longer required; `check_interactive` checks it.
        match interactive_arg(&cmd) {
            Some(arg) => cmd.arg(arg).subcommand_required(false),
            None => cmd,
        }
    }

    /// What the command line asks for once parsed: a subcommand, the prompt
    /// via `-i` / `--interactive`, or the default handler when there is
    /// neither. A usage error for `-i` with a subcommand, for neither of them
    /// without a default handler, or for a `<NAME>_LINE_EDITOR` that names no
    /// input method.
    fn check_interactive(&self, matches: &ArgMatches) -> Result<CliAction, clap::Error> {
        let interactive = matches
            .try_get_one::<bool>(INTERACTIVE_ID)
            .ok()
            .flatten()
            .copied()
            .unwrap_or(false);
        match (interactive, matches.subcommand_name()) {
            (false, Some(_)) => Ok(CliAction::Dispatch),
            (true, Some(sub)) => Err(self.build_cmd().error(
                ErrorKind::ArgumentConflict,
                format!("the interactive flag can't be used with a subcommand ('{sub}')"),
            )),
            (false, None) => self.default_handler.as_ref().map_or_else(
                || {
                    Err(self.build_cmd().error(
                        ErrorKind::MissingSubcommand,
                        format!(
                            "'{}' requires a subcommand but one was not provided",
                            self.name
                        ),
                    ))
                },
                |handler| Ok(CliAction::Default(Arc::clone(handler))),
            ),
            (true, None) => self.line_editor_from_env().map(CliAction::Prompt),
        }
    }

    /// The input method `<NAME>_LINE_EDITOR` names, read like
    /// `shell --line-editor`'s environment variable: unset or empty means
    /// the default (`None`).
    fn line_editor_from_env(&self) -> Result<Option<InputMethod>, clap::Error> {
        let env_name = format!("{}_LINE_EDITOR", crate::make_env_ident(&self.name));
        let Some(value) = std::env::var_os(&env_name).filter(|v| !v.is_empty()) else {
            return Ok(None);
        };
        InputMethod::parse(&value.to_string_lossy())
            .map(Some)
            .map_err(|e| {
                self.build_cmd()
                    .error(ErrorKind::InvalidValue, format!("{env_name}: {e}"))
            })
    }

    /// Start the interactive prompt, as `shell` and `-i` do: read from a line
    /// editor or stdin (`explicit` picks one), see [`run_repl`](Self::run_repl).
    fn start_prompt(&self, explicit: Option<InputMethod>) -> HandlerResult {
        let interactive = std::io::stdin().is_terminal();
        let mut src = open_source(choose_input(explicit, interactive), interactive)?;
        self.run_repl(src.as_mut(), interactive)
    }

    /// The prompt's `Command`: shared plus prompt-only args and subcommands.
    fn build_shell_cmd(&self) -> Command {
        let cmd = Command::new(self.name.clone())
            .no_binary_name(true)
            .subcommand_required(true)
            .disable_version_flag(true);
        Self::augment(cmd, &[&self.shared_group, &self.shell_group])
    }

    fn augment(mut cmd: Command, groups: &[&CommandGroup]) -> Command {
        for group in groups {
            for args in &group.args {
                cmd = (args)(cmd);
            }
        }
        for group in groups {
            for cmds in &group.cmds {
                cmd = (cmds)(cmd);
            }
        }
        cmd
    }

    /// Run the interactive prompt: read lines from `src` and run each as a
    /// shared or prompt-only command, until `exit` or end of input.
    ///
    /// Returns success, or exit code 1 when `interactive` is false and a
    /// line failed, so scripts piped into the prompt notice errors.
    fn run_repl(&self, src: &mut dyn LineSource, interactive: bool) -> HandlerResult {
        self.exit_requested.store(false, Ordering::SeqCst);
        self.lock_aliases()?.clone_from(&self.config_aliases);
        // Built once and reused for every line.
        let mut cmd = self.build_shell_cmd();
        let prompt = format!("{}> ", self.name);

        let all_ok = crate::repl::run_loop(src, &prompt, &self.name, self.quoting, |line| {
            let words = self.lock_aliases()?.expand(line)?;
            if words.is_empty() {
                return Ok(LoopStep::Continue);
            }
            let matches = match cmd.try_get_matches_from_mut(words) {
                Ok(m) => m,
                Err(e) => {
                    return Ok(match e.kind() {
                        ErrorKind::DisplayHelp
                        | ErrorKind::DisplayVersion
                        | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand => {
                            print!("{e}");
                            LoopStep::Continue
                        }
                        _ => {
                            eprint!("{}", e.render());
                            LoopStep::Failed
                        }
                    });
                }
            };
            let code = self.dispatch(&[&self.shell_group, &self.shared_group], &matches)?;
            if self.exit_requested.load(Ordering::SeqCst) {
                Ok(LoopStep::Exit)
            } else if code == ExitCode::SUCCESS {
                Ok(LoopStep::Continue)
            } else {
                Ok(LoopStep::Failed)
            }
        })?;

        if all_ok || interactive {
            HANDLER_SUCCESS
        } else {
            Ok(ExitCode::from(1))
        }
    }

    fn lock_aliases(&self) -> Result<std::sync::MutexGuard<'_, Aliases>, ShellError> {
        self.aliases
            .lock()
            .map_err(|e| ShellError::Internal(format!("alias mutex poisoned: {e}")))
    }

    /// The `alias` command: define `NAME=VALUE`, show `NAME`, or list all.
    fn alias_command(&self, defs: &[String]) -> HandlerResult {
        let mut aliases = self.lock_aliases()?;
        if defs.is_empty() {
            for (name, body) in aliases.iter() {
                println!("alias {}", alias::definition(name, body, self.quoting));
            }
            return HANDLER_SUCCESS;
        }
        let mut all_ok = true;
        for def in defs {
            let result = match def.split_once('=') {
                Some((name, body)) => aliases.set(name, body),
                None => aliases.get(def).map_or_else(
                    || Err(format!("{def}: not found")),
                    |body| {
                        println!("alias {}", alias::definition(def, body, self.quoting));
                        Ok(())
                    },
                ),
            };
            if let Err(e) = result {
                eprintln!("{}: alias: {e}", self.name);
                all_ok = false;
            }
        }
        drop(aliases);
        Ok(if all_ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        })
    }

    /// The `unalias` command: remove the named aliases, or all of them.
    fn unalias_command(&self, all: bool, names: &[String]) -> HandlerResult {
        let mut aliases = self.lock_aliases()?;
        if all {
            aliases.clear();
            return HANDLER_SUCCESS;
        }
        let mut all_ok = true;
        for name in names {
            if !aliases.remove(name) {
                eprintln!("{}: unalias: {name}: not found", self.name);
                all_ok = false;
            }
        }
        drop(aliases);
        Ok(if all_ok {
            ExitCode::SUCCESS
        } else {
            ExitCode::from(1)
        })
    }

    /// Run the handlers of `groups` in order until one claims the command.
    ///
    /// Pass the mode-specific group first, so its handlers can override shared ones.
    fn dispatch(&self, groups: &[&CommandGroup], matches: &ArgMatches) -> HandlerResult {
        for group in groups {
            for handler in &group.hnds {
                match (handler)(self, matches) {
                    Err(ShellError::CommandNotFound) => {} // give the next handler a chance
                    other => return other,
                }
            }
        }
        Err(ShellError::Internal(
            "no handler matched the command".into(),
        ))
    }
}

static INIT_LOGGING: OnceLock<Result<(), String>> = OnceLock::new();

impl Shell for BasicShell {
    fn name(&self) -> &str {
        &self.name
    }

    fn path_style(&self) -> PathStyle {
        if self.windows_paths.load(Ordering::SeqCst) {
            PathStyle::Windows
        } else {
            PathStyle::Posix
        }
    }

    fn quoting(&self) -> Quoting {
        self.quoting
    }

    fn with_vfs(
        &self,
        f: &mut dyn FnMut(&dyn Vfs) -> Result<(), ShellError>,
    ) -> Result<(), ShellError> {
        let me = std::thread::current().id();
        if *self.lock_vfs_owner()? == Some(me) {
            return Err(ShellError::Internal(
                "the VFS is already in use: with_vfs was called inside with_vfs".into(),
            ));
        }
        let guard = self
            .vfs
            .lock()
            .map_err(|e| ShellError::Internal(format!("vfs mutex poisoned: {e}")))?;
        let fs = guard.as_deref().ok_or_else(|| no_vfs(&self.name))?;
        *self.lock_vfs_owner()? = Some(me);
        let result = f(fs);
        *self.lock_vfs_owner()? = None;
        drop(guard);
        result
    }

    fn cwd(&self) -> Result<PathBuf, ShellError> {
        if self.vfs_lookup.is_none() {
            return Err(no_vfs(&self.name));
        }
        Ok(self.lock_cwd()?.clone())
    }

    fn set_cwd(&self, path: &Path) -> Result<(), ShellError> {
        if self.vfs_lookup.is_none() {
            return Err(no_vfs(&self.name));
        }
        vfs::check_clean(path, "set_cwd")?;
        let style = self.path_style();
        self.with_vfs(&mut |fs| {
            if fs.metadata(path)?.is_dir() {
                Ok(())
            } else {
                Err(ShellError::Io(io::Error::new(
                    io::ErrorKind::NotADirectory,
                    "not a folder",
                )))
            }
        })
        .map_err(|e| at_path(e, style, path))?;
        *self.lock_cwd()? = path.to_path_buf();
        Ok(())
    }

    fn run_prompt(&self) -> HandlerResult {
        let explicit = self
            .line_editor_from_env()
            .map_err(ShellError::ArgumentError)?;
        self.start_prompt(explicit)
    }

    fn run(&self) -> Result<ExitCode, ShellError> {
        // The calling shell has already handled quotes and escapes, so the
        // arguments are used as they are. `args_os` doesn't panic on
        // arguments that aren't valid UTF-8, as `args` would.
        let args: Vec<OsString> = std::env::args_os().collect();
        self.run_args(&args)
    }

    fn run_args(&self, args: &[OsString]) -> Result<ExitCode, ShellError> {
        if let Some(e) = &self.alias_error {
            return Err(ShellError::Internal(e.clone()));
        }
        // On the command line an alias is only recognised right after the
        // program name; anything else would need clap to find the command.
        let args = match args.split_first() {
            Some((program, rest)) => {
                let mut expanded = vec![program.clone()];
                // The calling shell already removed any quotes, so nothing is quoted.
                expanded.extend(self.config_aliases.expand(&CommandLine {
                    words: rest.to_vec(),
                    first_word_quoted: false,
                })?);
                expanded
            }
            None => Vec::new(),
        };
        let args = args.as_slice();

        // First, evaluate the actual command line using external argv.
        // Then we determine if we need to go into interactive mode or
        // directly execute a command from argv.
        let matches = match self.build_cmd().try_get_matches_from(args) {
            Ok(m) => m,
            Err(e) => match e.kind() {
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => {
                    print!("{e}");
                    return Ok(ExitCode::SUCCESS);
                }
                _ => {
                    eprintln!("Invalid usage: {}", e.render());
                    return Ok(ExitCode::from(2));
                }
            },
        };
        let action = match self.check_interactive(&matches) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("Invalid usage: {}", e.render());
                return Ok(ExitCode::from(2));
            }
        };

        if self.init_tracing {
            let init_result = INIT_LOGGING.get_or_init(|| {
                crate::init_tracing(
                    &self.name,
                    matches.get_flag("quiet"),
                    matches.get_count("verbose"),
                )
                .map(|(_, level_filter)| {
                    info!(
                        "starting {} ({} {}), log level: {level_filter}",
                        self.name,
                        env!("CARGO_PKG_NAME"),
                        env!("CARGO_PKG_VERSION")
                    );
                })
                .map_err(|e| format!("{e}"))
            });

            if let Err(e) = init_result {
                eprintln!("warning: logging init failed: {e}");
            }
        }

        if let Some(vfs_lookup) = &self.vfs_lookup {
            let style = matches
                .try_get_one::<PathStyle>("path_style")
                .ok()
                .flatten()
                .copied()
                .unwrap_or_else(PathStyle::native);
            self.windows_paths
                .store(style == PathStyle::Windows, Ordering::SeqCst);
            let vfs = (vfs_lookup)(&matches)?;
            *self
                .vfs
                .lock()
                .map_err(|e| ShellError::Internal(format!("vfs mutex poisoned: {e}")))? = Some(vfs);
            *self.lock_cwd()? = PathBuf::from("/");
        }

        match action {
            CliAction::Prompt(explicit) => self.start_prompt(explicit),
            CliAction::Default(handler) => handler(self, &matches),
            CliAction::Dispatch => self.dispatch(&[&self.cli_group, &self.shared_group], &matches),
        }
    }
}

/// Builder for constructing a [`Shell`] instance.
///
/// Use [`shell_config!`](crate::shell_config) for a convenient starting point that automatically
/// fills in the binary name, package name, and version from Cargo metadata.
#[must_use]
pub struct ShellConfig {
    name: String,
    pkg_name: String,
    version: String,
    shared_group: CommandGroup,
    cli_group: CommandGroup,
    shell_group: CommandGroup,
    vfs_lookup: Option<VfsLookup>,
    init_tracing: bool,
    aliases: Vec<(String, String)>,
    quoting: Quoting,
    default_handler: Option<Handler>,
}

/// Create a [`ShellConfig`] with Cargo metadata filled in automatically.
///
/// - `shell_config!()` — derives the shell name from the running binary.
/// - `shell_config!("name")` — uses the given name explicitly.
#[macro_export]
macro_rules! shell_config {
    ($name:expr) => {{
        ShellConfig::new($name, env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"))
    }};

    () => {{
        let name = esh::get_cmd_basename(env!("CARGO_BIN_NAME"));
        esh::ShellConfig::new(name, env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"))
    }};
}

impl ShellConfig {
    /// Create a new configuration with the given name, package name, and version.
    ///
    /// Prefer [`shell_config!`](crate::shell_config) which fills these in from Cargo metadata.
    pub fn new(
        name: impl Into<String>,
        pkg_name: impl Into<String>,
        version: impl Into<String>,
    ) -> Self {
        Self {
            name: name.into(),
            pkg_name: pkg_name.into(),
            version: version.into(),
            shared_group: CommandGroup::default(),
            cli_group: CommandGroup::default(),
            shell_group: CommandGroup::default(),
            vfs_lookup: None,
            init_tracing: true,
            aliases: Vec::new(),
            quoting: Quoting::native(),
            default_handler: None,
        }
    }

    /// Override the shell name.
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// Register an [`Augmentor`] that adds arguments to both the CLI and the
    /// interactive shell.
    pub fn shared_args(mut self, args: Augmentor) -> Self {
        self.shared_group.args.push(args);
        self
    }

    /// Register an [`Augmentor`] that adds subcommands to both the CLI and the
    /// interactive shell. This is where most commands belong.
    pub fn shared_cmds(mut self, cmds: Augmentor) -> Self {
        self.shared_group.cmds.push(cmds);
        self
    }

    /// Register a [`Handler`] for commands available in both the CLI and the
    /// interactive shell.
    ///
    /// Mode-specific handlers ([`cli_handler`](Self::cli_handler),
    /// [`shell_handler`](Self::shell_handler)) run first.
    pub fn shared_handler(mut self, handler: Handler) -> Self {
        self.shared_group.hnds.push(handler);
        self
    }

    /// Register an [`Augmentor`] that adds arguments to the CLI command only.
    pub fn cli_args(mut self, args: Augmentor) -> Self {
        self.cli_group.args.push(args);
        self
    }

    /// Register an [`Augmentor`] that adds subcommands to the CLI command only.
    pub fn cli_cmds(mut self, cmds: Augmentor) -> Self {
        self.cli_group.cmds.push(cmds);
        self
    }

    /// Register a [`Handler`] for CLI-only commands.
    pub fn cli_handler(mut self, handler: Handler) -> Self {
        self.cli_group.hnds.push(handler);
        self
    }

    /// Run `handler` when the command line has no subcommand, such as
    /// `mytool -p dir` or plain `mytool`, with the parsed arguments.
    /// Without one (the default) that is a usage error (exit code 2).
    /// Setting it again replaces the earlier one.
    ///
    /// [`prompt_handler`] is a ready-made one that opens the interactive
    /// prompt. A call with a subcommand, `--help` or `-i` works as before.
    pub fn default_handler(mut self, handler: Handler) -> Self {
        self.default_handler = Some(handler);
        self
    }

    /// Register an [`Augmentor`] that adds arguments to the interactive shell only.
    pub fn shell_args(mut self, args: Augmentor) -> Self {
        self.shell_group.args.push(args);
        self
    }

    /// Register an [`Augmentor`] that adds subcommands to the interactive shell only.
    pub fn shell_cmds(mut self, cmds: Augmentor) -> Self {
        self.shell_group.cmds.push(cmds);
        self
    }

    /// Register a [`Handler`] for interactive-shell-only commands.
    pub fn shell_handler(mut self, handler: Handler) -> Self {
        self.shell_group.hnds.push(handler);
        self
    }

    /// Define an alias: `name` stands for the command line `body`.
    ///
    /// `.alias("ll", "ls -l")` makes `ll foo` run `ls -l foo`. The body is
    /// split into words like a typed line, so it may use quotes. Aliases
    /// work at the prompt, where users can also list, change and remove
    /// them with `alias` and `unalias`, and on the command line, where only
    /// the first argument after the program name is expanded. An alias may
    /// refer to other aliases, and may have the name of a command it
    /// replaces (`.alias("ls", "ls -F")`).
    ///
    /// A name must not be empty, start with `-` or `#`, or contain `=`,
    /// quotes, backslashes, backticks or whitespace. An invalid alias makes
    /// [`Shell::run`] and [`Shell::run_args`] return
    /// [`ShellError::Internal`].
    pub fn alias(mut self, name: impl Into<String>, body: impl Into<String>) -> Self {
        self.aliases.push((name.into(), body.into()));
        self
    }

    /// Choose the quoting rules for lines typed at the prompt and for alias
    /// bodies: [`Quoting::Posix`] (like bash and zsh) or
    /// [`Quoting::PowerShell`]. The default, [`Quoting::native`], is
    /// PowerShell on Windows and POSIX elsewhere. Command-line arguments
    /// are not affected; the calling shell has already handled them.
    pub const fn quoting(mut self, quoting: Quoting) -> Self {
        self.quoting = quoting;
        self
    }

    /// Set the [`VfsLookup`] closure that creates a VFS from parsed arguments.
    pub fn vfs_lookup(mut self, lookup: VfsLookup) -> Self {
        self.vfs_lookup = Some(lookup);
        self
    }

    /// Suppress automatic tracing/logging initialisation.
    ///
    /// By default the shell sets up a global `tracing` subscriber on first
    /// run. Call this when the process already has a subscriber (e.g. when
    /// creating additional shells in the same process).
    #[allow(clippy::missing_const_for_fn)]
    pub fn no_init_tracing(mut self) -> Self {
        self.init_tracing = false;
        self
    }

    /// Build the configured shell and return it as an `Arc<dyn Shell>`.
    #[must_use]
    pub fn build(self) -> Arc<dyn Shell + 'static> {
        BasicShell::new(self)
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::die;
    use crate::repl::StdinSource;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn config(name: &str) -> ShellConfig {
        ShellConfig::new(name, "test-pkg", "0.0.1")
    }

    fn os(s: &str) -> OsString {
        OsString::from(s)
    }

    // -- ShellError --------------------------------------------------------

    #[test]
    fn shell_error_internal_display() {
        let e = ShellError::Internal("boom".into());
        assert_eq!(e.to_string(), "Internal error: boom");
    }

    #[test]
    fn shell_error_command_not_found_display() {
        let e = ShellError::CommandNotFound;
        assert_eq!(e.to_string(), "Command not found");
    }

    #[test]
    fn shell_error_from_io_error() {
        let io_err = std::io::Error::new(std::io::ErrorKind::NotFound, "gone");
        let e: ShellError = io_err.into();
        assert!(e.to_string().contains("gone"));
    }

    // -- ShellConfig builder -----------------------------------------------

    #[test]
    fn config_sets_name() {
        let sh = config("mysh").build();
        // Verify it built without panic — the name is internal, so just
        // confirm the returned Arc is usable as a trait object.
        let _: &dyn Shell = &*sh;
    }

    #[test]
    fn config_name_override() {
        let sh = config("original").name("override").build();
        let _: &dyn Shell = &*sh;
    }

    #[test]
    fn config_builder_chaining() {
        let noop_aug: Augmentor = Arc::new(|cmd| cmd);
        let noop_hnd: Handler = Arc::new(|_, _| HANDLER_SUCCESS);

        let sh = config("chain")
            .cli_args(noop_aug.clone())
            .cli_cmds(noop_aug.clone())
            .cli_handler(noop_hnd.clone())
            .shell_args(noop_aug.clone())
            .shell_cmds(noop_aug.clone())
            .shell_handler(noop_hnd.clone())
            .build();
        let _: &dyn Shell = &*sh;
    }

    #[test]
    fn config_with_vfs_lookup() {
        struct TestFs;
        impl Vfs for TestFs {}

        let lookup: VfsLookup = Arc::new(|_| Ok(Box::new(TestFs)));
        let sh = config("vfssh").vfs_lookup(lookup).build();
        let _: &dyn Shell = &*sh;
    }

    // -- Built-in commands -------------------------------------------------

    #[test]
    fn builtin_version_succeeds() {
        let sh = config("test-version").build();
        let result = sh.run_args(&[os("test-version"), os("version")]);
        assert!(result.is_ok());
    }

    // -- run_main -----------------------------------------------------------

    #[test]
    fn run_args_main_passes_exit_code_through() {
        let sh = config("main-ok").no_init_tracing().build();
        assert_eq!(
            sh.run_args_main(&[os("main-ok"), os("version")]),
            ExitCode::SUCCESS
        );
    }

    #[test]
    fn run_args_main_turns_errors_into_failure() {
        let failing: Handler = Arc::new(|_, _| Err(ShellError::Internal("boom".into())));
        let sh = config("main-err")
            .no_init_tracing()
            .shared_handler(failing)
            .build();
        assert_eq!(
            sh.run_args_main(&[os("main-err"), os("version")]),
            ExitCode::FAILURE
        );
    }

    #[test]
    fn error_message_is_clean() {
        assert_eq!(
            error_message("tool", &ShellError::Fatal("bye".into())),
            "tool: bye"
        );
        let io = ShellError::Io(std::io::Error::other("gone"));
        let msg = error_message("tool", &io);
        assert!(msg.starts_with("tool: "), "{msg}");
        assert!(!msg.contains("Io("), "{msg}");
    }

    #[test]
    fn shell_name_is_the_configured_name() {
        let sh = config("named").build();
        assert_eq!(sh.name(), "named");
    }

    // -- Interactive prompt ------------------------------------------------

    fn repl(sh: &BasicShell, script: &str, interactive: bool) -> HandlerResult {
        let mut src = StdinSource::new(std::io::Cursor::new(script.as_bytes().to_vec()), false);
        sh.run_repl(&mut src, interactive)
    }

    #[derive(Subcommand)]
    enum PingCmds {
        Ping,
    }

    fn counting_shell(
        greets: &'static AtomicUsize,
        pings: &'static AtomicUsize,
    ) -> Arc<BasicShell> {
        let greet: Handler = Arc::new(move |_, m| match SharedTestCmds::from_arg_matches(m) {
            Ok(SharedTestCmds::Greet) => {
                greets.fetch_add(1, Ordering::SeqCst);
                HANDLER_SUCCESS
            }
            Err(_) => Err(ShellError::CommandNotFound),
        });
        let ping: Handler = Arc::new(move |_, m| match PingCmds::from_arg_matches(m) {
            Ok(PingCmds::Ping) => {
                pings.fetch_add(1, Ordering::SeqCst);
                HANDLER_SUCCESS
            }
            Err(_) => Err(ShellError::CommandNotFound),
        });
        build_basic_shell(
            config("repl")
                .no_init_tracing()
                .shared_cmds(Arc::new(SharedTestCmds::augment_subcommands))
                .shared_handler(greet)
                .shell_cmds(Arc::new(PingCmds::augment_subcommands))
                .shell_handler(ping),
        )
    }

    #[test]
    fn repl_runs_shared_and_shell_commands() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        let code = repl(&sh, "greet\nping\nversion\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(G.load(Ordering::SeqCst), 1);
        assert_eq!(P.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn repl_rejects_cli_only_commands() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        let code = repl(&sh, "shell\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::from(1));
    }

    #[test]
    fn repl_exit_stops_reading() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        let code = repl(&sh, "exit\ngreet\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(G.load(Ordering::SeqCst), 0);
        // A second session starts fresh, not already exited.
        let code = repl(&sh, "greet\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(G.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn repl_quit_stops_reading() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        let code = repl(&sh, "quit\ngreet\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(G.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn prompt_help_lists_quit() {
        let sh = build_basic_shell(config("helpcheck"));
        let help = sh.build_shell_cmd().render_help().to_string();
        assert!(help.contains("quit"), "{help}");
    }

    #[test]
    fn repl_failure_sets_exit_code_when_not_interactive() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        let code = repl(&sh, "nope\ngreet\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::from(1));
        assert_eq!(G.load(Ordering::SeqCst), 1);
        let code = repl(&sh, "nope\ngreet\n", true).expect("repl failed");
        assert_eq!(code, ExitCode::SUCCESS);
    }

    #[test]
    fn repl_help_continues() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        let code = repl(&sh, "help\ngreet --help\ngreet\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(G.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn repl_die_ends_the_shell() {
        let dying: Handler = Arc::new(|_, m| match SharedTestCmds::from_arg_matches(m) {
            Ok(SharedTestCmds::Greet) => die!("bye"),
            Err(_) => Err(ShellError::CommandNotFound),
        });
        let sh = build_basic_shell(
            config("repldie")
                .no_init_tracing()
                .shared_cmds(Arc::new(SharedTestCmds::augment_subcommands))
                .shared_handler(dying),
        );
        let res = repl(&sh, "greet\nversion\n", false);
        assert!(matches!(res, Err(ShellError::Fatal(_))), "{res:?}");
    }

    #[test]
    fn repl_handler_error_continues() {
        let failing: Handler = Arc::new(|_, m| match SharedTestCmds::from_arg_matches(m) {
            Ok(SharedTestCmds::Greet) => Err(ShellError::Internal("nope".into())),
            Err(_) => Err(ShellError::CommandNotFound),
        });
        let sh = build_basic_shell(
            config("replerr")
                .no_init_tracing()
                .shared_cmds(Arc::new(SharedTestCmds::augment_subcommands))
                .shared_handler(failing),
        );
        let code = repl(&sh, "greet\nversion\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::from(1));
    }

    #[test]
    fn builtin_pwd_with_vfs_succeeds() {
        struct TestFs;
        impl Vfs for TestFs {}

        let lookup: VfsLookup = Arc::new(|_| Ok(Box::new(TestFs)));
        let sh = config("test-pwd").vfs_lookup(lookup).build();
        let result = sh.run_args(&[os("test-pwd"), os("pwd")]);
        assert!(result.is_ok());
    }

    // -- Aliases -----------------------------------------------------------

    #[test]
    fn repl_alias_defines_and_runs() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        let script = "alias hi=greet 'pp=ping'\nhi\npp\nalias hi pp\nalias\n";
        let code = repl(&sh, script, false).expect("repl failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(G.load(Ordering::SeqCst), 1);
        assert_eq!(P.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn repl_unalias_removes() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        let code = repl(&sh, "alias hi=greet\nunalias hi\nhi\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::from(1));
        assert_eq!(G.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn repl_alias_errors_fail_the_line() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        for line in [
            "alias nope\n",
            "alias 'a b=greet'\n",
            "unalias nope\n",
            "unalias\n",
        ] {
            let code = repl(&sh, line, false).expect("repl failed");
            assert_eq!(code, ExitCode::from(1), "{line:?}");
        }
    }

    #[test]
    fn repl_alias_can_shadow_and_loop_safely() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        // `version` now runs greet; `a` and `b` refer to each other.
        let script = "alias version=greet a=b b=a\nversion\na\n";
        let code = repl(&sh, script, false).expect("repl failed");
        // `a` expands to `a` again, which is no command: that line fails.
        assert_eq!(code, ExitCode::from(1));
        assert_eq!(G.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn repl_empty_alias_does_nothing() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        let code =
            repl(&sh, "alias nothing=''\nnothing\nnothing greet\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(G.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn repl_quoted_command_skips_alias() {
        static G: AtomicUsize = AtomicUsize::new(0);
        static P: AtomicUsize = AtomicUsize::new(0);
        let sh = counting_shell(&G, &P);
        // `greet` now runs ping, unless any part of it is quoted.
        // The escape character is \ with POSIX rules and ` with PowerShell's.
        let esc = match sh.quoting() {
            Quoting::Posix => '\\',
            Quoting::PowerShell => '`',
        };
        let script = format!("alias greet=ping\n'greet'\n{esc}greet\ngr'eet'\ngreet\n");
        let code = repl(&sh, &script, false).expect("repl failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(G.load(Ordering::SeqCst), 3);
        assert_eq!(P.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn quoting_defaults_to_native() {
        let sh = build_basic_shell(config("q").no_init_tracing());
        assert_eq!(sh.quoting(), Quoting::native());
    }

    #[test]
    fn quoting_config_applies_to_prompt_and_aliases() {
        for quoting in [Quoting::Posix, Quoting::PowerShell] {
            let sh = build_basic_shell(
                config("q")
                    .no_init_tracing()
                    .quoting(quoting)
                    .alias("it", "version 'it''s'"),
            );
            assert_eq!(sh.quoting(), quoting);
            let code = repl(&sh, "alias p=C:\\Users\n", false).expect("repl failed");
            assert_eq!(code, ExitCode::SUCCESS);
            let (body, words) = {
                let aliases = sh.lock_aliases().expect("lock");
                // The config alias body is split with the same rules.
                let line = crate::parse::CommandLine {
                    words: vec![os("it")],
                    first_word_quoted: false,
                };
                (
                    aliases.get("p").map(str::to_string),
                    aliases.expand(&line).expect("expand"),
                )
            };
            let (want_body, want_word) = match quoting {
                Quoting::Posix => ("C:Users", "its"),
                Quoting::PowerShell => (r"C:\Users", "it's"),
            };
            assert_eq!(body.as_deref(), Some(want_body), "{quoting:?}");
            assert_eq!(words, [os("version"), os(want_word)], "{quoting:?}");
        }
    }

    fn aliased_shell(greets: &'static AtomicUsize, cfg: ShellConfig) -> Arc<BasicShell> {
        let greet: Handler = Arc::new(move |_, m| match SharedTestCmds::from_arg_matches(m) {
            Ok(SharedTestCmds::Greet) => {
                greets.fetch_add(1, Ordering::SeqCst);
                HANDLER_SUCCESS
            }
            Err(_) => Err(ShellError::CommandNotFound),
        });
        build_basic_shell(
            cfg.no_init_tracing()
                .shared_cmds(Arc::new(SharedTestCmds::augment_subcommands))
                .shared_handler(greet),
        )
    }

    #[test]
    fn config_alias_works_at_prompt_and_resets() {
        static G: AtomicUsize = AtomicUsize::new(0);
        let sh = aliased_shell(&G, config("cfgalias").alias("hi", "greet"));
        let code = repl(&sh, "hi\nunalias -a\nhi\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::from(1));
        assert_eq!(G.load(Ordering::SeqCst), 1);
        // A new session starts again with the configured aliases.
        let code = repl(&sh, "hi\n", false).expect("repl failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(G.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn config_alias_works_on_command_line() {
        static G: AtomicUsize = AtomicUsize::new(0);
        let sh = aliased_shell(&G, config("clialias").alias("hi", "greet"));
        let code = sh
            .run_args(&[os("clialias"), os("hi")])
            .expect("run failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(G.load(Ordering::SeqCst), 1);
        // Only the word right after the program name is expanded.
        let code = sh
            .run_args(&[os("clialias"), os("-q"), os("hi")])
            .expect("run failed");
        assert_eq!(code, ExitCode::from(2));
        assert_eq!(G.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn invalid_config_alias_is_an_error() {
        static G: AtomicUsize = AtomicUsize::new(0);
        for (name, body) in [("a b", "greet"), ("ok", "greet 'oops")] {
            let sh = aliased_shell(&G, config("badalias").alias(name, body));
            let res = sh.run_args(&[os("badalias"), os("greet")]);
            assert!(matches!(res, Err(ShellError::Internal(_))), "{res:?}");
        }
        assert_eq!(G.load(Ordering::SeqCst), 0);
    }

    // -- Custom augmentors and handlers ------------------------------------

    #[derive(Subcommand)]
    enum CustomCmds {
        Greet,
    }

    #[test]
    fn custom_handler_is_invoked() {
        static CALL_COUNT: AtomicUsize = AtomicUsize::new(0);

        let cmds: Augmentor = Arc::new(CustomCmds::augment_subcommands);
        let handler: Handler = Arc::new(|_, m| match CustomCmds::from_arg_matches(m) {
            Ok(CustomCmds::Greet) => {
                CALL_COUNT.fetch_add(1, Ordering::SeqCst);
                HANDLER_SUCCESS
            }
            Err(_) => Err(ShellError::CommandNotFound),
        });

        let sh = config("custom").cli_cmds(cmds).cli_handler(handler).build();
        let result = sh.run_args(&[os("custom"), os("greet")]);
        assert!(result.is_ok());
        assert!(CALL_COUNT.load(Ordering::SeqCst) >= 1);
    }

    #[test]
    fn handler_chain_falls_through_command_not_found() {
        static SECOND_CALLED: AtomicUsize = AtomicUsize::new(0);

        let first_handler: Handler = Arc::new(|_, _| Err(ShellError::CommandNotFound));
        let second_handler: Handler =
            Arc::new(|_, m| match BasicSharedCommands::from_arg_matches(m) {
                Ok(BasicSharedCommands::Version) => {
                    SECOND_CALLED.fetch_add(1, Ordering::SeqCst);
                    HANDLER_SUCCESS
                }
                Err(_) => Err(ShellError::CommandNotFound),
            });

        let sh = config("chain")
            .cli_handler(first_handler)
            .cli_handler(second_handler)
            .build();

        let result = sh.run_args(&[os("chain"), os("version")]);
        assert!(result.is_ok());
        assert!(SECOND_CALLED.load(Ordering::SeqCst) >= 1);
    }

    #[test]
    fn handler_chain_stops_on_non_command_not_found_error() {
        static SECOND_CALLED: AtomicUsize = AtomicUsize::new(0);

        let failing_handler: Handler = Arc::new(|_, _| Err(ShellError::Internal("fatal".into())));
        let second_handler: Handler = Arc::new(|_, _| {
            SECOND_CALLED.fetch_add(1, Ordering::SeqCst);
            HANDLER_SUCCESS
        });

        let sh = config("chain-err")
            .cli_handler(failing_handler)
            .cli_handler(second_handler)
            .build();

        let result = sh.run_args(&[os("chain-err"), os("version")]);
        match result {
            Err(ShellError::Internal(msg)) => assert_eq!(msg, "fatal"),
            other => panic!("expected Internal error, got: {other:?}"),
        }
        assert_eq!(SECOND_CALLED.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn handler_chain_first_match_wins() {
        static FIRST_CALLED: AtomicUsize = AtomicUsize::new(0);
        static SECOND_CALLED: AtomicUsize = AtomicUsize::new(0);

        let first_handler: Handler = Arc::new(|_, _| {
            FIRST_CALLED.fetch_add(1, Ordering::SeqCst);
            HANDLER_SUCCESS
        });
        let second_handler: Handler = Arc::new(|_, _| {
            SECOND_CALLED.fetch_add(1, Ordering::SeqCst);
            HANDLER_SUCCESS
        });

        let sh = config("first-wins")
            .cli_handler(first_handler)
            .cli_handler(second_handler)
            .build();

        let before_first = FIRST_CALLED.load(Ordering::SeqCst);
        let before_second = SECOND_CALLED.load(Ordering::SeqCst);

        let result = sh.run_args(&[os("first-wins"), os("version")]);
        assert!(result.is_ok());
        assert_eq!(FIRST_CALLED.load(Ordering::SeqCst), before_first + 1);
        assert_eq!(SECOND_CALLED.load(Ordering::SeqCst), before_second);
    }

    #[derive(Subcommand)]
    enum OrphanCmd {
        Orphan,
    }

    #[test]
    fn no_handler_match_returns_error() {
        let cmds: Augmentor = Arc::new(OrphanCmd::augment_subcommands);
        let never_handler: Handler = Arc::new(|_, _| Err(ShellError::CommandNotFound));

        let sh = config("nomatch")
            .cli_cmds(cmds)
            .cli_handler(never_handler)
            .build();

        let result = sh.run_args(&[os("nomatch"), os("orphan")]);
        match result {
            Err(ShellError::Internal(msg)) => {
                assert!(msg.contains("no handler matched"), "unexpected: {msg}");
            }
            other => panic!("expected Internal error, got: {other:?}"),
        }
    }

    // -- Custom augmentor adds arguments -----------------------------------

    #[derive(Parser, Debug)]
    struct ExtraArgs {
        #[arg(long, global = true)]
        dry_run: bool,
    }

    #[test]
    fn custom_args_augmentor_adds_flags() {
        static DRY_RUN_SEEN: AtomicUsize = AtomicUsize::new(0);

        let args_aug: Augmentor = Arc::new(ExtraArgs::augment_args);
        let handler: Handler = Arc::new(|_, m| {
            if m.get_flag("dry_run") {
                DRY_RUN_SEEN.fetch_add(1, Ordering::SeqCst);
            }
            HANDLER_SUCCESS
        });

        let sh = config("augargs")
            .cli_args(args_aug)
            .cli_handler(handler)
            .build();

        let result = sh.run_args(&[os("augargs"), os("--dry-run"), os("version")]);
        assert!(result.is_ok());
        assert!(DRY_RUN_SEEN.load(Ordering::SeqCst) >= 1);
    }

    // -- Shared command list -----------------------------------------------

    #[derive(Subcommand)]
    enum SharedTestCmds {
        Greet,
    }

    #[derive(Subcommand)]
    enum CliOnlyTestCmds {
        CliOnly,
    }

    #[derive(Subcommand)]
    enum ShellOnlyTestCmds {
        ShellOnly,
    }

    #[test]
    fn shared_cmds_run_from_cli() {
        static CALLS: AtomicUsize = AtomicUsize::new(0);
        let handler: Handler = Arc::new(|_, m| match SharedTestCmds::from_arg_matches(m) {
            Ok(SharedTestCmds::Greet) => {
                CALLS.fetch_add(1, Ordering::SeqCst);
                HANDLER_SUCCESS
            }
            Err(_) => Err(ShellError::CommandNotFound),
        });
        let sh = config("shared")
            .shared_cmds(Arc::new(SharedTestCmds::augment_subcommands))
            .shared_handler(handler)
            .build();
        let result = sh.run_args(&[os("shared"), os("greet")]);
        assert!(matches!(result, Ok(code) if code == ExitCode::SUCCESS));
        assert_eq!(CALLS.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn shared_args_apply_to_cli() {
        let sh = config("sharedargs")
            .shared_args(Arc::new(ExtraArgs::augment_args))
            .build();
        let result = sh.run_args(&[os("sharedargs"), os("--dry-run"), os("version")]);
        assert!(matches!(result, Ok(code) if code == ExitCode::SUCCESS));
    }

    #[test]
    fn shell_cmds_not_on_cli() {
        let sh = config("shellonly")
            .shell_cmds(Arc::new(ShellOnlyTestCmds::augment_subcommands))
            .build();
        let result = sh.run_args(&[os("shellonly"), os("shell-only")]);
        assert!(matches!(result, Ok(code) if code == ExitCode::from(2)));
    }

    // -- default_handler / prompt_handler -----------------------------------

    /// A default handler that records its calls and whether `-q` was given,
    /// and returns exit code 7 so the test can see its result come through.
    fn recording_handler(calls: Arc<AtomicUsize>, quiet: Arc<AtomicBool>) -> Handler {
        Arc::new(move |_, m| {
            calls.fetch_add(1, Ordering::SeqCst);
            quiet.store(m.get_flag("quiet"), Ordering::SeqCst);
            Ok(ExitCode::from(7))
        })
    }

    #[test]
    fn default_handler_runs_without_subcommand() {
        let calls = Arc::new(AtomicUsize::new(0));
        let quiet = Arc::new(AtomicBool::new(false));
        let sh = config("dh-args")
            .no_init_tracing()
            .default_handler(recording_handler(calls.clone(), quiet.clone()))
            .build();
        let r = sh.run_args(&[os("dh-args"), os("-q")]);
        assert!(matches!(r, Ok(code) if code == ExitCode::from(7)), "{r:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert!(
            quiet.load(Ordering::SeqCst),
            "handler didn't get the parsed args"
        );
    }

    #[test]
    fn default_handler_runs_with_no_arguments() {
        let calls = Arc::new(AtomicUsize::new(0));
        let sh = config("dh-none")
            .no_init_tracing()
            .default_handler(recording_handler(calls.clone(), Arc::default()))
            .build();
        let r = sh.run_args(&[os("dh-none")]);
        assert!(matches!(r, Ok(code) if code == ExitCode::from(7)), "{r:?}");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn default_handler_leaves_subcommands_and_help_alone() {
        let calls = Arc::new(AtomicUsize::new(0));
        let sh = config("dh-sub")
            .no_init_tracing()
            .default_handler(recording_handler(calls.clone(), Arc::default()))
            .build();
        for args in [vec!["dh-sub", "version"], vec!["dh-sub", "--help"]] {
            let args: Vec<OsString> = args.into_iter().map(os).collect();
            let r = sh.run_args(&args);
            assert!(
                matches!(r, Ok(code) if code == ExitCode::SUCCESS),
                "{args:?}: {r:?}"
            );
        }
        let clash = sh.run_args(&[os("dh-sub"), os("-i"), os("version")]);
        assert!(
            matches!(clash, Ok(code) if code == ExitCode::from(2)),
            "{clash:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn no_default_handler_keeps_usage_errors() {
        let sh = config("dh-unset").no_init_tracing().build();
        for args in [vec!["dh-unset"], vec!["dh-unset", "-q"]] {
            let args: Vec<OsString> = args.into_iter().map(os).collect();
            let r = sh.run_args(&args);
            assert!(
                matches!(r, Ok(code) if code == ExitCode::from(2)),
                "{args:?}: {r:?}"
            );
        }
    }

    /// A shell that only counts calls to `run_prompt`.
    struct FakeShell {
        prompts: AtomicUsize,
    }

    impl Shell for FakeShell {
        fn run(&self) -> Result<ExitCode, ShellError> {
            HANDLER_SUCCESS
        }
        fn run_args(&self, _: &[OsString]) -> Result<ExitCode, ShellError> {
            HANDLER_SUCCESS
        }
        fn name(&self) -> &'static str {
            "fake"
        }
        fn run_prompt(&self) -> HandlerResult {
            self.prompts.fetch_add(1, Ordering::SeqCst);
            HANDLER_SUCCESS
        }
    }

    #[test]
    fn prompt_handler_calls_run_prompt() {
        let sh = FakeShell {
            prompts: AtomicUsize::new(0),
        };
        let r = prompt_handler()(&sh, &ArgMatches::default());
        assert!(matches!(r, Ok(code) if code == ExitCode::SUCCESS), "{r:?}");
        assert_eq!(sh.prompts.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn run_prompt_default_is_an_error() {
        /// Uses the trait's default `run_prompt`.
        struct NoPrompt;
        impl Shell for NoPrompt {
            fn run(&self) -> Result<ExitCode, ShellError> {
                HANDLER_SUCCESS
            }
            fn run_args(&self, _: &[OsString]) -> Result<ExitCode, ShellError> {
                HANDLER_SUCCESS
            }
            fn name(&self) -> &'static str {
                "noprompt"
            }
        }
        let r = NoPrompt.run_prompt();
        assert!(
            matches!(&r, Err(ShellError::Internal(m)) if m.contains("no interactive prompt")),
            "{r:?}"
        );
    }

    #[test]
    fn prompt_handler_as_default_rejects_bad_line_editor_env() {
        // The variable is named after this test's own shell, so no other
        // test sees it. It fails before the prompt reads anything.
        std::env::set_var("DH_BADENV_LINE_EDITOR", "nope");
        let sh = config("dh-badenv")
            .no_init_tracing()
            .default_handler(prompt_handler())
            .build();
        let r = sh.run_args(&[os("dh-badenv")]);
        std::env::remove_var("DH_BADENV_LINE_EDITOR");
        assert!(
            matches!(&r, Err(ShellError::ArgumentError(e)) if e.to_string().contains("DH_BADENV_LINE_EDITOR")),
            "{r:?}"
        );
    }

    // -- -i / --interactive ---------------------------------------------------

    fn interactive_names(cmd: &Command) -> Option<(Option<char>, Option<String>)> {
        cmd.get_arguments()
            .find(|a| a.get_id() == INTERACTIVE_ID)
            .map(|a| (a.get_short(), a.get_long().map(str::to_string)))
    }

    fn with_cli_arg(name: &str, arg: fn() -> Arg) -> Arc<BasicShell> {
        build_basic_shell(
            config(name)
                .no_init_tracing()
                .cli_args(Arc::new(move |cmd: Command| cmd.arg(arg()))),
        )
    }

    #[test]
    fn interactive_flag_has_both_names_by_default() {
        let sh = build_basic_shell(config("i-default").no_init_tracing());
        assert_eq!(
            interactive_names(&sh.build_cmd()),
            Some((Some('i'), Some("interactive".into())))
        );
    }

    #[test]
    fn interactive_flag_leaves_the_programs_short_i_alone() {
        let sh = with_cli_arg("i-short", || {
            Arg::new("input").short('i').action(ArgAction::SetTrue)
        });
        assert_eq!(
            interactive_names(&sh.build_cmd()),
            Some((None, Some("interactive".into())))
        );
        // -i is the program's flag, so it goes with a subcommand.
        let ok = sh.run_args(&[os("i-short"), os("-i"), os("version")]);
        assert!(
            matches!(ok, Ok(code) if code == ExitCode::SUCCESS),
            "{ok:?}"
        );
        let clash = sh.run_args(&[os("i-short"), os("--interactive"), os("version")]);
        assert!(
            matches!(clash, Ok(code) if code == ExitCode::from(2)),
            "{clash:?}"
        );
    }

    #[test]
    fn interactive_flag_leaves_the_programs_long_name_alone() {
        let sh = with_cli_arg("i-long", || {
            Arg::new("mode")
                .long("interactive")
                .action(ArgAction::SetTrue)
        });
        assert_eq!(interactive_names(&sh.build_cmd()), Some((Some('i'), None)));
    }

    #[test]
    fn interactive_flag_counts_aliases_as_taken() {
        let sh = with_cli_arg("i-alias", || {
            Arg::new("x")
                .long("x")
                .short_alias('i')
                .alias("interactive")
                .action(ArgAction::SetTrue)
        });
        assert_eq!(interactive_names(&sh.build_cmd()), None);
    }

    #[test]
    fn interactive_flag_is_left_out_when_both_names_are_taken() {
        let sh = with_cli_arg("i-both", || {
            Arg::new("input")
                .short('i')
                .long("interactive")
                .action(ArgAction::SetTrue)
        });
        let cmd = sh.build_cmd();
        assert_eq!(interactive_names(&cmd), None);
        assert!(cmd.is_subcommand_required_set());
        let ok = sh.run_args(&[os("i-both"), os("-i"), os("version")]);
        assert!(
            matches!(ok, Ok(code) if code == ExitCode::SUCCESS),
            "{ok:?}"
        );
        // Without esh's flag a subcommand is still required, as before.
        let alone = sh.run_args(&[os("i-both"), os("-i")]);
        assert!(
            matches!(alone, Ok(code) if code == ExitCode::from(2)),
            "{alone:?}"
        );
    }

    #[test]
    fn interactive_flag_with_a_subcommand_is_a_usage_error() {
        let sh = build_basic_shell(config("i-sub").no_init_tracing());
        for flag in ["-i", "--interactive"] {
            let r = sh.run_args(&[os("i-sub"), os(flag), os("version")]);
            assert!(
                matches!(r, Ok(code) if code == ExitCode::from(2)),
                "{flag}: {r:?}"
            );
        }
    }

    #[test]
    fn no_subcommand_without_interactive_flag_is_a_usage_error() {
        let sh = build_basic_shell(config("i-none").no_init_tracing());
        let r = sh.run_args(&[os("i-none"), os("-q")]);
        assert!(matches!(r, Ok(code) if code == ExitCode::from(2)), "{r:?}");
    }

    fn subcommand_names(cmd: &Command) -> Vec<String> {
        cmd.get_subcommands()
            .map(|c| c.get_name().to_string())
            .collect()
    }

    #[test]
    fn build_shell_cmd_has_shared_and_shell_not_cli() {
        let sh = build_basic_shell(
            config("groups")
                .shared_cmds(Arc::new(SharedTestCmds::augment_subcommands))
                .cli_cmds(Arc::new(CliOnlyTestCmds::augment_subcommands))
                .shell_cmds(Arc::new(ShellOnlyTestCmds::augment_subcommands)),
        );
        let shell = subcommand_names(&sh.build_shell_cmd());
        for name in ["version", "exit", "greet", "shell-only"] {
            assert!(
                shell.iter().any(|n| n == name),
                "prompt lacks {name}: {shell:?}"
            );
        }
        for name in ["shell", "cli-only"] {
            assert!(
                !shell.iter().any(|n| n == name),
                "prompt has {name}: {shell:?}"
            );
        }
        let cli = subcommand_names(&sh.build_cmd());
        for name in ["version", "shell", "greet", "cli-only"] {
            assert!(cli.iter().any(|n| n == name), "CLI lacks {name}: {cli:?}");
        }
        for name in ["exit", "shell-only"] {
            assert!(!cli.iter().any(|n| n == name), "CLI has {name}: {cli:?}");
        }
    }

    // -- VFS integration ---------------------------------------------------

    #[test]
    fn vfs_lookup_error_propagates() {
        let lookup: VfsLookup = Arc::new(|_| Err(ShellError::Internal("vfs init failed".into())));
        let sh = config("vfsfail").vfs_lookup(lookup).build();
        let result = sh.run_args(&[os("vfsfail"), os("version")]);
        match result {
            Err(ShellError::Internal(msg)) => {
                assert!(msg.contains("vfs init failed"), "unexpected: {msg}");
            }
            other => panic!("expected Internal error, got: {other:?}"),
        }
    }

    fn vfs_shell(name: &str) -> Arc<dyn Shell> {
        struct RootFs;
        impl Vfs for RootFs {}
        let lookup: VfsLookup = Arc::new(|_| Ok(Box::new(RootFs)));
        config(name).vfs_lookup(lookup).build()
    }

    #[test]
    fn path_style_defaults_to_native() {
        let sh = vfs_shell("style-default");
        assert_eq!(sh.path_style(), PathStyle::native());
        let sh = config("style-novfs").build();
        assert_eq!(sh.path_style(), PathStyle::native());
    }

    #[test]
    fn path_style_flag_sets_the_style() {
        let sh = vfs_shell("style-flag");
        for style in [PathStyle::Posix, PathStyle::Windows] {
            let result = sh.run_args(&[
                os("style-flag"),
                os("--path-style"),
                os(style.name()),
                os("pwd"),
            ]);
            assert!(result.is_ok(), "{style:?}: {result:?}");
            assert_eq!(sh.path_style(), style);
        }
    }

    #[test]
    fn path_style_flag_needs_a_vfs() {
        let sh = config("style-novfs-flag").build();
        let code = sh
            .run_args(&[
                os("style-novfs-flag"),
                os("--path-style"),
                os("posix"),
                os("version"),
            ])
            .expect("usage errors are an exit code");
        assert_eq!(code, ExitCode::from(2));
    }

    /// An in-memory VFS: the folders `/` and `/d`, and the file `/d/f` with `hi`.
    struct MemFs;
    impl Vfs for MemFs {
        fn metadata(&self, path: &Path) -> Result<vfs::Metadata, ShellError> {
            if path == Path::new("/") || path == Path::new("/d") {
                Ok(vfs::Metadata::new(FileKind::Dir))
            } else if path == Path::new("/d/f") {
                Ok(vfs::Metadata::new(FileKind::File).with_len(2))
            } else {
                Err(io::Error::from(io::ErrorKind::NotFound).into())
            }
        }

        fn open(&self, path: &Path) -> Result<Box<dyn io::Read + '_>, ShellError> {
            if path == Path::new("/d/f") {
                Ok(Box::new(&b"hi"[..]))
            } else {
                Err(io::Error::from(io::ErrorKind::NotFound).into())
            }
        }
    }

    fn mem_config(name: &str) -> ShellConfig {
        let lookup: VfsLookup = Arc::new(|_| Ok(Box::new(MemFs)));
        config(name).no_init_tracing().vfs_lookup(lookup)
    }

    /// A shell over [`MemFs`] that has run once, so its VFS is open.
    fn mem_shell(name: &str) -> Arc<dyn Shell> {
        let sh = mem_config(name).build();
        let _ = sh
            .run_args(&[os(name), os("version")])
            .expect("should work");
        sh
    }

    #[test]
    fn handlers_read_the_vfs() {
        use std::io::Read;
        static READ: Mutex<String> = Mutex::new(String::new());
        let handler: Handler = Arc::new(|sh: &dyn Shell, _: &ArgMatches| {
            let path = sh.resolve_path("d/./f")?;
            sh.with_vfs(&mut |fs| {
                let mut text = String::new();
                fs.open(&path)?.read_to_string(&mut text)?;
                *READ.lock().expect("should work") = text;
                Ok(())
            })?;
            HANDLER_SUCCESS
        });
        let sh = mem_config("vfsread").cli_handler(handler).build();
        assert!(sh.run_args(&[os("vfsread"), os("version")]).is_ok());
        assert_eq!(*READ.lock().expect("should work"), "hi");
    }

    #[test]
    fn nested_with_vfs_is_an_error() {
        let sh = mem_shell("vfsnested");
        let mut inner = None;
        sh.with_vfs(&mut |_| {
            inner = Some(sh.with_vfs(&mut |_| Ok(())));
            Ok(())
        })
        .expect("should work");
        let err = inner.expect("inner call ran").expect_err("should fail");
        assert!(err.to_string().contains("already in use"), "{err}");
        // Free again afterwards.
        assert!(sh.with_vfs(&mut |_| Ok(())).is_ok());
    }

    #[test]
    fn with_vfs_errors_are_passed_on() {
        let sh = mem_shell("vfsfail-inner");
        let err = sh
            .with_vfs(&mut |_| Err(ShellError::Internal("inner".into())))
            .expect_err("should fail");
        assert!(err.to_string().contains("inner"), "{err}");
        assert!(sh.with_vfs(&mut |_| Ok(())).is_ok());
    }

    #[test]
    fn with_vfs_waits_for_other_threads() {
        let sh = build_basic_shell(mem_config("vfsthreads"));
        let _ = sh
            .run_args(&[os("vfsthreads"), os("version")])
            .expect("should work");
        std::thread::scope(|s| {
            let handles: Vec<_> = (0..8).map(|_| s.spawn(|| sh.resolve_path("d/f"))).collect();
            for h in handles {
                assert_eq!(
                    h.join().expect("thread panicked").expect("should work"),
                    Path::new("/d/f")
                );
            }
        });
    }

    #[test]
    fn set_cwd_changes_where_paths_start() {
        let sh = mem_shell("vfscd");
        assert_eq!(sh.cwd().expect("should work"), Path::new("/"));
        sh.set_cwd(&sh.resolve_path("d").expect("should work"))
            .expect("should work");
        assert_eq!(sh.cwd().expect("should work"), Path::new("/d"));
        assert_eq!(
            sh.resolve_path("f").expect("should work"),
            Path::new("/d/f")
        );
        assert_eq!(sh.resolve_path("..").expect("should work"), Path::new("/"));
        assert_eq!(sh.resolve_path("/").expect("should work"), Path::new("/"));
    }

    #[test]
    fn set_cwd_refuses_files_missing_and_partial_paths() {
        let sh = mem_shell("vfscd-bad");
        sh.set_cwd(Path::new("/d")).expect("should work");
        for bad in ["/d/f", "/nope", "d", "/d/.."] {
            assert!(sh.set_cwd(Path::new(bad)).is_err(), "{bad}");
        }
        let err = sh.set_cwd(Path::new("/d/f")).expect_err("should fail");
        assert!(err.to_string().contains("not a folder"), "{err}");
        assert_eq!(sh.cwd().expect("should work"), Path::new("/d"));
    }

    #[test]
    fn each_run_starts_at_the_top() {
        let sh = mem_shell("vfsreset");
        sh.set_cwd(Path::new("/d")).expect("should work");
        let _ = sh
            .run_args(&[os("vfsreset"), os("version")])
            .expect("should work");
        assert_eq!(sh.cwd().expect("should work"), Path::new("/"));
    }

    #[test]
    fn vfs_methods_need_a_vfs() {
        let plain = config("novfs").build();
        let opened_later = mem_config("notyet").build();
        assert!(plain.cwd().is_err());
        assert!(plain.set_cwd(Path::new("/")).is_err());
        assert!(plain.resolve_path("x").is_err());
        for sh in [&plain, &opened_later] {
            let err = sh.with_vfs(&mut |_| Ok(())).expect_err("should fail");
            assert!(err.to_string().contains("has no VFS"), "{err}");
        }
    }

    #[test]
    fn vfs_methods_default_to_errors() {
        let sh = FakeShell {
            prompts: AtomicUsize::new(0),
        };
        assert!(sh.with_vfs(&mut |_| Ok(())).is_err());
        assert!(sh.cwd().is_err());
        assert!(sh.set_cwd(Path::new("/")).is_err());
        let err = sh.resolve_path("x").expect_err("should fail");
        assert!(err.to_string().contains("fake has no VFS"), "{err}");
    }

    #[test]
    fn builtin_cat_and_ls_use_the_vfs() {
        let sh = mem_shell("vfscmds");
        let run = |args: &[&str]| {
            let mut all = vec![os("vfscmds")];
            all.extend(args.iter().map(|a| os(a)));
            sh.run_args(&all)
        };
        assert!(run(&["cat", "/d/f"]).is_ok());
        let err = run(&["cat", "/d/nope"]).expect_err("should fail");
        assert!(matches!(&err, ShellError::Io(e) if e.kind() == io::ErrorKind::NotFound));
        assert!(err.to_string().contains("nope"), "{err}");
        // A file is listed by its name; MemFs can't list folders.
        assert!(run(&["ls", "/d/f"]).is_ok());
        let err = run(&["ls"]).expect_err("should fail");
        assert!(matches!(&err, ShellError::Io(e) if e.kind() == io::ErrorKind::Unsupported));
    }

    // -- Verbose / quiet flags ---------------------------------------------

    #[test]
    fn verbose_flag_accepted() {
        let sh = config("test-verbose").build();
        let result = sh.run_args(&[os("test-verbose"), os("-v"), os("version")]);
        assert!(result.is_ok());
    }

    #[test]
    fn quiet_flag_accepted() {
        let sh = config("test-quiet").build();
        let result = sh.run_args(&[os("test-quiet"), os("-q"), os("version")]);
        assert!(result.is_ok());
    }

    #[test]
    fn multiple_verbose_flags_accepted() {
        let sh = config("test-vvv").build();
        let result = sh.run_args(&[os("test-vvv"), os("-vvv"), os("version")]);
        assert!(result.is_ok());
    }

    // -- Edge cases --------------------------------------------------------

    #[test]
    fn build_returns_arc_dyn_shell() {
        let sh: Arc<dyn Shell> = config("dyn").build();
        // Confirm it can be cloned and shared
        let sh2 = Arc::clone(&sh);
        drop(sh2);
    }

    #[test]
    fn multiple_shells_coexist() {
        let sh1 = config("shell-a").build();
        let sh2 = config("shell-b").build();
        let r1 = sh1.run_args(&[os("shell-a"), os("version")]);
        let r2 = sh2.run_args(&[os("shell-b"), os("version")]);
        assert!(r1.is_ok());
        assert!(r2.is_ok());
    }

    // -- Concurrent VFS access ---------------------------------------------

    fn build_basic_shell(cfg: ShellConfig) -> Arc<BasicShell> {
        BasicShell::new(cfg)
    }

    #[test]
    fn concurrent_version_from_multiple_threads() {
        let sh = build_basic_shell(config("concurrent").no_init_tracing());

        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for _ in 0..8 {
                handles.push(s.spawn(|| sh.run_args(&[os("concurrent"), os("version")])));
            }
            for h in handles {
                assert!(h.join().expect("thread panicked").is_ok());
            }
        });
    }

    #[test]
    fn concurrent_vfs_access_from_multiple_threads() {
        struct TestFs;
        impl Vfs for TestFs {}

        let lookup: VfsLookup = Arc::new(|_| Ok(Box::new(TestFs)));
        let sh = build_basic_shell(
            config("concurrent-vfs")
                .no_init_tracing()
                .vfs_lookup(lookup),
        );

        // Initialize VFS via pwd
        let r = sh.run_args(&[os("concurrent-vfs"), os("pwd")]);
        assert!(r.is_ok());

        // Run pwd concurrently from multiple threads
        std::thread::scope(|s| {
            let mut handles = Vec::new();
            for _ in 0..8 {
                handles.push(s.spawn(|| sh.run_args(&[os("concurrent-vfs"), os("pwd")])));
            }
            for h in handles {
                assert!(h.join().expect("thread panicked").is_ok());
            }
        });
    }

    // -- die! macro --------------------------------------------------------

    #[test]
    fn die_with_message_returns_fatal_error() {
        fn trigger() -> Result<(), ShellError> {
            die!("something broke");
        }
        match trigger() {
            Err(ShellError::Fatal(msg)) => assert_eq!(msg, "something broke"),
            other => panic!("expected Fatal, got: {other:?}"),
        }
    }

    #[test]
    fn die_with_format_args_returns_fatal_error() {
        fn trigger() -> Result<(), ShellError> {
            die!("code {}", 42);
        }
        match trigger() {
            Err(ShellError::Fatal(msg)) => assert_eq!(msg, "code 42"),
            other => panic!("expected Fatal, got: {other:?}"),
        }
    }

    #[test]
    fn die_no_args_returns_fatal_exiting() {
        fn trigger() -> Result<(), ShellError> {
            die!();
        }
        match trigger() {
            Err(ShellError::Fatal(msg)) => assert_eq!(msg, "Exiting"),
            other => panic!("expected Fatal, got: {other:?}"),
        }
    }

    // -- shell_config! macro -----------------------------------------------

    #[test]
    fn shell_config_macro_with_name() {
        let cfg = shell_config!("my-test-shell");
        let sh = cfg.build();
        let result = sh.run_args(&[os("my-test-shell"), os("version")]);
        assert!(result.is_ok());
    }

    #[test]
    fn shell_config_macro_with_custom_name() {
        let cfg = shell_config!("another-shell");
        let sh = cfg.no_init_tracing().build();
        let result = sh.run_args(&[os("another-shell"), os("version")]);
        assert!(result.is_ok());
    }

    // -- no_init_tracing ---------------------------------------------------

    #[test]
    fn no_init_tracing_skips_subscriber_setup() {
        let sh = config("no-trace").no_init_tracing().build();
        // Should succeed without touching the global subscriber
        let result = sh.run_args(&[os("no-trace"), os("version")]);
        assert!(result.is_ok());
    }
}
