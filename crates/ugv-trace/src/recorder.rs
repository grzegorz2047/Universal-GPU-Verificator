use crate::record::{Words, encode_input, encode_outcome, encode_raw, set_thread};
use crate::{Input, Outcome, Settings, TraceWriter};
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// Memory a recorder uses unless told otherwise: 2 MiB.
pub const DEFAULT_MEMORY_BYTES: usize = 2 << 20;

/// How long the writer thread rests when there is nothing to write.
const IDLE: Duration = Duration::from_millis(2);

/// One place in the queue. `turn` says whose turn it is: equal to the position
/// for a producer, one more than the position for the writer thread.
struct Slot {
    turn: AtomicU64,
    words: [AtomicU64; 8],
}

/// A bounded queue for many producers and one consumer, after Dmitry Vyukov's
/// design. The payload is atomic too, which keeps it free of `unsafe`.
struct Ring {
    slots: Box<[Slot]>,
    tail: AtomicU64,
}

impl Ring {
    fn new(capacity: usize) -> Self {
        let slot = |turn| Slot {
            turn: AtomicU64::new(turn),
            words: Default::default(),
        };
        Self {
            slots: (0..capacity as u64).map(slot).collect(),
            tail: AtomicU64::new(0),
        }
    }

    fn slot(&self, position: u64) -> &Slot {
        &self.slots[position as usize & (self.slots.len() - 1)]
    }

    /// Adds a record unless the queue is full.
    fn push(&self, words: &Words) -> bool {
        let mut position = self.tail.load(Ordering::Relaxed);
        loop {
            let slot = self.slot(position);
            let turn = slot.turn.load(Ordering::Acquire);
            if turn < position {
                return false;
            }
            if turn > position {
                position = self.tail.load(Ordering::Relaxed);
                continue;
            }
            match self.tail.compare_exchange_weak(
                position,
                position + 1,
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    for (to, &from) in slot.words.iter().zip(words) {
                        to.store(from, Ordering::Relaxed);
                    }
                    slot.turn.store(position + 1, Ordering::Release);
                    return true;
                }
                Err(current) => position = current,
            }
        }
    }

    /// Takes the record at `head`, which only the writer thread advances.
    fn pop(&self, head: &mut u64) -> Option<Words> {
        let slot = self.slot(*head);
        if slot.turn.load(Ordering::Acquire) != *head + 1 {
            return None;
        }
        let words = std::array::from_fn(|i| slot.words[i].load(Ordering::Relaxed));
        let next_turn = *head + self.slots.len() as u64;
        slot.turn.store(next_turn, Ordering::Release);
        *head += 1;
        Some(words)
    }
}

struct Shared {
    ring: Ring,
    next_seq: AtomicU64,
    dropped: AtomicU64,
    closed: AtomicBool,
}

/// What a recorder did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecorderStats {
    /// Records accepted for writing.
    pub written: u64,
    /// Records lost because the queue was full or the recorder was closed.
    pub dropped: u64,
}

/// Records inputs and outcomes from any number of threads.
///
/// A call encodes the record, takes a sequence number and puts the record into a
/// queue of fixed size. It never waits, allocates or touches the file: if the
/// queue is full, the record is dropped and counted. The sequence number is
/// used up either way, so a gap shows where records are missing.
pub struct Recorder<W: Write + Send + 'static> {
    shared: Arc<Shared>,
    writer: Mutex<Option<JoinHandle<io::Result<W>>>>,
}

impl Recorder<BufWriter<File>> {
    /// Records into a new file.
    pub fn create(path: impl AsRef<Path>, settings: &Settings) -> io::Result<Self> {
        Self::to_file(path, settings, DEFAULT_MEMORY_BYTES)
    }

    /// Records into a new file, using at most about `memory_bytes`.
    pub fn to_file(
        path: impl AsRef<Path>,
        settings: &Settings,
        memory_bytes: usize,
    ) -> io::Result<Self> {
        let buffer = Self::buffer_bytes(memory_bytes);
        let file = BufWriter::with_capacity(buffer, File::create(path)?);
        Self::new(file, settings, memory_bytes)
    }
}

impl<W: Write + Send + 'static> Recorder<W> {
    fn buffer_bytes(memory_bytes: usize) -> usize {
        (memory_bytes / 4).min(64 << 10)
    }

    /// Records into `out`. The queue takes at most `memory_bytes`.
    pub fn new(out: W, settings: &Settings, memory_bytes: usize) -> io::Result<Self> {
        let room = memory_bytes - Self::buffer_bytes(memory_bytes);
        let fitting = (room / size_of::<Slot>()).max(2);
        let capacity = 1 << fitting.ilog2();
        let shared = Arc::new(Shared {
            ring: Ring::new(capacity),
            next_seq: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
            closed: AtomicBool::new(false),
        });
        let writer = TraceWriter::new(out, settings)?;
        let for_writer = Arc::clone(&shared);
        let writer = thread::Builder::new()
            .name("ugv-recorder".into())
            .spawn(move || write_all(&for_writer, writer))?;
        Ok(Self {
            shared,
            writer: Mutex::new(Some(writer)),
        })
    }

    /// The sequence number of the next record. If other threads record at the same time, it
    /// can belong to one of their records.
    pub fn next_seq(&self) -> u64 {
        self.shared.next_seq.load(Ordering::Relaxed)
    }

    /// Records what the application or the GPU did.
    pub fn input(&self, at_ns: u64, input: &Input) {
        let seq = self.shared.next_seq.fetch_add(1, Ordering::Relaxed);
        self.push(&encode_input(seq, at_ns, input));
    }

    /// The same with the thread on which it happened, a number from 1 that you choose. With it,
    /// `ugv explore` does not have to guess which thread did what.
    pub fn input_on(&self, thread: u16, at_ns: u64, input: &Input) {
        let seq = self.shared.next_seq.fetch_add(1, Ordering::Relaxed);
        let mut words = encode_input(seq, at_ns, input);
        set_thread(&mut words, thread);
        self.push(&words);
    }

    /// Records what the code under test decided.
    pub fn outcome(&self, at_ns: u64, outcome: &Outcome) {
        let seq = self.shared.next_seq.fetch_add(1, Ordering::Relaxed);
        self.push(&encode_outcome(seq, at_ns, outcome));
    }

    /// Records something of the project's own. `kind` is the number that
    /// [`Settings::records`] gives to its name.
    pub fn custom(&self, at_ns: u64, kind: u16, small: u32, data: [u64; 5]) {
        let seq = self.shared.next_seq.fetch_add(1, Ordering::Relaxed);
        self.push(&encode_raw(seq, at_ns, kind, small, data));
    }

    fn push(&self, words: &Words) {
        if self.shared.closed.load(Ordering::Relaxed) || !self.shared.ring.push(words) {
            self.shared.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Counts so far.
    pub fn stats(&self) -> RecorderStats {
        let dropped = self.shared.dropped.load(Ordering::Relaxed);
        let taken = self.shared.next_seq.load(Ordering::Relaxed);
        RecorderStats {
            written: taken.saturating_sub(dropped),
            dropped,
        }
    }

    /// Writes everything that is still queued and closes the recording. Call it
    /// when no thread records any more; later records count as dropped. Returns
    /// `None` if the recording was closed before.
    pub fn finish(&self) -> io::Result<Option<W>> {
        self.shared.closed.store(true, Ordering::Release);
        let writer = self
            .writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(writer) = writer else {
            return Ok(None);
        };
        writer.thread().unpark();
        match writer.join() {
            Ok(result) => result.map(Some),
            Err(_) => Err(io::Error::other("the recorder's writer thread panicked")),
        }
    }
}

impl<W: Write + Send + 'static> Drop for Recorder<W> {
    fn drop(&mut self) {
        // An error has nowhere to go here. Call `finish` to see it.
        let _ = self.finish();
    }
}

fn write_all<W: Write>(shared: &Shared, mut writer: TraceWriter<W>) -> io::Result<W> {
    let mut head = 0;
    loop {
        // Read before draining, so that nothing queued earlier is missed.
        let closed = shared.closed.load(Ordering::Acquire);
        while let Some(words) = shared.ring.pop(&mut head) {
            writer.words(&words)?;
        }
        if closed {
            return writer.finish(shared.dropped.load(Ordering::Relaxed));
        }
        thread::park_timeout(IDLE);
    }
}
