use std::path::{Path, PathBuf};

use clap::{
    error::ErrorKind, Arg, ArgAction, ArgMatches, Args, Command, FromArgMatches, Parser, Subcommand,
};
use thiserror::Error;

use std::ffi::OsString;
use std::io::{self, IsTerminal};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread::ThreadId;

use tracing::info;

use crate::alias::{self, Aliases};
use crate::embed::{
    write_to_terminal, EndAction, FailedLine, LineFailedHook, LineFailure, LineSource,
    NormalOutput, OutputKind, PromptEndHook, PromptOutput, PromptText,
};
use crate::ls::{self, at_path};
use crate::parse::CommandLine;
use crate::parse::Quoting;
use crate::path_style::PathStyle;
use crate::repl::{choose_input, open_source, InputMethod, LoopStep};
use crate::vfs::{self, Vfs, VfsLookup};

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

    /// Run the prompt like [`run_prompt`](Self::run_prompt), but on the
    /// program's own `source` of lines. Aliases, quoting, `exit` and errors
    /// work the same.
    ///
    /// `interactive` says whether a person is typing. If it is false, the
    /// exit code is 1 when any line failed, as with piped input.
    ///
    /// `output` gets everything esh writes while the prompt runs. With
    /// `None` that goes to stdout and stderr, or, inside another prompt, to
    /// that prompt's output.
    ///
    /// A shell runs one prompt at a time; use a shell per prompt to run
    /// several at once. The VFS commands need a VFS opened by
    /// [`run`](Self::run) or [`run_args`](Self::run_args), so call this from
    /// a handler if the shell has one.
    ///
    /// # Errors
    ///
    /// The source can no longer read, a handler returned
    /// [`ShellError::Fatal`], or the shell has an invalid alias. The
    /// default implementation is for shells without a prompt and always
    /// returns [`ShellError::Internal`].
    fn run_prompt_with(
        &self,
        source: &mut dyn LineSource,
        interactive: bool,
        output: Option<Arc<dyn PromptOutput>>,
    ) -> HandlerResult {
        let _ = (source, interactive, output);
        Err(ShellError::Internal(format!(
            "{} has no interactive prompt",
            self.name()
        )))
    }

    /// Write to the running prompt's [`PromptOutput`], or to stdout and
    /// stderr if there is none. Handlers that use this instead of
    /// `println!` also work when a program embeds the prompt.
    ///
    /// # Errors
    ///
    /// The output can't be written.
    fn write_output(&self, kind: OutputKind, bytes: &[u8]) -> Result<(), ShellError> {
        Ok(write_to_terminal(kind, bytes)?)
    }

    /// The prompt line that is running, as typed, before aliases are
    /// expanded. Handlers can use it to show or keep what the user wrote.
    ///
    /// `None` when no line is running: for a command given on the command
    /// line, and in hooks called between lines, such as
    /// [`ShellConfig::prompt_text`]. In a prompt opened inside another, it is
    /// the inner prompt's line. The default implementation is for shells
    /// without a prompt and always returns `None`.
    fn current_line(&self) -> Option<String> {
        None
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
        let message = format!("{}\n", error_message(name, &e));
        // Not `eprintln!`, which panics if stderr can't be written. The exit
        // code still tells.
        let _ = write_to_terminal(OutputKind::Error, message.as_bytes());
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
    /// The prompt text ([`ShellConfig::prompt_text`]); `{name}> ` if unset.
    prompt_text: Option<PromptText>,
    /// Asked before the prompt ends ([`ShellConfig::on_prompt_end`]).
    end_hook: Option<PromptEndHook>,
    /// Told about every failed line ([`ShellConfig::on_line_failed`]).
    line_failed_hook: Option<LineFailedHook>,
    /// The aliases of the running prompt session (`alias`, `unalias`).
    aliases: Mutex<Aliases>,
    /// Where the running prompt's output goes; the terminal if unset.
    output: Mutex<Option<Arc<dyn PromptOutput>>>,
    /// The prompt line that is running ([`Shell::current_line`]).
    line: Mutex<Option<String>>,
}

/// Puts the previous running line back when a line or a prompt ends, however
/// it ends.
struct LineGuard<'a> {
    shell: &'a BasicShell,
    previous: Option<String>,
}

impl Drop for LineGuard<'_> {
    fn drop(&mut self) {
        let previous = self.previous.take();
        self.shell.swap_line(previous);
    }
}

/// Puts the shell's previous output back when a prompt ends, however it ends.
struct OutputGuard<'a> {
    shell: &'a BasicShell,
    previous: Option<Arc<dyn PromptOutput>>,
}

impl Drop for OutputGuard<'_> {
    fn drop(&mut self) {
        let previous = self.previous.take();
        drop(self.shell.swap_output(previous));
    }
}

/// Puts the aliases of the outer prompt back when a prompt ends, however it
/// ends.
struct AliasGuard<'a> {
    shell: &'a BasicShell,
    previous: Aliases,
}

impl Drop for AliasGuard<'_> {
    fn drop(&mut self) {
        // If the lock is poisoned, every later use of the aliases reports it.
        if let Ok(mut aliases) = self.shell.lock_aliases() {
            std::mem::swap(&mut *aliases, &mut self.previous);
        }
    }
}

/// Marks this thread as using the VFS, until dropped. Drop it before the
/// lock on the VFS, or it could clear the next thread's mark.
struct VfsOwnerGuard<'a>(&'a BasicShell);

impl<'a> VfsOwnerGuard<'a> {
    fn new(shell: &'a BasicShell) -> Result<Self, ShellError> {
        *shell.lock_vfs_owner()? = Some(std::thread::current().id());
        Ok(Self(shell))
    }
}

impl Drop for VfsOwnerGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut owner) = self.0.lock_vfs_owner() {
            *owner = None;
        }
    }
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
            sh.write_text(
                OutputKind::Normal,
                format_args!("{} {}\n", sh.pkg_name, sh.version),
            )?;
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
    Ls(ls::LsArgs),
    /// Print the contents of files
    Cat(CatArgs),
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
        Ok(VfsSharedCommands::Ls(args)) => ls::run(sh, &args),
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

fn vfs_pwd(sh: &dyn Shell) -> HandlerResult {
    let cwd = sh.cwd()?;
    let text = format!("{}\n", sh.path_style().display(&cwd));
    sh.write_output(OutputKind::Normal, text.as_bytes())?;
    HANDLER_SUCCESS
}

fn vfs_cd(sh: &dyn Shell, input: Option<&str>) -> HandlerResult {
    let path = sh.resolve_path(input.unwrap_or("/"))?;
    sh.set_cwd(&path)?;
    HANDLER_SUCCESS
}

fn vfs_cat(sh: &dyn Shell, inputs: &[String]) -> HandlerResult {
    let style = sh.path_style();
    for input in inputs {
        let path = sh.resolve_path(input)?;
        sh.with_vfs(&mut |fs| {
            let mut file = fs.open(&path)?;
            io::copy(&mut file, &mut NormalOutput(sh))?;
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
            prompt_text,
            end_hook,
            line_failed_hook,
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
                output: Mutex::new(None),
                line: Mutex::new(None),
                config_aliases,
                alias_error,
                default_handler,
                prompt_text,
                end_hook,
                line_failed_hook,
            }
        })
    }

    fn lock_cwd(&self) -> Result<MutexGuard<'_, PathBuf>, ShellError> {
        self.cwd
            .lock()
            .map_err(|e| ShellError::Internal(format!("cwd mutex poisoned: {e}")))
    }

    /// Lock the VFS, also after a panic in code that was using it. That code
    /// only had a shared reference, so it can't have left the VFS half
    /// changed; a backend with locks of its own has to look after those.
    fn lock_vfs(&self) -> MutexGuard<'_, Option<Box<dyn Vfs>>> {
        self.vfs.lock().unwrap_or_else(PoisonError::into_inner)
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
        // Set after the program's own args, so `--version` matches the `version` command
        // even when the program's `#[command(version)]` set the plain Cargo version.
        let cmd = Self::augment(cmd, &[&self.shared_group, &self.cli_group])
            .version(self.version.clone());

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
    /// shared or prompt-only command, until `exit` or end of input. It starts
    /// with the aliases from the config and has its own from then on.
    ///
    /// Returns success, or exit code 1 when `interactive` is false and a
    /// line failed, so scripts piped into the prompt notice errors.
    fn run_repl(&self, src: &mut dyn LineSource, interactive: bool) -> HandlerResult {
        self.exit_requested.store(false, Ordering::SeqCst);
        let previous = std::mem::replace(&mut *self.lock_aliases()?, self.config_aliases.clone());
        let _restore = AliasGuard {
            shell: self,
            previous,
        };
        // Between this prompt's lines none is running, even inside another's.
        let _outer_line = self.set_line(None);
        // Built once and reused for every line.
        let mut cmd = self.build_shell_cmd();
        let on_end = |end| {
            self.end_hook
                .as_ref()
                .map_or(EndAction::End, |hook| hook(self, end))
        };
        let on_failed = |failed: FailedLine<'_>, message: Option<&str>| {
            if let Some(message) = message {
                self.report_error(message);
            }
            if let Some(hook) = &self.line_failed_hook {
                hook(self, failed);
            }
        };
        let prompt = || {
            self.prompt_text
                .as_ref()
                .map_or_else(|| format!("{}> ", self.name), |text| text(self))
        };

        let all_ok = crate::repl::run_loop(
            src,
            prompt,
            self.quoting,
            on_failed,
            interactive,
            on_end,
            |typed, line| {
                let _running = self.set_line(Some(typed.to_string()));
                let expanded = self.lock_aliases().and_then(|a| a.expand(line));
                let words = match expanded {
                    Ok(words) => words,
                    Err(e) => {
                        self.report_error(&e.to_string());
                        return Ok(LoopStep::Failed(LineFailure::Alias));
                    }
                };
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
                                self.write_text(OutputKind::Normal, &e)?;
                                LoopStep::Continue
                            }
                            _ => {
                                // Still a usage error if it can't be shown.
                                if let Err(e) = self.write_text(OutputKind::Error, e.render()) {
                                    self.report_error(&e.to_string());
                                }
                                LoopStep::Failed(LineFailure::Usage)
                            }
                        });
                    }
                };
                let code = self.dispatch(&[&self.shell_group, &self.shared_group], &matches)?;
                // Taken, not just read: the end hook may keep the prompt going.
                if self.exit_requested.swap(false, Ordering::SeqCst) {
                    Ok(LoopStep::Exit)
                } else if code == ExitCode::SUCCESS {
                    Ok(LoopStep::Continue)
                } else {
                    Ok(LoopStep::Failed(LineFailure::HandlerExitCode))
                }
            },
        )?;

        if all_ok || interactive {
            HANDLER_SUCCESS
        } else {
            Ok(ExitCode::from(1))
        }
    }

    /// Write `text` as it is, with no newline added.
    fn write_text(&self, kind: OutputKind, text: impl std::fmt::Display) -> Result<(), ShellError> {
        self.write_output(kind, text.to_string().as_bytes())
    }

    /// Report an error as `<name>: <message>`. If even that can't be
    /// written there is nowhere left to say so but the log.
    fn report_error(&self, message: &str) {
        let name = &self.name;
        if let Err(e) = self.write_text(OutputKind::Error, format_args!("{name}: {message}\n")) {
            tracing::debug!("can't write error message: {e}");
        }
    }

    /// Set where output goes and return the previous place.
    fn swap_output(&self, new: Option<Arc<dyn PromptOutput>>) -> Option<Arc<dyn PromptOutput>> {
        // The value is always whole, so a panic elsewhere can't have broken it.
        let mut output = self.output.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *output, new)
    }

    /// Set the running line and return the previous one.
    fn swap_line(&self, new: Option<String>) -> Option<String> {
        // The value is always whole, so a panic elsewhere can't have broken it.
        let mut line = self.line.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::replace(&mut *line, new)
    }

    /// Set the running line until the returned guard is dropped.
    fn set_line(&self, new: Option<String>) -> LineGuard<'_> {
        LineGuard {
            shell: self,
            previous: self.swap_line(new),
        }
    }

    fn lock_aliases(&self) -> Result<std::sync::MutexGuard<'_, Aliases>, ShellError> {
        self.aliases
            .lock()
            .map_err(|e| ShellError::Internal(format!("alias mutex poisoned: {e}")))
    }

    /// The `alias` command: define `NAME=VALUE`, show `NAME`, or list all.
    fn alias_command(&self, defs: &[String]) -> HandlerResult {
        let show = |name: &str, body: &str| {
            format!("alias {}\n", alias::definition(name, body, self.quoting))
        };
        // Written after the lock is released: the output may be the
        // program's and may use the shell.
        let mut aliases = self.lock_aliases()?;
        let results: Vec<Result<String, String>> = if defs.is_empty() {
            aliases.iter().map(|(n, b)| Ok(show(n, b))).collect()
        } else {
            defs.iter()
                .map(|def| match def.split_once('=') {
                    Some((name, body)) => aliases.set(name, body).map(|()| String::new()),
                    None => aliases
                        .get(def)
                        .map(|body| show(def, body))
                        .ok_or_else(|| format!("{def}: not found")),
                })
                .collect()
        };
        drop(aliases);

        let mut code = ExitCode::SUCCESS;
        for result in results {
            match result {
                Ok(text) if text.is_empty() => {}
                Ok(text) => self.write_text(OutputKind::Normal, text)?,
                Err(e) => {
                    self.report_error(&format!("alias: {e}"));
                    code = ExitCode::from(1);
                }
            }
        }
        Ok(code)
    }

    /// The `unalias` command: remove the named aliases, or all of them.
    fn unalias_command(&self, all: bool, names: &[String]) -> HandlerResult {
        let mut aliases = self.lock_aliases()?;
        if all {
            aliases.clear();
            return HANDLER_SUCCESS;
        }
        let missing: Vec<&String> = names.iter().filter(|n| !aliases.remove(n)).collect();
        drop(aliases);
        for name in &missing {
            self.report_error(&format!("unalias: {name}: not found"));
        }
        Ok(if missing.is_empty() {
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
        let guard = self.lock_vfs();
        let fs = guard.as_deref().ok_or_else(|| no_vfs(&self.name))?;
        // Both are released if `f` panics, the owner first.
        let owner = VfsOwnerGuard::new(self)?;
        let result = f(fs);
        drop(owner);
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

    fn run_prompt_with(
        &self,
        source: &mut dyn LineSource,
        interactive: bool,
        output: Option<Arc<dyn PromptOutput>>,
    ) -> HandlerResult {
        // `run_args` checks this too, but may never have been called.
        if let Some(e) = &self.alias_error {
            return Err(ShellError::Internal(e.clone()));
        }
        let _restore = output.map(|output| OutputGuard {
            shell: self,
            previous: self.swap_output(Some(output)),
        });
        self.run_repl(source, interactive)
    }

    fn current_line(&self) -> Option<String> {
        self.line
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn write_output(&self, kind: OutputKind, bytes: &[u8]) -> Result<(), ShellError> {
        // Not locked while writing: the program's output may use the shell.
        let output = self
            .output
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        match output {
            Some(output) => output.write(kind, bytes)?,
            None => write_to_terminal(kind, bytes)?,
        }
        Ok(())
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
                    self.write_text(OutputKind::Normal, &e)?;
                    return Ok(ExitCode::SUCCESS);
                }
                _ => {
                    self.write_text(
                        OutputKind::Error,
                        format_args!("Invalid usage: {}\n", e.render()),
                    )?;
                    return Ok(ExitCode::from(2));
                }
            },
        };
        let action = match self.check_interactive(&matches) {
            Ok(a) => a,
            Err(e) => {
                self.write_text(
                    OutputKind::Error,
                    format_args!("Invalid usage: {}\n", e.render()),
                )?;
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
                // Only a warning, so failing to write it doesn't matter.
                let _ = self.write_text(
                    OutputKind::Error,
                    format_args!("warning: logging init failed: {e}\n"),
                );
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
            *self.lock_vfs() = Some(vfs);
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
    prompt_text: Option<PromptText>,
    end_hook: Option<PromptEndHook>,
    line_failed_hook: Option<LineFailedHook>,
}

/// Create a [`ShellConfig`] with Cargo metadata filled in automatically.
///
/// With the `git-version` feature (on by default) the version names the commit the program
/// was built from: `1.2.3 (3acc79c0c 2026-11-05)`.
///
/// - `shell_config!()` — derives the shell name from the running binary.
/// - `shell_config!("name")` — uses the given name explicitly.
#[macro_export]
macro_rules! shell_config {
    ($name:expr) => {{
        ShellConfig::new($name, env!("CARGO_PKG_NAME"), $crate::__esh_pkg_version!())
    }};

    () => {{
        let name = esh::get_cmd_basename(env!("CARGO_BIN_NAME"));
        esh::ShellConfig::new(name, env!("CARGO_PKG_NAME"), $crate::__esh_pkg_version!())
    }};
}

// The program's version, for `shell_config!`. The feature check has to sit on the
// definition: `shell_config!` expands in the program's crate, where `cfg!(feature = ..)`
// would test the program's features instead of esh's.

/// The program's version with its git commit (`git-version` feature).
#[cfg(feature = "git-version")]
#[doc(hidden)]
#[macro_export]
macro_rules! __esh_pkg_version {
    () => {
        $crate::esh_version::git_version!()
    };
}

/// The program's version from Cargo (`git-version` feature off).
#[cfg(not(feature = "git-version"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __esh_pkg_version {
    () => {
        env!("CARGO_PKG_VERSION")
    };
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
            prompt_text: None,
            end_hook: None,
            line_failed_hook: None,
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

    /// Choose the prompt text. `text` is called before every line, so it can
    /// show state that handlers have changed. The default is `{name}> `.
    ///
    /// ```rust,ignore
    /// cfg.prompt_text(Arc::new(move |sh| {
    ///     format!("{} ({})> ", sh.name(), pending.load(Ordering::SeqCst))
    /// }))
    /// ```
    pub fn prompt_text(mut self, text: PromptText) -> Self {
        self.prompt_text = Some(text);
        self
    }

    /// Call `hook` when the prompt is about to end, at `exit` or at end of
    /// input (Ctrl-D). It can warn about unsaved work and keep an
    /// interactive prompt running by returning [`EndAction::Continue`]. It
    /// is not called when the prompt ends with an error, such as
    /// [`die!`](crate::die) in a handler.
    ///
    /// ```rust,ignore
    /// cfg.on_prompt_end(Arc::new(move |sh, end| {
    ///     // Handlers set `warned` back to false at every change.
    ///     if end.can_continue && unsaved() && !warned.swap(true, Ordering::SeqCst) {
    ///         let _ = sh.write_output(OutputKind::Error, b"not saved; exit again to leave\n");
    ///         return EndAction::Continue;
    ///     }
    ///     EndAction::End
    /// }))
    /// ```
    pub fn on_prompt_end(mut self, hook: PromptEndHook) -> Self {
        self.end_hook = Some(hook);
        self
    }

    /// Call `hook` once for every line at the prompt that fails, after esh
    /// has reported the error, at an interactive prompt and with piped input.
    /// It gets the line as typed and the [`LineFailure`]: that includes lines
    /// no handler sees, such as a mistyped command. A program that groups
    /// changes can use it to refuse a later `commit`.
    ///
    /// The hook only learns about the failure: the prompt goes on, and the
    /// exit code stays the same. A line that shows help or the version isn't
    /// a failure. That includes a command that shows its help when its
    /// arguments are missing (clap's `arg_required_else_help`).
    ///
    /// It is not called when the prompt itself ends with an error: [`die!`](crate::die)
    /// in a handler, or a source that can no longer read. If a handler opens
    /// a prompt inside the prompt, the hook is called for that one's lines
    /// too, and then for the outer line if it fails as a result.
    ///
    /// ```rust,ignore
    /// cfg.on_line_failed(Arc::new(move |_sh, _failed| {
    ///     // `begin` sets this back to false; `commit` refuses while it is true.
    ///     group_broken.store(true, Ordering::SeqCst);
    /// }))
    /// ```
    pub fn on_line_failed(mut self, hook: LineFailedHook) -> Self {
        self.line_failed_hook = Some(hook);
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
    use crate::embed::{EndReason, PromptEnd};
    use crate::repl::StdinSource;
    use crate::vfs::FileKind;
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
        let mut src = StdinSource::new(std::io::Cursor::new(script.as_bytes().to_vec()), None);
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

    /// Returns the given reads in order, then end of input, and records the
    /// prompt text it got for each.
    struct ScriptSource {
        reads: std::collections::VecDeque<Result<Option<String>, ShellError>>,
        prompts: Vec<String>,
    }

    impl ScriptSource {
        fn lines(lines: &[&str]) -> Self {
            Self::reads(lines.iter().map(|l| Ok(Some((*l).to_string()))))
        }

        fn reads(reads: impl IntoIterator<Item = Result<Option<String>, ShellError>>) -> Self {
            Self {
                reads: reads.into_iter().collect(),
                prompts: Vec::new(),
            }
        }
    }

    impl LineSource for ScriptSource {
        fn read_line(&mut self, prompt: &str) -> Result<Option<String>, ShellError> {
            self.prompts.push(prompt.to_string());
            self.reads.pop_front().unwrap_or(Ok(None))
        }
    }

    /// A shell named `t` whose prompt-only `ping` command runs `ping`.
    fn ping_config(
        ping: impl Fn(&dyn Shell) -> HandlerResult + Send + Sync + 'static,
    ) -> ShellConfig {
        config("t")
            .no_init_tracing()
            .quoting(Quoting::Posix)
            .shell_cmds(Arc::new(PingCmds::augment_subcommands))
            .shell_handler(Arc::new(move |sh, m| match PingCmds::from_arg_matches(m) {
                Ok(PingCmds::Ping) => ping(sh),
                Err(_) => Err(ShellError::CommandNotFound),
            }))
    }

    /// [`ping_config`] with a handler that counts the calls in `pings`.
    fn ping_counter(pings: &Arc<AtomicUsize>) -> ShellConfig {
        let pings = Arc::clone(pings);
        ping_config(move |_| {
            pings.fetch_add(1, Ordering::SeqCst);
            HANDLER_SUCCESS
        })
    }

    #[test]
    fn prompt_text_is_asked_before_every_line() {
        let pings = Arc::new(AtomicUsize::new(0));
        let shown = Arc::clone(&pings);
        let sh = build_basic_shell(ping_counter(&pings).prompt_text(Arc::new(move |sh| {
            format!("{} n={}> ", sh.name(), shown.load(Ordering::SeqCst))
        })));
        let mut src = ScriptSource::lines(&["ping", "ping"]);
        let _ = sh.run_repl(&mut src, true).expect("repl failed");
        // The last one is for the read that found the end of the input.
        assert_eq!(src.prompts, ["t n=0> ", "t n=1> ", "t n=2> "]);
    }

    #[test]
    fn prompt_text_defaults_to_the_name() {
        let sh = build_basic_shell(config("t").no_init_tracing());
        let mut src = ScriptSource::lines(&[]);
        let _ = sh.run_repl(&mut src, true).expect("repl failed");
        assert_eq!(src.prompts, ["t> "]);
    }

    /// Keeps what the shell writes, in order.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<(OutputKind, Vec<u8>)>>);

    impl Recorder {
        fn text(&self, kind: OutputKind) -> String {
            let writes = self.0.lock().expect("recorder lock").clone();
            let bytes = writes
                .into_iter()
                .filter(|(k, _)| *k == kind)
                .flat_map(|(_, b)| b)
                .collect();
            String::from_utf8(bytes).expect("UTF-8 output")
        }
    }

    impl PromptOutput for Recorder {
        fn write(&self, kind: OutputKind, bytes: &[u8]) -> io::Result<()> {
            self.0
                .lock()
                .expect("recorder lock")
                .push((kind, bytes.to_vec()));
            Ok(())
        }
    }

    /// Run `lines` at `sh`'s prompt and return what the shell wrote.
    fn record(sh: &dyn Shell, lines: &[&str]) -> Arc<Recorder> {
        let out = Arc::new(Recorder::default());
        let mut src = ScriptSource::lines(lines);
        let _ = sh
            .run_prompt_with(&mut src, true, Some(out.clone()))
            .expect("prompt failed");
        out
    }

    #[test]
    fn embedded_prompt_sends_everything_to_the_output() {
        let pings = Arc::new(AtomicUsize::new(0));
        let shown = Arc::clone(&pings);
        let sh = ping_counter(&pings)
            .prompt_text(Arc::new(move |_| {
                format!("n={}> ", shown.load(Ordering::SeqCst))
            }))
            .build();
        let mut src = ScriptSource::reads(
            [
                "help",
                "ping",
                "version",
                "nope",
                "alias x=version",
                "alias",
                "unalias gone",
                "unterminated '",
            ]
            .map(|l| Ok(Some(l.to_string())))
            .into_iter()
            .chain([Err(ShellError::InvalidInput("too long".into()))]),
        );
        let out = Arc::new(Recorder::default());
        let code = sh
            .run_prompt_with(&mut src, true, Some(out.clone()))
            .expect("prompt failed");
        assert_eq!(code, ExitCode::SUCCESS);

        assert_eq!(src.prompts.first().map(String::as_str), Some("n=0> "));
        assert_eq!(src.prompts.last().map(String::as_str), Some("n=1> "));
        let normal = out.text(OutputKind::Normal);
        for part in ["Usage:", "test-pkg 0.0.1\n", "alias x='version'\n"] {
            assert!(normal.contains(part), "{part:?} not in {normal:?}");
        }
        let error = out.text(OutputKind::Error);
        for part in ["'nope'", "t: unalias: gone: not found\n", "t: too long\n"] {
            assert!(error.contains(part), "{part:?} not in {error:?}");
        }
        // The unterminated quote, reported by the loop
        assert_eq!(error.matches("\nt: ").count(), 3, "{error:?}");
    }

    #[test]
    fn vfs_commands_write_to_the_output() {
        let out = Arc::new(Recorder::default());
        let sink = Arc::clone(&out);
        let sh = mem_config("t")
            .default_handler(Arc::new(move |sh, _| {
                let mut src = ScriptSource::lines(&["cd d", "pwd", "ls f", "cat f"]);
                sh.run_prompt_with(&mut src, false, Some(sink.clone()))
            }))
            .build();
        let code = sh.run_args(&[os("t"), os("--path-style"), os("posix")]);
        assert_eq!(code.expect("run failed"), ExitCode::SUCCESS);
        assert_eq!(out.text(OutputKind::Normal), "/d\nf\nhi");
        assert_eq!(out.text(OutputKind::Error), "");
    }

    #[test]
    fn handlers_can_write_to_the_output() {
        let sh = ping_config(|sh| {
            sh.write_output(OutputKind::Normal, b"pong\n")?;
            HANDLER_SUCCESS
        })
        .build();
        assert_eq!(
            record(sh.as_ref(), &["ping"]).text(OutputKind::Normal),
            "pong\n"
        );
    }

    #[test]
    fn a_run_inside_the_prompt_uses_its_output() {
        let sh = ping_config(|sh| sh.run_args(&[os("t"), os("--help")])).build();
        let out = record(sh.as_ref(), &["ping"]);
        assert!(out.text(OutputKind::Normal).contains("Usage:"));
    }

    #[test]
    fn a_nested_prompt_keeps_the_output() {
        let sh = ping_config(|sh| {
            sh.run_prompt_with(&mut ScriptSource::lines(&["version"]), false, None)
        })
        .build();
        let out = record(sh.as_ref(), &["ping", "version"]);
        assert_eq!(
            out.text(OutputKind::Normal),
            "test-pkg 0.0.1\ntest-pkg 0.0.1\n"
        );
    }

    #[test]
    fn a_nested_prompt_leaves_the_outer_aliases_alone() {
        let sh = ping_config(|sh| {
            // `x` belongs to the outer prompt, so it is unknown in here.
            let lines = ["alias c", "alias x", "alias x=help", "alias inner=help"];
            sh.run_prompt_with(&mut ScriptSource::lines(&lines), true, None)
        })
        .alias("c", "version")
        .build();
        let out = record(
            sh.as_ref(),
            &["alias x=version", "unalias c", "ping", "alias"],
        );
        // `c` from the inner prompt, then the outer prompt's list: only `x`.
        assert_eq!(
            out.text(OutputKind::Normal),
            "alias c='version'\nalias x='version'\n"
        );
        assert_eq!(out.text(OutputKind::Error), "t: alias: x: not found\n");
    }

    #[test]
    fn a_nested_prompt_that_fails_leaves_the_outer_aliases_alone() {
        let sh = ping_config(|sh| {
            let gone = ShellError::Io(io::Error::other("gone"));
            sh.run_prompt_with(&mut ScriptSource::reads([Err(gone)]), true, None)
        })
        .build();
        let out = record(sh.as_ref(), &["alias x=version", "ping", "x"]);
        assert_eq!(out.text(OutputKind::Normal), "test-pkg 0.0.1\n");
    }

    /// Runs a command that lists aliases on the shell it belongs to, once.
    struct CallsBack {
        shell: OnceLock<Weak<BasicShell>>,
        called: AtomicBool,
        seen: Recorder,
    }

    impl PromptOutput for CallsBack {
        fn write(&self, kind: OutputKind, bytes: &[u8]) -> io::Result<()> {
            self.seen.write(kind, bytes)?;
            if !self.called.swap(true, Ordering::SeqCst) {
                let sh = self.shell.get().and_then(Weak::upgrade).expect("shell");
                let mut src = ScriptSource::lines(&["alias inner=version", "alias inner"]);
                let _ = sh
                    .run_prompt_with(&mut src, true, None)
                    .expect("nested prompt");
            }
            Ok(())
        }
    }

    #[test]
    fn output_may_call_the_shell() {
        let sh = build_basic_shell(config("t").no_init_tracing().alias("a", "version"));
        let out = Arc::new(CallsBack {
            shell: OnceLock::new(),
            called: AtomicBool::new(false),
            seen: Recorder::default(),
        });
        assert!(out.shell.set(Arc::downgrade(&sh)).is_ok());
        let mut src = ScriptSource::lines(&["alias"]);
        let _ = sh
            .run_prompt_with(&mut src, true, Some(out.clone()))
            .expect("prompt failed");
        assert!(out.seen.text(OutputKind::Normal).contains("alias inner="));
    }

    struct BrokenOutput;
    impl PromptOutput for BrokenOutput {
        fn write(&self, _: OutputKind, _: &[u8]) -> io::Result<()> {
            Err(io::Error::other("output is gone"))
        }
    }

    #[test]
    fn failing_output_does_not_stop_the_prompt() {
        let pings = Arc::new(AtomicUsize::new(0));
        let sh = ping_counter(&pings).build();
        let mut src = ScriptSource::lines(&["help", "version", "nope", "alias", "'", "ping"]);
        let code = sh
            .run_prompt_with(&mut src, false, Some(Arc::new(BrokenOutput)))
            .expect("prompt failed");
        assert_eq!(code, ExitCode::from(1));
        assert_eq!(pings.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn cat_does_not_retry_an_interrupted_output() {
        /// Says "interrupted" at first; `io::copy` would try again.
        #[derive(Default)]
        struct Interrupted(AtomicUsize);
        impl PromptOutput for Interrupted {
            fn write(&self, kind: OutputKind, _: &[u8]) -> io::Result<()> {
                if kind == OutputKind::Normal && self.0.fetch_add(1, Ordering::SeqCst) < 10 {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                Ok(())
            }
        }
        let sh = mem_shell("t");
        let out = Arc::new(Interrupted::default());
        let mut src = ScriptSource::lines(&["cat /d/f"]);
        let code = sh
            .run_prompt_with(&mut src, false, Some(out.clone()))
            .expect("prompt failed");
        assert_eq!(code, ExitCode::from(1));
        assert_eq!(out.0.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn output_is_restored_after_an_error() {
        let sh = build_basic_shell(ping_config(|_| Err(ShellError::Fatal("bye".into()))));
        let first = Arc::new(Recorder::default());
        let mut src = ScriptSource::lines(&["version", "ping"]);
        let res = sh.run_prompt_with(&mut src, true, Some(first.clone()));
        assert!(matches!(res, Err(ShellError::Fatal(_))));
        assert!(sh.output.lock().expect("output lock").is_none());

        let second = record(sh.as_ref(), &["version"]);
        assert_eq!(first.text(OutputKind::Normal), "test-pkg 0.0.1\n");
        assert_eq!(second.text(OutputKind::Normal), "test-pkg 0.0.1\n");
    }

    #[test]
    fn failed_line_sets_exit_code_only_when_not_interactive() {
        let sh = config("t").no_init_tracing().build();
        for (interactive, expected) in [(true, ExitCode::SUCCESS), (false, ExitCode::from(1))] {
            let out = Arc::new(Recorder::default());
            let code = sh
                .run_prompt_with(&mut ScriptSource::lines(&["nope"]), interactive, Some(out))
                .expect("prompt failed");
            assert_eq!(code, expected, "interactive: {interactive}");
        }
    }

    #[test]
    fn run_prompt_with_reports_an_invalid_config_alias() {
        let sh = config("t")
            .no_init_tracing()
            .alias("a=b", "version")
            .build();
        let res = sh.run_prompt_with(&mut ScriptSource::lines(&[]), true, None);
        assert!(matches!(res, Err(ShellError::Internal(_))));
    }

    #[test]
    fn run_prompt_with_default_is_an_error() {
        let fake = FakeShell::default();
        let res = fake.run_prompt_with(&mut ScriptSource::lines(&[]), true, None);
        assert!(matches!(res, Err(ShellError::Internal(_))));
        fake.write_output(OutputKind::Normal, b"").expect("stdout");
        fake.write_output(OutputKind::Error, b"").expect("stderr");
    }

    type Ends = Arc<Mutex<Vec<PromptEnd>>>;

    /// An end hook that records each call and answers `answer`.
    fn recording_hook(ends: &Ends, answer: EndAction) -> PromptEndHook {
        let ends = Arc::clone(ends);
        Arc::new(move |_, end| {
            ends.lock().expect("ends lock").push(end);
            answer
        })
    }

    const fn end(reason: EndReason, can_continue: bool) -> PromptEnd {
        PromptEnd {
            reason,
            can_continue,
        }
    }

    #[test]
    fn exit_can_be_refused_once() {
        let pings = Arc::new(AtomicUsize::new(0));
        let warned = AtomicUsize::new(0);
        let calls = Arc::new(AtomicUsize::new(0));
        let hook_calls = Arc::clone(&calls);
        let sh = ping_counter(&pings)
            .on_prompt_end(Arc::new(move |sh, end| {
                hook_calls.fetch_add(1, Ordering::SeqCst);
                assert_eq!(end.reason, EndReason::Exit);
                if end.can_continue && warned.fetch_add(1, Ordering::SeqCst) == 0 {
                    let _ = sh.write_output(OutputKind::Error, b"type exit again\n");
                    return EndAction::Continue;
                }
                EndAction::End
            }))
            .build();
        let out = record(sh.as_ref(), &["exit", "ping", "exit", "ping"]);
        assert_eq!(pings.load(Ordering::SeqCst), 1);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert_eq!(out.text(OutputKind::Error), "type exit again\n");
    }

    #[test]
    fn endless_end_of_input_stops() {
        let ends = Ends::default();
        let sh = config("t")
            .no_init_tracing()
            .on_prompt_end(recording_hook(&ends, EndAction::Continue))
            .build();
        record(sh.as_ref(), &[]);
        assert_eq!(
            *ends.lock().expect("ends lock"),
            [
                end(EndReason::EndOfInput, true),
                end(EndReason::EndOfInput, false)
            ]
        );
    }

    #[test]
    fn end_of_input_can_be_refused_again_after_a_line() {
        let ends = Ends::default();
        let pings = Arc::new(AtomicUsize::new(0));
        let sh = ping_counter(&pings)
            .on_prompt_end(recording_hook(&ends, EndAction::Continue))
            .build();
        let mut src = ScriptSource::reads([
            Ok(None),
            Ok(Some("ping".into())),
            Ok(None),
            Ok(Some("ping".into())),
        ]);
        let _ = sh
            .run_prompt_with(&mut src, true, None)
            .expect("prompt failed");
        assert_eq!(pings.load(Ordering::SeqCst), 2);
        let ends: Vec<bool> = ends
            .lock()
            .expect("ends lock")
            .iter()
            .map(|e| e.can_continue)
            .collect();
        assert_eq!(ends, [true, true, true, false]);
    }

    #[test]
    fn piped_input_cannot_be_kept_going() {
        for (lines, reason) in [
            (&["exit", "ping"][..], EndReason::Exit),
            (&[][..], EndReason::EndOfInput),
        ] {
            let ends = Ends::default();
            let pings = Arc::new(AtomicUsize::new(0));
            let sh = ping_counter(&pings)
                .on_prompt_end(recording_hook(&ends, EndAction::Continue))
                .build();
            let _ = sh
                .run_prompt_with(&mut ScriptSource::lines(lines), false, None)
                .expect("prompt failed");
            assert_eq!(*ends.lock().expect("ends lock"), [end(reason, false)]);
            assert_eq!(pings.load(Ordering::SeqCst), 0);
        }
    }

    #[test]
    fn end_hook_is_not_called_after_an_error() {
        let ends = Ends::default();
        let sh = ping_config(|_| Err(ShellError::Fatal("bye".into())))
            .on_prompt_end(recording_hook(&ends, EndAction::Continue))
            .build();
        let gone = ShellError::Io(io::Error::other("gone"));
        for mut src in [
            ScriptSource::lines(&["ping"]),
            ScriptSource::reads([Err(gone)]),
        ] {
            assert!(sh.run_prompt_with(&mut src, true, None).is_err());
        }
        assert!(ends.lock().expect("ends lock").is_empty());
    }

    /// What a line-failed hook got: the line, the failure, and what esh had
    /// written as errors by then.
    type Failures = Vec<(Option<String>, LineFailure, String)>;

    /// Run `src` at the prompt of a shell from `cfg` and collect what its
    /// line-failed hook gets. The exit code must not depend on the hook.
    fn failures(cfg: ShellConfig, src: &mut dyn LineSource, interactive: bool) -> Failures {
        let seen = Arc::new(Mutex::new(Failures::new()));
        let out = Arc::new(Recorder::default());
        let (in_hook, errors) = (Arc::clone(&seen), Arc::clone(&out));
        let sh = cfg
            .on_line_failed(Arc::new(move |sh, failed| {
                assert_eq!(sh.name(), "t");
                in_hook.lock().expect("seen lock").push((
                    failed.line.map(str::to_string),
                    failed.failure,
                    errors.text(OutputKind::Error),
                ));
            }))
            .build();
        let code = sh
            .run_prompt_with(src, interactive, Some(out))
            .expect("prompt failed");
        let seen = seen.lock().expect("seen lock").clone();
        let failed = !interactive && !seen.is_empty();
        assert_eq!(code, ExitCode::from(u8::from(failed)));
        seen
    }

    /// Check that `line`, between two good ones, is the only failure, that it
    /// was reported as `message` before the hook ran, and that the prompt went on.
    fn check_failure(
        result: fn() -> HandlerResult,
        line: Result<&str, &str>,
        failure: LineFailure,
        message: &str,
    ) {
        for interactive in [true, false] {
            let prompts = Arc::new(AtomicUsize::new(0));
            let count = Arc::clone(&prompts);
            let cfg = ping_config(move |_| result()).prompt_text(Arc::new(move |_| {
                count.fetch_add(1, Ordering::SeqCst);
                String::new()
            }));
            let mut src = ScriptSource::reads([
                Ok(Some("version".into())),
                line.map(|l| Some(l.to_string()))
                    .map_err(|e| ShellError::InvalidInput(e.into())),
                Ok(Some("version".into())),
            ]);
            let seen = failures(cfg, &mut src, interactive);
            assert_eq!(seen.len(), 1, "{seen:?}");
            for (got_line, got_failure, errors) in seen {
                assert_eq!(got_line.as_deref(), line.ok());
                assert_eq!(got_failure, failure);
                assert!(errors.contains(message), "{errors:?}");
            }
            assert_eq!(prompts.load(Ordering::SeqCst), 4);
        }
    }

    #[test]
    fn line_failed_hook_gets_rejected_lines() {
        check_failure(
            || HANDLER_SUCCESS,
            Err("too long"),
            LineFailure::Read,
            "t: too long\n",
        );
    }

    #[test]
    fn line_failed_hook_gets_parse_errors() {
        check_failure(
            || HANDLER_SUCCESS,
            Ok("  ping 'open"),
            LineFailure::Parse,
            "t: ",
        );
    }

    #[test]
    fn line_failed_hook_gets_usage_errors() {
        for (line, message) in [
            ("nope  # comment", "'nope'"),
            ("ping --bad", "'--bad'"),
            ("unalias", "required"),
        ] {
            check_failure(|| HANDLER_SUCCESS, Ok(line), LineFailure::Usage, message);
        }
    }

    #[test]
    fn line_failed_hook_gets_handler_errors() {
        check_failure(
            || Err(ShellError::Internal("boom".into())),
            Ok("ping"),
            LineFailure::HandlerError,
            "t: Internal error: boom\n",
        );
        // What the handler returns doesn't change the kind.
        check_failure(
            || Err(ShellError::InvalidInput("boom".into())),
            Ok("ping"),
            LineFailure::HandlerError,
            "boom",
        );
    }

    #[test]
    fn line_failed_hook_gets_exit_codes() {
        check_failure(
            || Ok(ExitCode::from(3)),
            Ok("ping"),
            LineFailure::HandlerExitCode,
            "",
        );
    }

    #[test]
    fn line_failed_hook_gets_alias_errors() {
        /// Breaks an alias, which `alias` itself would refuse, then uses it.
        struct BrokenAlias<'a>(&'a BasicShell, ScriptSource);
        impl LineSource for BrokenAlias<'_> {
            fn read_line(&mut self, prompt: &str) -> Result<Option<String>, ShellError> {
                self.0.lock_aliases()?.set_unchecked("bad", "ping 'open");
                self.1.read_line(prompt)
            }
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let in_hook = Arc::clone(&seen);
        let sh = build_basic_shell(ping_config(|_| HANDLER_SUCCESS).on_line_failed(Arc::new(
            move |_, failed| {
                let line = failed.line.map(str::to_string);
                in_hook
                    .lock()
                    .expect("seen lock")
                    .push((line, failed.failure));
            },
        )));
        let out = Arc::new(Recorder::default());
        let mut src = BrokenAlias(&sh, ScriptSource::lines(&["bad x", "ping"]));
        let code = sh
            .run_prompt_with(&mut src, false, Some(out.clone()))
            .expect("prompt failed");
        assert_eq!(code, ExitCode::from(1));
        assert_eq!(
            *seen.lock().expect("seen lock"),
            [(Some("bad x".to_string()), LineFailure::Alias)]
        );
        let errors = out.text(OutputKind::Error);
        assert!(errors.contains("alias bad: "), "{errors:?}");
    }

    #[test]
    fn line_failed_hook_gets_the_line_before_aliases() {
        let cfg = ping_config(|_| HANDLER_SUCCESS).alias("p", "ping --bad");
        let seen = failures(cfg, &mut ScriptSource::lines(&["p x"]), false);
        assert!(
            matches!(seen.as_slice(), [(Some(l), LineFailure::Usage, _)] if l == "p x"),
            "{seen:?}"
        );
    }

    #[test]
    fn line_failed_hook_hears_about_stdin_lines_too_long() {
        let long = "x".repeat(crate::repl::MAX_LINE_LEN + 1);
        let script = format!("{long}\nping\n");
        let mut src = StdinSource::new(std::io::Cursor::new(script.into_bytes()), None);
        let seen = failures(ping_config(|_| HANDLER_SUCCESS), &mut src, false);
        assert!(
            matches!(seen.as_slice(), [(None, LineFailure::Read, _)]),
            "{} failures",
            seen.len()
        );
    }

    #[test]
    fn line_failed_hook_skips_lines_that_work() {
        let lines = [
            "",
            "# comment",
            "ping",
            "help",
            "help ping",
            "ping --help",
            "version",
            "exit",
        ];
        for interactive in [true, false] {
            let cfg = ping_config(|_| HANDLER_SUCCESS);
            let seen = failures(cfg, &mut ScriptSource::lines(&lines), interactive);
            assert!(seen.is_empty(), "{seen:?}");
        }
    }

    #[test]
    fn line_failed_hook_is_not_called_when_the_prompt_breaks() {
        let calls = Arc::new(AtomicUsize::new(0));
        let in_hook = Arc::clone(&calls);
        let sh = ping_config(|_| Err(ShellError::Fatal("bye".into())))
            .on_line_failed(Arc::new(move |_, _| {
                in_hook.fetch_add(1, Ordering::SeqCst);
            }))
            .build();
        let gone = ShellError::Io(io::Error::other("gone"));
        for mut src in [
            ScriptSource::lines(&["ping"]),
            ScriptSource::reads([Err(gone)]),
        ] {
            assert!(sh.run_prompt_with(&mut src, true, None).is_err());
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn line_failed_hook_keeps_the_kind_when_the_error_cannot_be_shown() {
        struct Closed;
        impl PromptOutput for Closed {
            fn write(&self, _: OutputKind, _: &[u8]) -> io::Result<()> {
                Err(io::Error::other("closed"))
            }
        }
        let seen = Arc::new(Mutex::new(Vec::new()));
        let in_hook = Arc::clone(&seen);
        let sh = ping_config(|_| HANDLER_SUCCESS)
            .on_line_failed(Arc::new(move |_, failed| {
                in_hook.lock().expect("seen lock").push(failed.failure);
            }))
            .build();
        let mut src = ScriptSource::lines(&["nope", "help"]);
        let _ = sh
            .run_prompt_with(&mut src, true, Some(Arc::new(Closed)))
            .expect("prompt failed");
        assert_eq!(
            *seen.lock().expect("seen lock"),
            [LineFailure::Usage, LineFailure::HandlerError]
        );
    }

    type Lines = Arc<Mutex<Vec<Option<String>>>>;

    /// A function that records `current_line` in `lines`.
    fn line_recorder(lines: &Lines) -> impl Fn(&dyn Shell) + Send + Sync + 'static {
        let lines = Arc::clone(lines);
        move |sh| {
            let line = sh.current_line();
            lines.lock().expect("lines lock").push(line);
        }
    }

    #[test]
    fn handlers_see_the_line_as_typed() {
        let lines = Lines::default();
        let see = line_recorder(&lines);
        let sh = ping_config(move |sh| {
            see(sh);
            HANDLER_SUCCESS
        })
        .alias("p", "ping")
        .build();
        record(sh.as_ref(), &["  'ping'  # why", "nope", "p"]);
        assert_eq!(
            *lines.lock().expect("lines lock"),
            [Some("  'ping'  # why".to_string()), Some("p".to_string())]
        );
    }

    #[test]
    fn no_line_is_running_in_hooks_and_after_the_prompt() {
        let lines = Lines::default();
        let (text, failed, end) = (
            line_recorder(&lines),
            line_recorder(&lines),
            line_recorder(&lines),
        );
        let sh = ping_config(|_| Err(ShellError::Fatal("bye".into())))
            .prompt_text(Arc::new(move |sh| {
                text(sh);
                String::new()
            }))
            .on_line_failed(Arc::new(move |sh, _| failed(sh)))
            .on_prompt_end(Arc::new(move |sh, _| {
                end(sh);
                EndAction::End
            }))
            .build();
        record(sh.as_ref(), &["nope", "exit"]);
        // Two prompts, one failed line and the end.
        assert_eq!(*lines.lock().expect("lines lock"), [None, None, None, None]);
        // Also after a handler ended the prompt with an error.
        let mut src = ScriptSource::lines(&["ping"]);
        assert!(sh.run_prompt_with(&mut src, true, None).is_err());
        assert_eq!(sh.current_line(), None);
    }

    #[test]
    fn nested_prompt_puts_the_outer_line_back() {
        let lines = Lines::default();
        let (see, text) = (line_recorder(&lines), line_recorder(&lines));
        let depth = AtomicUsize::new(0);
        let sh = ping_config(move |sh| {
            see(sh);
            if depth.fetch_add(1, Ordering::SeqCst) == 0 {
                let mut inner = ScriptSource::lines(&["ping # inner"]);
                let _ = sh.run_prompt_with(&mut inner, true, None)?;
                see(sh);
            }
            HANDLER_SUCCESS
        })
        .prompt_text(Arc::new(move |sh| {
            text(sh);
            String::new()
        }))
        .build();
        record(sh.as_ref(), &["ping # outer"]);
        let outer = Some("ping # outer".to_string());
        let inner = Some("ping # inner".to_string());
        assert_eq!(
            *lines.lock().expect("lines lock"),
            [None, outer.clone(), None, inner, None, outer, None]
        );
    }

    #[test]
    fn no_line_is_running_on_the_command_line() {
        let lines = Lines::default();
        let see = line_recorder(&lines);
        let sh = config("t")
            .no_init_tracing()
            .shared_cmds(Arc::new(SharedTestCmds::augment_subcommands))
            .shared_handler(Arc::new(move |sh, _| {
                see(sh);
                HANDLER_SUCCESS
            }))
            .build();
        let code = sh.run_args(&[os("t"), os("greet")]).expect("run failed");
        assert_eq!(code, ExitCode::SUCCESS);
        assert_eq!(*lines.lock().expect("lines lock"), [None]);
        assert_eq!(FakeShell::default().current_line(), None);
    }

    #[test]
    fn exit_in_a_nested_prompt_ends_only_that_one() {
        let sh =
            ping_config(|sh| sh.run_prompt_with(&mut ScriptSource::lines(&["exit"]), true, None))
                .build();
        let out = record(sh.as_ref(), &["ping", "version"]);
        assert_eq!(out.text(OutputKind::Normal), "test-pkg 0.0.1\n");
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
            // Shown while the prompt runs: its aliases are gone afterwards.
            let out = record(sh.as_ref(), &[r"alias p=C:\Users", "alias p"]);
            // The config alias body is split with the same rules.
            let line = crate::parse::CommandLine {
                words: vec![os("it")],
                first_word_quoted: false,
            };
            let words = sh.config_aliases.expand(&line).expect("expand");
            let (want_shown, want_word) = match quoting {
                Quoting::Posix => ("alias p='C:Users'\n", "its"),
                Quoting::PowerShell => ("alias p='C:\\Users'\n", "it's"),
            };
            assert_eq!(out.text(OutputKind::Normal), want_shown, "{quoting:?}");
            assert_eq!(out.text(OutputKind::Error), "", "{quoting:?}");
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
    #[derive(Default)]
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

    /// Panics at the first write, then records like [`Recorder`].
    #[derive(Default)]
    struct PanicsOnce {
        panicked: AtomicBool,
        seen: Recorder,
    }

    impl PromptOutput for PanicsOnce {
        fn write(&self, kind: OutputKind, bytes: &[u8]) -> io::Result<()> {
            assert!(self.panicked.swap(true, Ordering::SeqCst), "output broke");
            self.seen.write(kind, bytes)
        }
    }

    #[test]
    fn cat_works_again_after_a_caught_panic() {
        let sh = mem_shell("t");
        let out = Arc::new(PanicsOnce::default());
        let cat = || {
            let mut src = ScriptSource::lines(&["cat /d/f"]);
            sh.run_prompt_with(&mut src, true, Some(out.clone()))
        };
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(cat));
        assert!(caught.is_err(), "the output should have panicked");
        let _ = cat().expect("prompt failed");
        assert_eq!(out.seen.text(OutputKind::Error), "");
        assert_eq!(out.seen.text(OutputKind::Normal), "hi");
    }

    #[test]
    fn a_panic_in_with_vfs_does_not_break_other_threads_or_runs() {
        let sh = build_basic_shell(mem_config("t"));
        let version = [os("t"), os("version")];
        let _ = sh.run_args(&version).expect("first run");
        std::thread::scope(|s| {
            let user = s.spawn(|| sh.with_vfs(&mut |_| panic!("handler broke")));
            assert!(user.join().is_err(), "the handler should have panicked");
        });
        sh.with_vfs(&mut |_| Ok(())).expect("VFS after the panic");
        let _ = sh.run_args(&version).expect("run after the panic");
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
