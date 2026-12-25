//! The report as a page with curves. It needs nothing else.

use crate::compare::{Comparison, FigureReport, Report, round_step};
use crate::curve::{Curve, STEPS};
use crate::text::{decimals, number};
use std::fmt::Write as _;

const SCRIPT: &str = include_str!("page.js");

const STYLE: &str = "\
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

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// The connected pieces of a curve between two points of the axis. Many points in one column
/// become few.
fn pieces(curve: &Curve, (from, to): (f64, f64)) -> Vec<Vec<(f64, f64)>> {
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
    let (first, last) = (curve.index(from), curve.index(to));
    flush(&mut now, true);
    if curve.points.get(first).is_some_and(|point| point.x > from) {
        now.extend(curve.at(from).map(|y| (from, y)));
    }
    for point in &curve.points[first..last] {
        if !point.joined {
            flush(&mut now, false);
            flush(&mut now, true);
        } else if now
            .last()
            .is_some_and(|(x, _)| column(*x) != column(point.x))
        {
            flush(&mut now, false);
        }
        now.push((point.x, point.y));
    }
    if let Some(y) = curve.at(to) {
        // If the end itself comes after a gap, it is a piece of its own.
        let joined = curve.points.get(last).is_some_and(|point| point.joined);
        if !joined {
            flush(&mut now, false);
            flush(&mut now, true);
        }
        now.push((to, y));
    }
    flush(&mut now, false);
    pieces.retain(|piece| !piece.is_empty());
    pieces
}

struct Scale {
    from: f64,
    to: f64,
}

impl Scale {
    fn x(&self, at: f64) -> f64 {
        LEFT + (at - self.from) / (self.to - self.from) * (WIDTH - LEFT - RIGHT)
    }
}

fn chart(report: &Report, figure: &FigureReport, curves: &[Curve; 2]) -> String {
    let range = report.compared;
    let scale = Scale {
        from: range.0,
        to: range.1,
    };
    let drawn = curves.each_ref().map(|curve| pieces(curve, range));
    let values = || drawn.iter().flatten().flatten().map(|(_, y)| *y);
    let high = values().fold(0.0, f64::max);
    let low = values().fold(0.0, f64::min);
    let step = if high > low {
        round_step(high - low, 4.0)
    } else {
        1.0
    };
    let bottom = (low / step).floor();
    let top = (high / step).ceil().max(bottom + 1.0);
    let y =
        |v: f64| HEIGHT - BOTTOM - (v / step - bottom) / (top - bottom) * (HEIGHT - TOP - BOTTOM);
    let title = escape(&figure.title());
    let axis = escape(&report.axis_title());
    let mut svg = format!(
        "<figure><figcaption>{title}</figcaption>\n<svg viewBox=\"0 0 {WIDTH} {HEIGHT}\" \
         role=\"img\" aria-label=\"{title} against {axis}\" tabindex=\"0\">\n"
    );
    if let Some(passing) = &figure.passing {
        let (left, right) = (scale.x(passing.from), scale.x(passing.to));
        let _ = writeln!(
            svg,
            "<rect class=\"passing\" x=\"{left:.1}\" y=\"{TOP}\" width=\"{:.1}\" \
             height=\"{:.1}\"/><text class=\"note\" x=\"{:.1}\" y=\"{:.1}\" \
             text-anchor=\"middle\">apart for a while</text>",
            right - left,
            HEIGHT - TOP - BOTTOM,
            f64::midpoint(left, right),
            TOP - 4.0
        );
    }
    let places = decimals(step).saturating_sub(3);
    let mut tick = bottom;
    while tick <= top {
        let at = y(tick * step);
        let _ = writeln!(
            svg,
            "<line class=\"grid\" x1=\"{LEFT}\" x2=\"{:.1}\" y1=\"{at:.1}\" y2=\"{at:.1}\"/>\
             <text class=\"tick\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\">{}</text>",
            WIDTH - RIGHT,
            LEFT - 8.0,
            at + 4.0,
            number(tick * step, places)
        );
        tick += 1.0;
    }
    let wide = round_step(range.1 - range.0, 7.0);
    let places = decimals(wide).saturating_sub(3);
    let mut tick = (range.0 / wide).ceil();
    while tick * wide <= range.1 {
        let _ = writeln!(
            svg,
            "<text class=\"tick\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\">{}</text>",
            scale.x(tick * wide),
            HEIGHT - BOTTOM + 16.0,
            number(tick * wide, places)
        );
        tick += 1.0;
    }
    let _ = writeln!(
        svg,
        "<text class=\"tick\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\">{axis}</text>",
        f64::midpoint(LEFT, WIDTH - RIGHT),
        HEIGHT - 4.0
    );
    for (side, pieces) in drawn.iter().enumerate() {
        for piece in pieces {
            let mut points: Vec<String> = piece
                .iter()
                .map(|(at, v)| format!("{:.1},{:.1}", scale.x(*at), y(*v)))
                .collect();
            points.dedup();
            if let [(at, v)] = piece[..] {
                // A value between two gaps.
                points.push(format!("{:.1},{:.1}", scale.x(at) + 0.5, y(v)));
            }
            let _ = writeln!(
                svg,
                "<polyline class=\"series s{side}\" points=\"{}\"/>",
                points.join(" ")
            );
        }
    }
    if let Some(parting) = &figure.parting {
        let x = scale.x(parting.from);
        let (anchor, beside) = if x > WIDTH / 2.0 {
            ("end", x - 5.0)
        } else {
            ("start", x + 5.0)
        };
        let _ = writeln!(
            svg,
            "<line class=\"parting\" x1=\"{x:.1}\" x2=\"{x:.1}\" y1=\"{TOP}\" y2=\"{:.1}\"/>\
             <text class=\"note\" x=\"{beside:.1}\" y=\"{:.1}\" text-anchor=\"{anchor}\">they \
             part</text>",
            HEIGHT - BOTTOM,
            TOP - 4.0
        );
    }
    let _ = writeln!(
        svg,
        "<line class=\"cross\" x1=\"0\" x2=\"0\" y1=\"{TOP}\" y2=\"{:.1}\" visibility=\"hidden\"/>",
        HEIGHT - BOTTOM
    );
    svg.push_str("</svg></figure>\n");
    svg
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

fn in_script(value: &serde_json::Value) -> String {
    value.to_string().replace('<', "\\u003c")
}

/// A table. The first row is the head.
fn table(rows: &[Vec<String>]) -> String {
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

fn list(lines: &[String]) -> String {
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
        if !r.settings.is_empty() {
            page.push_str("<h3>Settings that differ</h3>\n");
            page.push_str(&table(&r.setting_table()));
        } else if !r.settings_missing {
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
