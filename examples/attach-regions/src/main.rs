//! The commands of `ugv` for the region allocator, for example:
//! `cargo run --release -p attach-regions -- calibrate --rules examples/attach-regions/rules.json`

use std::process::ExitCode;

fn main() -> ExitCode {
    ugv_cli::main_with(&attach_regions::adapter::RegionTarget)
}
