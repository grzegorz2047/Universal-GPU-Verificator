use crate::{Status, Violation};
use ugv_core::Observer;

/// A rule that a project adds to the built-in ones.
///
/// It watches one run as an [`Observer`] and gives its verdict at the end. What it
/// sees is what the built-in rules see, both in replays and in recordings that are
/// judged as they are.
pub trait CustomRule: Observer {
    /// The name used in reports and settings. It contains a dot, so that it never
    /// collides with a rule of `ugv`: `project.rule`.
    fn name(&self) -> &'static str;

    /// The verdict, once the run is over. A rule that found nothing to check says
    /// [`Status::Skipped`]. Violations name [`Rule::Custom`](crate::Rule::Custom)
    /// with the name of this rule.
    fn verdict(&self) -> (Status, Vec<Violation>);
}
