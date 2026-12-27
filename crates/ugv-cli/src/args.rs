use crate::{
    RuleSettings, Target, calibrate, compare, contents, explore, frames, judge, replay, runs,
};
use clap::{Args, Parser, Subcommand, ValueEnum};
use std::ffi::OsString;
use std::fs::File;
use std::io::{BufReader, BufWriter, Write as _};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use ugv_core::Profile;
use ugv_runs::{Bound, Change, ForecastOptions, Limit};
use ugv_trace::Recording;
use ugv_trace::synth::Scenario;

/// Replays GPU memory workloads against allocator and resource-lifetime code and
/// reports broken rules.
///
/// Exit status: 0 if nothing was found, 1 if a rule was broken or a check failed,
/// 2 if the command could not run. Look for SKIPPED in the report: such a check
/// did not run, and 0 says nothing about it.
#[derive(Parser)]
#[command(name = "ugv", version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Generate a workload and write it to a file.
    Synth {
        /// The file to write: text if it ends in `.jsonl`, otherwise binary.
        out: PathBuf,
        #[command(flatten)]
        synth: Workload,
    },
    /// Rewrite a recording as text or as binary. Nothing is lost either way.
    Convert {
        /// The recording to read, in either form.
        input: PathBuf,
        /// The file to write: text if it ends in `.jsonl`, otherwise binary.
        out: PathBuf,
    },
    /// Apply the rules to the decisions in a recording, without running any code.
    ///
    /// For recordings of programs in any language. Allocations, frees, submissions
    /// and fences are enough for the rules 1 and 4.
    Judge {
        /// The recording, as text or binary.
        recording: PathBuf,
        /// Settings file for the rules.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// Write JSON to this file, or to standard output for `-`.
        #[arg(long)]
        json: Option<PathBuf>,
    },
    /// Replay a workload and check all rules.
    Replay {
        #[command(flatten)]
        source: Source,
        /// The configuration of the code under test [default: its first one].
        #[arg(long)]
        config: Option<String>,
        /// Switch a known mistake on.
        #[arg(long)]
        bug: Option<String>,
        /// What goes wrong, in addition to what the recording contains.
        #[arg(long, value_parser = parse_profile, default_value = "none")]
        faults: Profile,
        /// Selects when things go wrong.
        #[arg(long, default_value_t = 1)]
        fault_seed: u64,
        /// Settings file for the rules.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// Write JSON to this file, or to standard output for `-`.
        #[arg(long)]
        json: Option<PathBuf>,
    },
    /// Try many orders of the threads, and find mistakes that depend on which one comes first.
    ///
    /// Several threads call the code, but only one of them goes on at a time, and each order is
    /// another run. Without --size, a generated workload is a very short one. docs/EXPLORE.md
    /// says what the code has to announce for it.
    ///
    /// Exit status: 0 if no order that was tried broke a rule, 1 if something was found, 2 if the
    /// command could not run, 3 if a saved order did not show its finding again and no other order
    /// that was tried showed one. Neither 0 nor 3 says that the code is right.
    Explore {
        #[command(flatten)]
        source: Source,
        /// The configuration of the code under test [default: its first one].
        #[arg(long)]
        config: Option<String>,
        /// Switch a known mistake on. With --repeat, `none` switches it off.
        #[arg(long)]
        bug: Option<String>,
        /// What goes wrong, in addition to what the recording contains. Forced switches to
        /// other threads are left out.
        #[arg(long, value_parser = parse_profile, default_value = "none")]
        faults: Profile,
        /// Selects when things go wrong.
        #[arg(long, default_value_t = 1)]
        fault_seed: u64,
        /// Try at most so many orders.
        #[arg(long)]
        runs: Option<u64>,
        /// Try orders for so long [default: 60, if there is no --runs].
        #[arg(long)]
        seconds: Option<u64>,
        /// Selects the random orders.
        #[arg(long, default_value_t = 1)]
        order_seed: u64,
        /// Do not hold a thread up at the named points.
        #[arg(long)]
        without_points: bool,
        /// Write the finding to this file, so that it can be repeated.
        #[arg(long)]
        save: Option<PathBuf>,
        /// Run the order in this file again. If it no longer shows its finding, try others.
        #[arg(long, value_name = "FILE",
              conflicts_with_all = ["recording", "seed", "size", "workload", "faults",
                                    "fault_seed", "order_seed", "without_points"])]
        repeat: Option<PathBuf>,
        /// Settings file for the rules.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// Write JSON to this file, or to standard output for `-`.
        #[arg(long)]
        json: Option<PathBuf>,
    },
    /// Replay a workload in two configurations and compare their memory.
    ///
    /// This runs code: one recording, two configurations of the code under test. To
    /// compare what a real program wrote down about itself in two runs, use `runs compare`.
    Compare {
        #[command(flatten)]
        source: Source,
        /// The first configuration [default: the first one of the target].
        #[arg(long)]
        a: Option<String>,
        /// The second configuration [default: the second one of the target].
        #[arg(long)]
        b: Option<String>,
        /// Settings file for the rules.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// Write JSON to this file, or to standard output for `-`.
        #[arg(long)]
        json: Option<PathBuf>,
        /// Write a page with charts to this file.
        #[arg(long)]
        html: Option<PathBuf>,
    },
    /// Work with what a real program wrote down about itself while it ran.
    Runs {
        #[command(subcommand)]
        command: Runs,
    },
    /// Find the pass of a frame that broke the picture first. Draws nothing.
    ///
    /// docs/FRAMES.md describes the files.
    Frames {
        #[command(subcommand)]
        command: frames::Frames,
    },
    /// Check whether each texture level held the right data when it was read. Runs no code.
    ///
    /// docs/CONTENTS.md describes the recording.
    Contents {
        #[command(subcommand)]
        command: contents::Contents,
    },
    /// Check the harness itself, and the code under test, over many seeds.
    Calibrate {
        /// Seeds for each known bug.
        #[arg(long, default_value_t = 50)]
        bug_seeds: u64,
        /// Seeds for the correct code. The configurations take turns.
        #[arg(long, default_value_t = 200)]
        clean_seeds: u64,
        /// Length of the run in real time, 0 to skip it.
        #[arg(long, default_value_t = 12)]
        live_seconds: u64,
        /// How far dead memory may be off in the replay of that run, in MiB
        /// [default: 1].
        #[arg(long)]
        live_allow_mib: Option<u64>,
        /// Write the recording of that run to this file.
        #[arg(long)]
        live_recording: Option<PathBuf>,
        /// Settings file for the rules.
        #[arg(long)]
        rules: Option<PathBuf>,
        /// Write JSON to this file, or to standard output for `-`.
        #[arg(long)]
        json: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum Runs {
    /// Compare two runs of a real program at equal progress.
    ///
    /// This runs no code and applies no rules: it reads two logs, for example from before
    /// and after a change. docs/RUNS.md describes them. `ugv compare` is something else:
    /// it replays one recording in two configurations.
    ///
    /// Exit status: 0 if the comparison could be made, whatever it says, 1 if a limit
    /// of --fail-if was exceeded, 2 if the two could not be compared.
    Compare {
        /// The first run. `log.jsonl#2` is the second start of the program in one file.
        a: PathBuf,
        /// The second run.
        b: PathBuf,
        /// More runs of either side. They tell how much two runs differ without any
        /// change. Each belongs to the side with the same settings.
        #[arg(long, num_args = 1.., value_name = "FILE")]
        same: Vec<PathBuf>,
        /// More runs of the first side, whatever their settings are.
        #[arg(long, num_args = 1.., value_name = "FILE")]
        same_a: Vec<PathBuf>,
        /// More runs of the second side, whatever their settings are.
        #[arg(long, num_args = 1.., value_name = "FILE")]
        same_b: Vec<PathBuf>,
        /// The total that measures the progress, or `time` [default: what the files say].
        #[arg(long)]
        axis: Option<String>,
        /// Exit with 1 if the second run is worse by more than this, and by more than the
        /// scatter: 'NAME worse by 5%'.
        #[arg(long)]
        fail_if: Vec<Bound>,
        /// Write JSON to this file, or to standard output for `-`.
        #[arg(long)]
        json: Option<PathBuf>,
        /// Write a page with curves to this file.
        #[arg(long)]
        html: Option<PathBuf>,
    },
    /// Say where the budget of a run goes, when it is used up, and what a change would bring.
    ///
    /// The budget can be memory, disk space, or anything else that a program uses up as it
    /// goes on. The logs have to say what counts it: docs/RUNS.md describes how. This runs no
    /// code either.
    ///
    /// Exit status: 0 if there is a report, also if it says that nothing can be said about the
    /// end, 2 if the files could not be read or do not fit together.
    Forecast {
        /// The run that you ask about, then earlier runs of the same program, which show what
        /// comes later. `log.jsonl#2` is the second start of the program in one file.
        #[arg(required = true, value_name = "RUN")]
        runs: Vec<PathBuf>,
        /// The total that measures the progress, or `time` [default: what the files say].
        #[arg(long)]
        axis: Option<String>,
        /// When the budget counts as used up, on any figure: 'free 100' [default: what the
        /// files say, or when nothing is free].
        #[arg(long, value_name = "NAME NUMBER")]
        used_up_at: Option<Limit>,
        /// What the end would be with a change: 'NAME -200' or 'NAME growth -50%'. Can be
        /// given several times. What no part names is called 'without a name'.
        #[arg(long, value_name = "CHANGE")]
        what_if: Vec<Change>,
        /// Use earlier runs with other settings, too.
        #[arg(long)]
        mix_settings: bool,
        /// Write JSON to this file, or to standard output for `-`.
        #[arg(long)]
        json: Option<PathBuf>,
        /// Write a page with curves to this file.
        #[arg(long)]
        html: Option<PathBuf>,
    },
}

fn parse_profile(name: &str) -> Result<Profile, String> {
    let found = Profile::ALL.into_iter().find(|p| p.name() == name);
    found.ok_or_else(|| {
        let names: Vec<_> = Profile::ALL.iter().map(|p| p.name()).collect();
        format!("use one of: {}", names.join(", "))
    })
}

fn parse_scenario(name: &str) -> Result<Scenario, String> {
    let found = Scenario::ALL.into_iter().find(|s| s.name() == name);
    found.ok_or_else(|| {
        let names: Vec<_> = Scenario::ALL.iter().map(|s| s.name()).collect();
        format!("use one of: {}", names.join(", "))
    })
}

#[derive(Clone, Copy, ValueEnum)]
enum Size {
    /// Eight frames with little memory, for `explore`. The seed selects the memory layout.
    Short,
    /// A few seconds, in a memory layout that the seed selects.
    Quick,
    /// 30 s, always in the same memory layout.
    Full,
}

#[derive(Args)]
struct Workload {
    /// The kind of workload: `streaming` for many textures, or `shared-queues` for
    /// resources that several queues use at the same time while one is late.
    #[arg(long, value_parser = parse_scenario, default_value = "streaming")]
    workload: Scenario,
    /// Selects the workload.
    #[arg(long, default_value_t = 1)]
    seed: u64,
    /// How much of it [default: full, or short for `explore`].
    #[arg(long, value_enum)]
    size: Option<Size>,
}

impl Workload {
    fn generate(&self) -> Recording {
        Recording::of_inputs(match self.size.unwrap_or(Size::Full) {
            Size::Short => self.workload.short(self.seed),
            Size::Quick => self.workload.quick(self.seed),
            Size::Full => self.workload.full(self.seed),
        })
    }
}

#[derive(Args)]
struct Source {
    /// The recording to replay. Without it, a workload is generated.
    #[arg(conflicts_with_all = ["seed", "size", "workload"])]
    recording: Option<PathBuf>,
    #[command(flatten)]
    synth: Workload,
}

impl Source {
    fn load(&self) -> Result<Recording, String> {
        match &self.recording {
            Some(path) => read(path),
            None => Ok(self.synth.generate()),
        }
    }
}

fn read(path: &Path) -> Result<Recording, String> {
    let error = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let file = File::open(path).map_err(|e| error(&e))?;
    Recording::read(BufReader::new(file)).map_err(|e| error(&e))
}

fn write(path: &Path, recording: &Recording) -> Result<(), String> {
    let error = |e: &dyn std::fmt::Display| format!("{}: {e}", path.display());
    let file = File::create(path).map_err(|e| error(&e))?;
    let out = BufWriter::new(file);
    let text = path
        .extension()
        .is_some_and(|e| e == "jsonl" || e == "json");
    let mut out = if text {
        recording.write_text(out).map_err(|e| error(&e))?
    } else {
        recording.write_binary(out).map_err(|e| error(&e))?
    };
    out.flush().map_err(|e| error(&e))?;
    let count = recording.records().len();
    println!("{}: {count} records", path.display());
    Ok(())
}

fn rules(path: Option<PathBuf>) -> Result<RuleSettings, String> {
    path.map_or(Ok(RuleSettings::default()), |p| RuleSettings::read(&p))
}

/// Runs the command line for `target`. The result is the exit status.
pub fn main_with(target: &dyn Target) -> ExitCode {
    ExitCode::from(run_with(target, std::env::args_os()))
}

/// Does the same with these arguments, of which the first is the name of the program.
pub fn run_with(target: &dyn Target, args: impl IntoIterator<Item = OsString>) -> u8 {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(message) => {
            // Nothing can be done if this fails, and `--help` arrives here, too.
            let _ = message.print();
            return u8::try_from(message.exit_code()).unwrap_or(2);
        }
    };
    match run(target, cli.command) {
        Ok(status) => status,
        Err(message) => {
            eprintln!("error: {message}");
            2
        }
    }
}

/// Returns the exit status.
fn run(target: &dyn Target, command: Command) -> Result<u8, String> {
    let config = |given: Option<String>, index: usize| {
        let configs = target.configs();
        let first = configs.first().cloned();
        given
            .or_else(|| configs.get(index).cloned())
            .or(first)
            .ok_or_else(|| "the target has no configuration".to_owned())
    };
    // Whether everything that was checked is in order.
    let fine = match command {
        Command::Synth { out, synth } => {
            write(&out, &synth.generate())?;
            Ok(true)
        }
        Command::Convert { input, out } => {
            let recording = read(&input)?;
            for note in recording.notes() {
                eprintln!("note: {note}");
            }
            write(&out, &recording)?;
            Ok(true)
        }
        Command::Judge {
            recording,
            rules: file,
            json,
        } => judge::run(&judge::Request {
            target,
            recording: read(&recording)?,
            rules: rules(file)?,
            json,
        }),
        Command::Replay {
            source,
            config: given,
            bug,
            faults,
            fault_seed,
            rules: file,
            json,
        } => replay::run(&replay::Request {
            target,
            recording: source.load()?,
            config: config(given, 0)?,
            bug,
            faults,
            fault_seed,
            rules: rules(file)?,
            json,
        }),
        Command::Explore {
            mut source,
            config: given,
            bug,
            faults,
            fault_seed,
            runs,
            seconds,
            order_seed,
            without_points,
            save,
            repeat,
            rules: file,
            json,
        } => {
            source.synth.size = source.synth.size.or(Some(Size::Short));
            let what = match repeat {
                Some(file) => explore::Asked::Repeat {
                    file,
                    config: given,
                    bug,
                },
                None => explore::Asked::Search {
                    recording: Box::new(source.load()?),
                    config: config(given, 0)?,
                    bug,
                    faults,
                    fault_seed,
                    order_seed,
                },
            };
            let ended = explore::run(&explore::Request {
                target,
                what,
                points: !without_points,
                runs,
                seconds,
                rules: file.map(|file| RuleSettings::read(&file)).transpose()?,
                save,
                json,
            })?;
            return Ok(ended as u8);
        }
        Command::Compare {
            source,
            a,
            b,
            rules: file,
            json,
            html,
        } => compare::run(&compare::Request {
            target,
            recording: source.load()?,
            configs: [config(a, 0)?, config(b, 1)?],
            rules: rules(file)?,
            json,
            html,
        }),
        Command::Runs {
            command:
                Runs::Compare {
                    a,
                    b,
                    same,
                    same_a,
                    same_b,
                    axis,
                    fail_if,
                    json,
                    html,
                },
        } => runs::run(&runs::Request {
            sides: [a, b],
            same,
            same_as: [same_a, same_b],
            axis,
            bounds: fail_if,
            json,
            html,
        }),
        Command::Runs {
            command:
                Runs::Forecast {
                    runs,
                    axis,
                    used_up_at,
                    what_if,
                    mix_settings,
                    json,
                    html,
                },
        } => runs::run_forecast(&runs::ForecastRequest {
            runs,
            options: ForecastOptions {
                axis,
                used_up_at,
                what_if,
                mix_settings,
            },
            json,
            html,
        }),
        Command::Frames { command } => frames::run(&command),
        Command::Contents { command } => contents::run(&command),
        Command::Calibrate {
            bug_seeds,
            clean_seeds,
            live_seconds,
            live_allow_mib,
            live_recording,
            rules: file,
            json,
        } => calibrate::run(&calibrate::Request {
            target,
            bug_seeds,
            clean_seeds,
            live_seconds,
            live_recording,
            live_allow_bytes: live_allow_mib.map(|mib| mib.saturating_mul(1 << 20)),
            rules: rules(file)?,
            json,
        }),
    }?;
    Ok(u8::from(!fine))
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn the_command_line_is_consistent() {
        Cli::command().debug_assert();
    }
}
