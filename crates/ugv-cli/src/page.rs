//! A self-contained page with the charts of `ugv compare`.

use crate::compare::{Comparison, Side, rows};
use crate::report::{LIMITS, SnapshotReport, gaps_warning, mib};
use std::fmt::Write as _;

/// The style sheet of all pages.
pub(crate) const STYLE: &str = include_str!("page.css");
const SCRIPT: &str = include_str!("page.js");

const WIDTH: f64 = 860.0;
const HEIGHT: f64 = 280.0;
const LEFT: f64 = 56.0;
const RIGHT: f64 = 16.0;
const TOP: f64 = 12.0;
const BOTTOM: f64 = 36.0;

fn escape(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// A round distance between about `count` ticks from 0 to `max`.
fn tick_step(max: f64, count: f64) -> f64 {
    let rough = (max / count).max(1.0);
    let power = 10f64.powf(rough.log10().floor());
    let factors = [1.0, 2.0, 5.0, 10.0];
    let found = factors.into_iter().find(|f| f * power >= rough);
    found.unwrap_or(10.0) * power
}

fn snapshots(side: &Side) -> &[SnapshotReport] {
    side.run.as_ref().map_or(&[], |r| &r.snapshots)
}

/// One panel: a line for each side against streamed data.
fn chart(sides: &[Side; 2], title: &str, value: fn(&SnapshotReport) -> u64) -> String {
    let all = || sides.iter().flat_map(snapshots);
    let most = |f: &dyn Fn(&SnapshotReport) -> u64| mib(all().map(f).max().unwrap_or(0));
    let x_max = most(&|s| s.streamed_bytes).max(1.0);
    let y_step = tick_step(most(&value).max(1.0), 4.0);
    let y_max = (most(&value) / y_step).ceil().max(1.0) * y_step;
    let x = |v: f64| LEFT + v / x_max * (WIDTH - LEFT - RIGHT);
    let y = |v: f64| HEIGHT - BOTTOM - v / y_max * (HEIGHT - TOP - BOTTOM);

    let mut svg = format!(
        "<figure><figcaption>{title}, MiB</figcaption>\n\
         <svg viewBox=\"0 0 {WIDTH} {HEIGHT}\" role=\"img\" aria-label=\"{title} in MiB against \
         streamed MiB\" tabindex=\"0\">\n"
    );
    let mut tick = 0.0;
    while tick <= y_max + 0.01 {
        let at = y(tick);
        let _ = writeln!(
            svg,
            "<line class=\"grid\" x1=\"{LEFT}\" x2=\"{:.1}\" y1=\"{at:.1}\" y2=\"{at:.1}\"/>\
             <text class=\"tick\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"end\">{tick:.0}</text>",
            WIDTH - RIGHT,
            LEFT - 8.0,
            at + 4.0
        );
        tick += y_step;
    }
    let x_step = tick_step(x_max, 7.0);
    let mut tick = 0.0;
    while tick <= x_max {
        let _ = writeln!(
            svg,
            "<text class=\"tick\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\">{tick:.0}</text>",
            x(tick),
            HEIGHT - BOTTOM + 16.0
        );
        tick += x_step;
    }
    let _ = writeln!(
        svg,
        "<text class=\"tick\" x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\">streamed MiB</text>",
        (LEFT + WIDTH - RIGHT) / 2.0,
        HEIGHT - 4.0
    );
    for (index, side) in sides.iter().enumerate() {
        let points: Vec<String> = snapshots(side)
            .iter()
            .map(|s| format!("{:.1},{:.1}", x(mib(s.streamed_bytes)), y(mib(value(s)))))
            .collect();
        let _ = writeln!(
            svg,
            "<polyline class=\"series s{index}\" points=\"{}\"/>",
            points.join(" ")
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

/// The numbers behind the curves, for the readout: streamed, heap A and B,
/// dead A and B, each in MiB, and the horizontal position.
fn data(sides: &[Side; 2]) -> String {
    let pairs = snapshots(&sides[0]).iter().zip(snapshots(&sides[1]));
    let x_max = mib(pairs
        .clone()
        .map(|(a, _)| a.streamed_bytes)
        .max()
        .unwrap_or(0))
    .max(1.0);
    let row = |(a, b): (&SnapshotReport, &SnapshotReport)| {
        let streamed = mib(a.streamed_bytes);
        format!(
            "[{:.1},{streamed:.1},{:.1},{:.1},{:.1},{:.1}]",
            LEFT + streamed / x_max * (WIDTH - LEFT - RIGHT),
            mib(a.heap_bytes),
            mib(b.heap_bytes),
            mib(a.dead_bytes),
            mib(b.dead_bytes)
        )
    };
    let rows: Vec<String> = pairs.map(row).collect();
    format!("[{}]", rows.join(","))
}

pub(crate) fn render(report: &Comparison) -> String {
    let sides = &report.sides;
    let names = sides.each_ref().map(|s| escape(&s.config));
    let mut page = format!(
        "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width\">\
         <title>ugv compare: {} and {}</title>\n<style>\n{STYLE}</style></head>\n\
         <body><main>\n<h1>{}: {} and {}</h1>\n",
        names[0],
        names[1],
        escape(&report.target),
        names[0],
        names[1]
    );
    let warning = gaps_warning(report.dropped_records, report.missing_records);
    let notes: String = report
        .notes
        .iter()
        .map(|note| format!("<p>Note: {}.</p>\n", escape(note)))
        .collect();
    if !warning.is_empty() {
        let _ = writeln!(page, "<p><strong>{}</strong></p>", escape(warning.trim()));
    }
    page.push_str(&notes);
    for side in sides {
        if let Some(error) = &side.error {
            let (config, error) = (escape(&side.config), escape(error));
            let _ = writeln!(page, "<p><strong>{config} stopped: {error}</strong></p>");
        }
    }
    let _ = writeln!(
        page,
        "<p>The same recording in two configurations, plotted against the data the \
         application has streamed so far, not against time.</p>\n<ul class=\"legend\">\
         <li class=\"s0\">{}</li><li class=\"s1\">{}</li></ul>",
        names[0], names[1]
    );
    page.push_str(&chart(sides, "Heap memory", |s| s.heap_bytes));
    page.push_str(&chart(sides, "Dead memory", |s| s.dead_bytes));
    page.push_str("<div id=\"readout\" hidden></div>\n<h2>Numbers</h2>\n<table><thead><tr>");
    for head in ["streamed MiB", "heap A", "heap B", "dead A", "dead B"] {
        let _ = write!(page, "<th>{head}</th>");
    }
    page.push_str("</tr></thead><tbody>\n");
    for (streamed, [heap, dead]) in rows(sides, 16) {
        let _ = write!(page, "<tr><td>{:.0}</td>", mib(streamed));
        for value in heap.into_iter().chain(dead) {
            let _ = write!(page, "<td>{:.1}</td>", mib(value));
        }
        page.push_str("</tr>\n");
    }
    let _ = writeln!(
        page,
        "</tbody></table>\n<p>A = {}, B = {}</p>",
        names[0], names[1]
    );
    page.push_str("<h2>Rules</h2>\n");
    for side in sides {
        let (config, verdict) = (escape(&side.config), escape(&side.verdict.text()));
        let _ = writeln!(page, "<h3>{config}</h3><pre>{verdict}</pre>");
    }
    page.push_str("<h2>LIMITS</h2>\n<ul>\n");
    for limit in LIMITS {
        let _ = writeln!(page, "<li>{limit}</li>");
    }
    let _ = writeln!(
        page,
        "</ul></main>\n<script>\nconst data = {};\nconst names = {};\n{SCRIPT}</script>\n\
         </body></html>",
        data(sides),
        serde_json::json!(sides.each_ref().map(|s| &s.config))
            .to_string()
            .replace('<', "\\u003c")
    );
    page
}
