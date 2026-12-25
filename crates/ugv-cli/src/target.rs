use crate::RuleSettings;
use std::sync::Arc;
use ugv_core::{Factory, Profile};
use ugv_judge::{CustomRule, Rule};
use ugv_reference::{Bug, Config, Strategy};
use ugv_trace::synth::Scenario;

/// A mistake that a target can make on purpose, to calibrate the judge.
#[derive(Clone, Copy, Debug)]
pub struct KnownBug {
    /// Its name.
    pub name: &'static str,
    /// The rule that has to be named.
    pub rule: Rule,
    /// The workload in which the mistake matters. Rule 5 has its own.
    pub scenario: Scenario,
    /// The faults under which the mistake matters.
    pub profile: Profile,
    /// The configurations in which it matters. Empty means all of the target.
    pub configs: &'static [&'static str],
    /// Written after the judge, by somebody who did not know it. Only shown.
    pub blind: bool,
}

/// Code that can be tested.
pub trait Target: Sync {
    /// The name shown in reports.
    fn name(&self) -> &str;

    /// Descriptions of the configurations to check, the default one first. Each
    /// has to work with [`factory`](Self::factory).
    fn configs(&self) -> Vec<String>;

    /// Mistakes that can be switched on. None unless you want to calibrate.
    fn bugs(&self) -> Vec<KnownBug> {
        Vec::new()
    }

    /// Rules of your own, made anew for each run. `settings` has the limits that the
    /// user gave them. None unless you write some.
    fn rules(&self, _settings: &RuleSettings) -> Vec<Arc<dyn CustomRule>> {
        Vec::new()
    }

    /// Returns what builds the code in this configuration, or explains what is
    /// wrong with the description.
    fn factory(&self, config: &str, bug: Option<&str>) -> Result<Box<Factory<'static>>, String>;
}

/// The reference implementation.
///
/// Configurations look like `first-fit` or `fullest-heap,grace-ms=100,heap-mib=32`.
#[derive(Clone, Copy, Debug)]
pub struct ReferenceTarget;

fn parse(config: &str) -> Result<Config, String> {
    let mut result = Config::default();
    for part in config.split(',') {
        let number = |text: &str| {
            let n = text.parse::<u32>().ok().filter(|n| *n > 0);
            n.map(u64::from)
                .ok_or(format!("`{text}` in `{part}` is not a number"))
        };
        if let Some(strategy) = Strategy::ALL.into_iter().find(|s| s.name() == part) {
            result.strategy = strategy;
        } else if let Some(ms) = part.strip_prefix("grace-ms=") {
            result.grace_ns = number(ms)? * 1_000_000;
        } else if let Some(mib) = part.strip_prefix("heap-mib=") {
            result.heap_bytes = Some(number(mib)? << 20);
        } else {
            let names: Vec<_> = Strategy::ALL.iter().map(|s| s.name()).collect();
            let names = names.join(", ");
            return Err(format!(
                "`{part}` is not a setting; use {names}, grace-ms=N, heap-mib=N"
            ));
        }
    }
    Ok(result)
}

impl Target for ReferenceTarget {
    fn name(&self) -> &str {
        "reference"
    }

    fn configs(&self) -> Vec<String> {
        // Without a grace period, slots are reused as soon as the GPU allows it. That
        // is where most mistakes in waiting show, so correct code has to be checked
        // there, too.
        let usual = Strategy::ALL.iter().map(|s| s.name().to_owned());
        let short = Strategy::ALL.iter();
        let short = short.map(|s| format!("{},grace-ms=1", s.name()));
        usual.chain(short).collect()
    }

    fn bugs(&self) -> Vec<KnownBug> {
        const ALL: &[&str] = &[];
        // The usual grace period is longer than almost all work of the generator, so
        // memory is rarely reused too early, even if the code forgets to wait.
        const NO_GRACE: &[&str] = &["first-fit,grace-ms=1", "fullest-heap,grace-ms=1"];
        // The rule for each bug was fixed before the judge was finished, or, for the
        // blind ones, before the judge had seen them.
        let expected = |bug| match bug {
            Bug::LostRevivedCandidate => (Rule::ReclaimInTime, Profile::None, ALL),
            Bug::EarlyReturnAfterSignalFailure => {
                (Rule::ReuseAfterFence, Profile::FailedSignal, NO_GRACE)
            }
            Bug::FencePublishedBeforeSignal => {
                (Rule::ReuseAfterFence, Profile::ThreadSwitch, NO_GRACE)
            }
            Bug::RebuildAndSortEveryStep => (Rule::BoundedWork, Profile::None, ALL),
            Bug::ReuseWithoutZeroing => (Rule::CleanBeforeRead, Profile::None, ALL),
            Bug::LastQueueOnly => (Rule::ReuseAfterFence, Profile::LateFence, NO_GRACE),
            Bug::LeakAfterFailedPlacement => (Rule::BooksBalance, Profile::FlakyCalls, ALL),
            Bug::UploadTrustedTooEarly => (Rule::CleanBeforeRead, Profile::FlakyCalls, ALL),
            Bug::ClearNotAnnounced => (Rule::CleanBeforeRead, Profile::None, ALL),
            Bug::RevivedWhileBeingFreed => (Rule::ReuseAfterFence, Profile::ThreadSwitch, NO_GRACE),
            Bug::PinsIgnored => (Rule::ReuseAfterFence, Profile::None, ALL),
            Bug::WriteIgnoresReads => (Rule::ReuseAfterFence, Profile::None, ALL),
            Bug::OneUnpinEndsAll => (Rule::ReuseAfterFence, Profile::None, ALL),
            Bug::WaitsInOrder => (Rule::ReclaimInTime, Profile::None, ALL),
            Bug::DiscardedUploadTrusted => (Rule::CleanBeforeRead, Profile::None, ALL),
            Bug::DiscardDropsOtherHolds => (Rule::ReuseAfterFence, Profile::None, NO_GRACE),
            Bug::WriteIgnoresWrites => (Rule::ReuseAfterFence, Profile::None, ALL),
            Bug::ResubmissionForgotten => (Rule::ReuseAfterFence, Profile::None, NO_GRACE),
        };
        let scenario = |bug| match bug {
            // These need several queues that use the same memory.
            Bug::LastQueueOnly | Bug::ClearNotAnnounced => Scenario::Sharing,
            // Resources have to come back at about the time they are freed.
            Bug::RevivedWhileBeingFreed => Scenario::Sharing,
            // Here, resources stay pinned for long after they were released, some twice.
            Bug::PinsIgnored | Bug::OneUnpinEndsAll => Scenario::Sharing,
            // Only here, a queue overwrites what others read, and one is busy for long.
            Bug::WriteIgnoresReads | Bug::WriteIgnoresWrites | Bug::WaitsInOrder => {
                Scenario::Sharing
            }
            // Here, resources go away while a list still uses them, or right after it was
            // submitted again.
            Bug::DiscardDropsOtherHolds | Bug::ResubmissionForgotten => Scenario::Sharing,
            _ => Scenario::Streaming,
        };
        let known = |bug: Bug| {
            let (rule, profile, configs) = expected(bug);
            KnownBug {
                name: bug.name(),
                rule,
                scenario: scenario(bug),
                profile,
                configs,
                blind: Bug::BLIND.contains(&bug),
            }
        };
        Bug::ALL.into_iter().map(known).collect()
    }

    fn factory(&self, config: &str, bug: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let mut config = parse(config)?;
        if let Some(name) = bug {
            let bug = Bug::ALL.into_iter().find(|b| b.name() == name);
            config.bug = Some(bug.ok_or_else(|| {
                let names: Vec<_> = Bug::ALL.iter().map(|b| b.name()).collect();
                format!("`{name}` is not a bug; use one of: {}", names.join(", "))
            })?);
        }
        Ok(Box::new(move |harness| {
            ugv_reference::build(config, harness)
        }))
    }
}
