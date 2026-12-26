//! `ugv explore` finds the planted mistakes, repeats them from a file, and says the right thing
//! about both kinds of repairs.

use order_mistakes::{Finding, PLANTED, Planted};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Enough for each of them, and it takes only a second.
const RUNS: &str = "1200";

/// A workload that has the situation.
fn seed(planted: &Planted) -> &'static str {
    match planted.name {
        "value-chosen-early" => "4",
        "flag-instead-of-count" => "2",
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

fn each(run: impl Fn(&Planted) + Sync) {
    let next = AtomicUsize::new(0);
    // Each search takes all processors for itself, but not all of the time.
    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| {
                while let Some(planted) = PLANTED.get(next.fetch_add(1, Ordering::Relaxed)) {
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
fn every_planted_mistake_is_found_and_repeats_from_its_file() {
    let same = Mutex::new(Vec::new());
    each(|planted| {
        let name = planted.name;
        let (file, said, result) = found(planted, "found");
        let finding = &result["finding"];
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
        let file = std::fs::read_to_string(file).unwrap();
        let all = serde_json::json!({ "name": name, "text": said, "result": result, "file": file });
        same.lock().unwrap().push((name, all));
    });
    let mut same = same.into_inner().unwrap();
    assert_eq!(same.len(), PLANTED.len());
    same.sort_by_key(|(name, _)| *name);
    let all: Vec<Value> = same.into_iter().map(|(_, all)| all).collect();
    let all = serde_json::to_string_pretty(&all).unwrap();
    std::fs::write(dir("results").join("explore.json"), all).unwrap();
}

#[test]
fn a_right_repair_gives_no_finding_and_a_moved_gap_is_found_again() {
    let again = Mutex::new(BTreeSet::new());
    each(|planted| {
        let name = planted.name;
        let (file, ..) = found(planted, "repaired");
        let repeat = |variant: &str| {
            let bug = format!("{name}:{variant}");
            let args = ["--repeat", file.to_str().unwrap(), "--bug", &bug];
            explore(&format!("{name}-{variant}"), &args)
        };
        let (status, said, result) = repeat("fixed");
        assert_eq!(status, 3, "{name}: {said}");
        assert!(result["finding"].is_null());
        let says = said.contains("orders tried broke a rule")
            || said.contains("the only order that was tried did not break a rule");
        assert!(says && !said.contains("fixed the"), "{name}: {said}");
        let (status, said, _) = repeat("moved");
        if status == 1 {
            again.lock().unwrap().insert(name);
            let says = ["shows it again", "in another order", "shows something else"];
            assert!(says.iter().any(|s| said.contains(s)), "{name}: {said}");
        }
    });
    println!("moved gaps that were found again: {again:?}");
    assert!(again.into_inner().unwrap().len() >= 6);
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
    let (status, said, _) = explore("another", &["--repeat", other.to_str().unwrap()]);
    assert_eq!(status, 1, "{said}");
    assert!(said.contains("no longer fits at step 1 of "), "{said}");
    assert!(
        said.contains("The same rule broke in another order"),
        "{said}"
    );
}
