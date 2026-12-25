//! A command list that is submitted, reset and recorded anew.

use std::sync::{Arc, Mutex};
use ugv_core::*;
use ugv_trace::*;

/// How much each submission contains.
#[derive(Default)]
struct Sent(Mutex<Vec<usize>>);

impl Observer for Sent {
    fn observe(&self, event: &Event) {
        if let Observed::Op(BackendOp::Submitted { accesses, .. }) = &event.what {
            self.0.lock().unwrap().push(accesses.len());
        }
    }
}

/// The new contents of the list need memory, and there is none, or the code does not deal
/// with such resources at all. The old upload must not run once more over newer contents.
pub fn assert_old_work_is_gone(make: &Factory<'_>, context: &str) {
    let begin = r#"{"ugv":1,"contains":["resources","uses","submissions","fences"]}
{"t":0,"type":"resource-created","id":1,"desc":{"bytes":65536}}
{"t":0,"type":"whole-upload","id":1,"queue":0,"list":1}
{"t":0,"type":"submitted","queue":0,"submission":1,"list":1}
{"t":1000000,"type":"fence-completed","queue":0,"submission":1,"delay_ns":1000000}
"#;
    let refused = r#"{"t":20000000,"type":"resource-created","id":2,"desc":{"bytes":50331648,"memory":"dedicated"}}
{"t":100000000,"type":"out-of-memory","requested_bytes":1}
"#;
    let foreign = r#"{"t":20000000,"type":"resource-created","id":2,"desc":{"bytes":65536,"memory":"page-mapped"}}
"#;
    let unknown = "";
    let first = r#"{"t":100000000,"type":"first-use","id":2,"queue":0,"kind":"view","list":1}
"#;
    let end = r#"{"t":200000000,"type":"submitted","queue":0,"submission":2,"list":1}
"#;
    // Without the new use, the list is submitted once more as it is.
    for (middle, first, sent) in [
        (refused, first, [1, 0]),
        (foreign, first, [1, 0]),
        (unknown, first, [1, 0]),
        (refused, "", [1, 1]),
    ] {
        let text = format!("{begin}{middle}{first}{end}");
        let inputs = Recording::read(text.as_bytes()).unwrap().inputs;
        let seen = Arc::new(Sent::default());
        let watch: [Arc<dyn Observer>; 1] = [seen.clone()];
        replay(&inputs, &ReplayConfig::default(), make, &watch).unwrap();
        assert_eq!(*seen.0.lock().unwrap(), sent, "{context}: {middle}{first}");
    }
}
