//! Which operations are derived from a recording.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use ugv_core::live::SystemClock;
use ugv_core::{
    BackendOp, Clock, Event, Misnamed, Nanos, Observed, Observer, Stage, Unclear, play_back,
};
use ugv_trace::{Recording, ResourceId};

#[derive(Default)]
struct Watch {
    ops: Mutex<Vec<BackendOp>>,
    finished: Mutex<bool>,
}

impl Observer for Watch {
    fn observe(&self, event: &Event) {
        match &event.what {
            Observed::Op(op) => self.ops.lock().unwrap().push(op.clone()),
            Observed::Begin(Stage::Finish) => *self.finished.lock().unwrap() = true,
            _ => {}
        }
    }
}

const HEAD: &str =
    r#"{"ugv":1,"contains":["resources","allocations","uses","submissions","shutdown"]}"#;
const END: &str = r#"{"type":"end"}"#;

fn watch(records: &str, end: &str) -> Arc<Watch> {
    let text = format!("{HEAD}\n{}\n{end}\n", records.trim());
    let recording = Recording::read(text.as_bytes()).unwrap();
    let watch = Arc::new(Watch::default());
    let observers: [Arc<dyn Observer>; 1] = [watch.clone()];
    play_back(&recording, &observers).unwrap();
    watch
}

/// The operations for a script in which every word is a record about resource 1 or queue
/// 0. With a number after a colon, it is about this command list.
fn ops(script: &str) -> Vec<BackendOp> {
    let slot = |what: &str, resource: u64, place: u64| {
        let offset = place * 4096;
        format!(
            r#"{{"type":"{what}","resource":{resource},"heap":0,"offset":{offset},"bytes":4096}}"#
        )
    };
    let named = |place: u64| {
        let offset = place * 4096;
        format!(r#"{{"type":"slot-used","resource":1,"queue":0,"heap":0,"offset":{offset}}}"#)
    };
    let mut submissions = 0;
    let records = script.split_whitespace().map(|word| {
        let (word, list) = word.split_once(':').unwrap_or((word, ""));
        let record = match word {
            "new" => r#"{"type":"resource-created","id":1,"desc":{"bytes":4096}}"#.to_owned(),
            "get-a" => slot("slot-allocated", 1, 0),
            "get-b" => slot("slot-allocated", 1, 1),
            "get-c" => slot("slot-allocated", 1, 2),
            "free-a" => slot("slot-freed", 1, 0),
            "free-b" => slot("slot-freed", 1, 1),
            "free-c" => slot("slot-freed", 1, 2),
            "other-gets-a" => slot("slot-allocated", 2, 0),
            "in-a" => named(0),
            "in-b" => named(1),
            "in-c" => named(2),
            "use" => r#"{"type":"first-use","id":1,"queue":0,"kind":"view"}"#.to_owned(),
            "submit" => {
                submissions += 1;
                format!(r#"{{"type":"submitted","queue":0,"submission":{submissions}}}"#)
            }
            "discard" => r#"{"type":"discarded","queue":0}"#.to_owned(),
            "discard-1" => r#"{"type":"discarded","queue":1}"#.to_owned(),
            "refused" => r#"{"type":"out-of-memory","requested_bytes":4096}"#.to_owned(),
            "dead" => r#"{"type":"resource-ended","resource":1}"#.to_owned(),
            "alive" => r#"{"type":"resource-revived","resource":1}"#.to_owned(),
            "release" => r#"{"type":"released","id":1}"#.to_owned(),
            "cover" => r#"{"type":"covered","id":1,"by":2}"#.to_owned(),
            "uncover" => r#"{"type":"uncovered","id":1,"by":2}"#.to_owned(),
            "destroy" => r#"{"type":"heap-destroyed","heap":0,"bytes":65536}"#.to_owned(),
            other => panic!("{other}"),
        };
        if list.is_empty() {
            record
        } else {
            record.replace('}', &format!(r#","list":{list}}}"#))
        }
    });
    let records: Vec<String> = records.collect();
    let watch = watch(&records.join("\n"), END);
    let ops = watch.ops.lock().unwrap();
    ops.clone()
}

/// For every submission, the slots that it uses, by the order of their allocation from 1.
/// A question mark means that it is not certain.
fn used(script: &str) -> Vec<String> {
    let mut used: Vec<BTreeMap<u64, bool>> = Vec::new();
    for op in ops(script) {
        match op {
            BackendOp::Submitted { accesses, .. } => {
                used.push(accesses.iter().map(|a| (a.placement.0, true)).collect());
            }
            BackendOp::UsesSlot {
                point,
                placement,
                unclear,
                ..
            } => {
                let slots = &mut used[point as usize - 1];
                let before = slots.insert(placement.0, unclear.is_none());
                assert_eq!(before, None, "{script}");
            }
            _ => {}
        }
    }
    let text = |slots: BTreeMap<u64, bool>| {
        let slots = slots.iter();
        let slots =
            slots.map(|(slot, certain)| format!("{slot}{}", if *certain { "" } else { "?" }));
        slots.collect::<Vec<_>>().join(" ")
    };
    used.into_iter().map(text).collect()
}

/// Every use, submission and so on belongs to list 1.
fn in_list(script: &str) -> String {
    let words = script.split_whitespace().map(|word| match word {
        "use" | "submit" | "discard" | "in-a" | "in-b" | "in-c" => format!("{word}:1"),
        _ => word.to_owned(),
    });
    words.collect::<Vec<_>>().join(" ")
}

#[test]
fn a_use_belongs_to_the_slot_at_the_time_of_the_use_or_to_the_next_one() {
    for (script, with_list, without) in [
        ("get-a use submit", "1", "1"),
        ("get-a use submit free-a", "1", "1"),
        ("use get-a submit", "1", "1"),
        ("get-a get-b use free-a submit", "2", "2"),
        ("use submit", "", ""),
        // Perhaps the work was thrown away, and then the slot freed.
        ("get-a use free-a submit", "1", "1?"),
        ("use get-a free-a submit", "1", "1?"),
        // A move that was cancelled, or the first slot is kept only for older work.
        ("get-a get-b free-b use free-a submit", "1?", "1?"),
        (
            "get-a get-b free-b use free-a get-b submit",
            "1? 3?",
            "1? 3?",
        ),
        ("get-a get-b free-b use alive free-a submit", "1", "1?"),
        // A move after the use. The code can change the recorded work.
        ("get-a use get-b free-a submit", "1? 2?", "1? 2?"),
        ("get-a use free-a get-b submit", "1? 2?", "1? 2?"),
        ("get-a use get-b use submit", "1? 2", "1? 2"),
        ("use get-a get-b submit", "1? 2?", "1? 2?"),
    ] {
        assert_eq!(used(script), [without], "{script}");
        assert_eq!(used(&in_list(script)), [with_list], "{script}");
    }
}

#[test]
fn a_named_slot_is_certain() {
    for (script, slots) in [
        // The resource has moved, and the work was changed or not.
        ("get-a use in-a get-b free-a submit", "1"),
        ("get-a use get-b in-a free-a submit", "1"),
        ("get-a use get-b in-b free-a submit", "2"),
        ("get-a use get-b free-a submit in-b", "2"),
        ("get-a use in-a get-b in-b free-a submit", "2"),
        // One name for all uses since the last one.
        ("get-a use use get-b in-b submit", "2"),
        ("get-a use in-a get-b use in-b submit", "1 2"),
        // Then only what was in the slot that was named last has changed.
        ("get-a use in-a get-b use in-b get-c in-c submit", "1 3"),
        // The memory came with or after the submission.
        ("use submit get-a in-a", "1"),
        ("get-a dead use submit get-b in-b", "2"),
        // The resource looked as if it was given up.
        ("get-a cover use in-a submit", "1"),
        // Memory was refused, but not for this use.
        ("use refused get-a in-a submit", "1"),
    ] {
        assert_eq!(used(&in_list(script)), [slots], "{script}");
    }
    // Without a list, the work can still have been thrown away before the release.
    assert_eq!(used("get-a use in-a get-b free-a submit"), ["1?"]);
    assert_eq!(used("get-a use get-b in-b free-a submit"), ["2"]);
    assert_eq!(used("use submit get-a in-a"), ["1"]);
    // Something that the resource does not have says nothing, and then nothing is certain.
    assert_eq!(used("get-a use in-b submit"), ["1?"]);
    assert_eq!(used("get-a use free-a other-gets-a in-a submit"), ["1?"]);
}

#[test]
fn a_name_that_cannot_be_used_is_told_and_counts_for_nothing() {
    let ignored = |script: &str| {
        let ignored = ops(script).into_iter().filter_map(|op| match op {
            BackendOp::NameIgnored { offset, why, .. } => Some((offset / 4096, why)),
            _ => None,
        });
        ignored.collect::<Vec<_>>()
    };
    assert_eq!(
        ignored("get-a use in-b submit in-c"),
        [(1, Misnamed::NoSlot), (2, Misnamed::NoSlot)]
    );
    let of_2 = Misnamed::SlotOf(ResourceId(2));
    assert_eq!(
        ignored("other-gets-a use get-b in-a in-b submit"),
        [(0, of_2)]
    );
    assert_eq!(ignored("get-a in-a use submit"), [(0, Misnamed::NoUse)]);
    assert_eq!(ignored("get-a use:1 in-a:2"), [(0, Misnamed::NoUse)]);
    assert_eq!(ignored("get-a use in-a in-a submit submit"), []);
    for (script, slots) in [
        ("get-a get-b use:1 in-c:1 submit:1", "1? 2?"),
        ("get-a get-b in-c:1 use:1 submit:1", "1? 2?"),
        ("get-a get-b use:1 in-c:1 in-a:1 submit:1", "1"),
        ("get-a get-b in-c:1 use:1 in-a:1 submit:1", "1"),
        ("get-a get-b use:1 in-a:1 in-c:1 submit:1", "1? 2?"),
        // The right one before the use, in another list, or without the list.
        ("get-a get-b in-a:1 use:1 submit:1", "1? 2?"),
        ("get-a get-b use:1 in-a:2 submit:1", "1? 2?"),
        // Another list and another record of the same list have nothing to do with it.
        ("get-a get-b in-c:2 use:1 submit:1", "2"),
    ] {
        assert_eq!(used(script), [slots], "{script}");
    }
    let script = "get-a in-c:1 use:1 submit:1 use:1 submit:1";
    assert_eq!(used(script), ["1?", "1"]);
    // The first use was perhaps moved with the second one. Only that one has the last name.
    let start = "get-a use:1 in-a:1 get-b use:1";
    let script = format!("{start} in-c:1 get-c in-c:1 submit:1");
    assert_eq!(used(&script), ["1? 2? 3"]);
    let script = format!("{start} in-c:1 in-c:1 get-c in-c:1 submit:1");
    assert_eq!(used(&script), ["1? 2? 3"]);
    // Two names in a row that are not known. The change is about the second use.
    let script = "get-a get-b use:1 in-c:1 use:1 in-c:1 in-b:1 submit:1";
    assert_eq!(used(script), ["1? 2"]);
    // A use of an older resource with the same id does not take the name.
    let script = "new use:1 release new use:1 get-a in-a:1 get-b in-c:1 submit:1";
    assert_eq!(used(script), ["1? 2?"]);
}

/// How far the queue is after each completion. `2` is certain, the code can know `(2)`, and
/// `2?` is perhaps finished.
fn how_far(ops: &[BackendOp]) -> String {
    let mut reached = 0;
    let told = ops.iter().filter_map(|op| match *op {
        BackendOp::FenceReached { point, .. } => {
            reached = point;
            Some(format!("{point}"))
        }
        BackendOp::FenceObserved { value, .. } => (value != reached).then(|| format!("({value})")),
        BackendOp::PerhapsFinished { point, .. } => Some(format!("{point}?")),
        _ => None,
    });
    told.collect::<Vec<_>>().join(" ")
}

#[test]
fn a_completion_that_is_not_the_only_one_finishes_one_list_for_certain() {
    // `S` is a submission and `F` a completion, all with the same number. `s` and `f` have
    // another number.
    let reach_with = |script: &str, end: &str| {
        let records = script.chars().map(|c| match c {
            'S' => r#"{"type":"submitted","queue":0,"submission":1}"#,
            's' => r#"{"type":"submitted","queue":0,"submission":2}"#,
            'f' => r#"{"type":"fence-completed","queue":0,"submission":2,"delay_ns":1}"#,
            _ => r#"{"type":"fence-completed","queue":0,"submission":1,"delay_ns":1}"#,
        });
        let watch = watch(&records.collect::<Vec<_>>().join("\n"), end);
        let ops = watch.ops.lock().unwrap();
        how_far(&ops)
    };
    let reach = |script: &str| reach_with(script, END);
    for (script, expected) in [
        ("SF", "1"),
        ("SFF", "1"),
        ("SFSF", "1 2"),
        // One for each.
        ("SSFF", "1 2? 2"),
        ("SSFFF", "1 2? 2"),
        ("SSSFFF", "1 3? 2 3? 3"),
        ("SSFSFF", "1 2? 2 3? 3"),
        // One is missing.
        ("SSSFF", "1 3? 2 3?"),
        // One for all, if later work is finished before another one comes.
        ("SSFsf", "2 3"),
        ("SSsFf", "2 3"),
        ("SSFs", "1 (2) 2?"),
        ("SSF", "1 (2) 2?"),
        // The number is used again, always in the same way.
        ("SSFsfSSFsfSSFsf", "2 3 5 6 8 9"),
        ("SSFFSSFF", "1 2? 2 3 4? 4"),
        ("SSFFSSF", "1 2? 2 3 (4) 4?"),
        // Without anything in between, the second one can be about the second list.
        ("SSFSSFSSF", "1 2? 2 4? 3 6?"),
        // The later work came before the last completion.
        ("SSSsFfS", "3 4"),
        // Other work lies between the lists, so they are not one submission.
        ("SSsSFf", "1 4? 3"),
        ("SsSF", "1 3?"),
        // The last completion of the first two came after the number was used again.
        ("SSsFSfFSFF", "1 2? 3 4? 4 5? 5"),
        // In turn, with one completion for all lists each time, or for each one.
        ("SSssFSSfssFSSf", "1 2? 3 4? 6? 4 8?"),
        ("SsFSfsFSf", "1 2 3 4"),
        // The second use begins after all work was finished, also if a late completion follows.
        ("SFSsfSFF", "1 3 4? 4"),
        // The earlier work never had one, so this one can be late.
        ("SsfSF", "2 3?"),
        ("SsfsfSF", "2 3 4?"),
        ("F", ""),
        ("FSF", "1"),
    ] {
        assert_eq!(reach(script), expected, "{script}");
    }
    // If records are missing, the second one can be among them.
    // The fences are read newest first, so the last completion of the earlier work follows.
    for (script, expected) in [
        ("SSFsfF", "1 2? 3"),
        ("SSSFsfFF", "1 3? 4"),
        // The last list was submitted after the first completion.
        ("SSFSsfFF", "1 2? 4"),
        // Other work has the number, and nothing tells which one this is about.
        ("SSFsfSF", "2 3 4"),
    ] {
        assert_eq!(reach(script), expected, "{script}");
    }
    let lost = r#"{"type":"end","dropped":1}"#;
    assert_eq!(reach_with("SSFsf", lost), "1 (2) 2? 3");
}

#[test]
fn the_time_tells_which_work_a_completion_is_about() {
    // `S5` is a submission after 5 ms, and `F7-5` a completion after 7 ms of what was
    // submitted after 5 ms, all with the same number. `s` and `f` have another one.
    let reach = |script: &str| {
        let ns = |ms: &str| (ms.parse::<f64>().unwrap() * 1e6) as u64;
        let records = script.split(' ').map(|record| {
            let number = 1 + u8::from(record.starts_with(char::is_lowercase));
            match record.split_once('-') {
                None => {
                    let t = ns(&record[1..]);
                    format!(r#"{{"t":{t},"type":"submitted","queue":0,"submission":{number}}}"#)
                }
                Some((at, since)) => {
                    let t = ns(&at[1..]);
                    let ran = t - ns(since);
                    format!(
                        r#"{{"t":{t},"type":"fence-completed","queue":0,"submission":{number},"delay_ns":{ran}}}"#
                    )
                }
            }
        });
        let watch = watch(&records.collect::<Vec<_>>().join("\n"), END);
        let ops = watch.ops.lock().unwrap();
        how_far(&ops)
    };
    for (script, expected) in [
        // The number is used again, also while the earlier work still runs.
        ("S0 F5-0 S10 F15-10", "1 2"),
        ("S0 S10 F15-0 S20 F25-10 F35-20", "1 2 3"),
        ("S0 S10 F15-0.5 S20 F25-10.5 F35-19.5", "1 2 3"),
        // The end is missing, or the time was measured from the first of two lists. What was
        // submitted after the last completion is not meant.
        ("S0 S10 F15-0 S20 F25-10 S30", "1 2 3?"),
        // Two lists each time, with one completion.
        (
            "S0 S0.1 S10 S10.1 F15-0.1 S20 S20.1 F25-10.1 F35-20.1",
            "2 4 5 (6) 6?",
        ),
        // The second completion of the first work comes after the number was used again.
        ("S0 S0 s1 F3-0 f3-1 S4 F5-0 F8-4", "1 2? 3 4"),
        // Later work with another number is over, which only its time tells.
        ("s0 s0 f3-0 S4 S4 s8 s8 F9-4 f12-8", "2 4 5 (6) 6?"),
        // They are too far apart, so the first completion can be about earlier work.
        (
            "S0 S2 S10 S12 F15-2 S20 S22 F25-12 F35-22",
            "1 4? 2 6? 3 6?",
        ),
        // And with one for each.
        (
            "S0 S0.1 S10 S10.1 F15-0 F15-0.1 F25-10 F35-10.1",
            "1 2? 2 3 4? 4",
        ),
        // One is missing: of three lists, or of the last ones.
        ("S0 S0.1 S0.2 S10 F15-0 F15-0.2 F25-10", "1 3? 2 3? 4"),
        // Each list is close to the one before.
        ("S0 S0.6 S1.2 S1.8 S10 F15-1.8 F25-10", "4 5"),
        // Both ends of the last group are close to a completion.
        ("S0 S0 S10 F10.2-0 F10.4-10 S10.6 F20-10", "2 3 4"),
        // It can be the only one for both, with the time from the first or the last.
        ("S0 S10 F15-0", "1 2?"),
        ("S0 S10 S20 F25-0 S30", "1 3?"),
        ("S0 S10 F15-10", "1 (2) 2?"),
        // Short work, too.
        (
            "S0 S0 F0.4-0 S10 S10 F10.3-10 S20 S20 F20.4-20",
            "2 4 5 (6) 6?",
        ),
        // The time is off by a quarter of the distance, or by more.
        ("S0 S10 F15-2.5 F16-12.5", "1 2"),
        ("S0 S10 F15-2.6 F16-10", "1 2? 2"),
        ("S0 S10 F15-0 F16-12.6", "1 2? 2"),
        ("S0 S10 S30 F35-0 F36-14.9 F37-30", "1 3? 2 3? 3"),
        // The time is wrong or does not tell enough.
        ("S0 S10 F15-5 F16-10", "1 2? 2"),
        ("S0 S0.5 F15-0 F16-0.5", "1 2? 2"),
        ("S0 S10 F15-10 F16-0", "1 2? 2"),
        ("S0 S10 F15-5", "1 (2) 2?"),
        // Two are about the first list, or about the last one, and so on.
        ("S0 S10 F15-0 F16-0", "1 2? 2"),
        ("S0 S10 F15-10 F16-10", "1 2? 2"),
        ("S0 S6 S10 F20-0 F46-6 F46-6", "1 3? 2 3? 3"),
        // The first one is about the second list, so it is late, or one was forgotten.
        ("S0 S10 S20 F25-10 F35-20", "1 3? 2 3?"),
        // Something that comes later cannot be meant.
        ("S0 S0 S0 F3-0 F5-4.3 S5.5", "1 3? 2 3?"),
        // Nothing was measured.
        ("S0 S10 F11-11 S20 F21-21 F22-22", "1 2? 2 3? 3"),
        ("S0 F2-2 S16 S16 F17-17 S32 F33-33", "1 2 3? 3 4?"),
    ] {
        assert_eq!(reach(script), expected, "{script}");
    }
}

#[test]
fn a_time_from_the_first_list_does_not_matter_if_there_is_only_one_completion() {
    // Submissions after 0, 2 and 4 ms, and completions with the time when the work began.
    // `s` and `f` have the number 2.
    let reach = |script: &str, end| {
        const MS: u64 = 1_000_000;
        let mut now = 0;
        let mut records = Vec::new();
        for record in script.split(' ') {
            let (what, since) = record.split_at(1);
            let submission = 1 + u8::from(what.chars().all(char::is_lowercase));
            if what.eq_ignore_ascii_case("s") {
                records.push(format!(
                    r#"{{"t":{now},"type":"submitted","queue":0,"submission":{submission}}}"#
                ));
                now += 2 * MS;
            } else {
                let at = now + 20 * MS;
                let delay = at - since.parse::<u64>().unwrap() * MS;
                records.push(format!(
                    r#"{{"t":{at},"type":"fence-completed","queue":0,"submission":{submission},"delay_ns":{delay}}}"#
                ));
            }
        }
        let watch = watch(&records.join("\n"), end);
        let ops = watch.ops.lock().unwrap();
        how_far(&ops)
    };
    let lost = r#"{"type":"end","dropped":1}"#;
    // Later work is finished, so no other completion can come.
    assert_eq!(reach("S S F0 s f4", END), "2 3");
    assert_eq!(reach("S S S F0 s f6", END), "3 4");
    // It can come, or is lost.
    assert_eq!(reach("S S F0", END), "1 2?");
    assert_eq!(reach("S S F0 s f4", lost), "1 2? 3");
    // The fences are read newest first, so the completion of the second list follows.
    assert_eq!(reach("S S F0 s f4 F2", END), "1 3");
    // That one can also be about work that has the number again.
    assert_eq!(reach("S S F0 s S f4 F6", END), "1 2? 3 4?");
    // The time names the first submission. With other work between, the others are not lists
    // of the same one.
    assert_eq!(reach("S s S F0 f2 s f6", END), "1 2 4");
    assert_eq!(reach("S s S F0 f2", END), "1 2");
    // The first two are, and the program used the number again.
    assert_eq!(reach("S S s S F0", END), "1 2?");
    assert_eq!(reach("S S s S F0 f2", END), "1 2? 3");
}

#[test]
fn a_name_that_comes_late_belongs_to_the_newest_work_that_it_fits() {
    // The second submission is about something else.
    assert_eq!(used("get-a dead use submit in-a submit"), ["1", ""]);
    assert_eq!(used("get-a use submit get-b use in-b submit"), ["1", "2"]);
    // The first use has its slot already.
    assert_eq!(
        used("get-a use submit use get-b in-b in-b submit"),
        ["1", "2"]
    );
    // It is not the answer for work that had none, or can mean either.
    let start = "get-a cover use:1 submit:1 refused use:1 get-b in-b:1";
    assert_eq!(used(&format!("{start} get-c in-c:1 submit:1")), ["1?", "3"]);
    assert_eq!(used(&format!("{start} in-a:1 submit:1")), ["1?", "1? 2?"]);
    // An older slot, for work without a list.
    assert_eq!(used("get-a get-b use submit in-a"), ["1"]);
    // A list that is recorded again is another one.
    assert_eq!(
        used("get-a use:1 in-a:1 submit:1 use:1 get-b in-b:1 submit:1"),
        ["1", "2"]
    );
}

#[test]
fn a_use_of_a_resource_that_was_given_up_is_not_certain() {
    for (script, slots) in [
        ("get-a dead use submit", "1?"),
        ("get-a release use submit", "1?"),
        ("get-a cover use submit", "1?"),
        ("get-a dead use free-a get-b submit", "1? 2?"),
        ("get-a cover use get-b free-a submit", "1? 2?"),
        ("get-a dead use free-a submit", "1?"),
        // The code keeps the slot, so it has heard of the use.
        ("get-a dead use alive submit", "1"),
        ("get-a dead use alive free-a submit", "1"),
        ("get-a dead use alive free-a get-b submit", "1? 2?"),
        // It was wanted already.
        ("get-a dead alive use submit", "1"),
        ("get-a cover uncover use submit", "1"),
        // Without memory, there is only the next slot.
        ("get-a cover free-a use get-b submit", "2"),
        ("get-a dead free-a use get-b submit", "2"),
        // The code has answered the first use.
        ("get-a cover use get-b free-a use submit", "1? 2"),
        // It only moved a resource that is covered.
        ("get-a cover get-b free-a use submit", "2?"),
        // Dead only after the use, so the code knew.
        ("get-a use dead free-a submit", "1"),
        ("get-a use cover submit", "1"),
    ] {
        assert_eq!(used(&in_list(script)), [slots], "{script}");
    }
    // Once a use was submitted, the application wants the resource again.
    let script = "get-a cover use submit use submit";
    assert_eq!(used(script), ["1?", "1"]);
    // But not if it was covered after that use, or if the code did not react.
    let script = "get-a cover use uncover cover submit use submit";
    assert_eq!(used(script), ["1?", "1?"]);
    assert_eq!(used("get-a dead use submit use submit"), ["1?", "1?"]);
}

#[test]
fn a_use_without_memory_may_be_left_out() {
    for (script, slots) in [
        ("use refused get-a submit", "1?"),
        ("use cover get-a submit", "1?"),
        ("use submit get-a", "1?"),
        // The second use got the memory.
        ("use refused use get-a submit", "1"),
        // What happened before the use does not matter.
        ("refused use get-a submit", "1"),
        ("get-a use refused submit", "1"),
    ] {
        assert_eq!(used(&in_list(script)), [slots], "{script}");
    }
    // Another list got it.
    let script = "use:1 refused use:2 get-a submit:1 submit:2";
    assert_eq!(used(script), ["1?", "1"]);
    // Only the next slot can be meant after the submission.
    assert_eq!(used("use submit get-a get-b"), ["1?"]);
    assert_eq!(used("use discard get-a submit"), [""]);
}

#[test]
fn uses_end_with_the_submission_or_when_they_are_thrown_away() {
    assert_eq!(used("get-a use submit submit"), ["1", ""]);
    assert_eq!(used("get-a use discard-1 submit"), ["1"]);
    // Without a list, perhaps something else was thrown away.
    assert_eq!(used("get-a use discard submit submit"), ["1?", ""]);
    assert_eq!(used("get-a use discard use submit"), ["1"]);
    assert_eq!(used("get-a use:1 discard:1 submit:2 submit:1"), ["", ""]);
}

#[test]
fn each_list_has_its_own_uses() {
    let script = "get-a get-b use:1 free-b use:2 in-a:2 submit:2 submit:1";
    assert_eq!(used(script), ["1", "2"]);
    let script = "get-a use:1 use:2 discard:1 submit:2 submit:1";
    assert_eq!(used(script), ["1", ""]);
}

#[test]
fn a_list_that_is_submitted_again_uses_the_same_slots() {
    assert_eq!(used("get-a use:1 submit:1 submit:1"), ["1", "1"]);
    // Also if the resource has another one by then.
    let script = "get-a use:1 submit:1 get-b free-a submit:1";
    assert_eq!(used(script), ["1", "1"]);
    // Unless the recording says something else. If that is the first name, the first
    // submission perhaps used this slot, too.
    let script = "get-a use:1 submit:1 get-b in-b:1 submit:1";
    assert_eq!(used(script), ["1? 2?", "2"]);
    let script = "get-a use:1 in-a:1 submit:1 get-b in-b:1 submit:1";
    assert_eq!(used(script), ["1", "2"]);
    // A new use begins a new list. Resetting it does the same.
    let script = "get-a use:1 submit:1 get-b use:1 submit:1";
    assert_eq!(used(script), ["1", "2"]);
    let script = "get-a use:1 submit:1 discard:1 submit:1";
    assert_eq!(used(script), ["1", ""]);
    // A name after that is about the work before it.
    let script = "get-a get-b use:1 submit:1 use:1 discard:1 in-a:1";
    assert_eq!(used(script), ["1"]);
}

#[test]
fn nothing_is_certain_where_lists_are_mixed() {
    assert_eq!(used("get-a use submit:1"), [""]);
    assert_eq!(used("get-a use:1 submit:1 submit"), ["1?", "1?"]);
    // The slot was freed before the submission that names the list.
    let script = "get-a use:1 submit free-a submit:2 submit:1";
    assert_eq!(used(script), ["1?", "1?", "1?"]);
}

#[test]
fn it_is_told_who_got_the_memory_before_the_submission() {
    let taken = |script: &str| {
        let takers = ops(script).into_iter().filter_map(|op| match op {
            BackendOp::UsesSlot {
                taken_by, unclear, ..
            } => Some((taken_by.map(|id| id.0), unclear)),
            _ => None,
        });
        takers.collect::<Vec<_>>()
    };
    let start = "get-a use:1 free-a";
    let end = "submit:1 other-gets-a";
    assert_eq!(
        taken(&format!("{start} other-gets-a {end}")),
        [(Some(2), None)]
    );
    assert_eq!(taken(&format!("{start} {end}")), [(None, None)]);
    // The same resource in the same place takes nothing from itself.
    assert_eq!(taken(&format!("{start} get-a {end}")).len(), 2);
    assert_eq!(
        taken("new get-a use:1 release free-a new get-a submit:1")[0].0,
        Some(1)
    );
    // A heap that goes takes the memory with it, but does not hide who had it.
    let gone = |script: &str| {
        let mut ops = ops(script).into_iter();
        ops.any(|op| matches!(op, BackendOp::UsesSlot { heap_gone, .. } if heap_gone))
    };
    let destroyed = format!("{start} destroy {end}");
    assert_eq!(taken(&destroyed), [(None, None)]);
    assert!(gone(&destroyed));
    assert!(!gone(&format!("{start} other-gets-a destroy {end}")));
    assert!(!gone(&format!("{start} {end} destroy")));
    assert_eq!(
        taken(&format!("{start} other-gets-a destroy {end}")),
        [(Some(2), None)]
    );
    // Work that is submitted again.
    let script = "get-a use:1 submit:1 free-a other-gets-a submit:1";
    assert_eq!(taken(script), [(Some(2), None)]);
    let script = "get-a use free-a other-gets-a submit";
    assert_eq!(taken(script), [(Some(2), Some(Unclear::NoList))]);
}

/// Which slots have to stay for recorded work, in the order of the reports. `+` begins
/// and `-` ends.
fn held(script: &str) -> String {
    let text = |sign: char, slot: u64, unclear: Option<Unclear>| {
        format!("{sign}{slot}{}", if unclear.is_some() { "?" } else { "" })
    };
    let ops = ops(script).into_iter().filter_map(|op| match op {
        BackendOp::Recorded { placement, unclear } => Some(text('+', placement.0, unclear)),
        BackendOp::RecordedOver { placement, unclear } => Some(text('-', placement.0, unclear)),
        BackendOp::Submitted { point, .. } => Some(format!("s{point}")),
        _ => None,
    });
    ops.collect::<Vec<_>>().join(" ")
}

#[test]
fn a_dead_slot_is_held_until_the_first_submission() {
    assert_eq!(held("get-a use:1 dead submit:1 submit:1"), "+1 s1 -1 s2");
    assert_eq!(held("get-a use:1 dead discard:1"), "+1 -1");
    assert_eq!(held("get-a use:1 submit:2 dead"), "+1 s1");
    // Not after that, and not if it is not dead or was freed.
    assert_eq!(held("get-a use:1 submit:1 dead submit:1"), "s1 s2");
    assert_eq!(held("get-a use:1 submit:1"), "s1");
    assert_eq!(held("get-a use:1 dead free-a submit:1"), "+1 s1");
    // Perhaps it was thrown away, perhaps not.
    assert_eq!(held("get-a use dead discard submit"), "+1 -1 +1? s1 -1?");
    assert_eq!(held("get-a use dead discard"), "+1 -1");
    // The work uses another slot from then on.
    let script = "get-a use:1 in-a:1 get-b dead in-b:1 submit:1";
    assert_eq!(held(script), "+1 -1 +2 s1 -2");
    // Until it moves, the use certainly means the first one.
    let script = "get-a use:1 dead get-b dead submit:1";
    assert_eq!(held(script), "+1 -1 +1? +2? s1 -1? -2?");
}

#[test]
fn a_new_resource_with_an_old_id_does_not_use_the_old_slot() {
    assert_eq!(used("new get-a release new use get-b submit"), ["2"]);
    assert_eq!(used("new get-a new use submit"), [""]);
    assert_eq!(used("get-a release new use submit"), [""]);
    // The other way round, too.
    let script = "new get-a cover use:1 release new free-a get-b submit:1";
    assert_eq!(used(script), ["1?"]);
    let script = "new get-a use:1 release new free-a get-b submit:1";
    assert_eq!(used(script), ["1"]);
    assert_eq!(used("new use release new get-a submit"), [""]);
    // The creation was only recorded late.
    assert_eq!(used("get-a cover new use submit"), ["1?"]);
    assert_eq!(used("get-a new use submit"), ["1"]);
}

#[test]
fn a_recording_that_is_not_whole_has_no_shutdown() {
    let finished = |end: &str| {
        let records = r#"{"type":"submitted","queue":0,"submission":1}"#;
        *watch(records, end).finished.lock().unwrap()
    };
    assert!(finished(END));
    assert!(!finished(""));
    assert!(!finished(r#"{"type":"end","records":1,"dropped":3}"#));
}

#[test]
fn a_long_recording_takes_no_longer_for_each_record() {
    // Two or three submissions are in flight, with exact times. Every second one has the same
    // number, and the program reads its fences newest first.
    let numbers = |n: u64| {
        let mut records = Vec::new();
        let mut running = Vec::new();
        for i in 0..n {
            let t = i * 5_000_000;
            let number = if i % 2 == 0 { 1 } else { i + 2 };
            records.push(format!(
                r#"{{"t":{t},"type":"submitted","queue":0,"submission":{number}}}"#
            ));
            running.push((t, number));
            if i % 2 == 0 && i > 0 {
                for (since, number) in running.drain(..2).rev() {
                    let (t, ran) = (t + 1_000_000, t + 1_000_000 - since);
                    records.push(format!(
                        r#"{{"t":{t},"type":"fence-completed","queue":0,"submission":{number},"delay_ns":{ran}}}"#
                    ));
                }
            }
        }
        records.join("\n")
    };
    // Each work without a list has a late name.
    let names = |n: u64| {
        let mut records = vec![
            r#"{"type":"slot-allocated","resource":1,"heap":0,"offset":0,"bytes":65536}"#
                .to_owned(),
        ];
        for i in 1..=n {
            records.push(format!(
                r#"{{"type":"first-use","id":1,"queue":0,"kind":"view"}}
                {{"type":"submitted","queue":0,"submission":{i}}}
                {{"type":"slot-used","resource":1,"queue":0,"heap":0,"offset":0}}
                {{"type":"fence-completed","queue":0,"submission":{i},"delay_ns":1}}"#
            ));
        }
        records.join("\n")
    };
    // One submission uses many resources, and all the names are late.
    let large = |n: u64| {
        let mut records = Vec::new();
        for i in 1..=n {
            records.push(format!(
                r#"{{"type":"slot-allocated","resource":{i},"heap":{i},"offset":0,"bytes":65536}}"#
            ));
        }
        for i in 1..=n {
            records.push(format!(
                r#"{{"type":"first-use","id":{i},"queue":0,"kind":"view"}}"#
            ));
        }
        records.push(r#"{"type":"submitted","queue":0,"submission":1}"#.to_owned());
        for i in 1..=n {
            records.push(format!(
                r#"{{"type":"slot-used","resource":{i},"queue":0,"heap":{i},"offset":0}}"#
            ));
        }
        records.join("\n")
    };
    // An id is used again and again, and the names do not fit. Half as often is enough.
    let ids = |n: u64| {
        let round = |i: u64| {
            format!(
                r#"{{"type":"resource-created","id":1,"desc":{{"bytes":65536}}}}
                {{"type":"slot-allocated","resource":1,"heap":0,"offset":0,"bytes":65536}}
                {{"type":"first-use","id":1,"queue":0,"kind":"view"}}
                {{"type":"slot-used","resource":1,"queue":0,"heap":0,"offset":4096}}
                {{"type":"submitted","queue":0,"submission":{i}}}
                {{"type":"fence-completed","queue":0,"submission":{i},"delay_ns":10000}}
                {{"type":"slot-freed","resource":1,"heap":0,"offset":0,"bytes":65536}}
                {{"type":"released","id":1}}"#
            )
        };
        (1..=n / 2).map(round).collect::<Vec<_>>().join("\n")
    };
    // Work is thrown away again and again, and there are no names.
    let thrown = |n: u64| {
        let mut records = vec![
            r#"{"type":"slot-allocated","resource":1,"heap":0,"offset":0,"bytes":65536}"#
                .to_owned(),
        ];
        for i in 1..=n {
            records.push(format!(
                r#"{{"type":"first-use","id":1,"queue":0,"kind":"view"}}
                {{"type":"discarded","queue":0}}
                {{"type":"first-use","id":1,"queue":0,"kind":"view"}}
                {{"type":"submitted","queue":0,"submission":{i}}}
                {{"type":"fence-completed","queue":0,"submission":{i},"delay_ns":9000}}"#
            ));
        }
        records.join("\n")
    };
    let shapes: [&dyn Fn(u64) -> String; 5] = [&numbers, &names, &large, &ids, &thrown];
    for (shape, records) in shapes.into_iter().enumerate() {
        // The best of several runs, as something else can slow down any of them.
        let time = |n: u64| -> Nanos {
            let text = format!("{HEAD}\n{}\n{END}\n", records(n));
            let recording = Recording::read(text.as_bytes()).expect("a valid recording");
            let runs = (0..5).map(|_| {
                let clock = SystemClock::new();
                play_back(&recording, &[]).expect("few queues");
                clock.now()
            });
            runs.min().unwrap()
        };
        let (short, long) = (time(4_000), time(64_000));
        // It would be 256 times with the square of the length.
        assert!(long < 60 * short, "{shape}: {short} ns, {long} ns");
    }
}
