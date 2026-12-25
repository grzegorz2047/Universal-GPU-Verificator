//! Cost of recording one event, as seen by the calling thread.
//!
//! Run with `cargo bench -p ugv-trace`.
#![allow(clippy::disallowed_methods)] // measuring real time is the point

use std::hint::black_box;
use std::io;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};
use ugv_trace::{DEFAULT_MEMORY_BYTES, Input, Recorder, ResourceId, Settings};

/// Smaller than the queue, so that a burst measures recording, not dropping.
const BURST: u64 = 2_000;
const BURSTS: u64 = 200;

fn main() {
    println!("threads  ns/record (median)  ns/record (worst burst)  dropped");
    for threads in [1, 2, 4] {
        let recorder = Arc::new(
            Recorder::new(io::sink(), &Settings::default(), DEFAULT_MEMORY_BYTES).unwrap(),
        );
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                let recorder = Arc::clone(&recorder);
                thread::spawn(move || bursts(&recorder))
            })
            .collect();
        let mut costs: Vec<f64> = workers
            .into_iter()
            .flat_map(|w| w.join().unwrap())
            .collect();
        costs.sort_by(f64::total_cmp);
        println!(
            "{threads:>7}  {:>18.1}  {:>23.1}  {:>7}",
            costs[costs.len() / 2],
            costs[costs.len() - 1],
            recorder.stats().dropped
        );
    }
}

fn bursts(recorder: &Recorder<io::Sink>) -> Vec<f64> {
    (0..BURSTS)
        .map(|_| {
            let start = Instant::now();
            for i in 0..BURST {
                recorder.input(
                    black_box(i),
                    &Input::Pinned {
                        id: ResourceId(black_box(i)),
                    },
                );
            }
            let cost = start.elapsed().as_nanos() as f64 / BURST as f64;
            // Give the writer thread time to empty the queue.
            thread::sleep(Duration::from_millis(3));
            cost
        })
        .collect()
}
