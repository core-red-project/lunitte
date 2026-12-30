//! `lunitte build` in WebAssembly, where there is no machine to compile for.

use crate::EXIT_ERROR;
use std::process::ExitCode;

pub fn run_build(_path: &str, _output: Option<&str>, _release: bool) -> ExitCode {
    eprintln!("error: `build` is not available in WebAssembly");
    ExitCode::from(EXIT_ERROR)
}
