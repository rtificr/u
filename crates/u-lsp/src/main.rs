//! U language server. One event loop owns workspace state. Framing and Python
//! subprocess work happen independently so inspection never blocks requests.
mod analysis;
mod document;
mod editing;
mod features;
mod hierarchy;
mod index;
mod inspection;
mod navigation;
mod protocol;
mod python_diagnostics;
mod python_inspect;
mod python_projection;
mod resolve;
mod server;
mod subclass;
mod workspace;

use std::process::ExitCode;

fn main() -> ExitCode {
    match server::run() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("u-lsp: {error}");
            ExitCode::FAILURE
        }
    }
}
