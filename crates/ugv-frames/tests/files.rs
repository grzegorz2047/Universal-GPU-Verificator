//! What is said about small files that were written by hand.

mod small;

use serde_json::{Value, json};
use small::{File, begins, content, frame, names, report};
use ugv_frames::{Finding, Frames, Options, Scene, What, check, compare};

#[test]
fn the_example_of_the_document_is_read_and_compared() {
    let document = include_str!("../../../docs/FRAMES.md");
    let example = document.split("```json\n").nth(1).unwrap();
    let example = example.split("```").next().unwrap();
    let good = Frames::read("good", example.as_bytes()).unwrap();
    let count = |frames: &Frames| check(frames).size;
    assert_eq!(count(&good), [1, 6]);
    let same = compare(&good, &good, &Options::default()).unwrap().report;
    assert!(same.frames[0].begins.is_empty() && same.frames[0].ranges.is_empty());
    assert_eq!(same.frames[0].scene, Scene::Same);
    // The report in the document is the real one.
    let bad = Frames::read("bad", include_bytes!("bad.jsonl")).unwrap();
    let text = compare(&good, &bad, &Options::default()).unwrap().text();
    let shown = document.split("```text\n").nth(1).unwrap();
    assert_eq!(text, shown.split("```").next().unwrap());
}

#[test]
fn the_reason_is_shown_as_far_as_the_file_has_it() {
    let good = frame(0.4, 0.6);
    let plain = frame(4.0, 6.0);
    let why = |bad: &File| {
        let report = report(&good, bad);
        let begins = &report.frames[0].begins;
        assert_eq!(names(begins), [["light"]]);
        begins[0].causes.join("; ")
    };
    assert_eq!(why(&plain), "");
    let other = plain
        .clone()
        .change("light", |light| light["program"] = "other".into());
    assert_eq!(why(&other), "another program: light in A, other in B");
    let empty = plain
        .clone()
        .change("light", |light| light["reads"][0] = json!({"empty": true}));
    assert_eq!(why(&empty), "read 1 is empty in B, but not in A");
    let wrong = plain.clone().change("light", |light| {
        light["reads"][0]["texture"] = "depth".into()
    });
    assert!(why(&wrong).contains("in A it reads shadow from pass 1 \"shadow\""));
    // Depth is written over the shadows before anybody has read them.
    let mut shared = plain.clone();
    shared.0[3]["offset"] = 8192.into();
    let shared = why(&shared);
    assert!(shared.contains("wrote another texture, depth, into the same memory"));
}

#[test]
fn a_constant_that_differs_is_shown() {
    let set = |value: f64| move |light: &mut Value| light["constants"] = json!({"sun": value});
    let good = frame(0.4, 0.6).change("light", set(1.0));
    let bad = frame(4.0, 6.0).change("light", set(10.0));
    let causes = &report(&good, &bad).frames[0].begins[0].causes;
    assert_eq!(*causes, ["the constant `sun` is 1 in A, and 10 in B"]);
}

#[test]
fn something_from_outside_that_differs_blames_no_pass() {
    let good = frame(0.4, 0.6);
    let mut bad = frame(0.4, 0.6).change("depth", |depth| {
        depth["writes"][0]["content"] = content(5.0);
    });
    bad.0[6]["content"] = content(10.0);
    let report = report(&good, &bad);
    assert!(report.frames[0].begins.is_empty());
}

#[test]
fn a_pass_that_is_missing_is_named() {
    let with = |value: f64| {
        frame(0.4, 0.6)
            .texture("fog", None)
            .pass(1, "fog", &["light"], "fog", 0.7)
            .texture("end", None)
            .pass(1, "end", &["fog"], "end", value)
    };
    let mut bad = with(8.0);
    let fog = |line: &Value| line["name"] == "fog" && line["pass"].is_string();
    bad.0.retain(|line| !fog(line));
    bad = bad.change("end", |end| end["reads"][0]["texture"] = "light".into());
    let report = report(&with(0.7), &bad);
    let begins = &report.frames[0].begins;
    assert_eq!(names(begins), [["fog", "end"]]);
    assert_eq!(begins[0].what, What::Missing);
}

/// Exposure depends on itself, over three frames.
fn exposed(picture: [f64; 3], exposure: [f64; 3]) -> File {
    let mut file = frame(0.4, 0.6).texture("exposure", None);
    file = file.outside("exposure", 1.0);
    file.0.drain(7..11);
    for i in 0..3 {
        file = file
            .pass(i as u64, "light", &["geometry"], "light", 0.4)
            .pass(
                i as u64,
                "expose",
                &["light", "<exposure"],
                "exposure",
                exposure[i],
            )
            .pass(
                i as u64,
                "tone",
                &["light", "exposure"],
                "picture",
                picture[i],
            );
    }
    file
}

#[test]
fn a_loop_is_named_from_the_frame_in_which_it_begins() {
    let good = exposed([0.5; 3], [1.0; 3]);
    let bad = exposed([0.5, 5.0, 9.0], [1.0, 10.0, 18.0]);
    let report = report(&good, &bad);
    let begins: Vec<_> = report.frames.iter().map(begins).collect();
    let expose = || vec![vec!["expose".to_owned()]];
    assert_eq!(begins, [vec![], expose(), expose()]);
}

#[test]
fn a_loop_can_use_two_textures_in_turn() {
    let file = |values: [f64; 4]| {
        let mut file = frame(0.4, 0.6).texture("h0", None).texture("h1", None);
        file = file.outside("h1", 1.0);
        file.0.drain(7..11);
        for (i, value) in values.into_iter().enumerate() {
            let read = format!("<h{}", (i + 1) % 2);
            let write = format!("h{}", i % 2);
            file = file
                .pass(i as u64, "light", &["geometry"], "light", 0.4)
                .pass(i as u64, "smooth", &["light", &read], &write, value)
                .pass(i as u64, "tone", &[&write], "picture", value);
        }
        file
    };
    let report = report(&file([0.5; 4]), &file([0.5, 0.5, 6.0, 7.0]));
    let begins: Vec<_> = report.frames.iter().map(begins).collect();
    let smooth = || vec![vec!["smooth".to_owned()]];
    assert_eq!(begins, [vec![], vec![], smooth(), smooth()]);
}

#[test]
fn passes_with_one_program_are_a_group_if_nothing_tells_them_apart() {
    let blurs = |values: [f64; 3]| {
        let mut file = frame(0.4, 0.6);
        for (i, value) in values.into_iter().enumerate() {
            file = file.texture(&format!("b{i}"), None);
            let name = format!("b{i}");
            file = file
                .pass(1, "blur", &["geometry"], &name, value)
                .change("blur", |blur| {
                    blur.as_object_mut().unwrap().remove("name");
                });
            file.0.last_mut().unwrap()["program"] = "blur".into();
        }
        file
    };
    // The last one differs, but nobody can say which one it is.
    let report = report(&blurs([0.1, 0.2, 0.3]), &blurs([0.1, 0.2, 3.0]));
    let frame = &report.frames[0];
    let all: Vec<Vec<usize>> = frame.begins.iter().map(Finding::in_a).collect();
    assert_eq!(all, [[5, 6, 7]]);
    assert_eq!(frame.begins[0].what, What::Group);
}

#[test]
fn a_wrong_tile_is_noticed_in_a_group() {
    let tiles = |places: [u64; 4], picture: f64| {
        let mut file = frame(0.4, 0.6).texture("atlas", None);
        for place in places {
            file = file
                .pass(1, "tile", &["geometry"], "atlas", 0.3)
                .change("tile", |tile| {
                    tile["writes"][0]["part"] = json!({"rect": [place * 16, 0, 16, 64]});
                    tile.as_object_mut().unwrap().remove("name");
                });
        }
        file.texture("end", None)
            .pass(1, "end", &["atlas"], "end", picture)
    };
    let good = tiles([0, 1, 2, 3], 0.5);
    let named = |bad: &File| -> Vec<Vec<usize>> {
        let report = report(&good, bad);
        report.frames[0].begins.iter().map(Finding::in_a).collect()
    };
    // Tile 3 is written over tile 0, or the other way round. Who reads the atlas is not to blame.
    assert_eq!(named(&tiles([0, 1, 2, 0], 5.0)), [[5, 8]]);
    // Another order of the tiles is no fault.
    let other: [[usize; 0]; 0] = [];
    assert_eq!(named(&tiles([1, 2, 3, 0], 0.5)), other);
}

#[test]
fn frames_are_matched_by_their_number() {
    let two = |second: f64| {
        let mut file = frame(0.4, 0.6);
        file = file.pass(2, "light", &["shadow", "depth"], "light", second);
        file
    };
    let mut bad = two(4.0);
    // B has no frame 1, but what it wrote there is still known.
    for line in &mut bad.0 {
        if line["frame"] == 1 {
            line["frame"] = 0.into();
        }
    }
    let report = report(&two(0.4), &bad);
    let frames: Vec<[u64; 2]> = report.frames.iter().map(|frame| frame.frame).collect();
    assert_eq!(frames, [[2, 2]]);
}

#[test]
fn files_that_cannot_be_matched_are_refused() {
    let mut other = File::new().texture("x", None).outside("x", 1.0);
    for i in 0..10 {
        other = other.texture(&format!("y{i}"), None).pass(
            1,
            &format!("other {i}"),
            &["x"],
            &format!("y{i}"),
            0.1,
        );
        other.0.last_mut().unwrap()["pass"] = "dispatch".into();
    }
    let error = compare(&frame(0.4, 0.6).read(), &other.read(), &Options::default());
    let Err(error) = error else {
        panic!("nothing in them belongs together");
    };
    assert!(error.contains("of 4 passes can be matched"), "{error}");
}

#[test]
fn a_bad_line_is_an_error_with_its_number_and_a_cut_off_end_is_a_warning() {
    let text = frame(0.4, 0.6).text();
    let read = |text: &str| Frames::read("x", text.as_bytes());
    let cut = read(&text[..text.len() - 20]).unwrap();
    let notes = check(&cut).notes;
    assert_eq!(notes, ["the last line, 11, is cut off and was ignored"]);
    let report = compare(&read(&text).unwrap(), &cut, &Options::default()).unwrap();
    assert!(report.text().contains("cut off"));

    let lines: Vec<&str> = text.lines().collect();
    let with = |number: usize, line: &str| {
        let mut lines = lines.clone();
        lines[number - 1] = line;
        read(&lines.join("\n")).unwrap_err()
    };
    let error = with(4, &lines[3][..20]);
    assert!(error.starts_with("line 4: "), "{error}");
    let error = with(4, r#"{"texture":"depth","widht":3}"#);
    assert!(
        error.starts_with("line 4: ") && error.contains("widht"),
        "{error}"
    );
    let error = with(7, r#"{"outside":"geometry","content":{"mean":["much"]}}"#);
    assert!(error.starts_with("line 7: "), "{error}");
    // A broken last line is not one that was cut off.
    let error = with(11, r#"{"pass":"draw","frame":"one"}"#);
    assert!(error.starts_with("line 11: "), "{error}");
    let error = with(1, lines[1]);
    assert!(error.starts_with("line 1: "), "{error}");
    let error = with(9, r#"{"pass":"draw","reads":[{"texture":"nobody"}]}"#);
    assert!(
        error.starts_with("line 9: ") && error.contains("nobody"),
        "{error}"
    );
    assert!(read("").is_err());
}

#[test]
fn a_read_that_nobody_describes_clears_no_pass() {
    let without = |file: File| {
        File(
            file.0
                .into_iter()
                .filter(|line| line["outside"].is_null())
                .collect(),
        )
    };
    let bad = without(frame(0.4, 0.6).change("shadow", |shadow| {
        shadow["writes"][0]["content"] = content(3.0);
    }));
    let report = report(&without(frame(0.4, 0.6)), &bad);
    assert!(report.frames[0].begins.is_empty());
    let hints = check(&bad.read()).never_written;
    let passes: Vec<usize> = hints.iter().map(|hint| hint.pass).collect();
    assert_eq!(passes, [1, 2]);
}

#[test]
fn a_possible_read_clears_no_pass_and_blames_none() {
    let possible = |light: &mut Value| light["reads"][0]["possible"] = true.into();
    let good = frame(0.4, 0.6).change("light", possible);
    let equal = frame(4.0, 6.0).change("light", possible);
    // The possible input is the same, so nothing speaks against the pass.
    assert_eq!(begins(&report(&good, &equal).frames[0]), [["light"]]);
    // It differs, and perhaps that is the reason.
    let other = equal.change("shadow", |shadow| {
        shadow["writes"][0]["content"] = content(3.0);
    });
    assert_eq!(begins(&report(&good, &other).frames[0]), [["shadow"]]);
}

#[test]
fn hints_from_one_file() {
    let mut black = content(0.0);
    black["common"] = json!({"value": [0.0], "share": 1.0});
    let mut broken = content(0.5);
    broken["infinite"] = json!([3]);
    let file = frame(0.4, 0.6)
        .change("shadow", |pass| {
            pass["writes"][0]["content"] = black.clone()
        })
        .change("light", |pass| {
            pass["writes"][0]["content"] = broken.clone();
        });
    let found = check(&file.read());
    let passes = |hints: &[ugv_frames::Hint]| hints.iter().map(|h| h.pass).collect::<Vec<_>>();
    assert_eq!(passes(&found.one_colour), [1]);
    assert_eq!(passes(&found.not_finite), [3]);
    assert!(found.never_written.is_empty());
    assert!(found.text().contains("hints, not faults"));
}

#[test]
fn the_tolerance_can_be_changed_but_never_covers_nan() {
    let good = frame(0.4, 0.6);
    let bad = frame(0.41, 0.601);
    let mut options = Options::default();
    let count = |bad: &File, options: &Options| {
        let report = compare(&good.read(), &bad.read(), options).unwrap().report;
        report.frames[0].begins.len()
    };
    assert_eq!(count(&bad, &options), 0);
    options.tolerance.set("mean=0.001").unwrap();
    options.tolerance.set("level=0.0001").unwrap();
    assert_eq!(count(&bad, &options), 1);
    for name in ["mean", "extreme", "level"] {
        options.tolerance.set(&format!("{name}=1000")).unwrap();
    }
    assert_eq!(count(&bad, &options), 0);
    let nan = bad.change("light", |light| {
        light["writes"][0]["content"]["nan"] = json!([1]);
    });
    assert_eq!(count(&nan, &options), 1);
    assert!(options.tolerance.set("men=1").is_err());
    assert!(options.tolerance.set("mean=-1").is_err());
}

/// A frame with many independent passes, and some that run one program. Pass 354 of B is wrong.
fn large(bad: bool) -> File {
    let mut file = File::new().texture("in", None).outside("in", 1.0);
    for i in 0..5000 {
        let (texture, before) = (format!("t{i}"), format!("t{}", i - i % 50));
        let read = if i % 50 == 0 { "in" } else { &before };
        let value = if bad && i == 353 { 9.0 } else { 0.5 };
        file = file
            .texture(&texture, Some(i * 16384))
            .pass(1, "x", &[read], &texture, value);
        let line = file.0.last_mut().unwrap();
        line.as_object_mut().unwrap().remove("name");
        line["program"] = format!("p{}", i % 700).into();
    }
    file
}

#[test]
fn many_passes_take_seconds_and_give_the_same_text_again() {
    let (good, bad) = (large(false).read(), large(true).read());
    let text = || {
        let comparison = compare(&good, &bad, &Options::default()).unwrap();
        let json = serde_json::to_string(&comparison.report).unwrap();
        (comparison.text(), json)
    };
    let first = text();
    assert!(first.0.contains("5000 in A, 5000 in B"));
    let report = compare(&good, &bad, &Options::default()).unwrap().report;
    let begins: Vec<_> = report.frames[0].begins.iter().map(Finding::in_a).collect();
    // Seven passes run this program, one after the other, and nothing else tells them apart.
    assert_eq!(begins, [[354, 1054, 1754, 2454, 3154, 3854, 4554]]);
    assert!(first == text());
}
