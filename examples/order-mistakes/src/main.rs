//! The commands of `ugv` for the allocator with the planted mistakes, and the tables about how
//! well they are found:
//!
//! ```text
//! cargo run --release -p order-mistakes -- explore --bug locks-crossed --workload shared-queues
//! cargo run --release -p order-mistakes -- table explore --seconds 10 --save target/orders
//! cargo run --release -p order-mistakes -- table explore --seconds 10 --without-points
//! cargo run --release -p order-mistakes -- table thread-switch --seconds 10
//! cargo run --release -p order-mistakes -- table real-time
//! cargo run --release -p order-mistakes -- table repairs --save target/orders
//! cargo run --release -p order-mistakes -- table repeat --save target/orders
//! cargo run --release -p order-mistakes -- table no-alarms --seeds 8 --orders 2500
//! ```

mod table;

use order_mistakes::{Variant, correct, factory};
use std::process::ExitCode;
use ugv_cli::Target;
use ugv_core::Factory;

/// The allocator. A known bug is the name of a mistake, with `:fixed` or `:moved` for its repairs.
struct Planted;

impl Target for Planted {
    fn name(&self) -> &str {
        "order-mistakes"
    }

    fn configs(&self) -> Vec<String> {
        let all = ["first-fit,grace-ms=1", "fullest-heap", "first-fit"];
        all.map(str::to_owned).into()
    }

    fn factory(&self, config: &str, bug: Option<&str>) -> Result<Box<Factory<'static>>, String> {
        let Some(bug) = bug else {
            return correct(config);
        };
        let (name, variant) = match bug.split_once(':') {
            None => (bug, Variant::Mistake),
            Some((name, "fixed")) => (name, Variant::Fixed),
            Some((name, "moved")) => (name, Variant::GapMoved),
            Some((_, other)) => return Err(format!("`{other}` is neither `fixed` nor `moved`")),
        };
        factory(name, variant, config)
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().is_some_and(|a| a == "table") {
        return match table::run(&args[1..]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("error: {message}");
                ExitCode::from(2)
            }
        };
    }
    ugv_cli::main_with(&Planted)
}
