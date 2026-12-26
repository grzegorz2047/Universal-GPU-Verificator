//! Event streams in which calls overlap without being nested, as on threads that run at the
//! same time: whichever call began last, any of them can return first.

mod common;

use common::{
    Q0, Q1, Script, free_one, one_in_use, one_recorded, pinned, submit_other, submitted, viewed,
};
use ugv_core::{AccessKind, BackendError, BackendOp, Call, CallId, Stage};
use ugv_judge::{JudgeConfig, Rule};
use ugv_trace::{Input, ListId, PoolId, ResourceId, SubmissionId, UseKind};

const STEP: Stage = Stage::Maintain;
const TOLD: Stage = Stage::Input;

/// A whole maintenance step that gives resource 1 back.
fn free_in_a_step(s: &Script) {
    let step = s.begin(STEP);
    free_one(s);
    s.end(step, STEP);
}

/// The two inputs that keep a resource where it is.
const KEEPING: [fn(u64) -> Input; 2] = [pinned, viewed];

#[test]
fn a_step_that_returns_does_not_make_a_pin_heard_on_another_thread() {
    for keeping in KEEPING {
        let s = one_in_use();
        let step = s.begin(STEP);
        let input = s.begin_told(keeping(1));
        s.end(step, STEP);
        // The thread with the input did not get to take the lock yet.
        free_in_a_step(&s);
        s.end(input, TOLD);
        s.told(submitted(Q0), submit_other);
        s.clean();
    }
}

#[test]
fn a_pin_counts_once_its_own_call_returned_whatever_else_is_open() {
    for keeping in KEEPING {
        let s = one_in_use();
        let input = s.begin_told(keeping(1));
        let step = s.begin(STEP);
        s.end(input, TOLD);
        free_one(s.go_on(step));
        s.end(step, STEP);
        s.told(submitted(Q0), submit_other);
        assert_eq!(s.times(Rule::ReuseAfterFence), 1);
    }
}

#[test]
fn of_three_open_calls_each_is_heard_when_it_returns() {
    // The calls with the pins of 1 and 2 are open together with a step. One pin is heard.
    for heard in [1, 2] {
        let s = one_in_use();
        s.call(|s| {
            s.slot(2, 8192, 4096);
            s.place(2, 8192, 4096);
        });
        let step = s.begin(STEP);
        let pins = [1, 2].map(|id| s.begin_told(pinned(id)));
        s.end(pins[heard - 1], TOLD);
        free_one(s.go_on(step));
        s.end(step, STEP);
        s.end(pins[2 - heard], TOLD);
        let blamed = u64::from(heard == 1);
        assert_eq!(s.times(Rule::ReuseAfterFence), blamed, "{heard}");
    }
}

#[test]
fn a_submission_on_a_thread_of_the_code_can_belong_to_each_open_call() {
    // Nobody knows to which call the submission belongs, so it can be the one of the input.
    let s = one_recorded();
    free_in_a_step(&s);
    let step = s.begin(STEP);
    let input = s.begin_told(submitted(Q0));
    s.go_on(step);
    s.elsewhere(BackendOp::Submitted {
        queue: Q0,
        point: 2,
        after: Default::default(),
        accesses: Vec::new(),
    });
    s.end(input, TOLD);
    s.end(step, STEP);
    assert_eq!(s.times(Rule::ReuseAfterFence), 1);
}

/// Resource 1 is in use, and work with it has been recorded for queue 1.
fn recorded_elsewhere() -> Script {
    let s = one_in_use();
    let id = ResourceId(1);
    let (queue, kind) = (Q1, UseKind::View);
    s.told(
        Input::FirstUse {
            id,
            queue,
            kind,
            list: None,
        },
        |_| {},
    );
    s
}

#[test]
fn submissions_on_two_queues_can_return_in_any_order() {
    for first in [Q0, Q1] {
        for freed in [false, true] {
            let s = recorded_elsewhere();
            let calls = [Q0, Q1].map(|queue| (queue, s.begin_told(submitted(queue))));
            // While both are open, a step gives back what the list of queue 1 needs.
            if freed {
                free_in_a_step(&s);
            }
            let mut order = calls;
            if first == Q1 {
                order.reverse();
            }
            for (queue, call) in order {
                let id = if freed || queue == Q0 { 9 } else { 1 };
                s.go_on(call);
                if id == 9 {
                    s.place(9 + u64::from(queue.0), (1 + u64::from(queue.0)) << 18, 4096);
                    s.submit(
                        queue,
                        2,
                        9 + u64::from(queue.0),
                        AccessKind::WriteAll,
                        [0, 0],
                    );
                } else {
                    s.submit(queue, 2, id, AccessKind::Read, [1, 0]);
                }
                s.end(call, TOLD);
            }
            let blamed = u64::from(freed);
            assert_eq!(s.times(Rule::ReuseAfterFence), blamed, "{first:?} {freed}");
        }
    }
}

#[test]
fn a_submission_in_another_call_is_not_the_one_that_was_asked_for() {
    // The memory is gone when the application submits, and the code cannot submit at all.
    // At the same time, a step submits work of its own on the same queue.
    let s = one_recorded();
    free_in_a_step(&s);
    let step = s.begin(STEP);
    let input = s.begin_told(submitted(Q0));
    submit_other(s.go_on(step));
    s.go_on(input).op(BackendOp::Failed {
        call: Call::Submit,
        error: BackendError::OutOfMemory,
        why: "",
        pool: None,
        bytes: 0,
    });
    s.end(input, TOLD);
    s.end(step, STEP);
    s.clean();
}

#[test]
fn a_refused_submission_in_another_call_says_nothing_about_this_one() {
    let refused = BackendOp::Failed {
        call: Call::Submit,
        error: BackendError::Invalid,
        why: "",
        pool: None,
        bytes: 0,
    };
    for own in [false, true] {
        let s = one_recorded();
        free_in_a_step(&s);
        let input = s.begin_told(submitted(Q0));
        let other = s.begin_told(submitted(Q1));
        s.go_on(if own { input } else { other }).op(refused.clone());
        s.end(input, TOLD);
        s.end(other, TOLD);
        let blamed = u64::from(own);
        assert_eq!(s.times(Rule::ReuseAfterFence), blamed, "{own}");
    }
}

#[test]
fn the_books_are_compared_when_no_call_is_open() {
    let s = one_in_use();
    let step = s.begin(STEP);
    s.unplace(1);
    let input = s.begin_told(viewed(7));
    let heap = BackendOp::HeapCreated {
        pool: PoolId(0),
        heap: ugv_trace::HeapId(2),
        bytes: 4096,
    };
    s.op(heap);
    // Neither call has reported yet what it did, and the figures are of no moment.
    s.go_on(step).free(1, 0, 4096);
    s.end(step, STEP);
    s.figures(1, 2, 3);
    s.clean();
    s.end(input, TOLD);
    assert_eq!(s.times(Rule::BooksBalance), 1);
    let message = &s.verdict().violations[0].message;
    assert!(message.contains("heap"), "{message}");
}

#[test]
fn without_a_moment_between_the_calls_the_figures_are_not_checked() {
    let s = Script::with(JudgeConfig::default());
    let mut open = s.begin(STEP);
    for _ in 0..100 {
        let next = s.begin(STEP);
        s.end(open, STEP);
        s.figures(1, 2, 3);
        open = next;
    }
    let why = s.skipped(Rule::BooksBalance);
    assert_eq!(
        why,
        "a call was open whenever there was something to compare"
    );
    // They are when there is one.
    s.end(open, STEP);
    s.figures(1, 2, 3);
    assert_eq!(s.times(Rule::BooksBalance), 1);
}

/// While work with resource 1 is recorded for the list `l1`, `meanwhile` happens. Afterwards a
/// step gives the resource back, and the list is submitted without it.
fn while_recording(meanwhile: impl FnOnce(&Script, CallId)) -> u64 {
    let s = one_in_use();
    let list = ListId::new(1);
    let input = s.begin_told(Input::FirstUse {
        id: ResourceId(1),
        queue: Q0,
        kind: UseKind::View,
        list,
    });
    meanwhile(&s, input);
    s.end(input, TOLD);
    free_in_a_step(&s);
    s.told(in_list(1), submit_other);
    s.times(Rule::ReuseAfterFence)
}

fn in_list(list: u64) -> Input {
    Input::Submitted {
        queue: Q0,
        submission: SubmissionId(9),
        list: ListId::new(list),
    }
}

fn submit_1(s: &Script) {
    s.submit(Q0, 2, 1, AccessKind::Read, [1, 0]);
}

#[test]
fn another_list_that_is_submitted_meanwhile_leaves_the_use_as_it_is() {
    assert_eq!(while_recording(|_, _| {}), 1);
    // Another list with the same resource is submitted on another thread.
    let other = |s: &Script, _| {
        let call = s.begin_told(in_list(2));
        submit_1(s);
        s.end(call, TOLD);
        s.reached(Q0, 2);
        s.stage(STEP, |s| s.known(Q0, [2, 0]));
    };
    assert_eq!(while_recording(other), 1);
    // The call itself submits it, or a step does. Then it can be this work.
    let done = |s: &Script| {
        s.reached(Q0, 2);
        s.known(Q0, [2, 0]);
    };
    let own = |s: &Script, input| {
        submit_1(s.go_on(input));
        done(s);
    };
    assert_eq!(while_recording(own), 0);
    let step = |s: &Script, _| {
        s.stage(STEP, |s| {
            submit_1(s);
            done(s);
        });
    };
    assert_eq!(while_recording(step), 0);
}

#[test]
fn a_call_that_fails_on_another_thread_leaves_the_use_as_it_is() {
    let failed = || BackendOp::Failed {
        call: Call::CreateHeap,
        error: BackendError::OutOfMemory,
        why: "",
        pool: None,
        bytes: 0,
    };
    let other = |s: &Script, _| s.stage(STEP, |s| s.op(failed()));
    assert_eq!(while_recording(other), 1);
    // The code may have given up recording the use, or it is not known who that was.
    let own = |s: &Script, input| s.go_on(input).op(failed());
    assert_eq!(while_recording(own), 0);
    let nobody = |s: &Script, _| s.elsewhere(failed());
    assert_eq!(while_recording(nobody), 0);
}
