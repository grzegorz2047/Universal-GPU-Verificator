//! Compares what a program wrote down about itself in two runs.
//!
//! The runs are compared at equal progress and not at equal time, because a slower run has
//! done less by then. `docs/RUNS.md` specifies the files and explains the method. Nothing in
//! here replays anything, and no crate for the rules or the fake GPU is needed.
//!
//! ```
//! let run = |free: u32| {
//!     let line = |t: u32| format!(r#"{{"t":{t},"values":{{"free":{free},"loaded":{t}}}}}"#);
//!     let lines: Vec<String> = (0..50).map(line).collect();
//!     let first = r#"{"ugv_run":1,"axis":"loaded","figures":{"loaded":{"kind":"total"}}}"#;
//!     let text = format!("{first}\n{}\n", lines.join("\n"));
//!     ugv_runs::Run::read("example", text.as_bytes(), None).unwrap()
//! };
//! let comparison = ugv_runs::compare(&run(100), &run(80), [&[], &[]], None).unwrap();
//! assert_eq!(comparison.report.figures[0].parting.as_ref().unwrap().difference, -20.0);
//! ```

mod budget;
mod compare;
mod curve;
mod forecast;
mod forecast_page;
mod forecast_text;
mod method;
mod page;
mod read;
mod scatter;
mod text;

pub use compare::{
    Bound, Comparison, EndReport, Extreme, FigureReport, Gaps, Judged, MarkReport, Pause, Report,
    Row, RunReport, SettingReport, Steps, Stretch, Used, compare, sort_by_settings,
};
pub use forecast::{
    Basis as RunBasis, Change, End, Forecast, ForecastOptions, ForecastReport, Highest, PartReport,
    Saving, StepReport, WhatIfReport, forecast,
};
pub use read::{Better, Figure, Kind, Limit, Run};
pub use scatter::Basis;
