//! `ugv runs compare` and `ugv runs forecast` from the outside.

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

/// Writes a run with a budget of 1,000 that uses 100 at first and then `rate` for each second.
fn budget_run(name: &str, samples: u32, rate: f64, more: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("forecast");
    std::fs::create_dir_all(&dir).unwrap();
    let mut text = format!(
        r#"{{"ugv_run":1,"axis":"loaded"{more},"budget":{{"used":"used","whole":1000}},"figures":{{"loaded":{{"kind":"total"}},"used":{{}},"tiles":{{"part_of":"budget"}}}}}}"#
    );
    for t in 0..samples {
        let used = 100.0 + rate * f64::from(t) + f64::from(t % 3);
        text += &format!(
            "\n{{\"t\":{t},\"values\":{{\"loaded\":{t},\"used\":{used},\"tiles\":{used}}}}}"
        );
    }
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path.to_str().unwrap().to_owned()
}

fn forecast(args: &[&str]) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_ugv"));
    command.args(["runs", "forecast"]).args(args);
    command.output().unwrap()
}

#[test]
fn a_forecast_is_text_and_json_and_a_page() {
    let run = budget_run("run", 100, 3.0, "");
    let page = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("forecast/page.html");
    let change = ["--what-if", "tiles growth -50%"];
    let output = forecast(&[&[run.as_str()], &change[..]].concat());
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let report = text(&output.stdout);
    let titles = [
        "1. WHERE IT WENT",
        "2. WHEN IT IS USED UP",
        "3. WHAT A CHANGE",
        "4. WHAT THIS RESTS ON",
    ];
    let places = titles.map(|title| report.find(title).expect("a title"));
    assert!(places.is_sorted(), "{report}");
    let args = [
        run.as_str(),
        "--json",
        "-",
        "--html",
        page.to_str().unwrap(),
    ];
    let output = forecast(&[&args[..], &change[..]].concat());
    let json: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let likely = json["result"]["end"]["likely"].as_f64();
    assert!(
        likely.is_some_and(|at| (290.0..310.0).contains(&at)),
        "{likely:?}"
    );
    let later = json["result"]["what_if"][0]["end"]["likely"].as_f64();
    assert!(
        later.is_some_and(|at| (570.0..630.0).contains(&at)),
        "{later:?}"
    );
    let page = std::fs::read_to_string(&page).unwrap();
    assert!(page.contains("<svg") && page.contains("LIMITS") && !page.contains("http"));
}

#[test]
fn a_forecast_that_cannot_be_made_is_an_answer_but_a_wrong_file_is_not() {
    let run = budget_run("known", 100, 3.0, "");
    let output = forecast(&[&budget_run("flat", 100, 0.0, "")]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(text(&output.stdout).contains("That cannot be said from this run"));
    let output = forecast(&[&run, "--used-up-at", "used 200"]);
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert!(text(&output.stdout).contains("not a forecast"));

    let again = run.replace("forecast/", "forecast/../forecast/");
    let none = self::run("forecast", "none", 1, 500, 0);
    let refused: [(&[&str], &str); 7] = [
        (&[&run, &again], "is given twice"),
        (&[&none], "says nothing about a `budget`"),
        (&[&run, "--axis", "lost"], "lost"),
        (
            &[&run, "--used-up-at", "free 100"],
            "there is no `free` for the limit",
        ),
        (
            &[&run, "--used-up-at", "free"],
            "write it like this: NAME 100",
        ),
        (
            &[&run, "--what-if", "tiles 200"],
            "write it like this: 'NAME -200'",
        ),
        (
            &[&run, "--what-if", "tile -200"],
            "`tile` is no part of the budget",
        ),
    ];
    for (args, message) in refused {
        let output = forecast(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}: {output:?}");
        assert!(
            text(&output.stderr).contains(message),
            "{args:?}: {output:?}"
        );
    }
    assert_eq!(forecast(&[]).status.code(), Some(2));
}

#[test]
fn a_forecast_uses_runs_with_other_settings_only_if_asked() {
    let run = budget_run("a", 100, 3.0, r#","settings":{"cache":1}"#);
    let other = budget_run("b", 200, 3.0, r#","settings":{"cache":2}"#);
    let output = forecast(&[&run, &other]);
    assert!(
        text(&output.stdout).contains("is not used, as its settings differ: cache is 2 and here 1")
    );
    let output = forecast(&[&run, &other, "--mix-settings"]);
    let report = text(&output.stdout);
    assert!(
        report.contains("2 runs:") && report.contains("has other settings: cache"),
        "{report}"
    );
}
