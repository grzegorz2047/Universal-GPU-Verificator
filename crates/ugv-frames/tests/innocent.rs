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
    let bad = array([Some(0.5), Some(5.0)], Some(0.3), [0.4, 4.0]);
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
        assert_eq!(named, NOBODY, "with a grid: {grid}");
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
