//! Small pairs of files in which a pass without a fault was once named, or could be. A reviewer
//! found them by reading the code.

mod small;

use serde_json::{Value, json};
use small::{File, content, frame, named, report};
use ugv_frames::{Options, Report, compare};

const NOBODY: [&str; 0] = [];

/// Changes the content of the first output of a pass.
fn writes(content: Value) -> impl Fn(&mut Value) {
    move |pass| pass["writes"][0]["content"] = content.clone()
}

fn text(a: &File, b: &File) -> String {
    let (a, b) = (a.read(), b.read());
    compare(&a, &b, &Options::default()).unwrap().text()
}

/// What the report shows as inputs of its suspicions.
fn suspicious_inputs(report: &Report) -> Vec<String> {
    let worse = report.frames.iter().flat_map(|frame| &frame.worse);
    let inputs = worse.flat_map(|finding| &finding.inputs);
    inputs.map(|input| input.texture.clone()).collect()
}

// 1. A figure that says nothing counts as knowledge.

/// `light` is wrong in B, but its figures cannot show that. `tone` only passes it on.
fn light_is_only_known_as(a: Value, b: Value) -> Vec<String> {
    let good = frame(0.4, 0.6).change("light", writes(a));
    let bad = frame(0.4, 6.0).change("light", writes(b));
    named(&report(&good, &bad))
}

#[test]
fn a_count_of_nan_does_not_tell_whether_the_content_is_the_same() {
    let only = |hash: &str| json!({"pixels": 4096, "nan": [0], "hash": hash});
    assert_eq!(light_is_only_known_as(only("a"), only("b")), NOBODY);
}

#[test]
fn a_figure_that_one_side_does_not_have_is_not_compared() {
    let few = json!({"pixels": 4096, "nan": [0], "infinite": [0]});
    assert_eq!(light_is_only_known_as(content(0.4), few), NOBODY);
}

#[test]
fn all_black_is_not_all_white() {
    let all = |value: f64| json!({"common": {"value": [value], "share": 1.0}});
    // Now it is seen where it begins.
    assert_eq!(light_is_only_known_as(all(0.0), all(1.0)), ["light"]);
}

#[test]
fn no_pixels_say_nothing() {
    let none = json!({"pixels": 0, "nan": [0], "infinite": [0], "negative": [0]});
    assert_eq!(light_is_only_known_as(none.clone(), none), NOBODY);
}

// 2. Whether something is from the last frame was decided for a whole read.

/// Two frames of `depth`, which `shadow` draws into layer 0 of an array, which `light` reads.
fn array(depth: [Option<f64>; 2], shadow: Option<f64>, light: [f64; 2]) -> File {
    let content_or_null = |value: Option<f64>| value.map_or(Value::Null, content);
    let mut file = File::new();
    for texture in ["geometry", "depth", "array", "sky", "lit"] {
        file = file.texture(texture, None);
    }
    file = file.outside("geometry", 1.0);
    for i in 0..2 {
        let frame = i as u64 + 1;
        file = file
            .pass(frame, "sky", &["geometry"], "sky", 0.2)
            .pass(frame, "depth", &["geometry"], "depth", 0.5)
            .change("depth", writes(content_or_null(depth[i])))
            .pass(frame, "shadow", &["depth"], "array", 0.3)
            .change("shadow", writes(content_or_null(shadow)))
            .change("shadow", |pass| {
                pass["writes"][0]["part"] = json!({"layer": 0});
            })
            .pass(frame, "light", &["array"], "lit", light[i]);
    }
    file
}

#[test]
fn a_whole_read_of_layers_still_depends_on_this_frame() {
    let good = array([Some(0.5); 2], Some(0.3), [0.4; 2]);
    let mut bad = array([Some(0.5), Some(5.0)], Some(0.3), [0.4, 4.0]);
    // The shadows of the second frame differ by less than the tolerance.
    bad = bad.change("shadow", writes(content(0.301)));
    assert_eq!(named(&report(&good, &bad)), ["depth"]);
}

#[test]
fn a_range_behind_layers_has_the_passes_of_this_frame() {
    let good = array([None; 2], None, [0.4; 2]);
    let bad = array([None; 2], None, [0.4, 4.0]);
    let report = report(&good, &bad);
    assert_eq!(named(&report), NOBODY);
    let ranges = report.frames[1].ranges.iter();
    let mut all = ranges.flat_map(|range| range.between.iter().chain(&range.earlier));
    assert!(all.any(|pass| pass.name == "depth"));
}

// 3. Too much was excused as what a loop got from its own last turn.

/// `taa` reads its own history, and the depth of the last frame.
fn history(depth: Value, second: f64) -> File {
    let mut file = File::new();
    for texture in ["geometry", "depth", "lit", "history"] {
        file = file.texture(texture, None);
    }
    file = file.outside("geometry", 1.0).outside("history", 0.4);
    for (frame, value) in [(1, 0.4), (2, second)] {
        file = file
            .pass(frame, "light", &["geometry"], "lit", 0.4)
            .pass(
                frame,
                "taa",
                &["lit", "<history", "<depth"],
                "history",
                value,
            )
            .pass(frame, "depth", &["geometry"], "depth", 0.5)
            .change("depth", writes(depth.clone()));
    }
    file
}

#[test]
fn the_last_depth_is_not_the_own_last_turn_of_a_loop() {
    let report = report(&history(Value::Null, 0.4), &history(Value::Null, 4.0));
    assert_eq!(named(&report), NOBODY);
    let inputs = suspicious_inputs(&report);
    assert!(
        inputs.iter().any(|input| input.starts_with("depth")),
        "{inputs:?}"
    );
}

#[test]
fn a_history_from_outside_that_differs_explains_the_loop() {
    let one = |history: f64, value: f64| {
        frame(0.4, 0.6)
            .texture("history", None)
            .outside("history", history)
            .pass(1, "taa", &["light", "<history"], "history", value)
    };
    let (good, bad) = (one(0.4, 0.4), one(8.0, 5.0));
    assert_eq!(named(&report(&good, &bad)), NOBODY);
    assert!(text(&good, &bad).contains("\n  history: differs, "));
}

// 4. One place that is written in two ways.

#[test]
fn a_place_can_be_written_in_several_ways() {
    let good = frame(0.4, 0.6);
    for part in [
        json!({"mip": 0}),
        json!({"layer": 0}),
        json!({"rect": [0, 0, 64, 64]}),
        json!({"mip": 0, "layer": 0, "rect": [0, 0, 64, 64]}),
    ] {
        let other = good
            .clone()
            .change("light", |light| light["writes"][0]["part"] = part.clone());
        assert_eq!(named(&report(&good, &other)), NOBODY, "{part}");
        assert_eq!(named(&report(&other, &good)), NOBODY, "{part}");
    }
}

/// `light` writes everything but two black bars, at two sizes. With `cleared`, another pass writes
/// into the same texture before it.
fn letterbox(cleared: bool) -> Vec<String> {
    let picture = |size: [u32; 2], rect: [u32; 4]| {
        let mut file = frame(0.4, 0.6);
        let line = |line: &&mut Value| line["texture"] == "light";
        file.0.iter_mut().find(line).unwrap()["size"] = json!(size);
        if cleared {
            let after = file.0.split_off(7);
            file = file
                .pass(1, "clear", &[], "light", 0.0)
                .change("clear", |clear| {
                    clear["writes"][0]["part"] = json!({"mip": 0});
                });
            file.0.extend(after);
        }
        file.change("light", |light| {
            light["writes"][0]["content"] = content(0.4);
            light["writes"][0]["part"] = json!({"rect": rect});
        })
    };
    let good = picture([1920, 1080], [0, 43, 1920, 994]);
    let bad = picture([1280, 720], [0, 28, 1280, 664]);
    named(&report(&good, &bad))
}

#[test]
fn a_letterbox_at_another_size_is_the_same_place() {
    assert_eq!(letterbox(false), NOBODY);
}

#[test]
fn a_letterbox_over_a_clear_at_another_size_is_the_same_place() {
    assert_eq!(letterbox(true), NOBODY);
}

// 5. Layers and mips are evidence.

#[test]
fn two_faces_of_a_cube_that_are_exchanged_do_not_blame_who_reads_it() {
    let cube = |faces: [f64; 6], sky: f64| {
        let mut file = frame(0.4, 0.6).texture("cube", None).texture("sky", None);
        for (layer, value) in faces.into_iter().enumerate() {
            file = file.pass(1, "face", &["geometry"], "cube", value);
            let line = file.0.last_mut().unwrap();
            line.as_object_mut().unwrap().remove("name");
            line["writes"][0]["part"] = json!({"layer": layer});
        }
        file.pass(1, "sky", &["cube"], "sky", sky)
    };
    let good = cube([0.1, 0.2, 0.3, 0.5, 0.7, 0.9], 0.4);
    let bad = cube([0.1, 0.9, 0.3, 0.5, 0.7, 0.2], 4.0);
    let frame = &report(&good, &bad).frames[0];
    let begins: Vec<Vec<usize>> = frame.begins.iter().map(|f| f.in_a()).collect();
    assert_eq!(begins, [[6], [10]]);
}

// 6. A pass that only one side has.

#[test]
fn a_copy_that_nobody_knows_anything_about_is_not_named() {
    let unknown = || writes(Value::Null);
    let good = frame(0.4, 0.6).change("light", unknown());
    let mut bad = frame(0.4, 6.0).change("light", unknown());
    let tone = bad.0.pop().unwrap();
    bad = bad
        .texture("copied", None)
        .pass(1, "copy", &["light"], "copied", 0.4)
        .change("copy", unknown());
    bad.0.push(tone);
    bad = bad.change("tone", |tone| tone["reads"][0]["texture"] = "copied".into());
    assert_eq!(named(&report(&good, &bad)), NOBODY);
}

// 7. A read that was recorded, against a write of another part.

#[test]
fn a_wrong_tile_that_the_whole_atlas_hides_explains_who_reads_it() {
    let atlas = |whole: f64, tile: f64, light: f64| {
        frame(0.4, light)
            .change("light", writes(content(whole)))
            .change("tone", |tone| {
                tone["reads"][0]["part"] = json!({"rect": [0, 0, 4, 4]});
                tone["reads"][0]["content"] = content(tile);
                tone["reads"][0]["content"]["pixels"] = 16.into();
            })
    };
    let report = report(&atlas(0.5, 0.5, 0.6), &atlas(0.503, 5.0, 6.0));
    assert_eq!(named(&report), NOBODY);
}

// 8. Shared memory.

/// `tone` reads the light from another pass in B, which gives the same.
fn other_writer(file: File) -> File {
    let mut file = file;
    let tone = file.0.pop().unwrap();
    file = file
        .texture("again", Some(65536))
        .pass(1, "again", &["shadow", "depth"], "again", 0.4);
    file.0.push(tone);
    file
}

#[test]
fn another_writer_does_not_hide_that_the_memory_was_overwritten() {
    let read_again = |tone: &mut Value| tone["reads"][0]["texture"] = "again".into();
    let good = other_writer(frame(0.4, 0.6));
    let mut bad = other_writer(frame(0.4, 6.0)).change("tone", read_again);
    let tone = bad.0.pop().unwrap();
    bad = bad.texture("over", Some(65536)).outside("over", 0.1);
    bad.0.push(tone);
    let report = report(&good, &bad);
    let causes = report.frames[0].begins[0].causes.join("; ");
    assert!(causes.contains("into the same memory"), "{causes}");
}

#[test]
fn another_writer_does_not_hide_that_a_part_was_never_written() {
    let half = |pass: &mut Value| pass["writes"][0]["part"] = json!({"rect": [0, 0, 64, 32]});
    let both = |file: File| {
        other_writer(file)
            .change("light", half)
            .change("again", half)
    };
    let bad = both(frame(0.4, 6.0)).change("tone", |tone| {
        tone["reads"][0]["texture"] = "again".into();
    });
    assert_eq!(named(&report(&both(frame(0.4, 0.6)), &bad)), NOBODY);
}

#[test]
fn something_from_outside_can_overwrite_the_memory() {
    let good = frame(0.4, 0.6);
    let mut bad = frame(0.4, 6.0);
    let tone = bad.0.pop().unwrap();
    bad = bad.texture("upload", Some(32768)).outside("upload", 0.1);
    bad.0.push(tone);
    let report = report(&good, &bad);
    let causes = report.frames[0].begins[0].causes.join("; ");
    assert!(causes.contains("into the same memory"), "{causes}");
}

// 9. A few very bright pixels.

#[test]
fn very_bright_pixels_do_not_hide_that_the_rest_is_twice_as_bright() {
    let light = |mean: f64, grid: bool| {
        let mut content = json!({
            "pixels": 4096, "lowest": [0.0], "highest": [1000.0], "mean": [mean],
            "nan": [0], "infinite": [0], "negative": [0],
        });
        if grid {
            let mut cells = vec![mean; 256];
            cells[7] = 900.0;
            content["grid"] = json!([cells]);
        }
        content
    };
    for grid in [false, true] {
        let named = light_is_only_known_as(light(0.4, grid), light(0.8, grid));
        let right: &[&str] = if grid { &["light"] } else { &NOBODY };
        assert_eq!(named, right, "with a grid: {grid}");
    }
}

// 10. A clear that does not say what it replaces.

#[test]
fn a_clear_that_does_not_say_what_it_replaces_can_leave_something() {
    let cleared = |old: f64, new: f64| {
        let mut file = frame(0.4, 0.6)
            .texture("target", None)
            .outside("target", old)
            .pass(1, "clear", &[], "target", new);
        let line = file.0.last_mut().unwrap();
        line["pass"] = "clear".into();
        line["writes"][0]
            .as_object_mut()
            .unwrap()
            .remove("replaces");
        file
    };
    let report = report(&cleared(0.4, 0.2), &cleared(8.0, 4.0));
    assert_eq!(named(&report), NOBODY);
}

// 11. Content from outside.

#[test]
fn the_report_names_what_differs_and_comes_from_outside() {
    let with = |geometry: f64, value: f64| {
        let mut file = frame(0.4, 0.6);
        file.0[6]["content"] = content(geometry);
        file.change("depth", writes(content(value)))
    };
    let text = text(&with(1.0, 0.5), &with(10.0, 5.0));
    let part = text.split("IT DIFFERS ALREADY OUTSIDE").nth(1);
    let part = part
        .and_then(|part| part.split("IT BEGINS HERE").next())
        .expect("there is a part of the report about it");
    assert!(part.contains("geometry: differs"), "{part}");
    assert!(part.contains("mean, red: 1 in A, 10 in B"), "{part}");
    assert!(
        part.contains("read by: pass 1 \"shadow\", pass 2 \"depth\""),
        "{part}"
    );
}

// The reviewer did not name this one: the pass before writes into another texture.

#[test]
fn who_reads_a_texture_is_not_to_blame_if_its_writer_took_another_one() {
    let file = |target: &str, light: f64| {
        File::new()
            .texture("geometry", None)
            .texture("depth", None)
            .texture("shadow", None)
            .texture("other", None)
            .texture("lit", None)
            .outside("geometry", 1.0)
            .pass(1, "depth", &["geometry"], "depth", 0.5)
            .pass(1, "clear", &["geometry"], "shadow", 1.0)
            .pass(1, "shadow", &["geometry"], target, 0.3)
            .pass(1, "light", &["depth", "shadow"], "lit", light)
    };
    let report = report(&file("shadow", 0.4), &file("other", 4.0));
    assert!(!named(&report).contains(&"light".to_owned()));
}

// These were found by `knowledge.rs`, which takes knowledge away, and by the larger renderer. Not
// all of them went wrong in the first version: some did only while the ones above were repaired.

#[test]
fn a_missing_figure_makes_no_tolerance_smaller() {
    let without = |value: f64, missing: &[&str]| {
        let mut content = content(value);
        for figure in missing {
            content.as_object_mut().unwrap().remove(*figure);
        }
        frame(0.4, 0.6).change("light", writes(content))
    };
    for missing in [&["lowest"][..], &["mean"], &["lowest", "grid"], &["grid"]] {
        let (good, bad) = (without(0.4, missing), without(0.404, missing));
        assert_eq!(named(&report(&good, &bad)), NOBODY, "{missing:?}");
    }
}

#[test]
fn a_count_that_is_missing_on_one_side_leaves_a_doubt() {
    let mut broken = content(0.4);
    broken.as_object_mut().unwrap().remove("nan");
    broken["hash"] = "other".into();
    assert_eq!(light_is_only_known_as(content(0.4), broken), NOBODY);
}

#[test]
fn a_possible_read_that_differs_a_little_leaves_a_doubt() {
    let one = |light: f64, picture: f64| {
        frame(light, picture).change("tone", |tone| tone["reads"][0]["possible"] = true.into())
    };
    let report = report(&one(0.4, 0.6), &one(0.408, 0.62));
    assert_eq!(named(&report), NOBODY);
}

#[test]
fn hashes_say_nothing_if_the_size_is_not_known() {
    let one = |pixels: u64, hash: &str| {
        let mut file = frame(0.4, 0.6).change(
            "light",
            writes(json!({
                "pixels": pixels, "common": {"value": [0.4], "share": 1.0}, "hash": hash,
            })),
        );
        file.0[0]["repeats"] = true.into();
        let line = |line: &&mut Value| line["texture"] == "light";
        let line = file.0.iter_mut().find(line).unwrap();
        line.as_object_mut().unwrap().remove("size");
        file
    };
    assert_eq!(named(&report(&one(4096, "a"), &one(1024, "b"))), NOBODY);
}

#[test]
fn a_reader_of_something_else_does_not_blame_a_pass_that_only_one_side_has() {
    let good = frame(0.4, 0.6);
    let mut bad = frame(0.4, 6.0);
    let tone = bad.0.pop().unwrap();
    bad = bad
        .texture("copied", None)
        .pass(1, "copy", &["shadow"], "copied", 0.3);
    bad.0.push(tone);
    bad = bad.change("tone", |tone| tone["reads"][0]["texture"] = "copied".into());
    assert!(!named(&report(&good, &bad)).contains(&"copy".to_owned()));
}

/// Passes with one name draw layers, and `sky` reads all of them.
fn layers(frame_number: u64, layers: [u64; 4], sky: f64) -> File {
    let mut file = File::new()
        .texture("geometry", None)
        .texture("cube", None)
        .texture("sky", None)
        .texture("other", None)
        .outside("geometry", 1.0)
        .outside("cube", 0.5)
        .pass(frame_number, "first", &["geometry"], "other", 0.7);
    for (i, layer) in layers.into_iter().enumerate() {
        let value = 0.1 + 0.2 * i as f64;
        file = file
            .pass(frame_number, "face", &["geometry"], "cube", value)
            .change("face", |face| {
                face["writes"][0]["part"] = json!({"layer": layer});
            });
    }
    file.pass(frame_number, "sky", &["cube"], "sky", sky)
        .change("sky", |sky| sky["reads"][0]["possible"] = true.into())
}

#[test]
fn a_pass_whose_place_another_one_took_is_not_named_alone() {
    let (good, bad) = (layers(1, [0, 1, 2, 3], 0.4), layers(1, [0, 1, 2, 0], 4.0));
    for finding in &report(&good, &bad).frames[0].begins {
        // The fourth face is the one with the fault.
        assert!(finding.in_a().contains(&5), "{:?}", finding.in_a());
    }
}

#[test]
fn a_frame_with_another_number_may_draw_another_tile() {
    let one = |frame: u64, layer: u64| {
        File::new()
            .texture("geometry", None)
            .texture("cube", None)
            .outside("geometry", 1.0)
            .outside("cube", 0.5)
            .pass(frame, "first", &["geometry"], "geometry", 0.7)
            .pass(frame, "face", &["geometry"], "cube", 0.2)
            .change("face", |face| {
                face["writes"][0]["part"] = json!({"layer": layer});
            })
    };
    assert_eq!(named(&report(&one(1, 0), &one(2, 1))), NOBODY);
}

#[test]
fn a_group_is_not_named_for_contents_that_may_belong_to_different_passes() {
    // Four blurs that nothing tells apart, and that B draws in another order. Only the content of
    // the one that comes last is there.
    let blurs = |values: [f64; 4]| {
        let mut file = frame(0.4, 0.6);
        for (i, value) in values.into_iter().enumerate() {
            let to = format!("b{i}");
            file = file
                .texture(&to, None)
                .pass(1, "blur", &["light"], &to, value);
            if i < 3 {
                file = file.change("blur", writes(Value::Null));
            }
        }
        file
    };
    let (a, b) = (blurs([0.4, 0.9, 2.0, 5.0]), blurs([5.0, 2.0, 0.9, 0.4]));
    assert_eq!(named(&report(&a, &b)), NOBODY);
}

#[test]
fn figures_of_the_last_frame_do_not_clear_an_input_if_every_byte_counts() {
    // The first frame was drawn with another setting, and has no hashes. The second one can be
    // compared byte by byte.
    let two = |setting: u64, hash: &str| {
        let mut file = history(content(0.5), 0.4);
        file.0[0]["repeats"] = true.into();
        for line in file.0.iter_mut().filter(|line| line["pass"].is_string()) {
            let last = line["frame"] == 2;
            if !last {
                line["constants"] = json!({"setting": setting});
            }
            for write in line["writes"].as_array_mut().unwrap() {
                let content = write["content"].as_object_mut();
                if let Some(content) = content.filter(|_| !last) {
                    content.remove("hash");
                }
            }
            line["built"] = if last {
                "x".into()
            } else {
                format!("x{setting}").into()
            };
            if last && line["name"] == "taa" {
                line["writes"][0]["content"]["hash"] = hash.into();
            }
        }
        file
    };
    let report = report(&two(1, "a"), &two(2, "b"));
    assert!(!named(&report).contains(&"taa".to_owned()));
}

// A second review ran small pairs. Everything below was named without a doubt, or left out.

/// A content with 256 cells from 0 to 1, of which one is off. `rest` replaces what is given.
fn picture(off: f64, rest: Value) -> Value {
    let mut grid: Vec<f64> = (0..256).map(|i| f64::from(i) / 255.0).collect();
    grid[100] += off;
    let mean = grid.iter().sum::<f64>() / 256.0;
    let mut content = json!({
        "pixels": 4096, "lowest": [0.0], "highest": [1.0], "mean": [mean], "nan": [0],
        "infinite": [0], "negative": [0], "grid": [grid], "hash": format!("p{off}"),
    });
    for (name, value) in rest.as_object().unwrap() {
        content[name] = value.clone();
    }
    content
}

/// Without the hashes, as if another machine had drawn it.
fn no_hashes(mut file: File) -> File {
    fn forget(value: &mut Value) {
        match value {
            Value::Object(all) => {
                all.remove("hash");
                all.values_mut().for_each(forget);
            }
            Value::Array(all) => all.iter_mut().for_each(forget),
            _ => {}
        }
    }
    file.0.iter_mut().for_each(forget);
    file
}

fn line<'a>(file: &'a mut File, key: &str, value: &str) -> &'a mut Value {
    let mut lines = file.0.iter_mut();
    lines.find(|line| line[key] == value).unwrap()
}

fn doubts(report: &Report) -> String {
    let frames = report.frames.iter();
    let worse = frames.flat_map(|frame| frame.worse.iter().chain(&frame.begins));
    let doubts: Vec<String> = worse.flat_map(|finding| finding.doubts.clone()).collect();
    doubts.join("\n")
}

// The rule for all: other bytes on the way, although nothing differs by more than the tolerance.

#[test]
fn other_bytes_that_begin_earlier_leave_a_doubt() {
    let one = |off: f64, picture_value: f64| {
        frame(0.4, picture_value).change("light", writes(picture(off, json!({}))))
    };
    let (good, bad) = (one(0.0, 0.6), one(0.13, 6.0));
    let report = report(&good, &bad);
    assert_eq!(named(&report), NOBODY);
    assert!(doubts(&report).contains("pass 3 \"light\""), "{report:?}");
    assert!(text(&good, &bad).contains("no difference seen, 0.3 x, but other bytes"));
}

#[test]
fn other_bytes_two_passes_before_leave_a_doubt() {
    let one = |off: f64, last: f64| {
        let content = |more: f64| writes(picture(more, json!({})));
        frame(0.4, 0.6)
            .change("light", content(off))
            .change("tone", content(off / 2.0))
            .texture("screen", None)
            .pass(1, "show", &["picture"], "screen", last)
    };
    let report = report(&one(0.0, 0.5), &one(0.09, 5.0));
    assert_eq!(named(&report), NOBODY);
    assert!(doubts(&report).contains("pass 3 \"light\""), "{report:?}");
}

#[test]
fn other_bytes_from_outside_leave_a_doubt() {
    let one = |off: f64, shadow: f64| {
        let mut file = frame(0.4, 0.6).change("shadow", writes(content(shadow)));
        line(&mut file, "outside", "geometry")["content"] = picture(off, json!({}));
        file
    };
    let report = report(&one(0.0, 0.3), &one(0.09, 3.0));
    assert_eq!(named(&report), NOBODY);
}

// 1. One wrong tile of an atlas is little for the atlas, and all for who reads that tile.

fn atlas(off: f64, light: f64, seen: Value) -> File {
    frame(light, 0.6)
        .change("shadow", writes(picture(off, json!({}))))
        .change("light", |light| {
            light["reads"][0]["part"] = json!({"rect": [16, 24, 4, 4]});
            if !seen.is_null() {
                light["reads"][0]["content"] = seen.clone();
            }
        })
}

#[test]
fn a_whole_atlas_does_not_clear_one_of_its_tiles() {
    let (good, bad) = (atlas(0.0, 0.4, Value::Null), atlas(0.09, 4.0, Value::Null));
    assert_eq!(named(&report(&good, &bad)), NOBODY);
    let (good, bad) = (no_hashes(good), no_hashes(bad));
    assert_eq!(named(&report(&good, &bad)), NOBODY);
}

#[test]
fn a_read_with_another_hash_is_not_thrown_away() {
    let seen = |hash: &str| json!({"pixels": 16, "hash": hash});
    let mut files = [atlas(0.0, 0.4, seen("a")), atlas(0.0, 4.0, seen("b"))];
    assert_eq!(named(&report(&files[0], &files[1])), NOBODY);
    // The same if the write was measured without a hash.
    for file in &mut files {
        let content = &mut line(file, "name", "shadow")["texture"];
        assert!(content.is_string() || content.is_null());
        *file = file.clone().change("shadow", |pass| {
            let content = pass["writes"][0]["content"].as_object_mut().unwrap();
            content.remove("hash");
        });
    }
    assert_eq!(named(&report(&files[0], &files[1])), NOBODY);
}

// 2. A sun makes the spread so large that it hides everything else.

/// `light` times a factor, with a sun in one cell. The lowest value is a tiny negative one.
fn sun(cell: f64, factor: f64, exposure: f64) -> File {
    let mut grid: Vec<f64> = (0..256).map(|i| 0.2 + f64::from(i) / 320.0).collect();
    grid[40] = cell;
    grid.iter_mut().for_each(|cell| *cell *= factor);
    let mean = grid.iter().sum::<f64>() / 256.0;
    let light = json!({
        "pixels": 4096, "lowest": [-0.001], "highest": [30.0 * cell * factor], "mean": [mean],
        "nan": [0], "infinite": [0], "negative": [1], "grid": [grid],
        "hash": format!("s{factor}"),
    });
    frame(0.4, exposure).change("light", writes(light))
}

#[test]
fn a_sun_does_not_hide_that_all_is_too_bright() {
    for (cell, factor) in [(600.0, 1.5), (600.0, 3.0), (6000.0, 1.5), (6000.0, 3.0)] {
        let (good, bad) = (sun(cell, 1.0, 0.6), sun(cell, factor, 6.0));
        assert_eq!(named(&report(&good, &bad)), ["light"], "{cell} {factor}");
        let (good, bad) = (no_hashes(good), no_hashes(bad));
        assert_eq!(named(&report(&good, &bad)), ["light"], "{cell} {factor}");
    }
}

#[test]
fn a_sun_does_not_hide_that_a_bright_place_is_black() {
    // One of the brightest cells but the sun is 0 in B, which has another size. `tone` makes that
    // larger.
    let one = |size: u64, cell: f64, exposure: f64| {
        let mut file = no_hashes(sun(6000.0, 1.0, exposure)).change("light", |light| {
            light["writes"][0]["content"]["grid"][0][255] = cell.into();
        });
        line(&mut file, "texture", "light")["size"] = json!([size, size]);
        file
    };
    let (good, bad) = (one(64, 0.996875, 0.6), one(48, 0.0, 6.0));
    assert_eq!(named(&report(&good, &bad)), NOBODY);
}

#[test]
fn a_sun_in_a_tiny_picture_covers_more_cells() {
    // The same sun in the corner, which covers 4 of 256 cells in one size and 12 in the other, as a
    // pixel is larger than a cell there. Its edge is darker.
    let one = |size: u64, sun: [[f64; 4]; 3]| {
        let mut grid: Vec<f64> = (0..256)
            .map(|i| 0.2 + f64::from((i + 128) % 256) / 320.0)
            .collect();
        for (row, cells) in sun.iter().enumerate() {
            let lit = cells.iter().enumerate().filter(|(_, cell)| **cell > 0.0);
            lit.for_each(|(x, cell)| grid[row * 16 + x] = *cell);
        }
        let mean = grid.iter().sum::<f64>() / 256.0;
        let light = json!({
            "pixels": size * size, "lowest": [0.2], "highest": [sun[2][2]], "mean": [mean],
            "nan": [0], "infinite": [0], "negative": [0], "grid": [grid],
        });
        let mut file = frame(0.4, size as f64).change("light", writes(light));
        line(&mut file, "texture", "light")["size"] = json!([size, size]);
        file
    };
    let bright = [1400.0; 4];
    let small = one(
        10,
        [
            [180.0, 180.0, 180.0, 1400.0],
            [180.0, 1400.0, 1400.0, 1400.0],
            bright,
        ],
    );
    let large = one(32, [[0.0; 4], [0.0; 4], [0.0, 3300.0, 3300.0, 3300.0]]);
    assert_eq!(named(&report(&large, &small)), NOBODY);
}

#[test]
fn a_threshold_that_jumps_is_not_named() {
    // `focus` writes 0.6 or 1.0, and what it reads differs by much less than the tolerance.
    let one = |light: f64, focus: f64| {
        let mut file = frame(light, 0.6)
            .texture("focus", None)
            .pass(1, "focus", &["light"], "focus", focus)
            .change("focus", |pass| {
                pass["writes"][0]["content"] =
                    json!({"pixels": 1, "common": {"value": [focus], "share": 1.0}});
            });
        line(&mut file, "texture", "focus")["size"] = json!([1, 1]);
        file
    };
    let mut bad = one(0.4001, 1.0);
    line(&mut bad, "texture", "light")["size"] = json!([48, 48]);
    assert_eq!(named(&report(&one(0.4, 0.6), &bad)), NOBODY);
    // Nothing can jump if every byte that it reads is the same.
    let (good, bad) = (one(0.4, 0.6), one(0.4, 1.0));
    assert_eq!(named(&report(&good, &bad)), ["focus"]);
}

// 3. Dynamic resolution on one side only.

#[test]
fn a_smaller_part_from_the_same_corner_is_no_other_place() {
    let whole = frame(0.4, 0.6);
    let part = whole.clone().change("depth", |depth| {
        depth["writes"][0]["part"] = json!({"rect": [0, 0, 48, 48]});
    });
    let part = part.change("light", |light| {
        light["reads"][1]["part"] = json!({"rect": [0, 0, 48, 48]});
    });
    for (a, b) in [(&whole, &part), (&part, &whole)] {
        assert_eq!(named(&report(a, b)), NOBODY);
        assert!(text(a, b).contains("48x48 at 0, 0"));
    }
}

#[test]
fn who_reads_more_than_what_was_drawn_is_not_named() {
    // `depth` draws too little, and `light` reads all of it.
    let whole = frame(0.4, 0.6).outside("depth", 0.9);
    let part = frame(4.0, 6.0).outside("depth", 0.9);
    let part = part.change("depth", |depth| {
        depth["writes"][0]["part"] = json!({"rect": [0, 0, 48, 48]});
    });
    for (a, b) in [(&whole, &part), (&part, &whole)] {
        assert!(!named(&report(a, b)).contains(&"light".to_owned()));
    }
}

// 4. A cascade in turns, and nobody says which frame it is.

#[test]
fn frames_without_a_number_may_draw_another_layer() {
    // Two layers are drawn in each frame, and one of the two others in turns.
    let one = |layer: u64| {
        let mut file = layers(1, [0, 1, 2, layer], 0.4);
        let mut faces = 0;
        file.0.retain(|line| {
            faces += usize::from(line["name"] == "face" && line["pass"].is_string());
            line["name"] != "face" || line["pass"].is_null() || faces != 3
        });
        let mut file = file.change("face", |face| face["name"] = "far face".into());
        for line in &mut file.0 {
            line.as_object_mut().unwrap().remove("frame");
        }
        file
    };
    for (a, b) in [(2, 3), (3, 2)] {
        assert_eq!(named(&report(&one(a), &one(b))), NOBODY);
    }
}

// 5. The fault was in a frame that nobody recorded.

#[test]
fn a_frame_that_is_missing_can_have_the_fault() {
    let later = |mut file: File| {
        for line in file.0.iter_mut().filter(|line| line["pass"].is_string()) {
            line["frame"] = (98 + 2 * line["frame"].as_u64().unwrap()).into();
        }
        file
    };
    let good = later(history(content(0.5), 0.4));
    let bad = later(history(content(0.5), 4.0));
    assert_eq!(named(&report(&good, &bad)), NOBODY);
    assert!(text(&good, &bad).contains("frame 101 is missing"));
}

// 6. A correct pass that only B has, and a reader that is broken.

#[test]
fn a_new_pass_is_given_together_with_its_reader() {
    let good = frame(0.4, 0.6);
    let mut bad = frame(0.4, 6.0);
    let tone = bad.0.pop().unwrap();
    bad = bad
        .texture("copied", None)
        .pass(1, "copy", &["light"], "copied", 0.4)
        // It measures something else, such as another part.
        .change("copy", writes(content(4.0)));
    bad.0.push(tone);
    bad = bad.change("tone", |tone| tone["reads"][0]["texture"] = "copied".into());
    let report = report(&good, &bad);
    let all: Vec<_> = report.frames[0].begins.iter().collect();
    assert_eq!(all.len(), 1);
    assert_eq!(named(&report), ["copy", "tone"]);
    assert!(
        all[0]
            .inputs
            .iter()
            .all(|input| input.state != "equal hash")
    );
}

// 7. Four writers that look alike, and a reader that binds them in another order.

fn four(order: [usize; 4], sum: f64, what: impl Fn(usize) -> (Value, Value)) -> File {
    let mut file = File::new().texture("geometry", None);
    for i in 0..4 {
        file = file.texture(&format!("c{i}"), None);
    }
    file = file.texture("sum", None).outside("geometry", 1.0);
    for i in 0..4 {
        let (content, constants) = what(i);
        file = file
            .pass(1, "cascade", &["geometry"], &format!("c{i}"), 0.5)
            .change("cascade", writes(content))
            .change("cascade", |pass| pass["constants"] = constants.clone());
    }
    let order = order.map(|i| format!("c{i}"));
    file.texture("depth", None)
        .pass(1, "depth", &["geometry"], "depth", 0.5)
        .pass(
            1,
            "light",
            &order.each_ref().map(String::as_str),
            "sum",
            sum,
        )
}

#[test]
fn writers_that_a_reader_binds_in_another_order_are_not_named() {
    let value = |i: usize| content([0.1, 0.3, 0.9, 2.7][i]);
    let by_hash = |i: usize| (value(i), json!({}));
    let by_constant = |i: usize| {
        let mut content = value(i);
        content.as_object_mut().unwrap().remove("hash");
        (content, json!({"cascade": i}))
    };
    let whats: [&dyn Fn(usize) -> (Value, Value); 2] = [&by_hash, &by_constant];
    for what in whats {
        let good = four([0, 1, 2, 3], 0.4, what);
        let bad = four([0, 2, 1, 3], 4.0, what);
        let report = report(&good, &bad);
        assert!(!named(&report).contains(&"cascade".to_owned()));
        assert!(doubts(&report).contains("in another order"), "{report:?}");
    }
}

// 8. Tiles at another place, and a reader that knows it.

/// Four passes draw one tile each, and `light` gets a constant that says where they are.
fn tiles(places: [u32; 4], picture: f64) -> File {
    let mut file = File::new();
    for texture in ["geometry", "atlas", "lit", "picture"] {
        file = file.texture(texture, None);
    }
    file = file.outside("geometry", 1.0);
    for (i, place) in places.into_iter().enumerate() {
        let name = format!("shadow {i}");
        let value = 0.3 + 0.1 * i as f64;
        file = file
            .pass(1, &name, &["geometry"], "atlas", value)
            .change(&name, |pass| {
                pass["writes"][0]["part"] = json!({"rect": [place * 16, 0, 16, 64]});
            });
    }
    file.pass(1, "light", &["atlas"], "lit", 0.4)
        .change("light", |light| {
            light["constants"] = json!({"places": places})
        })
        .pass(1, "tone", &["lit"], "picture", picture)
}

#[test]
fn a_tile_at_another_place_is_no_fault_if_its_reader_is_right() {
    let exchanged = tiles([1, 0, 2, 3], 6.0);
    assert_eq!(
        named(&report(&tiles([0, 1, 2, 3], 0.6), &exchanged)),
        ["tone"]
    );
}

// 9. What A read is not known.

#[test]
fn a_late_upload_does_not_blame_who_reads_too_early() {
    let one = |late: bool, depth: f64| {
        let mut file = File::new()
            .texture("source", None)
            .texture("vertices", None)
            .texture("old vertices", None)
            .texture("depth", None)
            .texture("sky", None)
            .outside("source", 1.0)
            .outside("old vertices", 1.0)
            .pass(1, "sky", &["source"], "sky", 0.2)
            .pass(1, "upload", &["source"], "vertices", 1.0)
            .change("upload", writes(Value::Null))
            .pass(1, "gbuffer", &["vertices"], "depth", depth);
        if late {
            let last = file.0.len() - 1;
            file.0.swap(last - 1, last);
            file = file.change("gbuffer", |pass| {
                pass["reads"][0]["texture"] = "old vertices".into();
            });
        }
        file
    };
    assert_eq!(named(&report(&one(false, 0.5), &one(true, 5.0))), NOBODY);
}

// 10. A layer that comes later.

#[test]
fn a_layer_that_was_not_written_yet_is_not_described() {
    let one = |light: f64| {
        let layer = |layer: u64| {
            move |pass: &mut Value| {
                pass["writes"][0]["part"] = json!({"layer": layer});
            }
        };
        frame(light, 0.6)
            .change("shadow", layer(0))
            .pass(2, "shadow", &["geometry"], "shadow", 0.3)
            .change("shadow", layer(1))
    };
    assert_eq!(named(&report(&one(0.4), &one(4.0))), NOBODY);
}

// 11. One count of a draw is little for a buffer, and all for what it draws.

fn indirect(args: f64, light: f64, change: impl Fn(&mut File)) -> File {
    let mut file = frame(light, 0.6);
    file = file.change("shadow", writes(picture(args, json!({}))));
    change(&mut file);
    no_hashes(file)
}

#[test]
fn figures_do_not_clear_a_buffer() {
    let slot = |file: &mut File| {
        *file = file.clone().change("light", |light| {
            light["reads"][0]["slot"] = "indirect arguments".into();
            light["reads"][1]["slot"] = "0".into();
        });
    };
    let format = |file: &mut File| {
        let mut lines = file.0.iter_mut();
        lines.find(|line| line["texture"] == "shadow").unwrap()["format"] = "R32_UINT".into();
    };
    let buffer = |file: &mut File| {
        let mut lines = file.0.iter_mut();
        let line = lines.find(|line| line["texture"] == "shadow").unwrap();
        line["format"] = "buffer".into();
        line.as_object_mut().unwrap().remove("size");
    };
    let changes: [&dyn Fn(&mut File); 3] = [&slot, &format, &buffer];
    for (i, change) in changes.into_iter().enumerate() {
        let (good, bad) = (indirect(0.0, 0.4, change), indirect(0.001, 4.0, change));
        assert_eq!(named(&report(&good, &bad)), NOBODY, "{i}");
    }
}

// 12. A promise of equal bytes, although a constant differs.

#[test]
fn a_promise_does_not_count_if_the_constants_of_a_group_differ() {
    let one = |seeds: [u64; 2]| {
        let mut file = frame(0.4, 0.6);
        file.0[0]["repeats"] = true.into();
        for seed in seeds {
            let to = format!("noise {seed}");
            file = file
                .texture(&to, None)
                .pass(1, "noise", &["geometry"], &to, 0.5)
                .change("noise", |pass| {
                    pass["constants"] = json!({"seed": seed});
                    pass["writes"][0]["content"]["hash"] = format!("n{seed}").into();
                });
        }
        for line in file.0.iter_mut().filter(|line| line["pass"].is_string()) {
            line["built"] = "x".into();
        }
        file
    };
    assert_eq!(named(&report(&one([1, 2]), &one([11, 12]))), NOBODY);
}

#[test]
fn a_promise_does_not_count_if_only_one_side_has_a_pass() {
    // Another seed is another name here, so nothing tells that these belong together.
    let one = |seed: u64| {
        let name = format!("noise {seed}");
        let mut file = frame(0.4, 0.6);
        file.0[0]["repeats"] = true.into();
        file = file
            .texture("noise", None)
            .texture("mixed", None)
            .pass(1, &name, &["geometry"], "noise", 0.5)
            .pass(1, "mix", &["noise"], "mixed", 0.5)
            .change("mix", |pass| {
                pass["writes"][0]["content"]["hash"] = format!("n{seed}").into();
            });
        for line in file.0.iter_mut().filter(|line| line["pass"].is_string()) {
            line["built"] = "x".into();
            if line["name"] == name {
                line["pass"] = if seed == 1 { "draw" } else { "dispatch" }.into();
                line["program"] = name.clone().into();
            }
        }
        file
    };
    assert_eq!(report(&one(1), &one(2)).frames[0].differ, 0);
}

// 13 to 17. What the report says.

#[test]
fn a_group_is_not_named_if_the_content_is_that_of_another_one_of_it() {
    // Two blurs that nothing tells apart. B draws them in another order, and knows little of one.
    let blurs = |values: [f64; 2]| {
        let file = frame(0.4, 0.6).texture("blurred", None);
        file.pass(1, "blur", &["light"], "blurred", values[0]).pass(
            1,
            "blur",
            &["light"],
            "blurred",
            values[1],
        )
    };
    let few = json!({"pixels": 4096, "negative": [0]});
    let (a, mut b) = (blurs([5.0, 0.4]), blurs([0.4, 5.0]));
    let first = b.0.iter().position(|line| line["name"] == "blur").unwrap();
    b.0[first]["writes"][0]["content"] = few;
    assert_eq!(named(&report(&a, &b)), NOBODY);
}

#[test]
fn outputs_with_other_bytes_are_counted() {
    let one = |off: f64| frame(0.4, 0.6).change("light", writes(picture(off, json!({}))));
    let text = text(&one(0.0), &one(0.09));
    assert!(text.contains("no known output differs by more than the tolerance"));
    assert!(
        text.contains("1 output has other bytes, but no difference was seen. The first one is that of pass 3 \"light\""),
        "{text}"
    );
}

#[test]
fn who_wrote_what_a_pass_saw_differently_is_in_the_range() {
    // `shadow` is said to be the same, but what `light` saw there is not. And `light` says that
    // it reads something else, too.
    let one = |seen: f64, light: f64| {
        frame(light, 0.6).change("light", |light| {
            light["reads"][0]["content"] = content(seen);
            light["reads"][0]["slot"] = "0".into();
            light["reads"][1]["slot"] = "1".into();
            light["more_reads"] = true.into();
        })
    };
    let good = one(0.3, 0.4).change("shadow", writes(Value::Null));
    let bad = one(3.0, 4.0).change("shadow", writes(Value::Null));
    for (good, bad) in [(good, bad), (one(0.3, 0.4), one(3.0, 4.0))] {
        let report = report(&good, &bad);
        assert_eq!(named(&report), NOBODY);
        let ranges = report.frames[0].ranges.iter();
        let mut all = ranges.flat_map(|range| range.between.iter().chain(&range.earlier));
        assert!(all.any(|pass| pass.name == "shadow"), "{report:?}");
    }
}

#[test]
fn with_equal_sizes_only_equal_parts_are_the_same_place() {
    let one = |x: u64| {
        frame(0.4, 0.6).change("light", |light| {
            light["writes"][0]["part"] = json!({"rect": [x, 0, 32, 32]});
        })
    };
    let text = text(&one(8), &one(9));
    assert!(text.contains("32x32 at 8, 0") && text.contains("32x32 at 9, 0"));
}

#[test]
fn another_texture_from_outside_is_a_binding() {
    let one = |bound: &str, light: f64| {
        let mut file = frame(light, light)
            .texture("wood", None)
            .texture("stone", None)
            .outside("wood", 0.2)
            .outside("stone", 0.9);
        // The pass comes after them.
        let at = file
            .0
            .iter()
            .position(|line| line["name"] == "light" && line["pass"].is_string());
        for _ in 0..2 {
            let pass = file.0.remove(at.unwrap());
            file.0.push(pass);
        }
        file.change("light", |light| {
            light["reads"]
                .as_array_mut()
                .unwrap()
                .push(json!({"texture": bound}));
        })
    };
    let (good, bad) = (one("wood", 0.4), one("stone", 4.0));
    assert_eq!(named(&report(&good, &bad)), ["light"]);
    let text = text(&good, &bad);
    assert!(!text.contains("IT DIFFERS ALREADY OUTSIDE"), "{text}");
    assert!(text.contains("wood from outside") && text.contains("stone from outside"));
}

#[test]
fn values_that_are_too_large_to_compare_differ() {
    let one = |value: f64| {
        let all = json!({
            "pixels": 4096, "lowest": [-value], "highest": [value], "mean": [0.0], "nan": [0],
            "infinite": [0], "negative": [0],
        });
        frame(0.4, 0.6).change("light", writes(all))
    };
    let report = report(&one(f64::MAX), &one(1.0));
    assert_ne!(report.frames[0].differ, 0);
}
