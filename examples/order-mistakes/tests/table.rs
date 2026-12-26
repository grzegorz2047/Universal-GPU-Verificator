//! The tables count what they say that they count.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn table(args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_order-mistakes"));
    command.arg("table").args(args).output().unwrap()
}

/// `table one` with the first seed.
fn one(method: &str, name: &str, seconds: &str) -> Value {
    let output = table(&["one", method, name, "1", seconds]);
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{name}: {errors}");
    serde_json::from_slice(&output.stdout).unwrap()
}

/// A forced switch asks for something that the held thread keeps. That is so with the mistake and
/// with its right repair, so it is no finding.
#[test]
fn a_switch_that_hangs_is_no_finding() {
    std::thread::scope(|scope| {
        for name in ["locks-crossed", "locks-crossed:fixed"] {
            scope.spawn(move || {
                let one = one("thread-switch", name, "2");
                assert_eq!(one["what"], Value::Null, "{name}: {one}");
                assert!(one["hung"].as_u64().unwrap() > 0, "{name}: {one}");
            });
        }
    });
}

/// The judge watches the run itself, so this would show if it blamed correct code.
#[test]
fn a_right_repair_breaks_nothing_in_real_time() {
    std::thread::scope(|scope| {
        for name in ["locks-crossed:fixed", "value-chosen-early:fixed"] {
            scope.spawn(move || {
                let one = one("real-time", name, "4");
                assert_eq!(one["what"], Value::Null, "{name}: {one}");
                assert_eq!(one["hung"], 0, "{name}: {one}");
                // Eight at once, and none that could not end in time.
                assert_eq!(one["runs"], serde_json::json!([8, 0]), "{name}: {one}");
            });
        }
    });
}

fn dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// The cells of the only row.
fn row(output: &Output) -> Vec<String> {
    let text = String::from_utf8(output.stdout.clone()).unwrap();
    let row = text.lines().find(|line| line.starts_with("| `")).unwrap();
    let cells = row.trim_matches('|').split('|');
    cells.map(|cell| cell.trim().to_owned()).collect()
}

#[test]
fn orders_of_an_earlier_table_are_not_counted() {
    let dir = dir("table");
    let name = "room-before-unplace";
    let old = |seed: u32| dir.join(format!("{name}-{seed}.order"));
    let other = dir.join("locks-crossed-1.order");
    for file in [&old(2), &old(77), &other] {
        std::fs::write(file, "of an earlier table").unwrap();
    }
    let save = dir.to_str().unwrap();
    let search = ["explore", "--only", name, "--seeds", "1", "--seconds", "5"];
    let output = table(&[&search[..], &["--save", save]].concat());
    assert!(output.status.success());
    let found = row(&output);
    assert_eq!(found[2], "1 of 1", "{found:?}");
    // Made small, without an error, not killed.
    assert_eq!(found[8..], ["0", "0", "0"], "{found:?}");
    assert!(old(1).exists() && !old(2).exists() && !old(77).exists());
    assert!(other.exists(), "that is another mistake");
    let output = table(&["repeat", "--only", name, "--save", save]);
    assert_eq!(row(&output)[1..], ["1", "1", "0", "0"]);
    // What is no saved order ends with status 2, and that is a column of its own.
    let output = table(&["repeat", "--only", "locks-crossed", "--save", save]);
    assert_eq!(row(&output)[1..], ["1", "0", "1", "0"]);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("this is not a saved order"), "{text}");
}

/// Every program is this one here, and it does not know the configurations of three of them.
#[test]
fn a_search_that_fails_does_not_end_the_table_about_correct_code() {
    let dir = dir("programs").join("here");
    std::fs::create_dir_all(&dir).unwrap();
    let place = |name: &str| dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let own = place("order-mistakes");
    for name in [
        "ugv",
        "order-mistakes",
        "attach-gpu-alloc",
        "attach-regions",
    ] {
        std::fs::copy(env!("CARGO_BIN_EXE_order-mistakes"), place(name)).unwrap();
    }
    std::fs::copy(&own, place("../attach-vma")).unwrap();
    let mut command = Command::new(own);
    let output = command.args(["table", "no-alarms", "--seeds", "2", "--orders", "20"]);
    let output = output.output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let failed = |name: &str| {
        let row = text.lines().find(|l| l.starts_with(&format!("| {name} |")));
        let row = row.unwrap_or_else(|| panic!("{name} is missing: {text}"));
        row.split('|').nth_back(2).unwrap().trim().to_owned()
    };
    assert_eq!(failed("copy without a mistake"), "0");
    for name in ["attach-gpu-alloc", "attach-regions", "attach-vma"] {
        assert_eq!(failed(name), "4", "{text}");
    }
    assert_eq!(output.status.code(), Some(2));
    let errors = String::from_utf8_lossy(&output.stderr);
    assert!(
        errors.contains("12 searches did not come to their end"),
        "{errors}"
    );
}
