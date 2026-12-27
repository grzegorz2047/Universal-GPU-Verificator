//! `ugv frames compare` and `ugv frames check` from the outside.

use std::path::PathBuf;
use std::process::{Command, Output};

fn frames(args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ugv"));
    command.arg("frames").args(args).output().unwrap()
}

fn file(name: &str, text: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("frames");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

/// The two files of docs/FRAMES.md.
fn files() -> [String; 2] {
    let document = include_str!("../../../docs/FRAMES.md");
    let example = document.split("```json\n").nth(1).unwrap();
    let good = example.split("```").next().unwrap();
    let bad = include_str!("../../ugv-frames/tests/bad.jsonl");
    [file("good.jsonl", good), file("bad.jsonl", bad)]
}

#[test]
fn a_report_is_success_whatever_it_says() {
    let [good, bad] = files();
    let json = file("frames.json", "");
    let output = frames(&["compare", &good, &bad, "--json", &json]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("pass 3 \"light\", matched by program"));
    let json: serde_json::Value = serde_json::from_slice(&std::fs::read(json).unwrap()).unwrap();
    let begins = &json["result"]["frames"][0]["begins"];
    assert_eq!(begins[0]["passes"][0]["a"], serde_json::json!([3]));
    assert!(json["timing"]["all_ms"].is_number());

    let output = frames(&["compare", &good, &good]);
    assert_eq!(output.status.code(), Some(0));
    let output = frames(&["check", &bad]);
    assert_eq!(output.status.code(), Some(0));
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("VALUES THAT ARE NOT FINITE: 4"), "{text}");
}

#[test]
fn what_cannot_be_compared_is_refused_with_the_reason() {
    let [good, _] = files();
    let refused = |args: &[&str]| {
        let output = frames(args);
        assert_eq!(output.status.code(), Some(2));
        String::from_utf8(output.stderr).unwrap()
    };
    let broken = file("broken.jsonl", "{\"ugv_frames\":1}\n{\"pas\":\"draw\"}\n");
    let error = refused(&["compare", &good, &broken]);
    assert!(error.contains("broken.jsonl: line 2: "), "{error}");
    assert!(refused(&["check", &broken]).contains("line 2"));
    let error = refused(&["compare", &good, &good, "--tolerance", "men=1"]);
    assert!(error.contains("mean, grid, cell"), "{error}");
    let mut other = "{\"ugv_frames\":1}\n".to_owned();
    for i in 0..6 {
        other +=
            &format!("{{\"pass\":\"copy\",\"program\":\"q{i}\",\"reads\":[],\"writes\":[]}}\n");
    }
    let error = refused(&["compare", &good, &file("other.jsonl", &other)]);
    assert!(error.contains("of 6 passes can be matched"), "{error}");
}
