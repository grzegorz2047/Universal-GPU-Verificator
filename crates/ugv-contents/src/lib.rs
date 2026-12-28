//! Checks whether each level of a texture holds the right data when it is read.
//!
//! It reads a recording of what a program sent to its textures, and of what the application did
//! with its memory. It runs no code and needs no GPU. `docs/CONTENTS.md` specifies the file and
//! explains the method.

mod check;
mod facts;
mod line;
mod names;
mod order;
mod read;
mod record;
mod report;
mod space;
mod state;

pub use check::{Outcome, ReadOf, check, check_each};
pub use names::Why;
pub use record::Recording;
pub use report::{Event, Fault, Missed, Open, Place, Reads, Report, Rule, RuleReport, Status};
