use rust_i18n::t;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct CredentialsState {
    #[serde(default)]
    pub password_saved: bool,
    #[serde(default)]
    pub passphrase_saved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostRecord {
    pub id: String,
    pub alias: String,
    pub hostname: String,
    #[serde(default)]
    pub user: Option<String>,
    #[serde(default)]
    pub port: Option<u16>,
    #[serde(default)]
    pub identity_file: Option<String>,
    #[serde(default)]
    pub proxy_jump: Option<String>,
    #[serde(default)]
    pub extra_options: Vec<String>,
    #[serde(default)]
    pub group: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub credentials: CredentialsState,
}

impl HostRecord {
    pub fn new(alias: impl Into<String>, hostname: impl Into<String>) -> Self {
        Self {
            id: uuid::Uuid::new_v4().to_string(),
            alias: alias.into(),
            hostname: hostname.into(),
            user: None,
            port: None,
            identity_file: None,
            proxy_jump: None,
            extra_options: Vec::new(),
            group: None,
            tags: Vec::new(),
            favorite: false,
            notes: String::new(),
            credentials: CredentialsState::default(),
        }
    }

    pub fn display_target(&self) -> String {
        let user = self.user.as_deref().filter(|s| !s.is_empty());
        let port = self.port.filter(|p| *p != 22);
        match (user, port) {
            (Some(u), Some(p)) => format!("{}@{}:{}", u, self.hostname, p),
            (Some(u), None) => format!("{}@{}", u, self.hostname),
            (None, Some(p)) => format!("{}:{}", self.hostname, p),
            (None, None) => self.hostname.clone(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HostsFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub hosts: BTreeMap<String, HostRecord>,
    #[serde(default)]
    pub pending_cleanup: Vec<String>,
}

impl Default for HostsFile {
    fn default() -> Self {
        Self {
            version: 1,
            hosts: BTreeMap::new(),
            pending_cleanup: Vec::new(),
        }
    }
}

pub fn default_version() -> u32 {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecentEntry {
    pub host_id: String,
    pub alias: String,
    pub connected_at: String,
    #[serde(default)]
    pub server_endpoint: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub window_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecentFile {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub recent: Vec<RecentEntry>,
}

impl Default for RecentFile {
    fn default() -> Self {
        Self {
            version: 1,
            recent: Vec::new(),
        }
    }
}

impl RecentFile {
    pub fn push(&mut self, entry: RecentEntry) {
        self.recent
            .retain(|e| e.host_id != entry.host_id || e.window_id != entry.window_id);
        self.recent.insert(0, entry);
        self.recent.truncate(20);
    }

    pub fn latest_for_host(&self, host_id: &str) -> Option<&RecentEntry> {
        self.recent.iter().find(|e| e.host_id == host_id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SettingsPatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_layout: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_ratio: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_import_external: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub jump_on_open: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
}

impl Default for SettingsPatch {
    fn default() -> Self {
        Self {
            panel_layout: None,
            panel_ratio: None,
            open_mode: None,
            tab_session: None,
            auto_import_external: None,
            jump_on_open: None,
            language: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EffectiveSettings {
    pub panel_layout: String,
    pub panel_ratio: f64,
    pub open_mode: String,
    pub tab_session: String,
    pub auto_import_external: bool,
    pub jump_on_open: bool,
    pub language: String,
}

impl Default for EffectiveSettings {
    fn default() -> Self {
        Self {
            panel_layout: "sidecar".to_string(),
            panel_ratio: 0.30,
            open_mode: "tab".to_string(),
            tab_session: "current".to_string(),
            auto_import_external: false,
            jump_on_open: true,
            language: "auto".to_string(),
        }
    }
}

impl EffectiveSettings {
    pub fn apply(&mut self, patch: &SettingsPatch) -> Result<(), String> {
        if let Some(v) = &patch.panel_layout {
            let v = normalize_lower(v);
            if v != "sidecar" && v != "overlay" {
                return Err(t!(
                    "model.invalid_panel_layout",
                    value = patch.panel_layout.as_deref().unwrap_or("")
                )
                .to_string());
            }
            self.panel_layout = v;
        }
        if let Some(r) = patch.panel_ratio {
            if !(0.05..=0.9).contains(&r) {
                return Err(t!("model.invalid_panel_ratio", ratio = r).to_string());
            }
            self.panel_ratio = r;
        }
        if let Some(v) = &patch.open_mode {
            let v = normalize_lower(v);
            if v != "tab" && v != "session" {
                return Err(t!("model.invalid_open_mode", value = v).to_string());
            }
            self.open_mode = v;
        }
        if let Some(v) = &patch.tab_session {
            let v = v.trim().to_string();
            if v.is_empty() || v.contains(char::is_whitespace) {
                return Err(t!("model.invalid_tab_session").to_string());
            }
            self.tab_session = v;
        }
        if let Some(v) = patch.auto_import_external {
            self.auto_import_external = v;
        }
        if let Some(v) = patch.jump_on_open {
            self.jump_on_open = v;
        }
        if let Some(v) = &patch.language {
            let normalized = normalize_lower(v).replace('_', "-");
            let canonical = match normalized.as_str() {
                "auto" => "auto",
                "zh" | "zh-cn" => "zh-CN",
                "en" | "en-us" => "en-US",
                _ => {
                    return Err(t!("model.invalid_language", value = v).to_string());
                }
            };
            self.language = canonical.to_string();
        }
        Ok(())
    }
}

pub fn normalize_lower(s: &str) -> String {
    s.trim().to_ascii_lowercase()
}

pub fn now_rfc3339() -> String {
    let now = time::OffsetDateTime::now_utc();
    now.format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "1970-01-01T00:00:00Z".to_string())
}
