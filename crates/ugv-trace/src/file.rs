//! The binary form. `docs/FORMAT.md` specifies it.

use crate::record::{
    Words, check, decode, encode_input, encode_outcome, encode_raw, set_thread, thread_of,
};
use crate::{OtherRecord, Record, Recorded, Recording, Settings, text};
use std::collections::BTreeMap;
use std::fmt;
use std::io::{self, Read, Write};

/// The version written by this crate, and the only one it reads.
pub const FORMAT_VERSION: u32 = 1;

const HEADER_MAGIC: &[u8; 8] = b"UGVTRACE";
const FOOTER_MAGIC: &[u8; 8] = b"UGVTRFTR";
const BLOCK: usize = 64;

/// Why a file cannot be used.
#[derive(Debug)]
pub enum TraceError {
    /// Reading or writing failed.
    Io(io::Error),
    /// The file does not start like a recording.
    NotARecording,
    /// The file was written by a different version.
    UnknownVersion(u32),
    /// The file ends before its first record.
    Truncated,
    /// The counts or the checksum in the footer do not match the contents.
    Damaged(&'static str),
    /// A record contains an impossible value.
    BadRecord {
        /// Position of the record in the file, from 0.
        index: u64,
        /// The field that makes no sense.
        field: &'static str,
    },
    /// A line of the text form cannot be understood.
    BadLine {
        /// The line, from 1.
        line: usize,
        /// What is wrong with it.
        message: String,
    },
    /// A record has fields that only the text form can hold.
    TextOnly {
        /// The name of its type.
        name: String,
    },
}

impl fmt::Display for TraceError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(e) => write!(f, "cannot access the recording: {e}"),
            Self::NotARecording => write!(f, "this is not a ugv recording"),
            Self::UnknownVersion(v) => write!(
                f,
                "recording has format version {v}, but only version {FORMAT_VERSION} is supported"
            ),
            Self::Truncated => write!(f, "recording is cut off within its settings"),
            Self::Damaged(what) => write!(f, "recording is damaged: {what}"),
            Self::BadRecord { index, field } => {
                write!(f, "recording is damaged: record {index} has a bad {field}")
            }
            Self::BadLine { line, message } => write!(f, "line {line}: {message}"),
            Self::TextOnly { name } => write!(
                f,
                "records of type `{name}` have fields that the binary form cannot hold; \
                 use `small` and `data` or stay with the text form"
            ),
        }
    }
}

impl std::error::Error for TraceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(e) => Some(e),
            _ => None,
        }
    }
}

impl From<io::Error> for TraceError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Clone, Copy)]
struct Checksum(u64);

impl Checksum {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn add(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    }
}

/// Writes a recording record by record.
pub struct TraceWriter<W: Write> {
    out: W,
    checksum: Checksum,
    records: u64,
}

impl<W: Write> TraceWriter<W> {
    /// Writes the header. Wrap files in a [`std::io::BufWriter`].
    pub fn new(mut out: W, settings: &Settings) -> io::Result<Self> {
        let mut json = serde_json::to_vec(settings)?;
        let mut header = [0; BLOCK];
        header[16..24].copy_from_slice(&(json.len() as u64).to_le_bytes());
        json.resize(json.len().next_multiple_of(BLOCK), 0);
        header[..8].copy_from_slice(HEADER_MAGIC);
        header[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&(BLOCK as u32).to_le_bytes());
        out.write_all(&header)?;
        out.write_all(&json)?;
        let mut checksum = Checksum::new();
        checksum.add(&header);
        checksum.add(&json);
        Ok(Self {
            out,
            checksum,
            records: 0,
        })
    }

    /// Appends a record. Fails if it has fields that only the text form can hold.
    pub fn record(&mut self, record: &Recorded<Record>) -> Result<(), TraceError> {
        self.record_on(record, 0)
    }

    /// The same for an input that happened on this thread of the program. 0 if it is not known.
    fn record_on(&mut self, record: &Recorded<Record>, thread: u16) -> Result<(), TraceError> {
        let Recorded { seq, at_ns, what } = record;
        let mut words = match what {
            Record::Input(input) => encode_input(*seq, *at_ns, input),
            Record::Outcome(outcome) => encode_outcome(*seq, *at_ns, outcome),
            Record::Other(OtherRecord::Raw { kind, small, data }) => {
                encode_raw(*seq, *at_ns, *kind, *small, *data)
            }
            Record::Other(OtherRecord::Text { name, .. }) => {
                let name = name.clone();
                return Err(TraceError::TextOnly { name });
            }
        };
        set_thread(&mut words, thread);
        Ok(self.words(&words)?)
    }

    pub(crate) fn words(&mut self, words: &Words) -> io::Result<()> {
        let mut block = [0; BLOCK];
        for (bytes, word) in block.as_chunks_mut().0.iter_mut().zip(words) {
            *bytes = word.to_le_bytes();
        }
        self.checksum.add(&block);
        self.records += 1;
        self.out.write_all(&block)
    }

    /// Writes the footer and flushes. Without it the file counts as cut off.
    pub fn finish(mut self, dropped: u64) -> io::Result<W> {
        let mut footer = [0; BLOCK];
        footer[..8].copy_from_slice(FOOTER_MAGIC);
        footer[8..16].copy_from_slice(&self.records.to_le_bytes());
        footer[16..24].copy_from_slice(&dropped.to_le_bytes());
        self.checksum.add(&footer[8..24]);
        footer[24..32].copy_from_slice(&self.checksum.0.to_le_bytes());
        self.out.write_all(&footer)?;
        self.out.flush()?;
        Ok(self.out)
    }
}

fn word(block: &[u8], index: usize) -> u64 {
    let mut bytes = [0; 8];
    bytes.copy_from_slice(&block[index * 8..index * 8 + 8]);
    u64::from_le_bytes(bytes)
}

impl Recording {
    /// Reads and checks a whole recording in either form.
    pub fn read(mut source: impl Read) -> Result<Self, TraceError> {
        let mut bytes = Vec::new();
        source.read_to_end(&mut bytes)?;
        if bytes.starts_with(b"{") {
            return text::parse(&bytes);
        }
        parse(&bytes)
    }

    /// Writes the binary form. A recording without an end stays one.
    pub fn write_binary<W: Write>(&self, out: W) -> Result<W, TraceError> {
        let mut writer = TraceWriter::new(out, self.settings())?;
        let threads = self.inputs.threads();
        for record in self.records() {
            let thread = threads.get(&record.seq).copied().unwrap_or(0);
            writer.record_on(&record, thread)?;
        }
        if !self.complete {
            writer.out.flush()?;
            return Ok(writer.out);
        }
        Ok(writer.finish(self.inputs.dropped())?)
    }

    /// Writes the text form.
    pub fn write_text<W: Write>(&self, out: W) -> io::Result<W> {
        text::write(self, out)
    }
}

fn is_zero(bytes: &[u8]) -> bool {
    bytes.iter().all(|b| *b == 0)
}

fn parse(bytes: &[u8]) -> Result<Recording, TraceError> {
    if bytes.len() < 16 || &bytes[..8] != HEADER_MAGIC {
        return Err(TraceError::NotARecording);
    }
    let version = word(bytes, 1) as u32;
    if version != FORMAT_VERSION {
        return Err(TraceError::UnknownVersion(version));
    }
    if (word(bytes, 1) >> 32) as usize != BLOCK {
        return Err(TraceError::Damaged("unexpected record size"));
    }
    // Without a footer, the recording was cut off, and everything up to its last whole record
    // can be used. After a loss of power, a file can end with blocks of zeros.
    let mut whole = bytes.len() / BLOCK * BLOCK;
    let torn = &bytes[whole..];
    let mut zero_blocks = 0;
    if is_zero(torn) {
        while whole > BLOCK && is_zero(&bytes[whole - BLOCK..whole]) {
            whole -= BLOCK;
            zero_blocks += 1;
        }
    }
    let last = whole.saturating_sub(BLOCK);
    if last == 0 {
        return Err(TraceError::Truncated);
    }
    let (contents, footer) = bytes[..whole].split_at(last);
    let mut checksum = Checksum::new();
    checksum.add(contents);
    checksum.add(&footer[8..24]);
    let matches = checksum.0 == word(footer, 3);
    let complete = is_zero(torn) && &footer[..8] == FOOTER_MAGIC;
    if complete && !matches {
        return Err(TraceError::Damaged("checksum mismatch"));
    }
    if !complete && matches {
        return Err(TraceError::Damaged("the footer is not right"));
    }
    let contents = if complete { contents } else { &bytes[..whole] };
    let bad_length = TraceError::Damaged("wrong length of the settings");
    let Ok(length) = usize::try_from(word(contents, 2)) else {
        return Err(bad_length);
    };
    let Some(json) = contents[BLOCK..].get(..length) else {
        return Err(if complete {
            bad_length
        } else {
            TraceError::Truncated
        });
    };
    let settings: Settings = serde_json::from_slice(json)
        .map_err(|_| TraceError::Damaged("the settings are not valid"))?;
    let start = BLOCK + length.next_multiple_of(BLOCK);
    let blocks = contents[start..].as_chunks::<BLOCK>().0.iter();
    if complete && blocks.len() as u64 != word(footer, 1) {
        return Err(TraceError::Damaged("record count mismatch"));
    }
    let mut records = Vec::with_capacity(blocks.len());
    let mut threads = BTreeMap::new();
    for (index, block) in (0u64..).zip(blocks) {
        let words: Words = std::array::from_fn(|i| word(block, i));
        let [seq, at_ns, ..] = words;
        let bad = |field| TraceError::BadRecord { index, field };
        if !complete && words[2] as u16 == 0 {
            // No type has this number.
            return Err(bad("type"));
        }
        let what = decode(&words).map_err(bad)?;
        check(&what).map_err(bad)?;
        records.push(Recorded { seq, at_ns, what });
        if thread_of(&words) != 0 {
            threads.insert(seq, thread_of(&words));
        }
    }
    let dropped = if complete { word(footer, 2) } else { 0 };
    let mut recording = Recording::new(settings, records, dropped, complete)?;
    recording.zero_blocks = zero_blocks;
    recording.inputs = recording.inputs.with_threads(threads);
    Ok(recording)
}
