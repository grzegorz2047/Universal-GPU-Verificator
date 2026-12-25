//! Tests an allocator that has nothing in common with the usual ones: no free
//! lists, and no way to give back a single resource.
//!
//! * [`regions`] is the code under test. It fills heaps from front to back and
//!   recycles a heap as a whole.
//! * [`rule`] is a rule that only makes sense for this design, written with the
//!   public trait [`CustomRule`](ugv_judge::CustomRule).
//! * [`adapter`] connects both with `ugv`.
//!
//! Rule 3 of `ugv` asks for each dead resource to be reclaimed soon. That is what
//! this design gives up on purpose, so `rules.json` switches it off and sets a
//! limit for the rule that takes its place.

pub mod adapter;
pub mod regions;
pub mod rule;
