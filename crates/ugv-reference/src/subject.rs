//! The reference implementation as the harness sees it.

use crate::books::Books;
use crate::{Bug, Config};
use std::sync::{Mutex, MutexGuard, PoisonError};
use ugv_core::locks::{self, Held};
use ugv_core::{AccessKind, Harness, MemoryReport, Subject, Work};
use ugv_trace::{Input, ListId, Outcome, QueueId, UseKind};

/// How often shutdown tries to get everything back.
const SHUTDOWN_TRIES: u32 = 100;

pub struct Reference {
    bug: Option<Bug>,
    harness: Harness,
    books: Mutex<Books>,
}

impl Reference {
    pub fn new(config: Config, harness: Harness) -> Self {
        Self {
            bug: config.bug,
            harness: harness.clone(),
            books: Mutex::new(Books::new(config, harness)),
        }
    }

    fn books(&self) -> Held<MutexGuard<'_, Books>> {
        locks::hold("books", &self.books, || {
            self.books.lock().unwrap_or_else(PoisonError::into_inner)
        })
    }

    /// Submits a command list.
    ///
    /// The lock is not held while the queue gets the work. Until the batch is
    /// closed, its slots are safe from maintenance on another thread. The fence
    /// value is chosen after the submit and together with the signal, so whoever
    /// signals that value or a later one covers this work, too.
    fn submit(&self, queue: QueueId, list: Option<ListId>) {
        let index = queue.0 as usize;
        let mut books = self.books();
        if index >= books.queues.len() {
            return;
        }
        let batch = books.prepare(index, list);
        let too_early = self.bug == Some(Bug::FencePublishedBeforeSignal);
        if too_early {
            let value = books.queues[index].next_value();
            books.queues[index].owe_signal();
            books.close(&batch, Some(value));
        }
        drop(books);
        self.harness.points.hit("batch prepared, not submitted");

        let accesses = &batch.accesses;
        let work = Work { accesses, token: 0 };
        if self.harness.backend.submit(queue, &work).is_err() {
            if !too_early {
                self.books().close(&batch, None);
            }
            return;
        }
        self.harness.points.hit("submitted, not signalled");

        let mut books = self.books();
        let value = books.queues[index].next_value();
        if books.signal(index).is_err() {
            if self.bug == Some(Bug::EarlyReturnAfterSignalFailure) {
                books.close(&batch, None);
                return;
            }
            // The work runs all the same. The next signal carries this value.
            books.queues[index].owe_signal();
        }
        drop(books);
        self.harness.points.hit("signalled, value not noted");

        if !too_early {
            self.books().close(&batch, Some(value));
        }
    }
}

impl Subject for Reference {
    fn input(&self, input: &Input) {
        match *input {
            Input::ResourceCreated { id, desc } => self.books().create(id, desc),
            Input::Covered { id, .. } => self.books().cover(id, true),
            Input::Uncovered { id, .. } => self.books().cover(id, false),
            Input::Pinned { id } => self.books().pin(id),
            Input::Unpinned { id } => self.books().unpin(id),
            Input::Released { id } => self.books().release(id),
            Input::WholeUpload { id, queue, list } => {
                let list = (queue, list);
                self.books().record(id, list, AccessKind::WriteAll);
            }
            Input::FirstUse {
                id,
                queue,
                kind,
                list,
            } => {
                let kind = match kind {
                    UseKind::Upload => AccessKind::WritePart,
                    UseKind::View | UseKind::Copy => AccessKind::Read,
                    UseKind::Barrier => AccessKind::Touch,
                };
                self.books().record(id, (queue, list), kind);
            }
            Input::Submitted { queue, list, .. } => self.submit(queue, list),
            Input::Discarded { queue, list } => {
                self.books().throw_away(queue.0 as usize, list);
            }
            // Addresses do not matter here, and the backend tells the rest.
            _ => {}
        }
    }

    /// Finds out which slots can be freed, then frees them one by one, so that the
    /// application never waits for a long step.
    fn maintain(&self) {
        let mut examined = 0;
        let mut books = self.books();
        books.poll(&mut examined);
        let due = books.take_due(&mut examined);
        drop(books);
        self.harness.points.hit("release decided, not done");

        for entry in due {
            examined += 1;
            self.books().free_decided(entry);
        }
        self.books().destroy_unwanted(&mut examined);
        self.harness.outcomes.report(Outcome::StepDone { examined });
    }

    fn announces_all_locks(&self) -> bool {
        true
    }

    fn memory(&self) -> MemoryReport {
        self.books().memory()
    }

    fn finish(&self) {
        let mut books = self.books();
        for _ in 0..SHUTDOWN_TRIES {
            if books.give_everything_back() {
                break;
            }
        }
    }
}
