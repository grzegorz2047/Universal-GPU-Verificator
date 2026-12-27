//! `ugv contents check` from the outside.

use std::path::PathBuf;
use std::process::{Command, Output};

fn check(args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ugv"));
    command
        .args(["contents", "check"])
        .args(args)
        .output()
        .unwrap()
}

fn file(name: &str, text: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("contents");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

/// The second example of docs/CONTENTS.md.
fn example() -> &'static str {
    let document = include_str!("../../../docs/CONTENTS.md");
    let example = document.split("```json\n").nth(2).unwrap();
    example.split("```").next().unwrap()
}

#[test]
fn the_exit_status_says_whether_a_rule_was_broken() {
    let bad = file("bad.jsonl", example());
    let json = file("report.json", "");
    let output = check(&[&bad, "--json", &json]);
    assert_eq!(output.status.code(), Some(1));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        text.contains("texture 1 \"wall\", level 1: old since line 14"),
        "{text}"
    );
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
    assert_eq!(json["result"]["faults"][0]["place"]["level"], 1);
    assert_eq!(json["result"]["reads"]["wrong"], 1);

    // Without the write in line 14, there is one record less, and nothing is wrong.
    let lines = example().lines().enumerate();
    let good: Vec<&str> = lines
        .filter(|(i, _)| *i != 13)
        .map(|(_, line)| line)
        .collect();
    let good = good.join("\n").replace("\"records\":17", "\"records\":16");
    let output = check(&[&file("good.jsonl", &good)]);
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn a_file_with_a_mistake_is_refused_with_its_line() {
    let broken = file(
        "broken.jsonl",
        "{\"ugv_contents\":1,\"contains\":[]}\n{\"typ\":\"end\"}\n",
    );
    let output = check(&[&broken]);
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(error.contains("broken.jsonl: line 2: "), "{error}");
    assert_eq!(check(&["no-such-file.jsonl"]).status.code(), Some(2));
}
