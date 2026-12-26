//! The report as a page with curves. It needs nothing else.

use crate::compare::{Comparison, FigureReport, Report, round_step};
use crate::curve::{Curve, STEPS};
use crate::text::{decimals, number};
use std::fmt::Write as _;

pub(crate) const SCRIPT: &str = include_str!("page.js");

pub(crate) const STYLE: &str = "\
.parting { stroke: var(--ink); stroke-width: 1; stroke-dasharray: 4 3; }
.passing { fill: var(--grid); }
.note { fill: var(--ink); font-size: 12px; }
td:first-child, th:first-child { text-align: left; }
.wide { overflow-x: auto; }
";

const WIDTH: f64 = 860.0;
const HEIGHT: f64 = 240.0;
const LEFT: f64 = 72.0;
const RIGHT: f64 = 16.0;
const TOP: f64 = 16.0;
const BOTTOM: f64 = 36.0;

/// A curve is drawn with the lowest and the highest value in each of so many columns.
const COLUMNS: f64 = 400.0;

pub(crate) fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The connected pieces of a curve between two points of the axis. Many points in one column
/// become few.
pub(crate) fn pieces(curve: &Curve, (from, to): (f64, f64)) -> Vec<Vec<(f64, f64)>> {
    let column = |x: f64| ((x - from) / (to - from) * COLUMNS).floor();
    let mut pieces: Vec<Vec<(f64, f64)>> = Vec::new();
    // The points of the current column.
    let mut now: Vec<(f64, f64)> = Vec::new();
    let mut flush = |now: &mut Vec<(f64, f64)>, new: bool| {
        if new {
            pieces.push(Vec::new());
        }
        let Some(piece) = pieces.last_mut() else {
            return;
        };
        let by_value = |a: &&(f64, f64), b: &&(f64, f64)| a.1.total_cmp(&b.1);
        if let (Some(low), Some(high)) = (now.iter().min_by(by_value), now.iter().max_by(by_value))
        {
            let (first, last) = (now[0], now[now.len() - 1]);
            let mut kept = vec![first, *low, *high, last];
            kept.dedup();
            piece.extend(kept);
        }
        now.clear();
    };
    let inside = curve.inside(from, to);
    flush(&mut now, true);
    if inside.first().is_none_or(|point| point.x > from) {
        now.extend(curve.at(from).map(|y| (from, y)));
    }
    for point in inside {
        if !point.joined {
            flush(&mut now, false);
            flush(&mut now, true);
        } else if now
            .last()
            .is_some_and(|(x, _)| column(*x) != column(point.x))
        {
            flush(&mut now, false);
        }
        if !point.y.is_nan() {
            now.push((point.x, point.y));
        }
    }
    if inside.last().is_none_or(|point| point.x < to) {
        now.extend(curve.at(to).map(|y| (to, y)));
    }
    flush(&mut now, false);
    pieces.retain(|piece| !piece.is_empty());
    pieces
}

pub(crate) struct Scale {
    pub from: f64,
    pub to: f64,
}

impl Scale {
    pub fn x(&self, at: f64) -> f64 {
        LEFT + (at - self.from) / (self.to - self.from) * (WIDTH - LEFT - RIGHT)
    }
}

/// The numbers from `first` to `last`, which are never many.
fn ticks(first: f64, last: f64) -> impl Iterator<Item = f64> {
    let all = (0..=20).map(move |i| first + f64::from(i));
    all.take_while(move |tick| *tick <= last)
}

/// A chart that is being drawn.
pub(crate) struct Chart {
    svg: String,
    scale: Scale,
    /// The distance of the lines, and how many of them are below and above 0.
    step: f64,
    bottom: f64,
    top: f64,
}

impl Chart {
    /// Begins a chart with this part of the axis, that has room for the values from `low` to
    /// `high` and for 0.
    pub fn new(title: &str, axis: &str, range: (f64, f64), low: f64, high: f64) -> Self {
        let (low, high) = (low.min(0.0), high.max(0.0));
        let step = if high > low {
            round_step(high - low, 4.0)
        } else {
            1.0
        };
        let bottom = (low / step).floor();
        Self {
            svg: format!(
                "<figure><figcaption>{title}</figcaption>\n<svg viewBox=\"0 0 {WIDTH} {HEIGHT}\" \
                 role=\"img\" aria-label=\"{title} against {axis}\" tabindex=\"0\">\n"
            ),
            scale: Scale {
                from: range.0,
                to: range.1,
            },
            step,
            bottom,
            top: (high / step).ceil().max(bottom + 1.0),
        }
    }

    pub fn y(&self, v: f64) -> f64 {
        HEIGHT
            - BOTTOM
            - (v / self.step - self.bottom) / (self.top - self.bottom) * (HEIGHT - TOP - BOTTOM)
    }

    /// The lines and the numbers beside them.
    pub fn grid(&mut self, axis: &str) {
        let places = decimals(self.step).saturating_sub(3);
        for tick in ticks(self.bottom, self.top) {
            let at = self.y(tick * self.step);
            let _ = writeln!(
                self.svg,
                "<line class=\"grid\" x1=\"{LEFT}\" x2=\"{:.1}\" y1=\"{at:.1}\" y2=\"{at:.1}\"/>\
                 <text class=\"tick\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\">{}</text>",
                WIDTH - RIGHT,
                LEFT - 8.0,
                at + 4.0,
                number(tick * self.step, places)
            );
        }
        let (from, to) = (self.scale.from, self.scale.to);
        let wide = round_step(to - from, 7.0);
        let places = decimals(wide).saturating_sub(3);
        for tick in ticks((from / wide).ceil(), (to / wide).floor()) {
            let _ = writeln!(
                self.svg,
                "<text class=\"tick\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\">{}</text>",
                self.scale.x(tick * wide),
                HEIGHT - BOTTOM + 16.0,
                number(tick * wide, places)
            );
        }
        let _ = writeln!(
            self.svg,
            "<text class=\"tick\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\">{axis}</text>",
            f64::midpoint(LEFT, WIDTH - RIGHT),
            HEIGHT - 4.0
        );
    }

    /// A curve in the style of `class`.
    pub fn curve(&mut self, class: &str, pieces: &[Vec<(f64, f64)>]) {
        for piece in pieces {
            let mut points: Vec<String> = piece
                .iter()
                .map(|(at, v)| format!("{:.1},{:.1}", self.scale.x(*at), self.y(*v)))
                .collect();
            points.dedup();
            if let [(at, v)] = piece[..] {
                // A value between two gaps.
                points.push(format!("{:.1},{:.1}", self.scale.x(at) + 0.5, self.y(v)));
            }
            let _ = writeln!(
                self.svg,
                "<polyline class=\"series {class}\" points=\"{}\"/>",
                points.join(" ")
            );
        }
    }

    /// The area between the points.
    pub fn area(&mut self, points: &[(f64, f64)]) {
        let points: Vec<String> = points
            .iter()
            .map(|(at, v)| format!("{:.1},{:.1}", self.scale.x(*at), self.y(*v)))
            .collect();
        let _ = writeln!(
            self.svg,
            "<polygon class=\"band\" points=\"{}\"/>",
            points.join(" ")
        );
    }

    /// A line across the chart with a note.
    pub fn note(&mut self, at: f64, text: &str) {
        let x = self.scale.x(at);
        let (anchor, beside) = if x > WIDTH / 2.0 {
            ("end", x - 5.0)
        } else {
            ("start", x + 5.0)
        };
        let _ = writeln!(
            self.svg,
            "<line class=\"parting\" x1=\"{x:.1}\" x2=\"{x:.1}\" y1=\"{TOP}\" y2=\"{:.1}\"/>\
             <text class=\"note\" x=\"{beside:.1}\" y=\"{:.1}\" text-anchor=\"{anchor}\">{text}</text>",
            HEIGHT - BOTTOM,
            TOP - 4.0
        );
    }

    pub fn end(mut self) -> String {
        let _ = writeln!(
            self.svg,
            "<line class=\"cross\" x1=\"0\" x2=\"0\" y1=\"{TOP}\" y2=\"{:.1}\" \
             visibility=\"hidden\"/>",
            HEIGHT - BOTTOM
        );
        self.svg.push_str("</svg></figure>\n");
        self.svg
    }
}

/// The lowest and the highest value.
pub(crate) fn extent(curves: &[Vec<Vec<(f64, f64)>>]) -> (f64, f64) {
    let values = curves.iter().flatten().flatten().map(|(_, y)| *y);
    values.fold((0.0, 0.0), |(low, high), v| {
        (f64::min(low, v), f64::max(high, v))
    })
}

fn chart(report: &Report, figure: &FigureReport, curves: &[Curve; 2]) -> String {
    let drawn = curves
        .each_ref()
        .map(|curve| pieces(curve, report.compared));
    let (low, high) = extent(&drawn);
    let axis = escape(&report.axis_title());
    let mut chart = Chart::new(&escape(&figure.title()), &axis, report.compared, low, high);
    if let Some(passing) = &figure.passing {
        let (left, right) = (chart.scale.x(passing.from), chart.scale.x(passing.to));
        let _ = writeln!(
            chart.svg,
            "<rect class=\"passing\" x=\"{left:.1}\" y=\"{TOP}\" width=\"{:.1}\" \
             height=\"{:.1}\"/><text class=\"note\" x=\"{:.1}\" y=\"{:.1}\" \
             text-anchor=\"middle\">apart for a while</text>",
            right - left,
            HEIGHT - TOP - BOTTOM,
            f64::midpoint(left, right),
            TOP - 4.0
        );
    }
    chart.grid(&axis);
    for (class, pieces) in ["s0", "s1"].iter().zip(&drawn) {
        chart.curve(class, pieces);
    }
    if let Some(parting) = &figure.parting {
        chart.note(parting.from, "they part");
    }
    chart.end()
}

/// The averages in all steps, for the readout.
fn data(report: &Report) -> String {
    let (from, to) = report.compared;
    let scale = Scale { from, to };
    let row = |i: usize| {
        let at = from + (to - from) * ((i as f64 + 0.5) / STEPS as f64);
        let mut row = vec![
            serde_json::json!(number(scale.x(at), 1)),
            serde_json::json!(report.at(at)),
        ];
        row.extend(report.figures.iter().map(|figure| {
            let decimals = figure.decimals();
            let values = figure.steps.averages.each_ref().map(|averages| {
                averages[i].map_or("gap".to_owned(), |value| number(value, decimals))
            });
            serde_json::json!(values)
        }));
        serde_json::Value::Array(row)
    };
    let rows: Vec<serde_json::Value> = (0..STEPS).map(row).collect();
    in_script(&serde_json::Value::Array(rows))
}

pub(crate) fn in_script(value: &serde_json::Value) -> String {
    value.to_string().replace('<', "\\u003c")
}

/// A table. The first row is the head.
pub(crate) fn table(rows: &[Vec<String>]) -> String {
    let mut html = String::from("<div class=\"wide\"><table>");
    for (i, row) in rows.iter().enumerate() {
        let cell = if i == 0 { "th" } else { "td" };
        html.push_str("<tr>");
        for text in row {
            let _ = write!(html, "<{cell}>{}</{cell}>", escape(text));
        }
        html.push_str("</tr>\n");
    }
    html.push_str("</table></div>\n");
    html
}

pub(crate) fn list(lines: &[String]) -> String {
    let items = lines
        .iter()
        .map(|line| format!("<li>{}</li>\n", escape(line)));
    format!("<ul>\n{}</ul>\n", items.collect::<String>())
}

impl Comparison {
    /// The report as a page with curves. `style` is the style sheet that all pages share.
    pub fn page(&self, style: &str) -> String {
        let r = &self.report;
        let names = r.runs.each_ref().map(|run| escape(&run.name));
        let equal = if r.by_time() { "time" } else { "progress" };
        let axis = escape(&r.axis_title());
        let mut page = format!(
            "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width\">\
             <title>ugv runs compare: {0} and {1}</title>\n<style>\n{style}{STYLE}</style></head>\n\
             <body><main>\n<h1>{0} and {1}</h1>\n<p>Two runs at equal {equal}: {axis}.</p>\n\
             <ul class=\"legend\"><li class=\"s0\">A: {0}</li><li class=\"s1\">B: {1}</li></ul>\n",
            names[0], names[1]
        );
        page.push_str("<h2>1. Can the two be compared?</h2>\n");
        for warning in r.warnings() {
            let _ = writeln!(
                page,
                "<p><strong>Warning:</strong> {}</p>",
                escape(&warning)
            );
        }
        if r.show_settings() {
            page.push_str("<h3>Settings that differ</h3>\n");
            page.push_str(&table(&r.setting_table()));
        } else if r.settings.is_empty() && r.settings_given[0] > 0 {
            page.push_str("<p>No setting that is given differs.</p>\n");
        }
        page.push_str(&list(&r.facts()));
        page.push_str("<h3>How far they got</h3>\n");
        page.push_str(&table(&r.run_table()));
        let _ = writeln!(page, "<p>{}</p>", escape(&r.part()));

        let _ = writeln!(page, "<h2>2. At equal {equal}</h2>");
        for (figure, curves) in r.figures.iter().zip(&self.curves) {
            page.push_str(&chart(r, figure, curves));
            page.push_str(&table(&figure.table(r)));
        }
        page.push_str("<div id=\"readout\" hidden></div>\n<h2>3. Where they part</h2>\n");
        let _ = writeln!(page, "<p>{}</p>", r.checked());
        let verdict = |figure: &FigureReport| format!("{}: {}", figure.name, figure.verdict(r));
        page.push_str(&list(&r.figures.iter().map(verdict).collect::<Vec<_>>()));
        page.push_str("<h2>4. Marks and pauses</h2>\n");
        if r.marks.is_empty() {
            page.push_str("<p>There are no marks.</p>\n");
        } else {
            page.push_str(&table(&r.mark_table()));
        }
        page.push_str(&list(&r.pauses()));
        page.push_str(
            "<h2>5. How each run ended</h2>\n<p>Each run by itself, over its whole length. This \
             is not compared.</p>\n",
        );
        for (side, letter) in ["A", "B"].iter().enumerate() {
            let _ = writeln!(page, "<h3>{letter}: {}</h3>", escape(r.runs[side].end()));
            page.push_str(&table(&r.end_table(side)));
        }
        page.push_str("<h2>6. What was not measured</h2>\n");
        let mut missing = r.missing();
        if missing.is_empty() {
            missing.push("There are no gaps in the compared part.".to_owned());
        }
        missing.push(r.known_for());
        page.push_str(&list(&missing));
        page.push_str("<h2>LIMITS</h2>\n");
        page.push_str(&list(&Report::limits().map(str::to_owned)));
        let names = serde_json::json!(r.runs.each_ref().map(|run| &run.name));
        let _ = writeln!(
            page,
            "</main>\n<script>\nconst data = {};\nconst names = {};\n{SCRIPT}</script>\n\
             </body></html>",
            data(r),
            in_script(&names)
        );
        page
    }
}
