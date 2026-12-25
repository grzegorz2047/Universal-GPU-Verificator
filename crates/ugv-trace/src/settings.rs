use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

/// What a pool is good for.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PoolAccess {
    /// Only the GPU can reach it.
    #[default]
    DeviceOnly,
    /// Belongs to the GPU, and the CPU can reach it.
    CpuVisible,
    /// GPU and CPU use the same memory.
    Shared,
}

/// A kind of memory with a limit of its own.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Pool {
    /// A name for reports.
    pub name: String,
    /// How much there is.
    pub bytes: u64,
    /// Who can reach it.
    #[serde(default)]
    pub access: PoolAccess,
}

/// Something that a recording may contain. Rules need some of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Content {
    /// Resources: created, moved, covered, pinned, released.
    Resources,
    /// Which submission uses which resource.
    Uses,
    /// Submissions.
    Submissions,
    /// When submissions were finished.
    Fences,
    /// Slots: allocated and freed.
    Allocations,
    /// Heaps: created and destroyed.
    Heaps,
    /// When a resource died or came back.
    Lifetimes,
    /// Zeroing of memory.
    Zeroing,
    /// Work of maintenance steps.
    Steps,
    /// Memory figures.
    Snapshots,
    /// The end: whatever is not freed at the end of the recording was leaked.
    Shutdown,
}

impl Content {
    /// Everything.
    pub const ALL: [Self; 11] = [
        Self::Resources,
        Self::Uses,
        Self::Submissions,
        Self::Fences,
        Self::Allocations,
        Self::Heaps,
        Self::Lifetimes,
        Self::Zeroing,
        Self::Steps,
        Self::Snapshots,
        Self::Shutdown,
    ];

    /// The name used in settings and reports.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Resources => "resources",
            Self::Uses => "uses",
            Self::Submissions => "submissions",
            Self::Fences => "fences",
            Self::Allocations => "allocations",
            Self::Heaps => "heaps",
            Self::Lifetimes => "lifetimes",
            Self::Zeroing => "zeroing",
            Self::Steps => "steps",
            Self::Snapshots => "snapshots",
            Self::Shutdown => "shutdown",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|c| c.name() == name)
    }
}

/// What a recording contains.
pub type Contents = BTreeSet<Content>;

/// What a recording says about itself and about the system it comes from.
///
/// Everything has a default, so an empty object is a valid start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Version of the format.
    #[serde(rename = "ugv")]
    pub version: u32,
    /// The program that wrote the recording.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub producer: String,
    /// The smallest amount of memory that is managed. A power of two.
    pub unit_bytes: u64,
    /// The least alignment of anything in a heap. A power of two.
    pub alignment: u64,
    /// The usual size of a heap that resources share.
    pub heap_bytes: u64,
    /// The memory pools. Resources and heaps name them by position.
    pub pools: Vec<Pool>,
    /// Names of the queues, by number. If there are more queues than names, the
    /// others have none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub queues: Vec<String>,
    /// What the recording contains. If this is missing, it is what is found.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub contains: Option<Vec<String>>,
    /// Names of project-defined resource kinds, by number.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub kinds: BTreeMap<u32, String>,
    /// Numbers of project-defined record types, by name.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub records: BTreeMap<String, u16>,
    /// Settings that this version does not know.
    #[serde(flatten)]
    pub other: Map<String, Value>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: crate::FORMAT_VERSION,
            producer: String::new(),
            unit_bytes: 4096,
            alignment: 4096,
            heap_bytes: 16 << 20,
            pools: vec![Pool {
                name: "memory".to_owned(),
                bytes: 4 << 30,
                access: PoolAccess::DeviceOnly,
            }],
            queues: Vec::new(),
            contains: None,
            kinds: BTreeMap::new(),
            records: BTreeMap::new(),
            other: Map::new(),
        }
    }
}

impl Settings {
    /// Finds values that make no sense.
    pub(crate) fn check(&self) -> Result<(), &'static str> {
        if !self.unit_bytes.is_power_of_two() {
            return Err("`unit_bytes` is not a power of two");
        }
        if !self.alignment.is_power_of_two() {
            return Err("`alignment` is not a power of two");
        }
        if self.heap_bytes == 0 {
            return Err("`heap_bytes` is 0");
        }
        if self.pools.is_empty() {
            return Err("`pools` is empty");
        }
        let numbers: BTreeSet<u16> = self.records.values().copied().collect();
        if numbers.len() != self.records.len()
            || numbers
                .first()
                .is_some_and(|n| *n < crate::record::FIRST_CUSTOM)
        {
            return Err("`records` needs a different number from 32768 to 65535 for each name");
        }
        if self.records.keys().any(|name| !name.contains('.')) {
            return Err("names in `records` need a dot, like `project.name`");
        }
        Ok(())
    }

    /// Things that are probably mistakes. A name with a dot belongs to a project
    /// and is never one.
    pub(crate) fn notes(&self) -> Vec<String> {
        let keys = self.other.keys().filter(|k| !k.contains('.'));
        let mut notes: Vec<String> = keys
            .map(|k| format!("setting `{k}` is not known and was ignored"))
            .collect();
        for name in self.contains.iter().flatten() {
            if Content::from_name(name).is_none() && !name.contains('.') {
                notes.push(format!(
                    "`{name}` in `contains` is not known and was ignored"
                ));
            }
        }
        notes
    }
}
