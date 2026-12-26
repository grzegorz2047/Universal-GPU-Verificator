//! The program from the outside.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A directory for the files of one test.
fn dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn ugv(args: &[&str]) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_ugv")).args(args).output();
    output.unwrap()
}

fn text(output: &Output) -> String {
    String::from_utf8(output.stdout.clone()).unwrap()
}

fn result(output: &Output) -> Value {
    serde_json::from_slice::<Value>(&output.stdout).unwrap()["result"].clone()
}

fn status<'a>(result: &'a Value, rule: &str) -> &'a str {
    let rules = result["verdict"]["rules"].as_array().unwrap();
    let found = rules.iter().find(|r| r["name"] == rule).unwrap();
    found["status"].as_str().unwrap()
}

const LAST_LIMIT: &str = "reaction to different memory behaviour is not simulated\n";

#[test]
fn a_replay_names_the_rule_and_the_exit_status_says_so() {
    let good = ugv(&["replay", "--size", "quick"]);
    assert_eq!(good.status.code(), Some(0), "{}", text(&good));
    assert!(text(&good).ends_with(LAST_LIMIT));

    let args = ["replay", "--size", "quick", "--json", "-"];
    let bad = ugv(&[&args[..], &["--bug", "reuse-without-zeroing"]].concat());
    assert_eq!(bad.status.code(), Some(1));
    let result = result(&bad);
    assert_eq!(status(&result, "clean-before-read"), "broken");
    let violation = &result["verdict"]["violations"][0];
    assert_eq!(violation["rule"], "clean-before-read");
    assert!(violation["seq"].is_u64() && violation["resource"].is_u64());
    assert!(!violation["recent"].as_array().unwrap().is_empty());
}

#[test]
fn both_forms_of_a_recording_give_the_same_replay() {
    let dir = dir("forms");
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let (first, text_form, second) = (path("a.ugv"), path("a.jsonl"), path("b.ugv"));
    for args in [
        ["synth", &first, "--size=quick"].as_slice(),
        &["convert", &first, &text_form],
        &["convert", &text_form, &second],
    ] {
        assert!(ugv(args).status.success(), "{args:?}");
    }
    assert_eq!(
        std::fs::read(&first).unwrap(),
        std::fs::read(&second).unwrap()
    );
    let replay = |file: &str| result(&ugv(&["replay", file, "--json", "-"]));
    assert_eq!(replay(&first), replay(&text_form));
}

/// The most likely slip of somebody who attaches a program: the offset of the data instead of
/// the slot. The report has to say so, and nobody is blamed for what follows from it.
#[test]
fn a_wrong_name_of_a_slot_is_told() {
    let recording = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ugv-judge/tests/recordings/wrong-slot-named.jsonl"
    );
    let output = ugv(&["judge", recording]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let told = text(&output);
    assert!(
        told.contains("WARNING: 1 record `slot-used` names a slot that does not fit"),
        "{told}"
    );
    // Both can be wrong, the recording and the work.
    assert!(told.contains("or in the wrong place"), "{told}");
    assert!(told.contains("the mistake is in the work"), "{told}");
    assert!(
        told.contains("sequence 3, 0.000000 s: `slot-used` says"),
        "{told}"
    );
    let result = result(&ugv(&["judge", recording, "--json", "-"]));
    let names = &result["verdict"]["ignored_names"];
    assert_eq!(
        (&names["count"], &names["first"][0]["seq"]),
        (&1.into(), &3.into())
    );
    assert_eq!(result["verdict"]["rules"][0]["open_cases"], 1);

    // The same with a hundred of them.
    let good = std::fs::read_to_string(recording).unwrap();
    let mut lines: Vec<&str> = good.lines().collect();
    let wrong = lines.iter().position(|l| l.contains("slot-used")).unwrap();
    lines.splice(wrong..wrong, vec![lines[wrong]; 99]);
    let many = dir("names").join("many.jsonl");
    std::fs::write(&many, lines.join("\n")).unwrap();
    let told = text(&ugv(&["judge", many.to_str().unwrap()]));
    assert!(
        told.contains("WARNING: 100 records `slot-used` name a slot that does not fit"),
        "{told}"
    );
    assert!(told.contains("… and 90 more\n"), "{told}");

    // Nothing is said about recordings without such records.
    let fine = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/format-examples/minimal.jsonl"
    );
    assert!(!text(&ugv(&["judge", fine])).contains("WARNING"));
}

/// The program that is judged can be what is wrong. So the report has to say both, and nobody is
/// told to correct the recording.
#[test]
fn work_with_memory_that_was_given_up_is_told() {
    let recording = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ugv-judge/tests/recordings/memory-of-another-resource-named.jsonl"
    );
    let output = ugv(&["judge", recording]);
    assert_eq!(output.status.code(), Some(0), "{}", text(&output));
    let told = text(&output);
    for part in [
        "WARNING: 1 record `slot-used` names a slot that the resource has lost",
        "Either the work uses memory that was given up",
        "or the record is wrong",
        "but r1 lost that slot at sequence 7 (5.000 ms), and the memory belongs to r2 now",
        "reuse-after-fence open at sequence 15",
    ] {
        assert!(told.contains(part), "{part}: {told}");
    }
    assert!(!told.contains("Correct the program"), "{told}");
    let result = result(&ugv(&["judge", recording, "--json", "-"]));
    let verdict = &result["verdict"];
    assert_eq!(verdict["lost_slots_named"]["count"], 1);
    assert_eq!(verdict["lost_slots_named"]["first"][0]["seq"], 14);
    assert_eq!(verdict["ignored_names"], serde_json::Value::Null);
    assert_eq!(verdict["rules"][0]["open_cases"], 1);
}

#[test]
fn a_recording_without_code_is_judged_with_what_it_has() {
    let example = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/format-examples/minimal.jsonl"
    );
    let output = ugv(&["judge", example, "--json", "-"]);
    assert_eq!(output.status.code(), Some(0));
    let result = result(&output);
    for (rule, expected) in [
        ("reuse-after-fence", "passed"),
        ("clean-before-read", "SKIPPED"),
        ("reclaim-in-time", "SKIPPED"),
        ("books-balance", "passed"),
        ("bounded-work", "SKIPPED"),
    ] {
        assert_eq!(status(&result, rule), expected, "{rule}");
    }

    // The second slot comes 800 µs too early.
    let early = std::fs::read_to_string(example)
        .unwrap()
        .replace("\"t\":900000", "\"t\":955000");
    let mut lines: Vec<&str> = early.lines().collect();
    lines.swap(4, 5);
    let path = dir("judge").join("early.jsonl");
    std::fs::write(&path, lines.join("\n")).unwrap();
    let output = ugv(&["judge", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output).contains("reuse-after-fence broken at sequence 3"));
    assert!(text(&output).ends_with(LAST_LIMIT));
}

/// Two command lists are open, and one is thrown away, which nothing in the recording says.
/// Nobody is blamed, but the report does not keep it for itself either.
#[test]
fn cases_that_a_recording_leaves_open_are_counted() {
    let path = dir("open-cases").join("open.jsonl");
    let recording = |[one, two]: [&str; 2]| {
        format!(
            r#"{{"ugv":1,"contains":["resources","uses","submissions","fences","allocations"]}}
{{"type":"resource-created","id":1,"desc":{{"bytes":65536}}}}
{{"type":"resource-created","id":2,"desc":{{"bytes":65536}}}}
{{"type":"slot-allocated","resource":1,"heap":1,"offset":0,"bytes":65536}}
{{"type":"slot-allocated","resource":2,"heap":1,"offset":65536,"bytes":65536}}
{{"type":"first-use","id":1,"queue":0,"kind":"view"{one}}}
{{"type":"first-use","id":2,"queue":0,"kind":"view"{two}}}
{{"type":"slot-freed","resource":1,"heap":1,"offset":0,"bytes":65536}}
{{"type":"resource-created","id":3,"desc":{{"bytes":65536}}}}
{{"type":"slot-allocated","resource":3,"heap":1,"offset":0,"bytes":65536}}
{{"type":"submitted","queue":0,"submission":1{two}}}
{{"type":"fence-completed","queue":0,"submission":1,"delay_ns":0}}
{{"type":"end"}}
"#
        )
    };
    let file = path.to_str().unwrap();
    std::fs::write(&path, recording(["", ""])).unwrap();
    let output = ugv(&["judge", file, "--json", "-"]);
    assert_eq!(output.status.code(), Some(0));
    let open = result(&output);
    let first = &open["verdict"]["rules"][0];
    assert_eq!(first["open_cases"], 1);
    let cases = open["verdict"]["open_cases"].as_array().unwrap();
    assert_eq!(cases.len(), 1);
    assert_eq!(cases[0]["rule"], "reuse-after-fence");
    let output = ugv(&["judge", file]);
    assert!(
        text(&output).contains("1 case is open"),
        "{}",
        text(&output)
    );

    // With the numbers of the lists, everything is clear.
    let lists = [",\"list\":1", ",\"list\":2"];
    std::fs::write(&path, recording(lists)).unwrap();
    let clear = result(&ugv(&["judge", file, "--json", "-"]));
    assert_eq!(clear["verdict"]["rules"][0]["open_cases"], Value::Null);
    assert_eq!(clear["verdict"]["open_cases"], Value::Null);
}

#[test]
fn a_recording_without_its_end_warns_of_gaps() {
    let dir = dir("cut-off");
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let (whole, cut) = (path("whole.ugv"), path("cut.ugv"));
    assert!(ugv(&["synth", &whole, "--size=quick"]).status.success());
    let bytes = std::fs::read(&whole).unwrap();
    // Without the footer, and without so many records shortly before it.
    let judge = |missing: usize| {
        let end = bytes.len() - 64;
        let gap = end - 640;
        let parts = [&bytes[..gap], &bytes[gap + 64 * missing..end]];
        std::fs::write(&cut, parts.concat()).unwrap();
        let json = result(&ugv(&["judge", &cut, "--json", "-"]));
        (
            text(&ugv(&["judge", &cut])),
            json["missing_records"].clone(),
        )
    };
    let (report, missing) = judge(0);
    assert!(!report.contains("WARNING"), "{report}");
    assert_eq!(missing, Value::Null);
    for (count, words) in [(1, "a record before"), (3, "3 records before")] {
        let (report, missing) = judge(count);
        assert!(report.starts_with("WARNING: the recording has no end"));
        assert!(report.contains(words) && report.contains("caused by the gaps"));
        assert_eq!(missing, count);
    }
}

/// Converts `recording` to binary, to text, and to binary again, and judges all three. Returns
/// the report, the result and the exit status, which have to be the same each time.
fn judged_in_both_forms(dir: &Path, recording: &str) -> (String, Value, Option<i32>) {
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let files = ["first.ugv", "as-text.jsonl", "again.ugv"].map(path);
    let mut from = recording;
    for to in &files {
        let converted = ugv(&["convert", from, to]);
        assert!(converted.status.success(), "{from} to {to}");
        from = to;
    }
    let [first, _, again] = files.each_ref().map(|f| std::fs::read(f).unwrap());
    assert!(first == again);
    let judge = |file: &str| {
        let report = text(&ugv(&["judge", file]));
        // Without the measured time.
        let lines = report.lines().filter(|l| !l.starts_with("Took "));
        let output = ugv(&["judge", file, "--json", "-"]);
        let report = lines.collect::<Vec<_>>().join("\n");
        (report, result(&output), output.status.code())
    };
    let expected = judge(recording);
    for file in &files {
        assert_eq!(judge(file), expected, "{file}");
    }
    expected
}

#[test]
fn a_recording_keeps_its_gaps_on_the_way_through_the_other_form() {
    let dir = dir("keeps-gaps");
    let path = |name: &str| dir.join(name).to_str().unwrap().to_owned();
    let (whole, cut) = (path("whole.ugv"), path("cut.ugv"));
    assert!(ugv(&["synth", &whole, "--size=quick"]).status.success());
    let bytes = std::fs::read(&whole).unwrap();
    // Without the footer, and without so many records shortly before it.
    let end = bytes.len() - 64;
    let gap = end - 640;
    for missing in [3, 0] {
        let parts = [&bytes[..gap], &bytes[gap + 64 * missing..end]];
        std::fs::write(&cut, parts.concat()).unwrap();
        let (report, result, _) = judged_in_both_forms(&dir, &cut);
        let warning = "WARNING: the recording has no end, and 3 records before its last one";
        assert_eq!(report.starts_with(warning), missing > 0, "{report}");
        assert_eq!(report.contains("WARNING"), missing > 0, "{report}");
        let count = result["missing_records"].as_u64();
        assert_eq!(count, (missing > 0).then_some(3));
    }
}

/// Two lists have the same number, and there is one completion. If nothing is missing, it is the
/// end of both, because later work is finished, too. Otherwise there can have been a second one,
/// up to the end of that later work, and then the memory was given back in time.
#[test]
fn a_case_that_is_open_because_of_a_gap_is_open_in_both_forms() {
    const RECORDS: [&str; 13] = [
        r#""type":"slot-allocated","resource":1,"heap":0,"offset":0,"bytes":65536"#,
        r#""type":"slot-allocated","resource":2,"heap":0,"offset":65536,"bytes":65536"#,
        r#""type":"whole-upload","id":1,"queue":0,"list":1"#,
        r#""type":"whole-upload","id":2,"queue":0,"list":2"#,
        r#""type":"submitted","queue":0,"submission":1,"list":1"#,
        r#""type":"submitted","queue":0,"submission":1,"list":2"#,
        r#""t":5000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":5000"#,
        r#""type":"resource-ended","resource":1"#,
        r#""type":"resource-ended","resource":2"#,
        r#""type":"submitted","queue":0,"submission":2,"list":3"#,
        r#""t":1000000000,"type":"fence-completed","queue":0,"submission":2,"delay_ns":0"#,
        r#""type":"slot-freed","resource":1,"heap":0,"offset":0,"bytes":65536"#,
        r#""t":2100000000,"type":"slot-freed","resource":2,"heap":0,"offset":65536,"bytes":65536"#,
    ];
    let dir = dir("open-by-gap");
    let file = dir.join("recording.jsonl");
    // So many records are missing before the end of the later work.
    let judge = |missing: u64| {
        let contains = r#"["resources","allocations","uses","submissions","fences","lifetimes"]"#;
        let mut lines = format!("{{\"ugv\":1,\"contains\":{contains}}}\n");
        for (seq, record) in (0..).zip(RECORDS) {
            let seq = if seq < 10 { seq } else { seq + missing };
            lines += &format!("{{\"seq\":{seq},{record}}}\n");
        }
        std::fs::write(&file, lines).unwrap();
        let (report, result, status) = judged_in_both_forms(&dir, file.to_str().unwrap());
        assert_eq!(report.starts_with("WARNING"), missing > 0, "{report}");
        (result["verdict"].clone(), status)
    };
    let (open, status) = judge(1);
    assert_eq!(status, Some(0), "{open:#}");
    assert_eq!(open["rules"][2]["open_cases"], 1, "{open:#}");
    let case = &open["open_cases"][0];
    assert_eq!(case["rule"], "reclaim-in-time");
    let message = case["message"].as_str().unwrap();
    assert!(message.contains("Not certain"), "{message}");
    // Without the gap, the same records show a mistake.
    let (broken, status) = judge(0);
    assert_eq!(status, Some(1), "{broken:#}");
    assert_eq!(broken["violations"][0]["rule"], "reclaim-in-time");
    assert_eq!(broken["open_cases"], Value::Null);
}

#[test]
fn settings_switch_rules_off_and_change_limits() {
    let path = dir("rules").join("rules.json");
    let file = path.to_str().unwrap();
    let replay = |bug: &str| {
        let args = [
            "replay", "--size", "quick", "--json", "-", "--rules", file, "--bug", bug,
        ];
        ugv(&args)
    };
    std::fs::write(
        &path,
        r#"{"rules":{"clean-before-read":{"enabled":false},"reclaim-in-time":{"within_ms":100000}}}"#,
    )
    .unwrap();
    let output = replay("reuse-without-zeroing");
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(status(&result(&output), "clean-before-read"), "SKIPPED");
    // The bug is only that something takes too long.
    let output = replay("lost-revived-candidate");
    assert_ne!(status(&result(&output), "reclaim-in-time"), "broken");

    std::fs::write(&path, r#"{"rules":{"reclaim-on-time":{}}}"#).unwrap();
    let output = replay("lost-revived-candidate");
    assert_eq!(output.status.code(), Some(2));
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains("`reclaim-on-time` is not a rule"));
}

#[test]
fn a_recording_with_gaps_says_so_first() {
    let path = dir("gaps").join("gaps.jsonl");
    let example = include_str!("../../../docs/format-examples/minimal.jsonl");
    std::fs::write(&path, example.replace("\"dropped\":0", "\"dropped\":7")).unwrap();
    let output = ugv(&["judge", path.to_str().unwrap()]);
    assert!(text(&output).starts_with("WARNING: the recorder dropped 7 records"));
}

#[test]
fn damaged_files_are_refused_with_a_reason() {
    let path = dir("damaged").join("damaged.ugv");
    let mut bytes = include_bytes!("../../../docs/format-examples/minimal.ugv").to_vec();
    bytes[300] ^= 1;
    std::fs::write(&path, bytes).unwrap();
    let output = ugv(&["judge", path.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2));
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains("checksum"), "{message}");
}

#[test]
fn a_recording_with_too_many_queues_is_refused() {
    let file = dir("queues").join("queues.jsonl");
    let lines = "{\"ugv\":1}\n{\"type\":\"submitted\",\"queue\":1024,\"submission\":1}\n";
    std::fs::write(&file, lines).unwrap();
    let output = ugv(&["judge", file.to_str().unwrap()]);
    assert_eq!(output.status.code(), Some(2));
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(error.contains("more than 1024 queues"), "{error}");
}

#[test]
fn a_comparison_writes_a_page_that_needs_nothing_else() {
    let path = dir("compare").join("compare.html");
    let args = ["compare", "--size", "quick", "--html"];
    let output = ugv(&[&args[..], &[path.to_str().unwrap()]].concat());
    assert_eq!(output.status.code(), Some(0));
    let page = std::fs::read_to_string(&path).unwrap();
    assert_eq!(page.matches("<svg").count(), 2);
    assert!(page.contains("LIMITS") && !page.contains("http"));
}
