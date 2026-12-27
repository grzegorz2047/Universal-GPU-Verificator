//! `ugv explore` finds the planted mistakes, repeats them from a file, and says the right thing
//! about both kinds of repairs.

use order_mistakes::{Finding, PLANTED, Planted, SECOND};
use serde_json::Value;
use std::collections::BTreeSet;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use ugv_trace::{
    Input, InputTrace, Kind, ListId, Memory, PoolId, QueueId, Recorded, Recording, ResourceDesc,
    ResourceId, Settings, SubmissionId, UseKind,
};

/// Enough for each of them, and it takes only a second.
const RUNS: &str = "1200";

/// The moved gaps that are not found again, in the order of the alphabet. The small workloads do not
/// have what they need, or they need more switches than the mistake; see `NOTES.md`. If another one
/// is missed, its gap is perhaps none.
const MISSED: [&&str; 3] = [
    &"flag-instead-of-count",
    &"too-young-to-be-done",
    &"value-chosen-early",
];

/// A workload that has the situation, and in which it does not take long to make the finding small.
fn seed(planted: &Planted) -> &'static str {
    match planted.name {
        "value-chosen-early" => "4",
        "values-not-compared-again" => "20",
        "never-below-the-start" | "only-uses-looked-at" => "2",
        "flag-instead-of-count" => "6",
        "memory-made-twice" => "5",
        _ => "1",
    }
}

fn dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Runs `explore`. Returns the exit status, what a reader sees, and the result.
fn explore(name: &str, args: &[&str]) -> (i32, String, Value) {
    let json = dir("explored").join(format!("{name}.json"));
    let mut command = Command::new(env!("CARGO_BIN_EXE_order-mistakes"));
    let output = command.arg("explore").args(args).arg("--json").arg(&json);
    let output = output.output().unwrap();
    let said = String::from_utf8(output.stdout).unwrap();
    let errors = String::from_utf8_lossy(&output.stderr);
    let status = output.status.code().unwrap();
    assert_ne!(status, 2, "{name}: {errors}");
    let report = std::fs::read_to_string(&json).unwrap();
    let mut report: Value = serde_json::from_str(&report).unwrap();
    (status, said, report["result"].take())
}

fn each(all: &[&Planted], run: impl Fn(&Planted) + Sync) {
    let next = AtomicUsize::new(0);
    // Each search takes all processors for itself, but not all of the time.
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                while let Some(planted) = all.get(next.fetch_add(1, Ordering::Relaxed)) {
                    run(planted);
                }
            });
        }
    });
}

/// Finds a mistake and saves the order. The report is the same in every byte each time, and CI
/// compares it between the systems. `test` keeps the files of tests that run at the same time apart.
fn found(planted: &Planted, test: &str) -> (PathBuf, String, Value) {
    let name = planted.name;
    let file = dir("orders").join(format!("{test}-{name}.order"));
    let mut args = vec!["--bug", name, "--config", planted.config];
    args.extend(["--workload", planted.workload.name(), "--runs", RUNS]);
    args.extend(["--seed", seed(planted), "--save", file.to_str().unwrap()]);
    let (status, said, result) = explore(&format!("{test}-{name}"), &args);
    assert_eq!(status, 1, "{name}: {said}");
    (file, said, result)
}

#[test]
fn every_planted_mistake_is_found_and_repeats_until_it_is_repaired() {
    let same = Mutex::new(Vec::new());
    let again = Mutex::new(BTreeSet::new());
    let all: Vec<&Planted> = PLANTED.iter().collect();
    each(&all, |planted| {
        let name = planted.name;
        let (file, said, found) = found(planted, "found");
        let finding = &found["finding"];
        // The notes of the author say which other rule the same mistake can break.
        let others: &[&str] = match name {
            "value-chosen-early" => &["reuse-after-fence"],
            "flag-instead-of-count" => &["books-balance"],
            _ => &[],
        };
        let what = finding["what"].as_str().unwrap();
        let expected = match planted.finding {
            Finding::Rule(rule) => rule.name(),
            Finding::Deadlock => "deadlock",
            Finding::Panic => "panic",
        };
        assert!(what == expected || others.contains(&what), "{name}: {said}");
        // No more than the author has written down, and only a few inputs.
        let number = |key: &str| finding[key].as_u64().unwrap();
        let cost = number("switches") + number("moved_fences");
        let predicted = planted.switches + planted.moved_fences;
        assert!(cost <= predicted.into(), "{name}: {said}");
        assert!(number("inputs") <= 25, "{name}: {said}");
        assert_eq!(number("repeated"), 10, "{name}: {said}");
        // Both reports come from other runs than the first one.
        let args = ["--repeat", file.to_str().unwrap()];
        let first = explore(&format!("{name}-again"), &args);
        assert_eq!(first.0, 1, "{name}: {}", first.1);
        assert!(
            first.1.contains("The saved order shows it again"),
            "{}",
            first.1
        );
        assert_eq!(first.2["finding"]["steps"], finding["steps"], "{name}");
        assert_eq!(explore(&format!("{name}-again"), &args), first);
        // The right repair gives no finding, and the report never says that it is one.
        let repeat = |variant: &str| {
            let bug = format!("{name}:{variant}");
            let mut args = vec!["--repeat", file.to_str().unwrap(), "--bug", &bug];
            // The command `table repairs` tries more.
            args.extend(["--runs", "1500"]);
            explore(&format!("{name}-{variant}"), &args)
        };
        let (status, said, result) = repeat("fixed");
        assert_eq!(status, 3, "{name}: {said}");
        assert!(result["finding"].is_null());
        let says = said.contains("orders tried broke a rule")
            || said.contains("the only order that was tried did not break a rule");
        assert!(says, "{name}: {said}");
        // One that only moves the gap is mostly found again.
        let (status, said, _) = repeat("moved");
        if status == 1 {
            again.lock().unwrap().insert(name);
            let says = ["shows it again", "in another order", "shows something else"];
            assert!(says.iter().any(|s| said.contains(s)), "{name}: {said}");
        }
        let text = std::fs::read_to_string(file).unwrap();
        let all = serde_json::json!({ "name": name, "text": said, "result": found, "file": text });
        same.lock().unwrap().push((name, all));
    });
    let again = again.into_inner().unwrap();
    println!("moved gaps that were found again: {again:?}");
    let all: BTreeSet<&str> = PLANTED.iter().map(|p| p.name).collect();
    let missed: Vec<_> = all.difference(&again).collect();
    assert_eq!(missed, MISSED);
    let mut same = same.into_inner().unwrap();
    assert_eq!(same.len(), PLANTED.len());
    same.sort_by_key(|(name, _)| *name);
    let all: Vec<Value> = same.into_iter().map(|(_, all)| all).collect();
    let all = serde_json::to_string_pretty(&all).unwrap();
    std::fs::write(dir("results").join("explore.json"), all).unwrap();
}

/// Two lists for two queues, and nothing in common. The resource of the first one is not needed any
/// more when it is submitted, so the next step may take its slot when that list is over.
fn two_lists() -> InputTrace {
    let desc = ResourceDesc {
        bytes: 1 << 16,
        alignment: 1 << 16,
        kind: Kind::Texture,
        memory: Memory::Placed,
        pool: PoolId(0),
        width: 128,
        height: 128,
        depth: 1,
        mips: 1,
        format: 0,
    };
    let used = |n: u32| Input::FirstUse {
        id: ResourceId(n.into()),
        queue: QueueId(n),
        kind: UseKind::View,
        list: ListId::new(n.into()),
    };
    let submitted = |n: u32| Input::Submitted {
        queue: QueueId(n),
        submission: SubmissionId(1),
        list: ListId::new(n.into()),
    };
    let [first, second] = [1, 2].map(|n| Input::ResourceCreated {
        id: ResourceId(n),
        desc,
    });
    let id = ResourceId(1);
    let all = [
        first,
        second,
        used(1),
        used(2),
        Input::Released { id },
        submitted(1),
        submitted(2),
        Input::Maintenance,
    ];
    let records = (0..).zip(all).map(|(seq, what)| Recorded {
        seq,
        at_ns: 1_000_000 * (seq + 1),
        what,
    });
    InputTrace::new(Settings::default(), records.collect(), 0)
}

/// Each of the moved gaps that are missed above is there, only not in that workload. Those of the
/// second set are not above, so all four of them are here.
#[test]
fn the_other_moved_gaps_are_there() {
    let file = dir("orders").join("two-lists.ugvt");
    let recording = Recording::of_inputs(two_lists());
    recording
        .write_binary(File::create(&file).unwrap())
        .unwrap();
    let file = file.to_str().unwrap();
    let search = |planted: &Planted| {
        let name = planted.name;
        let bug = format!("{name}:moved");
        // Seeds with which it does not take long.
        let (seed, runs) = match name {
            "value-chosen-early" => ("2", "2000"),
            "same-sum-nothing-changed" => ("7", "1000"),
            "newcomers-by-position" => ("2", "1000"),
            "enough-batches-are-over" | "clean-before-it-is" => ("1", "1000"),
            _ => ("1", "30000"),
        };
        // As `NOTES.md` says: more than the one that is tried after a fix.
        let two = name == "flag-instead-of-count";
        let workload = ["--workload", planted.workload.name(), "--seed", seed];
        let workload: &[&str] = if two { &[file] } else { &workload };
        let args = ["--bug", &bug, "--config", planted.config, "--runs", runs];
        let (status, said, result) = explore(&bug.replace(':', "-"), &[&args, workload].concat());
        assert_eq!(status, 1, "{bug}: {said}");
        let least = if two || name == "enough-batches-are-over" {
            2
        } else {
            1
        };
        assert_eq!(result["finding"]["switches"], least, "{bug}: {said}");
    };
    let missed = |p: &&Planted| MISSED.iter().any(|name| **name == p.name);
    let all: Vec<&Planted> = PLANTED.iter().filter(missed).chain(SECOND).collect();
    each(&all, search);
}

/// The saved order holds up two threads during two inputs. If all orders are too many, only those are
/// tried that do the same, and the report must not call that all.
#[test]
fn whatever_is_left_out_after_a_fix_is_said() {
    let planted = PLANTED.iter().find(|p| p.name == "never-below-the-start");
    let (file, ..) = found(planted.unwrap(), "left-out");
    let bug = "never-below-the-start:fixed";
    let args = ["--repeat", file.to_str().unwrap(), "--bug", bug];
    let (status, said, result) = explore("left-out", &[&args[..], &["--runs", "400"]].concat());
    assert_eq!(status, 3, "{said}");
    let tried = &result["tried"];
    let levels = |of: &Value| of["levels"].as_array().unwrap().clone();
    assert!(levels(tried).iter().any(|l| l["all"] == false), "{tried:#}");
    let same = &tried["same_threads"];
    assert!(!same["held_up"].as_array().unwrap().is_empty(), "{same:#}");
    let levels = levels(same);
    assert!(levels.iter().all(|l| l["all"].is_null()), "{same:#}");
    assert!(levels.iter().any(|l| l["all_of_these"] == true), "{same:#}");
    assert!(
        said.contains("Left out: all that hold up another thread"),
        "{said}"
    );
    // Both searches together, and no order counts twice.
    assert!(tried["orders"].as_u64().unwrap() <= 400, "{tried:#}");
}

/// A forced switch asks for something that the held thread keeps. That is so with the mistake and
/// with its right repair, so it is no finding of the table. This waits for 20 s, so it is here, next to
/// other tests that take long.
#[test]
fn a_switch_that_hangs_is_no_finding() {
    std::thread::scope(|scope| {
        for name in ["locks-crossed", "locks-crossed:fixed"] {
            scope.spawn(move || {
                let mut command = Command::new(env!("CARGO_BIN_EXE_order-mistakes"));
                command.args(["table", "one", "thread-switch", name, "1", "2"]);
                let output = command.output().unwrap();
                let errors = String::from_utf8_lossy(&output.stderr);
                assert!(output.status.success(), "{name}: {errors}");
                let one: Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(one["what"], Value::Null, "{name}: {one}");
                assert!(one["hung"].as_u64().unwrap() > 0, "{name}: {one}");
            });
        }
    });
}

/// The file says what the code has to do at a place. If the place is gone, it says so.
#[test]
fn a_file_that_no_longer_fits_says_at_which_step() {
    let planted = PLANTED.iter().find(|p| p.name == "room-before-unplace");
    let planted = planted.unwrap();
    let (file, ..) = found(planted, "misfit");
    let text = std::fs::read_to_string(&file).unwrap();
    let other = dir("orders").join("of-another-program.order");
    // Nobody comes to this place.
    let changed = text.replacen("\"place\":\"", "\"place\":\"point gone, ", 1);
    assert_ne!(changed, text);
    std::fs::write(&other, changed).unwrap();
    let again = |file: &Path| explore("another", &["--repeat", file.to_str().unwrap()]);
    let (status, said, result) = again(&other);
    assert_eq!(status, 1, "{said}");
    assert!(said.contains("no longer fits at step 1 of "), "{said}");
    assert!(
        said.contains("The same rule broke in another order"),
        "{said}"
    );
    assert_eq!(result["repeat"]["fits"], false);
    assert_eq!(result["repeat"]["shown"], "in-another-order");
    // Also if what is left of the order still breaks the rule.
    let (head, rest) = text.split_once('\n').unwrap();
    let (decision, _) = rest.split_once('\n').unwrap();
    let gone = decision.replacen("\"place\":\"", "\"place\":\"point gone, ", 1);
    std::fs::write(&other, format!("{head}\n{gone}\n{rest}")).unwrap();
    let (status, said, result) = again(&other);
    assert_eq!(status, 1, "{said}");
    assert!(said.contains("no longer fits at step 1 of "), "{said}");
    assert!(said.contains("What is left of it shows it again"), "{said}");
    assert_eq!(result["repeat"]["fits"], false);
    assert_eq!(result["repeat"]["shown"], "again");
    let (_, _, result) = again(&file);
    assert_eq!(result["repeat"]["fits"], true);
    assert_eq!(result["repeat"]["misfit"], Value::Null);
}

/// The same rule can break in another way, which is another mistake.
#[test]
fn another_kind_of_the_same_rule_is_something_else() {
    let planted = PLANTED.iter().find(|p| p.name == "room-before-unplace");
    let (file, _, result) = found(planted.unwrap(), "kind");
    let kind = result["finding"]["kind"].as_str().unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let (from, to) = (format!("\"kind\":\"{kind}\""), "\"kind\":\"leaked\"");
    let changed = text.replacen(&from, to, 1);
    assert_ne!(changed, text);
    std::fs::write(&file, changed).unwrap();
    let (status, said, result) = explore("kind", &["--repeat", file.to_str().unwrap()]);
    assert_eq!(status, 1, "{said}");
    assert!(
        said.contains("shows something else than rule 4, books-balance (leaked)"),
        "{said}"
    );
    assert_eq!(result["repeat"]["shown"], "something-else");
}
