//! The forecast as a page with curves.

use crate::curve::{Curve, Point, STEPS};
use crate::forecast::{Forecast, ForecastReport};
use crate::page::{Chart, SCRIPT, STYLE, Scale, escape, extent, in_script, list, pieces, table};
use crate::text::{decimals, number};
use std::fmt::Write as _;

const OWN_STYLE: &str = "\
.earlier { stroke: var(--muted); stroke-width: 1; }
.line { stroke-dasharray: 6 5; }
.band { fill: var(--s1); opacity: 0.18; }
.legend .earlier::before { background: var(--muted); }
";

/// What is left, and not how far the limit is exceeded.
fn left(over: &Curve) -> Curve {
    let mut left = over.clone();
    for point in &mut left.points {
        point.y = -point.y;
    }
    left
}

impl Forecast {
    /// The part of the axis that is drawn.
    fn range(&self) -> (f64, f64) {
        let r = &self.report;
        let end = r.end.to.or(r.end.likely).or(r.end.from);
        let end = end.filter(|_| !r.end.reached).unwrap_or(r.known.1);
        let wide = (end - r.known.0) * 1.03;
        let last = self.curves.path.as_ref().and_then(|path| path.at.last());
        let last = last.map_or(r.known.1, |last| last.max(r.known.1));
        (r.known.0, (r.known.0 + wide).clamp(r.known.1, last))
    }

    /// How much is left according to the forecast, with this many times its width.
    fn path(&self, side: f64, to: f64) -> Vec<(f64, f64)> {
        let path = self
            .curves
            .path
            .as_ref()
            .filter(|_| !self.report.end.reached && self.report.end.why.is_none());
        let points = path.into_iter().flat_map(|path| {
            let all = path.at.iter().zip(&path.over).zip(&path.wide);
            all.map(|((at, over), wide)| (*at, (-over - side * wide).max(0.0)))
        });
        points.take_while(|(at, _)| *at <= to).collect()
    }

    /// How much is left most likely, until nothing is.
    fn likely(&self, to: f64) -> Vec<(f64, f64)> {
        let mut path = self.path(0.0, to);
        let end = path.iter().position(|(_, left)| *left <= 0.0);
        path.truncate(end.map_or(path.len(), |end| end + 1));
        path
    }

    /// The report as a page with curves. `style` is the style sheet that all pages share.
    pub fn page(&self, style: &str) -> String {
        let r = &self.report;
        let name = escape(&r.name);
        let axis = escape(&r.axis_title());
        let by = if r.by_time() { "time" } else { "progress" };
        let mut page = format!(
            "<!DOCTYPE html>\n<html lang=\"en\"><head><meta charset=\"utf-8\">\
             <meta name=\"viewport\" content=\"width=device-width\">\
             <title>ugv runs forecast: {name}</title>\n<style>\n{style}{STYLE}{OWN_STYLE}</style>\
             </head>\n<body><main>\n<h1>{}</h1>\n<p>Everything goes by {by}: {axis}.</p>\n",
            escape(&r.title())
        );
        let paragraphs = |page: &mut String, lines: &[String]| {
            for line in lines {
                let _ = writeln!(page, "<p>{}</p>", escape(line));
            }
        };
        for warning in &r.warnings {
            let _ = writeln!(page, "<p><strong>Warning:</strong> {}</p>", escape(warning));
        }
        page.push_str("<h2>1. Where it went</h2>\n");
        paragraphs(&mut page, &r.budget());
        // The names of parts of parts are indented.
        let mut rows = r.part_table();
        for row in &mut rows {
            row[0] = row[0].replace("  ", "\u{a0}\u{a0}\u{a0}");
        }
        page.push_str(&table(&rows));
        paragraphs(&mut page, &r.below_parts());

        page.push_str("<h2>2. When it is used up</h2>\n");
        paragraphs(&mut page, &r.when());
        let range = self.range();
        if range.1 > range.0 {
            page.push_str(&self.charts(range, &axis));
        }

        page.push_str("<h2>3. What a change would bring</h2>\n");
        if !r.what_if.is_empty() {
            page.push_str(&table(&r.what_if_table()));
        }
        paragraphs(&mut page, &r.below_what_if());
        page.push_str("<h2>4. What this rests on</h2>\n");
        page.push_str(&list(&r.rests_on()[1..]));
        page.push_str("<h2>LIMITS</h2>\n");
        page.push_str(&list(&ForecastReport::limits().map(str::to_owned)));
        let _ = writeln!(
            page,
            "</main>\n<script>\nconst data = {};\nconst names = [\"this run\", \"forecast\"];\n\
             {SCRIPT}</script>\n</body></html>",
            self.data(range)
        );
        page
    }

    fn charts(&self, range: (f64, f64), axis: &str) -> String {
        let r = &self.report;
        let mut html = String::from("<ul class=\"legend\"><li class=\"s0\">this run</li>");
        let forecast = self.likely(range.1);
        if !forecast.is_empty() {
            html.push_str("<li class=\"s1\">forecast, with its interval</li>");
        }
        if self.curves.over.len() > 1 {
            html.push_str("<li class=\"earlier\">earlier runs</li>");
        }
        html.push_str("</ul>\n");
        let drawn = self
            .curves
            .over
            .iter()
            .map(|over| pieces(&left(over), range));
        let mut drawn: Vec<_> = drawn.collect();
        let (mut low, mut high) = extent(&drawn);
        let mut band = self.path(-1.0, range.1);
        high = band.iter().map(|(_, y)| *y).fold(high, f64::max);
        band.extend(self.path(1.0, range.1).into_iter().rev());
        let mut chart = Chart::new(
            &format!("left until it counts as used up ({})", escape(&r.limit)),
            axis,
            range,
            low,
            high,
        );
        chart.grid(axis);
        if !band.is_empty() {
            chart.area(&band);
        }
        for earlier in &drawn[1..] {
            chart.curve("earlier", earlier);
        }
        chart.curve("s0", &drawn[0]);
        if !forecast.is_empty() {
            chart.curve("s1 line", &[forecast]);
        }
        if let Some(from) = r.end.line_from.filter(|from| *from < range.1) {
            chart.note(from, "no run got further");
        }
        html.push_str(&chart.end());
        html.push_str("<h3>The parts</h3>\n");
        // All with the same scale, so that their sizes can be compared.
        drawn = self
            .curves
            .parts
            .iter()
            .map(|part| pieces(part, range))
            .collect();
        (low, high) = extent(&drawn);
        for (part, drawn) in r.parts.iter().zip(&drawn) {
            let title = match &part.part_of {
                Some(of) => format!("{}, a part of {of}", part.title()),
                None => part.title().to_owned(),
            };
            let mut chart = Chart::new(&escape(&title), axis, range, low, high);
            chart.grid(axis);
            chart.curve("s0", drawn);
            html.push_str(&chart.end());
        }
        html.push_str("<div id=\"readout\" hidden></div>\n");
        html
    }

    /// The averages in equal steps, for the readout.
    fn data(&self, (from, to): (f64, f64)) -> String {
        if to <= from {
            return "[]".to_owned();
        }
        let scale = Scale { from, to };
        let averages = |curve: &Curve| curve.averages_of(from, to, STEPS);
        let curves =
            std::iter::once(left(&self.curves.over[0])).chain(self.curves.parts.iter().cloned());
        let curves: Vec<_> = curves.map(|curve| averages(&curve)).collect();
        let path = Curve {
            points: self
                .likely(to)
                .into_iter()
                .map(|(x, y)| Point {
                    x,
                    y,
                    joined: true,
                    written: true,
                    line: 0,
                })
                .collect(),
            ..Curve::default()
        };
        let forecast = averages(&path);
        let row = |i: usize| {
            let at = from + (to - from) * ((i as f64 + 0.5) / STEPS as f64);
            let mut row = vec![
                serde_json::json!(number(scale.x(at), 1)),
                serde_json::json!(self.report.at(at)),
            ];
            let show = |value: Option<f64>| {
                value.map_or("not known".to_owned(), |value| {
                    number(value, decimals(value).min(3))
                })
            };
            row.extend(curves.iter().enumerate().map(|(place, curve)| {
                let forecast = forecast[i].filter(|_| place == 0);
                serde_json::json!([show(curve[i]), show(forecast)])
            }));
            serde_json::Value::Array(row)
        };
        in_script(&serde_json::Value::Array((0..STEPS).map(row).collect()))
    }
}
