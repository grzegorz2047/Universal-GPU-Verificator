//! The command `ugv explore`, with the reference allocator and with a few small programs.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use ugv_cli::Target;
use ugv_core::{Factory, Harness, MemoryReport, Subject};
use ugv_trace::{Input, Outcome, QueueId};

fn file(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("explore");
    std::fs::create_dir_all(&dir).unwrap();
    dir.join(name)
}

/// Runs a command of `ugv`. Returns the exit status and what a reader sees.
fn ugv(args: &[&str]) -> (i32, String) {
    let output = Command::new(env!("CARGO_BIN_EXE_ugv")).args(args).output();
    let output = output.unwrap();
    let errors = String::from_utf8_lossy(&output.stderr).into_owned();
    let said = String::from_utf8(output.stdout).unwrap();
    let status = output.status.code().unwrap();
    (status, if status == 2 { errors } else { said })
}

const REVIVED: [&str; 11] = [
    "explore",
    "--bug",
    "revived-while-being-freed",
    "--config",
    "first-fit,grace-ms=1",
    "--runs",
    "2000",
    "--workload",
    "shared-queues",
    "--seed",
    "5",
];

#[test]
fn a_mistake_that_no_replay_shows_is_found_shown_and_repeated() {
    let short = [
        "replay", "--size", "short", "--bug", REVIVED[2], "--config", REVIVED[4],
    ];
    let (status, said) = ugv(&short);
    assert_eq!(status, 0, "{said}");

    let saved = file("revived.order");
    let saved = saved.to_str().unwrap();
    let mut args = REVIVED.to_vec();
    args.extend(["--save", saved]);
    let (status, said) = ugv(&args);
    assert_eq!(status, 1, "{said}");
    for part in [
        "Broken: rule 1, reuse-after-fence (destroyed while in use), with 1 switch and no moved \
         fence, not with less.",
        "the same happened in 10 of them",
        "HELD UP at \"release decided,",
        "GOES ON",
        "is free <-- HERE",
        "ThreadSanitizer",
        "LIMITS",
    ] {
        assert!(said.contains(part), "`{part}` is missing: {said}");
    }
    // The documentation shows this report.
    let docs = include_str!("../../../docs/EXPLORE.md").replace('\r', "");
    let start = said.find("Broken:").unwrap();
    let table = &said[start..said.find("\nLIMITS").unwrap()];
    for line in table.lines() {
        assert!(
            docs.contains(line.trim_end()),
            "not in the documentation: {line}"
        );
    }
    // Nothing in it is a time that was measured.
    assert_eq!(ugv(&args), (status, said));

    let (status, said) = ugv(&["explore", "--repeat", saved]);
    assert_eq!(status, 1, "{said}");
    assert!(said.contains("The saved order shows it again"), "{said}");
    // Nothing says that all inputs are needed if making it small did not come to its end.
    let needs = "inputs that it needs";
    assert!(said.contains(needs), "{said}");
    let text = std::fs::read_to_string(saved).unwrap();
    let marked = text.replacen(
        "\"moved_fences\":0",
        "\"moved_fences\":0,\"cut_short\":true",
        1,
    );
    assert_ne!(marked, text);
    let cut = file("cut-short.order");
    std::fs::write(&cut, marked).unwrap();
    let (status, said) = ugv(&["explore", "--repeat", cut.to_str().unwrap()]);
    assert_eq!(status, 1, "{said}");
    assert!(!said.contains(needs), "{said}");
    assert!(said.contains("so less may be enough"), "{said}");
    // The inputs were only made small in the saved order, and what is saved now is another one.
    let place = "\"place\":\"";
    let other = file("other.order");
    std::fs::write(&other, text.replacen(place, "\"place\":\"point gone, ", 1)).unwrap();
    let (other, next) = (other.to_str().unwrap(), file("next.order"));
    let next = next.to_str().unwrap();
    let (status, said) = ugv(&["explore", "--repeat", other, "--save", next]);
    assert_eq!(status, 1, "{said}");
    assert!(said.contains("no longer fits"), "{said}");
    assert!(!said.contains(needs), "{said}");
    let (status, said) = ugv(&["explore", "--repeat", next]);
    assert_eq!(status, 1, "{said}");
    assert!(said.contains("The saved order shows it again"), "{said}");
    assert!(!said.contains(needs), "{said}");
    // What cannot be written down is reported all the same.
    let nowhere = file("no such directory").join("x");
    let nowhere = nowhere.to_str().unwrap();
    for how in ["--save", "--json"] {
        for found in [&REVIVED[..], &["explore", "--repeat", saved]] {
            let (status, said) = ugv(&[found, &[how, nowhere]].concat());
            assert_eq!(status, 1, "{how}: {said}");
            assert!(said.contains("is free <-- HERE"), "{how}: {said}");
            let error = format!("What went wrong after it was found: {nowhere}: ");
            assert!(said.contains(&error), "{how}: {said}");
        }
    }
    let (status, said) = ugv(&["explore", "--repeat", saved, "--bug", "none"]);
    assert_eq!(status, 3, "{said}");
    assert!(said.contains("none of the "), "{said}");
    assert!(!said.contains("fixed"), "{said}");
}

const CARELESS: [&str; 7] = [
    "explore",
    "--bug",
    "reuse-without-zeroing",
    "--config",
    "first-fit,grace-ms=1",
    "--runs",
    "300",
];

#[test]
fn a_mistake_that_does_not_depend_on_the_order_is_called_that() {
    let mut args = CARELESS.to_vec();
    args.extend(["--seed", "2"]);
    let (status, said) = ugv(&args);
    assert_eq!(status, 1, "{said}");
    assert!(said.contains("does not depend on the order"), "{said}");
    assert!(!said.contains("Tried:"), "{said}");
}

/// Then there is nothing with fewer switches to look for. That once went on for ever.
#[test]
fn a_finding_can_need_no_switch_at_all() {
    let mut args = CARELESS.to_vec();
    args.extend(["--workload", "shared-queues", "--seed", "5"]);
    let (status, said) = ugv(&args);
    assert_eq!(status, 1, "{said}");
    let sentence = "(old contents read), with no switch and no moved fence.";
    assert!(said.contains(sentence), "{said}");
}

#[test]
fn if_nothing_is_found_only_that_is_said() {
    let (status, said) = ugv(&["explore", "--runs", "300", "--workload", "shared-queues"]);
    assert_eq!(status, 0, "{said}");
    let sentence = "Nothing was found in the orders that were tried.";
    assert!(said.contains(sentence), "{said}");
    assert!(said.contains("random orders of many"), "{said}");
    assert!(said.contains("none of the orders with 1 switch"), "{said}");
    assert!(!said.contains("race"), "{said}");
}

/// In a long workload, decisions are made in some frames only, and the report says which.
#[test]
fn a_long_workload_is_looked_at_through_windows() {
    let json = file("long.json");
    let args = ["explore", "--size", "quick", "--runs", "70", "--json"];
    let mut args = args.to_vec();
    args.push(json.to_str().unwrap());
    let (status, said) = ugv(&args);
    assert_eq!(status, 0, "{said}");
    let report: Value = serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
    let tried = &report["result"]["tried"];
    let windows = tried["windows"].as_array().unwrap();
    let frames = tried["frames"].as_u64().unwrap();
    assert!(!windows.is_empty() && frames > 100, "{tried}");
    assert!((windows.len() as u64) < frames);
    assert!(said.contains("Tried: frames "), "{said}");
    assert!(tried["random"].as_u64().unwrap() >= 35, "{tried}");
}

/// A program with a mistake in two versions: it either announces that it has no locks, or says
/// nothing about them.
struct NoLock {
    announces: bool,
}

struct NoLockCode {
    harness: Harness,
    announces: bool,
    created: AtomicU64,
}

impl Subject for NoLockCode {
    fn input(&self, input: &Input) {
        if let Input::ResourceCreated { id: resource, .. } = *input {
            self.created.fetch_add(1, Relaxed);
            let outcome = Outcome::ResourceEnded { resource };
            self.harness.outcomes.report(outcome);
        }
    }

    fn maintain(&self) {
        let before = self.created.load(Relaxed);
        let _ = self.harness.backend.completed(QueueId(0));
        let after = self.created.load(Relaxed);
        assert_eq!(before, after, "somebody came in between");
    }

    fn announces_all_locks(&self) -> bool {
        self.announces
    }

    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }

    fn finish(&self) {}
}

impl Target for NoLock {
    fn name(&self) -> &str {
        "no lock"
    }

    fn configs(&self) -> Vec<String> {
        vec!["only".to_owned()]
    }

    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let announces = self.announces;
        Ok(Box::new(move |harness| {
            Box::new(NoLockCode {
                harness,
                announces,
                created: 0.into(),
            })
        }))
    }
}

fn no_lock(announces: bool, more: &[&str]) -> (u8, Value) {
    let json = file(&format!("no-lock-{announces}-{}.json", more.len()));
    let args = ["ugv", "explore", "--runs", "400", "--json"];
    let mut args: Vec<_> = args.map(Into::into).into();
    args.push(json.clone().into_os_string());
    args.extend(more.iter().map(Into::into));
    let status = ugv_cli::run_with(&NoLock { announces }, args);
    let report: Value = serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
    (status, report["result"].clone())
}

#[test]
fn a_panic_is_found_and_reports_without_a_lock_are_named() {
    let (status, result) = no_lock(true, &[]);
    assert_eq!(status, 1, "{result:#}");
    let finding = &result["finding"];
    assert_eq!(finding["what"], "panic");
    assert_eq!(finding["switches"], 1);
    let message = finding["message"].as_str().unwrap();
    assert!(message.contains("somebody came in between"), "{message}");
    // The report came while the step was open, and no lock kept it in order.
    let reports = &finding["unordered_reports"];
    assert_eq!(reports[0], "resource-ended", "{finding:#}");
}

/// Then a thread is held up only between two calls, and the report says so.
#[test]
fn code_that_says_nothing_about_its_locks_is_only_held_up_between_calls() {
    let (status, result) = no_lock(false, &[]);
    assert_eq!(status, 0, "{result:#}");
    let notes = result["notes"].to_string();
    assert!(notes.contains("does not say that it announces"), "{notes}");
    assert_eq!(result["tried"]["overlapped"], 0);
}

/// A limit of a rule decides what is a mistake, so the file has to say with which it was found.
#[test]
fn a_saved_order_contains_the_settings_of_the_rules() {
    let (saved, strict, usual) = (
        file("strict.order"),
        file("strict.json"),
        file("usual.json"),
    );
    let limit = r#"{ "rules": { "reclaim-in-time": { "within_ms": 15 } } }"#;
    std::fs::write(&strict, limit).unwrap();
    std::fs::write(&usual, "{}").unwrap();
    let [saved, strict, usual] = [&saved, &strict, &usual].map(|p| p.to_str().unwrap());
    // Correct code, which frees everything a little later than that.
    let args = [
        "explore",
        "--config",
        "first-fit,grace-ms=1",
        "--runs",
        "600",
        "--seed",
        "5",
        "--rules",
        strict,
        "--save",
        saved,
    ];
    let (status, said) = ugv(&args);
    assert_eq!(status, 1, "{said}");
    assert!(said.contains("rule 3"), "{said}");
    let (status, said) = ugv(&["explore", "--repeat", saved]);
    assert_eq!(status, 1, "{said}");
    assert!(said.contains("The saved order shows it again"), "{said}");
    // Others can be given.
    let args = [
        "explore", "--repeat", saved, "--rules", usual, "--runs", "500",
    ];
    let (status, said) = ugv(&args);
    assert_eq!(status, 3, "{said}");
}
