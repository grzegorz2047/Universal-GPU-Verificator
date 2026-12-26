//! The allocator as the harness sees it, and its locks.
//!
//! There are three: around the lists of dead resources (`release`), around the books, and
//! around the heaps. Whoever has the books or the heaps waits for no other lock. Whoever has the
//! lists may wait for one of the other two.

use crate::books::{Batch, Books, Entry, Found, How, Slot, TRIES, Turn, Wanted, Zeros};
use crate::heaps::{Heaps, Room};
use crate::release::{Release, Unused};
use crate::{Choice, Config, Place};
use std::sync::{Mutex, MutexGuard, PoisonError, TryLockError};
use ugv_core::locks::{self, Held};
use ugv_core::{AccessKind, Harness, MemoryReport, Placement, Subject, Work};
use ugv_trace::{Input, ListId, Outcome, QueueId, ResourceDesc, ResourceId, UseKind};

/// How often shutdown tries to get everything back.
const SHUTDOWN_TRIES: u32 = 100;

type Guard<'a, T> = Held<MutexGuard<'a, T>>;

pub struct Allocator {
    choice: Choice,
    harness: Harness,
    release: Mutex<Release>,
    books: Mutex<Books>,
    heaps: Mutex<Heaps>,
}

fn lock<'a, T>(name: &str, lock: &'a Mutex<T>) -> Guard<'a, T> {
    locks::hold(name, lock, || {
        lock.lock().unwrap_or_else(PoisonError::into_inner)
    })
}

impl Allocator {
    pub fn new(config: Config, harness: Harness) -> Self {
        Self {
            choice: config.choice,
            release: Mutex::new(Release::new(harness.queues)),
            books: Mutex::new(Books::new(config, harness.clone())),
            heaps: Mutex::new(Heaps::new(config, harness.clone())),
            harness,
        }
    }

    fn release(&self) -> Guard<'_, Release> {
        lock("release", &self.release)
    }

    /// The lists, unless somebody else has them.
    fn try_release(&self) -> Option<Guard<'_, Release>> {
        locks::try_hold("release", &self.release, || match self.release.try_lock() {
            Ok(guard) => Some(guard),
            Err(TryLockError::Poisoned(broken)) => Some(broken.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        })
    }

    fn books(&self) -> Guard<'_, Books> {
        lock("books", &self.books)
    }

    fn heaps(&self) -> Guard<'_, Heaps> {
        lock("heaps", &self.heaps)
    }

    // ---- What the application does ----

    /// Changes the books and sorts in what is dead after that.
    fn change(&self, change: impl FnOnce(&mut Books) -> Vec<Entry>) {
        let mut books = self.books();
        let ended = change(&mut books);
        if ended.is_empty() {
            return;
        }
        if self.choice.wrong(Place::Order) {
            let mut release = self.release();
            books.sort_in(ended, &mut release);
            return;
        }
        if self.choice.moved(Place::Compare) {
            let waits: Vec<_> = ended.iter().map(|entry| books.waits_for(*entry)).collect();
            drop(books);
            self.sort_in_after(ended, waits);
            return;
        }
        drop(books);
        self.sort_in(ended);
    }

    /// Sorts in what has just died. If somebody has the lists, that is the maintenance step. The
    /// application does not wait for it, and the next step finds them in the books.
    fn sort_in(&self, ended: Vec<Entry>) {
        if self.choice.at(Place::Walk) {
            // It is always the step that does it.
            self.books().fresh.extend(ended);
            return;
        }
        let wait = self.choice.fixed(Place::Order) || self.choice.fixed(Place::Busy);
        let release = if wait {
            Some(self.release())
        } else {
            self.try_release()
        };
        if let Some(mut release) = release {
            self.books().sort_in(ended, &mut release);
        } else if self.choice.moved(Place::Busy) {
            self.books().look_again = true;
        } else if !self.choice.mistake(Place::Busy) {
            self.books().fresh.extend(ended);
        }
    }

    /// The same if it is known which fence each of them waits for.
    fn sort_in_after(&self, ended: Vec<Entry>, waits: Vec<Option<(usize, u64)>>) {
        let Some(mut release) = self.try_release() else {
            self.books().fresh.extend(ended);
            return;
        };
        for (entry, wait) in ended.into_iter().zip(waits) {
            match wait {
                Some((queue, value)) => release.wait(queue, value, entry),
                None => self.books().sort_in(vec![entry], &mut release),
            }
        }
    }

    /// Finds room for a slot and occupies it.
    fn reserve(&self, desc: &ResourceDesc) -> Option<(Room, u64)> {
        if !self.choice.at(Place::Stamp) {
            return self.heaps().reserve(desc);
        }
        // Looking through all heaps takes long, so that is done in a copy.
        let view = self.heaps().view(desc)?;
        let Some(room) = view.find() else {
            return self.heaps().reserve(desc);
        };
        if self.choice.moved(Place::Stamp) {
            let free = self.heaps().is_free(room);
            let mut heaps = self.heaps();
            return if free {
                Some(heaps.occupy(room))
            } else {
                heaps.reserve(desc)
            };
        }
        let mut heaps = self.heaps();
        if heaps.is_unchanged(&view) {
            Some(heaps.occupy(room))
        } else {
            heaps.reserve(desc)
        }
    }

    /// Makes a slot. The books are free meanwhile.
    fn allocate(&self, wanted: &Wanted) -> Option<Slot> {
        let (room, old_bytes) = self.reserve(&wanted.desc)?;
        let placed = self.harness.backend.place(&Placement {
            heap: room.id,
            offset: room.offset,
            bytes: wanted.desc.bytes.max(1),
            token: wanted.name.id.0,
        });
        match placed {
            Ok(placement) => Some(Slot::new(room, placement, old_bytes)),
            Err(_) => {
                self.heaps().give_back(room, None);
                None
            }
        }
    }

    /// A command list uses a resource. Without memory for it, the use is skipped.
    fn record(&self, id: ResourceId, how: How) {
        let Some(wanted) = self.books().bring_back(id, how.queue, how.list) else {
            return;
        };
        let mut found: Option<Found> = wanted.found;
        let mut new = None;
        if found.is_none() {
            new = self.allocate(&wanted);
        }
        self.harness.points.hit("memory looked up");

        if self.choice.moved(Place::Install) && new.is_some() {
            found = self.books().memory_of(wanted.name);
            if found.is_some()
                && let Some(slot) = new.take()
            {
                self.discard(&slot, &wanted);
            }
        }
        let extra = self.books().add_use(&wanted, how, found, new);
        if let Some(slot) = extra {
            self.discard(&slot, &wanted);
        }
    }

    /// Gives a slot back that nobody was told of.
    fn discard(&self, slot: &Slot, wanted: &Wanted) {
        let Unused {
            placement, room, ..
        } = slot.unused(wanted.name);
        if (0..TRIES).any(|_| self.harness.backend.unplace(placement).is_ok()) {
            self.heaps().give_back(room, None);
        }
    }

    /// Submits a command list. No lock is held while the queue gets the work.
    fn submit(&self, queue: QueueId, list: Option<ListId>) {
        let Some(mut batch) = self.books().prepare(queue.0 as usize, list) else {
            return;
        };
        for zeros in std::mem::take(&mut batch.zeros) {
            let Zeros {
                heap,
                offset,
                bytes,
                ..
            } = zeros;
            let gpu = &self.harness.backend;
            let mut tries = 0..TRIES;
            let done = tries.any(|_| gpu.copy_zeros(queue, heap, offset, bytes).is_ok());
            self.books().close_zeros(&mut batch, &zeros, done);
        }
        let sent = self.send(queue, &batch);
        if self.choice.fixed(Place::Value) {
            self.books().check_value(&mut batch);
        }
        let mut others = None;
        if self.choice.moved(Place::CountDown) {
            others = Some(self.books().others_under_way());
        }
        self.books().close(&batch, sent, others);
    }

    fn send(&self, queue: QueueId, batch: &Batch) -> bool {
        let accesses = &batch.accesses;
        let work = Work { accesses, token: 0 };
        self.harness.backend.submit(queue, &work).is_ok()
    }

    // ---- Maintenance ----

    /// Gives back a slot that nobody has any more. False if that does not work now.
    fn give_back(&self, unused: Unused) -> bool {
        let Unused {
            name,
            placement,
            room,
        } = unused;
        let unplace = || {
            let gpu = &self.harness.backend;
            (0..TRIES).any(|_| gpu.unplace(placement).is_ok())
        };
        if self.choice.mistake(Place::Room) {
            self.heaps().give_back(room, Some(name.id));
            unplace();
            return true;
        }
        if self.choice.moved(Place::Room) {
            self.heaps().give_back(room, Some(name.id));
            self.heaps().block(room);
            unplace();
            self.heaps().unblock(room);
            return true;
        }
        if !unplace() {
            return false;
        }
        self.heaps().give_back(room, Some(name.id));
        true
    }

    /// The first half of a step: finds out whose turn has come.
    fn look(&self, release: &mut Release, books: &mut Books, examined: &mut u64) -> Vec<Entry> {
        books.poll(examined);
        if !self.choice.moved(Place::Enough) {
            books.note_begun();
        }
        books.take_due(release, examined)
    }

    /// The same, but the books are free after each newcomer, however many there are.
    fn look_one_by_one(&self, release: &mut Release, examined: &mut u64) -> Vec<Entry> {
        self.books().poll(examined);
        let mut due = Vec::new();
        if self.choice.mistake(Place::Walk) {
            let count = self.books().fresh.len();
            for at in 0..count {
                *examined += 1;
                due.extend(self.books().route_fresh(at, release));
            }
            self.books().fresh.drain(..count);
        } else {
            loop {
                let mut books = self.books();
                if books.fresh.is_empty() {
                    break;
                }
                *examined += 1;
                due.extend(books.route_fresh(0, release));
                drop(books);
                self.books().fresh.remove(0);
            }
        }
        due.extend(self.books().take_due(release, examined));
        due
    }

    /// The turn of an entry has come. Returns its slot, or puts it on the list for `later`.
    fn give_up(&self, entry: Entry, later: &mut Vec<Entry>) -> Option<Unused> {
        if self.choice.moved(Place::StillDead) && !self.books().is_dead(entry) {
            return None;
        }
        if self.choice.moved(Place::ValuesAgain) && self.books().waits_for(entry).is_some() {
            later.push(entry);
            return None;
        }
        let turn = self.books().give_up(entry);
        match turn {
            Turn::Unused(unused) => Some(unused),
            Turn::Later(entry) => {
                later.push(entry);
                None
            }
            Turn::Over => None,
        }
    }

    /// The end of a step: these go on in the next one.
    fn keep(&self, later: Vec<Entry>) {
        if self.choice.mistake(Place::Fresh) {
            self.books().fresh = later;
        } else if self.choice.moved(Place::Fresh) {
            let mut all = std::mem::take(&mut self.books().fresh);
            all.extend(later);
            self.books().fresh = all;
        } else {
            self.books().fresh.extend(later);
        }
    }
}

impl Subject for Allocator {
    fn input(&self, input: &Input) {
        match *input {
            Input::ResourceCreated { id, desc } => self.change(|b| b.create(id, desc)),
            Input::Covered { id, .. } => self.change(|b| b.cover(id, true)),
            Input::Uncovered { id, .. } => self.change(|b| b.cover(id, false)),
            Input::Pinned { id } => self.change(|b| b.pin(id)),
            Input::Unpinned { id } => self.change(|b| b.unpin(id)),
            Input::Released { id } => self.change(|b| b.release(id)),
            Input::WholeUpload { id, queue, list } => {
                let kind = AccessKind::WriteAll;
                self.record(id, How { queue, list, kind });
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
                self.record(id, How { queue, list, kind });
            }
            Input::Submitted { queue, list, .. } => self.submit(queue, list),
            Input::Discarded { queue, list } => {
                self.change(|b| b.throw_away(queue.0 as usize, list));
            }
            // Addresses do not matter here, and the backend tells the rest.
            _ => {}
        }
    }

    /// Finds out which slots can be freed, then frees them one by one, so that the application
    /// never waits for a long step. The lists belong to the step until its end.
    fn maintain(&self) {
        let mut examined = 0;
        let again = self.choice.moved(Place::Busy);
        if again {
            self.books().look_again = false;
        }
        if self.choice.moved(Place::Enough) {
            self.books().note_begun();
        }
        let (mut release, due);
        if self.choice.wrong(Place::Walk) {
            release = self.release();
            due = self.look_one_by_one(&mut release, &mut examined);
        } else if self.choice.moved(Place::Order) {
            let mut books = self.books();
            release = self.release();
            due = self.look(&mut release, &mut books, &mut examined);
        } else {
            release = self.release();
            due = self.look(&mut release, &mut self.books(), &mut examined);
        }
        self.harness.points.hit("step begun");

        for unused in std::mem::take(&mut release.stuck) {
            examined += 1;
            if !self.give_back(unused) {
                release.stuck.push(unused);
            }
        }
        let mut later = Vec::new();
        for entry in due {
            examined += 1;
            if let Some(unused) = self.give_up(entry, &mut later)
                && !self.give_back(unused)
            {
                release.stuck.push(unused);
            }
        }
        self.keep(later);
        if again {
            let mut books = self.books();
            if std::mem::take(&mut books.look_again) {
                let unlisted = books.unlisted();
                books.sort_in(unlisted, &mut release);
            }
        }
        self.heaps().destroy_unwanted(&mut examined);
        self.harness.outcomes.report(Outcome::StepDone { examined });
    }

    fn announces_all_locks(&self) -> bool {
        true
    }

    fn memory(&self) -> MemoryReport {
        let release = self.release();
        let stuck: u64 = release.stuck.iter().map(|unused| unused.room.bytes).sum();
        let dead_bytes = self.books().dead_bytes + stuck;
        let heaps = self.heaps();
        MemoryReport {
            heap_bytes: heaps.heap_bytes,
            dead_bytes,
            free_bytes: heaps.free_bytes,
        }
    }

    fn finish(&self) {
        let mut release = self.release();
        for _ in 0..SHUTDOWN_TRIES {
            let mut unused = std::mem::take(&mut release.stuck);
            unused.extend(self.books().end());
            for Unused {
                name,
                placement,
                room,
            } in unused
            {
                if self.harness.backend.unplace(placement).is_ok() {
                    self.heaps().give_back(room, Some(name.id));
                } else {
                    release.stuck.push(Unused {
                        name,
                        placement,
                        room,
                    });
                }
            }
            let mut heaps = self.heaps();
            heaps.drop_spares();
            heaps.destroy_unwanted(&mut 0);
            if heaps.heap_bytes == 0 {
                break;
            }
        }
    }
}
