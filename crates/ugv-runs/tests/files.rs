//! What a report says about files that are not perfect.

use ugv_runs::{Comparison, Kind, Run, compare, sort_by_settings};

const FIRST: &str = r#"{"ugv_run":1,"axis":"loaded","figures":{"loaded":{"kind":"total","unit":"MiB"},"free":{"kind":"level","unit":"MiB","better":"more"}}}"#;

fn read(file: &str, text: &str) -> Run {
    Run::read(file, text.as_bytes(), None).unwrap()
}

fn error(text: &str) -> String {
    Run::read("log.jsonl", text.as_bytes(), None).unwrap_err()
}

fn sample(t: f64, loaded: u32, free: impl std::fmt::Display) -> String {
    format!(r#"{{"t":{t},"values":{{"loaded":{loaded},"free":{free}}}}}"#)
}

/// One sample for each second, with 10 MiB in between.
fn steady(seconds: u32, free: impl Fn(u32) -> String) -> Vec<String> {
    let sample = |t: u32| sample(t.into(), t * 10, free(t));
    std::iter::once(FIRST.to_owned())
        .chain((0..seconds).map(sample))
        .collect()
}

fn of(a: &[String], b: &[String]) -> Comparison {
    let [a, b] = [a, b].map(|lines| read("log.jsonl", &lines.join("\n")));
    compare(&a, &b, [&[], &[]], None).unwrap()
}

#[test]
fn a_missing_value_is_neither_zero_nor_the_last_one() {
    let known = steady(100, |_| "500".to_owned());
    // Once the program says so, and once there are no lines for a while.
    let null = steady(100, |t| {
        if (30..60).contains(&t) { "null" } else { "500" }.to_owned()
    });
    let mut silent = known.clone();
    silent.drain(31..61);
    for gap in [null, silent] {
        let comparison = of(&known, &gap);
        let free = &comparison.report.figures[0];
        let row = free.rows.iter().find(|row| row.at == 400.0).unwrap();
        assert_eq!(row.values, [Some(500.0), None]);
        assert_eq!(row.ranges[1], Some((500.0, 500.0)));
        assert!(free.steps.averages[1][35..55].iter().all(Option::is_none));
        assert!(free.parting.is_none());
        let gaps = &free.gaps[1];
        assert_eq!((gaps.count, gaps.longest), (1, Some((290.0, 600.0))));
        assert_eq!(gaps.known_for, 3.0);
        let text = comparison.text();
        assert!(
            text.contains("free in B: 1 gap, 31.3% of the compared part, the longest from 290"),
            "{text}"
        );
        assert!(text.contains("farther apart in time than 3 s, nothing is known"));
        // The curve of A is one piece, and that of B is two.
        let page = comparison.page("");
        let chart = page.split("<figure>").nth(1).unwrap();
        assert_eq!(chart.matches("series s0").count(), 1);
        assert_eq!(chart.matches("series s1").count(), 2);
    }
}

#[test]
fn a_missing_amount_ends_the_sum() {
    let first =
        r#"{"ugv_run":1,"axis":"n","figures":{"n":{"kind":"total"},"lost":{"kind":"amount"}}}"#;
    let run = |missing: u32| {
        let line = |t: u32| {
            let lost = if t == missing { "null" } else { "2" };
            format!(r#"{{"t":{t},"values":{{"n":{t},"lost":{lost}}}}}"#)
        };
        let lines: Vec<String> = (0..101).map(line).collect();
        read("log.jsonl", &format!("{first}\n{}", lines.join("\n")))
    };
    let comparison = compare(&run(1000), &run(50), [&[], &[]], None).unwrap();
    let lost = &comparison.report.figures[0];
    let values = |at: f64| lost.rows.iter().find(|row| row.at == at).unwrap().values;
    assert_eq!(values(40.0), [Some(82.0), Some(82.0)]);
    assert_eq!(values(60.0), [Some(122.0), None]);
    assert!(
        comparison
            .text()
            .contains("the sum is not known after that")
    );
}

#[test]
fn nothing_is_better_without_a_direction_and_no_kind_is_guessed() {
    let first = r#"{"ugv_run":1,"axis":"n","figures":{"n":{"kind":"total"}}}"#;
    let run = |queue: u32| {
        // It grows like a total would.
        let line = |t: u32| format!(r#"{{"t":{t},"values":{{"n":{t},"queue":{}}}}}"#, t * queue);
        let lines: Vec<String> = (0..100).map(line).collect();
        read("log.jsonl", &format!("{first}\n{}", lines.join("\n")))
    };
    let comparison = compare(&run(5), &run(9), [&[], &[]], None).unwrap();
    let queue = &comparison.report.figures[0];
    assert!(queue.parting.is_some() && queue.kind.is_none() && queue.better.is_none());
    let text = comparison.text();
    assert!(
        !text.contains("better") && !text.contains("worse"),
        "{text}"
    );
    assert!(text.contains("No kind is given, treated as a level: queue"));
    let bound = "queue worse by 1%".parse().unwrap();
    let error = comparison.report.exceeds(&bound).unwrap_err();
    assert!(error.contains("which direction is better"), "{error}");
}

#[test]
fn the_first_value_counts_where_the_progress_stands_still() {
    let run = |wait: u32| {
        let mut lines = vec![FIRST.to_owned()];
        lines.extend((0..=50).map(|t| sample(t.into(), t * 10, 800)));
        // While the program waits, its memory goes away and comes back.
        lines.extend((1..=wait).map(|t| sample((50 + t).into(), 500, 800 - t.min(wait - t))));
        lines.extend((1..=50).map(|t| sample((50 + wait + t).into(), 500 + t * 10, 800)));
        lines
    };
    let comparison = of(&run(2), &run(40));
    let free = &comparison.report.figures[0];
    assert!(free.parting.is_none());
    let row = |at: f64| free.rows.iter().find(|row| row.at == at).unwrap();
    assert_eq!(row(400.0).values, [Some(800.0); 2]);
    // The values during the pause are part of the range after it.
    assert_eq!(row(400.0).ranges[1], Some((800.0, 800.0)));
    assert_eq!(row(600.0).ranges[1], Some((780.0, 800.0)));
    let [a, b] = &comparison.report.runs;
    assert_eq!(a.pauses.len(), 0);
    assert_eq!((b.pauses[0].at, b.pauses[0].seconds), (500.0, 40.0));
    let text = comparison.text();
    assert!(
        text.contains(
            "B: the progress stood still for 40.0 s in all, the longest: 40.0 s at 500 MiB"
        )
    );
    assert!(text.contains("the first value counts"));

    // Exactly at the pause, it is the one with which the program got there.
    let short = &run(40)[..80];
    let comparison = of(&run(2), short);
    let last = comparison.report.figures[0].rows.last().unwrap();
    assert_eq!((last.at, last.values), (500.0, [Some(800.0); 2]));
}

#[test]
fn a_total_that_falls_is_refused_with_its_line_and_read_in_parts() {
    let mut twice = steady(50, |_| "1".to_owned());
    // The program starts again, and its time goes on.
    twice.extend((0..80).map(|t| sample((60 + t).into(), t * 10, 2)));
    let twice = twice.join("\n");
    let message = error(&twice);
    assert!(
        message.starts_with("line 52: the total `loaded` falls from 490 to 0"),
        "{message}"
    );
    assert!(
        message.contains("`log.jsonl#1` to `log.jsonl#2`"),
        "{message}"
    );
    let part = |n| Run::read("log.jsonl", twice.as_bytes(), Some(n));
    let comparison = compare(&part(1).unwrap(), &part(2).unwrap(), [&[], &[]], None).unwrap();
    let [a, b] = &comparison.report.runs;
    assert_eq!((a.progress, b.progress), ((0.0, 490.0), (0.0, 790.0)));
    assert_eq!((a.seconds, b.seconds), (49.0, 79.0));
    assert_eq!(b.file, "log.jsonl#2");
    // Both values of the first line of the second part belong to it.
    assert_eq!(
        comparison.report.figures[0].rows[0].ranges[1],
        Some((2.0, 2.0))
    );
    assert_eq!(part(3).unwrap_err(), "there is no part 3, only 2");
}

#[test]
fn other_signs_of_a_second_start_are_refused_too() {
    let run = steady(50, |_| "1".to_owned());
    let end = r#"{"t":49.5,"end":"closed"}"#.to_owned();
    let again = |between: Option<String>, from: u32| {
        let mut lines = run.clone();
        lines.extend(between);
        // The totals go on, so only the time tells.
        lines.extend((0..9).map(|t| sample((from + t).into(), 500 + t, 1)));
        error(&lines.join("\n"))
    };
    let message = again(None, 0);
    assert!(
        message.starts_with("line 52: the time goes back from 49 to 0"),
        "{message}"
    );
    let message = again(Some(end), 60);
    assert!(
        message.starts_with("line 53: the log goes on after its `end`"),
        "{message}"
    );
    let message = again(Some(FIRST.to_owned()), 60);
    assert!(
        message.starts_with("line 52: another first line"),
        "{message}"
    );
}

#[test]
fn a_broken_line_is_a_warning_at_the_end_and_an_error_elsewhere() {
    let mut lines = steady(50, |_| "1".to_owned());
    lines.push(r#"{"t":50,"values":{"loaded":5"#.to_owned());
    let comparison = of(&steady(50, |_| "1".to_owned()), &lines);
    let text = comparison.text();
    assert!(
        text.contains("B: the last line is broken and was ignored"),
        "{text}"
    );
    assert!(text.contains("not written, the log may be cut off"), "{text}");
    assert_eq!(comparison.report.runs[1].progress, (0.0, 490.0));
    lines.swap(20, 51);
    let message = error(&lines.join("\n"));
    assert!(message.starts_with("line 21: EOF"), "{message}");
}

#[test]
fn late_lines_are_sorted_and_counted() {
    let sorted = steady(100, |t| (t * 3).to_string());
    let mut late = sorted.clone();
    late.swap(20, 21);
    late.swap(50, 52);
    let [a, b] = &of(&sorted, &late).report.runs;
    assert!(a.notes.is_empty());
    assert_eq!(b.notes, ["lines that came late and were sorted: 3"]);
    let of_a = of(&sorted, &sorted).report;
    let of_b = of(&late, &late).report;
    assert_eq!(format!("{:?}", of_a.figures), format!("{:?}", of_b.figures));
}

#[test]
fn nothing_is_read_beyond_the_end_of_the_shorter_run() {
    let long = steady(200, |t| if t < 100 { "5" } else { "9999" }.to_owned());
    let short = steady(100, |_| "5".to_owned());
    let comparison = of(&long, &short);
    let report = &comparison.report;
    assert_eq!(report.compared, (0.0, 990.0));
    let free = &report.figures[0];
    assert_eq!(free.rows.last().unwrap().at, 990.0);
    assert!(free.parting.is_none());
    assert!(
        free.rows
            .iter()
            .all(|row| row.ranges == [Some((5.0, 5.0)); 2])
    );
    // Only the part about each run by itself knows more.
    let (text, page) = (comparison.text(), comparison.page(""));
    let compared = [
        text.split_once("5. HOW EACH RUN ENDED").unwrap(),
        page.split_once("5. How each run ended").unwrap(),
    ];
    for (before, after) in compared {
        assert!(!before.contains("9999") && after.contains("9999"));
    }
    // How far each one got is still said.
    assert_eq!(report.runs[0].progress, (0.0, 1990.0));
}

#[test]
fn what_differs_between_the_files_is_said_first() {
    let run = |first: &str| {
        let lines: Vec<String> = (0..50)
            .map(|t| format!(r#"{{"t":{t},"values":{{"n":{t},"x":1,"y":2,"z":3}}}}"#))
            .collect();
        read("log.jsonl", &format!("{first}\n{}", lines.join("\n")))
    };
    let a = run(
        r#"{"ugv_run":1,"axis":"n","settings":{"cache":1,"build":"a","os":"x"},"figures":{"n":{"kind":"total"},"x":{"unit":"MiB"},"y":{"kind":"level"},"w":{}}}"#,
    );
    let b = run(
        r#"{"ugv_run":1,"settings":{"cache":2,"os":"x"},"figures":{"n":{"kind":"total"},"x":{"unit":"KiB"},"y":{"kind":"amount"},"v":{}}}"#,
    );
    let comparison = compare(&a, &b, [&[], &[]], None).unwrap();
    let report = &comparison.report;
    let settings: Vec<&str> = report.settings.iter().map(|s| &*s.name).collect();
    assert_eq!(settings, ["build", "cache"]);
    assert_eq!(report.only_in, [vec!["w".to_owned()], vec!["v".to_owned()]]);
    let text = comparison.text();
    for part in [
        "WARNING: 2 settings differ. The causes of a difference cannot be told apart.",
        "WARNING: One run on each side proves little",
        "Not compared: x, because it has different units, MiB and KiB",
        "Not compared: y, because it is a level in one run and an amount in the other",
        "Only in A: w",
        "v in A: nothing",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    let compared: Vec<_> = report.figures.iter().map(|f| (&*f.name, f.kind)).collect();
    assert_eq!(compared, [("z", None), ("time", Some(Kind::Total))]);
}

#[test]
fn marks_have_a_progress_and_a_time() {
    let mut a = steady(50, |_| "1".to_owned());
    let mut b = steady(50, |_| "1".to_owned());
    a.insert(12, r#"{"t":10.5,"mark":"ready"}"#.to_owned());
    a.push(r#"{"t":49.5,"mark":"ready"}"#.to_owned());
    b.push(r#"{"t":49,"end":"out of memory"}"#.to_owned());
    let comparison = of(&a, &b);
    let marks = &comparison.report.marks;
    assert_eq!(marks[0].progress, [Some(105.0), None]);
    assert_eq!(marks[0].seconds, [Some(10.5), None]);
    assert_eq!(
        (&*marks[1].name, marks[1].after[0]),
        ("ready (2)", Some(490.0))
    );
    let text = comparison.text();
    assert!(
        text.contains("not reached") && text.contains("after 490 MiB"),
        "{text}"
    );
    assert!(text.contains("out of memory"));
}

#[test]
fn an_axis_has_to_be_a_total_of_both_files() {
    let run = |first: &str| {
        read(
            "log.jsonl",
            &format!("{first}\n{}\n{}", sample(0.0, 1, 1), sample(1.0, 2, 1)),
        )
    };
    let total = r#""figures":{"loaded":{"kind":"total"}}}"#;
    let none = run(&format!(r#"{{"ugv_run":1,{total}"#));
    let named = run(&format!(r#"{{"ugv_run":1,"axis":"free",{total}"#));
    let refused = |a: &Run, b: &Run, axis| compare(a, b, [&[], &[]], axis).err().unwrap();
    assert!(refused(&none, &none, None).contains("one of: loaded"));
    assert!(refused(&none, &named, None).contains("only a figure of the kind `total`"));
    assert!(refused(&none, &none, Some("lost")).contains("there is no `lost`"));
    let bare = run(r#"{"ugv_run":1}"#);
    assert!(refused(&bare, &none, None).contains("no total in common"));
    // By time, the report begins with a warning.
    let text = compare(&bare, &none, [&[], &[]], Some("time"))
        .unwrap()
        .text();
    let warning = text.find("WARNING: The two are compared at equal time. A slower run");
    assert_eq!(warning, text.find("WARNING"));
}

#[test]
fn slips_in_a_file_are_errors() {
    for (line, message) in [
        (
            r#"{"t":1,"value":{"a":1}}"#,
            "line 2: unknown field `value`",
        ),
        (
            r#"{"t":1,"values":{"a":1,"a":2}}"#,
            "line 2: `a` has two values",
        ),
        (
            r#"{"t":1,"values":{"a":"1"}}"#,
            "line 2: invalid type: string",
        ),
        (r#"{"values":{"a":1}}"#, "line 2: `t` is missing"),
        (
            r#"{"t":1}"#,
            "line 2: neither `values` nor `mark` nor `end`",
        ),
        (
            r#"{"t":1,"values":{"time":1}}"#,
            "line 2: `time` is the time itself",
        ),
        (
            r#"{"t":1,"name":"x"}"#,
            "line 2: this belongs into the first line",
        ),
        (
            r#"{"ugv_run":1,"t":1}"#,
            "line 2: the first line of a run has no `t`",
        ),
    ] {
        let message_of = error(&format!("{FIRST}\n{line}\n"));
        assert!(message_of.starts_with(message), "{line}: {message_of}");
    }
    assert!(error(&sample(0.0, 1, 1)).contains("has to begin with a line that has"));
    assert!(error(r#"{"ugv":1,"contains":[]}"#).starts_with("line 1: unknown field `ugv`"));
    assert!(error("").contains("empty"));
    assert!(error(FIRST).contains("no samples"));
    let kind = FIRST.replace("level", "peak");
    assert!(error(&kind).starts_with("line 1: unknown variant `peak`"));
}

/// A run whose first line has a setting.
fn with_setting(file: &str, cache: u32, free: impl Fn(u32) -> u32) -> Run {
    let lines = steady(100, |t| free(t).to_string());
    let setting = format!(r#"{{"settings":{{"cache":{cache}}},"#);
    let first = FIRST.replacen('{', &setting, 1);
    read(file, &format!("{first}\n{}", lines[1..].join("\n")))
}

#[test]
fn further_runs_belong_to_the_side_with_their_settings_or_to_the_given_one() {
    let run = |file, cache, free: u32| with_setting(file, cache, move |t| free + t % 3);
    let (a, b) = (run("a1", 1, 100), run("b1", 2, 150));
    let same = vec![run("b2", 2, 151), run("a2", 1, 101), run("a3", 1, 99)];
    let [of_a, of_b] = sort_by_settings(&a, &b, same).unwrap();
    let comparison = compare(&a, &b, [&of_a, &of_b], None).unwrap();
    let further = &comparison.report.further;
    assert_eq!((further[0].len(), further[1].len()), (2, 1));
    assert_eq!(further[1], ["b2"]);
    let text = comparison.text();
    assert!(!text.contains("proves little") && !text.contains("other settings"));
    let parting = comparison.report.figures[0].parting.as_ref().unwrap();
    assert!((parting.difference - 50.5).abs() < 0.01, "{parting:?}");

    // If the settings fit both or none, somebody has to say it.
    let refused = |a, b, run| sort_by_settings(a, b, vec![run]).unwrap_err();
    let message = refused(&a, &b, run("c", 3, 100));
    assert!(message.contains("those of neither A nor B"), "{message}");
    let message = refused(&a, &a, run("a2", 1, 100));
    assert!(message.contains("those of both A and B"), "{message}");
    assert!(message.contains("Use --same-a or --same-b"), "{message}");
    let comparison = compare(&a, &b, [&[run("c", 3, 100)], &[]], None).unwrap();
    let warning = "c counts as a run of the same kind, but it has other settings: cache.";
    assert!(comparison.text().contains(warning));
    let twice = compare(&a, &b, [&[run("a1", 1, 100)], &[]], None);
    assert!(twice.err().unwrap().contains("given twice"));
}

#[test]
fn a_difference_that_goes_away_again_is_named() {
    let run = |file, base: u32, more: u32| {
        with_setting(file, 1, move |t| match t {
            30..60 => base + more,
            _ => base,
        })
    };
    let further = [run("a2", 501, 0), run("a3", 499, 0)];
    let comparison = |more| {
        compare(
            &run("a", 500, 0),
            &run("b", 500, more),
            [&further, &[]],
            None,
        )
    };
    let comparison = comparison(100).unwrap();
    let free = &comparison.report.figures[0];
    assert!(free.parting.is_none());
    let passing = free.passing.as_ref().unwrap();
    assert!((passing.from - 295.0).abs() < 10.0, "{passing:?}");
    assert!((passing.to - 595.0).abs() < 10.0, "{passing:?}");
    let text = comparison.text();
    assert!(text.contains("B was higher by"), "{text}");
    assert!(text.contains("Later the two were together again"), "{text}");
    assert!(comparison.page("").contains("apart for a while"));
}

#[test]
fn the_end_of_each_run_is_shown_by_itself() {
    let a = steady(50, |_| "700".to_owned());
    let mut b = steady(100, |t| if t < 80 { 700 - t } else { 100 + t }.to_string());
    // The last value comes after the last known progress.
    b.push(r#"{"t":100.5,"values":{"free":3}}"#.to_owned());
    b.push(r#"{"t":100.6,"end":"out of memory"}"#.to_owned());
    let comparison = of(&a, &b);
    let end = &comparison.report.ends[1][0];
    assert_eq!((end.last.value, end.last.after), (3.0, Some(990.0)));
    let [low, high] = end.range.unwrap();
    assert_eq!((low.value, low.progress), (3.0, None));
    assert_eq!((high.value, high.progress), (700.0, Some(0.0)));
    let text = comparison.text();
    let part = text.split("5. HOW EACH RUN ENDED").nth(1).unwrap();
    assert!(part.contains("This is not compared.\n  A: not written, the log may be cut off"));
    assert!(
        part.contains("B: out of memory") && part.contains("after 990 MiB"),
        "{part}"
    );
}

#[test]
fn the_report_says_how_many_differences_chance_alone_would_give() {
    let run = |file: &str, free: u32| with_setting(file, 1, move |t| free + t % 3);
    let (a, b) = (run("a", 100), run("b", 100));
    let one = compare(&a, &b, [&[], &[]], None).unwrap();
    assert_eq!((one.report.checked, one.report.by_chance), (2, None));
    assert!(one.text().contains("chance alone would give is not known"));
    let more = [run("a2", 101), run("a3", 102)];
    let more = compare(&a, &b, [&more, &[]], None).unwrap();
    assert_eq!(
        (more.report.checked, more.report.by_chance),
        (2, Some(0.02))
    );
    let text = more.text();
    assert!(text.contains("2 figures checked."), "{text}");
    assert!(
        text.contains("Chance alone would give about 0.02 differences"),
        "{text}"
    );
}
