//! What a forecast says about files that could mislead it, and what it refuses.

use ugv_runs::{Forecast, ForecastOptions, PartReport, Run, forecast};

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
        // The flat part is not taken for normal growth.
        near(part(&forecast, Some("tiles")).rate, 0.5, 0.05);
        near(part(&forecast, Some("index")).rate, 0.05, 0.01);
    }
    // It is not said of a program that is far from the limit.
    let text = of(&[saving(130, false)]).text();
    assert!(!text.contains("save"), "{text}");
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
fn too_little_data_is_an_answer() {
    let flat = |at: f64| format!(r#""used":{0},"tiles":{0}"#, 300.0 + shake(at));
    let cases = [
        ("two samples", steady(2, "")),
        ("nothing grows", text(&first(&["tiles"], ""), 100, flat, "")),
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
