//! The verdict is the same, whether an allocator is attached in Rust or in C.

mod common;
mod twin;

use common::{Language, Program, compilers, root, scratch, test_program, text};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use twin::TwinTarget;
use ugv_core::Profile;
use ugv_trace::synth::Scenario;

const BUGS: [&str; 3] = [
    "zeroing-forgotten",
    "fence-too-early",
    "second-death-missed",
];

/// The twin in C.
fn twin_in_c() -> Option<&'static Path> {
    static PROGRAM: OnceLock<Option<PathBuf>> = OnceLock::new();
    let program = PROGRAM.get_or_init(|| {
        let mut program = test_program("twin", Language::C11);
        program.with_ugv = true;
        compilers().first().map(|c| c.build(&program))
    });
    program.as_deref()
}

/// The same, but it keeps its lock for the whole of each call.
fn twin_in_c_without_overlap() -> Option<PathBuf> {
    let mut program = test_program("twin", Language::C11);
    program.name = "twin-one-call".to_owned();
    program.with_ugv = true;
    program.defines.push("ONE_CALL_AT_A_TIME".to_owned());
    compilers().first().map(|c| c.build(&program))
}

/// The file with a report, up to the measured times. Everything before is the result, and it
/// has a digest of all that happened.
fn result(path: &Path) -> String {
    let report = std::fs::read_to_string(path).unwrap();
    let end = report.find("\"timing\"").expect("a report has times");
    report[..end].to_owned()
}

/// Runs the same command for both and compares. Returns the exit status and the result.
fn both(c: &Path, name: &str, args: &[&str]) -> (u8, String) {
    let dir = scratch("verdicts");
    // Two tests can run the same job at the same time.
    static RUNS: AtomicUsize = AtomicUsize::new(0);
    let run = RUNS.fetch_add(1, Ordering::Relaxed);
    let [of_c, of_rust] = ["c", "rust"].map(|l| dir.join(format!("{name}.{run}.{l}.json")));
    let output = Command::new(c).args(args).arg("--json").arg(&of_c).output();
    let output = output.unwrap();
    let mut all = vec!["ugv".into()];
    all.extend(args.iter().map(Into::into));
    all.extend(["--json".into(), of_rust.clone().into_os_string()]);
    let status = ugv_cli::run_with(&TwinTarget, all);
    assert_eq!(
        output.status.code(),
        Some(status.into()),
        "{name}: {}",
        text(&output)
    );
    let [of_c, of_rust] = [&of_c, &of_rust].map(|path| {
        let result = result(path);
        std::fs::remove_file(path).unwrap();
        result
    });
    assert!(of_c == of_rust, "{name} differs:\n{of_c}\n{of_rust}");
    (status, of_c)
}

/// Runs all jobs on a few threads. Returns the results in the order of the jobs.
fn each<J: Sync, R: Send>(jobs: &[J], run: impl Fn(&J) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let threads = std::thread::available_parallelism().map_or(4, usize::from);
    let mut results: Vec<(usize, R)> = std::thread::scope(|scope| {
        let work = || {
            let mut done = Vec::new();
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let Some(job) = jobs.get(index) else {
                    return done;
                };
                done.push((index, run(job)));
            }
        };
        let threads: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().unwrap())
            .collect()
    });
    results.sort_by_key(|(index, _)| *index);
    results.into_iter().map(|(_, result)| result).collect()
}

struct Job {
    seed: u64,
    workload: &'static str,
    faults: &'static str,
    bug: Option<&'static str>,
}

impl Job {
    /// Rule 5 needs four long runs of its own, so only some of the jobs apply it.
    fn run(&self, c: &Path, rules: Option<&Path>) -> (u8, String) {
        let Self {
            seed,
            workload,
            faults,
            bug,
        } = *self;
        let name = format!("{seed}-{workload}-{faults}-{}", bug.unwrap_or("none"));
        let number = seed.to_string();
        let config = ["oldest-heap", "fullest-heap"][seed as usize / 3 % 2];
        let mut args = vec!["replay", "--size", "quick", "--seed", &number];
        args.extend(["--workload", workload, "--faults", faults]);
        args.extend(["--fault-seed", &number, "--config", config]);
        if let Some(rules) = rules {
            args.extend(["--rules", rules.to_str().unwrap()]);
        }
        if let Some(bug) = bug {
            args.extend(["--bug", bug]);
        }
        both(c, &name, &args)
    }
}

#[test]
fn an_allocator_gets_the_same_verdict_in_c_as_in_rust() {
    compare_verdicts(false);
}

#[test]
#[ignore = "takes long: all faults for each seed"]
fn an_allocator_gets_the_same_verdict_in_c_as_in_rust_for_every_combination() {
    compare_verdicts(true);
}

/// 21 seeds. If not `all`, the faults take turns: each seed meets two of the seven, and each bug
/// one, in one of the workloads.
fn compare_verdicts(all: bool) {
    let Some(c) = twin_in_c() else { return };
    let rules = scratch("verdicts").join("without-rule-5.json");
    std::fs::write(&rules, r#"{"rules":{"bounded-work":{"enabled":false}}}"#).unwrap();
    let mut jobs = Vec::new();
    for seed in 1..=21 {
        for (w, workload) in Scenario::ALL.map(Scenario::name).into_iter().enumerate() {
            for (f, faults) in Profile::ALL.map(Profile::name).into_iter().enumerate() {
                let turn = (seed as usize + f) % 7;
                let clean = (all || turn < 2).then_some(None);
                let bugs = BUGS.into_iter().enumerate();
                let bugs = bugs.filter(|(b, _)| all || (turn == b + 2 && (turn + f) % 2 == w));
                jobs.extend(
                    clean
                        .into_iter()
                        .chain(bugs.map(|(_, b)| Some(b)))
                        .map(|bug| Job {
                            seed,
                            workload,
                            faults,
                            bug,
                        }),
                );
            }
        }
    }
    let found = each(&jobs, |job| job.run(c, Some(&rules)).0);
    for (job, status) in jobs.iter().zip(&found) {
        assert!(job.bug.is_some() || *status == 0, "seed {}", job.seed);
    }
    for bug in BUGS {
        let runs = jobs
            .iter()
            .zip(&found)
            .filter(|(job, _)| job.bug == Some(bug));
        let runs: Vec<u8> = runs.map(|(_, status)| *status).collect();
        let caught = runs.iter().filter(|status| **status == 1).count();
        println!("{bug}: found in {caught} of {} runs", runs.len());
        assert!(caught > runs.len() / 2, "{bug}: {caught} of {}", runs.len());
    }
    println!("{} runs compared", jobs.len());
}

/// Also with rule 5. CI compares the file between Linux and Windows.
#[test]
fn some_results_are_kept_for_a_comparison_between_systems() {
    let Some(c) = twin_in_c() else { return };
    let mut jobs = Vec::new();
    for (seed, faults) in (1..).zip(Profile::ALL.map(Profile::name)) {
        for (workload, bug) in Scenario::ALL
            .map(Scenario::name)
            .into_iter()
            .zip([None, Some(BUGS[seed as usize % 3])])
        {
            jobs.push(Job {
                seed,
                workload,
                faults,
                bug,
            });
        }
    }
    let mut results = each(&jobs, |job| job.run(c, None).1);
    let (_, calibration) = both(
        c,
        "calibrate",
        &[
            "calibrate",
            "--bug-seeds=6",
            "--clean-seeds=6",
            "--live-seconds=0",
        ],
    );
    let (_, comparison) = both(c, "compare", &["compare", "--size=quick", "--seed=5"]);
    results.extend([calibration, comparison]);
    // Each result is an object that has lost its end.
    let results: Vec<String> = results
        .iter()
        .map(|r| format!("{}}}", r.trim_end().trim_end_matches(',')))
        .collect();
    let all = format!("[{}]\n", results.join(",\n"));
    serde_json::from_str::<serde_json::Value>(&all).unwrap();
    std::fs::write(scratch("results").join("twin.json"), all).unwrap();
}

/// Calls that overlap are not for this: a replay cannot repeat them. That is
/// `a_replay_does_not_repeat_submissions_that_overlap` in `ugv-cli`.
/// Every order leads to the same steps in both, as they announce the same locks.
#[test]
fn explore_finds_the_same_in_c_as_in_rust() {
    let Some(c) = twin_in_c() else {
        return;
    };
    let jobs = [("streaming", "none"), ("shared-queues", "everything")];
    let results = each(&jobs, |(workload, faults)| {
        let mut args = ["explore", "--runs", "1500", "--workload"].to_vec();
        args.extend([workload, "--faults", faults]);
        both(c, &format!("explore-{workload}"), &args)
    });
    for (status, result) in results {
        assert_eq!(status, 0, "{result}");
        assert!(result.contains("\"orders\": 1500"), "{result}");
    }
}

/// Runs code that takes a lock and calls the GPU while a thread ends, in many orders. Some of them
/// hold up one thread there and let another one end.
fn explore_while_threads_end(how: &str, expected: i32, says: &str) {
    let source = root().join("crates/ugv-c/tests/c/thread_ends.cpp");
    let mut program = Program::new(&format!("ends-{how}"), Language::Cpp11, &[&source]);
    program.with_ugv = true;
    for compiler in compilers() {
        let program = compiler.build(&program);
        let json = scratch("thread-ends").join(format!("{how}-{compiler:?}.json"));
        let mut command = Command::new(program);
        command.args([how, "explore", "--runs", "1500", "--json"]);
        let output = command.arg(&json).output().unwrap();
        assert_eq!(output.status.code(), Some(expected), "{}", text(&output));
        let result = result(&json);
        assert!(result.contains(says), "{result}");
    }
}

/// On Windows, the system has a lock of its own while it calls these destructors.
#[test]
fn a_thread_local_object_in_cpp_can_call_the_gpu_when_its_thread_ends() {
    explore_while_threads_end("local", 0, "\"orders\": 1500");
    // A run can also end while a thread is there. It stays there until the process ends.
    explore_while_threads_end("fails", 1, "somebody is about to leave");
}

#[cfg(unix)]
#[test]
fn a_key_of_a_thread_can_call_the_gpu_when_its_thread_ends() {
    explore_while_threads_end("key", 0, "\"orders\": 1500");
}

#[test]
fn the_allocator_in_c_passes_the_calibration_with_a_run_in_real_time() {
    let Some(c) = twin_in_c_without_overlap() else {
        return;
    };
    let args = [
        "calibrate",
        "--bug-seeds=6",
        "--clean-seeds=3",
        "--live-seconds=2",
    ];
    let output = Command::new(c).args(args).output().unwrap();
    let report = text(&output);
    assert_eq!(output.status.code(), Some(0), "{report}");
    // It records its inputs itself, so nothing may differ.
    let live = "passed   replay matches a live run: every decision and all heap memory the same";
    assert!(report.contains(live), "{report}");
    assert!(report.contains("3 of 3 bugs found"), "{report}");
}

#[test]
fn recordings_and_other_commands_work_from_c() {
    let Some(c) = twin_in_c() else { return };
    let dir = scratch("commands");
    let example = root().join("docs/format-examples/minimal.jsonl");
    let example = example.to_str().unwrap();
    let ugv = |args: &[&str]| {
        let output = Command::new(c).current_dir(&dir).args(args).output();
        let output = output.unwrap();
        (output.status.code(), text(&output))
    };
    let (status, report) = ugv(&["judge", example]);
    assert_eq!(status, Some(0), "{report}");
    assert!(
        report.starts_with("6 records of an unnamed program"),
        "{report}"
    );
    assert_eq!(ugv(&["synth", "own.ugv", "--size=quick"]).0, Some(0));
    assert_eq!(ugv(&["convert", "own.ugv", "own.jsonl"]).0, Some(0));
    let (_, one) = both(
        c,
        "file",
        &["replay", dir.join("own.jsonl").to_str().unwrap()],
    );
    let (_, other) = both(c, "seed", &["replay", "--size=quick"]);
    let digest = |result: &str| {
        let result = format!("{}}}", result.trim_end().trim_end_matches(','));
        let result: serde_json::Value = serde_json::from_str(&result).unwrap();
        result["result"]["run"]["digest"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    assert_eq!(digest(&one), digest(&other));
    let (status, message) = ugv(&["judge", "missing.ugv"]);
    assert_eq!(status, Some(2));
    assert!(message.starts_with("error: missing.ugv: "), "{message}");
}
