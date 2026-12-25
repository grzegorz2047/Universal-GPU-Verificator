//! Which operations are derived from a recording.

use std::sync::{Arc, Mutex};
use ugv_core::{Access, BackendOp, Event, Observed, Observer, Stage, play_back};
use ugv_trace::Recording;

#[derive(Default)]
struct Watch {
    /// The placements that each submission uses.
    submissions: Mutex<Vec<Vec<u64>>>,
    finished: Mutex<bool>,
}

impl Observer for Watch {
    fn observe(&self, event: &Event) {
        match &event.what {
            Observed::Op(BackendOp::Submitted { accesses, .. }) => {
                let used = |a: &Access| a.placement.0;
                let used = accesses.iter().map(used).collect();
                self.submissions.lock().unwrap().push(used);
            }
            Observed::Begin(Stage::Finish) => *self.finished.lock().unwrap() = true,
            _ => {}
        }
    }
}

const HEAD: &str =
    r#"{"ugv":1,"contains":["resources","allocations","uses","submissions","shutdown"]}"#;
const NONE: Vec<u64> = Vec::new();
const END: &str = r#"{"type":"end"}"#;

fn watch(records: &str, end: &str) -> Arc<Watch> {
    let text = format!("{HEAD}\n{}\n{end}\n", records.trim());
    let recording = Recording::read(text.as_bytes()).unwrap();
    let watch = Arc::new(Watch::default());
    let observers: [Arc<dyn Observer>; 1] = [watch.clone()];
    play_back(&recording, &observers).unwrap();
    watch
}

/// The slots, by the order of their allocation from 1, that each submission uses.
/// In `script`, every word is a record about resource 1 or queue 0.
fn used(script: &str) -> Vec<Vec<u64>> {
    let slot = |what: &str, place: u64| {
        let offset = place * 4096;
        format!(r#"{{"type":"{what}","resource":1,"heap":0,"offset":{offset},"bytes":4096}}"#)
    };
    let records = script.split_whitespace().map(|word| match word {
        "new" => r#"{"type":"resource-created","id":1,"desc":{"bytes":4096}}"#.to_owned(),
        "get-a" => slot("slot-allocated", 0),
        "get-b" => slot("slot-allocated", 1),
        "free-a" => slot("slot-freed", 0),
        "free-b" => slot("slot-freed", 1),
        "use" => r#"{"type":"first-use","id":1,"queue":0,"kind":"view"}"#.to_owned(),
        "submit" => r#"{"type":"submitted","queue":0,"submission":1}"#.to_owned(),
        "discard" => r#"{"type":"discarded","queue":0}"#.to_owned(),
        "discard-1" => r#"{"type":"discarded","queue":1}"#.to_owned(),
        "dead" => r#"{"type":"resource-ended","resource":1}"#.to_owned(),
        "alive" => r#"{"type":"resource-revived","resource":1}"#.to_owned(),
        "release" => r#"{"type":"released","id":1}"#.to_owned(),
        "cover" => r#"{"type":"covered","id":1,"by":2}"#.to_owned(),
        "uncover" => r#"{"type":"uncovered","id":1,"by":2}"#.to_owned(),
        other => panic!("{other}"),
    });
    let records: Vec<String> = records.collect();
    let watch = watch(&records.join("\n"), END);
    let submissions = watch.submissions.lock().unwrap();
    submissions.clone()
}

#[test]
fn a_use_belongs_to_the_slot_at_the_time_of_the_use_or_to_the_next_one() {
    for (script, slots) in [
        ("get-a use submit", vec![1]),
        ("get-a use free-a submit", vec![1]),
        ("use get-a free-a submit", vec![1]),
        ("get-a use get-b free-a submit", vec![1]),
        ("get-a use free-a get-b submit", vec![1]),
        ("get-a get-b use free-a submit", vec![2]),
        ("get-a use get-b use submit", vec![1, 2]),
        ("use submit", NONE),
        // A move that was cancelled.
        ("get-a get-b free-b use free-a submit", vec![1]),
    ] {
        assert_eq!(used(script), [slots], "{script}");
    }
}

#[test]
fn a_use_that_the_code_had_not_heard_of_moves_on_to_the_next_slot() {
    for (script, slot) in [
        ("get-a dead use free-a get-b submit", 2),
        ("get-a release use free-a get-b submit", 2),
        ("get-a cover use free-a get-b submit", 2),
        ("get-a dead use free-a submit", 1),
        ("get-a dead use alive free-a get-b submit", 1),
        ("get-a dead alive use free-a get-b submit", 1),
        ("get-a cover uncover use free-a get-b submit", 1),
        // The new slot comes first.
        ("get-a dead use get-b free-a submit", 2),
        ("get-a release use get-b free-a submit", 2),
        ("get-a cover use get-b free-a submit", 2),
        // The code has answered the use, so it knew when it freed the slot.
        ("get-a cover free-a use get-b free-b get-a submit", 2),
        ("get-a cover use get-b free-a use free-b get-a submit", 2),
        // It only moved a resource that is covered.
        ("get-a cover get-b free-a use free-b get-a submit", 3),
        // Revived without memory.
        ("get-a dead use free-a alive get-b submit", 2),
        // Dead only after the use, so the code knew.
        ("get-a use dead free-a get-b submit", 1),
        ("get-a cover dead free-a get-b use free-b get-a submit", 2),
    ] {
        let slots = used(script);
        assert!(
            slots[0].iter().all(|used| *used == slot),
            "{script}: {slots:?}"
        );
        assert!(!slots[0].is_empty(), "{script}");
    }
}

#[test]
fn uses_end_with_the_submission_or_when_they_are_thrown_away() {
    assert_eq!(used("get-a use submit submit"), [vec![1], NONE]);
    assert_eq!(used("get-a use discard submit"), [NONE]);
    assert_eq!(used("use discard get-a submit"), [NONE]);
    assert_eq!(used("get-a use discard use submit"), [vec![1]]);
    assert_eq!(used("get-a use discard-1 submit"), [vec![1]]);
}

#[test]
fn a_new_resource_with_an_old_id_does_not_use_the_old_slot() {
    assert_eq!(used("new get-a release new use get-b submit"), [vec![2]]);
    assert_eq!(used("new get-a new use submit"), [NONE]);
    assert_eq!(used("get-a release new use submit"), [NONE]);
    // The other way round, too.
    let script = "new get-a cover use release new free-a get-b submit";
    assert_eq!(used(script), [vec![1]]);
    assert_eq!(used("new use release new get-a submit"), [NONE]);
    // The creation was only recorded late.
    assert_eq!(used("get-a cover new use submit"), [vec![1]]);
    assert_eq!(used("get-a new use submit"), [vec![1]]);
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
