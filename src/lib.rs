//! Embeddable shell framework.
//!
//! `esh` provides a configurable command-line shell that can be extended with
//! custom subcommands, argument augmentors, handlers, and a virtual filesystem.
//! Start with [`shell_config!`] to build a [`Shell`] instance.
//!
//! # Feature flags
//!
//! | Flag | Default | Description |
//! |------|---------|-------------|
//! | `rustyline` | on | Line editing and history at the interactive prompt, using [rustyline](https://docs.rs/rustyline). |
//! | `reedline` | off | Line editing and history at the interactive prompt, using [reedline](https://docs.rs/reedline). Users choose with `shell --line-editor` when both are on. |
//! | `git-version` | on | Versions name the commit they were built from, like `cargo --version`: `1.2.3 (3acc79c0c 2026-11-05)`, with `-dirty` for uncommitted changes. [`shell_config!`] uses it for the program's version; see [esh-version](https://docs.rs/esh-version). |
//! | `local-time` | on | `ls -l` shows times in the local time zone, using [jiff](https://docs.rs/jiff). Without it, times are in UTC. |
//! | `tracing-log` | off | Bridges the [`log`](https://docs.rs/log) crate to [`tracing`] so libraries that use `log::*` macros are captured by the tracing subscriber. |

#![warn(missing_docs)]
// Be very strict about safety
#![cfg_attr(
    not(test),
    deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)
)]
#![forbid(unsafe_code)]

mod alias;
mod embed;
mod ls;
mod parse;
mod path_style;
mod repl;
mod shell;
mod util;
pub mod vfs;

pub mod prelude;

pub use embed::{
    EndAction, EndReason, FailedLine, LineFailedHook, LineFailure, LineSource, OutputKind,
    PromptEnd, PromptEndHook, PromptOutput, PromptText,
};
pub use parse::{
    shell_parse_arg, shell_parse_arg_bytes, shell_parse_line, shell_parse_line_bytes, Quoting,
    ShellParseError,
};
pub use path_style::PathStyle;
pub use shell::{
    prompt_handler, Augmentor, Handler, HandlerResult, Shell, ShellConfig, ShellError,
    HANDLER_SUCCESS,
};
pub use util::{get_cmd_basename, get_cmd_fallback, init_tracing, make_env_ident};
pub use vfs::{Vfs, VfsLookup};

// For `shell_config!`, which expands in the program's crate.
#[cfg(feature = "git-version")]
#[doc(hidden)]
pub use esh_version;
