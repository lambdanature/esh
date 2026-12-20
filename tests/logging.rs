//! esh in a program that has its own logging. This sets up logging for the
//! whole process, so it is the only test in this file.
#![allow(clippy::expect_used)] // a failed setup step should fail the test

use std::io;
use std::sync::Mutex;

use esh::prelude::*;

struct NoInput;

impl LineSource for NoInput {
    fn read_line(&mut self, _: &str) -> Result<Option<String>, ShellError> {
        Ok(None)
    }
}

#[derive(Default)]
struct Errors(Mutex<Vec<u8>>);

impl PromptOutput for Errors {
    fn write(&self, kind: OutputKind, bytes: &[u8]) -> io::Result<()> {
        if kind == OutputKind::Error {
            self.0.lock().expect("lock").extend_from_slice(bytes);
        }
        Ok(())
    }
}

#[test]
fn logging_warning_goes_to_the_output() {
    tracing::subscriber::set_global_default(tracing::subscriber::NoSubscriber::default())
        .expect("first subscriber");
    // The prompt text function runs a command, as a handler could.
    let sh = ShellConfig::new("t", "test-pkg", "0.0.1")
        .prompt_text(Arc::new(|sh| {
            let code = sh.run_args(&["t".into(), "version".into()]);
            assert_eq!(code.expect("version failed"), ExitCode::SUCCESS);
            String::new()
        }))
        .build();
    let out = Arc::new(Errors::default());
    let _ = sh
        .run_prompt_with(&mut NoInput, true, Some(out.clone()))
        .expect("prompt failed");
    let error = String::from_utf8(out.0.lock().expect("lock").clone()).expect("UTF-8");
    assert!(error.contains("logging init failed"), "{error:?}");
}
