//! The recorder: many threads, bounded memory, honest drop counts.

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use ugv_trace::{DEFAULT_MEMORY_BYTES, Input, Recorder, Recording, ResourceId, Settings};

#[test]
fn many_threads_lose_nothing_that_is_not_counted() {
    let recorder =
        Arc::new(Recorder::new(Vec::new(), &Settings::default(), DEFAULT_MEMORY_BYTES).unwrap());
    let threads: Vec<_> = (0..8u64)
        .map(|t| {
            let recorder = Arc::clone(&recorder);
            thread::spawn(move || {
                for i in 0..5_000 {
                    let id = ResourceId(t << 32 | i);
                    recorder.input(i, &Input::Pinned { id });
                }
            })
        })
        .collect();
    for t in threads {
        t.join().unwrap();
    }
    let file = recorder.finish().unwrap().unwrap();
    let recording = Recording::read(&file[..]).unwrap();
    let kept = recording.inputs.records().len() as u64;
    assert_eq!(kept + recording.inputs.dropped(), 40_000);
    assert_eq!(kept, recorder.stats().written);

    // Within one thread, the sequence follows the order of the calls.
    let mut last = [None; 8];
    for r in recording.inputs.records() {
        let Input::Pinned { id } = r.what else {
            panic!()
        };
        let thread = (id.0 >> 32) as usize;
        assert!(last[thread] < Some(id.0));
        last[thread] = Some(id.0);
    }
}

/// A file that does not take any data until told so.
struct Stuck(Receiver<()>, Vec<u8>);

impl Write for Stuck {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let _ = self.0.recv();
        self.1.write(data)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn a_stuck_disk_drops_records_and_does_not_block() {
    let (release, wait) = channel();
    // The header is written before the threads start.
    for _ in 0..8 {
        release.send(()).unwrap();
    }
    let recorder = Recorder::new(Stuck(wait, Vec::new()), &Settings::default(), 64 << 10).unwrap();
    for i in 0..10_000 {
        recorder.input(i, &Input::Pinned { id: ResourceId(i) });
    }
    let dropped = recorder.stats().dropped;
    assert!(dropped > 9_000, "only {dropped} dropped");
    drop(release);
    let out = recorder.finish().unwrap().unwrap();
    let recording = Recording::read(&out.1[..]).unwrap();
    assert_eq!(recording.inputs.dropped(), dropped);
}
