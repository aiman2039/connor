//! The agent settings of a component (`GET`/`PUT /api/agent-settings`): the `rules`,
//! `prompt`, `hooks`, `checks` and `mcp` of its `.connor.jsonc`, and what it inherits
//! from the folders above it. A save writes only those five keys, through
//! `ConnorMetaLock`, so comments and every other key of the file stay as they were.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use serde::{Deserialize, Serialize};

use super::{RouteHelpers, SharedState};
use crate::error::BackendError;
use crate::scope::{
    ComponentCheck, ConnorFolderMeta, ConnorMetaLock, HookEntry, META_FILE, McpServerConfig,
    PromptWrap, ScopeHelpers,
};

/// The agent keys of one `.connor.jsonc`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct AgentSettings {
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub rules: Vec<String>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub prompt: PromptWrap,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub hooks: Vec<HookEntry>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub checks: Vec<ComponentCheck>,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = nullable))]
    pub mcp: BTreeMap<String, McpServerConfig>,
}

impl AgentSettings {
    fn of(meta: &ConnorFolderMeta) -> Self {
        Self {
            rules: meta.rules.clone(),
            prompt: meta.prompt.clone(),
            hooks: meta.hooks.clone(),
            checks: meta.checks.clone(),
            mcp: meta.mcp.clone(),
        }
    }

    fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Drops blank rules and refuses an entry without a command.
    fn validated(mut self) -> Result<Self, BackendError> {
        self.rules = self
            .rules
            .into_iter()
            .map(|rule| rule.trim().to_string())
            .filter(|rule| !rule.is_empty())
            .collect();
        let blank = |argv: &[String]| argv.first().is_none_or(|program| program.trim().is_empty());
        let reason = if self.hooks.iter().any(|h| blank(&h.command)) {
            Some("every hook needs a command")
        } else if self.checks.iter().any(|c| blank(&c.command)) {
            Some("every check needs a command")
        } else if self
            .mcp
            .iter()
            .any(|(name, m)| name.trim().is_empty() || blank(&m.command))
        {
            Some("every MCP server needs a name and a command")
        } else {
            None
        };
        match reason {
            Some(reason) => Err(BackendError::BadRequest {
                reason: reason.to_string(),
            }),
            None => Ok(self),
        }
    }
}

/// One folder above the component whose `.connor.jsonc` sets agent keys.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct InheritedSettings {
    pub folder: String,
    pub settings: AgentSettings,
}

/// `GET`/`PUT /api/agent-settings`.
#[derive(Debug, Serialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentSettingsReply {
    /// The normalized folder (`.` = the repo root).
    pub folder: String,
    /// The folder has a `.connor.jsonc` (only a component can be saved).
    pub component: bool,
    /// Its own agent keys.
    pub settings: AgentSettings,
    /// The folders above it, root first, that set agent keys; threads scoped here get
    /// theirs too.
    pub inherited: Vec<InheritedSettings>,
}

/// `GET /api/agent-settings?folder=…`.
#[derive(Debug, Deserialize)]
pub struct AgentSettingsQuery {
    #[serde(default = "AgentSettingsQuery::root")]
    pub folder: String,
}

impl AgentSettingsQuery {
    fn root() -> String {
        ".".to_string()
    }
}

/// `PUT /api/agent-settings`.
#[derive(Debug, Deserialize)]
#[cfg_attr(test, derive(ts_rs::TS))]
pub struct AgentSettingsBody {
    pub folder: String,
    pub settings: AgentSettings,
}

impl RouteHelpers {
    pub(super) async fn get_agent_settings(
        State(state): State<Arc<SharedState>>,
        Query(query): Query<AgentSettingsQuery>,
    ) -> Result<Json<AgentSettingsReply>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let reply =
            Self::off_loop(move || Self::agent_settings_reply(&root, &query.folder)).await??;
        Ok(Json(reply))
    }

    pub(super) async fn save_agent_settings(
        State(state): State<Arc<SharedState>>,
        Json(body): Json<AgentSettingsBody>,
    ) -> Result<Json<AgentSettingsReply>, BackendError> {
        let root = Self::canonical_root(&state)?;
        let settings = body.settings.validated()?;
        let reply = Self::off_loop(move || {
            let lock = ConnorMetaLock::acquire(&root, &body.folder)?;
            let Some(mut meta) = lock.read()? else {
                return Err(BackendError::BadRequest {
                    reason: format!(
                        "`{}` has no {META_FILE}; only a component has agent settings",
                        body.folder
                    ),
                });
            };
            meta.rules = settings.rules;
            meta.prompt = settings.prompt;
            meta.hooks = settings.hooks;
            meta.checks = settings.checks;
            meta.mcp = settings.mcp;
            lock.save(&meta)?;
            drop(lock);
            Self::agent_settings_reply(&root, &body.folder)
        })
        .await??;
        Ok(Json(reply))
    }

    fn agent_settings_reply(
        root: &std::path::Path,
        folder: &str,
    ) -> Result<AgentSettingsReply, BackendError> {
        ScopeHelpers::check_folder_in_repo(root, folder)?;
        let folder = ScopeHelpers::normalize_rel_folder(folder);
        let own = ScopeHelpers::read_connor_meta(root, &folder)?;
        let mut inherited = Vec::new();
        for above in ScopeHelpers::folder_chain(&folder) {
            if above == folder {
                continue;
            }
            if let Some(meta) = ScopeHelpers::read_connor_meta(root, &above)? {
                let settings = AgentSettings::of(&meta);
                if !settings.is_empty() {
                    inherited.push(InheritedSettings {
                        folder: above,
                        settings,
                    });
                }
            }
        }
        Ok(AgentSettingsReply {
            component: own.is_some(),
            settings: own.as_ref().map(AgentSettings::of).unwrap_or_default(),
            folder,
            inherited,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::HookEvent;

    fn repo() -> crate::scope::TestRepo {
        let dir = crate::scope::TestRepo::new("agent-settings");
        std::fs::write(
            dir.join(META_FILE),
            "// root\n{ \"title\": \"root\", \"rules\": [\"Root rule.\"] }\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.as_ref().join("a/b")).unwrap();
        std::fs::write(
            dir.as_ref().join("a").join(META_FILE),
            "// keep me\n{\n  \"title\": \"a\",\n  \"status\": \"approved\"\n}\n",
        )
        .unwrap();
        dir
    }

    #[test]
    fn a_component_shows_its_own_keys_and_what_it_inherits() {
        let dir = repo();
        let reply = RouteHelpers::agent_settings_reply(dir.as_ref(), "a").unwrap();
        assert!(reply.component);
        assert!(reply.settings.is_empty());
        assert_eq!(reply.inherited.len(), 1);
        assert_eq!(reply.inherited[0].folder, ".");
        assert_eq!(reply.inherited[0].settings.rules, ["Root rule."]);
        let plain = RouteHelpers::agent_settings_reply(dir.as_ref(), "a/b").unwrap();
        assert!(!plain.component);
    }

    #[test]
    fn a_save_writes_only_the_agent_keys_and_keeps_comments() {
        let dir = repo();
        let lock = ConnorMetaLock::acquire(dir.as_ref(), "a").unwrap();
        let mut meta = lock.read().unwrap().unwrap();
        let settings = AgentSettings {
            rules: vec!["  Keep it pure. ".to_string(), "  ".to_string()],
            hooks: vec![HookEntry {
                event: HookEvent::PreTool,
                command: vec!["scripts/guard.sh".to_string()],
                tools: vec!["write_file".to_string()],
                timeout_secs: Some(5),
            }],
            ..AgentSettings::default()
        }
        .validated()
        .unwrap();
        meta.rules = settings.rules;
        meta.hooks = settings.hooks;
        lock.save(&meta).unwrap();
        let text = std::fs::read_to_string(dir.as_ref().join("a").join(META_FILE)).unwrap();
        assert!(text.starts_with("// keep me"), "{text}");
        assert!(text.contains("\"approved\""), "{text}");
        assert!(text.contains("Keep it pure."), "{text}");
        assert!(text.contains("scripts/guard.sh"), "{text}");
    }

    #[test]
    fn an_entry_without_a_command_is_refused() {
        let bad = AgentSettings {
            checks: vec![ComponentCheck {
                command: vec![" ".to_string()],
                timeout_secs: None,
            }],
            ..AgentSettings::default()
        };
        assert!(bad.validated().is_err());
    }
}
