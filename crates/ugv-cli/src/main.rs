//! `ugv` with the reference implementation as its target.

use std::process::ExitCode;

fn main() -> ExitCode {
    ugv_cli::main_with(&ugv_cli::ReferenceTarget)
}
