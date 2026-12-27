//! `ugv contents check`

use crate::report::{Report, write_json};
use clap::Subcommand;
use serde::Serialize;
use std::fs::File;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use ugv_contents::{Recording, check};
use ugv_core::Clock;
use ugv_core::live::SystemClock;

#[derive(Subcommand)]
pub(crate) enum Contents {
    /// Say which reads of a texture level got something else than the application's memory held.
    ///
    /// Exit status: 0 if no rule was broken, 1 if one was, and 2 if the file is refused. Look for
    /// SKIPPED and for open cases in the report: 0 says nothing about them.
    Check {
        /// The recording.
        file: PathBuf,
        /// Write JSON to this file, or to standard output for `-`.
        #[arg(long)]
        json: Option<PathBuf>,
    },
}

#[derive(Serialize)]
struct Timing {
    all_ms: u64,
}

pub(crate) fn run(command: &Contents) -> Result<bool, String> {
    let clock = SystemClock::new();
    let Contents::Check { file, json } = command;
    let name = file.display().to_string();
    let error = |e: String| format!("{name}: {e}");
    let input = File::open(file).map_err(|e| error(e.to_string()))?;
    let recording = Recording::read(&name, BufReader::new(input)).map_err(error)?;
    let result = check(recording);
    if json.as_deref() != Some(Path::new("-")) {
        print!("{}", result.text());
    }
    let is_fine = !result.is_broken();
    if let Some(path) = json {
        let timing = Timing {
            all_ms: clock.now() / 1_000_000,
        };
        write_json(path, &Report { result, timing })
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(is_fine)
}
