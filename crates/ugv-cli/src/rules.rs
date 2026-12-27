//! Which rules apply, and with which limits.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use ugv_judge::{JudgeConfig, Rule, WorkConfig};

/// The content of a settings file for rules. Rules that it does not mention apply
/// with their default limits, so an empty one changes nothing.
///
/// ```json
/// {
///   "rules": {
///     "reclaim-in-time": { "within_ms": 5000 },
///     "bounded-work": { "enabled": false },
///     "my-project.no-tiny-heaps": { "limit": 65536 }
///   }
/// }
/// ```
///
/// The limits of the built-in rules are `within_ms` of `reclaim-in-time`, and
/// `resources_per_entry` of `bounded-work`: work that grows by less than one entry
/// for this many waiting resources is accepted.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSettings {
    #[serde(default)]
    rules: BTreeMap<String, RuleSetting>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
struct RuleSetting {
    #[serde(default = "yes")]
    enabled: bool,
    #[serde(flatten)]
    limits: BTreeMap<String, u64>,
}

fn yes() -> bool {
    true
}

impl RuleSettings {
    /// Reads the text of a settings file. A name that is not known is an error,
    /// unless it has a dot and so belongs to a project.
    pub fn parse(text: &str) -> Result<Self, String> {
        let settings: Self = serde_json::from_str(text).map_err(|e| e.to_string())?;
        settings.check()?;
        Ok(settings)
    }

    pub(crate) fn check(&self) -> Result<(), String> {
        for (name, setting) in &self.rules {
            let known: &[&str] = match Rule::from_name(name) {
                Some(Rule::ReclaimInTime) => &["within_ms"],
                Some(Rule::BoundedWork) => &["resources_per_entry"],
                Some(_) => &[],
                None if name.contains('.') => continue,
                None => {
                    let names = Rule::ALL.map(Rule::name).join(", ");
                    return Err(format!("`{name}` is not a rule; use one of: {names}"));
                }
            };
            if let Some(limit) = setting.limits.keys().find(|l| !known.contains(&&***l)) {
                return Err(format!("`{limit}` is not a limit of the rule `{name}`"));
            }
        }
        Ok(())
    }

    /// Nothing differs from the defaults.
    pub(crate) fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Reads a settings file.
    pub fn read(path: &Path) -> Result<Self, String> {
        let error = |e: String| format!("{}: {e}", path.display());
        let text = std::fs::read_to_string(path).map_err(|e| error(e.to_string()))?;
        Self::parse(&text).map_err(error)
    }

    /// Whether the rule with this name applies.
    pub fn enabled(&self, rule: &str) -> bool {
        self.rules.get(rule).is_none_or(|r| r.enabled)
    }

    /// The limit with this name, if the file has it.
    pub fn limit(&self, rule: &str, name: &str) -> Option<u64> {
        self.rules.get(rule)?.limits.get(name).copied()
    }

    /// Changes the settings for rules 1 to 4.
    pub(crate) fn judge(&self, base: JudgeConfig) -> JudgeConfig {
        let within = self.limit(Rule::ReclaimInTime.name(), "within_ms");
        let off = Rule::ALL.into_iter().filter(|r| !self.enabled(r.name()));
        JudgeConfig {
            reclaim_within_ns: within
                .map_or(base.reclaim_within_ns, |ms| ms.saturating_mul(1_000_000)),
            off: off.collect::<BTreeSet<_>>(),
            ..base
        }
    }

    /// The settings for rule 5.
    pub(crate) fn work(&self) -> WorkConfig {
        let name = Rule::BoundedWork.name();
        let base = WorkConfig::default();
        WorkConfig {
            tolerated: self
                .limit(name, "resources_per_entry")
                .unwrap_or(base.tolerated),
            off: !self.enabled(name),
            ..base
        }
    }
}
