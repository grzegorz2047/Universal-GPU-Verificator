//! What a forecast says about files that could mislead it, and what it refuses.

use ugv_runs::{Change, Forecast, ForecastOptions, Limit, PartReport, Run, compare, forecast};

/// 1,000 MiB, of which `used` is used. The parts are given as names.
fn first(parts: &[&str], more: &str) -> String {
    let part =
        |name: &&str| format!(r#","{name}":{{"kind":"level","unit":"MiB","part_of":"budget"}}"#);
    let parts: String = parts.iter().map(part).collect();
    format!(
        r#"{{"ugv_run":1,"axis":"loaded","budget":{{"used":"used","whole":1000}}{more},"figures":{{"loaded":{{"kind":"total","unit":"MiB"}},"used":{{"kind":"level","unit":"MiB"}}{parts}}}}}"#
    )
}

/// One sample for each second, with 10 MiB loaded in between. `values` gets the progress.
fn text(first: &str, samples: u32, values: impl Fn(f64) -> String, last: &str) -> String {
    let mut lines = vec![first.to_owned()];
    for t in 0..samples {
        let loaded = t * 10;
        let values = values(loaded.into());
        lines.push(format!(
            r#"{{"t":{t},"values":{{"loaded":{loaded},{values}}}}}"#
        ));
    }
    if !last.is_empty() {
        lines.push(format!(r#"{{"t":{samples},{last}}}"#));
    }
    lines.join("\n")
}

const USED_UP: &str = r#""end":"an allocation failed","used_up":true"#;
const CLOSED: &str = r#""end":"closed by the user","used_up":false"#;

fn read(name: &str, text: &str) -> Run {
    Run::read(name, text.as_bytes(), None).unwrap()
}

fn asked(runs: &[String], options: ForecastOptions) -> Forecast {
    let runs: Vec<Run> = runs
        .iter()
        .enumerate()
        .map(|(i, text)| read(&format!("run{i}.jsonl"), text))
        .collect();
    forecast(&runs, &options).unwrap()
}

fn of(runs: &[String]) -> Forecast {
    asked(runs, ForecastOptions::default())
}

fn part<'a>(forecast: &'a Forecast, name: Option<&str>) -> &'a PartReport {
    let mut parts = forecast.report.parts.iter();
    parts.find(|part| part.name.as_deref() == name).unwrap()
}

fn near(value: Option<f64>, truth: f64, by: f64) {
    assert!(
        value.is_some_and(|value| (value - truth).abs() <= by),
        "{value:?}, {truth}"
    );
}

/// A little scatter that is always the same.
fn shake(at: f64) -> f64 {
    [0.0, 1.0, -1.0, 0.5, -0.5][(at / 10.0) as usize % 5]
}

/// Uses 100 at the beginning and then 0.5 for each MiB: used up at 1800.
fn steady(samples: u32, last: &str) -> String {
    let used = |at: f64| format!(r#""used":{0},"tiles":{0}"#, 100.0 + 0.5 * at + shake(at));
    text(&first(&["tiles"], ""), samples, used, last)
}

#[test]
fn beyond_what_any_run_has_reached_it_is_only_a_line_made_longer() {
    let alone = of(&[steady(91, "")]);
    near(alone.report.end.line_from, 900.0, 10.0);
    near(alone.report.end.likely, 1800.0, 40.0);
    let short = of(&[steady(91, ""), steady(111, CLOSED), steady(121, CLOSED)]);
    near(short.report.end.line_from, 1200.0, 10.0);
    let long = of(&[steady(91, ""), steady(180, USED_UP), steady(180, USED_UP)]);
    // Only where an earlier run got to the end is nothing made longer.
    let from = long.report.end.line_from;
    assert!(from.is_none_or(|from| from >= 1780.0), "{from:?}");
    // The interval is wider where nobody has been.
    let width = |forecast: &Forecast| {
        let end = &forecast.report.end;
        end.to.unwrap_or(f64::INFINITY) - end.from.unwrap()
    };
    assert!(
        width(&alone) > width(&long),
        "{} {}",
        width(&alone),
        width(&long)
    );
    assert!(
        alone.text().contains("900") && alone.text().contains("longer"),
        "{}",
        alone.text()
    );
}

#[test]
fn the_interval_gets_wider_faster_the_farther_the_line_is_made_longer() {
    let width = |limit_at: &str| {
        let end = asked(&[steady(91, "")], limit(limit_at)).report.end;
        end.to.unwrap() - end.from.unwrap()
    };
    // The end is 400 and 900 away. Noise alone would make it 1.5 times as wide, and a slope that
    // is not well known 2.25 times.
    let times = width("used 1000") / width("used 750");
    assert!((1.6..2.25).contains(&times), "{times}");
}

/// Tiles would grow by 0.5 for each MiB. From 1400 on, the program frees as much of them as it
/// takes, while the index still grows by 0.05.
fn saving(samples: u32, marked: bool) -> String {
    let values = |at: f64| {
        let tiles = 100.0 + 0.5 * at.min(1400.0) + shake(at);
        let index = 50.0 + 0.05 * at;
        format!(
            r#""used":{},"tiles":{tiles},"index":{index}"#,
            tiles + index
        )
    };
    let mut text = text(&first(&["tiles", "index"], ""), samples, values, "");
    if marked {
        let at = text.find("{\"t\":140,").unwrap();
        text.insert_str(
            at,
            "{\"t\":139.5,\"mark\":\"tiles get smaller\",\"saves\":true}\n",
        );
    }
    text
}

#[test]
fn a_program_that_saves_does_not_show_what_it_would_like_to_have() {
    for marked in [true, false] {
        let forecast = of(&[saving(200, marked)]);
        let text = forecast.text();
        let told = forecast
            .report
            .warnings
            .iter()
            .any(|it| it.contains("save") || it.contains("less"));
        assert!(told, "marked: {marked}\n{text}");
        let saving = forecast.report.saving.as_ref().unwrap();
        assert_eq!(saving.marked, marked);
        // Nobody knows how long it can do so.
        assert_eq!(forecast.report.end.to, None);
        // The flat part is not taken for normal growth.
        near(part(&forecast, Some("tiles")).rate, 0.5, 0.05);
        near(part(&forecast, Some("index")).rate, 0.05, 0.01);
    }
    // It is not said of a program that is far from the limit.
    let text = of(&[saving(130, false)]).text();
    assert!(!text.contains("save"), "{text}");
}

#[test]
fn a_mark_that_it_saves_counts_also_far_from_the_limit() {
    // Nothing grows from 500 on. Only the program knows why.
    let values = |at: f64| {
        format!(
            r#""used":{0},"tiles":{0}"#,
            100.0 + 0.5 * at.min(500.0) + shake(at)
        )
    };
    let quiet = text(&first(&["tiles"], ""), 80, values, "");
    let at = quiet.find("{\"t\":50,").unwrap();
    let mut marked = quiet.clone();
    marked.insert_str(at, "{\"t\":49.9,\"saves\":true}\n");
    near(part(&of(&[marked]), Some("tiles")).rate, 0.5, 0.02);
    let rate = part(&of(&[quiet]), Some("tiles")).rate.unwrap();
    assert!(rate < 0.4, "{rate}");
}

#[test]
fn a_mark_that_it_saves_can_be_taken_back() {
    // It saved for a moment in the middle, far from the limit, and then went on as before.
    let steady = steady(120, "");
    let at = steady.find("{\"t\":50,").unwrap();
    let mut marked = steady.clone();
    marked.insert_str(
        at,
        "{\"t\":49.2,\"saves\":true}\n{\"t\":49.8,\"saves\":false}\n",
    );
    assert!(of(&[marked.clone()]).report.saving.is_none());
    let ends = [steady, marked].map(|text| of(&[text]).report.end.likely.unwrap());
    assert!((ends[0] - ends[1]).abs() < 30.0, "{ends:?}");
}

#[test]
fn a_what_if_says_that_it_is_arithmetic() {
    let options = ForecastOptions {
        what_if: vec![
            "tiles -100".parse().unwrap(),
            "tiles growth -50%".parse().unwrap(),
        ],
        ..ForecastOptions::default()
    };
    let forecast = asked(&[steady(121, "")], options);
    let text = forecast.text();
    assert!(
        text.contains("arithmetic") || text.contains("promise"),
        "{text}"
    );
    assert!(
        text.contains("may also load more") || text.contains("load more"),
        "{text}"
    );
    assert!(!forecast.report.what_if.is_empty());
}

#[test]
fn a_what_if_moves_the_end_by_what_can_be_worked_out() {
    // 100 less at 0.5 for each MiB are 200 MiB. With half of the growth, 900 last for 3600.
    for (change, truth) in [("tiles -100", 2000.0), ("tiles growth -50%", 3600.0)] {
        let options = ForecastOptions {
            what_if: vec![change.parse().unwrap()],
            ..ForecastOptions::default()
        };
        let forecast = asked(&[steady(121, "")], options);
        near(forecast.report.what_if[0].end.likely, truth, 0.03 * truth);
        near(forecast.report.end.likely, 1800.0, 40.0);
    }
}

/// Tiles grow by 0.3 for each MiB, and a scene takes 300 at 700.
fn scene(samples: u32, last: &str) -> String {
    let values = |at: f64| {
        let tiles = 100.0 + 0.3 * at + shake(at);
        let scene = if at >= 700.0 { 300.0 } else { 0.0 };
        format!(
            r#""used":{},"tiles":{tiles},"scene":{scene}"#,
            tiles + scene
        )
    };
    text(&first(&["tiles", "scene"], ""), samples, values, last)
}

#[test]
fn a_step_is_no_growth() {
    // Used up at 2000. A line through all of it would say much less.
    let forecast = of(&[scene(101, "")]);
    let scene_part = part(&forecast, Some("scene"));
    near(scene_part.rate, 0.0, 0.01);
    near(scene_part.once, 300.0, 5.0);
    assert_eq!(scene_part.steps.len(), 1, "{:?}", scene_part.steps.len());
    near(Some(scene_part.steps[0].at), 700.0, 10.0);
    near(Some(scene_part.steps[0].size), 300.0, 5.0);
    near(part(&forecast, Some("tiles")).rate, 0.3, 0.02);
    near(forecast.report.end.likely, 2000.0, 60.0);
}

#[test]
fn a_step_that_all_runs_have_at_the_same_progress_is_expected() {
    let alone = of(&[scene(51, "")]);
    near(alone.report.end.likely, 3000.0, 150.0);
    let earlier = [scene(51, ""), scene(200, USED_UP), scene(200, USED_UP)];
    near(of(&earlier).report.end.likely, 2000.0, 60.0);
}

#[test]
fn runs_with_other_settings_are_only_used_if_asked_for() {
    let with = |cache: u32, samples: u32, last: &str| {
        steady(samples, last).replacen(
            r#""ugv_run":1,"#,
            &format!(r#""ugv_run":1,"settings":{{"cache":{cache},"build":"a"}},"#),
            1,
        )
    };
    // The other one ended much earlier, for its cache was larger.
    let other = with(2, 180, USED_UP);
    let runs = [with(1, 91, ""), other];
    let apart = of(&runs);
    let text = apart.text();
    assert!(text.contains("cache") && !text.contains("build"), "{text}");
    near(apart.report.end.line_from, 900.0, 10.0);
    let options = ForecastOptions {
        mix_settings: true,
        ..ForecastOptions::default()
    };
    let mixed = asked(&runs, options);
    let from = mixed.report.end.line_from;
    assert!(from.is_none_or(|from| from >= 1780.0), "{from:?}");
    assert!(mixed.text().contains("cache"), "{}", mixed.text());
}

#[test]
fn a_few_samples_are_too_little_data() {
    // The budget is so small that the end would not be too far away to be named.
    for samples in [2, 3, 5] {
        let few = steady(samples, "").replace(r#""whole":1000"#, r#""whole":130"#);
        let forecast = of(&[few]);
        assert_eq!(forecast.report.together.rate, None, "{samples}");
        let end = forecast.report.end;
        assert_eq!(
            (end.likely, end.from, end.to),
            (None, None, None),
            "{samples}"
        );
        assert!(end.why.is_some());
    }
}

#[test]
fn too_little_data_is_an_answer() {
    let flat = |at: f64| format!(r#""used":{0},"tiles":{0}"#, 300.0 + shake(at));
    let hardly = |at: f64| {
        let known = !(80.0..920.0).contains(&at);
        let used = if known {
            (100.0 + 0.5 * at).to_string()
        } else {
            "null".to_owned()
        };
        format!(r#""used":{used},"tiles":null"#)
    };
    let cases = [
        ("nothing grows", text(&first(&["tiles"], ""), 100, flat, "")),
        (
            "hardly known",
            text(&first(&["tiles"], ""), 100, hardly, ""),
        ),
    ];
    for (what, run) in cases {
        let forecast = of(&[run]);
        let end = &forecast.report.end;
        assert!(end.likely.is_none(), "{what}: {:?}", end.likely);
        assert!(
            end.why.as_ref().is_some_and(|why| !why.is_empty()),
            "{what}"
        );
        assert!(
            forecast.text().contains("cannot be said"),
            "{what}: {}",
            forecast.text()
        );
    }
}

#[test]
fn a_missing_value_of_a_part_is_not_zero() {
    // The tiles are not known for a third of the run, and at its end.
    let values = |at: f64| {
        let known = !(300.0..600.0).contains(&at) && at < 1100.0;
        let tiles = 100.0 + 0.5 * at;
        let written = if known {
            tiles.to_string()
        } else {
            "null".to_owned()
        };
        format!(r#""used":{},"tiles":{written}"#, tiles + 20.0)
    };
    let forecast = of(&[text(&first(&["tiles"], ""), 121, values, "")]);
    let nameless = part(&forecast, None);
    // If it was 0, all would be without a name there.
    near(nameless.highest.as_ref().map(|it| it.value), 20.0, 0.5);
    near(nameless.rate, 0.0, 0.01);
    near(part(&forecast, Some("tiles")).rate, 0.5, 0.01);
    assert_eq!(part(&forecast, Some("tiles")).end, None);
    near(forecast.report.end.likely, 1760.0, 40.0);
}

#[test]
fn parts_that_are_larger_than_the_whole_are_told_with_the_place() {
    let values = |at: f64| {
        let more = if (400.0..500.0).contains(&at) {
            30.0
        } else {
            0.0
        };
        format!(
            r#""used":{},"tiles":{}"#,
            100.0 + 0.5 * at,
            100.0 + 0.5 * at + more
        )
    };
    let forecast = of(&[text(&first(&["tiles"], ""), 100, values, "")]);
    let warning = forecast
        .report
        .warnings
        .iter()
        .find(|it| it.contains("400"));
    assert!(warning.is_some(), "{:?}", forecast.report.warnings);
    // Sums of decimal fractions are not exact, and that is no reason for a warning.
    let values = |at: f64| {
        let (a, b, c) = (0.1 + 0.07 * at, 0.2 + 0.13 * at, 0.3 + 0.21 * at);
        format!(
            r#""used":{:.2},"tiles":{a:.2},"index":{b:.2},"cache":{c:.2}"#,
            a + b + c
        )
    };
    let exact = of(&[text(
        &first(&["tiles", "index", "cache"], ""),
        100,
        values,
        "",
    )]);
    assert!(
        exact
            .report
            .warnings
            .iter()
            .all(|it| !it.contains("larger")),
        "{:?}",
        exact.report.warnings
    );
}

#[test]
fn a_run_that_was_closed_is_no_end() {
    let known = steady(91, "");
    let closed = of(&[known.clone(), steady(101, CLOSED), steady(111, "")]);
    near(closed.report.end.likely, 1800.0, 60.0);
    // And a run that was used up is one.
    let end = of(&[steady(180, USED_UP)]).report.end.reached;
    assert!(end && !of(&[steady(170, CLOSED)]).report.end.reached);
}

#[test]
fn waiting_is_no_growth_and_no_progress() {
    // It waits for 200 s at 900, while used goes up and down.
    let mut lines: Vec<String> = steady(91, "").lines().map(str::to_owned).collect();
    for t in 91..291 {
        let used = 550.0 + shake(f64::from(t) * 10.0) * 3.0;
        lines.push(format!(
            r#"{{"t":{t},"values":{{"loaded":900,"used":{used},"tiles":{used}}}}}"#
        ));
    }
    near(of(&[lines.join("\n")]).report.end.likely, 1800.0, 60.0);
}

#[test]
fn a_run_with_one_sample_has_no_rates() {
    let forecast = of(&[steady(1, "")]);
    let text = forecast.text();
    assert!(
        text.contains("cannot be said") && !text.contains("NaN"),
        "{text}"
    );
    assert_eq!(part(&forecast, Some("tiles")).rate, None);
    near(part(&forecast, Some("tiles")).beginning, 100.0, 0.0);
}

#[test]
fn parts_that_are_written_rarely_are_not_larger_than_the_whole() {
    // They add up in each line that has both. The tiles rise at once between two of their lines.
    let values = |at: f64| {
        let tiles = 100.0 + 0.1 * at + if at >= 520.0 { 200.0 } else { 0.0 };
        let written = if at % 70.0 == 0.0 {
            format!(r#","tiles":{tiles}"#)
        } else {
            String::new()
        };
        format!(r#""used":{0},"index":50{written}"#, tiles + 50.0)
    };
    let forecast = of(&[text(&first(&["tiles", "index"], ""), 100, values, "")]);
    let warnings = &forecast.report.warnings;
    assert!(warnings.is_empty(), "{warnings:?}");
    near(part(&forecast, None).highest.map(|it| it.value), 0.0, 0.01);
}

#[test]
fn a_part_that_is_written_rarely_has_a_rate() {
    // The run has 100 lines, and the tiles are in 5 of them.
    let values = |at: f64| {
        let tiles = 100.0 + 0.1 * at;
        let written = if at % 240.0 == 0.0 {
            format!(r#","tiles":{tiles}"#)
        } else {
            String::new()
        };
        format!(r#""used":{0}{written}"#, tiles + 50.0 + 0.2 * at)
    };
    let forecast = of(&[text(&first(&["tiles"], ""), 100, values, "")]);
    near(part(&forecast, Some("tiles")).rate, 0.1, 0.01);
    near(part(&forecast, None).rate, 0.2, 0.01);
    let warnings = &forecast.report.warnings;
    assert!(warnings[0].contains("without a name"), "{warnings:?}");
}

#[test]
fn what_has_no_name_is_told_first_also_if_it_is_not_smooth() {
    // Half of the growth has no name.
    let values = |at: f64| {
        let jitter = [0.0, 9.0, -7.0, 3.0, -9.0, 6.0, -2.0, 8.0, -8.0, 1.0, 5.0];
        let jitter = 2.0 * jitter[(at / 10.0) as usize * 7 % 11];
        let tiles = 100.0 + 0.05 * at;
        format!(
            r#""used":{},"tiles":{tiles}"#,
            tiles + 50.0 + 0.05 * at + jitter
        )
    };
    let forecast = of(&[text(&first(&["tiles"], ""), 200, values, "")]);
    let text = forecast.text();
    let line = text
        .lines()
        .find(|line| line.starts_with("WARNING"))
        .unwrap_or("");
    assert!(
        line.contains("without a name is among the three parts that grow most"),
        "{text}"
    );
    near(part(&forecast, None).rate, 0.05, 0.01);
}

#[test]
fn two_parts_that_are_the_same_are_told() {
    let values = |at: f64| {
        let tiles = 100.0 + 0.2 * at + shake(at);
        format!(
            r#""used":{},"tiles":{tiles},"also tiles":{tiles}"#,
            3.0 * tiles
        )
    };
    let forecast = of(&[text(&first(&["tiles", "also tiles"], ""), 100, values, "")]);
    let warnings = forecast.report.warnings.join("\n");
    assert!(
        warnings.contains("also tiles and tiles always have the same values"),
        "{warnings}"
    );
}

#[test]
fn a_run_that_was_used_up_far_before_its_limit_is_told() {
    // It failed with 400 of 1,000 free.
    let forecast = of(&[steady(61, ""), steady(100, USED_UP)]);
    let warnings = forecast.report.warnings.join("\n");
    assert!(
        warnings.contains("run1.jsonl was used up 40") && warnings.contains("--used-up-at"),
        "{warnings}"
    );
    // Shortly before it is usual, as the value that failed is not written.
    let forecast = of(&[steady(61, ""), steady(180, USED_UP)]);
    assert!(
        forecast.report.warnings.is_empty(),
        "{:?}",
        forecast.report.warnings
    );
}

/// Uses 0.5 for each MiB. The largest free piece is half of what is free.
fn pieces(samples: u32, better: &str) -> String {
    let first = first(&["tiles"], "").replace(
        r#""figures":{"#,
        &format!(r#""figures":{{"largest free piece":{{"kind":"level"{better}}},"#),
    );
    let values = |at: f64| {
        let used = 100.0 + 0.5 * at + shake(at);
        format!(
            r#""used":{used},"tiles":{used},"largest free piece":{}"#,
            (1000.0 - used) / 2.0
        )
    };
    text(&first, samples, values, "")
}

fn limit(limit: &str) -> ForecastOptions {
    ForecastOptions {
        used_up_at: Some(limit.parse().unwrap()),
        ..ForecastOptions::default()
    }
}

const MORE: &str = r#","better":"more""#;

#[test]
fn the_limit_can_be_on_any_figure() {
    // 100 in one piece are 200 free, so 800 are in use at 1400.
    let mut options = limit("largest free piece 100");
    options.what_if = vec!["tiles -100".parse().unwrap()];
    let forecast = asked(&[pieces(91, MORE)], options);
    near(forecast.report.end.likely, 1400.0, 40.0);
    // How the largest piece depends on the parts is not known.
    let end = &forecast.report.what_if[0].end;
    let why = end.why.as_deref().unwrap_or("");
    assert!(
        end.likely.is_none() && why.contains("largest free piece"),
        "{why}"
    );
    near(
        asked(&[pieces(91, MORE)], limit("used 900"))
            .report
            .end
            .likely,
        1600.0,
        40.0,
    );
    near(of(&[pieces(91, MORE)]).report.end.likely, 1800.0, 40.0);
}

#[test]
fn a_limit_that_is_reached_is_no_forecast() {
    let forecast = asked(&[steady(121, "")], limit("used 500"));
    let end = &forecast.report.end;
    assert!(end.reached);
    near(end.likely, 800.0, 10.0);
    let text = forecast.text();
    assert!(
        text.contains("This is what happened, not a forecast"),
        "{text}"
    );
}

fn refused(runs: &[String], options: &ForecastOptions) -> String {
    let runs: Vec<Run> = runs.iter().map(|text| read("log.jsonl", text)).collect();
    forecast(&runs, options).err().expect("this is refused")
}

#[test]
fn what_does_not_fit_together_is_refused() {
    let run = steady(100, "");
    let none = ForecastOptions::default();
    let without =
        r#"{"ugv_run":1,"axis":"loaded"}"#.to_owned() + "\n{\"t\":0,\"values\":{\"loaded\":1}}";
    let other_unit = run.replace(
        r#""loaded":{"kind":"total","unit":"MiB"}"#,
        r#""loaded":{"kind":"total","unit":"KiB"}"#,
    );
    let no_axis = run.replace(r#""axis":"loaded","#, "");
    let what_if = ForecastOptions {
        what_if: vec!["tile -100".parse().unwrap()],
        ..ForecastOptions::default()
    };
    let cases = [
        (vec![], &none, "there is no run"),
        (
            vec![without],
            &none,
            "says nothing about a `budget`; docs/RUNS.md",
        ),
        (vec![no_axis], &none, "with --axis"),
        (
            vec![run.clone(), other_unit],
            &none,
            "`loaded` has another unit than in",
        ),
        (
            vec![run.clone()],
            &limit("free 100"),
            "there is no `free` for the limit",
        ),
        (
            vec![pieces(9, "")],
            &limit("largest free piece 9"),
            "does not say whether more or less",
        ),
        (vec![run], &what_if, "`tile` is no part of the budget"),
    ];
    for (runs, options, message) in cases {
        let error = refused(&runs, options);
        assert!(error.contains(message), "{error}");
    }
    let amount = pieces(9, MORE).replace(r#"piece":{"kind":"level""#, r#"piece":{"kind":"amount""#);
    let error = refused(&[amount], &limit("largest free piece 9"));
    assert!(
        error.contains("cannot be on `largest free piece`, which is an amount"),
        "{error}"
    );
}

#[test]
fn a_limit_and_a_change_have_one_form() {
    for text in ["free", "100", "free much", "free 1e200", "free NaN", ""] {
        let error = text.parse::<Limit>().unwrap_err();
        assert_eq!(error, "write it like this: NAME 100", "{text}");
    }
    // Without a sign, it is not clear what is meant.
    for text in [
        "tiles",
        "tiles 200",
        "tiles -50%",
        "tiles growth 50%",
        "-200",
        "tiles -NaN",
        "",
    ] {
        let error = text.parse::<Change>().unwrap_err();
        assert!(error.contains("'NAME growth -50%'"), "{text}: {error}");
    }
    for text in [
        "tiles -200",
        "without a name growth -50%",
        "small tiles +10.5",
    ] {
        assert_eq!(text.parse::<Change>().unwrap().to_string(), text);
    }
}

#[test]
fn each_slip_in_the_first_line_is_named() {
    let level = r#"{"kind":"level","unit":"MiB"}"#;
    let with = |budget: &str, figures: &str| {
        format!(r#"{{"ugv_run":1,"budget":{budget},"figures":{{"used":{level}{figures}}}}}"#)
    };
    let whole = r#"{"used":"used","whole":9}"#;
    let cases = [
        (with(r#"{"whole":9}"#, ""), "needs either `used` or `free`"),
        (
            with(r#"{"used":"a","free":"b","whole":9}"#, ""),
            "needs either `used` or `free`",
        ),
        (with(r#"{"used":"used"}"#, ""), "missing field `whole`"),
        (
            with(r#"{"used":"used","whole":0}"#, ""),
            "has to be more than 0",
        ),
        (
            with(r#"{"used":"used","whole":9,"size":9}"#, ""),
            "unknown field `size`",
        ),
        (
            with(r#"{"used":"used","whole":9,"used_up_at":"free"}"#, ""),
            "`used_up_at`: write it like",
        ),
        (
            with(whole, r#","budget":{}"#),
            "`budget` is the budget itself",
        ),
        (
            with(r#"{"used":"sum","whole":9}"#, r#","sum":{"kind":"total"}"#),
            "`sum` counts the budget, so it has to be a level",
        ),
        (
            with(
                r#"{"used":"used","whole":"sum"}"#,
                r#","sum":{"kind":"total"}"#,
            ),
            "`sum` counts the budget, so it has to be a level",
        ),
        (
            with(whole, r#","a":{"part_of":"budget","unit":"KiB"}"#),
            "`a` is in KiB, but `used` in MiB",
        ),
        (
            with(whole, r#","a":{"part_of":"budget","kind":"amount"}"#),
            "`a` is an amount, and a part",
        ),
        (
            with(whole, r#","a":{"part_of":"b"}"#),
            "`a` is a part of `b`, which is no part of the budget",
        ),
        (
            with(whole, r#","a":{"part_of":"b"},"b":{"part_of":"a"}"#),
            "is a part of itself",
        ),
        (
            with(r#"{"used":"a","whole":9}"#, r#","a":{"part_of":"budget"}"#),
            "cannot be a part of it",
        ),
        (
            r#"{"ugv_run":1,"figures":{"a":{"part_of":"budget"}}}"#.to_owned(),
            "`a` has `part_of`, but there is no `budget`",
        ),
    ];
    for (first, message) in cases {
        let text = first + "\n{\"t\":0,\"values\":{\"used\":1}}";
        let error = Run::read("log.jsonl", text.as_bytes(), None).unwrap_err();
        assert!(
            error.starts_with("line 1: ") && error.contains(message),
            "{error}"
        );
    }
}

#[test]
fn the_new_keys_of_a_line_belong_to_a_time_and_an_end() {
    let first = first(&[], "");
    for (line, message) in [
        (
            r#"{"t":1,"used_up":true}"#,
            "`used_up` belongs next to `end`",
        ),
        (
            r#"{"t":1,"mark":"a","used_up":true}"#,
            "`used_up` belongs next to `end`",
        ),
        (r#"{"saves":true}"#, "`t` is missing"),
        (r#"{"t":1,"saves":1}"#, "expected a boolean"),
        (
            r#"{"t":1,"budget":{"used":"used","whole":1}}"#,
            "belongs into the first line",
        ),
    ] {
        let text = format!("{first}\n{line}\n{{\"t\":2,\"values\":{{\"used\":1}}}}");
        let error = Run::read("log.jsonl", text.as_bytes(), None).unwrap_err();
        assert!(
            error.starts_with("line 2: ") && error.contains(message),
            "{error}"
        );
    }
}

#[test]
fn a_comparison_does_not_care_about_the_budget() {
    let with = [
        saving(150, true),
        saving(180, true) + "\n" + r#"{"t":181,"end":"it failed","used_up":true}"#,
    ];
    let without = with.each_ref().map(|text| {
        text.replace(r#""budget":{"used":"used","whole":1000},"#, "")
            .replace(r#","part_of":"budget""#, "")
            .replace(r#","saves":true"#, "")
            .replace(r#","used_up":true"#, "")
    });
    assert!(
        without
            .iter()
            .all(|text| !text.contains("budget") && !text.contains("saves"))
    );
    let [new, old] = [with, without].map(|texts| {
        let [a, b] = texts.map(|text| read("log.jsonl", &text));
        let comparison = compare(&a, &b, [&[], &[]], None).unwrap();
        let json = serde_json::to_string(&comparison.report).unwrap();
        (comparison.text(), comparison.page(""), json)
    });
    assert!(new == old, "{}\n{}", new.0, old.0);
}
