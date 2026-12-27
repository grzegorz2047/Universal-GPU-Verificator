//! The report as text.

use crate::content::CELLS;
use crate::diff::{Area, Figure};
use crate::report::{
    Compared, Comparison, Finding, FrameReport, Outside, PassNames, Range, Scene, SideReport, What,
};
use std::fmt::Write as _;

/// What no comparison of this kind can tell.
const LIMITS: [&str; 5] = [
    "it knows only what the files say. A read that a file forgets to mention is not noticed",
    "a fault that is within the tolerance is not seen where it begins, but perhaps where it grows",
    "it says where the pictures part, and not whether the code or the data is wrong",
    "work on several queues at the same time is read as if it was one after the other",
    "what a pass did between two contents, such as a single draw, is not visible",
];

/// So many findings, inputs or passes are listed. The rest is counted; `--json` has all.
const LISTED: usize = 5;

/// So many decimals that a number has about four digits.
fn number(value: f64) -> String {
    let mut size = value.abs();
    if size == 0.0 {
        return "0".to_owned();
    }
    if !(1e-6..1e15).contains(&size) {
        return format!("{value:.2e}");
    }
    let mut decimals = 0;
    while size < 1000.0 {
        size *= 10.0;
        decimals += 1;
    }
    let text = format!("{value:.decimals$}");
    if text.contains('.') {
        text.trim_end_matches('0').trim_end_matches('.').to_owned()
    } else {
        text
    }
}

/// `1 pass`, `2 passes`.
fn count(number: usize, one: &str, many: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { many })
}

fn numbers(numbers: &[usize]) -> String {
    let mut words: Vec<String> = numbers.iter().take(8).map(usize::to_string).collect();
    if numbers.len() > 8 {
        words.push("...".to_owned());
    }
    words.join(", ")
}

/// `pass 3 "light" (4 in B)`
fn pass(names: &PassNames) -> String {
    let several = names.a.len().max(names.b.len()) > 1;
    let word = if several { "passes" } else { "pass" };
    match (names.a.as_slice(), names.b.as_slice()) {
        ([], b) => format!("{word} {} of B \"{}\"", numbers(b), names.name),
        (a, []) => format!("{word} {} of A \"{}\"", numbers(a), names.name),
        (a, b) if a == b => format!("{word} {} \"{}\"", numbers(a), names.name),
        (a, b) => format!(
            "{word} {} \"{}\" ({} in B)",
            numbers(a),
            names.name,
            numbers(b)
        ),
    }
}

/// `x 20 to 45 %, y 60 to 75 %`
fn area(area: &Area) -> String {
    let all = CELLS * CELLS;
    let percent = |[from, to]: [usize; 2]| {
        let percent = |i: usize| i * 100 / CELLS;
        format!("{} to {} %", percent(from), percent(to))
    };
    if area.cells == all {
        return "everywhere".to_owned();
    }
    format!(
        "in {} of {all} cells, x {}, y {} from the top left",
        area.cells,
        percent(area.columns),
        percent(area.rows)
    )
}

fn ratio(ratio: Option<f64>) -> String {
    ratio.map_or("never within it".to_owned(), |ratio| {
        format!("{:.1} x", ratio.min(9999.0))
    })
}

impl Figure {
    fn words(&self) -> String {
        const CHANNELS: [&str; 4] = ["red", "green", "blue", "alpha"];
        let channel = self
            .channel
            .map_or(String::new(), |c| format!(", {}", CHANNELS[c.min(3)]));
        let what = match self.what {
            "NaN" => "NaN, share",
            "infinite" => "infinite, share",
            "negative" => "negative, share",
            "grid" => "all cells of the grid",
            "cell" => "the worst cell of the grid",
            "most frequent" => "most frequent, share",
            "only value" => "the value of all pixels",
            what => what,
        };
        let values = match (self.a, self.b) {
            (Some(a), Some(b)) => format!("{} in A, {} in B", number(a), number(b)),
            (_, Some(off)) if self.what == "grid" => {
                format!("differ by {} on average", number(off))
            }
            (Some(a), _) => format!("{} in A, not finite in B", number(a)),
            (_, Some(b)) => format!("not finite in A, {} in B", number(b)),
            _ => String::new(),
        };
        format!("{what}{channel}: {values}; {}", ratio(self.ratio))
    }
}

fn compared(text: &mut String, title: &str, compared: &Compared, figures: usize) {
    let _ = writeln!(
        text,
        "      {title} {}, {}: {}",
        compared.slot,
        compared.texture,
        state(compared)
    );
    details(text, compared, figures);
}

/// `differs, 3.2 x`
fn state(compared: &Compared) -> String {
    if ["differs", "no difference seen"].contains(&compared.state) {
        let quiet = compared.state == "no difference seen" && compared.other_bytes;
        let bytes = if quiet { ", but other bytes" } else { "" };
        format!("{}, {}{bytes}", compared.state, ratio(compared.ratio))
    } else {
        compared.state.to_owned()
    }
}

/// The figures that differ, and where.
fn details(text: &mut String, compared: &Compared, figures: usize) {
    if compared.state != "differs" {
        return;
    }
    for figure in compared.figures.iter().take(figures) {
        if figure.ratio.is_none_or(|ratio| ratio > 1.0) {
            let _ = writeln!(text, "          {}", figure.words());
        }
    }
    if let Some(place) = &compared.area {
        let _ = writeln!(text, "          where: {}", area(place));
    }
}

fn finding(text: &mut String, finding: &Finding, first: &str) {
    let what = match finding.what {
        What::Pass => String::new(),
        What::Group => ", passes that nothing tells apart".to_owned(),
        What::Loop => ", a loop: they feed the picture back into itself".to_owned(),
        What::Missing => {
            ", a pass that only one side has, and who reads something else then".to_owned()
        }
    };
    let passes: Vec<String> = finding.passes.iter().map(pass).collect();
    let _ = writeln!(
        text,
        "  {first}{}, matched {}{what}",
        passes.join(" + "),
        finding.matched
    );
    let _ = writeln!(text, "      {}", finding.why);
    for (title, all) in [("in ", &finding.inputs), ("out", &finding.outputs)] {
        for one in all.iter().take(LISTED + 3) {
            compared(text, title, one, 3);
        }
        if all.len() > LISTED + 3 {
            let _ = writeln!(text, "      {title} {} more", all.len() - LISTED - 3);
        }
    }
    for doubt in finding.doubts.iter().take(LISTED) {
        let _ = writeln!(text, "      not certain: {doubt}");
    }
    if finding.causes.is_empty() {
        let _ = writeln!(
            text,
            "      what it could be: the file shows no reason. What is left is what it does not say: \
             the state (blending, tests, samplers, viewport), or what really runs"
        );
    }
    for cause in finding.causes.iter().take(LISTED + 3) {
        let _ = writeln!(text, "      what it could be: {cause}");
    }
    if finding.causes.len() > LISTED + 3 {
        let _ = writeln!(text, "      and {} more", finding.causes.len() - LISTED - 3);
    }
}

fn outside(text: &mut String, all: &[Outside]) {
    if all.is_empty() {
        return;
    }
    text.push_str("\nIT DIFFERS ALREADY OUTSIDE (no pass wrote it)\n");
    for one in all.iter().take(LISTED) {
        let _ = writeln!(text, "  {}: {}", one.content.texture, state(&one.content));
        details(text, &one.content, 3);
        let mut readers: Vec<String> = one.read_by.iter().take(LISTED).map(pass).collect();
        if one.read_by.len() > LISTED {
            readers.push(format!("{} more", one.read_by.len() - LISTED));
        }
        let _ = writeln!(text, "      read by: {}", readers.join(", "));
    }
    more(text, all.len(), LISTED);
}

fn more(text: &mut String, all: usize, listed: usize) {
    if all > listed {
        let _ = writeln!(text, "  and {} more; --json lists all", all - listed);
    }
}

fn range(text: &mut String, range: &Range) {
    let bad = pass(&range.first_bad);
    let _ = match &range.last_good {
        Some(good) => writeln!(
            text,
            "  The last content without a difference is the output of {}, the first one that \
             differs is that of {bad}.",
            pass(good)
        ),
        None => writeln!(
            text,
            "  The first content that differs is the output of {bad}. No one before it is known to be good."
        ),
    };
    let list = |passes: &[PassNames]| {
        let mut names: Vec<String> = passes.iter().take(LISTED * 2).map(pass).collect();
        if passes.len() > LISTED * 2 {
            names.push(format!("{} more", passes.len() - LISTED * 2));
        }
        names.join(", ")
    };
    let _ = writeln!(
        text,
        "      these can have caused it: {}",
        list(&range.between)
    );
    if !range.earlier.is_empty() {
        let _ = writeln!(
            text,
            "      also possible, from before: {}",
            list(&range.earlier)
        );
    }
    for doubt in range.doubts.iter().take(LISTED) {
        let _ = writeln!(text, "      open: {doubt}");
    }
    for next in &range.next {
        let what = if next.reads {
            "all that it reads, with the contents,"
        } else {
            "the output"
        };
        let _ = writeln!(text, "      record next: {what} of {}", pass(&next.pass));
    }
}

fn matches(text: &mut String, frame: &FrameReport) {
    let both = |m: &&crate::report::MatchReport| !m.passes.a.is_empty() && !m.passes.b.is_empty();
    let size = |m: &crate::report::MatchReport| m.passes.a.len().min(m.passes.b.len());
    let matched: usize = frame.matches.iter().filter(both).map(size).sum();
    let all = |side: fn(&PassNames) -> usize| {
        frame.matches.iter().map(|m| side(&m.passes)).sum::<usize>()
    };
    let certain: usize = frame
        .matches
        .iter()
        .filter(both)
        .filter(|m| m.certain)
        .map(size)
        .sum();
    let _ = writeln!(
        text,
        "  passes: {} in A, {} in B, {matched} matched, {certain} of them with certainty",
        all(|p| p.a.len()),
        all(|p| p.b.len())
    );
    let mut ways: Vec<(&str, usize)> = Vec::new();
    for one in frame.matches.iter().filter(both) {
        match ways.iter_mut().find(|(how, _)| *how == one.how) {
            Some((_, count)) => *count += size(one),
            None => ways.push((one.how, size(one))),
        }
    }
    let ways: Vec<String> = ways
        .iter()
        .map(|(how, count)| format!("{count} {how}"))
        .collect();
    let _ = writeln!(text, "    how: {}", ways.join(", "));
    let groups = frame
        .matches
        .iter()
        .filter(|m| both(m) && m.passes.a.len().max(m.passes.b.len()) > 1);
    let list = |text: &mut String, title: &str, all: Vec<String>| {
        if !all.is_empty() {
            let rest = if all.len() > LISTED {
                format!(", {} more", all.len() - LISTED)
            } else {
                String::new()
            };
            let first: Vec<String> = all.into_iter().take(LISTED).collect();
            let _ = writeln!(text, "    {title}: {}{rest}", first.join(", "));
        }
    };
    list(
        text,
        "judged as a group",
        groups.map(|m| pass(&m.passes)).collect(),
    );
    let unsure = frame.matches.iter().filter(|m| both(m) && !m.certain);
    list(
        text,
        "not certain",
        unsure.map(|m| pass(&m.passes)).collect(),
    );
    let alone = frame.matches.iter().filter(|m| !both(m));
    list(
        text,
        "without a counterpart",
        alone.map(|m| pass(&m.passes)).collect(),
    );
}

fn frame(text: &mut String, frame: &FrameReport) {
    let [a, b] = frame.frame;
    let _ = if a == b {
        writeln!(text, "\nFRAME {a}")
    } else {
        writeln!(text, "\nFRAME {a} of A, {b} of B")
    };
    text.push_str("\nHOW WELL THEY CAN BE COMPARED\n");
    matches(text, frame);
    let _ = writeln!(
        text,
        "  contents: {} of {} are known on both sides",
        frame.known,
        count(frame.outputs, "output", "outputs")
    );
    if !frame.other_shape.is_empty() {
        let _ = writeln!(
            text,
            "  size or format differs for {}, so shares and the relative area are compared there, and no hashes",
            count(frame.other_shape.len(), "texture", "textures")
        );
        for shape in frame.other_shape.iter().take(LISTED) {
            let _ = writeln!(text, "    {shape}");
        }
        if let Some(more) = frame.other_shape.len().checked_sub(LISTED + 1) {
            let _ = writeln!(text, "    and {} more", more + 1);
        }
    }
    let [beginnings, bad] = frame.beginnings;
    let _ = writeln!(
        text,
        "  scene: of {} that only get{} good inputs, {bad} differ{}{}",
        count(beginnings, "pass", "passes"),
        if beginnings == 1 { "s" } else { "" },
        if bad == 1 { "s" } else { "" },
        if frame.scene == Scene::Another {
            ""
        } else {
            ". One broken pass makes one of them differ, another scene most"
        }
    );
    outside(text, &frame.outside);
    if frame.scene == Scene::Another {
        text.push_str(
            "\nTHE FRAMES SHOW ANOTHER SCENE\n  Too many passes differ that do not depend on each other. One \
             broken pass does not do that, so no pass\n  is blamed. Record the same moment on both sides. If it \
             is the same, use --same-scene.\n",
        );
        return;
    }
    if frame.scene == Scene::NotKnown {
        text.push_str(
            "\nIS IT THE SAME SCENE?\n  Something differs, and no known output is the same on both sides. \
             This can be one broken pass at the\n  beginning, or another scene, so no pass is blamed. If it is \
             the same scene, use --same-scene.\n",
        );
    }
    text.push_str("\nIT BEGINS HERE\n");
    if frame.begins.is_empty() {
        let why = if frame.differ == 0 {
            "no known output differs by more than the tolerance"
        } else {
            "no pass can be named with certainty"
        };
        let _ = writeln!(text, "  {why}");
    }
    for one in frame.begins.iter().take(LISTED) {
        finding(text, one, "");
    }
    more(text, frame.begins.len(), LISTED);
    text.push_str("\nIT GETS MUCH WORSE HERE (suspicions, the strongest first; no verdict)\n");
    if frame.worse.is_empty() {
        text.push_str("  nowhere\n");
    }
    for (i, one) in frame.worse.iter().take(LISTED).enumerate() {
        finding(text, one, &format!("{}. ", i + 1));
    }
    more(text, frame.worse.len(), LISTED);
    if !frame.ranges.is_empty() {
        text.push_str("\nTOO LITTLE IS KNOWN TO NAME A PASS\n");
        for one in frame.ranges.iter().take(LISTED) {
            range(text, one);
        }
        more(text, frame.ranges.len(), LISTED);
    }
    text.push_str("\nNOT CHECKED\n");
    for line in &frame.unchecked {
        let _ = writeln!(text, "  - {line}");
    }
    if frame.unchecked.is_empty() {
        text.push_str("  nothing that the files describe\n");
    }
}

fn side(text: &mut String, letter: &str, side: &SideReport) {
    let frames = count(side.frames, "frame", "frames");
    let _ = writeln!(
        text,
        "{letter}  {}: {frames}, {}",
        side.name,
        count(side.passes, "pass", "passes")
    );
    for note in &side.notes {
        let _ = writeln!(text, "   warning: {note}");
    }
}

impl Comparison {
    /// The report as text.
    pub fn text(&self) -> String {
        let (report, mut text) = (&self.report, String::new());
        side(&mut text, "A", &report.a);
        side(&mut text, "B", &report.b);
        for note in &report.notes {
            let _ = writeln!(text, "note: {note}");
        }
        for one in &report.frames {
            frame(&mut text, one);
        }
        let t = &report.tolerance;
        let _ = writeln!(
            text,
            "\nTOLERANCE (a guess: two correct frames differ, too. \"2 x\" is twice as much)\n  mean={} grid={} \
             cell={} shift={} extreme={} neighbours={} share={} level={}\n  Change it with --tolerance NAME=NUMBER; \
             docs/FRAMES.md says what they mean. A value that is not\n  finite is never within it if the other \
             side has none.",
            t.mean, t.grid, t.cell, t.shift, t.extreme, t.neighbours, t.share, t.level
        );
        text.push_str("\nLIMITS\n");
        for limit in LIMITS {
            let _ = writeln!(text, "  - {limit}");
        }
        text
    }
}
