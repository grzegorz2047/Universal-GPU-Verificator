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
    // It begins at the first sample: what the first amount covers is not known.
    assert_eq!(values(40.0), [Some(80.0), Some(80.0)]);
    assert_eq!(values(60.0), [Some(120.0), None]);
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
    assert!(
        text.contains("not written, the log may be cut off"),
        "{text}"
    );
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
    late.swap(50, 51);
    let [a, b] = &of(&sorted, &late).report.runs;
    assert!(a.notes.is_empty());
    assert_eq!(b.notes, ["lines that came late and were sorted: 2"]);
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
            "line 2: `a` occurs twice",
        ),
        (
            r#"{"t":1,"values":{"a":1e200}}"#,
            "line 2: the value of `a` is too large",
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
    let twice = r#"{"ugv_run":1,"settings":{"cache":1,"cache":2}}"#;
    assert!(error(twice).starts_with("line 1: `cache` occurs twice"));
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
    assert!(!text.contains("WARNING"), "{text}");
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
    // The time is not judged.
    assert_eq!((one.report.checked, one.report.by_chance), (1, None));
    assert!(one.text().contains("This only shows where to look"));
    let more = [run("a2", 101), run("a3", 102)];
    let more = compare(&a, &b, [&more, &[]], None).unwrap();
    assert_eq!(
        (more.report.checked, more.report.by_chance),
        (1, Some(0.01))
    );
    let text = more.text();
    assert!(text.contains("1 figure checked."), "{text}");
    assert!(
        text.contains("Chance alone would give about 0.01 differences"),
        "{text}"
    );
}

#[test]
fn samples_of_one_line_belong_together_even_if_the_time_is_rounded() {
    // The free memory only depends on the progress, and one run is faster.
    let run = |per_second: u32, own_lines: bool| {
        let mut lines = vec![FIRST.to_owned()];
        for i in 0..200 {
            let (t, loaded, free) = (i / per_second, i * 10, 3000 - i * 10);
            if own_lines {
                lines.push(format!(r#"{{"t":{t},"values":{{"loaded":{loaded}}}}}"#));
                lines.push(format!(r#"{{"t":{t},"values":{{"free":{free}}}}}"#));
            } else {
                lines.push(sample(t.into(), loaded, free));
            }
        }
        lines
    };
    for own_lines in [false, true] {
        let comparison = of(&run(5, own_lines), &run(20, own_lines));
        let free = &comparison.report.figures[0];
        assert!(free.parting.is_none() && free.passing.is_none());
        for row in &free.rows {
            assert_eq!(row.values, [Some(3000.0 - row.at); 2]);
        }
    }
}

#[test]
fn a_pause_does_not_make_up_a_value_from_later_or_from_the_progress() {
    let line = |t: u32, values: &str| format!(r#"{{"t":{t},"values":{{{values}}}}}"#);
    // It waits at 100, and the free memory is not known when it gets there.
    let run = |free: u32| {
        let mut lines = vec![FIRST.to_owned()];
        for t in 0..120 {
            let loaded = if t < 10 {
                t * 10
            } else {
                100 + 10 * u32::max(t, 99) - 990
            };
            let free = match t {
                0..=9 => "1000".to_owned(),
                10..=70 => "null".to_owned(),
                _ => free.to_string(),
            };
            lines.push(line(t, &format!(r#""loaded":{loaded},"free":{free}"#)));
        }
        lines
    };
    let comparison = of(&run(500), &run(900));
    let rows = &comparison.report.figures[0].rows;
    assert_eq!(
        rows.iter().find(|row| row.at == 100.0).unwrap().values,
        [None; 2]
    );

    // The free memory falls by 3 in each second, and is written once a minute.
    let run = |wait: std::ops::Range<u32>| {
        let mut lines = vec![FIRST.to_owned()];
        let mut loaded = 0;
        for t in 0..=300 {
            let mut values = format!(r#""loaded":{loaded}"#);
            if t % 60 == 0 {
                values += &format!(r#","free":{}"#, 2000 - 3 * t);
            }
            lines.push(line(t, &values));
            loaded += if wait.contains(&t) { 0 } else { 10 };
        }
        lines
    };
    let comparison = of(&run(15..55), &run(300..301));
    let rows = &comparison.report.figures[0].rows;
    let row = rows.iter().find(|row| row.at == 500.0).unwrap();
    let expected = [2000.0 - 3.0 * 90.0, 2000.0 - 3.0 * 50.0];
    assert_eq!(row.values, expected.map(Some));
}

#[test]
fn what_happens_after_the_progress_has_ended_is_not_hidden() {
    let run = |file, less: u32| {
        let free = |t: u32| 2500 - t * less;
        let load = (0..50).map(|t| sample(t.into(), t * 20, 2500));
        let wait = (0..50).map(|t| sample((50 + t).into(), 1000, free(t)));
        let lines: Vec<String> = load.chain(wait).collect();
        read(file, &format!("{FIRST}\n{}", lines.join("\n")))
    };
    let comparison = compare(&run("a", 0), &run("b", 50), [&[], &[]], None).unwrap();
    let last = comparison.report.figures[0].rows.last().unwrap();
    assert_eq!(last.values, [Some(2500.0); 2]);
    assert_eq!(last.ranges[1], Some((50.0, 2500.0)));
    let text = comparison.text();
    assert!(
        text.contains("B: went on for 49.0 s after its progress had ended at 1000 MiB"),
        "{text}"
    );
}

#[test]
fn a_figure_that_is_only_known_in_part_does_not_pass() {
    let run = |file, free: u32, less: u32| {
        with_setting(file, 1, move |t| {
            free + t % 3 - if t < 70 { 0 } else { less }
        })
    };
    let bound = "free worse by 5%".parse().unwrap();
    let refused = |b: &Run, further: [&[Run]; 2]| {
        let comparison = compare(&run("a", 1000, 0), b, further, None).unwrap();
        let error = comparison.report.exceeds(&bound).unwrap_err();
        (error, comparison)
    };
    // The further runs end in the middle.
    let short = |file, free: u32| {
        let lines = steady(50, |t| (free + t % 3).to_string());
        read(file, &lines.join("\n"))
    };
    let (b, a2) = (run("b", 1000, 500), [short("a2", 1001)]);
    let (error, comparison) = refused(&b, [&a2, &[]]);
    assert!(error.contains("cannot be judged up to the end"), "{error}");
    let text = comparison.text();
    assert!(
        text.contains("% of the compared part could be judged, from 0 MiB to 5"),
        "{text}"
    );
    // It is not written any more.
    let mut lines = steady(100, |_| "1000".to_owned());
    for line in &mut lines[60..] {
        *line = line.replace(r#","free":1000"#, "");
    }
    refused(&read("b", &lines.join("\n")), [&[], &[]]);
    // Two samples tell nothing about the scatter.
    let two = |file, free: u32| {
        read(
            file,
            &format!(
                "{FIRST}\n{}\n{}",
                sample(0.0, 0, free),
                sample(1.0, 10, free)
            ),
        )
    };
    let comparison = compare(&two("a", 100), &two("b", 50), [&[], &[]], None).unwrap();
    assert!(comparison.report.figures[0].parting.is_none());
    assert!(comparison.report.exceeds(&bound).is_err());
    assert!(comparison.text().contains("free: not enough was measured"));
}

#[test]
fn a_restart_after_a_few_seconds_is_not_taken_for_late_lines() {
    let mut twice = steady(5, |_| "1".to_owned());
    twice.push(r#"{"t":4,"end":"crash"}"#.to_owned());
    twice.extend((0..30).map(|t| sample(t.into(), t * 10, 2)));
    let twice = twice.join("\n");
    let message = error(&twice);
    assert!(
        message.starts_with("line 8: the time goes back from 4 to 0"),
        "{message}"
    );
    assert!(message.contains("#2`"), "{message}");
    // Late lines are counted for the part to which they belong.
    let mut late: Vec<&str> = twice.lines().collect();
    late.swap(20, 21);
    let part = |n| Run::read("log", late.join("\n").as_bytes(), Some(n)).unwrap();
    let text = compare(&part(1), &part(2), [&[], &[]], None)
        .unwrap()
        .text();
    assert!(!text.contains("A: lines that came late"), "{text}");
    assert!(
        text.contains("B: lines that came late and were sorted: 1"),
        "{text}"
    );
}

#[test]
fn silence_and_pauses_are_not_passed_over() {
    let known_for = FIRST.replacen('{', r#"{"known_for":60,"#, 1);
    let run = |wait: u32| {
        let times = (0..=20).chain(20 + wait..60 + wait);
        let lines: Vec<String> = times
            .enumerate()
            .map(|(i, t)| sample(t.into(), i as u32, 1))
            .collect();
        read("log", &format!("{known_for}\n{}", lines.join("\n")))
    };
    let text = compare(&run(5), &run(100), [&[], &[]], None)
        .unwrap()
        .text();
    assert!(
        text.contains("A: the progress never stood still for more than 3 s"),
        "{text}"
    );
    assert!(
        text.contains("B: the progress is not known for up to 100.0 s, between 20 MiB and 21 MiB"),
        "{text}"
    );
}

#[test]
fn a_report_shows_small_steps_and_keeps_free_text_in_its_line() {
    let run = |file| {
        let line = |t: u32| {
            format!(
                r#"{{"t":{t},"values":{{"loaded":{},"free":0.000000000002}}}}"#,
                2000.0 + f64::from(t) / 10.0
            )
        };
        let lines: Vec<String> = (0..=20).map(line).collect();
        let end = r#"{"t":20,"end":"crash\n  B 0 999 20 s"}"#;
        read(file, &format!("{FIRST}\n{}\n{end}", lines.join("\n")))
    };
    let comparison = compare(&run("a"), &run("b"), [&[], &[]], None).unwrap();
    let text = comparison.text();
    assert!(
        text.contains("    2000.5 MiB") && text.contains("    2001.5 MiB"),
        "{text}"
    );
    assert!(text.contains("0.000000000002000"), "{text}");
    assert!(text.contains("crash   B 0 999 20 s\n"), "{text}");
}

#[test]
fn a_page_ends_for_large_numbers_that_lie_close_together() {
    let run = |file| {
        let start = 1u64 << 60;
        let line = |t: u64| {
            format!(
                r#"{{"t":{t},"values":{{"loaded":{},"free":{}}}}}"#,
                start + t / 25 * 256,
                start + t / 25 * 256
            )
        };
        let lines: Vec<String> = (0..50).map(line).collect();
        read(file, &format!("{FIRST}\n{}", lines.join("\n")))
    };
    let comparison = compare(&run("a"), &run("b"), [&[], &[]], None).unwrap();
    assert!(comparison.page("").len() < 100_000);
}

#[test]
fn a_further_run_with_something_missing_is_named() {
    let runs = ["a", "b"].map(|file| with_setting(file, 1, |t| 100 + t % 3));
    let first = |line: &str| format!("{line}\n{}", steady(50, |_| "1".to_owned())[1..].join("\n"));
    let kib = read("a2", &first(&FIRST.replacen("MiB", "KiB", 1)));
    let [a, b] = &runs;
    let refused = compare(a, b, [&[kib], &[]], None).err().unwrap();
    assert!(
        refused.contains("a2: the axis `loaded` has a different unit"),
        "{refused}"
    );
    let without = first(FIRST).replace(r#","free":1"#, "") + "\n{";
    let without = without.replace(
        r#","free":{"kind":"level","unit":"MiB","better":"more"}"#,
        "",
    );
    let text = compare(a, b, [&[read("a2", &without)], &[]], None)
        .unwrap()
        .text();
    assert!(text.contains("WARNING: a2 does not have: free."), "{text}");
    assert!(
        text.contains("WARNING: a2: the last line is broken and was ignored."),
        "{text}"
    );
}

#[test]
fn two_runs_are_not_together_again_because_a_further_run_ended() {
    let run = |file, base: u32, more: u32| {
        with_setting(file, 1, move |t| base + if t < 30 { 0 } else { more })
    };
    // It ends at 700 of 990.
    let mut short = steady(70, |_| "501".to_owned());
    short[0] = FIRST.replacen('{', r#"{"settings":{"cache":1},"#, 1);
    let a2 = [read("a2", &short.join("\n"))];
    let b2 = [run("b2", 501, 40)];
    let (a, b) = (run("a", 500, 0), run("b", 500, 40));
    let comparison = compare(&a, &b, [&a2, &b2], None).unwrap();
    let text = comparison.text();
    assert!(!text.contains("together again"), "{text}");
    let free = &comparison.report.figures[0];
    let parting = free.parting.as_ref().unwrap();
    assert!((parting.from - 295.0).abs() < 10.0, "{parting:?}");
    assert!(
        text.contains("of the compared part could be judged, from 0 MiB to 7"),
        "{text}"
    );
}

#[test]
fn a_sum_begins_where_both_logs_have_begun() {
    let first =
        r#"{"ugv_run":1,"axis":"n","figures":{"n":{"kind":"total"},"lost":{"kind":"amount"}}}"#;
    let run = |file, begin: u32| {
        // The first amount can be anything, as nobody knows what it covers.
        let line = |t: u32| {
            let lost = if t == begin { 7000 } else { 2 };
            format!(r#"{{"t":{t},"values":{{"n":{t},"lost":{lost}}}}}"#)
        };
        let lines: Vec<String> = (begin..=100).map(line).collect();
        read(file, &format!("{first}\n{}", lines.join("\n")))
    };
    let comparison = compare(&run("a", 0), &run("b", 20), [&[], &[]], None).unwrap();
    let lost = &comparison.report.figures[0];
    assert!(lost.parting.is_none());
    assert_eq!(lost.rows.last().unwrap().values, [Some(160.0); 2]);
    // One that begins later than both does not look like scatter.
    let further: [&[Run]; 2] = [&[run("a2", 22)], &[run("b2", 0)]];
    let comparison = compare(&run("a", 0), &run("b", 20), further, None).unwrap();
    assert!(comparison.report.figures[0].noticeable.unwrap() < 100.0);
}

#[test]
fn the_time_is_shown_but_not_judged() {
    let run = |file, wait: u32| {
        let t = |i: u32| i + if i < 40 { 0 } else { wait };
        let lines: Vec<String> = (0..=100).map(|i| sample(t(i).into(), i, 1)).collect();
        read(file, &format!("{FIRST}\n{}", lines.join("\n")))
    };
    let comparison = compare(&run("a", 0), &run("b", 50), [&[], &[]], None).unwrap();
    let time = comparison.report.figures.last().unwrap();
    assert!(time.parting.is_none() && time.judged.is_none());
    let text = comparison.text();
    assert!(
        text.contains("time: not judged. Up to the end, B took 50 s more than A (+50.0%)."),
        "{text}"
    );
}

#[test]
fn a_kind_that_only_one_file_gives_is_said() {
    let run = |figures: &str| {
        let first =
            format!(r#"{{"ugv_run":1,"axis":"n","figures":{{"n":{{"kind":"total"}}{figures}}}}}"#);
        let line = |t: u32| format!(r#"{{"t":{t},"values":{{"n":{t},"x":{t}}}}}"#);
        let lines: Vec<String> = (0..50).map(line).collect();
        read("log.jsonl", &format!("{first}\n{}", lines.join("\n")))
    };
    let text = |b: &str| compare(&run(""), &run(b), [&[], &[]], None).unwrap().text();
    let level = text(r#","x":{"kind":"level"}"#);
    assert!(
        level.contains("No kind is given in A, treated as a level: x"),
        "{level}"
    );
    let total = text(r#","x":{"kind":"total"}"#);
    assert!(
        total.contains("it is a level (no kind is given) in one run and a total in the other"),
        "{total}"
    );
}

#[test]
fn a_report_says_where_fewer_runs_were_used() {
    let run = |file, end: u32, free: u32, more: u32| {
        let free = |t: u32| free + if t < 60 { 0 } else { more };
        let lines: Vec<String> = (0..=end).map(|t| sample(t.into(), t, free(t))).collect();
        read(file, &format!("{FIRST}\n{}", lines.join("\n")))
    };
    let (a, b) = (run("a", 100, 500, 0), run("b", 100, 500, 90));
    let of_b = [run("b2", 100, 502, 90), run("b3", 100, 498, 90)];
    let compared = |of_a: &[Run]| compare(&a, &b, [of_a, &of_b], None).unwrap();
    let early = compared(&[run("a2", 40, 501, 0), run("a3", 45, 499, 0)]);
    let free = &early.report.figures[0];
    assert!((free.parting.as_ref().unwrap().from - 60.0).abs() <= 1.0);
    let used: Vec<_> = free
        .judged
        .as_ref()
        .unwrap()
        .used
        .iter()
        .map(|used| used.runs)
        .collect();
    assert_eq!(used, [[3, 3], [2, 3], [1, 3]]);
    let text = early.text();
    let expected = "Fewer runs were used there: 2 of A and 3 of B from 40 MiB to 45 MiB, \
                    1 of A and 3 of B from 45 MiB to 100 MiB";
    assert!(text.contains(expected), "{text}");
    // Runs never end at exactly the same point.
    let text = compared(&[run("a2", 98, 501, 0), run("a3", 97, 499, 0)]).text();
    assert!(!text.contains("Fewer runs"), "{text}");
}

#[test]
fn a_value_in_its_own_line_belongs_to_the_progress_with_the_same_time() {
    // The order of the two lines makes no difference.
    let run = |free_first: bool| {
        let mut lines = vec![FIRST.to_owned()];
        for t in 0..=20 {
            let loaded = format!(r#"{{"t":{t},"values":{{"loaded":{}}}}}"#, t * 100);
            let free = format!(r#"{{"t":{t},"values":{{"free":{}}}}}"#, 1000 - t * t);
            lines.extend(if free_first {
                [free, loaded]
            } else {
                [loaded, free]
            });
        }
        lines
    };
    for row in &of(&run(true), &run(false)).report.figures[0].rows {
        let t = row.at / 100.0;
        assert_eq!(row.values, [Some(1000.0 - t * t); 2]);
    }
}

#[test]
fn a_run_without_settings_takes_one_line() {
    let lines = steady(50, |_| "1".to_owned());
    let settings: Vec<String> = (0..40).map(|i| format!(r#""s{i}":{i}"#)).collect();
    let first = format!(r#"{{"settings":{{{}}},"#, settings.join(","));
    let with = |file| {
        read(
            file,
            &format!(
                "{}\n{}",
                FIRST.replacen('{', &first, 1),
                lines[1..].join("\n")
            ),
        )
    };
    let without = read("a", &lines.join("\n"));
    let further = [with("a2")];
    let comparison = compare(&without, &with("b"), [&further, &[]], None).unwrap();
    for report in [comparison.text(), comparison.page("")] {
        assert!(
            report.contains("A gives no settings, B gives 40."),
            "{report}"
        );
        assert!(
            report.contains("but a gives no settings, a2 gives 40."),
            "{report}"
        );
        assert!(
            !report.contains("not given") && !report.contains("s39"),
            "{report}"
        );
    }
    let neither = compare(&without, &without, [&[], &[]], None).unwrap();
    assert!(neither.text().contains("Neither run gives settings."));
}

#[test]
fn files_that_name_different_axes_need_a_choice() {
    let run = |axis: &str| {
        let line = |t: u32| format!(r#"{{"t":{t},"values":{{"loaded":{t},"done":{t}}}}}"#);
        let mut lines = vec![format!(
            r#"{{"ugv_run":1{axis},"figures":{{"loaded":{{"kind":"total"}},"done":{{"kind":"total"}}}}}}"#
        )];
        lines.extend((0..50).map(line));
        read("log", &lines.join("\n"))
    };
    let (loaded, done, none) = (
        run(r#","axis":"loaded""#),
        run(r#","axis":"done""#),
        run(""),
    );
    let refused = compare(&loaded, &done, [&[], &[]], None).err().unwrap();
    assert!(refused.contains("choose one with --axis"), "{refused}");
    assert!(compare(&loaded, &done, [&[], &[]], Some("done")).is_ok());
    // One file is enough.
    assert_eq!(
        compare(&none, &done, [&[], &[]], None).unwrap().report.axis,
        "done"
    );
}
