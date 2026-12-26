//! Runs in real time in which the code under test fails.

use ugv_cli::{Checker, LiveRun, RuleSettings, Target};
use ugv_core::{Factory, Harness, MemoryReport, Subject};
use ugv_trace::Input;
use ugv_trace::synth::{Streaming, streaming};

/// The function of the subject that panics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum In {
    Create,
    Input,
    Maintain,
    Finish,
}

impl In {
    fn reached(self, here: Self) {
        if self == here {
            panic!("the books are wrong in {here:?}");
        }
    }
}

impl Subject for In {
    fn input(&self, _: &Input) {
        self.reached(Self::Input);
    }
    fn maintain(&self) {
        self.reached(Self::Maintain);
    }
    fn memory(&self) -> MemoryReport {
        MemoryReport::default()
    }
    fn finish(&self) {
        self.reached(Self::Finish);
    }
}

struct Panics(In);

impl Target for Panics {
    fn name(&self) -> &str {
        "panics"
    }
    fn configs(&self) -> Vec<String> {
        vec!["default".to_owned()]
    }
    fn factory(&self, _: &str, _: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let place = self.0;
        Ok(Box::new(move |_: Harness| {
            place.reached(In::Create);
            Box::new(place)
        }))
    }
}

#[test]
fn a_panic_in_a_live_run_is_an_error_with_its_message() {
    let script = streaming(Streaming {
        duration_ms: 100,
        ..Streaming::quick(1)
    });
    let rules = RuleSettings::default();
    for place in [In::Create, In::Input, In::Maintain, In::Finish] {
        let target = Panics(place);
        let checker = Checker::new(&target, "default", None, &rules).unwrap();
        let error = LiveRun::of_script(&checker, &script).unwrap_err();
        let expected = format!("the code under test panicked: the books are wrong in {place:?}");
        assert_eq!(error.to_string(), expected);
    }
}
