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

#[track_caller]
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
    let forecast = of(&[saving(200, true)]);
    let warnings = forecast.report.warnings.join("\n");
    assert!(warnings.contains("saves"), "{warnings}");
    let from = forecast.report.saving.as_ref().map(|saving| saving.from);
    near(from, 1395.0, 5.0);
    // Nobody knows how long it can do so.
    assert_eq!(forecast.report.end.to, None);
    // The flat part is not taken for normal growth.
    near(part(&forecast, Some("tiles")).rate, 0.5, 0.05);
    near(part(&forecast, Some("index")).rate, 0.05, 0.01);
}

#[test]
fn that_a_program_saves_is_not_guessed() {
    // The same without a mark: the tiles took 700 in 1,990, and nothing is left out.
    let forecast = of(&[saving(200, false)]);
    assert!(forecast.report.saving.is_none());
    assert!(forecast.report.end.to.is_some());
    near(part(&forecast, Some("tiles")).rate, 0.352, 0.01);
    assert!(hints(&forecast) <= 1, "{:?}", forecast.report.warnings);
}

/// How often the report says that the program could be saving. It says nothing else about it.
fn hints(forecast: &Forecast) -> usize {
    let warnings = forecast.report.warnings.iter();
    let about: Vec<&String> = warnings.filter(|it| it.contains("save")).collect();
    for hint in &about {
        assert!(
            hint.starts_with("It grows more slowly since ")
                && hint.ends_with(". If it saves there, mark it with `saves`."),
            "{hint}"
        );
    }
    about.len()
}

/// The first scene takes `scene` for each MiB until 100, so 620 of 1,000 with 6.2. After that, 0.1
/// more for each MiB is in use, while tiles take the place of what is in the cache. With 6.2, it is
/// used up at 1800, and with 0.1 less, 100 later.
fn large_beginning(scene: f64, samples: u32, last: &str) -> String {
    let values = |at: f64| {
        let scene = scene * at.min(100.0);
        let (tiles, cache) = (0.2 * at + shake(at), 200.0 - 0.1 * at);
        let used = scene + tiles + cache;
        format!(r#""used":{used},"scene":{scene},"tiles":{tiles},"cache":{cache}"#)
    };
    let first = first(&["scene", "tiles", "cache"], "");
    text(&first, samples, values, last)
}

#[test]
fn a_program_that_takes_most_at_the_beginning_does_not_save() {
    let now = large_beginning(6.2, 101, "");
    let plain = of(std::slice::from_ref(&now));
    assert!(plain.report.saving.is_none());
    near(plain.report.together.rate, 0.1, 0.01);
    near(plain.report.end.likely, 1800.0, 60.0);
    assert!(hints(&plain) <= 1);

    // The file knows better, so there is no hint, and all numbers are the same.
    let line = "{\"t\":60,\"saves\":false}\n";
    let told = of(&[before(&now, 60, line)]);
    assert_eq!(hints(&told), 0, "{:?}", told.report.warnings);
    let numbers = |forecast: &Forecast| {
        let report = &forecast.report;
        serde_json::to_string(&(&report.parts, &report.together, &report.end)).unwrap()
    };
    assert_eq!(numbers(&plain), numbers(&told));

    // With earlier runs, the beginning is nothing unusual, and there is an upper end.
    let earlier = [
        large_beginning(6.3, 171, USED_UP),
        large_beginning(6.0, 201, USED_UP),
    ];
    let end = of(&[&[now], &earlier[..]].concat()).report.end;
    near(end.likely, 1800.0, 60.0);
    assert!(end.to.is_some_and(|to| to >= 1800.0), "{end:?}");
}

/// Puts a line before the sample at this time.
fn before(text: &str, t: u32, line: &str) -> String {
    let at = text.find(&format!("{{\"t\":{t},")).unwrap();
    [&text[..at], line, &text[at..]].concat()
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

/// One MiB is used for each MiB that is loaded. All of `whole` is used up at `whole`.
fn all_of(whole: u32, samples: u32, last: &str) -> String {
    let first = first(&["tiles"], "").replace("1000", &whole.to_string());
    text(
        &first,
        samples,
        |at| format!(r#""used":{at},"tiles":{at}"#),
        last,
    )
}

/// The same if the file counts what is free, and the limit is 100 of it.
fn free_of(whole: u32, samples: u32, last: &str) -> String {
    let first = first(&["tiles"], "")
        .replace(
            r#""used":"used","whole":1000"#,
            &format!(r#""free":"free","whole":{whole},"used_up_at":"free 100""#),
        )
        .replace(r#""used":{"#, r#""free":{"#);
    let values = |at: f64| format!(r#""free":{},"tiles":{at}"#, f64::from(whole) - at);
    text(&first, samples, values, last)
}

/// The same if the size of the budget is a figure.
fn sized(whole: u32, samples: u32, last: &str) -> String {
    let first = first(&["tiles"], "")
        .replace("1000", r#""size""#)
        .replace(r#""used":{"#, r#""size":{"unit":"MiB"},"used":{"#);
    let values = |at: f64| format!(r#""used":{at},"tiles":{at},"size":{whole}"#);
    text(&first, samples, values, last)
}

/// The size of the budget of an earlier run, if the report says that it is another one.
fn other_budget(forecast: &Forecast, run: usize) -> Option<f64> {
    let run = serde_json::to_value(&forecast.report.runs[run]).unwrap();
    let size = run
        .get("other_budget")
        .expect("the report has `other_budget`");
    size.as_f64()
}

fn says_that_budgets_differ(forecast: &Forecast) -> bool {
    let mut warnings = forecast.report.warnings.iter();
    warnings.any(|it| it.contains("run1.jsonl") && it.contains("budget"))
}

#[test]
fn an_earlier_run_with_a_smaller_budget_lasted_at_least_that_long() {
    // It is known up to 4000. The earlier run had 8000, and never came to what is the limit here.
    let cases = [
        (
            all_of(16_000, 401, ""),
            all_of(8000, 801, USED_UP),
            16_000.0,
        ),
        (
            free_of(16_000, 401, ""),
            free_of(8000, 791, USED_UP),
            15_900.0,
        ),
        (sized(16_000, 401, ""), sized(8000, 801, USED_UP), 16_000.0),
    ];
    for (now, earlier, truth) in cases {
        let forecast = of(&[now, earlier]);
        near(forecast.report.end.likely, truth, 100.0);
        assert_eq!(forecast.report.runs[1].used_up, None);
        assert!(
            says_that_budgets_differ(&forecast),
            "{:?}",
            forecast.report.warnings
        );
        assert_eq!(other_budget(&forecast, 1), Some(8000.0));
    }
}

#[test]
fn an_earlier_run_with_a_larger_budget_ended_where_it_passed_the_limit_of_this_one() {
    let cases = [
        (all_of(8000, 401, ""), all_of(16_000, 1601, USED_UP), 8000.0),
        (
            free_of(8000, 401, ""),
            free_of(16_000, 1591, USED_UP),
            7900.0,
        ),
        (sized(8000, 401, ""), sized(16_000, 1601, USED_UP), 8000.0),
        // How it ended does not matter then.
        (all_of(8000, 401, ""), all_of(16_000, 1001, CLOSED), 8000.0),
    ];
    for (now, earlier, truth) in cases {
        let forecast = of(&[now, earlier]);
        near(forecast.report.end.likely, truth, 50.0);
        near(forecast.report.runs[1].used_up, truth, 10.0);
        assert!(
            says_that_budgets_differ(&forecast),
            "{:?}",
            forecast.report.warnings
        );
        assert_eq!(other_budget(&forecast, 1), Some(16_000.0));
    }
}

#[test]
fn with_another_budget_the_end_of_a_limit_on_another_figure_is_not_used() {
    // The largest free piece is half of what is free. 100 of it are left when 200 are free.
    let run = |whole: u32, samples: u32, last: &str| {
        let first = first(&["tiles"], "")
            .replace("1000", &format!(r#"{whole},"used_up_at":"piece 100""#))
            .replace(
                r#""used":{"#,
                r#""piece":{"kind":"level","better":"more"},"used":{"#,
            );
        let values = |at: f64| {
            let piece = (f64::from(whole) - at) / 2.0;
            format!(r#""used":{at},"tiles":{at},"piece":{piece}"#)
        };
        text(&first, samples, values, last)
    };
    let forecast = of(&[run(16_000, 401, ""), run(8000, 781, USED_UP)]);
    near(forecast.report.end.likely, 15_800.0, 100.0);
    assert_eq!(forecast.report.runs[1].used_up, None);
    assert!(says_that_budgets_differ(&forecast));
    assert_eq!(other_budget(&forecast, 1), Some(8000.0));
}

#[test]
fn a_budget_that_changes_in_all_runs_is_no_other_budget() {
    // 200 of 1,000 go to something else at 700. This run has not got there.
    let run = |samples: u32, last: &str| {
        let text = sized(1000, samples, last);
        let changed = text.split_inclusive('\n').enumerate().map(|(i, line)| {
            // The first sample, at 0, is in line 1.
            if i > 70 {
                line.replace(r#""size":1000"#, r#""size":800"#)
            } else {
                line.to_owned()
            }
        });
        changed.collect::<String>()
    };
    let forecast = of(&[run(51, ""), run(81, USED_UP)]);
    assert!(!says_that_budgets_differ(&forecast));
    near(forecast.report.runs[1].used_up, 800.0, 0.0);
    assert_eq!(other_budget(&forecast, 1), None);
}

#[test]
fn what_was_taken_at_once_does_not_grow_at_the_end_of_what_is_known() {
    // One of the 40 steps is 25 wide, and 10 are taken in it. At 1000, 20 of 4,520 are left.
    let first = first(&["tiles"], "").replace("1000", "4520");
    for scene in [500.0, 980.0, 990.0] {
        let values = |at: f64| {
            let once = if at >= scene { 4000.0 } else { 0.0 };
            let used = 100.0 + 0.4 * at + once + 0.1 * shake(at);
            format!(r#""used":{used},"tiles":{used}"#)
        };
        let end = of(&[text(&first, 101, values, "")]).report.end;
        assert!(
            end.likely
                .is_some_and(|likely| (likely - 1050.0).abs() < 5.0),
            "taken at {scene}: {end:?}"
        );
    }
}

/// Like `steady`, but all 1,000 are in use for a moment at 1200.
fn peak(samples: u32, last: &str) -> String {
    let used = |at: f64| {
        let used = if at == 1200.0 {
            1000.0
        } else {
            100.0 + 0.5 * at + shake(at)
        };
        format!(r#""used":{used},"tiles":{used}"#)
    };
    text(&first(&["tiles"], ""), samples, used, last)
}

fn says_that_the_file_knows_better(forecast: &Forecast, file: &str) -> bool {
    let mut warnings = forecast.report.warnings.iter();
    warnings.any(|it| it.contains(file) && it.contains("limit"))
}

#[test]
fn a_run_that_says_that_it_was_not_used_up_was_not() {
    let options = ForecastOptions {
        what_if: vec!["tiles -100".parse().unwrap()],
        ..ForecastOptions::default()
    };
    let forecast = asked(&[peak(151, CLOSED)], options);
    let end = &forecast.report.end;
    assert!(!end.reached, "{end:?}");
    near(end.likely, 1800.0, 40.0);
    near(forecast.report.what_if[0].end.likely, 2000.0, 60.0);
    assert_eq!(forecast.report.runs[0].used_up, None);
    assert!(
        says_that_the_file_knows_better(&forecast, "run0.jsonl"),
        "{:?}",
        forecast.report.warnings
    );

    // An earlier run is no end at 1200 either.
    let forecast = of(&[steady(91, ""), peak(151, CLOSED)]);
    near(forecast.report.end.likely, 1800.0, 60.0);
    assert_eq!(forecast.report.runs[1].used_up, None);
    assert!(says_that_the_file_knows_better(&forecast, "run1.jsonl"));

    // Here it stays above the limit, so nobody knows where the real one is.
    let over = |at: f64| format!(r#""used":{0},"tiles":{0}"#, 100.0 + 0.75 * at);
    let forecast = of(&[text(&first(&["tiles"], ""), 151, over, CLOSED)]);
    let end = &forecast.report.end;
    assert!(
        !end.reached && end.likely.is_none() && end.why.is_some(),
        "{end:?}"
    );
}

#[test]
fn a_run_that_says_that_it_was_used_up_was_used_up_at_its_end() {
    let forecast = of(&[peak(161, USED_UP)]);
    assert!(forecast.report.end.reached);
    near(forecast.report.end.likely, 1600.0, 0.0);
    near(forecast.report.runs[0].used_up, 1600.0, 0.0);
    let forecast = of(&[steady(91, ""), peak(161, USED_UP)]);
    near(forecast.report.runs[1].used_up, 1600.0, 0.0);
    // Without `used_up`, all that is known is the limit.
    let forecast = of(&[peak(161, r#""end":"it is over""#)]);
    assert!(forecast.report.end.reached);
    near(forecast.report.end.likely, 1200.0, 0.0);
}

/// What is in use is known up to 500, and after that only the progress, up to `reached`. It uses
/// 0.8 of 660 for each MiB, so a straight line ends at 700.
fn known_up_to_500(noise: f64, reached: f64) -> String {
    let first = first(&["tiles"], "").replace("1000", "660");
    let used = |at: f64| {
        let used = 100.0 + 0.8 * at + noise * shake(at);
        format!(r#""used":{used},"tiles":{used}"#)
    };
    let mut text = text(&first, 51, used, "");
    for (t, loaded) in [(51, f64::midpoint(500.0, reached)), (52, reached)] {
        text += &format!("\n{{\"t\":{t},\"values\":{{\"loaded\":{loaded}}}}}");
    }
    text
}

#[test]
fn an_end_is_never_before_what_was_already_reached() {
    let forecast = of(&[known_up_to_500(0.1, 1000.0)]);
    let end = &forecast.report.end;
    assert!(end.why.is_some() && !end.reached, "{end:?}");
    assert_eq!((end.likely, end.from, end.to), (None, None, None));
    assert!(
        forecast.text().contains("cannot be said"),
        "{}",
        forecast.text()
    );

    // Here the interval is wide, and only a part of it was passed.
    let end = of(&[known_up_to_500(20.0, 501.0)]).report.end;
    let (from, likely, to) = (end.from.unwrap(), end.likely.unwrap(), end.to.unwrap());
    for reached in [f64::midpoint(from, likely), f64::midpoint(likely, to)] {
        let end = of(&[known_up_to_500(20.0, reached)]).report.end;
        // What is in the file has a few digits less.
        let not_before = |at: Option<f64>| at.is_some_and(|at| at >= reached - 1e-6);
        assert!(
            not_before(end.from) && not_before(end.likely),
            "{reached}: {end:?}"
        );
        near(end.to, to, 1e-6);
        assert!(end.likely <= end.to && end.why.is_none(), "{end:?}");
    }
}

#[test]
fn parts_that_are_known_in_a_piece_of_the_run_do_not_replace_the_whole() {
    // It uses 0.8 up to 300, where the tiles are known, and 0.4 from there to 1000. These are 520,
    // and with the 100 of the beginning, 380 are left for 731.
    let values = |at: f64| {
        let used = 100.0 + 0.8 * at.min(300.0) + 0.4 * (at - 300.0).max(0.0);
        let tiles = if at <= 300.0 {
            (used - 20.0).to_string()
        } else {
            "null".to_owned()
        };
        format!(r#""used":{used},"tiles":{tiles}"#)
    };
    let forecast = of(&[text(&first(&["tiles"], ""), 101, values, "")]);
    let together = &forecast.report.together;
    near(together.rate, 0.52, 0.01);
    near(together.once, 100.0, 10.0);
    near(forecast.report.end.likely, 1731.0, 25.0);
}

/// Says in the first line that a part is inside of another one.
fn inside(first: &str, part: &str, of: &str) -> String {
    let about = |of: &str| format!(r#""{part}":{{"kind":"level","unit":"MiB","part_of":"{of}"}}"#);
    let inside = first.replace(&about("budget"), &about(of));
    assert_ne!(inside, first);
    inside
}

#[test]
fn a_what_if_with_a_part_and_a_part_of_it_cannot_be_said() {
    // Tiles are 60 and grow by 0.4, and half of both is streamed. Half of that is small. The index
    // is 40 and grows by 0.1.
    let head = first(&["tiles", "streamed", "small", "index"], "");
    let head = inside(&inside(&head, "streamed", "tiles"), "small", "streamed");
    let values = |at: f64| {
        let tiles = 60.0 + 0.4 * at + shake(at);
        let index = 40.0 + 0.1 * at;
        format!(
            r#""used":{},"tiles":{tiles},"streamed":{},"small":{},"index":{index}"#,
            tiles + index,
            tiles / 2.0,
            tiles / 4.0
        )
    };
    let run = text(&head, 101, values, "");
    let ends = |changes: [&str; 2]| {
        let options = ForecastOptions {
            what_if: changes.map(|change| change.parse().unwrap()).to_vec(),
            ..ForecastOptions::default()
        };
        let rows = asked(std::slice::from_ref(&run), options).report.what_if;
        assert_eq!(rows.len(), 3);
        rows
    };
    for (changes, alone) in [
        (["tiles -50", "streamed -20"], [1900.0, 1840.0]),
        (["small -10", "tiles -50"], [1820.0, 1900.0]),
        // 0.4 for each MiB are left, or 0.3, and 1000 or 1050 less 100 are free at the beginning.
        (
            ["streamed growth -50%", "tiles growth -50%"],
            [2250.0, 3000.0],
        ),
    ] {
        let rows = ends(changes);
        near(rows[0].end.likely, alone[0], 0.03 * alone[0]);
        near(rows[1].end.likely, alone[1], 0.03 * alone[1]);
        let end = &rows[2].end;
        assert!(
            end.why.is_some() && end.likely.is_none(),
            "{changes:?}: {end:?}"
        );
    }
    // These two are not inside each other.
    let rows = ends(["streamed -20", "index -30"]);
    near(rows[2].end.likely, 1900.0, 40.0);
}

#[test]
fn a_what_if_takes_no_growth_away_that_the_program_saved() {
    // It takes 0.5 for each MiB, but nothing while it saves. So 400 are in use at 1000, 300 of them
    // have grown, and it is used up at 2200. With half of the growth, 250 are in use at 1000, and
    // the other 750 last for 3000.
    for (from, to) in [(400.0, Some(800.0)), (600.0, None)] {
        let values = |at: f64| {
            let grown = at.min(from) + (at - to.unwrap_or(1e9)).max(0.0);
            format!(r#""used":{0},"tiles":{0}"#, 100.0 + 0.5 * grown)
        };
        let mut run = text(&first(&["tiles"], ""), 101, values, "");
        let t = |at: f64| (at / 10.0) as u32;
        run = before(
            &run,
            t(from),
            &format!("{{\"t\":{},\"saves\":true}}\n", t(from)),
        );
        if let Some(to) = to {
            run = before(
                &run,
                t(to),
                &format!("{{\"t\":{},\"saves\":false}}\n", t(to)),
            );
        }
        let options = ForecastOptions {
            what_if: vec!["tiles growth -50%".parse().unwrap()],
            ..ForecastOptions::default()
        };
        let forecast = asked(&[run], options);
        near(forecast.report.end.likely, 2200.0, 40.0);
        near(forecast.report.what_if[0].end.likely, 4000.0, 80.0);
    }
}

#[test]
fn a_missing_value_of_a_part_is_a_gap_in_what_has_no_name() {
    // The tiles are not known from 300 to 600. In that time, 100 more have no name. It is not known
    // where, so it is no growth. `known_for` would allow a line from 290 to 600.
    let run = |unknown: &str| {
        let first = first(&["tiles"], r#","known_for":1000"#);
        let values = |at: f64| {
            let (tiles, more) = (100.0 + 0.3 * at, if at < 450.0 { 20.0 } else { 120.0 });
            let tiles = if (300.0..600.0).contains(&at) {
                unknown.to_owned()
            } else {
                format!(r#","tiles":{tiles}"#)
            };
            format!(r#""used":{}{tiles}"#, 100.0 + 0.3 * at + more)
        };
        text(&first, 101, values, "")
    };
    let alone = "{\"t\":30,\"values\":{\"tiles\":null}}\n";
    for (what, text) in [
        ("in each line", run(r#","tiles":null"#)),
        ("in a line of its own", before(&run(""), 30, alone)),
    ] {
        let rate = part(&of(&[text]), None).rate;
        assert!(
            rate.is_some_and(|rate| rate.abs() < 0.01),
            "{what}: {rate:?}"
        );
    }
}

#[test]
fn one_line_with_all_figures_does_not_hide_the_others() {
    // What is in use and the tiles are written in turn, but for one line in the middle.
    let run = |tiles: fn(f64) -> f64| {
        let values = |at: f64| {
            let used = format!(r#""used":{}"#, 100.0 + 0.5 * at);
            let tiles = format!(r#""tiles":{}"#, tiles(at));
            match (at / 10.0) as u32 {
                50 => format!("{used},{tiles}"),
                t if t % 2 == 0 => used,
                _ => tiles,
            }
        };
        of(&[text(&first(&["tiles"], ""), 101, values, "")])
    };
    let forecast = run(|at| 50.0 + 0.3 * at);
    near(part(&forecast, None).rate, 0.2, 0.01);
    let forecast = run(|at| {
        let more = if (200.0..400.0).contains(&at) {
            30.0
        } else {
            -30.0
        };
        100.0 + 0.5 * at + more
    });
    let warnings = &forecast.report.warnings;
    assert!(
        warnings.iter().any(|it| it.contains("larger than it")),
        "{warnings:?}"
    );
}

#[test]
fn lines_of_two_threads_that_come_late_all_count() {
    // Each line is complete. Those of the second thread are half a second late. 20 have no name,
    // but 120 in a single line.
    let run = |peak: u32| {
        let mut lines = vec![first(&["tiles"], "")];
        for i in 0..1000 {
            let t = 0.1 * f64::from(i) + if i % 2 == 0 { 1.0 } else { 0.45 };
            let tiles = 100.0 + 5.0 * t;
            let used = tiles + if i == peak { 120.0 } else { 20.0 };
            lines.push(format!(
                r#"{{"t":{t:.2},"values":{{"loaded":{:.1},"used":{used},"tiles":{tiles}}}}}"#,
                10.0 * t
            ));
        }
        lines.join("\n")
    };
    let missed: Vec<u32> = (90..990)
        .step_by(37)
        .filter(|peak| {
            let highest = part(&of(&[run(*peak)]), None).highest;
            highest.is_none_or(|highest| (highest.value - 120.0).abs() > 1e-6)
        })
        .collect();
    assert!(missed.is_empty(), "not found: {missed:?}");
}

#[test]
fn earlier_runs_that_share_too_little_are_not_used_and_that_is_said() {
    // The earlier one was only written from 900 on, so they share 4 of 40 steps.
    let used = |at: f64| format!(r#""used":{0},"tiles":{0}"#, 100.0 + 0.36 * at);
    let whole = text(&first(&["tiles"], ""), 251, used, USED_UP);
    let from = whole.find("{\"t\":90,").unwrap();
    let (first, _) = whole.split_once('\n').unwrap();
    let late = [first, "\n", &whole[from..]].concat();
    let forecast = of(&[steady(101, ""), late]);
    let text = forecast.text();
    assert!(!text.contains("Earlier runs show what comes"), "{text}");
    let mut warnings = forecast.report.warnings.iter();
    assert!(
        warnings.any(|it| it.contains("run1.jsonl") && it.contains("not used")),
        "{text}"
    );
    near(forecast.report.end.line_from, 1000.0, 0.0);
    near(forecast.report.end.likely, 1800.0, 40.0);
}

#[test]
fn the_budget_is_no_name_for_a_figure_that_is_only_in_the_samples() {
    let line = r#"{"t":0,"values":{"loaded":0,"used":1,"budget":5}}"#;
    let with = format!("{}\n{line}", first(&[], ""));
    let error = Run::read("log.jsonl", with.as_bytes(), None).unwrap_err();
    assert!(
        error.starts_with("line 2: ") && error.contains("`budget`"),
        "{error}"
    );
    // Without the key, it is a name like any other.
    read("log.jsonl", &format!("{{\"ugv_run\":1}}\n{line}"));
}

#[test]
fn a_size_that_was_written_once_is_not_called_a_missing_progress() {
    let run = sized(1000, 101, "");
    let (first, others) = run.split_once(r#","size":1000"#).unwrap();
    let once = [
        first,
        r#","size":1000"#,
        &others.replace(r#","size":1000"#, ""),
    ]
    .concat();
    let end = of(&[once]).report.end;
    let why = end.why.unwrap_or_default();
    assert!(
        why.contains("budget") && why.contains("only one place") && !why.contains("never changes"),
        "{why}"
    );
}

#[test]
fn a_part_that_is_all_of_its_whole_is_not_counted_twice() {
    // Tiles are all streamed, and all that is streamed is small. The copy is in the tiles, too.
    let head = first(&["tiles", "streamed", "small", "copy"], "");
    let head = inside(&inside(&head, "streamed", "tiles"), "small", "streamed");
    let run = |head: &str, copy: f64| {
        let values = |at: f64| {
            let small = 100.0 + 0.2 * at + shake(at);
            let (used, copy) = (2.0 * small, copy * small);
            format!(
                r#""used":{used},"tiles":{small},"streamed":{small},"small":{small},"copy":{copy}"#
            )
        };
        of(&[text(head, 101, values, "")])
            .report
            .warnings
            .join("\n")
    };
    let warnings = run(&head, 0.5);
    assert!(!warnings.contains("the same values"), "{warnings}");
    let warnings = run(&head, 1.0);
    assert!(
        warnings.contains("copy and small always have the same values"),
        "{warnings}"
    );
}

/// The same run with a budget of another size.
fn with_budget(run: &str, whole: u32) -> String {
    let other = run.replace(r#""whole":1000"#, &format!(r#""whole":{whole}"#));
    assert!(whole == 1000 || other != run);
    other
}

/// The same run, but the figure for the size of its budget changes at this sample.
fn resized(run: &str, t: usize, from: u32, to: u32) -> String {
    let (from, to) = (format!(r#""size":{from}"#), format!(r#""size":{to}"#));
    // The first sample, at 0, is in line 1.
    let lines = run.split_inclusive('\n').enumerate().map(|(i, line)| {
        if i > t {
            line.replace(&from, &to)
        } else {
            line.to_owned()
        }
    });
    lines.collect()
}

/// How far before the limit a run was used up, if the report warns about it.
fn told_before_limit(forecast: &Forecast, file: &str) -> Option<f64> {
    let start = format!("{file} was used up ");
    let mut warnings = forecast.report.warnings.iter();
    warnings.find_map(|it| {
        let (much, _) = it.strip_prefix(&start)?.split_once(" before the limit")?;
        much.parse().ok()
    })
}

#[test]
fn the_limit_that_is_asked_about_comes_before_what_an_earlier_run_says() {
    // It passed 750 at 1300 and went on to 1800, where it was used up.
    let runs = [steady(91, ""), steady(181, USED_UP)];
    let forecast = asked(&runs, limit("used 750"));
    near(forecast.report.runs[1].used_up, 1300.0, 10.0);
    near(forecast.report.end.likely, 1300.0, 15.0);
    assert_eq!(told_before_limit(&forecast, "run1.jsonl"), None);
}

#[test]
fn a_run_that_was_used_up_with_a_larger_budget_would_have_been_used_up_here_too() {
    // It was used up at 1600, with 900 in use. This run is known up to 900 and points to 1800. So
    // it counts for 9 of 16, and the end is at 1600 + 200 * 9 / 16.
    for (whole, left) in [(1000, 100.0), (1001, 101.0), (1100, 200.0)] {
        let earlier = with_budget(&steady(161, USED_UP), whole);
        let forecast = of(&[steady(91, ""), earlier]);
        near(forecast.report.runs[1].used_up, 1600.0, 0.0);
        near(forecast.report.end.likely, 1712.5, 10.0);
        // Its own limit is what it was far away from.
        near(told_before_limit(&forecast, "run1.jsonl"), left, 1.5);
    }
}

#[test]
fn a_run_that_went_on_with_no_larger_budget_was_not_used_up() {
    // It had 1,000 in use for a moment at 1200, and went on to 1500.
    for whole in [1000, 990, 900] {
        let forecast = of(&[steady(91, ""), with_budget(&peak(151, CLOSED), whole)]);
        assert_eq!(forecast.report.runs[1].used_up, None, "{whole}");
        near(forecast.report.end.likely, 1800.0, 60.0);
    }
}

#[test]
fn a_run_that_went_on_only_because_its_budget_was_larger_is_an_end() {
    // It had 1,000 in use for a moment at 1200. With the budget of this run, that was the end.
    for last in [USED_UP, CLOSED] {
        let forecast = of(&[steady(91, ""), with_budget(&peak(161, last), 1100)]);
        near(forecast.report.runs[1].used_up, 1200.0, 0.0);
        assert_eq!(other_budget(&forecast, 1), Some(1100.0));
    }
}

#[test]
fn sizes_that_differ_by_less_than_1_of_100_are_the_same_budget() {
    // With the same budget, `used_up` says where it ended. A larger one ended at 1200, where it
    // reached the limit of this run, and a smaller one only lasted at least that long.
    let (above, below) = (peak(161, USED_UP), steady(178, USED_UP));
    for (earlier, whole, same, used_up) in [
        (&above, 1009, true, Some(1600.0)),
        (&above, 1015, false, Some(1200.0)),
        (&below, 991, true, Some(1770.0)),
        (&below, 985, false, None),
    ] {
        let forecast = of(&[steady(91, ""), with_budget(earlier, whole)]);
        assert_eq!(forecast.report.runs[1].used_up, used_up, "{whole}");
        let other = (!same).then_some(f64::from(whole));
        assert_eq!(other_budget(&forecast, 1), other);
        assert_eq!(says_that_budgets_differ(&forecast), !same, "{whole}");
    }
}

#[test]
fn the_budget_of_this_run_is_what_it_has_at_the_end() {
    // It had 8,000 up to 1990, and has 16,000 now. The earlier run always had 8,000.
    let now = resized(&sized(8000, 401, ""), 200, 8000, 16_000);
    for earlier in [all_of(8000, 801, USED_UP), sized(8000, 801, USED_UP)] {
        let forecast = of(&[now.clone(), earlier]);
        near(forecast.report.end.likely, 16_000.0, 100.0);
        assert_eq!(forecast.report.runs[1].used_up, None);
        assert_eq!(other_budget(&forecast, 1), Some(8000.0));
        // The sizes that are named are those that were compared.
        let warnings = forecast.report.warnings.join("\n");
        assert!(
            warnings.contains("run1.jsonl had a budget of 8000, and this run has 16000."),
            "{warnings}"
        );
    }
    // Here it lost 200 of 1,000 at 700, and the earlier run did not.
    let now = resized(&sized(1000, 76, ""), 70, 1000, 800);
    let forecast = of(&[now, sized(1000, 101, USED_UP)]);
    near(forecast.report.end.likely, 800.0, 5.0);
    near(forecast.report.runs[1].used_up, 800.0, 0.0);
    assert_eq!(other_budget(&forecast, 1), Some(1000.0));
}

#[test]
fn a_budget_that_has_changed_in_all_runs_is_no_other_budget() {
    // 200 of 1,000 go to something else at 700. This run is known up to 750.
    let run = |samples, last| resized(&sized(1000, samples, last), 70, 1000, 800);
    let forecast = of(&[run(76, ""), run(81, USED_UP)]);
    assert!(!says_that_budgets_differ(&forecast));
    assert_eq!(other_budget(&forecast, 1), None);
    near(forecast.report.runs[1].used_up, 800.0, 0.0);
    near(forecast.report.end.likely, 800.0, 5.0);
}

/// One MiB is used for each MiB up to `from`. Then it saves and uses a quarter of that, until all
/// of `whole` is used up.
fn saved_from(from: u32, whole: u32) -> String {
    let start = f64::from(from);
    let values = |at: f64| {
        let used = at.min(start) + 0.25 * (at - start).max(0.0);
        format!(r#""used":{used},"tiles":{used}"#)
    };
    let end = from + 4 * (whole - from);
    let run = text(&first(&["tiles"], ""), end / 10 + 1, values, USED_UP);
    let t = from / 10;
    let run = before(&run, t, &format!("{{\"t\":{t},\"saves\":true}}\n"));
    with_budget(&run, whole)
}

#[test]
fn how_a_run_with_a_smaller_budget_saved_is_not_what_comes() {
    // This run uses 1 for each MiB, as the earlier ones did before they had to save. One of them
    // began to save where this run is already known.
    for (from, whole) in [(6000, 8000), (3000, 4000)] {
        let forecast = of(&[all_of(16_000, 401, ""), saved_from(from, whole)]);
        near(forecast.report.end.likely, 16_000.0, 100.0);
        assert_eq!(forecast.report.runs[1].used_up, None);
    }
}

#[test]
fn how_a_run_with_the_same_budget_saved_is_what_comes() {
    // 2,000 are left at 6000, and with a quarter of the rate they last for 8000 more.
    for whole in [8000, 8040] {
        let forecast = of(&[all_of(whole, 401, ""), saved_from(6000, 8000)]);
        near(forecast.report.end.likely, 14_000.0, 200.0);
        near(forecast.report.runs[1].used_up, 14_000.0, 0.0);
    }
}

#[test]
fn a_run_that_gave_something_back_after_the_limit_did_not_end_before_it() {
    // It reached the limit at 1800. 400 were given back at 1810, and there it ended.
    let run = steady(182, USED_UP);
    let given_back = run.replace(r#""used":1006,"tiles":1006"#, r#""used":606,"tiles":606"#);
    assert_ne!(given_back, run);
    for runs in [vec![given_back.clone()], vec![steady(91, ""), given_back]] {
        let forecast = of(&runs);
        let file = format!("run{}.jsonl", runs.len() - 1);
        assert_eq!(told_before_limit(&forecast, &file), None);
        near(forecast.report.runs[runs.len() - 1].used_up, 1810.0, 0.0);
    }
}

/// Whether the report says that the run grows more slowly, and since when, if it names a place.
fn slower_since(forecast: &Forecast) -> Option<Option<f64>> {
    let mut warnings = forecast.report.warnings.iter();
    let hint = warnings.find(|it| it.starts_with("It grows more slowly"))?;
    let since = hint.split_once(" since ").map(|(_, since)| {
        let number = since.split(' ').next().unwrap_or("");
        number.parse().expect("a number")
    });
    Some(since)
}

/// Uses `scene` at once in the first 50, and `before` for each MiB up to `change`. After that, it
/// uses `after`.
fn slowed(scene: f64, [before, after]: [f64; 2], change: f64, samples: u32) -> Forecast {
    let values = |at: f64| {
        let scene = scene * (at / 50.0).min(1.0);
        let grown = before * at.min(change) + after * (at - change).max(0.0);
        format!(r#""used":{0},"tiles":{0}"#, scene + grown + 0.2 * shake(at))
    };
    of(&[text(&first(&["tiles"], ""), samples, values, "")])
}

#[test]
fn the_place_since_when_it_grows_more_slowly_is_where_the_rate_changes() {
    let near_the_change = |forecast: &Forecast, change: f64| {
        let step = (forecast.report.known.1 - forecast.report.known.0) / 40.0;
        let since = slower_since(forecast).expect("there is a hint");
        assert!(
            since.is_none_or(|since| (since - change).abs() <= step),
            "{change}: {since:?}"
        );
    };
    near_the_change(&of(&[saving(200, false)]), 1400.0);
    // At the change, 200 or less are left. The limit is never reached.
    for (scene, rates, change, samples) in [
        (100.0, [0.55, 0.05], 1400.0, 200),
        (100.0, [0.5, 0.0], 1500.0, 200),
        (100.0, [0.5, 0.1], 1650.0, 200),
        (50.0, [0.3, 0.05], 2800.0, 401),
        (50.0, [0.3, 0.1], 2600.0, 351),
        (100.0, [1.0, 0.2], 750.0, 101),
        // A large first scene is no usual growth.
        (500.0, [0.3, 0.02], 1200.0, 160),
        (600.0, [0.1, 0.01], 2500.0, 351),
    ] {
        near_the_change(&slowed(scene, rates, change, samples), change);
    }
}

#[test]
fn a_run_that_became_slower_while_much_was_left_gets_no_wrong_place() {
    // It takes 0.5 for each MiB up to 1000, and 0.1 after it. 200 or less are left from 3000 on.
    let since = slower_since(&slowed(100.0, [0.5, 0.1], 1000.0, 351)).flatten();
    assert!(
        since.is_none_or(|since| (since - 1000.0).abs() <= 87.5),
        "{since:?}"
    );
    // Here the first scene takes 720 up to 100, and that is where it gets slower.
    let since = slower_since(&of(&[large_beginning(6.2, 101, "")])).flatten();
    assert!(
        since.is_none_or(|since| (since - 100.0).abs() <= 25.0),
        "{since:?}"
    );
}

#[test]
fn there_is_no_hint_if_it_does_not_grow_more_slowly_while_little_is_left() {
    // It gets slower with 700 left, and 640 are left at the end.
    let early = slowed(100.0, [0.5, 0.1], 400.0, 101);
    assert_eq!(slower_since(&early), None);
    for samples in [101, 171, 179] {
        assert_eq!(slower_since(&of(&[steady(samples, "")])), None, "{samples}");
    }
    // Neither if it gets faster, or only a little slower.
    for rates in [[0.4, 0.6], [0.5, 0.4]] {
        assert_eq!(slower_since(&slowed(100.0, rates, 1500.0, 170)), None);
    }
}

#[test]
fn what_was_taken_at_once_while_it_saves_does_not_grow() {
    // It takes 0.4 for each MiB, and nothing while it saves, but for 4,000 at once. What is left of
    // 4,520 at 1000 lasts for as long as 0.4 for each MiB takes: 60, 140 or 220.
    let first = first(&["tiles"], "").replace("1000", "4520");
    for (from, truth) in [(900.0, 1150.0), (700.0, 1350.0), (500.0, 1550.0)] {
        for scene in [980.0, 990.0] {
            let values = |at: f64| {
                let once = if at >= scene { 4000.0 } else { 0.0 };
                let used = 100.0 + 0.4 * at.min(from) + once;
                format!(r#""used":{used},"tiles":{used}"#)
            };
            let t = (from / 10.0) as u32;
            let run = text(&first, 101, values, "");
            let run = before(&run, t, &format!("{{\"t\":{t},\"saves\":true}}\n"));
            let end = of(&[run]).report.end;
            assert!(
                end.likely
                    .is_some_and(|likely| (likely - truth).abs() < 5.0),
                "saves from {from}, taken at {scene}: {truth}, {end:?}"
            );
        }
    }
}

/// The first and last place where a part is known.
fn known(part: &PartReport) -> Option<(f64, f64)> {
    let part = serde_json::to_value(part).unwrap();
    let known = part.get("known").expect("a part has `known`");
    serde_json::from_value(known.clone()).unwrap()
}

/// What is said about parts that are known only in a piece of the run.
fn known_only(forecast: &Forecast) -> Vec<String> {
    let text = forecast.text();
    let lines = text.lines().map(str::trim);
    let mut lines: Vec<String> = lines
        .filter(|line| line.starts_with("Known only"))
        .map(str::to_owned)
        .collect();
    lines.sort();
    lines
}

/// The tiles are written up to 300. It uses 0.8 there, and 0.4 from there to 1000.
fn tiles_up_to_300() -> String {
    let values = |at: f64| {
        let used = 100.0 + 0.8 * at.min(300.0) + 0.4 * (at - 300.0).max(0.0);
        let tiles = if at <= 300.0 {
            (used - 20.0).to_string()
        } else {
            "null".to_owned()
        };
        format!(r#""used":{used},"tiles":{tiles}"#)
    };
    text(&first(&["tiles"], ""), 101, values, "")
}

#[test]
fn a_part_that_is_known_in_a_piece_of_the_run_has_no_rate() {
    let options = ForecastOptions {
        what_if: vec![
            "tiles growth -10%".parse().unwrap(),
            "without a name growth -10%".parse().unwrap(),
        ],
        ..ForecastOptions::default()
    };
    let forecast = asked(&[tiles_up_to_300()], options);
    let text = forecast.text();
    for name in [Some("tiles"), None] {
        let part = part(&forecast, name);
        assert_eq!(part.rate, None, "{name:?}");
        // The last two columns: what it grows by, and how much that is until the end.
        let mut lines = text.lines().map(str::trim);
        let row = lines.find(|line| line.starts_with(part.title())).unwrap();
        let cells: Vec<&str> = row.split_whitespace().rev().take(2).collect();
        assert_eq!(cells, ["-", "-"], "{row}");
    }
    for row in &forecast.report.what_if {
        assert!(row.end.likely.is_none() && row.end.why.is_some(), "{row:?}");
    }
    assert!(
        text.lines()
            .any(|line| line.contains("tiles growth -10%") && line.contains("cannot be said")),
        "{text}"
    );
    // What is in use is known everywhere: 520 grew in 1000, and 380 are left.
    near(forecast.report.together.rate, 0.52, 0.01);
    near(forecast.report.end.likely, 1731.0, 25.0);
}

#[test]
fn a_part_with_a_short_gap_or_few_values_has_a_rate() {
    // Tiles grow by 0.3, and what has no name by 0.2.
    let gap: fn(f64) -> bool = |at| !(400.0..500.0).contains(&at);
    let few: fn(f64) -> bool = |at| at % 200.0 == 0.0;
    for (what, written) in [("a gap", gap), ("few values", few)] {
        let values = |at: f64| {
            let tiles = 100.0 + 0.3 * at;
            let used = tiles + 50.0 + 0.2 * at;
            if written(at) {
                format!(r#""used":{used},"tiles":{tiles}"#)
            } else if what == "a gap" {
                format!(r#""used":{used},"tiles":null"#)
            } else {
                format!(r#""used":{used}"#)
            }
        };
        let options = ForecastOptions {
            what_if: vec!["tiles growth -50%".parse().unwrap()],
            ..ForecastOptions::default()
        };
        let run = text(&first(&["tiles"], ""), 101, values, "");
        let forecast = asked(&[run], options);
        near(part(&forecast, Some("tiles")).rate, 0.3, 0.01);
        near(part(&forecast, None).rate, 0.2, 0.01);
        // 850 are free at the beginning, for 0.5 or 0.35 for each MiB.
        near(forecast.report.end.likely, 1700.0, 20.0);
        near(forecast.report.what_if[0].end.likely, 2428.6, 40.0);
    }
}

#[test]
fn the_report_says_from_where_to_where_a_part_is_known() {
    // Up to 300, each line has both. After that they are written in turn, so what has no name is
    // not known there.
    let values = |at: f64| {
        let used = format!(r#""used":{}"#, 150.0 + 0.5 * at);
        let tiles = format!(r#""tiles":{}"#, 100.0 + 0.3 * at);
        match (at / 10.0) as u32 {
            t if t <= 30 => format!("{used},{tiles}"),
            t if t % 2 == 0 => used,
            _ => tiles,
        }
    };
    let forecast = of(&[text(&first(&["tiles"], ""), 101, values, "")]);
    assert_eq!(known(part(&forecast, None)), Some((0.0, 300.0)));
    assert_eq!(known(part(&forecast, Some("tiles"))), Some((0.0, 990.0)));
    let nameless = "Known only from 0 MiB to 300 MiB: without a name.";
    assert_eq!(known_only(&forecast), [nameless]);
    assert_eq!(part(&forecast, None).rate, None);
    near(part(&forecast, Some("tiles")).rate, 0.3, 0.01);
    near(forecast.report.end.likely, 1700.0, 20.0);

    // Here the tiles are not known either.
    let forecast = of(&[tiles_up_to_300()]);
    let tiles = "Known only from 0 MiB to 300 MiB: tiles.";
    assert_eq!(known_only(&forecast), [tiles, nameless]);
}

#[test]
fn nothing_is_said_about_parts_that_are_known_everywhere() {
    let forecast = of(&[steady(101, "")]);
    assert!(known_only(&forecast).is_empty(), "{}", forecast.text());
    for name in [Some("tiles"), None] {
        assert_eq!(known(part(&forecast, name)), Some((0.0, 1000.0)));
    }
    // A piece is missing in the middle, but it is short.
    let mut run = steady(101, "");
    for t in [50, 51] {
        let at = f64::from(t * 10);
        let tiles = format!(r#""tiles":{}"#, 100.0 + 0.5 * at + shake(at));
        assert!(run.contains(&tiles));
        run = run.replace(&tiles, r#""tiles":null"#);
    }
    let forecast = of(&[run]);
    assert!(known_only(&forecast).is_empty(), "{}", forecast.text());
    for name in [Some("tiles"), None] {
        assert_eq!(known(part(&forecast, name)), Some((0.0, 1000.0)));
    }
}

#[test]
fn a_run_that_is_not_used_is_not_said_to_be_missing() {
    let settings = |run: String, cache: u32| {
        let with = format!(r#""ugv_run":1,"settings":{{"cache":{cache}}},"#);
        run.replacen(r#""ugv_run":1,"#, &with, 1)
    };
    let whole = steady(180, USED_UP);
    // This one was only written from 800 on, so it shares 4 of 40 steps with the first one.
    let from = whole.find("{\"t\":80,").unwrap();
    let (first, _) = whole.split_once('\n').unwrap();
    let late = [first, "\n", &whole[from..]].concat();
    for (what, runs) in [
        (
            "other settings",
            [settings(steady(91, ""), 1), settings(whole.clone(), 2)],
        ),
        ("too few shared steps", [steady(91, ""), late]),
    ] {
        let forecast = of(&runs);
        near(forecast.report.end.line_from, 900.0, 0.0);
        let text = forecast.text();
        assert!(
            text.contains("no run that is used here got further"),
            "{what}: {text}"
        );
        assert!(!text.contains("no run got further"), "{what}: {text}");
    }
}

#[test]
fn after_the_last_earlier_run_half_of_the_difference_goes_on() {
    // This run takes 0.6 for each MiB, so 640 are in use at 900. The earlier one took 0.5 up to
    // 1200. With half of the difference it is 0.55 up to there, which are 805, and also after it:
    // the other 195 last for 354.5. With 0.5 it would be 1590, and with 0.6 it would be 1525.
    let run = |rate: f64, samples, last| {
        let used = |at: f64| format!(r#""used":{0},"tiles":{0}"#, 100.0 + rate * at);
        text(&first(&["tiles"], ""), samples, used, last)
    };
    let forecast = of(&[run(0.6, 91, ""), run(0.5, 121, CLOSED)]);
    near(forecast.report.end.likely, 1200.0 + 195.0 / 0.55, 1.0);
    near(forecast.report.end.line_from, 1200.0, 0.0);
}
