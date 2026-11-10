//! Subscription quota windows of a CLI instance (#669), as its ACP adapter reports them.
//!
//! ACP's `usage_update` has no quota field. Of the adapters Connor runs, only
//! `claude-agent-acp` reports one: it forwards the Claude Agent SDK's `rate_limit_info`
//! unchanged in `usage_update._meta["_claude/rateLimit"]` (`rateLimitType` `five_hour`,
//! `seven_day`, `seven_day_opus`, `seven_day_sonnet`, …, `utilization`, `resetsAt`,
//! `status`). `codex-acp` stores Codex's rate-limit snapshots but was not found to send
//! them, and `opencode acp` sends none, so their windows stay n/a.
//!
//! Connor never asks for quota (no session, no login): it keeps the last window each turn
//! reported, per instance, in `.connor-state/cli-quota/<instance>.json`, with the time it
//! was seen. Values are shown as reported; a missing value is `None` (n/a), never a guess.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The `_meta` key under which `claude-agent-acp` forwards the SDK's rate-limit info.
pub const CLAUDE_RATE_LIMIT_META: &str = "_claude/rateLimit";

/// One quota window as the adapter reported it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct QuotaWindow {
    /// The adapter's name for the window (`five_hour`, `seven_day`, `seven_day_opus`).
    pub kind: String,
    /// The share used, exactly as reported (the SDK's `utilization`); `None` = not sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional, type = "number"))]
    pub utilization: Option<serde_json::Number>,
    /// When the window resets (ms since the epoch); `None` = not sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional, type = "number"))]
    pub resets_at_ms: Option<u64>,
    /// The adapter's status word (`allowed`, `allowed_warning`, `rejected`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(test, ts(optional))]
    pub status: Option<String>,
    /// When Connor saw this report (ms since the epoch).
    #[cfg_attr(test, ts(type = "number"))]
    pub seen_ms: u64,
}

impl QuotaWindow {
    /// The window in a `usage_update` `_meta`, or `None` when the adapter sent none.
    pub fn from_meta(meta: &Map<String, Value>, now_ms: u64) -> Option<Self> {
        let info = meta.get(CLAUDE_RATE_LIMIT_META)?.as_object()?;
        let kind = info.get("rateLimitType")?.as_str()?.trim();
        if kind.is_empty() {
            return None;
        }
        Some(Self {
            kind: kind.to_string(),
            utilization: match info.get("utilization") {
                Some(Value::Number(n)) => Some(n.clone()),
                _ => None,
            },
            resets_at_ms: info.get("resetsAt").and_then(Self::epoch_ms),
            status: info
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_string),
            seen_ms: now_ms,
        })
    }

    /// An epoch time in seconds (the SDK's unit) or, when it is that large, milliseconds.
    fn epoch_ms(value: &Value) -> Option<u64> {
        let n = value.as_f64().filter(|n| n.is_finite() && *n > 0.0)?;
        Some(if n >= 1e12 {
            n as u64
        } else {
            (n * 1000.0) as u64
        })
    }

    /// `utilization 0.82 (allowed_warning), resets 2026-11-10 19:00 UTC, seen 2026-11-10
    /// 14:00 UTC`: only what the adapter sent.
    pub fn summary(&self) -> String {
        let mut parts = Vec::new();
        let mut used = match &self.utilization {
            Some(n) => format!("utilization {n}"),
            None => "utilization n/a".to_string(),
        };
        if let Some(status) = &self.status {
            used.push_str(&format!(" ({status})"));
        }
        parts.push(used);
        if let Some(at) = self.resets_at_ms {
            parts.push(format!("resets {}", super::RateLimit::utc(at)));
        }
        parts.push(format!("seen {}", super::RateLimit::utc(self.seen_ms)));
        parts.join(", ")
    }

    /// A 5-hour window.
    pub fn is_five_hour(&self) -> bool {
        self.kind == "five_hour"
    }

    /// A weekly window (`seven_day` and its per-model variants).
    pub fn is_weekly(&self) -> bool {
        self.kind.starts_with("seven_day")
    }
}

/// A CLI instance's last known quota: the 5-hour and weekly windows, each `None` (n/a)
/// until the adapter has reported it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct CliQuota {
    #[cfg_attr(test, ts(optional))]
    pub five_hour: Option<QuotaWindow>,
    /// The `seven_day` window, else the last per-model weekly window.
    #[cfg_attr(test, ts(optional))]
    pub weekly: Option<QuotaWindow>,
    /// Every window seen, by kind (`seven_day_opus` next to `seven_day`).
    #[serde(default)]
    pub windows: BTreeMap<String, QuotaWindow>,
}

impl CliQuota {
    /// `5-hour: … · weekly: n/a` (see [`QuotaWindow::summary`]).
    pub fn summary(&self) -> String {
        let one = |w: &Option<QuotaWindow>| {
            w.as_ref()
                .map_or_else(|| "n/a".to_string(), QuotaWindow::summary)
        };
        format!(
            "5-hour: {} · weekly: {}",
            one(&self.five_hour),
            one(&self.weekly)
        )
    }

    /// Adds windows; a newer report of a kind replaces the older one.
    pub fn merge(&mut self, windows: &[QuotaWindow]) {
        for window in windows {
            self.windows.insert(window.kind.clone(), window.clone());
        }
        self.five_hour = self.windows.get("five_hour").cloned();
        self.weekly = self.windows.get("seven_day").cloned().or_else(|| {
            self.windows
                .values()
                .filter(|w| w.is_weekly())
                .max_by_key(|w| w.seen_ms)
                .cloned()
        });
    }
}

/// The saved quota of each CLI instance in one repo's `.connor-state`.
pub struct CliQuotas {
    dir: PathBuf,
}

impl CliQuotas {
    pub fn new(workspace_root: &Path) -> Self {
        Self {
            dir: workspace_root.join(".connor-state").join("cli-quota"),
        }
    }

    /// The instance's last known quota; empty (all n/a) when none was reported.
    pub fn load(&self, instance: &str) -> CliQuota {
        let Some(path) = self.path(instance) else {
            return CliQuota::default();
        };
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    /// Merges `windows` into the instance's saved quota. Nothing to save is a no-op.
    pub fn record(&self, instance: &str, windows: &[QuotaWindow]) -> std::io::Result<()> {
        if windows.is_empty() {
            return Ok(());
        }
        let path = self
            .path(instance)
            .ok_or_else(|| std::io::Error::other(format!("bad instance id `{instance}`")))?;
        let mut quota = self.load(instance);
        quota.merge(windows);
        std::fs::create_dir_all(&self.dir)?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(&quota).map_err(std::io::Error::other)?,
        )?;
        std::fs::rename(tmp, path)
    }

    /// The file of `instance`; `None` for an id that is not a plain file name.
    fn path(&self, instance: &str) -> Option<PathBuf> {
        let ok = !instance.is_empty()
            && instance
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
        ok.then(|| self.dir.join(format!("{instance}.json")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn meta(info: Value) -> Map<String, Value> {
        json!({ CLAUDE_RATE_LIMIT_META: info })
            .as_object()
            .unwrap()
            .clone()
    }

    #[test]
    fn claude_rate_limit_meta_is_read_as_reported_and_missing_values_stay_none() {
        let window = QuotaWindow::from_meta(
            &meta(json!({
                "status": "allowed_warning",
                "rateLimitType": "five_hour",
                "utilization": 0.82,
                "resetsAt": 1_800_000_000u64
            })),
            7,
        )
        .unwrap();
        assert_eq!(window.kind, "five_hour");
        assert_eq!(
            window
                .utilization
                .as_ref()
                .and_then(serde_json::Number::as_f64),
            Some(0.82)
        );
        assert_eq!(window.resets_at_ms, Some(1_800_000_000_000));
        assert_eq!(window.status.as_deref(), Some("allowed_warning"));
        assert_eq!(window.seen_ms, 7);
        assert_eq!(
            window.summary(),
            "utilization 0.82 (allowed_warning), resets 2027-01-15 08:00 UTC, seen 1970-01-01 00:00 UTC"
        );
        assert_eq!(
            CliQuota::default().summary(),
            "5-hour: n/a · weekly: n/a",
            "nothing reported is n/a, never a guess"
        );
        let bare =
            QuotaWindow::from_meta(&meta(json!({ "rateLimitType": "seven_day" })), 1).unwrap();
        assert_eq!(
            (bare.utilization, bare.resets_at_ms, bare.status),
            (None, None, None)
        );
        assert!(QuotaWindow::from_meta(&meta(json!({ "status": "allowed" })), 1).is_none());
        assert!(QuotaWindow::from_meta(&Map::new(), 1).is_none());
    }

    #[test]
    fn saved_quota_keeps_the_latest_window_per_kind_and_is_n_a_without_reports() {
        let dir =
            std::env::temp_dir().join(format!("connor-quota-{}", uuid::Uuid::new_v4().simple()));
        let quotas = CliQuotas::new(&dir);
        assert_eq!(quotas.load("claude-work"), CliQuota::default());
        let window = |kind: &str, used: f64, seen: u64| QuotaWindow {
            kind: kind.to_string(),
            utilization: serde_json::Number::from_f64(used),
            resets_at_ms: None,
            status: None,
            seen_ms: seen,
        };
        quotas
            .record("claude-work", &[window("five_hour", 0.1, 1)])
            .unwrap();
        quotas
            .record(
                "claude-work",
                &[
                    window("five_hour", 0.3, 2),
                    window("seven_day_opus", 0.5, 2),
                ],
            )
            .unwrap();
        let quota = quotas.load("claude-work");
        assert_eq!(
            quota.five_hour.unwrap().utilization.unwrap().as_f64(),
            Some(0.3)
        );
        assert_eq!(quota.weekly.as_ref().unwrap().kind, "seven_day_opus");
        quotas
            .record("claude-work", &[window("seven_day", 0.2, 3)])
            .unwrap();
        assert_eq!(quotas.load("claude-work").weekly.unwrap().kind, "seven_day");
        assert_eq!(quotas.load("codex").five_hour, None, "another instance");
        assert!(
            quotas
                .record("../x", &[window("five_hour", 0.1, 1)])
                .is_err()
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
