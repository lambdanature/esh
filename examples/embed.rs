//! Run the prompt inside a program: lines come from a list instead of the
//! keyboard, and esh's output is collected instead of printed. A full-screen
//! UI would use its text box and its log pane.
//!
//! Try it with `cargo run --example embed`.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

use esh::prelude::*;

#[derive(Subcommand)]
enum Commands {
    /// Make a change, kept until `commit`
    Change,
    /// Save all changes
    Commit,
}

/// Stands in for the UI's text box.
struct Script(VecDeque<&'static str>);

impl LineSource for Script {
    fn read_line(&mut self, prompt: &str) -> Result<Option<String>, ShellError> {
        let line = self.0.pop_front();
        println!("{prompt}{}", line.unwrap_or_default());
        Ok(line.map(str::to_string))
    }
}

/// Stands in for the UI's log pane.
#[derive(Default)]
struct Pane(Mutex<String>);

impl PromptOutput for Pane {
    fn write(&self, kind: OutputKind, bytes: &[u8]) -> io::Result<()> {
        let mark = match kind {
            OutputKind::Normal => "  ",
            OutputKind::Error => "! ",
        };
        let mut text = self.0.lock().map_err(|e| io::Error::other(e.to_string()))?;
        for line in String::from_utf8_lossy(bytes).lines() {
            text.push_str(mark);
            text.push_str(line);
            text.push('\n');
        }
        drop(text);
        Ok(())
    }
}

fn main() -> ExitCode {
    let pending = Arc::new(AtomicUsize::new(0));
    let (in_prompt, in_handler, in_hook) = (pending.clone(), pending.clone(), pending);
    let warned = Arc::new(AtomicBool::new(false));
    let warned_in_handler = warned.clone();

    let shell = shell_config!("server")
        .no_init_tracing()
        .shell_cmds(Arc::new(Commands::augment_subcommands))
        .shell_handler(Arc::new(move |sh, matches| {
            match Commands::from_arg_matches(matches) {
                Ok(Commands::Change) => {
                    in_handler.fetch_add(1, Ordering::SeqCst);
                    // A new change deserves a new warning.
                    warned_in_handler.store(false, Ordering::SeqCst);
                }
                Ok(Commands::Commit) => {
                    let n = in_handler.swap(0, Ordering::SeqCst);
                    sh.write_output(OutputKind::Normal, format!("{n} saved\n").as_bytes())?;
                }
                Err(_) => return Err(ShellError::CommandNotFound),
            }
            HANDLER_SUCCESS
        }))
        .prompt_text(Arc::new(move |sh| match in_prompt.load(Ordering::SeqCst) {
            0 => format!("{}> ", sh.name()),
            n => format!("{} ({n} not saved)> ", sh.name()),
        }))
        .on_prompt_end(Arc::new(move |sh, end| {
            let n = in_hook.load(Ordering::SeqCst);
            if n == 0 || !end.can_continue || warned.swap(true, Ordering::SeqCst) {
                return EndAction::End;
            }
            let warning = format!("not saved: {n}; type exit again to drop\n");
            // If the warning can't be shown, don't keep the user here.
            match sh.write_output(OutputKind::Error, warning.as_bytes()) {
                Ok(()) => EndAction::Continue,
                Err(_) => EndAction::End,
            }
        }))
        .build();

    let mut source = Script(VecDeque::from([
        "change", "change", "oops", "exit", "commit", "change", "exit", "exit",
    ]));
    let pane = Arc::new(Pane::default());
    let result = shell.run_prompt_with(&mut source, true, Some(pane.clone()));

    println!("\nCollected output:");
    if let Ok(text) = pane.0.lock() {
        print!("{text}");
    }
    result.unwrap_or(ExitCode::FAILURE)
}
