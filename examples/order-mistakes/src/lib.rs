//! An allocator with mistakes that show only in some orders of the threads.
//!
//! It tests the search for such mistakes. In a plain replay, where no two calls overlap, no rule
//! is broken by any of them. [`PLANTED`] says for each what it is and in which order it shows,
//! and that was written before anything was run. [`SECOND`] has four more by another author, who
//! did not know the search. What turned out to be different is in `NOTES.md`.
//!
//! The code is a copy of the reference allocator, `ugv-reference`, that keeps its locks for
//! shorter times:
//!
//! * `heaps` packs slots into heaps.
//! * `books` knows every resource, and which fence values must pass before its slot can be given
//!   to another one.
//! * `release` has the lists of dead resources that wait.
//! * `subject` has the locks around these three, and does the steps that need several of them.
//!
//! Without a mistake it is meant to be correct in every order ([`correct`]).

mod books;
mod heaps;
mod planted;
mod release;
mod subject;

pub use planted::{Finding, PLANTED, Planted, SECOND, Variant};

use heaps::Strategy;
use ugv_core::{Factory, Harness, Nanos, Subject};

/// A place in the code where a variant differs from the correct copy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Value,
    ValuesAgain,
    CountDown,
    StillDead,
    Count,
    Compare,
    Order,
    Busy,
    Fresh,
    Room,
    Install,
    // Those of `SECOND`.
    Stamp,
    Enough,
    Clean,
    Walk,
}

/// Which variant of the code runs. None is the correct copy.
#[derive(Clone, Copy, Debug, Default)]
struct Choice(Option<(Place, Variant)>);

impl Choice {
    fn is(self, place: Place, variant: Variant) -> bool {
        self.0 == Some((place, variant))
    }

    /// Any of the three.
    fn at(self, place: Place) -> bool {
        self.0.is_some_and(|(chosen, _)| chosen == place)
    }

    fn mistake(self, place: Place) -> bool {
        self.is(place, Variant::Mistake)
    }

    fn fixed(self, place: Place) -> bool {
        self.is(place, Variant::Fixed)
    }

    fn moved(self, place: Place) -> bool {
        self.is(place, Variant::GapMoved)
    }

    /// One of the two that are not right.
    fn wrong(self, place: Place) -> bool {
        self.mistake(place) || self.moved(place)
    }
}

#[derive(Clone, Copy, Debug)]
struct Config {
    strategy: Strategy,
    /// How long a dead resource keeps its slot, in case it comes back.
    grace_ns: Nanos,
    choice: Choice,
}

fn parse(config: &str) -> Result<Config, String> {
    let mut result = Config {
        strategy: Strategy::FirstFit,
        grace_ns: 500_000_000,
        choice: Choice::default(),
    };
    for part in config.split(',') {
        if let Some(strategy) = Strategy::ALL.into_iter().find(|s| s.name() == part) {
            result.strategy = strategy;
        } else if let Some(ms) = part.strip_prefix("grace-ms=") {
            let ms = ms.parse::<u32>();
            let ms = ms.map_err(|_| format!("`{part}` has no number"))?;
            result.grace_ns = u64::from(ms) * 1_000_000;
        } else {
            let names = Strategy::ALL.map(Strategy::name).join(", ");
            return Err(format!(
                "`{part}` is not a setting; use {names}, grace-ms=N"
            ));
        }
    }
    Ok(result)
}

fn build(config: Config) -> Box<Factory<'static>> {
    Box::new(move |harness: Harness| -> Box<dyn Subject> {
        Box::new(subject::Allocator::new(config, harness))
    })
}

/// The code with one of [`PLANTED`] or [`SECOND`], or with one of its two repairs.
pub fn factory(
    name: &str,
    variant: Variant,
    config: &str,
) -> Result<Box<Factory<'static>>, String> {
    let mut config = parse(config)?;
    let place = planted::PLACES.iter().find(|(known, _)| *known == name);
    let Some((_, place)) = place else {
        let names: Vec<_> = PLANTED.iter().chain(SECOND).map(|p| p.name).collect();
        let names = names.join(", ");
        return Err(format!("`{name}` is not a mistake; use one of: {names}"));
    };
    config.choice = Choice(Some((*place, variant)));
    Ok(build(config))
}

/// The code without a mistake.
pub fn correct(config: &str) -> Result<Box<Factory<'static>>, String> {
    parse(config).map(build)
}
