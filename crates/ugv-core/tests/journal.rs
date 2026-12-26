//! Which call an event belongs to.

use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::thread;
use ugv_core::{CallId, Event, Journal, Observed, Observer, Stage, VirtualClock};
use ugv_trace::{Input, ResourceId};

#[derive(Default)]
struct Notes(Mutex<Vec<(Option<CallId>, Observed)>>);

impl Observer for Notes {
    fn observe(&self, event: &Event) {
        let note = (event.call, event.what.clone());
        self.0.lock().unwrap().push(note);
    }
}

fn pinned(id: u64) -> Observed {
    Observed::Input(Input::Pinned { id: ResourceId(id) })
}

#[test]
fn an_event_belongs_to_the_last_open_call_of_its_own_thread() {
    use Observed::{Begin, End};
    use Stage::{Input, Maintain};
    let notes = Arc::new(Notes::default());
    let journal = Journal::new(Arc::new(VirtualClock::new()), vec![notes.clone()]);
    let (to_other, turns) = channel::<()>();
    let (done, answers) = channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            let what = [Begin(Maintain), pinned(2), End(Maintain), pinned(3)];
            for (what, ()) in what.into_iter().zip(turns) {
                journal.add(what);
                done.send(()).unwrap();
            }
        });
        let other = || {
            to_other.send(()).unwrap();
            answers.recv().unwrap();
        };
        journal.add(Begin(Input));
        other(); // its call begins
        journal.add(pinned(1));
        journal.add(Begin(Maintain)); // inside the first call of this thread
        other();
        journal.add(End(Maintain));
        other(); // it returns
        other(); // and is in no call any more
        journal.add(End(Input));
    });
    let calls: Vec<_> = notes.0.lock().unwrap().iter().map(|n| n.0).collect();
    let expected = [1, 2, 1, 3, 2, 3, 2, 0, 1];
    assert_eq!(calls, expected.map(|n| (n > 0).then_some(CallId(n))));
}
