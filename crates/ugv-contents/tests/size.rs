//! Recordings as large as those of a long session. They take too long for every day:
//!
//! `cargo test --release -p ugv-contents --test size -- --ignored --nocapture`

use std::fs::File;
use std::io::{BufReader, BufWriter, Write as _};
use std::path::Path;
use std::time::Instant;
use ugv_contents::{Reads, Recording, check};

const TEXTURES: u64 = 20_000;
const UPLOADS: u64 = 200_000;
const READS: u64 = 2_000_000;

/// Hands over all lines of a recording but the first and the last one.
type Fill<'a> = &'a dyn Fn(&mut dyn FnMut(String));

/// Writes a recording. `fill` gives it all lines but the first and the last one.
fn write(path: &Path, fill: Fill) {
    let mut out = BufWriter::new(File::create(path).unwrap());
    writeln!(
        out,
        "{{\"ugv_contents\":1,\"contains\":[\"textures\",\"writes\",\"fills\",\"gpu-writes\",\
         \"write-backs\",\"reads\",\"submissions\",\"waits\",\"fences\"]}}"
    )
    .unwrap();
    let mut records = 0;
    fill(&mut |text| {
        records += 1;
        writeln!(out, "{{\"type\":{text}}}").unwrap();
    });
    let end = format!("{{\"type\":\"end\",\"records\":{records},\"dropped\":0}}");
    writeln!(out, "{end}").unwrap();
    out.flush().unwrap();
}

/// Writes a recording and checks it.
#[allow(clippy::disallowed_methods)] // This measures the program and is not a replay.
fn measure(name: &str, fill: Fill) -> Reads {
    let file = format!("contents-size-{name}.jsonl");
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(file);
    write(&path, fill);
    println!(
        "{} bytes in {}",
        path.metadata().unwrap().len(),
        path.display()
    );
    let start = Instant::now();
    let recording = Recording::read(name, BufReader::new(File::open(&path).unwrap())).unwrap();
    println!("read after {:?}", start.elapsed());
    let reads = check(recording).reads;
    let time = start.elapsed();
    println!("checked after {time:?}\n{reads:?}");
    assert!(time.as_secs() < 20 || cfg!(debug_assertions));
    reads
}

fn session(say: &mut dyn FnMut(String)) {
    // Each texture lies on the smaller levels of the one before.
    let start = |texture: u64| texture * 0x11000;
    for texture in 0..TEXTURES {
        let from = start(texture);
        say(format!(
            "\"texture\",\"id\":{texture},\"levels\":[[{from},65536],[{},16384],[{},4096]]",
            from + 0x10000,
            from + 0x14000
        ));
    }
    let rounds = UPLOADS / TEXTURES;
    let mut state = 1_u64;
    let mut submission = 0;
    for round in 0..rounds {
        say(format!("\"frame\",\"frame\":{round}"));
        for texture in 0..TEXTURES {
            state = state
                .wrapping_mul(0x5851_f42d_4c95_7f2d)
                .wrapping_add(0x1405_7b7e_f767_814f);
            let from = start(texture);
            say(format!("\"written\",\"start\":{from},\"bytes\":65536"));
            // One upload in a thousand is missing.
            if !(state >> 40).is_multiple_of(1000) || round == 0 {
                say(format!(
                    "\"filled\",\"texture\":{texture},\"levels\":[0,0],\"from\":\"memory\",\
                     \"queue\":0"
                ));
            }
            for _ in 0..READS / UPLOADS {
                say(format!(
                    "\"read\",\"texture\":{texture},\"levels\":[0,0],\"queue\":0"
                ));
            }
            if texture % 100 == 99 {
                submission += 1;
                say(format!(
                    "\"submitted\",\"queue\":0,\"submission\":{submission}"
                ));
            }
        }
    }
}

#[test]
#[ignore = "takes long and writes 200 MB"]
fn a_long_recording_takes_seconds() {
    let reads = measure("session", &session);
    assert_eq!(reads.right + reads.wrong + reads.open, READS);
    assert_eq!(reads.open, 0);
    assert!(reads.wrong > 0);
}

/// A program that knows only pages. All of them are written once more with the same bytes, which a
/// hash shows, and then perhaps again. Jobs on the GPU write next to them.
fn pages(say: &mut dyn FnMut(String)) {
    for texture in 0..UPLOADS / 10 {
        let level = |level: u64| (texture * 10 + level) * 0x1_0000;
        let levels: Vec<_> = (0..10).map(|i| format!("[{},65536]", level(i))).collect();
        say(format!(
            "\"texture\",\"id\":{texture},\"levels\":[{}]",
            levels.join(",")
        ));
    }
    let place = |i: u64| format!("\"start\":{},\"bytes\":65536", i * 0x1_0000);
    let level = |i: u64| {
        let (texture, level) = (i / 10, i % 10);
        format!("\"texture\":{texture},\"levels\":[{level},{level}],\"queue\":0")
    };
    for round in 0..2 {
        for i in 0..UPLOADS {
            let place = place(i);
            say(format!("\"written\",{place},\"possible\":true"));
            say(format!("\"hash\",{place},\"hash\":\"h{i}\""));
            if round == 0 {
                say(format!("\"filled\",{},\"from\":\"memory\"", level(i)));
                let job = place_of_job(i);
                say(format!("\"written\",{job},\"queue\":0"));
                say(format!("\"hash\",{job},\"hash\":\"j{i}\""));
            }
        }
    }
    for i in 0..UPLOADS {
        say(format!("\"written\",{},\"possible\":true", place(i)));
        say(format!("\"read\",{}", level(i)));
    }
    say("\"submitted\",\"queue\":0,\"submission\":1".to_owned());
}

fn place_of_job(i: u64) -> String {
    format!("\"start\":{},\"bytes\":4096", (UPLOADS + 2 * i) * 0x1_0000)
}

#[test]
#[ignore = "takes long and writes 100 MB"]
fn many_hashes_take_seconds() {
    let reads = measure("pages", &pages);
    assert_eq!(reads.open, UPLOADS);
}

/// One large level, written page by page. Then one page changes in each frame.
fn one_page_a_frame(say: &mut dyn FnMut(String)) {
    const PAGES: u64 = 16_384;
    let level = PAGES * 4096;
    say(format!("\"texture\",\"id\":1,\"levels\":[[0,{level}]]"));
    let write = |page: u64| format!("\"written\",\"start\":{},\"bytes\":4096", page * 4096);
    for page in 0..PAGES {
        say(write(page));
    }
    let level = "\"texture\":1,\"levels\":[0,0],\"queue\":0";
    for frame in 1..=FRAMES {
        say(write(frame * 37 % PAGES));
        say(format!("\"filled\",{level},\"from\":\"memory\""));
        say(format!("\"read\",{level}"));
        say(format!("\"submitted\",\"queue\":0,\"submission\":{frame}"));
    }
}

const FRAMES: u64 = 3600;

#[test]
#[ignore = "takes long"]
fn a_level_of_many_pages_takes_seconds() {
    let reads = measure("frames", &one_page_a_frame);
    assert_eq!(reads.right, FRAMES);
}
