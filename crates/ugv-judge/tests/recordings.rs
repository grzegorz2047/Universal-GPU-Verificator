//! Recordings in text form, judged as they are.

use std::sync::Arc;
use ugv_core::{Observer, play_back};
use ugv_judge::{Judge, JudgeConfig, Rule, Status, Verdict};
use ugv_trace::Recording;

const SMALLEST: &str = r#"{"ugv":1,"contains":["allocations","submissions","fences","shutdown"]}"#;

fn judge(head: &str, records: &[&str]) -> Verdict {
    judge_with_end(head, records, r#"{"type":"end"}"#)
}

fn judge_with_end(head: &str, records: &[&str], end: &str) -> Verdict {
    let text = format!("{head}\n{}\n{end}\n", records.join("\n"));
    let recording = Recording::read(text.as_bytes()).expect("a valid recording");
    let judge = Arc::new(Judge::new(JudgeConfig::for_recording(&recording)));
    let observers: [Arc<dyn Observer>; 1] = [judge.clone()];
    play_back(&recording, &observers).expect("few queues");
    judge.verdict()
}

fn passed(verdict: &Verdict) -> Vec<Rule> {
    let rules = verdict.rules.iter();
    let rules = rules.filter(|(_, s)| matches!(s, Status::Passed { .. }));
    rules.map(|(rule, _)| *rule).collect()
}

/// The rules that are broken, each with the number of violations.
fn broken(verdict: &Verdict) -> Vec<(Rule, u64)> {
    let rules = verdict.rules.iter();
    let times = |(rule, s): &(Rule, Status)| match s {
        Status::Broken { times } => Some((*rule, *times)),
        _ => None,
    };
    rules.filter_map(times).collect()
}

fn why(verdict: &Verdict, rule: Rule) -> &'static str {
    match verdict.status(rule) {
        Some(Status::Skipped { why }) => why,
        other => panic!("{rule}: {other:?}"),
    }
}

const A: &str = r#"{"type":"slot-allocated","resource":1,"heap":0,"offset":0,"bytes":65536}"#;
const FREE_A: &str = r#"{"type":"slot-freed","resource":1,"heap":0,"offset":0,"bytes":65536}"#;
const B: &str = r#"{"type":"slot-allocated","resource":2,"heap":0,"offset":0,"bytes":65536}"#;
const FREE_B: &str = r#"{"type":"slot-freed","resource":2,"heap":0,"offset":0,"bytes":65536}"#;
const WORK: &str = r#"{"type":"submitted","queue":0,"submission":1}"#;
const DONE: &str =
    r#"{"t":5000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":5000}"#;

#[test]
fn the_smallest_useful_recording_checks_rules_1_and_4() {
    let verdict = judge(SMALLEST, &[A, WORK, FREE_A, DONE, B, FREE_B]);
    assert_eq!(verdict.violations, []);
    assert_eq!(
        passed(&verdict),
        [Rule::ReuseAfterFence, Rule::BooksBalance]
    );
    assert!(why(&verdict, Rule::CleanBeforeRead).contains("waits"));
    assert!(why(&verdict, Rule::ReclaimInTime).contains("`lifetimes`"));
}

#[test]
fn the_published_example_is_right() {
    let text = include_str!("../../../docs/format-examples/minimal.jsonl");
    let (head, records) = text.split_once('\n').expect("a first line");
    let records: Vec<&str> = records.lines().filter(|l| !l.contains("\"end\"")).collect();
    let verdict = judge(head, &records);
    assert_eq!(
        passed(&verdict),
        [Rule::ReuseAfterFence, Rule::BooksBalance]
    );
}

#[test]
fn reuse_before_the_fence_breaks_rule_1_only() {
    let verdict = judge(SMALLEST, &[A, WORK, FREE_A, B, DONE, FREE_B]);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    let violation = &verdict.violations[0];
    assert_eq!(violation.resource.map(|r| r.0), Some(2));
    assert!(
        violation.message.contains("assumed"),
        "{}",
        violation.message
    );
}

#[test]
fn reuse_of_memory_that_no_work_used_is_fine_if_the_uses_are_known() {
    let head = r#"{"ugv":1,"contains":["allocations","uses","submissions","fences"]}"#;
    let used = r#"{"type":"first-use","id":1,"queue":0,"kind":"view"}"#;
    assert_eq!(broken(&judge(head, &[A, WORK, FREE_A, B])), []);
    let verdict = judge(head, &[A, used, WORK, FREE_A, B]);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    assert!(!verdict.violations[0].message.contains("assumed"));
}

#[test]
fn overlap_breaks_rule_4_only_and_counts_once() {
    let verdict = judge(SMALLEST, &[A, B, FREE_A, FREE_B]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
}

#[test]
fn freeing_twice_breaks_rule_4_only() {
    let verdict = judge(SMALLEST, &[A, FREE_A, FREE_A]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
}

#[test]
fn a_leak_breaks_rule_4_if_the_recording_has_the_shutdown() {
    let verdict = judge(SMALLEST, &[A]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
    let open = SMALLEST.replace(r#","shutdown""#, "");
    assert_eq!(broken(&judge(&open, &[A])), []);
}

#[test]
fn a_recording_without_fences_or_allocations_says_so() {
    let verdict = judge(
        r#"{"ugv":1,"contains":["allocations","submissions"]}"#,
        &[A, WORK],
    );
    assert!(why(&verdict, Rule::ReuseAfterFence).contains("`fences`"));
    let verdict = judge(r#"{"ugv":1}"#, &[WORK, DONE]);
    for rule in [
        Rule::ReuseAfterFence,
        Rule::ReclaimInTime,
        Rule::BooksBalance,
    ] {
        assert!(why(&verdict, rule).contains("`allocations`"));
    }
}

const RICH: &str = r#"{"ugv":1,"unit_bytes":65536,"alignment":65536,"contains":["allocations","submissions","fences","heaps","lifetimes","shutdown"]}"#;
const HEAP: &str = r#"{"type":"heap-created","heap":0,"bytes":1048576}"#;
const NO_HEAP: &str = r#"{"type":"heap-destroyed","heap":0,"bytes":1048576}"#;
const DEAD: &str = r#"{"type":"resource-ended","resource":1}"#;

#[test]
fn with_lifetimes_rule_3_is_checked() {
    for (time, times) in [(2_000_000_000u64, 0), (2_100_000_000, 1)] {
        let late = FREE_A.replace(r#"{"type""#, &format!(r#"{{"t":{time},"type""#));
        let verdict = judge(RICH, &[HEAP, A, WORK, DEAD, DONE, &late, NO_HEAP]);
        let expected = [(Rule::ReclaimInTime, 1)];
        assert_eq!(broken(&verdict), expected[..times], "{time}");
        if times == 0 {
            assert_eq!(passed(&verdict), [Rule::ReclaimInTime, Rule::BooksBalance]);
        }
    }
}

#[test]
fn with_heaps_slots_have_to_lie_in_one() {
    let verdict = judge(RICH, &[A, FREE_A]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
    let small = HEAP.replace("1048576", "4096");
    let gone = NO_HEAP.replace("1048576", "4096");
    let verdict = judge(RICH, &[&small, A, FREE_A, &gone]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
    let verdict = judge(RICH, &[HEAP, A, NO_HEAP]);
    assert_eq!(broken(&verdict), [(Rule::BooksBalance, 1)]);
}

// Pinned resources

const LIFE: &str = r#"{"ugv":1,"contains":["resources","allocations","uses","submissions","fences","lifetimes","shutdown"]}"#;
const USED: &str = r#"{"type":"whole-upload","id":1,"queue":0}"#;
const PIN: &str = r#"{"type":"pinned","id":1}"#;
const UNPIN: &str = r#"{"type":"unpinned","id":1}"#;
const COVER: &str = r#"{"type":"covered","id":1,"by":2}"#;
const GIVE_UP: &str = r#"{"type":"released","id":1}"#;
const ALIVE: &str = r#"{"type":"resource-revived","resource":1}"#;
/// The application goes on.
const NEXT: &str = r#"{"type":"submitted","queue":0,"submission":2}"#;
/// The same resource somewhere else.
const MOVED: &str =
    r#"{"type":"slot-allocated","resource":1,"heap":0,"offset":65536,"bytes":65536}"#;
const FREE_MOVED: &str =
    r#"{"type":"slot-freed","resource":1,"heap":0,"offset":65536,"bytes":65536}"#;

/// How often rule 1 is broken after resource 1 was used and the work is done. No
/// other rule may be.
#[track_caller]
fn after_use(records: &[&str]) -> u64 {
    let all = [&[A, USED, WORK, DONE], records].concat();
    let verdict = judge(LIFE, &all);
    let broken = broken(&verdict);
    assert!(
        broken
            .iter()
            .all(|(rule, _)| *rule == Rule::ReuseAfterFence)
    );
    broken.first().map_or(0, |(_, times)| *times)
}

#[test]
fn freeing_a_pinned_resource_breaks_rule_1_once() {
    assert_eq!(after_use(&[PIN, GIVE_UP, FREE_A, UNPIN]), 1);
    assert_eq!(after_use(&[PIN, FREE_A, NEXT]), 1);
    assert_eq!(after_use(&[PIN, GIVE_UP, UNPIN, FREE_A, NEXT]), 0);
}

#[test]
fn the_violation_tells_when_the_slot_was_freed_not_when_it_became_certain() {
    let late = NEXT.replace(r#"{"type""#, r#"{"t":9000,"type""#);
    let verdict = judge(LIFE, &[A, USED, WORK, DONE, PIN, FREE_A, &late]);
    assert_eq!(verdict.violations[0].at_ns, 5000);
    assert!(verdict.violations[0].message.contains("since 0.005 ms"));
}

#[test]
fn what_is_freed_after_the_last_input_belongs_to_the_shutdown() {
    assert_eq!(after_use(&[PIN, FREE_A]), 0);
    // Fences and maintenance go on while a program ends.
    let fence = r#"{"type":"fence-completed","queue":0,"submission":2,"delay_ns":1}"#;
    let maintenance = r#"{"type":"maintenance"}"#;
    assert_eq!(after_use(&[PIN, NEXT, FREE_A, fence, maintenance]), 0);
}

#[test]
fn a_pin_that_arrives_when_the_resource_is_dead_counts_only_once_the_code_reacts() {
    // The recording cannot tell whether the code had heard of the pin.
    assert_eq!(after_use(&[DEAD, PIN, FREE_A, NEXT]), 0);
    assert_eq!(after_use(&[COVER, PIN, FREE_A, NEXT]), 0);
    assert_eq!(after_use(&[COVER, DEAD, PIN, ALIVE, FREE_A, NEXT]), 1);
    assert_eq!(
        after_use(&[COVER, FREE_A, PIN, MOVED, USED, NEXT, FREE_MOVED, NEXT]),
        1
    );
    // This one came in time.
    assert_eq!(after_use(&[PIN, COVER, DEAD, FREE_A, NEXT]), 1);
    // This one, too, and the other one did not.
    assert_eq!(after_use(&[COVER, PIN, UNCOVER, PIN, FREE_A, NEXT]), 1);
}

const UNCOVER: &str = r#"{"type":"uncovered","id":1,"by":2}"#;

#[test]
fn a_recorded_move_of_a_pinned_resource_is_fine() {
    assert_eq!(
        after_use(&[PIN, MOVED, NEXT, FREE_A, NEXT, UNPIN, FREE_MOVED]),
        0
    );
    assert_eq!(after_use(&[PIN, FREE_A, MOVED, NEXT, UNPIN, FREE_MOVED]), 0);
}

#[test]
fn pins_need_the_content_resources() {
    let head = LIFE.replace(r#""resources","#, "");
    let verdict = judge(&head, &[A, USED, WORK, DONE, PIN, FREE_A, NEXT]);
    assert_eq!(broken(&verdict), []);
    assert_eq!(passed(&verdict), [Rule::BooksBalance]);
}

#[test]
fn a_pinned_resource_that_stays_counts_as_a_check_of_rule_1() {
    let records = [A, USED, WORK, DONE, PIN, GIVE_UP, UNPIN, FREE_A];
    let verdict = judge(LIFE, &records);
    let checked = Some(Status::Passed { checks: 1 });
    assert_eq!(verdict.status(Rule::ReuseAfterFence), checked.as_ref());
    let without: Vec<&str> = records.into_iter().filter(|r| *r != PIN).collect();
    why(&judge(LIFE, &without), Rule::ReuseAfterFence);
}

#[test]
fn rule_3_waits_for_the_end_of_the_pin() {
    for (freed, times) in [(6_900, 0), (7_100, 1)] {
        let (unpin, free) = (at(5_000, UNPIN), at(freed, FREE_A));
        let verdict = judge(
            LIFE,
            &[A, USED, WORK, DONE, PIN, GIVE_UP, DEAD, &unpin, &free],
        );
        let expected = [(Rule::ReclaimInTime, 1)];
        assert_eq!(broken(&verdict), expected[..times]);
    }
}

#[test]
fn a_covered_or_released_resource_that_is_used_again_can_be_pinned() {
    for gone in [COVER, GIVE_UP] {
        assert_eq!(after_use(&[gone, USED, PIN, FREE_A, NEXT]), 1);
        assert_eq!(after_use(&[gone, DEAD, ALIVE, PIN, FREE_A, NEXT]), 1);
        // The use is recorded, but the code may not have reacted yet.
        assert_eq!(after_use(&[gone, DEAD, USED, PIN, FREE_A, NEXT]), 0);
        // It got a new slot after it had lost the first one.
        let again = [gone, DEAD, FREE_A, MOVED, USED, NEXT, PIN, FREE_MOVED, NEXT];
        assert_eq!(after_use(&again), 1);
    }
}

#[test]
fn a_move_may_be_interrupted_by_other_inputs() {
    let other = r#"{"type":"resource-created","id":5,"desc":{"bytes":65536}}"#;
    let end = [UNPIN, FREE_MOVED, NEXT];
    let moved = |between: &[&str]| after_use(&[&[PIN, FREE_A], between, &end].concat());
    assert_eq!(moved(&[NEXT, other, MOVED]), 0);
    // The application came back to it while it had no memory.
    for back in [USED, COVER, GIVE_UP, UNPIN, PIN] {
        assert_eq!(moved(&[back, MOVED]), 1, "{back}");
    }
}

#[test]
fn a_loss_that_nothing_explains_is_counted_at_the_end() {
    // Often enough to go beyond the violations that are listed.
    let mut records = Vec::new();
    for id in 10..30 {
        let offset = id * 65536;
        let slot = |what| {
            format!(
                r#"{{"type":"{what}","resource":{id},"heap":1,"offset":{offset},"bytes":65536}}"#
            )
        };
        records.push(slot("slot-allocated"));
        records.push(USED.replace(r#""id":1"#, &format!(r#""id":{id}"#)));
        records.push(NEXT.to_owned());
        records.push(PIN.replace(r#""id":1"#, &format!(r#""id":{id}"#)));
        records.push(slot("slot-freed"));
    }
    records.push(NEXT.to_owned());
    let records: Vec<&str> = records.iter().map(String::as_str).collect();
    let verdict = judge(LIFE, &records);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 20)]);
    let resources = verdict.violations.iter().map(|v| v.resource.map(|r| r.0));
    assert!(resources.eq((10..20).map(Some)));
}

/// The same record at a time in milliseconds.
fn at(ms: u64, record: &str) -> String {
    let time = format!(r#"{{"t":{},"type""#, ms * 1_000_000);
    record.replace(r#"{"type""#, &time)
}

// Uses that are recorded before the submission

const THROWN_AWAY: &str = r#"{"type":"discarded","queue":0}"#;

/// How often rule 1 is broken. No other rule may be.
#[track_caller]
fn reuse(records: &[&str]) -> u64 {
    let verdict = judge(&LIFE.replace(r#","shutdown""#, ""), records);
    let broken = broken(&verdict);
    assert!(
        broken.iter().all(|(r, _)| *r == Rule::ReuseAfterFence),
        "{:#?}",
        verdict.violations
    );
    broken.first().map_or(0, |(_, times)| *times)
}

#[test]
fn a_use_counts_from_when_it_is_recorded_not_from_the_submission() {
    assert_eq!(reuse(&[A, USED, FREE_A, WORK, B, DONE]), 1);
    assert_eq!(reuse(&[A, USED, FREE_A, B, WORK, DONE]), 1);
    assert_eq!(reuse(&[A, USED, FREE_A, WORK, DONE, B]), 0);
    // The use was recorded before there was any memory.
    assert_eq!(reuse(&[USED, A, FREE_A, WORK, B, DONE]), 1);
    assert_eq!(reuse(&[USED, A, FREE_A, B, WORK, DONE]), 1);
}

#[test]
fn memory_that_was_given_away_before_the_submission_is_reported_with_both_resources() {
    let life = LIFE.replace(r#","shutdown""#, "");
    let verdict = judge(&life, &[A, USED, USED, FREE_A, B, WORK, DONE, NEXT]);
    assert_eq!(broken(&verdict), [(Rule::ReuseAfterFence, 1)]);
    let violation = &verdict.violations[0];
    assert_eq!(violation.resource.map(|r| r.0), Some(1));
    let message = &violation.message;
    assert!(message.contains("r2 has got the memory"), "{message}");
}

#[test]
fn a_use_that_is_never_submitted_means_nothing() {
    assert_eq!(reuse(&[A, USED, FREE_A, B]), 0);
    assert_eq!(reuse(&[A, USED, FREE_A, B, THROWN_AWAY, WORK]), 0);
    assert_eq!(reuse(&[A, USED, THROWN_AWAY, FREE_A, WORK, B]), 0);
    // What is recorded after that counts again.
    assert_eq!(reuse(&[A, USED, THROWN_AWAY, USED, FREE_A, WORK, B]), 1);
    // Another queue has nothing to do with it.
    let other = THROWN_AWAY.replace(r#""queue":0"#, r#""queue":1"#);
    assert_eq!(reuse(&[A, USED, &other, FREE_A, WORK, B]), 1);
}

#[test]
fn a_use_on_two_queues_waits_for_both() {
    let on_1 = |record: &str| record.replace(r#""queue":0"#, r#""queue":1"#);
    let (used, work, done) = (on_1(USED), on_1(WORK), on_1(DONE));
    let records = [A, USED, &used, FREE_A, WORK, DONE, B, &work, &done];
    assert_eq!(reuse(&records), 1);
    let records = [A, USED, &used, FREE_A, WORK, DONE, &work, &done, B];
    assert_eq!(reuse(&records), 0);
}

#[test]
fn a_recorded_use_stays_with_the_old_slot_when_the_resource_moves() {
    assert_eq!(reuse(&[A, USED, MOVED, FREE_A, WORK, B]), 1);
    assert_eq!(reuse(&[A, USED, FREE_A, MOVED, WORK, B]), 1);
    assert_eq!(reuse(&[A, MOVED, USED, FREE_A, WORK, B]), 0);
}

#[test]
fn a_use_that_the_code_had_not_heard_of_belongs_to_the_next_slot() {
    for given_up in [DEAD, COVER, GIVE_UP] {
        assert_eq!(reuse(&[A, given_up, USED, FREE_A, MOVED, WORK, B]), 0);
        // It has revived the resource, so it knew.
        let revived = [A, given_up, USED, ALIVE, FREE_A, MOVED, WORK, B];
        assert_eq!(reuse(&revived), 1);
        // Without another slot, the work can only mean the old one.
        assert_eq!(reuse(&[A, given_up, USED, FREE_A, WORK, B]), 1);
    }
    let back = [A, COVER, UNCOVER, USED, FREE_A, MOVED, WORK, B];
    assert_eq!(reuse(&back), 1);
}

#[test]
fn the_same_memory_for_the_same_resource_is_still_in_use_by_the_recorded_work() {
    assert_eq!(reuse(&[A, USED, FREE_A, A, WORK, DONE, FREE_A, B]), 0);
    assert_eq!(reuse(&[A, USED, FREE_A, A, WORK, FREE_A, B]), 1);
    // So it cannot be reclaimed yet.
    let late = at(5_000, r#"{"type":"maintenance"}"#);
    assert_eq!(rules(&[A, USED, FREE_A, A, WORK, DEAD, &late]), []);
}

#[test]
fn a_use_of_a_new_resource_with_an_old_id_waits_for_its_own_slot() {
    let new = r#"{"type":"resource-created","id":1,"desc":{"bytes":65536}}"#;
    assert_eq!(reuse(&[new, A, GIVE_UP, new, USED, FREE_A, B, WORK]), 0);
    assert_eq!(reuse(&[A, new, USED, FREE_A, B, WORK]), 1);
}

#[test]
fn rule_3_does_not_count_the_time_in_which_recorded_work_still_uses_the_resource() {
    let judged = |records: &[&str]| broken(&judge(&LIFE.replace(r#","shutdown""#, ""), records));
    let late = [(Rule::ReclaimInTime, 1)];
    let maintenance = r#"{"type":"maintenance"}"#;
    let (three, four, six) = (at(3_000, WORK), at(4_000, FREE_A), at(6_100, FREE_A));
    let done = at(
        3_000,
        r#"{"type":"fence-completed","queue":0,"submission":1,"delay_ns":1}"#,
    );
    assert_eq!(judged(&[A, USED, DEAD, &three, &done, &four]), []);
    assert_eq!(judged(&[A, USED, DEAD, &three, &done, &six]), late);
    // At the end of a recording.
    let end = at(9_000, maintenance);
    assert_eq!(judged(&[A, USED, DEAD, &end]), []);
    // Thrown away after three seconds.
    let away = at(3_000, THROWN_AWAY);
    assert_eq!(judged(&[A, USED, DEAD, &away, &four]), []);
    assert_eq!(judged(&[A, USED, DEAD, &away, &six]), late);
    // Without the uses, nobody knows what the work needs.
    let head = LIFE.replace(r#""uses","#, "").replace(r#","shutdown""#, "");
    assert_eq!(broken(&judge(&head, &[A, USED, DEAD, &end])), late);
}

#[test]
fn a_new_slot_for_a_dead_resource_may_come_before_the_old_one_is_freed() {
    let life = [A, USED, WORK, DONE, COVER, DEAD];
    let reuse = |records: &[&str]| reuse(&[&life, records].concat());
    let next = at(1, NEXT);
    let b_moved = MOVED.replace(r#""resource":1"#, r#""resource":2"#);
    for tail in [
        [USED, MOVED, &next, FREE_A, B],
        [USED, MOVED, FREE_A, B, &next],
        [USED, MOVED, FREE_A, &next, B],
    ] {
        assert_eq!(reuse(&tail), 0, "{tail:?}");
    }
    // The work uses the new slot.
    assert_eq!(reuse(&[USED, MOVED, &next, FREE_MOVED, &b_moved]), 1);
    assert_eq!(reuse(&[USED, MOVED, FREE_MOVED, &b_moved, &next]), 1);
}

const NEW: &str = r#"{"type":"resource-created","id":1,"desc":{"bytes":65536}}"#;

/// `count` frames of 500 ms that use `resource`, starting at `ms`.
fn frames(resource: u64, ms: u64, count: u64) -> Vec<String> {
    let frame = |i: u64| {
        let time = ms + i * 500;
        let submission = i + 10;
        let id = format!(r#""id":{resource},"#);
        let done = format!(
            r#"{{"type":"fence-completed","queue":0,"submission":{submission},"delay_ns":1}}"#
        );
        [
            at(time, &USED.replace(r#""id":1,"#, &id)),
            at(
                time,
                &format!(r#"{{"type":"submitted","queue":0,"submission":{submission}}}"#),
            ),
            at(time, &done),
        ]
    };
    (0..count).flat_map(frame).collect()
}

#[track_caller]
fn rules(records: &[&str]) -> Vec<(Rule, u64)> {
    broken(&judge(&LIFE.replace(r#","shutdown""#, ""), records))
}

#[test]
fn a_leaked_dead_slot_is_found_while_its_resource_is_used_in_another_one() {
    let late = [(Rule::ReclaimInTime, 1)];
    let start = [NEW, A, USED, WORK, DONE, COVER, DEAD, MOVED];
    for resource in [1, 3] {
        let frames = frames(resource, 1, 20);
        let frames: Vec<&str> = frames.iter().map(String::as_str).collect();
        assert_eq!(rules(&[&start, &frames[..]].concat()), late, "{resource}");
    }
}

#[test]
fn a_recorded_use_keeps_the_slot_of_the_old_resource_when_its_id_is_used_again() {
    let maintenance = at(5_000, r#"{"type":"maintenance"}"#);
    let next = at(5_000, NEXT);
    let start = [NEW, A, USED, WORK, DONE];
    let rules = |records: &[&str]| rules(&[&start, records].concat());
    let kept = [USED, GIVE_UP, DEAD, NEW, &maintenance, &next];
    assert_eq!(rules(&kept), []);
    // A use of the new one says nothing about the old slot.
    let leaked = [GIVE_UP, DEAD, NEW, USED, &maintenance, &next];
    assert_eq!(rules(&leaked), [(Rule::ReclaimInTime, 1)]);
}

#[test]
fn a_new_resource_with_the_same_id_is_another_one_for_recorded_work() {
    assert_eq!(reuse(&[NEW, A, USED, GIVE_UP, FREE_A, NEW, A, WORK]), 1);
    assert_eq!(reuse(&[NEW, A, USED, GIVE_UP, FREE_A, WORK, NEW, A]), 1);
    assert_eq!(
        reuse(&[NEW, A, USED, GIVE_UP, FREE_A, WORK, DONE, NEW, A]),
        0
    );
    // The old use does not go to the new slot, although the code may not know of it.
    let start = [NEW, A, COVER, USED, GIVE_UP, NEW, FREE_A];
    let b_moved = MOVED.replace(r#""resource":1"#, r#""resource":3"#);
    assert_eq!(reuse(&[&start[..], &[B, MOVED, WORK]].concat()), 1);
    let tail = [MOVED, WORK, FREE_MOVED, &b_moved];
    assert_eq!(reuse(&[&start[..], &tail].concat()), 0);
}

#[test]
fn a_dead_slot_does_not_excuse_the_loss_of_a_living_pinned_one() {
    let next = at(1, NEXT);
    let done = at(
        1,
        r#"{"type":"fence-completed","queue":0,"submission":2,"delay_ns":1}"#,
    );
    let start = [
        NEW, A, USED, WORK, DONE, COVER, DEAD, USED, MOVED, &next, &done,
    ];
    let last = r#"{"type":"submitted","queue":0,"submission":3}"#;
    for tail in [
        [PIN, FREE_A, FREE_MOVED, last],
        [FREE_A, PIN, FREE_MOVED, last],
    ] {
        assert_eq!(reuse(&[&start[..], &tail].concat()), 1, "{tail:?}");
    }
    assert_eq!(reuse(&[&start[..], &[PIN, FREE_A, last]].concat()), 0);
}

#[test]
fn a_use_after_a_cancelled_move_belongs_to_the_slot_that_is_left() {
    assert_eq!(reuse(&[A, MOVED, FREE_MOVED, USED, WORK, FREE_A, B]), 1);
    assert_eq!(
        reuse(&[A, MOVED, FREE_MOVED, USED, WORK, DONE, FREE_A, B]),
        0
    );
}

#[test]
fn memory_that_comes_back_in_another_size_is_in_use_where_the_work_uses_it() {
    let large = |record: &str| record.replace("65536", "131072");
    // The second half of `large`.
    let b = B.replace(r#""offset":0"#, r#""offset":65536"#);
    let (large_a, free_large) = (large(A), large(FREE_A));
    assert_eq!(reuse(&[&large_a, USED, &free_large, A, WORK, &b]), 1);
    assert_eq!(
        reuse(&[A, USED, FREE_A, &large_a, WORK, &free_large, &b]),
        0
    );
    assert_eq!(reuse(&[A, USED, FREE_A, &large_a, WORK, &free_large, B]), 1);
    // Work before the use is not forgotten in the rest, either.
    assert_eq!(reuse(&[&large_a, USED, WORK, &free_large, A, &b]), 2);
}

#[test]
fn a_pin_after_a_second_creation_does_not_concern_a_first_one_that_was_not_recorded() {
    let late = at(5_000, r#"{"type":"maintenance"}"#);
    let records = [A, USED, WORK, DONE, GIVE_UP, DEAD, NEW, PIN, &late];
    assert_eq!(rules(&records), [(Rule::ReclaimInTime, 1)]);
}

// Recordings that are not whole

#[test]
fn what_is_left_when_a_recording_is_cut_off_is_no_leak() {
    let leak = [(Rule::BooksBalance, 1)];
    let ends = [
        (r#"{"type":"end"}"#, true),
        (r#"{"type":"end","records":1,"dropped":0}"#, true),
        ("", false),
        (r#"{"type":"end","records":1,"dropped":1}"#, false),
    ];
    for (end, whole) in ends {
        let verdict = judge_with_end(SMALLEST, &[A], end);
        assert_eq!(broken(&verdict), leak[..usize::from(whole)], "{end}");
        let verdict = judge_with_end(SMALLEST, &[WORK], end);
        let cut_off = why(&verdict, Rule::BooksBalance).contains("cut off");
        assert_eq!(cut_off, !whole, "{end}");
    }
}

// Only what `contains` lists

#[test]
fn heaps_that_are_not_listed_are_not_judged() {
    let small = r#"{"type":"heap-created","heap":0,"bytes":4096}"#;
    let gone = r#"{"type":"heap-destroyed","heap":0,"bytes":8192}"#;
    let records: [&[&str]; 5] = [
        &[small, A, FREE_A],
        &[gone],
        &[small, gone],
        &[HEAP, A, NO_HEAP, FREE_A],
        &[HEAP, A, FREE_A],
    ];
    for records in records {
        assert_eq!(broken(&judge(SMALLEST, records)), [], "{records:?}");
    }
}

#[test]
fn slots_that_are_not_listed_are_not_judged() {
    let head = r#"{"ugv":1,"contains":["heaps","submissions","fences","shutdown"]}"#;
    let records: [&[&str]; 6] = [
        &[HEAP, A, NO_HEAP],
        &[HEAP, A, B, NO_HEAP],
        &[HEAP, FREE_A, NO_HEAP],
        &[HEAP, A, FREE_B, NO_HEAP],
        &[A, HEAP, NO_HEAP],
        &[HEAP, NO_HEAP, A],
    ];
    for records in records {
        let verdict = judge(head, records);
        assert_eq!(broken(&verdict), [], "{records:?}");
        assert_eq!(passed(&verdict), [Rule::BooksBalance]);
    }
    // What is listed still counts.
    assert_eq!(broken(&judge(head, &[HEAP, A])), [(Rule::BooksBalance, 1)]);
}

#[test]
fn sharing_memory_is_said_to_be_unsupported() {
    let verdict = judge(SMALLEST, &[A, B, FREE_A, FREE_B]);
    let message = &verdict.violations[0].message;
    assert!(message.contains("not supported yet"), "{message}");
}
