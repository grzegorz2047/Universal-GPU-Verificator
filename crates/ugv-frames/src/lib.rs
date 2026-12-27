//! Finds the pass of a frame that broke the picture first.
//!
//! It reads short descriptions of what each pass read and wrote, from a good frame and a bad one,
//! and draws nothing. `docs/FRAMES.md` specifies the file and explains the method.

mod check;
mod compare;
mod content;
mod diff;
mod facts;
mod matching;
mod read;
mod report;
mod text;

pub use check::{Check, Hint, check};
pub use compare::compare;
pub use content::{Common, Content, Format, measure};
pub use diff::{Area, Figure, Tolerance};
pub use read::{Constant, Frames, Kind};
pub use report::{
    Compared, Comparison, Finding, FrameReport, MatchReport, Next, Options, Outside, PassNames,
    Range, Report, Scene, SideReport, What,
};
