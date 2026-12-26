//! `ugv runs compare` from the outside.

use std::path::PathBuf;
use std::process::{Command, Output};

/// Writes a run whose free memory falls by `less` in the middle.
fn run(dir: &str, name: &str, cache: u32, free: u32, less: u32) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut text = format!(
        r#"{{"ugv_run":1,"axis":"loaded","settings":{{"cache":{cache}}},"figures":{{"loaded":{{"kind":"total"}},"free":{{"better":"more"}}}}}}"#
    );
    for t in 0..200 {
        let free = free + t % 3 - if t < 100 { 0 } else { less };
        text += &format!("\n{{\"t\":{t},\"values\":{{\"loaded\":{t},\"free\":{free}}}}}");
    }
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

fn compare(args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ugv"));
    command.args(["runs", "compare"]).args(args);
    command.output().unwrap()
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

#[test]
fn a_limit_fails_only_if_it_is_exceeded_and_more_than_the_scatter() {
    let runs = [
        ("a1", 1, 1000, 0),
        ("b1", 2, 1002, 100),
        ("a2", 1, 1004, 0),
        ("a3", 1, 996, 0),
        ("b2", 2, 1000, 100),
        ("b3", 2, 998, 100),
    ];
    let files = runs.map(|(name, cache, free, less)| run("limit", name, cache, free, less));
    let [a, b, same @ ..] = files.each_ref().map(String::as_str);
    let with = |same: &[&str], bound: &str| {
        let args = [&[a, b, "--fail-if", bound, "--same"], same].concat();
        compare(&args)
    };
    // It is 10 % from the middle on.
    let output = with(&same, "free worse by 5%");
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(text(&output.stdout).ends_with("FAILED: free worse by more than 5%\n"));
    assert_eq!(with(&same, "free worse by 15%").status.code(), Some(0));
    // With one further run, the scatter is not known well enough.
    let output = with(&same[..1], "free worse by 5%");
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(text(&output.stdout).contains("free: no difference that can be told"));
    // The same file again would look as if there was no scatter.
    let again = a.replace("limit/", "limit/../limit/");
    let output = with(&[&again], "free worse by 5%");
    assert!(
        text(&output.stderr).contains("is given twice"),
        "{output:?}"
    );
    // The other way round, it is better.
    let output = compare(
        &[
            &[b, a, "--fail-if", "free worse by 5%", "--same"],
            &same[..],
        ]
        .concat(),
    );
    assert_eq!(output.status.code(), Some(0));
    assert!(text(&output.stdout).contains("which is better"));
    // What cannot be judged does not pass.
    for bound in ["time worse by 5%", "lost worse by 5%", "free worse by 5"] {
        assert_eq!(with(&same, bound).status.code(), Some(2), "{bound}");
    }
    // The report is still there, as it shows what is missing.
    assert!(text(&with(&same, "lost worse by 5%").stdout).contains("LIMITS"));
}

#[test]
fn a_page_and_json_say_the_same_as_the_text_and_need_nothing_else() {
    let (a, b) = (run("page", "a", 1, 500, 0), run("page", "b", 2, 500, 50));
    let page = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("page/page.html");
    let args = [&a, &b, "--json", "-", "--html", page.to_str().unwrap()];
    let output = compare(&args);
    assert_eq!(output.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let from = json["result"]["figures"][0]["parting"]["from"].as_f64();
    assert!((98.0..=102.0).contains(&from.unwrap()), "{from:?}");
    let page = std::fs::read_to_string(&page).unwrap();
    assert_eq!(page.matches("<svg").count(), 2);
    assert!(page.contains("they part") && page.contains("LIMITS") && !page.contains("http"));
}

#[test]
fn a_file_with_two_starts_is_read_in_parts() {
    let (a, b) = (run("parts", "a", 1, 500, 0), run("parts", "b", 1, 500, 50));
    let both = [&a, &b].map(|path| std::fs::read_to_string(path).unwrap());
    let path = format!("{a}-and-b");
    std::fs::write(&path, both.join("\n")).unwrap();
    let output = compare(&[&path, &b]);
    assert_eq!(output.status.code(), Some(2));
    assert!(text(&output.stderr).contains("line 202: another first line"));
    let output = compare(&[&format!("{path}#1"), &format!("{path}#2")]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(text(&output.stdout).contains("A: part 1 of 2"));
}

#[test]
fn a_run_with_the_same_settings_on_both_sides_needs_a_named_side() {
    let files = ["a1", "a2", "a3", "b1", "b2", "b3"].map(|name| {
        let base = 500 + u32::from(name.as_bytes()[1]);
        run("sides", name, 1, base, if name < "b" { 0 } else { 100 })
    });
    let [a, a2, a3, b, b2, b3] = files.each_ref().map(String::as_str);
    let output = compare(&[a, b, "--same", a2, a3, b2, b3]);
    assert_eq!(output.status.code(), Some(2));
    let error = text(&output.stderr);
    assert!(error.contains("Use --same-a or --same-b"), "{error}");
    let output = compare(&[a, b, "--same-a", a2, a3, "--same-b", b2, b3]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report = text(&output.stdout);
    assert!(report.contains("3 of A and 3 of B"), "{report}");
    assert!(report.contains("free: from "), "{report}");
}
