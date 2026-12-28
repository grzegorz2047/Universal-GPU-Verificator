//! A recording as large as that of a long session. It takes too long for every day:
//!
//! `cargo test --release -p ugv-contents --test size -- --ignored --nocapture`

use std::fs::File;
use std::io::{BufReader, BufWriter, Write as _};
use std::path::Path;
use std::time::Instant;
use ugv_contents::{Recording, check};

const TEXTURES: u64 = 20_000;
const UPLOADS: u64 = 200_000;
const READS: u64 = 2_000_000;

fn write(path: &Path) -> std::io::Result<()> {
    let mut out = BufWriter::new(File::create(path)?);
    writeln!(
        out,
        "{{\"ugv_contents\":1,\"contains\":[\"textures\",\"writes\",\"fills\",\"gpu-writes\",\
         \"write-backs\",\"reads\",\"submissions\",\"waits\",\"fences\"]}}"
    )?;
    let mut records = 0;
    let mut say = |text: String| {
        records += 1;
        writeln!(out, "{{\"type\":{text}}}")
    };
    // Each texture lies on the smaller levels of the one before.
    let start = |texture: u64| texture * 0x11000;
    for texture in 0..TEXTURES {
        let from = start(texture);
        say(format!(
            "\"texture\",\"id\":{texture},\"levels\":[[{from},65536],[{},16384],[{},4096]]",
            from + 0x10000,
            from + 0x14000
        ))?;
    }
    let rounds = UPLOADS / TEXTURES;
    let mut state = 1_u64;
    let mut submission = 0;
    for round in 0..rounds {
        say(format!("\"frame\",\"frame\":{round}"))?;
        for texture in 0..TEXTURES {
            state = state
                .wrapping_mul(0x5851_f42d_4c95_7f2d)
                .wrapping_add(0x1405_7b7e_f767_814f);
            let from = start(texture);
            say(format!("\"written\",\"start\":{from},\"bytes\":65536"))?;
            // One upload in a thousand is missing.
            if !(state >> 40).is_multiple_of(1000) || round == 0 {
                say(format!(
                    "\"filled\",\"texture\":{texture},\"levels\":[0,0],\"from\":\"memory\",\
                     \"queue\":0"
                ))?;
            }
            for _ in 0..READS / UPLOADS {
                say(format!(
                    "\"read\",\"texture\":{texture},\"levels\":[0,0],\"queue\":0"
                ))?;
            }
            if texture % 100 == 99 {
                submission += 1;
                say(format!(
                    "\"submitted\",\"queue\":0,\"submission\":{submission}"
                ))?;
            }
        }
    }
    writeln!(
        out,
        "{{\"type\":\"end\",\"records\":{records},\"dropped\":0}}"
    )?;
    out.flush()
}

#[test]
#[ignore = "takes long and writes 200 MB"]
#[allow(clippy::disallowed_methods)] // This measures the program and is not a replay.
fn a_long_recording_takes_seconds() {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join("contents-size.jsonl");
    write(&path).unwrap();
    println!(
        "{} bytes in {}",
        path.metadata().unwrap().len(),
        path.display()
    );
    let start = Instant::now();
    let recording = Recording::read("size", BufReader::new(File::open(&path).unwrap())).unwrap();
    println!("read after {:?}", start.elapsed());
    let report = check(recording);
    let time = start.elapsed();
    println!("checked after {time:?}\n{:?}", report.reads);
    let reads = report.reads;
    assert_eq!(reads.right + reads.wrong + reads.open, READS);
    assert_eq!(reads.open, 0);
    assert!(reads.wrong > 0);
    assert!(time.as_secs() < 20 || cfg!(debug_assertions));
}
