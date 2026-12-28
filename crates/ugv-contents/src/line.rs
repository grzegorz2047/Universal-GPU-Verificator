//! One line of a recording, as it is written.

use serde::Deserialize;
use serde::de::{Deserializer, Error, MapAccess, SeqAccess, Visitor};
use std::fmt;

/// The first line.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Head {
    pub ugv_contents: Option<u64>,
    pub name: Option<String>,
    pub contains: Option<Vec<String>>,
    pub moment: Option<Moment>,
}

/// Which line says what the application's memory held when its work on the GPU ran.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Moment {
    /// The one of the work.
    #[default]
    Recorded,
    /// The one of its `submitted`.
    Submitted,
}

/// The type of a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Type {
    Texture,
    Released,
    Written,
    Hash,
    Staged,
    Filled,
    GpuWritten,
    Read,
    ReadBack,
    WrittenBack,
    Submitted,
    Discarded,
    FenceCompleted,
    QueueWaits,
    Decided,
    Frame,
    End,
}

macro_rules! line {
    ($($name:ident $key:literal $type:ty,)*) => {
        /// Any other line. Which keys go together is checked later.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        pub(crate) struct Line {
            #[serde(rename = "type")]
            pub kind: Type,
            $(#[serde(rename = $key)] pub $name: Option<$type>,)*
        }

        impl Line {
            /// The first key that is there and not in the list. A time can be everywhere.
            pub fn other_key(&self, allowed: &[&str]) -> Option<&'static str> {
                $(if $key != "t" && self.$name.is_some() && !allowed.contains(&$key) {
                    return Some($key);
                })*
                None
            }
        }
    };
}

line! {
    id "id" u64,
    name "name" String,
    levels "levels" Levels,
    level "level" u32,
    loose "loose" LooseLine,
    older "older" bool,
    start "start" u64,
    bytes "bytes" u64,
    zeros "zeros" bool,
    possible "possible" bool,
    hash "hash" String,
    stage "stage" u64,
    texture "texture" u64,
    part "part" PartLine,
    from "from" From,
    converts "converts" bool,
    queue "queue" u32,
    list "list" u64,
    submission "submission" u64,
    awaited "for" u32,
    what "what" String,
    why "why" String,
    other "other" u64,
    frame "frame" u64,
    delay_ns "delay_ns" u64,
    time "t" u64,
    records "records" u64,
    dropped "dropped" u64,
}

/// Two numbers, or a list of them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Levels {
    /// The first and the last level.
    Some([u64; 2]),
    /// The start and the size of each level.
    All(Vec<[u64; 2]>),
}

/// A number or a pair.
enum Item {
    Number(u64),
    Pair([u64; 2]),
}

impl<'de> Deserialize<'de> for Item {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Item;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a number, or `[start,bytes]`")
            }
            fn visit_u64<E: Error>(self, number: u64) -> Result<Item, E> {
                Ok(Item::Number(number))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Item, A::Error> {
                let pair = serde::de::value::SeqAccessDeserializer::new(seq);
                Ok(Item::Pair(Deserialize::deserialize(pair)?))
            }
        }
        input.deserialize_any(Any)
    }
}

impl<'de> Deserialize<'de> for Levels {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = Levels;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("`[first,last]`, or a list of `[start,bytes]`")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Levels, A::Error> {
                let mixed = || A::Error::custom("numbers and pairs are mixed in `levels`");
                let mut pairs = Vec::new();
                let first = match seq.next_element::<Item>()? {
                    None => return Ok(Levels::All(pairs)),
                    Some(Item::Number(first)) => first,
                    Some(Item::Pair(pair)) => {
                        pairs.push(pair);
                        while let Some(item) = seq.next_element::<Item>()? {
                            let Item::Pair(pair) = item else {
                                return Err(mixed());
                            };
                            pairs.push(pair);
                        }
                        return Ok(Levels::All(pairs));
                    }
                };
                match (seq.next_element::<Item>()?, seq.next_element::<Item>()?) {
                    (Some(Item::Number(last)), None) => Ok(Levels::Some([first, last])),
                    (Some(Item::Pair(_)), _) => Err(mixed()),
                    _ => Err(A::Error::custom(
                        "`levels` needs two numbers: `[first,last]`",
                    )),
                }
            }
        }
        input.deserialize_seq(Any)
    }
}

/// Which levels are smaller than their ranges.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LooseLine {
    /// All of them, or none.
    All(bool),
    /// The first and the last one.
    Some([u64; 2]),
}

impl<'de> Deserialize<'de> for LooseLine {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = LooseLine;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("`true`, or `[first,last]`")
            }
            fn visit_bool<E: Error>(self, all: bool) -> Result<LooseLine, E> {
                Ok(LooseLine::All(all))
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<LooseLine, A::Error> {
                let pair = serde::de::value::SeqAccessDeserializer::new(seq);
                Ok(LooseLine::Some(Deserialize::deserialize(pair)?))
            }
        }
        input.deserialize_any(Any)
    }
}

/// A part of a level.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PartLine {
    /// Nobody knows which one.
    Some,
    /// Where it begins in the level, and its size.
    Range([u64; 2]),
}

impl<'de> Deserialize<'de> for PartLine {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = PartLine;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("`[from,bytes]` or `\"some\"`")
            }
            fn visit_str<E: Error>(self, text: &str) -> Result<PartLine, E> {
                match text {
                    "some" => Ok(PartLine::Some),
                    _ => Err(E::custom("`part` is `[from,bytes]` or `\"some\"`")),
                }
            }
            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<PartLine, A::Error> {
                let pair = serde::de::value::SeqAccessDeserializer::new(seq);
                Ok(PartLine::Range(Deserialize::deserialize(pair)?))
            }
        }
        input.deserialize_any(Any)
    }
}

/// Where a content comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum From {
    Memory,
    MemoryWhenRun,
    Zeros,
    Nothing,
    Stage(u64),
    Texture(SourceLine),
}

/// A level of a texture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SourceLine {
    pub texture: u64,
    pub level: u32,
    pub part: Option<[u64; 2]>,
}

/// The object behind `from`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FromObject {
    stage: Option<u64>,
    texture: Option<u64>,
    level: Option<u32>,
    part: Option<[u64; 2]>,
}

impl<'de> Deserialize<'de> for From {
    fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        const WORDS: &str = "`from` is `\"memory\"`, `\"memory-when-run\"`, `\"zeros\"`, \
                             `\"nothing\"`, `{\"stage\":..}` or `{\"texture\":..,\"level\":..}`";
        struct Any;
        impl<'de> Visitor<'de> for Any {
            type Value = From;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("text or an object")
            }
            fn visit_str<E: Error>(self, text: &str) -> Result<From, E> {
                match text {
                    "memory" => Ok(From::Memory),
                    "memory-when-run" => Ok(From::MemoryWhenRun),
                    "zeros" => Ok(From::Zeros),
                    "nothing" => Ok(From::Nothing),
                    _ => Err(E::custom(WORDS)),
                }
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<From, A::Error> {
                let object = serde::de::value::MapAccessDeserializer::new(map);
                let object: FromObject = Deserialize::deserialize(object)?;
                match (object.stage, object.texture, object.level, object.part) {
                    (Some(stage), None, None, None) => Ok(From::Stage(stage)),
                    (None, Some(texture), Some(level), part) => Ok(From::Texture(SourceLine {
                        texture,
                        level,
                        part,
                    })),
                    _ => Err(A::Error::custom(WORDS)),
                }
            }
        }
        input.deserialize_any(Any)
    }
}

/// Free text must not look like another line of the report.
pub(crate) fn one_line(text: String) -> String {
    if text.contains(char::is_control) {
        text.replace(char::is_control, " ")
    } else {
        text
    }
}
