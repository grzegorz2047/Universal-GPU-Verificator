//! The text form: one JSON object per line. `docs/FORMAT.md` specifies it.

use crate::record::{FIRST_CUSTOM, FIRST_OUTCOME, check, encode_input};
use crate::{
    FORMAT_VERSION, Input, OtherRecord, Outcome, Record, Recorded, Recording, Settings, TraceError,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::io::{self, Write};

/// The names of the types, in the order of their numbers from 1.
const INPUTS: [&str; 14] = [
    "resource-created",
    "range-assigned",
    "covered",
    "uncovered",
    "first-use",
    "whole-upload",
    "pinned",
    "unpinned",
    "released",
    "submitted",
    "fence-completed",
    "out-of-memory",
    "maintenance",
    "discarded",
];

impl Input {
    /// The name of its type in the text form.
    pub fn name(&self) -> &'static str {
        let kind = encode_input(0, 0, self)[2] as u16;
        INPUTS[usize::from(kind) - 1]
    }
}

/// The same, from [`FIRST_OUTCOME`] + 1.
const OUTCOMES: [&str; 10] = [
    "slot-allocated",
    "slot-freed",
    "heap-created",
    "heap-destroyed",
    "resource-ended",
    "resource-revived",
    "zeroing-issued",
    "step-done",
    "snapshot",
    "slot-used",
];

/// Every line starts with the sequence number and the time.
#[derive(Serialize)]
struct Line<'a, T> {
    seq: u64,
    t: u64,
    /// The thread of the program, only for inputs.
    #[serde(skip_serializing_if = "Option::is_none")]
    thread: Option<u16>,
    #[serde(flatten)]
    what: &'a T,
}

pub(crate) fn write<W: Write>(recording: &Recording, mut out: W) -> io::Result<W> {
    let settings = recording.settings();
    serde_json::to_writer(&mut out, settings)?;
    out.write_all(b"\n")?;
    let mut count = 0u64;
    for Recorded {
        seq,
        at_ns: t,
        what,
    } in recording.records()
    {
        let thread = recording.inputs.threads().get(&seq).copied();
        match &what {
            Record::Input(what) => {
                serde_json::to_writer(
                    &mut out,
                    &Line {
                        seq,
                        t,
                        thread,
                        what,
                    },
                )?;
            }
            Record::Outcome(what) => {
                serde_json::to_writer(
                    &mut out,
                    &Line {
                        seq,
                        t,
                        thread,
                        what,
                    },
                )?;
            }
            Record::Other(OtherRecord::Raw { kind, small, data }) => {
                let name = settings.records.iter().find(|(_, k)| *k == kind);
                let name = name.map_or_else(|| format!("#{kind}"), |(name, _)| name.clone());
                let what = &json!({ "type": name, "small": small, "data": data });
                serde_json::to_writer(
                    &mut out,
                    &Line {
                        seq,
                        t,
                        thread,
                        what,
                    },
                )?;
            }
            Record::Other(OtherRecord::Text { name, fields }) => {
                let mut fields = fields.clone();
                fields.insert("type".to_owned(), name.as_str().into());
                serde_json::to_writer(
                    &mut out,
                    &Line {
                        seq,
                        t,
                        thread,
                        what: &fields,
                    },
                )?;
            }
        }
        out.write_all(b"\n")?;
        count += 1;
    }
    if recording.complete {
        let dropped = recording.inputs.dropped();
        writeln!(
            out,
            "{{\"type\":\"end\",\"records\":{count},\"dropped\":{dropped}}}"
        )?;
    }
    out.flush()?;
    Ok(out)
}

pub(crate) fn parse(bytes: &[u8]) -> Result<Recording, TraceError> {
    let lines = (1..).zip(bytes.split(|b| *b == b'\n'));
    let mut lines = lines.filter(|(_, line)| !line.trim_ascii().is_empty());
    let bad = |line, message: String| TraceError::BadLine { line, message };
    let json =
        |line, text| serde_json::from_slice::<Value>(text).map_err(|e| bad(line, reason(&e)));

    let Some((line, text)) = lines.next() else {
        return Err(TraceError::NotARecording);
    };
    let head = json(line, text)?;
    match head.get("ugv") {
        None => return Err(TraceError::NotARecording),
        Some(version) if *version != FORMAT_VERSION => {
            let version = version.as_u64().and_then(|v| u32::try_from(v).ok());
            return Err(TraceError::UnknownVersion(version.unwrap_or(0)));
        }
        Some(_) => {}
    }
    let settings: Settings = serde_json::from_value(head).map_err(|e| bad(line, reason(&e)))?;

    let mut records: Vec<Recorded<Record>> = Vec::new();
    let (mut next_seq, mut last_t) = (0, 0);
    let mut dropped = None;
    let mut threads = BTreeMap::new();
    for (line, text) in lines {
        if dropped.is_some() {
            return Err(bad(line, "there is more after the end record".to_owned()));
        }
        let Value::Object(mut fields) = json(line, text)? else {
            return Err(bad(line, "a record is a JSON object".to_owned()));
        };
        if fields.get("type").and_then(Value::as_str) == Some("end") {
            let number = |name| fields.get(name).map(Value::as_u64);
            if number("records").is_some_and(|n| n != Some(records.len() as u64)) {
                return Err(TraceError::Damaged("record count mismatch"));
            }
            let found = number("dropped").unwrap_or(Some(0));
            dropped = Some(found.ok_or_else(|| bad(line, "bad `dropped`".to_owned()))?);
            continue;
        }
        let mut number = |name: &str, default: u64| match fields.remove(name) {
            None => Ok(default),
            Some(v) => v.as_u64().ok_or_else(|| bad(line, format!("bad `{name}`"))),
        };
        let seq = number("seq", next_seq)?;
        let at_ns = number("t", last_t)?;
        next_seq = seq.saturating_add(1);
        last_t = at_ns;
        let input = fields.get("type").and_then(Value::as_str);
        if input.is_some_and(|name| INPUTS.contains(&name))
            && let Some(thread) = fields.remove("thread")
        {
            let number = thread.as_u64().and_then(|n| u16::try_from(n).ok());
            let number = number.filter(|n| *n > 0);
            let number = number
                .ok_or_else(|| bad(line, "`thread` is a number from 1 to 65535".to_owned()))?;
            threads.insert(seq, number);
        }
        let what = record(fields, &settings).map_err(|message| bad(line, message))?;
        check(&what).map_err(|field| bad(line, format!("bad {field}")))?;
        records.push(Recorded { seq, at_ns, what });
    }
    let complete = dropped.is_some();
    let mut recording = Recording::new(settings, records, dropped.unwrap_or(0), complete)?;
    recording.inputs = recording.inputs.with_threads(threads);
    Ok(recording)
}

/// The message of `error` without its position, which counts within the line.
fn reason(error: &serde_json::Error) -> String {
    let text = error.to_string();
    text.split(" at line ").next().unwrap_or(&text).to_owned()
}

fn record(mut fields: Map<String, Value>, settings: &Settings) -> Result<Record, String> {
    let Some(Value::String(name)) = fields.get("type").cloned() else {
        return Err("a record needs a `type`".to_owned());
    };
    if INPUTS.contains(&name.as_str()) {
        let input: Result<Input, _> = serde_json::from_value(fields.into());
        return input
            .map(Record::Input)
            .map_err(|e| format!("{name}: {}", reason(&e)));
    }
    if OUTCOMES.contains(&name.as_str()) {
        let outcome: Result<Outcome, _> = serde_json::from_value(fields.into());
        return outcome
            .map(Record::Outcome)
            .map_err(|e| format!("{name}: {}", reason(&e)));
    }
    let number = match name.strip_prefix('#') {
        Some(number) => Some(
            number
                .parse::<u16>()
                .map_err(|_| format!("bad type `{name}`"))?,
        ),
        None => settings.records.get(&name).copied(),
    };
    fields.remove("type");
    let Some(kind) = number else {
        return Ok(Record::Other(OtherRecord::Text { name, fields }));
    };
    if name.starts_with('#') && kind < FIRST_CUSTOM && known(kind) {
        return Err(format!("`{name}` has a name: use it"));
    }
    let small = fields
        .remove("small")
        .map(|v| v.as_u64().and_then(|n| u32::try_from(n).ok()));
    let small = small.unwrap_or(Some(0)).ok_or("bad `small`")?;
    let data = fields
        .remove("data")
        .map(serde_json::from_value::<Vec<u64>>);
    let mut data = data
        .transpose()
        .map_err(|_| "bad `data`")?
        .unwrap_or_default();
    if data.len() > 5 {
        return Err("`data` holds at most 5 numbers".to_owned());
    }
    if let Some(field) = fields.keys().next() {
        return Err(format!(
            "`{name}` has a number, so it may only have `small` and `data`, \
                            not `{field}`"
        ));
    }
    data.resize(5, 0);
    let mut words = [0; 5];
    words.copy_from_slice(&data);
    Ok(Record::Other(OtherRecord::Raw {
        kind,
        small,
        data: words,
    }))
}

/// Whether a number belongs to a type that has a name here.
fn known(kind: u16) -> bool {
    let named = |first: u16, names: &[&str]| {
        let place = kind.checked_sub(first + 1);
        place.is_some_and(|place| usize::from(place) < names.len())
    };
    named(0, &INPUTS) || named(FIRST_OUTCOME, &OUTCOMES)
}
