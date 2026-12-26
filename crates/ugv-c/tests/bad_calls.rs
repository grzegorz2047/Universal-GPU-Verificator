//! Mistakes of the C side of `ugv.h`: each is noticed, named, and never a crash.

mod common;

use common::{Compiler, Language, compilers, scratch, test_program, text};
use serde_json::Value;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::process::Command;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// `bad_calls.c`, if possible with AddressSanitizer, and a file that switches rule 5 off.
fn program() -> Option<&'static (PathBuf, PathBuf)> {
    static PROGRAM: OnceLock<Option<(PathBuf, PathBuf)>> = OnceLock::new();
    let build = |compiler: Compiler| {
        let mut program = test_program("bad_calls", Language::C11);
        program.with_ugv = true;
        if compiler.sanitizes("address") {
            program.flags.push("-fsanitize=address".to_owned());
        }
        let rules = scratch("bad-calls").join("rules.json");
        std::fs::write(&rules, r#"{"rules":{"bounded-work":{"enabled":false}}}"#).unwrap();
        (compiler.build(&program), rules)
    };
    let program = PROGRAM.get_or_init(|| compilers().first().copied().map(build));
    program.as_ref()
}

/// Runs the program with a mistake. Returns the exit status and all that it wrote.
fn run<A: AsRef<OsStr>>(mistake: &str, args: &[A]) -> Option<(i32, String)> {
    let (program, _) = program()?;
    let mut command = Command::new(program);
    // The subject of a failed run is leaked. `ugv.h` says so.
    command.env("ASAN_OPTIONS", "detect_leaks=0");
    let output = command.arg(mistake).args(args).output().unwrap();
    let text = text(&output);
    // A signal has no code.
    let code = output.status.code();
    let code = code.unwrap_or_else(|| panic!("{mistake}: {}\n{text}", output.status));
    assert!(
        text.contains("back in main") || code == 2,
        "{mistake}: {code}\n{text}"
    );
    Some((code, text))
}

/// A replay with a mistake in the subject.
fn replay(mistake: &str, faults: &str) -> Option<(i32, String)> {
    let (_, rules) = program()?;
    let rules = rules.to_str().unwrap();
    let args = [
        "replay",
        "--size=quick",
        "--faults",
        faults,
        "--rules",
        rules,
    ];
    run(mistake, &args)
}

/// The run fails with this message, and nothing of the subject is called after it.
fn fails(mistake: &str, faults: &str, message: &str) {
    let Some((code, text)) = replay(mistake, faults) else {
        return;
    };
    assert_eq!(code, 1, "{mistake}: {text}");
    let error = text.lines().find(|l| l.starts_with("ERROR: "));
    let error = error.unwrap_or_else(|| panic!("{mistake}: {text}"));
    assert!(error.contains(message), "{mistake}: {error}");
    assert!(!text.contains("destroyed"), "{mistake}: {text}");
}

#[test]
fn a_wrong_call_fails_the_run_and_the_message_names_it() {
    for (mistake, why) in [
        ("ugv_create_heap: no place for the result", "`heap` is null"),
        ("ugv_place: no place for the result", "`placement` is null"),
        ("ugv_completed: no place for the result", "`value` is null"),
        (
            "ugv_free_memory: no place for the result",
            "`bytes` is null",
        ),
        ("ugv_now: no place for the result", "`now` is null"),
        ("ugv_submit: no accesses, but a count", "`accesses` is null"),
        ("ugv_submit: unknown kind", "4 is not a kind of access"),
        ("ugv_point: no name", "`name` is null"),
        ("ugv_point: not UTF-8", "`name` is not UTF-8"),
        ("ugv_fail: no message", "`message` is null"),
        ("ugv_log_input: no input", "`input` is null"),
        (
            "ugv_log_input: wrong size",
            "`input` says that it has 111 bytes",
        ),
        ("ugv_log_input: unknown type", "11 is not a type of input"),
        ("ugv_log_input: unknown use", "4 is not a kind of use"),
        ("ugv_log_input: unknown kind", "3 is not a kind of resource"),
        (
            "ugv_log_input: alignment",
            "the alignment 3 is not a power of two",
        ),
        ("ugv_log_input: mips", "256 mips are too many"),
        ("ugv_log_input: unknown memory", "3 is not a kind of memory"),
    ] {
        let (function, _) = mistake.split_once(':').unwrap();
        fails(
            mistake,
            "none",
            &format!("wrong call of `{function}`: {why}"),
        );
    }
}

#[test]
fn an_error_of_the_code_under_test_ends_the_run() {
    for (mistake, message) in [
        (
            "create returns an error",
            "`create` of the code under test returned 2",
        ),
        (
            "input returns an error",
            "`input` of the code under test returned 1",
        ),
        (
            "input returns a number that is no status",
            "`input` of the code under test returned 77",
        ),
        (
            "maintain returns an error",
            "`maintain` of the code under test returned 2",
        ),
        (
            "memory returns an error",
            "`memory` of the code under test returned 2",
        ),
        (
            "destroy returns an error",
            "`destroy` of the code under test returned 2",
        ),
        ("ugv_fail in create", "no queue is good enough"),
        ("ugv_fail in input", "the books are wrong"),
        (
            "ugv_fail with a text that is not UTF-8",
            "text with \u{FFFD} in it",
        ),
    ] {
        fails(mistake, "none", message);
    }
}

#[test]
fn a_failure_on_another_thread_is_seen_below_the_call_that_started_it() {
    // `ugv_point` runs `maintain` on a thread of the harness, and the panic there goes on in
    // the thread that called `ugv_point`, below code in C.
    let step = "`maintain` of the code under test returned 2";
    fails("a step on another thread fails", "thread-switch", step);
    let message = "this step went wrong";
    fails(
        "ugv_fail in a step on another thread",
        "thread-switch",
        message,
    );
}

/// Calibrates with a mistake in the subject of the live run only. Returns the exit status, the
/// checks of the JSON file, and all that was written.
fn calibrate(mistake: &str) -> Option<(i32, Vec<Value>, String)> {
    // Two tests can run at the same time.
    static RUNS: AtomicUsize = AtomicUsize::new(0);
    let run_number = RUNS.fetch_add(1, Ordering::Relaxed);
    let json = scratch("bad-calls-live").join(format!("{run_number}.json"));
    let _ = std::fs::remove_file(&json);
    let args = ["calibrate", "--bug-seeds=0", "--clean-seeds=1"];
    let mut args: Vec<&OsStr> = args.map(OsStr::new).to_vec();
    args.extend([OsStr::new("--live-seconds=1"), "--json".as_ref()]);
    args.push(json.as_ref());
    let (code, text) = run(mistake, &args)?;
    let report = std::fs::read(&json).unwrap_or_else(|e| panic!("{mistake}: {e}: {text}"));
    let report: Value = serde_json::from_slice(&report).unwrap();
    let checks = report["result"]["checks"].as_array().unwrap().clone();
    Some((code, checks, text))
}

#[test]
fn a_failure_in_the_live_run_is_a_failed_check_and_the_others_go_on() {
    let Some((code, fine, text)) = calibrate("none") else {
        return;
    };
    assert_eq!(code, 0, "{text}");
    assert_eq!(fine[0]["name"], "replay matches a live run");
    let direct = "no false alarms in the recording of the live run";
    assert_eq!(fine[1]["name"], direct);
    assert!(fine.len() > 4, "{fine:#?}");
    let own = "the books are wrong";
    let returned = |name| format!("`{name}` of the code under test returned 2");
    let cases = [
        ("live: ugv_fail in input", own.to_owned()),
        (
            "live: ugv_fail in maintain, input returns first",
            own.to_owned(),
        ),
        (
            "live: ugv_fail in maintain, maintain returns first",
            own.to_owned(),
        ),
        ("live: ugv_fail in create", own.to_owned()),
        ("live: create returns an error", returned("create")),
        ("live: input returns an error", returned("input")),
        ("live: maintain returns an error", returned("maintain")),
        ("live: destroy returns an error", returned("destroy")),
    ];
    for (mistake, reason) in cases {
        let (code, checks, text) = calibrate(mistake).unwrap();
        assert_eq!(code, 1, "{mistake}: {text}");
        let failed = &checks[0];
        assert_eq!(failed["name"], fine[0]["name"]);
        assert_eq!(failed["status"], "FAILED", "{mistake}: {text}");
        let detail = failed["detail"].as_str().unwrap();
        assert!(detail.contains(&reason), "{mistake}: {detail}");
        // The report for people says it, too.
        let line = text.lines().find(|l| l.starts_with("FAILED"));
        assert!(line.is_some_and(|l| l.contains(&reason)), "{text}");
        assert!(!text.contains("another thread of this run"), "{text}");
        assert_eq!(checks[1]["name"], direct);
        assert_eq!(checks[1]["status"], "SKIPPED", "{mistake}: {text}");
        // Nothing else has changed.
        assert_eq!(checks[2..], fine[2..], "{mistake}: {text}");
    }
}

/// `input` holds a lock at `ugv_point` that `maintain` needs. Both threads find out that the run
/// is over, and the reason is the same, whichever of them returns first.
#[test]
fn a_lock_at_a_point_is_named_after_the_limit_whichever_thread_returns_first() {
    std::thread::scope(|scope| {
        for mistake in [
            "a lock at ugv_point, input returns first",
            "a lock at ugv_point, maintain returns first",
        ] {
            let message = "at the point `input` did not return within 20 s";
            scope.spawn(move || fails(mistake, "thread-switch", message));
        }
    });
}

#[test]
fn a_panic_in_the_library_never_reaches_c() {
    let message = "it asks for the fence values again and again while it shuts down";
    fails("a panic below ugv_completed", "none", message);
}

#[test]
fn a_thread_of_the_code_under_test_can_go_on_calling_after_the_run_has_failed() {
    let message = "`input` of the code under test returned 1";
    fails("thread: input returns an error", "none", message);
    fails("thread: ugv_fail", "none", "the books are wrong");
}

#[test]
fn unknown_handles_are_refused_and_the_run_goes_on() {
    let Some((code, text)) = replay("unknown handles", "none") else {
        return;
    };
    assert_eq!(code, 1, "{text}");
    assert!(
        text.contains("destroyed") && !text.contains("ERROR"),
        "{text}"
    );
    // The code has broken the contract, so rule 4 says so.
    assert!(text.contains("the call Unplace was refused, invalid call: unknown placement"));

    // The digest covers all that happened, so a report about an unknown queue or pool leaves no
    // trace.
    let digest = |mistake: &str, file: &str| {
        let json = scratch("bad-calls").join(file);
        let rules = &program().unwrap().1;
        let args: [&OsStr; 6] = [
            "replay".as_ref(),
            "--size=quick".as_ref(),
            "--rules".as_ref(),
            rules.as_ref(),
            "--json".as_ref(),
            json.as_ref(),
        ];
        let (_, text) = run(mistake, &args).unwrap();
        let report = std::fs::read(&json).unwrap_or_else(|e| panic!("{e}: {text}"));
        let report: Value = serde_json::from_slice(&report).unwrap();
        let digest = report["result"]["run"]["digest"].as_str();
        digest.unwrap_or_else(|| panic!("{report:#}")).to_owned()
    };
    let without = digest("unknown handles, no reports", "no-reports.json");
    assert_eq!(digest("unknown handles", "reports.json"), without);
}

#[test]
fn nothing_is_found_without_a_mistake_or_without_a_harness() {
    // A null harness belongs to no run, so the status of the call is all that there is.
    for mistake in ["none", "no harness"] {
        let Some((code, text)) = replay(mistake, "none") else {
            return;
        };
        assert_eq!(code, 0, "{mistake}: {text}");
        assert!(text.contains("destroyed"), "{text}");
    }
}

/// `ugv.h` only allows a leak for a run that fails. Says nothing without AddressSanitizer.
#[test]
fn a_run_that_succeeds_leaks_nothing() {
    let Some((program, rules)) = program() else {
        return;
    };
    let mut command = Command::new(program);
    command.env("ASAN_OPTIONS", "detect_leaks=1").arg("none");
    command
        .args(["replay", "--size=quick", "--rules"])
        .arg(rules);
    let output = command.output().unwrap();
    assert!(output.status.success(), "{}", text(&output));
}

#[test]
fn a_target_with_a_mistake_is_refused_before_anything_runs() {
    let size = "set `struct_bytes` to its `sizeof`";
    for (mistake, message) in [
        ("no target", "`target` is null"),
        ("no arguments", "`argv` is null"),
        ("an argument is null", "`argv` is null"),
        ("target: too small", size),
        ("target: too large", size),
        ("target: size 0", size),
        ("target: older version", "built with version 0 of `ugv.h`"),
        ("target: newer version", "built with version 2 of `ugv.h`"),
        ("target: no name", "`target.name` is null"),
        ("target: name not UTF-8", "`target.name` is not UTF-8"),
        ("target: no configs", "`target.configs` is null"),
        ("target: no configs, count 0", "`target.configs` is empty"),
        ("target: count of configs 0", "`target.configs` is empty"),
        ("target: a config is null", "`target.configs` is null"),
        ("target: config not UTF-8", "`target.configs` is not UTF-8"),
        ("target: no bugs, but a count", "`target.bugs` is null"),
        ("target: no create", "`target.create` is null"),
        ("target: no input", "`target.input` is null"),
        ("target: no maintain", "`target.maintain` is null"),
        ("target: no memory", "`target.memory` is null"),
        ("target: no destroy", "`target.destroy` is null"),
        ("bug: no name", "`target.bugs[].name` is null"),
        ("bug: name not UTF-8", "`target.bugs[].name` is not UTF-8"),
        ("bug: rule 0", "bug `a-bug`: there is no rule 0"),
        ("bug: rule 6", "bug `a-bug`: there is no rule 6"),
        ("bug: no workload", "bug `a-bug`: `workload` is null"),
        (
            "bug: unknown workload",
            "`nothing-to-do` is not one of: streaming, shared-queues",
        ),
        (
            "bug: unknown faults",
            "`bad-luck` is not one of: none, late-fence",
        ),
        (
            "bug: no configs, but a count",
            "bug `a-bug`: `configs` is null",
        ),
        ("bug: a config is null", "bug `a-bug`: `configs` is null"),
        (
            "bug: config not UTF-8",
            "bug `a-bug`: `configs` is not UTF-8",
        ),
    ] {
        let Some((code, text)) = run(mistake, &["replay", "--size=quick"]) else {
            return;
        };
        assert_eq!(code, 2, "{mistake}: {text}");
        let error = text.lines().find(|l| l.starts_with("error: "));
        assert!(
            error.is_some_and(|e| e.contains(message)),
            "{mistake}: {text}"
        );
        assert!(!text.contains("destroyed"), "{mistake}: {text}");
    }
}

#[test]
fn the_command_line_knows_what_the_target_has() {
    let quick = |more: &[&'static str]| [&["replay", "--size=quick"], more].concat();
    for (mistake, args, code, message) in [
        ("none", quick(&["--config=other"]), 0, "bad calls (other)"),
        (
            "none",
            quick(&["--bug=a-bug"]),
            0,
            "bad calls (default, bug a-bug)",
        ),
        (
            "none",
            quick(&["--config=x"]),
            2,
            "error: `x` is not a configuration",
        ),
        ("none", quick(&["--bug=x"]), 2, "error: `x` is not a bug"),
        (
            "accepts",
            quick(&["--config=mine,size=3"]),
            0,
            "bad calls (mine,size=3)",
        ),
        (
            "accepts",
            quick(&["--config=mine,size=4"]),
            2,
            "error: `mine,size=4` is not",
        ),
        ("none", vec!["frob"], 2, "unrecognized subcommand"),
        ("none", vec!["--help"], 0, "Exit status: 0"),
        (
            "none",
            vec!["judge", "missing.ugv"],
            2,
            "error: missing.ugv: ",
        ),
        ("none", vec![], 2, "Usage"),
    ] {
        let Some((found, text)) = run(mistake, &args) else {
            return;
        };
        assert_eq!(found, code, "{args:?}: {text}");
        assert!(text.contains(message), "{args:?}: {text}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt as _;
        let args = [OsStr::new("judge"), OsStr::from_bytes(b"\xff.ugv")];
        let (code, text) = run("none", &args).unwrap();
        assert_eq!(code, 2, "{text}");
        assert!(text.contains("error: `argv` is not UTF-8"), "{text}");
    }
}
