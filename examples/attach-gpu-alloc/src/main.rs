//! The commands of `ugv` for the texture cache, for example:
//! `cargo run --release -p attach-gpu-alloc -- calibrate`

use std::process::ExitCode;

fn main() -> ExitCode {
    ugv_cli::main_with(&attach_gpu_alloc::adapter::CacheTarget)
}
