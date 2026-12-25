//! The file format.
//!
//! Every block is 64 bytes, little-endian:
//!
//! ```text
//! header   magic "UGVTRACE", version u32, block size u32, zeros
//! records  sequence u64, time u64, kind u16, zero u16, small u32, 5 x u64
//! footer   magic "UGVTRFTR", record count u64, drop count u64, checksum u64, zeros
//! ```
//!
//! The checksum is FNV-1a over the header, the records and both counts. Records
//! may be stored slightly out of sequence order, because several threads write
//! them. Gaps in the sequence are records that were dropped.

use crate::record::{Either, Words, decode, encode_input, encode_outcome};
use crate::{Input, InputTrace, Outcome, OutcomeTrace, Recorded};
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
    /// The file ends early, usually because the recorder was killed.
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
            Self::Truncated => write!(f, "recording is cut off: the footer is missing"),
            Self::Damaged(what) => write!(f, "recording is damaged: {what}"),
            Self::BadRecord { index, field } => {
                write!(f, "recording is damaged: record {index} has a bad {field}")
            }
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
    pub fn new(mut out: W) -> io::Result<Self> {
        let mut header = [0; BLOCK];
        header[..8].copy_from_slice(HEADER_MAGIC);
        header[8..12].copy_from_slice(&FORMAT_VERSION.to_le_bytes());
        header[12..16].copy_from_slice(&(BLOCK as u32).to_le_bytes());
        out.write_all(&header)?;
        let mut checksum = Checksum::new();
        checksum.add(&header);
        Ok(Self {
            out,
            checksum,
            records: 0,
        })
    }

    /// Appends an input.
    pub fn input(&mut self, record: &Recorded<Input>) -> io::Result<()> {
        self.words(&encode_input(record.seq, record.at_ns, &record.what))
    }

    /// Appends an outcome.
    pub fn outcome(&mut self, record: &Recorded<Outcome>) -> io::Result<()> {
        self.words(&encode_outcome(record.seq, record.at_ns, &record.what))
    }

    pub(crate) fn words(&mut self, words: &Words) -> io::Result<()> {
        let mut block = [0; BLOCK];
        for (bytes, word) in block.chunks_exact_mut(8).zip(words) {
            bytes.copy_from_slice(&word.to_le_bytes());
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

/// A complete recording, split by kind.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Recording {
    /// What replay reads.
    pub inputs: InputTrace,
    /// What a replay may be compared with.
    pub outcomes: OutcomeTrace,
}

fn word(block: &[u8], index: usize) -> u64 {
    let mut bytes = [0; 8];
    bytes.copy_from_slice(&block[index * 8..index * 8 + 8]);
    u64::from_le_bytes(bytes)
}

impl Recording {
    /// Reads and checks a whole recording.
    pub fn read(mut source: impl Read) -> Result<Self, TraceError> {
        let mut bytes = Vec::new();
        source.read_to_end(&mut bytes)?;
        Self::parse(&bytes)
    }

    fn parse(bytes: &[u8]) -> Result<Self, TraceError> {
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
        if bytes.len() < 2 * BLOCK || !bytes.len().is_multiple_of(BLOCK) {
            return Err(TraceError::Truncated);
        }
        let (contents, footer) = bytes.split_at(bytes.len() - BLOCK);
        if &footer[..8] != FOOTER_MAGIC {
            return Err(TraceError::Truncated);
        }
        let mut checksum = Checksum::new();
        checksum.add(contents);
        checksum.add(&footer[8..24]);
        if checksum.0 != word(footer, 3) {
            return Err(TraceError::Damaged("checksum mismatch"));
        }
        let blocks = contents[BLOCK..].chunks_exact(BLOCK);
        if blocks.len() as u64 != word(footer, 1) {
            return Err(TraceError::Damaged("record count mismatch"));
        }
        let dropped = word(footer, 2);

        let mut inputs = Vec::new();
        let mut outcomes = Vec::new();
        let mut order = Vec::with_capacity(blocks.len());
        for (index, block) in blocks.enumerate() {
            let words: Words = std::array::from_fn(|i| word(block, i));
            let [seq, at_ns, ..] = words;
            order.push(seq);
            match decode(&words) {
                Ok(Either::Input(what)) => inputs.push(Recorded { seq, at_ns, what }),
                Ok(Either::Outcome(what)) => outcomes.push(Recorded { seq, at_ns, what }),
                Err(field) => {
                    let index = index as u64;
                    return Err(TraceError::BadRecord { index, field });
                }
            }
        }
        order.sort_unstable();
        if order.windows(2).any(|w| w[0] == w[1]) {
            return Err(TraceError::Damaged("a sequence number occurs twice"));
        }
        Ok(Self {
            inputs: InputTrace::new(inputs, dropped),
            outcomes: OutcomeTrace::new(outcomes, dropped),
        })
    }

    /// Writes the recording, merging both kinds in sequence order.
    pub fn write(&self, out: impl Write) -> io::Result<()> {
        let mut writer = TraceWriter::new(out)?;
        let mut outcomes = self.outcomes.records().iter().peekable();
        for input in self.inputs.records() {
            while let Some(outcome) = outcomes.next_if(|o| o.seq < input.seq) {
                writer.outcome(outcome)?;
            }
            writer.input(input)?;
        }
        for outcome in outcomes {
            writer.outcome(outcome)?;
        }
        writer.finish(self.inputs.dropped())?;
        Ok(())
    }
}
