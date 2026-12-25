use super::*;
use ugv_trace::Recording;

/// The number of entries that grow with the uses or with the submissions.
fn kept(plan: &Plan) -> usize {
    let notes = &plan.notes;
    let submissions = notes.submissions.iter().map(|s| 1 + s.perhaps.len());
    notes.uses.len()
        + notes.batches.iter().map(|b| b.uses.len()).sum::<usize>()
        + submissions.sum::<usize>()
        + plan.later.values().map(BTreeMap::len).sum::<usize>()
        + plan.ops.values().map(Vec::len).sum::<usize>()
        + plan.shown.len()
}

#[test]
fn a_list_that_is_submitted_often_keeps_its_uses_once() {
    const USES: usize = 100;
    const SUBMISSIONS: usize = 1_000;
    let slot = |what: &str, id: usize, heap: usize| {
        format!(
            r#"{{"type":"{what}","resource":{id},"heap":{heap},"offset":{},"bytes":4096}}"#,
            id * 4096
        )
    };
    // The slot of a use is known, or it can be one of two, or it comes last of all.
    for (moved, late) in [(false, false), (true, false), (false, true)] {
        let mut text = vec![r#"{"ugv":1,"contains":["allocations","uses"]}"#.to_owned()];
        let allocate = (0..USES).map(|id| slot("slot-allocated", id, 0));
        text.extend(allocate.clone().filter(|_| !late));
        text.extend((0..USES).map(|id| {
            format!(r#"{{"type":"first-use","id":{id},"queue":0,"kind":"view","list":1}}"#)
        }));
        text.extend(
            (0..USES)
                .filter(|_| moved)
                .map(|id| slot("slot-allocated", id, 1)),
        );
        text.extend(
            (0..SUBMISSIONS)
                .map(|n| format!(r#"{{"type":"submitted","queue":0,"submission":{n},"list":1}}"#)),
        );
        text.extend(allocate.filter(|_| late));
        text.push(r#"{"type":"end"}"#.to_owned());
        let recording = Recording::read(text.join("\n").as_bytes()).unwrap();
        let records = recording.records();
        let mut plan = Plan::new(&records, &BTreeMap::new(), false);
        assert!(kept(&plan) <= 4 * (USES + SUBMISSIONS), "{}", kept(&plan));
        for (at, record) in records.iter().enumerate() {
            if matches!(record.what, Record::Input(Input::Submitted { .. })) {
                let accesses = plan.submitted(at);
                assert_eq!(accesses.len(), if moved || late { 0 } else { USES });
                assert_eq!(plan.after(at).len(), if moved { 2 * USES } else { 0 });
            } else {
                plan.after(at);
            }
            assert!(kept(&plan) <= 4 * (USES + SUBMISSIONS), "{}", kept(&plan));
        }
    }
}
