//! Writes the description of two frames of the small renderer that the tests use, with a fault if
//! you like. For trying `ugv frames`:
//!
//! ```text
//! draw_frames good.jsonl
//! draw_frames bad.jsonl other-machine light nan
//! ```

#[path = "../tests/renderer/mod.rs"]
mod renderer;

use renderer::record::Recorder;
use renderer::{Fault, Listed, PASSES, Setup, render};
use ugv_frames::Format;

/// The words for the faults.
const FAULTS: [(&str, Fault); 14] = [
    ("nan", Fault::Nan),
    ("zero", Fault::Zero),
    ("double", Fault::Double),
    ("swapped", Fault::Swapped),
    ("dots", Fault::Dots),
    ("old-square", Fault::OldSquare),
    ("upside-down", Fault::UpsideDown),
    ("small-part", Fault::SmallPart),
    ("wrong-tile", Fault::WrongTile(Listed::AsHappened)),
    ("wrong-tile-hidden", Fault::WrongTile(Listed::AsIntended)),
    ("wrong-read", Fault::WrongRead(Listed::AsHappened)),
    ("wrong-read-hidden", Fault::WrongRead(Listed::AsIntended)),
    ("no-write", Fault::NoWrite),
    ("shared-memory", Fault::SharedMemory),
];

fn main() -> std::process::ExitCode {
    match draw() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            std::process::ExitCode::from(2)
        }
    }
}

fn draw() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    let words: Vec<&str> = FAULTS.iter().map(|(word, _)| *word).collect();
    let help = format!(
        "draw_frames FILE [other-time] [other-machine] [other-order] [gaps] [scene N] \
         [PASS FAULT]...\nthe passes are {}\nthe faults are {}",
        PASSES.join(", "),
        words.join(", ")
    );
    let file = args.next().ok_or_else(|| help.clone())?;
    let (mut setup, mut recorder) = (Setup::new(1), Recorder::default());
    while let Some(word) = args.next() {
        match word.as_str() {
            "other-time" => {
                (setup.time, setup.noise, setup.shift) = (3.2, 7, 0.5);
                setup.used = 0.75;
            }
            "other-machine" => {
                (setup.size, setup.hdr, recorder.machine) = ([106, 64], Format::R11g11b10f, "m2");
            }
            "other-order" => (recorder.names, recorder.order) = (false, 1),
            "gaps" => recorder.gaps = setup.scene + 1,
            "scene" => {
                let number = args.next().and_then(|number| number.parse().ok());
                setup.scene = number.ok_or("after `scene` comes a number")?;
            }
            name => {
                // A name, or a number from 1.
                let pass = PASSES.iter().position(|pass| *pass == name);
                let pass = pass.or_else(|| Some(name.parse::<usize>().ok()?.wrapping_sub(1)));
                let fault = args
                    .next()
                    .and_then(|fault| FAULTS.iter().find(|f| f.0 == fault));
                let (Some(pass), Some((_, fault))) = (pass.filter(|p| *p < PASSES.len()), fault)
                else {
                    return Err(help);
                };
                setup.faults.push((pass, *fault));
            }
        }
    }
    std::fs::write(&file, recorder.write(&render(&setup))).map_err(|e| format!("{file}: {e}"))
}
