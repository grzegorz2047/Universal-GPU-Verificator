//! `ugv frames compare` and `ugv frames check`

use crate::report::{Report, write_json};
use clap::Subcommand;
use serde::Serialize;
use std::path::{Path, PathBuf};
use ugv_core::Clock;
use ugv_core::live::SystemClock;
use ugv_frames::{Options, Tolerance, check, compare};

#[derive(Subcommand)]
pub(crate) enum Frames {
    /// Say in which pass a bad frame begins to differ from a good one.
    ///
    /// Exit status: 0 if there is a report, whatever it says, and 2 if a file is refused or hardly
    /// any pass can be matched.
    Compare {
        /// The description of the good frame.
        good: PathBuf,
        /// The description of the bad frame.
        bad: PathBuf,
        /// Change how much two correct contents may differ, for example `cell=0.3`. Can be given
        /// several times.
        #[arg(long, value_name = "NAME=NUMBER")]
        tolerance: Vec<String>,
        /// Both frames show the same scene, even if it looks like another one.
        #[arg(long)]
        same_scene: bool,
        /// Write JSON to this file, or to standard output for `-`.
        #[arg(long)]
        json: Option<PathBuf>,
    },
    /// List what is odd in one file: values that are not finite, outputs in one colour, and reads
    /// of something that was never written. These are hints, not faults.
    Check {
        /// The description of the frames.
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

fn read(path: &Path) -> Result<ugv_frames::Frames, String> {
    let name = path.display().to_string();
    let bytes = std::fs::read(path).map_err(|e| format!("{name}: {e}"))?;
    ugv_frames::Frames::read(&name, &bytes).map_err(|e| format!("{name}: {e}"))
}

fn write<T: Serialize>(
    text: &str,
    result: T,
    json: Option<&PathBuf>,
    clock: &SystemClock,
) -> Result<bool, String> {
    if json.map(PathBuf::as_path) != Some(Path::new("-")) {
        print!("{text}");
    }
    if let Some(path) = json {
        let timing = Timing {
            all_ms: clock.now() / 1_000_000,
        };
        write_json(path, &Report { result, timing })
            .map_err(|e| format!("{}: {e}", path.display()))?;
    }
    Ok(true)
}

pub(crate) fn run(command: &Frames) -> Result<bool, String> {
    let clock = SystemClock::new();
    match command {
        Frames::Compare {
            good,
            bad,
            tolerance,
            same_scene,
            json,
        } => {
            let mut options = Options {
                tolerance: Tolerance::default(),
                same_scene: *same_scene,
            };
            for one in tolerance {
                options.tolerance.set(one)?;
            }
            let comparison = compare(&read(good)?, &read(bad)?, &options)?;
            write(
                &comparison.text(),
                &comparison.report,
                json.as_ref(),
                &clock,
            )
        }
        Frames::Check { file, json } => {
            let found = check(&read(file)?);
            write(&found.text(), &found, json.as_ref(), &clock)
        }
    }
}
