//! The last events that concern one thing, kept cheaply.

use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use ugv_core::{Access, BackendOp, Event, Observed};

/// The most events that a violation carries.
pub(crate) const RECENT: usize = 8;

/// An event that is shared between all trails it belongs to.
#[derive(Clone)]
struct Entry {
    event: Arc<Event>,
    /// For a submission, the use that matters here.
    access: Option<Access>,
}

/// The last few events about one slot, heap or queue.
#[derive(Clone, Default)]
pub(crate) struct Trail(VecDeque<Entry>);

impl Trail {
    fn add(&mut self, event: &Arc<Event>, access: Option<Access>) {
        if self.0.len() == RECENT {
            self.0.pop_front();
        }
        let event = event.clone();
        self.0.push_back(Entry { event, access });
    }

    pub fn push(&mut self, event: &Arc<Event>) {
        self.add(event, None);
    }

    /// Remembers one use in a submission.
    pub fn push_use(&mut self, event: &Arc<Event>, access: Access) {
        self.add(event, Some(access));
    }
}

/// Copies an event for the trails. Of a submission, only the first uses are kept.
pub(crate) fn shorten(event: &Event) -> Arc<Event> {
    let mut event = event.clone();
    if let Observed::Op(BackendOp::Submitted { accesses, .. }) = &mut event.what {
        accesses.truncate(RECENT);
        accesses.shrink_to_fit();
    }
    Arc::new(event)
}

/// Joins trails and returns the newest [`RECENT`] events, oldest first. The last
/// two events of every trail in `side` have precedence over those in `main`.
pub(crate) fn join<'a>(
    main: impl IntoIterator<Item = &'a Trail>,
    side: impl IntoIterator<Item = &'a Trail>,
) -> Vec<Event> {
    let mut chosen: BTreeMap<u64, Vec<&Entry>> = BTreeMap::new();
    for entry in side.into_iter().flat_map(|t| t.0.iter().rev().take(2)) {
        if chosen.len() < RECENT {
            chosen.entry(entry.event.index).or_default().push(entry);
        }
    }
    let mut rest: BTreeMap<u64, Vec<&Entry>> = BTreeMap::new();
    for entry in main.into_iter().flat_map(|t| &t.0) {
        rest.entry(entry.event.index).or_default().push(entry);
    }
    while let Some((index, entries)) = rest.pop_last() {
        if chosen.len() >= RECENT && !chosen.contains_key(&index) {
            break;
        }
        chosen.entry(index).or_default().extend(entries);
    }
    chosen.values().filter_map(|same| merge(same)).collect()
}

/// One event from several notes about it.
fn merge(entries: &[&Entry]) -> Option<Event> {
    let mut event = (*entries.first()?.event).clone();
    if let Observed::Op(BackendOp::Submitted { accesses, .. }) = &mut event.what {
        let mut used: Vec<Access> = Vec::new();
        for access in entries.iter().filter_map(|e| e.access) {
            if used.len() < RECENT && !used.contains(&access) {
                used.push(access);
            }
        }
        if !used.is_empty() {
            *accesses = used;
        }
    }
    Some(event)
}
