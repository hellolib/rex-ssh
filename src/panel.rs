use crate::external::ExternalHost;
use crate::icons::{self, Icon, IconSet};
use crate::keyring_store::{CredentialKind, KeyringStatus};
use crate::model::{CredentialsState, EffectiveSettings, HostRecord, SettingsPatch};
use crate::paths::Paths;
use crate::platform::current;
use crate::service::{self, SaveError};
use crate::settings::{self, ResolvedSettings};
use crate::ssh::{self, TestResult};
use crate::storage;
use crate::theme;
use crate::validation;
use crossterm::cursor::Show;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyModifiers, MouseButton, MouseEventKind,
};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Alignment, Constraint, Direction, Layout, Rect};
use ratatui::style::Modifier;
use ratatui::style::Style;
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Borders, Clear, Paragraph, Scrollbar, ScrollbarOrientation, ScrollbarState,
    Wrap,
};
use ratatui::{Frame, Terminal};
use rust_i18n::t;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, BufReader, IsTerminal, Write};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/* ------------------------------------------------------------------ */
/* Bridge client                                                       */
/* ------------------------------------------------------------------ */

struct BridgeClient {
    socket: PathBuf,
    reader: Option<BufReader<Box<dyn crate::platform::traits::IpcStream>>>,
    next_id: u64,
}

impl BridgeClient {
    fn new(socket: &str) -> Self {
        Self {
            socket: PathBuf::from(socket),
            reader: None,
            next_id: 1,
        }
    }

    fn connect(&mut self) -> Result<(), String> {
        let mut last_err = String::new();
        for attempt in 0..20 {
            match current().ipc().connect(&self.socket) {
                Ok(stream) => {
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(4)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    self.reader = Some(BufReader::new(stream));
                    return Ok(());
                }
                Err(e) => {
                    last_err = e.to_string();
                    if attempt < 19 {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                }
            }
        }
        Err(t!("panel.bridge.not_ready", error = last_err).to_string())
    }

    fn call(
        &mut self,
        method: &str,
        params: serde_json::Value,
    ) -> Result<serde_json::Value, String> {
        if self.reader.is_none() {
            self.connect()?;
        }
        let id = format!("panel-{}", self.next_id);
        self.next_id += 1;
        let req = serde_json::json!({"id": id, "method": method, "params": params});
        let line = format!("{}\n", req);
        let result = (|| -> Result<serde_json::Value, String> {
            let reader = self
                .reader
                .as_mut()
                .ok_or_else(|| t!("panel.bridge.not_connected").to_string())?;
            reader
                .get_mut()
                .write_all(line.as_bytes())
                .map_err(|e| t!("panel.bridge.write_failed", error = e).to_string())?;
            reader
                .get_mut()
                .flush()
                .map_err(|e| t!("panel.bridge.flush_failed", error = e).to_string())?;
            for _ in 0..8 {
                let mut resp_line = String::new();
                let n = reader
                    .read_line(&mut resp_line)
                    .map_err(|e| t!("panel.bridge.read_failed", error = e).to_string())?;
                if n == 0 {
                    return Err(t!("panel.bridge.connection_closed").to_string());
                }
                let parsed: serde_json::Value = match serde_json::from_str(resp_line.trim()) {
                    Ok(v) => v,
                    Err(_) => continue,
                };
                if parsed.get("id").and_then(|v| v.as_str()) != Some(id.as_str()) {
                    continue;
                }
                if parsed.get("ok").and_then(|v| v.as_bool()) == Some(true) {
                    return Ok(parsed
                        .get("result")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null));
                }
                if let Some(code) = parsed.get("error_code").and_then(|v| v.as_str()) {
                    let params = parsed
                        .get("error_params")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    return Err(localize_bridge_error(code, &params));
                }
                let err = parsed
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| t!("panel.bridge.request_failed").to_string());
                return Err(localize_bridge_error(&err, &serde_json::Value::Null));
            }
            Err(t!("panel.bridge.id_mismatch").to_string())
        })();
        if result.is_err() {
            self.reader = None;
        }
        result
    }
}

fn localize_bridge_error(code: &str, params: &serde_json::Value) -> String {
    let param = |name: &str| {
        params
            .get(name)
            .map(|v| match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    };
    match code {
        "err.alias_required" => t!("bridge.error.alias_required").to_string(),
        "err.invalid_layout" => {
            t!("bridge.error.invalid_layout", layout = param("layout")).to_string()
        }
        "err.create_session_failed" => t!("bridge.error.create_session_failed").to_string(),
        "err.create_ssh_session_failed" => t!("bridge.error.create_ssh_session_failed").to_string(),
        "err.session_not_found" => {
            t!("bridge.error.session_not_found", session = param("session")).to_string()
        }
        "err.new_window_failed" => t!("bridge.error.new_window_failed").to_string(),
        "err.create_panel_failed" => t!("bridge.error.create_panel_failed").to_string(),
        "err.method_required" => t!("bridge.error.method_required").to_string(),
        "err.unknown_method" => {
            t!("bridge.error.unknown_method", method = param("method")).to_string()
        }
        "bridge request timeout" | "bridge request timed out" => {
            t!("panel.bridge.timeout").to_string()
        }
        other => other.to_string(),
    }
}

fn localize_bridge_warning(code: &str, params: &serde_json::Value) -> String {
    let param = |name: &str| {
        params
            .get(name)
            .map(|v| match v {
                serde_json::Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    };
    match code {
        "warn.remote_control_disabled" => t!(
            "panel.bridge.remote_control_warning",
            error = param("error")
        )
        .to_string(),
        other => other.to_string(),
    }
}

/* ------------------------------------------------------------------ */
/* Data / UI state                                                     */
/* ------------------------------------------------------------------ */

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceFilter {
    All,
    Managed,
    External,
}

impl SourceFilter {
    fn label(self) -> String {
        match self {
            SourceFilter::All => t!("panel.source.all").to_string(),
            SourceFilter::Managed => t!("panel.source.managed").to_string(),
            SourceFilter::External => t!("panel.source.external").to_string(),
        }
    }
    fn next(self) -> Self {
        match self {
            SourceFilter::All => SourceFilter::Managed,
            SourceFilter::Managed => SourceFilter::External,
            SourceFilter::External => SourceFilter::All,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum GroupFilter {
    All,
    Group(String),
    Default,
}

impl GroupFilter {
    fn matches(&self, group: Option<&str>) -> bool {
        match self {
            GroupFilter::All => true,
            GroupFilter::Group(g) => group == Some(g.as_str()),
            GroupFilter::Default => group.is_none(),
        }
    }
}

#[derive(Debug, Clone)]
struct RowItem {
    id: String,
    alias: String,
    hostname: String,
    user: Option<String>,
    port: Option<u16>,
    group: Option<String>,
    tags: Vec<String>,
    notes: String,
    managed: bool,
    source_label: String,
    credentials: CredentialsState,
    target: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Btn {
    GroupCycle,
    SourceCycle,
    Search,
    SearchClear,
    New,
    Layout,
    Settings,
    Help,
    Close,
    FormSave,
    FormTest,
    FormCopyError,
    FormCancel,
    SettingsSave,
    SettingsReset,
    SettingsCancel,
    DeleteConfirm,
    DeleteCancel,
    GroupDeleteConfirm,
    HostKeyConfirm,
    HostKeyCancel,
    ConflictBack,
    ConflictRename,
    ConflictCopy,
    DirtyDiscard,
    DirtyCancel,
    MessageOk,
    HelpClose,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RowAction {
    Edit,
    Delete,
    Copy,
    Hide,
}

#[derive(Debug, Clone)]
enum HitAction {
    Row(usize),
    RowAction(usize, RowAction),
    Button(Btn),
    SelectField(usize),
    SelectOption(usize),
    GroupToggle(Option<String>),
    GroupRename(String),
    GroupDelete(String),
    GroupDeleteChoice(bool),
    /// Click on the trailing clear glyph of a form or settings input.
    ClearField(usize),
    OpenRepo,
}

#[derive(Debug, Default)]
struct ExternalImportSummary {
    imported: usize,
    hidden: usize,
    remaining: usize,
    failed: Vec<String>,
}

#[derive(Debug, Clone)]
struct Toast {
    message: String,
    level: ToastLevel,
    expires: Instant,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToastLevel {
    Info,
    Ok,
    Warn,
    Error,
}

#[derive(Debug, Clone)]
struct FormState {
    existing_id: Option<String>,
    alias: String,
    hostname: String,
    user: String,
    port: String,
    identity_file: String,
    proxy_jump: String,
    group: String,
    known_groups: Vec<String>,
    tags: String,
    notes: String,
    extra_options: String,
    password: String,
    passphrase: String,
    credentials_initial: CredentialsState,
    keyring_available: bool,
    focus: usize,
    error: Option<String>,
    testing: bool,
    test_result: Option<crate::ssh::TestResult>,
    initial_snapshot: String,
}

const F_ALIAS: usize = 0;
const F_HOSTNAME: usize = 1;
const F_USER: usize = 2;
const F_PORT: usize = 3;
const F_IDENTITY: usize = 4;
const F_PROXY: usize = 5;
const F_GROUP: usize = 6;
const F_TAGS: usize = 7;
const F_NOTES: usize = 8;
const F_EXTRA: usize = 9;
const F_PASSWORD: usize = 10;
const F_PASSPHRASE: usize = 11;
const FIELD_COUNT: usize = 12;
const GROUP_NEW_VALUE: &str = "\0__new_group__";
const BTN_SAVE: usize = 12;
const BTN_TEST: usize = 13;
const BTN_CANCEL: usize = 14;

/// Display order of the host form rows.
const FORM_ORDER: [usize; 11] = [
    F_ALIAS,
    F_HOSTNAME,
    F_PORT,
    F_USER,
    F_PASSWORD,
    F_IDENTITY,
    F_PASSPHRASE,
    F_GROUP,
    F_TAGS,
    F_EXTRA,
    F_NOTES,
];

/// Focus order: form rows first, then the action buttons.
const FORM_FOCUS_ITEMS: [usize; 14] = [
    F_ALIAS,
    F_HOSTNAME,
    F_PORT,
    F_USER,
    F_PASSWORD,
    F_IDENTITY,
    F_PASSPHRASE,
    F_GROUP,
    F_TAGS,
    F_EXTRA,
    F_NOTES,
    BTN_CANCEL,
    BTN_TEST,
    BTN_SAVE,
];

fn form_snapshot(f: &FormState) -> String {
    format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
        f.alias,
        f.hostname,
        f.user,
        f.port,
        f.identity_file,
        f.proxy_jump,
        f.group,
        f.tags,
        f.notes,
        f.extra_options,
        f.password.len(),
        f.passphrase.len(),
        f.existing_id.as_deref().unwrap_or("")
    )
}

impl FormState {
    fn new_blank(group: Option<String>, keyring_available: bool) -> Self {
        let mut f = Self {
            existing_id: None,
            alias: String::new(),
            hostname: String::new(),
            user: String::new(),
            port: "22".to_string(),
            identity_file: String::new(),
            proxy_jump: String::new(),
            group: group.unwrap_or_default(),
            known_groups: Vec::new(),
            tags: String::new(),
            notes: String::new(),
            extra_options: String::new(),
            password: String::new(),
            passphrase: String::new(),
            credentials_initial: CredentialsState::default(),
            keyring_available,
            focus: F_ALIAS,
            error: None,
            testing: false,
            test_result: None,
            initial_snapshot: String::new(),
        };
        f.initial_snapshot = form_snapshot(&f);
        f
    }

    fn from_host(host: &HostRecord, keyring_available: bool) -> Self {
        let mut f = Self {
            existing_id: Some(host.id.clone()),
            alias: host.alias.clone(),
            hostname: host.hostname.clone(),
            user: host.user.clone().unwrap_or_default(),
            port: host
                .port
                .map(|p| p.to_string())
                .unwrap_or_else(|| "22".to_string()),
            identity_file: host.identity_file.clone().unwrap_or_default(),
            proxy_jump: host.proxy_jump.clone().unwrap_or_default(),
            group: host.group.clone().unwrap_or_default(),
            known_groups: Vec::new(),
            tags: host.tags.join(";"),
            notes: host.notes.clone(),
            extra_options: host.extra_options.join("; "),
            password: String::new(),
            passphrase: String::new(),
            credentials_initial: host.credentials.clone(),
            keyring_available,
            focus: F_ALIAS,
            error: None,
            testing: false,
            test_result: None,
            initial_snapshot: String::new(),
        };
        f.initial_snapshot = form_snapshot(&f);
        f
    }

    fn is_dirty(&self) -> bool {
        form_snapshot(self) != self.initial_snapshot
    }

    fn field_label(idx: usize) -> String {
        match idx {
            F_ALIAS => t!("panel.form.alias").to_string(),
            F_HOSTNAME => t!("panel.form.hostname").to_string(),
            F_USER => t!("panel.form.user").to_string(),
            F_PORT => t!("panel.form.port").to_string(),
            F_IDENTITY => t!("panel.form.identity_file").to_string(),
            F_PROXY => t!("panel.form.proxy_jump").to_string(),
            F_GROUP => t!("panel.form.group").to_string(),
            F_TAGS => t!("panel.form.tags").to_string(),
            F_NOTES => t!("panel.form.notes").to_string(),
            F_EXTRA => t!("panel.form.extra_options").to_string(),
            F_PASSWORD => t!("panel.form.password").to_string(),
            F_PASSPHRASE => t!("panel.form.passphrase").to_string(),
            _ => String::new(),
        }
    }

    fn text_mut(&mut self, idx: usize) -> Option<&mut String> {
        match idx {
            F_ALIAS => Some(&mut self.alias),
            F_HOSTNAME => Some(&mut self.hostname),
            F_USER => Some(&mut self.user),
            F_PORT => Some(&mut self.port),
            F_IDENTITY => Some(&mut self.identity_file),
            F_PROXY => Some(&mut self.proxy_jump),
            F_GROUP => Some(&mut self.group),
            F_TAGS => Some(&mut self.tags),
            F_NOTES => Some(&mut self.notes),
            F_EXTRA => Some(&mut self.extra_options),
            F_PASSWORD => Some(&mut self.password),
            F_PASSPHRASE => Some(&mut self.passphrase),
            _ => None,
        }
    }

    fn text(&self, idx: usize) -> &str {
        match idx {
            F_ALIAS => &self.alias,
            F_HOSTNAME => &self.hostname,
            F_USER => &self.user,
            F_PORT => &self.port,
            F_IDENTITY => &self.identity_file,
            F_PROXY => &self.proxy_jump,
            F_GROUP => &self.group,
            F_TAGS => &self.tags,
            F_NOTES => &self.notes,
            F_EXTRA => &self.extra_options,
            F_PASSWORD => &self.password,
            F_PASSPHRASE => &self.passphrase,
            _ => "",
        }
    }
}

#[derive(Debug, Clone)]
struct SettingsState {
    panel_layout: String,
    panel_ratio: String,
    overlay_ratio: String,
    open_mode: String,
    auto_import_external: bool,
    jump_on_open: bool,
    confirm_delete: bool,
    show_key_hints: bool,
    language: String,
    reset_pending: bool,
    focus: usize,
    error: Option<String>,
}

const S_LAYOUT: usize = 0;
const S_RATIO: usize = 1;
const S_OVERLAY_RATIO: usize = 2;
const S_LANGUAGE: usize = 3;
const S_OPEN_MODE: usize = 4;
const S_AUTO_IMPORT: usize = 5;
const S_JUMP_ON_OPEN: usize = 6;
const S_CONFIRM_DELETE: usize = 7;
const S_HINTS: usize = 8;
const S_BTN_SAVE: usize = 9;
const S_BTN_RESET: usize = 10;
const S_BTN_CANCEL: usize = 11;

#[derive(Debug, Clone)]
enum Modal {
    Form(FormState),
    DeleteConfirm {
        host_id: String,
        alias: String,
        focus: usize,
    },
    Conflict {
        form: FormState,
        alias: String,
        focus: usize,
    },
    DirtyConfirm {
        form: FormState,
        focus: usize,
    },
    HostKeyConfirm {
        prompt: crate::ssh::HostKeyPrompt,
        form: FormState,
        focus: usize,
    },
    Message {
        title: String,
        message: String,
        focus: usize,
    },
    Error {
        title: String,
        message: String,
        back: Option<Box<Modal>>,
    },
    Settings(SettingsState),
    Help,
    GroupInput {
        form: Option<FormState>,
        rename_from: Option<String>,
        value: String,
        error: Option<String>,
    },
    GroupDeleteConfirm {
        group: String,
        count: usize,
        focus: usize,
        delete_hosts: bool,
    },
}

impl Modal {
    fn focus(&self) -> usize {
        match self {
            Modal::Form(f) => f.focus,
            Modal::DeleteConfirm { focus, .. } => *focus,
            Modal::Conflict { focus, .. } => *focus,
            Modal::DirtyConfirm { focus, .. } => *focus,
            Modal::HostKeyConfirm { focus, .. } => *focus,
            Modal::Message { focus, .. } => *focus,
            Modal::Error { .. } => 0,
            Modal::Settings(s) => s.focus,
            Modal::Help => 0,
            Modal::GroupInput { .. } => 0,
            Modal::GroupDeleteConfirm { focus, .. } => *focus,
        }
    }
}

#[derive(Debug, Clone)]
struct SelectState {
    field: usize,
    options: Vec<(String, String)>,
    current: usize,
    cursor: usize,
}

struct App {
    paths: Paths,
    settings: ResolvedSettings,
    keyring: KeyringStatus,
    include_active: bool,
    hosts_map: BTreeMap<String, HostRecord>,
    external_map: BTreeMap<String, ExternalHost>,
    hidden_external: BTreeSet<String>,
    manual_external_scan: bool,
    rows: Vec<RowItem>,
    groups: Vec<String>,
    group_filter: GroupFilter,
    collapsed_groups: BTreeSet<Option<String>>,
    source_filter: SourceFilter,
    search: String,
    search_mode: bool,
    search_cursor_visible: bool,
    selected: usize,
    list_scroll: usize,
    modal: Option<Modal>,
    select: Option<SelectState>,
    toast: Option<Toast>,
    hits: Vec<(Rect, HitAction)>,
    bridge: BridgeClient,
    label: String,
    client_started_at: Instant,
    mouse_pos: Option<(u16, u16)>,
    last_click: Option<(Instant, usize)>,
    test_rx: Option<Receiver<TestResult>>,
    help_scroll: u16,
    quit: bool,
}

impl App {
    fn icons(&self) -> &'static IconSet {
        &icons::UNICODE_TEXT
    }

    fn new(paths: Paths, socket: &str, label: &str) -> Self {
        let keyring = crate::platform::current().credentials().probe();
        let setup = settings::setup_patch_from_env();
        let settings = ResolvedSettings::load(&paths, setup).unwrap_or_else(|_| ResolvedSettings {
            setup: Default::default(),
            file: Default::default(),
            effective: Default::default(),
        });
        apply_panel_language(&settings.effective.language);
        let mut app = Self {
            paths,
            settings,
            keyring,
            include_active: false,
            hosts_map: BTreeMap::new(),
            external_map: BTreeMap::new(),
            hidden_external: BTreeSet::new(),
            manual_external_scan: false,
            rows: Vec::new(),
            groups: Vec::new(),
            group_filter: GroupFilter::All,
            collapsed_groups: BTreeSet::new(),
            source_filter: SourceFilter::All,
            search: String::new(),
            search_mode: false,
            search_cursor_visible: true,
            selected: 0,
            list_scroll: 0,
            modal: None,
            select: None,
            toast: None,
            hits: Vec::new(),
            bridge: BridgeClient::new(socket),
            label: label.to_string(),
            client_started_at: Instant::now(),
            mouse_pos: None,
            last_click: None,
            test_rx: None,
            help_scroll: 0,
            quit: false,
        };
        app.refresh_data(None);
        if app.settings.effective.auto_import_external || app.manual_external_scan {
            let summary = app.import_external_hosts();
            let persist_scanned = summary.remaining > 0;
            let _ = storage::save_external_state(&app.paths, &app.hidden_external, persist_scanned);
            app.manual_external_scan = persist_scanned;
            app.refresh_data(None);
        }
        // Check whether the bridge is alive; if not, keep the UI usable but short-lived.
        match app.bridge.call("ping", serde_json::json!({})) {
            Ok(_) => {}
            Err(e) => app.toast(
                ToastLevel::Warn,
                t!("panel.toast.bridge_not_ready_warning", error = e).to_string(),
            ),
        }
        app
    }

    fn refresh_settings(&mut self) -> Result<(), String> {
        let setup = settings::setup_patch_from_env();
        self.settings = ResolvedSettings::load(&self.paths, setup)?;
        Ok(())
    }

    fn refresh_data(&mut self, select_id: Option<&str>) {
        let prev_id = select_id
            .map(str::to_string)
            .or_else(|| self.selected_row().map(|r| r.id.clone()));
        let hosts_file = storage::load_hosts(&self.paths).unwrap_or_default();
        self.hosts_map = hosts_file.hosts;
        let _ = self.refresh_settings();
        let (hidden_external, external_scanned) =
            storage::load_external_state(&self.paths).unwrap_or_default();
        self.hidden_external = hidden_external;
        if external_scanned {
            self.manual_external_scan = true;
        }
        let mut external_map =
            if self.settings.effective.auto_import_external || self.manual_external_scan {
                crate::external::scan_external_hosts(&self.paths).hosts
            } else {
                BTreeMap::new()
            };
        external_map.retain(|alias, _| !self.hidden_external.contains(alias));
        self.external_map = external_map;
        self.include_active = crate::ssh_config::include_is_active(&self.paths);
        let mut groups: Vec<String> = hosts_file
            .groups
            .into_iter()
            .chain(self.hosts_map.values().filter_map(|h| h.group.clone()))
            .filter(|g| !g.trim().is_empty())
            .collect();
        groups.sort_by_key(|a| a.to_lowercase());
        groups.dedup();
        self.groups = groups;
        if let GroupFilter::Group(g) = &self.group_filter {
            if !self.groups.contains(g) {
                self.group_filter = GroupFilter::All;
            }
        }
        self.collapsed_groups.retain(|k| match k {
            Some(g) => self.groups.contains(g),
            None => true,
        });
        self.rebuild_rows(prev_id.as_deref());
    }

    fn import_external_hosts(&self) -> ExternalImportSummary {
        let scanned = crate::external::scan_external_hosts(&self.paths).hosts;
        let managed_aliases: BTreeSet<String> = storage::load_hosts(&self.paths)
            .map(|h| h.hosts.values().map(|r| r.alias.clone()).collect())
            .unwrap_or_default();
        let mut summary = ExternalImportSummary::default();
        let mut imported_aliases: BTreeSet<String> = BTreeSet::new();
        for (alias, ext) in &scanned {
            if self.hidden_external.contains(alias) {
                summary.hidden += 1;
                continue;
            }
            if managed_aliases.contains(alias) {
                continue;
            }
            match service::copy_external_to_managed(&self.paths, ext, None) {
                Ok(rec) => {
                    imported_aliases.insert(rec.alias);
                    summary.imported += 1;
                }
                Err(e) => summary.failed.push(format!("{alias}: {e}")),
            }
        }
        summary.remaining = scanned
            .keys()
            .filter(|alias| {
                !self.hidden_external.contains(*alias)
                    && !managed_aliases.contains(*alias)
                    && !imported_aliases.contains(*alias)
            })
            .count();
        summary
    }

    fn scan_external_now(&mut self) {
        let summary = self.import_external_hosts();
        let persist_scanned = summary.remaining > 0;
        if let Err(e) =
            storage::save_external_state(&self.paths, &self.hidden_external, persist_scanned)
        {
            self.toast(
                ToastLevel::Error,
                t!("panel.toast.external_hide_failed", error = e).to_string(),
            );
        }
        self.manual_external_scan = persist_scanned;
        self.refresh_data(None);
        if !summary.failed.is_empty() {
            self.toast(
                ToastLevel::Error,
                t!(
                    "panel.toast.import_external_failed",
                    count = summary.imported,
                    failed = summary.failed.join("; ")
                )
                .to_string(),
            );
        } else if summary.imported > 0 {
            if summary.hidden > 0 {
                self.toast(
                    ToastLevel::Ok,
                    t!(
                        "panel.toast.imported_external_hidden",
                        count = summary.imported,
                        hidden = summary.hidden
                    )
                    .to_string(),
                );
            } else {
                self.toast(
                    ToastLevel::Ok,
                    t!("panel.toast.imported_external", count = summary.imported).to_string(),
                );
            }
        } else if summary.hidden > 0 {
            self.toast(
                ToastLevel::Info,
                t!(
                    "panel.toast.scanned_external_hidden",
                    count = 0,
                    hidden = summary.hidden
                )
                .to_string(),
            );
        } else {
            self.toast(
                ToastLevel::Info,
                t!("panel.toast.scanned_external_none").to_string(),
            );
        }
    }

    fn build_all_rows(&self) -> Vec<RowItem> {
        let mut rows = Vec::new();
        for h in self.hosts_map.values() {
            let row = RowItem {
                id: h.id.clone(),
                alias: h.alias.clone(),
                hostname: h.hostname.clone(),
                user: h.user.clone(),
                port: h.port,
                group: h.group.clone().filter(|g| !g.trim().is_empty()),
                tags: h.tags.clone(),
                notes: h.notes.clone(),
                managed: true,
                source_label: "managed".into(),
                credentials: h.credentials.clone(),
                target: h.display_target(),
            };
            rows.push(row);
        }
        for h in self.external_map.values() {
            if self.hosts_map.values().any(|m| m.alias == h.alias) {
                continue;
            }
            rows.push(RowItem {
                id: format!("external:{}", h.alias),
                alias: h.alias.clone(),
                hostname: h.hostname_or_alias().to_string(),
                user: h.user.clone(),
                port: h.port,
                group: None,
                tags: Vec::new(),
                notes: String::new(),
                managed: false,
                source_label: h.source_file.clone(),
                credentials: CredentialsState::default(),
                target: h.display_target(),
            });
        }
        rows
    }

    fn matches_source_search(&self, row: &RowItem) -> bool {
        match self.source_filter {
            SourceFilter::All => {}
            SourceFilter::Managed if !row.managed => return false,
            SourceFilter::External if row.managed => return false,
            _ => {}
        }
        let q = self.search.trim().to_lowercase();
        if q.is_empty() {
            return true;
        }
        let group_label = row
            .group
            .clone()
            .unwrap_or_else(|| t!("panel.group.default").to_string());
        let hay = format!(
            "{} {} {} {} {} {}",
            row.alias,
            row.hostname,
            row.user.as_deref().unwrap_or(""),
            group_label,
            row.tags.join(" "),
            row.notes
        )
        .to_lowercase();
        hay.contains(&q)
    }

    fn matches_filters(&self, row: &RowItem) -> bool {
        self.group_filter.matches(row.group.as_deref()) && self.matches_source_search(row)
    }

    fn rebuild_rows(&mut self, select_id: Option<&str>) {
        let mut rows: Vec<RowItem> = self
            .build_all_rows()
            .into_iter()
            .filter(|r| self.matches_filters(r))
            .collect();
        rows.sort_by(|a, b| {
            let a_default = a.group.is_none();
            let b_default = b.group.is_none();
            let ag = a.group.as_deref().unwrap_or("").to_lowercase();
            let bg = b.group.as_deref().unwrap_or("").to_lowercase();
            a_default
                .cmp(&b_default)
                .then_with(|| ag.cmp(&bg))
                .then_with(|| a.alias.to_lowercase().cmp(&b.alias.to_lowercase()))
                .then_with(|| a.alias.cmp(&b.alias))
        });
        self.rows = rows;
        if let Some(id) = select_id {
            if let Some(idx) = self.rows.iter().position(|r| r.id == id) {
                self.selected = idx;
            } else if self.selected >= self.rows.len() {
                self.selected = self.rows.len().saturating_sub(1);
            }
        } else if self.selected >= self.rows.len() {
            self.selected = self.rows.len().saturating_sub(1);
        }
        if self.rows.is_empty() {
            self.selected = 0;
        }
        self.fix_selected_visible();
    }

    fn visible_empty_groups(&self) -> Vec<String> {
        let all_rows = self.build_all_rows();
        let q = self.search.trim().to_lowercase();
        self.groups
            .iter()
            .filter(|g| {
                !all_rows
                    .iter()
                    .any(|r| r.group.as_deref() == Some(g.as_str()))
            })
            .filter(|g| q.is_empty() || g.to_lowercase().contains(&q))
            .cloned()
            .collect()
    }

    fn show_group_headers(&self) -> bool {
        self.rows.iter().any(|r| r.group.is_some())
            || self.group_filter != GroupFilter::All
            || !self.visible_empty_groups().is_empty()
    }

    fn group_header_visible(&self, _group: &Option<String>) -> bool {
        self.show_group_headers()
    }

    fn row_hidden_by_collapse(&self, row: &RowItem) -> bool {
        self.group_header_visible(&row.group) && self.collapsed_groups.contains(&row.group)
    }

    fn fix_selected_visible(&mut self) {
        if self.rows.is_empty() {
            self.selected = 0;
            return;
        }
        if self.selected < self.rows.len()
            && !self.row_hidden_by_collapse(&self.rows[self.selected])
        {
            return;
        }
        let visible = self
            .rows
            .iter()
            .position(|r| !self.row_hidden_by_collapse(r));
        self.selected = visible.unwrap_or(self.rows.len());
    }

    fn selected_row(&self) -> Option<&RowItem> {
        self.rows.get(self.selected)
    }

    fn selected_row_cloned(&self) -> Option<RowItem> {
        self.rows.get(self.selected).cloned()
    }

    fn toast(&mut self, level: ToastLevel, message: impl Into<String>) {
        let secs = match level {
            ToastLevel::Info | ToastLevel::Ok => 4,
            ToastLevel::Warn | ToastLevel::Error => 8,
        };
        self.toast = Some(Toast {
            message: message.into(),
            level,
            expires: Instant::now() + Duration::from_secs(secs),
        });
    }

    fn move_selection(&mut self, delta: isize) {
        if self.rows.is_empty() || delta == 0 {
            return;
        }
        let len = self.rows.len() as isize;
        if self.selected >= self.rows.len() {
            let target = if delta > 0 {
                self.rows
                    .iter()
                    .position(|r| !self.row_hidden_by_collapse(r))
            } else {
                self.rows
                    .iter()
                    .rposition(|r| !self.row_hidden_by_collapse(r))
            };
            if let Some(idx) = target {
                self.selected = idx;
            }
            return;
        }
        let mut idx = self.selected as isize + delta;
        while idx >= 0 && idx < len {
            let i = idx as usize;
            if !self.row_hidden_by_collapse(&self.rows[i]) {
                self.selected = i;
                return;
            }
            idx += delta.signum();
        }
    }

    fn group_counts(&self) -> (Vec<(String, usize)>, usize) {
        let mut counts: BTreeMap<String, usize> = BTreeMap::new();
        let mut default_count = 0usize;
        for row in self.build_all_rows() {
            if !self.matches_source_search(&row) {
                continue;
            }
            match &row.group {
                Some(g) => *counts.entry(g.clone()).or_default() += 1,
                None => default_count += 1,
            }
        }
        (counts.into_iter().collect(), default_count)
    }

    fn apply_group_filter(&mut self, filter: GroupFilter) {
        match &filter {
            GroupFilter::Group(g) => {
                self.collapsed_groups.remove(&Some(g.clone()));
            }
            GroupFilter::Default => {
                self.collapsed_groups.remove(&None);
            }
            GroupFilter::All => {}
        }
        self.group_filter = filter;
        self.rebuild_rows(None);
        self.fix_selected_visible();
    }

    fn toggle_group_collapse(&mut self, key: Option<String>) {
        if !self.collapsed_groups.remove(&key) {
            self.collapsed_groups.insert(key);
        }
        self.fix_selected_visible();
    }

    fn toggle_selected_group_collapse(&mut self) {
        if let Some(row) = self.selected_row_cloned() {
            self.toggle_group_collapse(row.group);
        }
    }

    fn new_form(&self, group: Option<String>) -> FormState {
        let mut form = FormState::new_blank(group, self.keyring.available);
        form.known_groups = self.groups.clone();
        form
    }

    fn edit_form(&self, host: &HostRecord) -> FormState {
        let mut form = FormState::from_host(host, self.keyring.available);
        form.known_groups = self.groups.clone();
        form
    }

    fn cycle_source(&mut self) {
        self.source_filter = self.source_filter.next();
        self.rebuild_rows(None);
    }

    fn copy_selected_row(&mut self) {
        let Some(row) = self.selected_row_cloned() else {
            return;
        };
        if row.managed {
            self.duplicate_selected_managed();
        } else {
            self.copy_selected_external();
        }
    }

    fn duplicate_selected_managed(&mut self) {
        let Some(row) = self.selected_row_cloned() else {
            return;
        };
        let Some(host) = self.hosts_map.get(&row.id).cloned() else {
            return;
        };
        let alias = self.unique_copy_alias(&host.alias);
        let mut record = host;
        record.id = uuid::Uuid::new_v4().to_string();
        record.alias = alias.clone();
        record.credentials = CredentialsState::default();
        match service::create_host(&self.paths, &record) {
            Ok(saved) => {
                self.refresh_data(Some(&saved.id));
                self.toast(
                    ToastLevel::Ok,
                    t!("panel.toast.copy_host_done", alias = alias).to_string(),
                );
            }
            Err(e) => self.toast(
                ToastLevel::Error,
                t!("panel.toast.copy_host_failed", error = e).to_string(),
            ),
        }
    }

    fn unique_copy_alias(&self, base: &str) -> String {
        let taken: std::collections::BTreeSet<&str> = self
            .hosts_map
            .values()
            .map(|h| h.alias.as_str())
            .chain(self.external_map.keys().map(|k| k.as_str()))
            .collect();
        let mut n = 1usize;
        loop {
            let suffix = if n == 1 {
                "-copy".to_string()
            } else {
                format!("-copy-{n}")
            };
            let max_base = 128usize.saturating_sub(suffix.chars().count());
            let trimmed: String = base.chars().take(max_base).collect();
            let candidate = format!("{trimmed}{suffix}");
            if !taken.contains(candidate.as_str()) {
                return candidate;
            }
            n += 1;
        }
    }

    fn copy_selected_external(&mut self) {
        let Some(row) = self.selected_row_cloned() else {
            return;
        };
        if row.managed {
            return;
        }
        let Some(ext) = self.external_map.get(&row.alias).cloned() else {
            self.toast(
                ToastLevel::Error,
                t!("panel.toast.external_missing").to_string(),
            );
            return;
        };
        match service::copy_external_to_managed(&self.paths, &ext, None) {
            Ok(rec) => {
                self.refresh_data(Some(&rec.id));
                self.toast(
                    ToastLevel::Ok,
                    t!("panel.toast.copied_managed", alias = rec.alias).to_string(),
                );
            }
            Err(e) => self.toast(
                ToastLevel::Error,
                t!("panel.toast.copy_host_failed", error = e).to_string(),
            ),
        }
    }

    fn hide_selected_external(&mut self) {
        let Some(row) = self.selected_row_cloned() else {
            return;
        };
        if row.managed {
            return;
        }
        let mut hidden = self.hidden_external.clone();
        hidden.insert(row.alias.clone());
        match storage::save_external_state(&self.paths, &hidden, true) {
            Ok(()) => {
                self.refresh_data(None);
                self.toast(
                    ToastLevel::Ok,
                    t!("panel.toast.external_hidden", alias = row.alias).to_string(),
                );
            }
            Err(e) => self.toast(
                ToastLevel::Error,
                t!("panel.toast.external_hide_failed", error = e).to_string(),
            ),
        }
    }

    fn restore_hidden_external(&mut self) {
        if self.hidden_external.is_empty() {
            self.toast(
                ToastLevel::Info,
                t!("panel.toast.external_hidden_none").to_string(),
            );
            return;
        }
        let count = self.hidden_external.len();
        match storage::save_external_state(&self.paths, &BTreeSet::new(), true) {
            Ok(()) => {
                self.hidden_external = BTreeSet::new();
                let summary = self.import_external_hosts();
                let persist_scanned = summary.remaining > 0;
                let _ =
                    storage::save_external_state(&self.paths, &BTreeSet::new(), persist_scanned);
                self.manual_external_scan = persist_scanned;
                self.refresh_data(None);
                self.toast(
                    ToastLevel::Ok,
                    t!("panel.toast.external_restored", count = count).to_string(),
                );
            }
            Err(e) => self.toast(
                ToastLevel::Error,
                t!("panel.toast.external_restore_failed", error = e).to_string(),
            ),
        }
    }

    fn open_form_for_selected(&mut self) {
        let Some(row) = self.selected_row_cloned() else {
            return;
        };
        if !row.managed {
            self.toast(
                ToastLevel::Warn,
                t!("panel.toast.external_readonly_copy").to_string(),
            );
            return;
        }
        match service::get_host(&self.paths, &row.id) {
            Ok(Some(host)) => {
                self.modal = Some(Modal::Form(self.edit_form(&host)));
            }
            Ok(None) => self.toast(
                ToastLevel::Error,
                t!("panel.toast.host_missing").to_string(),
            ),
            Err(e) => self.toast(ToastLevel::Error, e),
        }
    }

    fn request_delete(&mut self) {
        let Some(row) = self.selected_row_cloned() else {
            return;
        };
        if !row.managed {
            self.toast(
                ToastLevel::Warn,
                t!("panel.toast.external_readonly_delete").to_string(),
            );
            return;
        }
        if self.settings.effective.confirm_delete {
            self.modal = Some(Modal::DeleteConfirm {
                host_id: row.id,
                alias: row.alias,
                focus: 0,
            });
        } else {
            delete_confirmed(self, &row.id, &row.alias);
        }
    }

    fn connect_selected(&mut self) {
        let Some(row) = self.selected_row_cloned() else {
            return;
        };
        if row.managed && !self.include_active {
            self.toast(
                ToastLevel::Warn,
                t!("panel.toast.include_inactive").to_string(),
            );
            return;
        }
        let host_id = row.id.clone();
        let alias = row.alias.clone();
        let mut env = serde_json::Map::new();
        if row.managed {
            if let Ok(Some(record)) = service::get_host(&self.paths, &host_id) {
                let has_saved =
                    record.credentials.password_saved || record.credentials.passphrase_saved;
                if has_saved && self.keyring.available {
                    if ssh::ensure_askpass_ready(&self.paths).is_ok() {
                        for (k, v) in ssh::connection_askpass_env(&self.paths, &record) {
                            env.insert(k, serde_json::Value::String(v));
                        }
                    }
                }
            }
        }
        let params = serde_json::json!({
            "host_id": host_id,
            "alias": alias,
            "env": env,
            "open_mode": self.settings.effective.open_mode,
            "jump_on_open": self.settings.effective.jump_on_open,
        });
        match self.bridge.call("open_host", params) {
            Ok(v) => {
                let session_id = v
                    .get("session_id")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let window_id = v
                    .get("window_id")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let warning = if let Some(code) = v.get("warning_code").and_then(|x| x.as_str()) {
                    let params = v
                        .get("warning_params")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null);
                    localize_bridge_warning(code, &params)
                } else {
                    v.get("warning")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string()
                };
                let jumped = v.get("jumped").and_then(|x| x.as_bool()).unwrap_or(true);
                self.refresh_data(Some(&host_id));
                if warning.is_empty() {
                    if jumped {
                        self.toast(
                            ToastLevel::Ok,
                            t!("panel.toast.opened", alias = alias).to_string(),
                        );
                    } else {
                        self.toast(
                            ToastLevel::Ok,
                            t!("panel.toast.opened_background", alias = alias).to_string(),
                        );
                    }
                } else {
                    self.modal = Some(Modal::Message {
                        title: t!("panel.toast.open_warning_title").to_string(),
                        message: t!(
                            "panel.toast.open_warning_message",
                            alias = alias,
                            session = session_id,
                            window = window_id,
                            warning = warning
                        )
                        .to_string(),
                        focus: 0,
                    });
                }
            }
            Err(e) => self.toast(
                ToastLevel::Error,
                t!("panel.toast.connect_failed", error = e).to_string(),
            ),
        }
    }

    fn switch_layout_toggle(&mut self) {
        let old_layout = self.settings.effective.panel_layout.clone();
        let new_layout = if old_layout == "sidecar" {
            "overlay"
        } else {
            "sidecar"
        }
        .to_string();
        let ratio = self.settings.effective.panel_ratio;
        let overlay_ratio = self.settings.effective.overlay_ratio;
        let patch = SettingsPatch {
            panel_layout: Some(new_layout.clone()),
            panel_ratio: None,
            overlay_ratio: None,
            open_mode: None,
            auto_import_external: None,
            jump_on_open: None,
            confirm_delete: None,
            show_key_hints: None,
            language: None,
        };
        if let Err(e) = service::save_settings(&self.paths, &patch) {
            self.toast(
                ToastLevel::Error,
                t!("panel.toast.layout_save_failed", error = e).to_string(),
            );
            return;
        }
        let params = serde_json::json!({
            "layout": new_layout,
            "ratio": ratio,
            "overlay_ratio": overlay_ratio
        });
        match self.bridge.call("switch_layout", params) {
            Ok(_) => {
                self.quit = true;
            }
            Err(e) => {
                // Restore previous layout setting if the bridge could not recreate the panel.
                let restore = SettingsPatch {
                    panel_layout: Some(old_layout),
                    panel_ratio: None,
                    overlay_ratio: None,
                    open_mode: None,
                    auto_import_external: None,
                    jump_on_open: None,
                    confirm_delete: None,
                    show_key_hints: None,
                    language: None,
                };
                let _ = service::save_settings(&self.paths, &restore);
                let _ = self.refresh_settings();
                self.toast(
                    ToastLevel::Error,
                    t!("panel.toast.layout_switch_failed", error = e).to_string(),
                );
            }
        }
    }

    fn request_close(&mut self) {
        let _ = self.bridge.call("close_panel", serde_json::json!({}));
        self.quit = true;
    }
}

/* ------------------------------------------------------------------ */
/* Form / settings submit                                              */
/* ------------------------------------------------------------------ */

/// Masked display for a saved-or-typed credential field.
///
/// Typed input is masked by its character count; an untouched field with a
/// saved credential shows a fixed six-star placeholder so its length never
/// leaks. Returns `(display, is_placeholder)`.
fn secret_display_value(typed: &str, saved: bool) -> (String, bool) {
    if !typed.is_empty() {
        ("*".repeat(typed.chars().count()), false)
    } else if saved {
        ("******".to_string(), true)
    } else {
        (String::new(), false)
    }
}

fn parse_extra_options(raw: &str) -> Vec<String> {
    raw.split(|c| c == ';' || c == '\n')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn parse_tags(raw: &str) -> Vec<String> {
    raw.split(|c| matches!(c, ';' | '；' | ',' | '，' | '\n'))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect()
}

fn form_to_record(app: &App, form: &FormState) -> Result<HostRecord, String> {
    let hostname = form.hostname.trim().to_string();
    let alias_raw = form.alias.trim();
    // Alias is optional: fall back to the hostname when left empty.
    if alias_raw.is_empty() {
        validation::validate_hostname(&hostname)?;
    }
    let alias = if alias_raw.is_empty() {
        hostname.clone()
    } else {
        alias_raw.to_string()
    };
    let user_raw = form.user.trim();
    if user_raw.is_empty() {
        return Err(t!("validation.user_empty").to_string());
    }
    validation::validate_user(user_raw)?;
    let port_raw = form.port.trim();
    if port_raw.is_empty() {
        return Err(t!("validation.port_empty").to_string());
    }
    let port = {
        let p: u16 = port_raw
            .parse()
            .map_err(|_| t!("panel.error.invalid_port").to_string())?;
        validation::validate_port(p)?;
        Some(p)
    };
    let existing = form
        .existing_id
        .as_deref()
        .and_then(|id| app.hosts_map.get(id))
        .cloned();
    let mut record = HostRecord {
        id: form.existing_id.clone().unwrap_or_default(),
        alias,
        hostname,
        user: Some(user_raw.to_string()),
        port,
        identity_file: Some(form.identity_file.trim().to_string()).filter(|s| !s.is_empty()),
        proxy_jump: Some(form.proxy_jump.trim().to_string()).filter(|s| !s.is_empty()),
        extra_options: parse_extra_options(&form.extra_options),
        group: Some(form.group.trim().to_string()).filter(|s| !s.is_empty()),
        tags: parse_tags(&form.tags),
        notes: form.notes.trim().to_string(),
        credentials: existing
            .as_ref()
            .map(|h| h.credentials.clone())
            .unwrap_or_default(),
    };
    records_fix_id(&mut record, &form.existing_id);
    validation::validate_host(&record)?;
    Ok(record)
}

fn records_fix_id(record: &mut HostRecord, existing_id: &Option<String>) {
    if let Some(id) = existing_id {
        record.id = id.clone();
    } else {
        record.id = String::new();
    }
}

fn submit_form(app: &mut App, mut form: FormState) -> Option<Modal> {
    form.error = None;
    let record = match form_to_record(app, &form) {
        Ok(r) => r,
        Err(e) => {
            form.error = Some(e);
            return Some(Modal::Form(form));
        }
    };
    let wants_secret = !form.password.is_empty() || !form.passphrase.is_empty();
    if wants_secret && !form.keyring_available {
        return Some(error_modal(
            error_title(),
            t!("panel.toast.keyring_unsupported").to_string(),
            Some(Modal::Form(form)),
        ));
    }
    let is_create = form.existing_id.is_none();
    let saved = if is_create {
        service::create_host(&app.paths, &record)
    } else {
        service::update_host(&app.paths, &record)
    };
    let saved = match saved {
        Ok(h) => h,
        Err(SaveError::AliasConflictManaged(a)) | Err(SaveError::AliasConflictExternal(a)) => {
            return Some(Modal::Conflict {
                form,
                alias: a,
                focus: 0,
            });
        }
        Err(e) => {
            return Some(error_modal(
                error_title(),
                e.to_string(),
                Some(Modal::Form(form)),
            ));
        }
    };
    let host_id = saved.id.clone();
    let alias = saved.alias.clone();
    let mut secret_error: Option<String> = None;
    if !form.password.is_empty() {
        if let Err(e) = service::set_host_secret(
            &app.paths,
            &host_id,
            &CredentialKind::Password,
            &form.password,
        ) {
            secret_error = Some(t!("panel.toast.password_save_failed", error = e).to_string());
        }
    }
    if !form.passphrase.is_empty() {
        if let Err(e) = service::set_host_secret(
            &app.paths,
            &host_id,
            &CredentialKind::Passphrase,
            &form.passphrase,
        ) {
            secret_error = Some(t!("panel.toast.passphrase_save_failed", error = e).to_string());
        }
    }
    app.refresh_data(Some(&host_id));
    if let Some(e) = secret_error {
        return Some(error_modal(
            t!("panel.toast.credentials_failed_title").to_string(),
            e,
            None,
        ));
    }
    app.toast(
        ToastLevel::Ok,
        t!("panel.toast.saved", alias = alias).to_string(),
    );
    None
}

fn start_test_connection(app: &mut App, form: &mut FormState) -> Option<Modal> {
    if app.test_rx.is_some() {
        return None;
    }
    form.error = None;
    let record = match form_to_record(app, form) {
        Ok(r) => r,
        Err(e) => {
            form.error = Some(e);
            return Some(Modal::Form(form.clone()));
        }
    };
    form.test_result = None;
    let secrets = ssh::TestSecrets {
        password: if form.password.is_empty() {
            None
        } else {
            Some(form.password.clone())
        },
        passphrase: if form.passphrase.is_empty() {
            None
        } else {
            Some(form.passphrase.clone())
        },
        clear_password: false,
        clear_passphrase: false,
    };
    let paths = app.paths.clone();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result =
            ssh::test_connection_with_secrets(&paths, &record, Duration::from_secs(10), &secrets);
        let _ = tx.send(result);
    });
    app.test_rx = Some(rx);
    form.testing = true;
    None
}

fn save_settings_modal(app: &mut App, state: &SettingsState) -> Option<Modal> {
    let ratio: f64 = match state.panel_ratio.trim().parse() {
        Ok(r) => r,
        Err(_) => {
            let msg = t!("panel.error.ratio_range", min = "0.05", max = "0.90").to_string();
            return Some(error_modal(
                error_title(),
                msg,
                Some(Modal::Settings(state.clone())),
            ));
        }
    };
    let overlay_ratio: f64 = match state.overlay_ratio.trim().parse() {
        Ok(r) => r,
        Err(_) => {
            let msg = t!(
                "panel.error.overlay_ratio_range",
                min = "0.05",
                max = "0.90"
            )
            .to_string();
            return Some(error_modal(
                error_title(),
                msg,
                Some(Modal::Settings(state.clone())),
            ));
        }
    };
    let was_reset = state.reset_pending;
    let old_layout = app.settings.effective.panel_layout.clone();
    let old_ratio = app.settings.effective.panel_ratio;
    let old_overlay_ratio = app.settings.effective.overlay_ratio;
    if was_reset {
        if let Err(e) = service::reset_settings(&app.paths) {
            return Some(error_modal(
                error_title(),
                e,
                Some(Modal::Settings(state.clone())),
            ));
        }
        if let Err(e) = app.refresh_settings() {
            return Some(error_modal(
                error_title(),
                e,
                Some(Modal::Settings(state.clone())),
            ));
        }
    }
    let eff = &app.settings.effective;
    let patch = SettingsPatch {
        panel_layout: (state.panel_layout != eff.panel_layout).then(|| state.panel_layout.clone()),
        panel_ratio: ((ratio - eff.panel_ratio).abs() > f64::EPSILON).then_some(ratio),
        overlay_ratio: ((overlay_ratio - eff.overlay_ratio).abs() > f64::EPSILON)
            .then_some(overlay_ratio),
        open_mode: (state.open_mode != eff.open_mode).then(|| state.open_mode.clone()),
        auto_import_external: (state.auto_import_external != eff.auto_import_external)
            .then_some(state.auto_import_external),
        jump_on_open: (state.jump_on_open != eff.jump_on_open).then_some(state.jump_on_open),
        confirm_delete: (state.confirm_delete != eff.confirm_delete)
            .then_some(state.confirm_delete),
        show_key_hints: (state.show_key_hints != eff.show_key_hints)
            .then_some(state.show_key_hints),
        language: (state.language != eff.language).then(|| state.language.clone()),
    };
    if let Err(e) = service::save_settings(&app.paths, &patch) {
        return Some(error_modal(
            error_title(),
            e,
            Some(Modal::Settings(state.clone())),
        ));
    }
    if let Err(e) = app.refresh_settings() {
        return Some(error_modal(
            error_title(),
            e,
            Some(Modal::Settings(state.clone())),
        ));
    }
    apply_panel_language(&app.settings.effective.language);
    if app.settings.effective.auto_import_external {
        let _ = app.import_external_hosts();
    }
    app.refresh_data(None);
    let new_layout = app.settings.effective.panel_layout.clone();
    let new_ratio = app.settings.effective.panel_ratio;
    let new_overlay_ratio = app.settings.effective.overlay_ratio;
    let pure_reset = was_reset && patch == SettingsPatch::default();
    let layout_changed = old_layout != new_layout
        || (new_layout == "sidecar" && (old_ratio - new_ratio).abs() > f64::EPSILON)
        || (new_layout == "overlay"
            && (old_overlay_ratio - new_overlay_ratio).abs() > f64::EPSILON);
    if layout_changed {
        match app.bridge.call(
            "switch_layout",
            serde_json::json!({
                "layout": new_layout,
                "ratio": new_ratio,
                "overlay_ratio": new_overlay_ratio
            }),
        ) {
            Ok(_) => {
                app.quit = true;
                None
            }
            Err(e) => {
                let key = if pure_reset {
                    "panel.toast.layout_reset_switch_failed"
                } else {
                    "panel.toast.layout_save_switch_failed"
                };
                Some(error_modal(
                    error_title(),
                    t!(key, error = e).to_string(),
                    Some(Modal::Settings(state.clone())),
                ))
            }
        }
    } else {
        let key = if pure_reset {
            "panel.toast.settings_reset"
        } else {
            "panel.toast.settings_saved"
        };
        app.toast(ToastLevel::Ok, t!(key).to_string());
        None
    }
}

fn stage_settings_reset(app: &mut App, state: &SettingsState) -> Option<Modal> {
    let mut base = EffectiveSettings::default();
    if let Err(e) = base.apply(&app.settings.setup) {
        return Some(error_modal(
            error_title(),
            e,
            Some(Modal::Settings(state.clone())),
        ));
    }
    let mut next = state.clone();
    next.panel_layout = base.panel_layout;
    next.panel_ratio = format!("{:.2}", base.panel_ratio);
    next.overlay_ratio = format!("{:.2}", base.overlay_ratio);
    next.open_mode = base.open_mode;
    next.auto_import_external = base.auto_import_external;
    next.jump_on_open = base.jump_on_open;
    next.confirm_delete = base.confirm_delete;
    next.show_key_hints = base.show_key_hints;
    next.language = base.language;
    next.reset_pending = true;
    next.error = None;
    Some(Modal::Settings(next))
}

/* ------------------------------------------------------------------ */
/* Terminal guard                                                      */
/* ------------------------------------------------------------------ */

struct TermGuard {
    active: bool,
}

impl TermGuard {
    fn enter() -> Result<Self, String> {
        enable_raw_mode().map_err(|e| t!("panel.error.raw_mode_failed", error = e).to_string())?;
        let mut guard = Self { active: true };
        let mut out = io::stdout();
        if let Err(e) = execute!(out, EnterAlternateScreen, EnableMouseCapture) {
            guard.restore();
            return Err(t!("panel.error.alternate_screen_failed", error = e).to_string());
        }
        Ok(guard)
    }
    fn restore(&mut self) {
        if self.active {
            self.active = false;
            let mut out = io::stdout();
            let _ = execute!(out, LeaveAlternateScreen, crossterm::cursor::Show);
            let _ = execute!(out, crossterm::event::DisableMouseCapture);
            let _ = disable_raw_mode();
        }
    }
}

impl Drop for TermGuard {
    fn drop(&mut self) {
        self.restore();
    }
}

/* ------------------------------------------------------------------ */
/* Drawing helpers                                                     */
/* ------------------------------------------------------------------ */

fn truncate_width(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max {
        return s.to_string();
    }
    let mut out = String::new();
    let mut width = 0usize;
    let target = max.saturating_sub(1);
    for ch in s.chars() {
        let w = UnicodeWidthStr::width(ch.to_string().as_str());
        if width + w > target {
            break;
        }
        out.push(ch);
        width += w;
    }
    out.push('…');
    out
}

/// Keep the tail of `s` visible within `max` columns, prefixing `…` when cut.
fn tail_truncate(s: &str, max: usize) -> String {
    if max == 0 {
        return String::new();
    }
    if UnicodeWidthStr::width(s) <= max {
        return s.to_string();
    }
    let target = max.saturating_sub(1);
    let mut tail: Vec<char> = Vec::new();
    let mut width = 0usize;
    for ch in s.chars().rev() {
        let w = UnicodeWidthStr::width(ch.to_string().as_str());
        if width + w > target {
            break;
        }
        tail.push(ch);
        width += w;
    }
    tail.reverse();
    let mut out = String::from("…");
    out.extend(tail);
    out
}

fn pad_display(s: &str, width: usize) -> String {
    if width == 0 {
        return String::new();
    }
    let mut out = truncate_width(s, width);
    let used = UnicodeWidthStr::width(out.as_str());
    out.push_str(&" ".repeat(width.saturating_sub(used)));
    out
}

fn wrap_width(text: &str, width: usize) -> Vec<String> {
    if width == 0 {
        return vec![String::new()];
    }
    let mut lines: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut cur_w = 0usize;
    let mut last_space: Option<usize> = None;
    for ch in text.chars() {
        let cw = UnicodeWidthChar::width(ch).unwrap_or(0);
        if cur_w + cw > width && !current.is_empty() {
            if let Some(pos) = last_space {
                let rest = current[pos..].trim_start().to_string();
                current.truncate(pos);
                lines.push(current.trim_end().to_string());
                current = rest;
                cur_w = UnicodeWidthStr::width(current.as_str());
                last_space = None;
            } else {
                lines.push(std::mem::take(&mut current));
                cur_w = 0;
                last_space = None;
            }
        }
        current.push(ch);
        cur_w += cw;
        if ch == ' ' {
            last_space = Some(current.len());
        }
    }
    if !current.trim_end().is_empty() || lines.is_empty() {
        lines.push(current.trim_end().to_string());
    }
    lines
}

/// Spans for an input box: `[ value▏ × ]`, truncated to fit `max_w` columns.
/// Long values keep their tail visible behind a leading ellipsis, and a
/// non-empty value gets a trailing clear glyph. Returns the spans plus the
/// column offset of that glyph relative to the box start.
fn input_spans(
    text: &str,
    max_w: usize,
    focused: bool,
    cursor_visible: bool,
    icons: &IconSet,
    placeholder: bool,
) -> (Vec<Span<'static>>, Option<usize>) {
    // Reserve the cursor cell whenever the field is focused so the closing
    // bracket stays put while the cursor blinks.
    let reserve_cursor = focused && max_w > 4;
    let clear_w = if focused && !text.is_empty() && max_w >= 10 {
        2
    } else {
        0
    };
    let text_max = max_w.saturating_sub(4 + usize::from(reserve_cursor) + clear_w);
    let shown = tail_truncate(text, text_max);
    let shown_w = UnicodeWidthStr::width(shown.as_str());
    let mut spans = vec![Span::styled("[ ", theme::border())];
    spans.push(Span::styled(
        shown,
        if placeholder {
            theme::muted()
        } else if focused {
            theme::form_focus()
        } else {
            theme::text()
        },
    ));
    if reserve_cursor {
        let cursor = if cursor_visible {
            icons.get(Icon::Cursor)
        } else {
            " "
        };
        spans.push(Span::styled(cursor, theme::accent()));
    }
    let clear_off = if clear_w > 0 {
        let off = 2 + shown_w + usize::from(reserve_cursor) + 1;
        spans.push(Span::styled(
            format!(" {}", icons.get(Icon::Close)),
            theme::secondary(),
        ));
        Some(off)
    } else {
        None
    };
    spans.push(Span::styled(" ]", theme::border()));
    (spans, clear_off)
}

fn spans_width(spans: &[Span<'_>]) -> usize {
    spans
        .iter()
        .map(|span| UnicodeWidthStr::width(span.content.as_ref()))
        .sum()
}

fn modal_input_focused(app: &App) -> bool {
    if app.select.is_some() {
        return false;
    }
    match &app.modal {
        Some(Modal::Settings(state)) => state.focus == S_RATIO || state.focus == S_OVERLAY_RATIO,
        Some(Modal::Form(form)) => form.focus < FIELD_COUNT,
        _ => false,
    }
}

fn truncate_multiline(s: &str, width: usize) -> String {
    s.lines()
        .map(|line| truncate_width(line, width))
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ButtonKind {
    Primary,
    Danger,
    Secondary,
}

fn button_kind(btn: Btn) -> ButtonKind {
    match btn {
        Btn::FormSave
        | Btn::SettingsSave
        | Btn::MessageOk
        | Btn::HostKeyConfirm
        | Btn::ConflictCopy => ButtonKind::Primary,
        Btn::SettingsReset | Btn::DeleteConfirm | Btn::DirtyDiscard => ButtonKind::Danger,
        Btn::GroupDeleteConfirm => ButtonKind::Primary,
        Btn::New => ButtonKind::Primary,
        _ => ButtonKind::Secondary,
    }
}

fn semantic_button_style(btn: Btn, focused: bool, disabled: bool) -> Style {
    if disabled {
        return theme::muted().add_modifier(Modifier::UNDERLINED);
    }
    let base = match button_kind(btn) {
        ButtonKind::Primary | ButtonKind::Danger | ButtonKind::Secondary => theme::accent(),
    };
    let base = base.add_modifier(Modifier::UNDERLINED);
    if focused {
        base.add_modifier(Modifier::BOLD)
    } else {
        base
    }
}

fn button_display_label(label: &str) -> String {
    label.to_string()
}

fn draw_button(
    f: &mut Frame,
    app: &mut App,
    x: u16,
    y: u16,
    max_x: u16,
    label: &str,
    btn: Btn,
    focused: bool,
    disabled: bool,
) -> u16 {
    if x >= max_x {
        return x;
    }
    let display = button_display_label(label);
    let label_w = UnicodeWidthStr::width(display.as_str()) as u16;
    let max_w = max_x.saturating_sub(x);
    let w = label_w.min(max_w);
    if w == 0 {
        return x;
    }
    let rect = Rect::new(x, y, w, 1);
    let shown = if w >= label_w {
        display
    } else {
        truncate_width(&display, w as usize)
    };
    f.render_widget(
        Paragraph::new(Line::from(Span::styled(
            shown,
            semantic_button_style(btn, focused, disabled),
        ))),
        rect,
    );
    if !disabled {
        app.hits.push((rect, HitAction::Button(btn)));
    }
    x + w + 1
}

fn buttons_row_width(buttons: &[(Btn, String, bool, bool)]) -> u16 {
    let mut total: u16 = 0;
    for (i, (_, label, _, _)) in buttons.iter().enumerate() {
        if i > 0 {
            total = total.saturating_add(1);
        }
        let display = button_display_label(label);
        total = total.saturating_add(UnicodeWidthStr::width(display.as_str()) as u16);
    }
    total
}

fn button_row_groups(width: u16, buttons: &[(Btn, String, bool, bool)]) -> Vec<(usize, usize)> {
    let mut groups: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    let mut x: u16 = 0;
    for (i, (_, label, _, _)) in buttons.iter().enumerate() {
        let need_w = UnicodeWidthStr::width(button_display_label(label).as_str()) as u16;
        if i > start && x + need_w > width {
            groups.push((start, i));
            start = i;
            x = 0;
        }
        x = x.saturating_add(need_w + 1);
    }
    if start < buttons.len() {
        groups.push((start, buttons.len()));
    }
    groups
}

fn last_button_row_width(width: u16, buttons: &[(Btn, String, bool, bool)]) -> u16 {
    let groups = button_row_groups(width, buttons);
    match groups.last() {
        Some((a, b)) => buttons_row_width(&buttons[*a..*b]),
        None => 0,
    }
}

/// Key-hint in a modal's bottom-left corner. Buttons sit right-aligned on
/// every row, so the left of the button row is free; draw a muted hint there
/// when at least 12 columns remain.
fn draw_modal_hint(f: &mut Frame, app: &App, inner: Rect, y: u16, row_w: u16, text: &str) {
    if !app.settings.effective.show_key_hints {
        return;
    }
    let free = inner.width.saturating_sub(row_w).saturating_sub(1);
    if free < 12 {
        return;
    }
    let shown = truncate_width(text, free as usize);
    f.render_widget(
        Paragraph::new(shown).style(theme::muted()),
        Rect::new(inner.x, y, free, 1),
    );
}

fn draw_button_flow(
    f: &mut Frame,
    app: &mut App,
    inner: Rect,
    y_start: u16,
    y_limit: u16,
    buttons: &[(Btn, String, bool, bool)],
) {
    let groups = button_row_groups(inner.width, buttons);
    for (row_idx, (a, b)) in groups.iter().enumerate() {
        let y = y_start + row_idx as u16;
        if y >= y_limit {
            break;
        }
        let row = &buttons[*a..*b];
        let row_w = buttons_row_width(row);
        let mut x = inner.x + inner.width.saturating_sub(row_w);
        for (btn, label, focused, disabled) in row {
            x = draw_button(
                f,
                app,
                x,
                y,
                inner.x + inner.width,
                label,
                *btn,
                *focused,
                *disabled,
            );
        }
    }
}

fn button_rows_needed(width: u16, buttons: &[(Btn, String, bool, bool)]) -> u16 {
    let mut rows: u16 = 1;
    let mut x: u16 = 0;
    for (_, label, _, _) in buttons {
        let display = button_display_label(label);
        let need_w = UnicodeWidthStr::width(display.as_str()) as u16;
        if x > 0 && x + need_w > width {
            rows += 1;
            x = 0;
        }
        x = x.saturating_add(need_w + 1);
    }
    rows
}

fn centered_rect_rows(percent_x: u16, rows: u16, r: Rect) -> Rect {
    let width = ((r.width as u32 * percent_x as u32) / 100)
        .max(20)
        .min(r.width as u32) as u16;
    let height = rows.max(3).min(r.height);
    Rect::new(
        r.x + r.width.saturating_sub(width) / 2,
        r.y + r.height.saturating_sub(height) / 2,
        width,
        height,
    )
}

fn centered_rect(percent_x: u16, percent_y: u16, r: Rect) -> Rect {
    let vertical = Layout::default()
        .direction(Direction::Vertical)
        .constraints([
            Constraint::Percentage((100 - percent_y) / 2),
            Constraint::Percentage(percent_y),
            Constraint::Percentage((100 - percent_y) / 2),
        ])
        .split(r);
    Layout::default()
        .direction(Direction::Horizontal)
        .constraints([
            Constraint::Percentage((100 - percent_x) / 2),
            Constraint::Percentage(percent_x),
            Constraint::Percentage((100 - percent_x) / 2),
        ])
        .split(vertical[1])[1]
}

fn row_action_label(action: RowAction, managed: bool, compact: bool, icons: &IconSet) -> String {
    if managed {
        if compact {
            return match action {
                RowAction::Edit => format!("{} ", icons.get(Icon::Edit)),
                RowAction::Copy => format!("{} ", icons.get(Icon::Copy)),
                RowAction::Delete => format!("{} ", icons.get(Icon::Delete)),
                RowAction::Hide => t!("panel.row.action_hide").to_string(),
            };
        }
        return match action {
            RowAction::Edit => {
                format!("{} {} ", icons.get(Icon::Edit), t!("panel.row.action_edit"))
            }
            RowAction::Copy => format!(
                "{} {} ",
                icons.get(Icon::Copy),
                t!("panel.row.action_duplicate")
            ),
            RowAction::Delete => format!(
                "{} {} ",
                icons.get(Icon::Delete),
                t!("panel.row.action_delete")
            ),
            RowAction::Hide => t!("panel.row.action_hide").to_string(),
        };
    }
    match action {
        RowAction::Edit => format!("{} ", t!("panel.row.action_edit")),
        RowAction::Delete => format!("{} ", t!("panel.row.action_delete")),
        RowAction::Copy => t!("panel.row.action_copy").to_string(),
        RowAction::Hide => t!("panel.row.action_hide").to_string(),
    }
}

fn row_actions(row: &RowItem) -> Vec<RowAction> {
    if row.managed {
        vec![RowAction::Edit, RowAction::Copy, RowAction::Delete]
    } else {
        vec![RowAction::Copy, RowAction::Hide]
    }
}

const ROW_TAG_MAX_WIDTH: usize = 14;

fn row_line(
    row: &RowItem,
    selected: bool,
    hovered: bool,
    width: usize,
    panel_width: u16,
    icons: &IconSet,
) -> (Line<'static>, Vec<(usize, usize, RowAction)>) {
    let actions = if selected || hovered {
        row_actions(row)
    } else {
        Vec::new()
    };
    let full_labels: Vec<String> = actions
        .iter()
        .map(|action| format!(" {}", row_action_label(*action, row.managed, false, icons)))
        .collect();
    let compact_labels: Vec<String> = actions
        .iter()
        .map(|action| format!(" {}", row_action_label(*action, row.managed, true, icons)))
        .collect();
    let full_width: usize = full_labels
        .iter()
        .map(|label| UnicodeWidthStr::width(label.as_str()))
        .sum();
    let compact_width: usize = compact_labels
        .iter()
        .map(|label| UnicodeWidthStr::width(label.as_str()))
        .sum();
    let header_labels = panel_width >= HEADER_LABEL_MIN_WIDTH;
    let header_icons = panel_width >= HEADER_CONTROL_MIN_WIDTH;
    let (labels, actions_width, show_actions) =
        if header_labels && !full_labels.is_empty() && width >= full_width + 4 {
            (full_labels, full_width, true)
        } else if header_icons && compact_width < full_width && width >= compact_width + 7 {
            (compact_labels, compact_width, true)
        } else {
            (Vec::new(), 0, false)
        };
    let left_width = if show_actions {
        width.saturating_sub(actions_width)
    } else {
        width
    };

    let mut spans: Vec<Span<'static>> = Vec::new();
    let mark = if selected {
        format!("{} ", icons.get(Icon::Selected))
    } else {
        "  ".to_string()
    };
    spans.push(Span::styled(
        mark.clone(),
        if selected {
            theme::accent()
        } else {
            theme::muted()
        },
    ));
    let mut used = UnicodeWidthStr::width(mark.as_str());

    let alias_style = if selected {
        theme::selected()
    } else if hovered {
        theme::hovered()
    } else {
        theme::text()
    };
    let alias_avail = left_width.saturating_sub(used);
    if alias_avail > 0 {
        let alias_full_w = UnicodeWidthStr::width(row.alias.as_str());
        if alias_full_w <= alias_avail {
            spans.push(Span::styled(row.alias.clone(), alias_style));
            used += alias_full_w;
            for tag in &row.tags {
                let inner = truncate_width(tag, ROW_TAG_MAX_WIDTH);
                let label_w = UnicodeWidthStr::width(inner.as_str()) + 1;
                let remaining = left_width.saturating_sub(used);
                if remaining < 1 + label_w {
                    break;
                }
                spans.push(Span::styled(" ", theme::muted()));
                spans.push(Span::styled("#", theme::muted()));
                spans.push(Span::styled(inner, theme::muted()));
                used += 1 + label_w;
            }
        } else {
            let alias = truncate_width(&row.alias, alias_avail);
            let alias_w = UnicodeWidthStr::width(alias.as_str());
            spans.push(Span::styled(alias, alias_style));
            used += alias_w;
        }
    }
    if left_width > used {
        spans.push(Span::raw(" ".repeat(left_width - used)));
    }

    let mut action_hits = Vec::new();
    if show_actions {
        let mut offset = left_width;
        for (action, label) in actions.iter().zip(labels.iter()) {
            let w = UnicodeWidthStr::width(label.as_str());
            action_hits.push((offset, w, *action));
            spans.push(Span::styled(label.clone(), theme::accent()));
            offset += w;
        }
    }
    (Line::from(spans), action_hits)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DetailStyle {
    Normal,
    Muted,
    Success,
    Error,
}

fn detail_lines(app: &App, row: &RowItem, width: usize) -> Vec<Line<'static>> {
    let mut connection: Vec<(String, String, DetailStyle)> = Vec::new();
    connection.push((
        t!("panel.detail.source").to_string(),
        if row.managed {
            t!("panel.detail.managed").to_string()
        } else {
            t!("panel.detail.external_readonly").to_string()
        },
        DetailStyle::Normal,
    ));
    if !row.managed {
        connection.push((
            t!("panel.detail.config_file").to_string(),
            row.source_label.clone(),
            DetailStyle::Normal,
        ));
    }
    connection.push((
        t!("panel.detail.hostname").to_string(),
        row.hostname.clone(),
        DetailStyle::Normal,
    ));
    connection.push((
        t!("panel.detail.user").to_string(),
        row.user
            .clone()
            .unwrap_or_else(|| t!("panel.detail.default_user").to_string()),
        DetailStyle::Normal,
    ));
    connection.push((
        t!("panel.detail.port").to_string(),
        row.port
            .map(|p| p.to_string())
            .unwrap_or_else(|| "22".into()),
        DetailStyle::Normal,
    ));
    if row.managed {
        if let Some(h) = app.hosts_map.get(&row.id) {
            connection.push((
                t!("panel.detail.identity_file").to_string(),
                h.identity_file.clone().unwrap_or_else(|| "—".into()),
                DetailStyle::Muted,
            ));
            if let Some(proxy) = h
                .proxy_jump
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                connection.push((
                    t!("panel.detail.proxy_jump").to_string(),
                    proxy.to_string(),
                    DetailStyle::Normal,
                ));
            }
            if !h.extra_options.is_empty() {
                connection.push((
                    t!("panel.detail.extra_options").to_string(),
                    h.extra_options.join("; "),
                    DetailStyle::Normal,
                ));
            }
        }
    }

    let org: Vec<(String, String, DetailStyle)> = vec![
        (
            t!("panel.detail.group").to_string(),
            row.group
                .clone()
                .unwrap_or_else(|| t!("panel.detail.ungrouped").to_string()),
            DetailStyle::Normal,
        ),
        (
            t!("panel.detail.tags").to_string(),
            if row.tags.is_empty() {
                "—".to_string()
            } else {
                row.tags
                    .iter()
                    .map(|tag| format!("#{tag}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            },
            if row.tags.is_empty() {
                DetailStyle::Muted
            } else {
                DetailStyle::Normal
            },
        ),
        (
            t!("panel.detail.notes").to_string(),
            {
                let notes = app
                    .hosts_map
                    .get(&row.id)
                    .map(|h| h.notes.clone())
                    .unwrap_or_default();
                if notes.is_empty() {
                    "—".to_string()
                } else {
                    notes
                }
            },
            DetailStyle::Normal,
        ),
    ];

    let mut credentials: Vec<(String, String, DetailStyle)> = Vec::new();
    if row.managed {
        credentials.push((
            t!("panel.detail.password").to_string(),
            if row.credentials.password_saved {
                t!("panel.detail.saved_in_keyring").to_string()
            } else {
                t!("panel.detail.not_saved").to_string()
            },
            if row.credentials.password_saved {
                DetailStyle::Success
            } else {
                DetailStyle::Muted
            },
        ));
        credentials.push((
            t!("panel.detail.passphrase").to_string(),
            if row.credentials.passphrase_saved {
                t!("panel.detail.saved_in_keyring").to_string()
            } else {
                t!("panel.detail.not_saved").to_string()
            },
            if row.credentials.passphrase_saved {
                DetailStyle::Success
            } else {
                DetailStyle::Muted
            },
        ));
        credentials.push((
            t!("panel.detail.keyring").to_string(),
            if app.keyring.available {
                t!("panel.detail.available").to_string()
            } else {
                t!("panel.detail.unavailable").to_string()
            },
            if app.keyring.available {
                DetailStyle::Success
            } else {
                DetailStyle::Error
            },
        ));
    }

    let label_w = connection
        .iter()
        .chain(org.iter())
        .chain(credentials.iter())
        .map(|(label, _, _)| UnicodeWidthStr::width(label.as_str()))
        .max()
        .unwrap_or(0);
    let icons = app.icons();
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(row.alias.clone(), theme::title())));
    lines.push(Line::from(Span::styled(row.target.clone(), theme::muted())));
    if width > 0 {
        lines.push(Line::from(Span::styled(
            icons.get(Icon::Separator).repeat(width),
            theme::border(),
        )));
    }
    lines.push(Line::from(""));

    let value_indent = label_w + 2;
    let stacked = width < value_indent + 12;
    for (label, value, style) in connection
        .into_iter()
        .chain(org.into_iter())
        .chain(credentials.into_iter())
    {
        let value_style = match style {
            DetailStyle::Normal => theme::text(),
            DetailStyle::Muted => theme::muted(),
            DetailStyle::Success => theme::success(),
            DetailStyle::Error => theme::error(),
        };
        if stacked {
            lines.push(Line::from(Span::styled(
                truncate_width(&label, width),
                theme::muted(),
            )));
            let wrap_w = width.saturating_sub(2).max(4);
            for part in wrap_width(&value, wrap_w) {
                lines.push(Line::from(vec![
                    Span::styled("  ", theme::text()),
                    Span::styled(part, value_style),
                ]));
            }
        } else {
            let pad = label_w.saturating_sub(UnicodeWidthStr::width(label.as_str()));
            let value_w = width.saturating_sub(value_indent).max(4);
            for (i, part) in wrap_width(&value, value_w).into_iter().enumerate() {
                if i == 0 {
                    lines.push(Line::from(vec![
                        Span::styled(format!("{label}{}  ", " ".repeat(pad)), theme::muted()),
                        Span::styled(part, value_style),
                    ]));
                } else {
                    lines.push(Line::from(vec![
                        Span::styled(" ".repeat(value_indent), theme::text()),
                        Span::styled(part, value_style),
                    ]));
                }
            }
        }
    }

    lines
}

fn draw_compact_text(
    f: &mut Frame,
    app: &mut App,
    x: u16,
    y: u16,
    max_x: u16,
    label: &str,
    style: Style,
    hit: Option<HitAction>,
) -> u16 {
    if x >= max_x {
        return x;
    }
    let w = (UnicodeWidthStr::width(label) as u16).min(max_x - x);
    if w == 0 {
        return x;
    }
    let rect = Rect::new(x, y, w, 1);
    let shown = truncate_width(label, w as usize);
    f.render_widget(Paragraph::new(shown).style(style), rect);
    if let Some(action) = hit {
        app.hits.push((rect, action));
    }
    x + w
}

fn draw_search_control(
    f: &mut Frame,
    app: &mut App,
    x: u16,
    y: u16,
    max_x: u16,
    show_label: bool,
) -> u16 {
    if x >= max_x {
        return x;
    }
    let width = max_x - x;
    let search_icon = app.icons().get(Icon::Search);
    if app.search_mode {
        if width < 8 {
            return draw_compact_text(
                f,
                app,
                x,
                y,
                max_x,
                &format!(" {search_icon} "),
                theme::accent(),
                Some(HitAction::Button(Btn::Search)),
            );
        }
        let right_border_x = x + width - 1;
        let inner_x = x + 1;
        let inner_right = right_border_x;
        let clear_w = if inner_right.saturating_sub(inner_x) >= 9 {
            3
        } else {
            0
        };
        let clear_x = inner_right.saturating_sub(clear_w);
        f.render_widget(
            Paragraph::new("[").style(theme::border()),
            Rect::new(x, y, 1, 1),
        );
        f.render_widget(
            Paragraph::new("]").style(theme::border()),
            Rect::new(right_border_x, y, 1, 1),
        );
        let prefix = format!(" {search_icon} ");
        let prefix_w = (UnicodeWidthStr::width(prefix.as_str()) as u16)
            .min(inner_right.saturating_sub(inner_x));
        f.render_widget(
            Paragraph::new(prefix).style(theme::accent()),
            Rect::new(inner_x, y, prefix_w, 1),
        );
        app.hits.push((
            Rect::new(x, y, clear_x.saturating_sub(x), 1),
            HitAction::Button(Btn::Search),
        ));
        if clear_w > 0 {
            let clear_rect = Rect::new(clear_x, y, clear_w, 1);
            f.render_widget(
                Paragraph::new(format!(" {} ", app.icons().get(Icon::Close)))
                    .style(theme::secondary()),
                clear_rect,
            );
            app.hits
                .push((clear_rect, HitAction::Button(Btn::SearchClear)));
        }
        let text_x = inner_x + prefix_w;
        let text_max = clear_x.saturating_sub(text_x) as usize;
        if text_max > 0 {
            let cursor = if app.search_cursor_visible {
                app.icons().get(Icon::Cursor)
            } else {
                " "
            };
            if app.search.is_empty() {
                let placeholder = t!("panel.main.search_placeholder").to_string();
                let shown = truncate_width(&placeholder, text_max.saturating_sub(1));
                let mut spans = vec![Span::styled(cursor, theme::accent())];
                if !shown.is_empty() {
                    spans.push(Span::styled(shown, theme::muted()));
                }
                f.render_widget(
                    Paragraph::new(Line::from(spans)),
                    Rect::new(text_x, y, text_max as u16, 1),
                );
            } else {
                let query_max = text_max.saturating_sub(1);
                let query = truncate_width(&app.search, query_max);
                let query_w = (UnicodeWidthStr::width(query.as_str()) as u16).min(query_max as u16);
                let mut spans = vec![Span::styled(query, theme::text())];
                if query_w < text_max as u16 {
                    let style = if app.search_cursor_visible {
                        theme::accent()
                    } else {
                        theme::text()
                    };
                    spans.push(Span::styled(cursor, style));
                }
                f.render_widget(
                    Paragraph::new(Line::from(spans)),
                    Rect::new(text_x, y, text_max as u16, 1),
                );
            }
        }
        return max_x;
    }
    if app.search.is_empty() {
        let text = if show_label {
            format!("{search_icon} {}  ", t!("panel.main.search_label"))
        } else {
            format!("{search_icon}  ")
        };
        let w = (UnicodeWidthStr::width(text.as_str()) as u16).min(max_x.saturating_sub(x));
        let hovered = app
            .mouse_pos
            .is_some_and(|(c, r)| r == y && c >= x && c < x.saturating_add(w));
        let style = if hovered {
            theme::accent()
        } else {
            theme::secondary()
        };
        return draw_compact_text(
            f,
            app,
            x,
            y,
            max_x,
            &text,
            style,
            Some(HitAction::Button(Btn::Search)),
        );
    }
    let clear_w = 3u16.min(max_x - x);
    let text_max = max_x.saturating_sub(x + clear_w);
    let chip = format!("{search_icon} {} ", app.search);
    let shown = truncate_width(&chip, text_max as usize);
    let w = (UnicodeWidthStr::width(shown.as_str()) as u16).min(text_max);
    if w > 0 {
        let rect = Rect::new(x, y, w, 1);
        f.render_widget(Paragraph::new(shown).style(theme::active_filter()), rect);
        app.hits.push((rect, HitAction::Button(Btn::Search)));
    }
    let cx = x + w;
    if clear_w > 0 {
        let rect = Rect::new(cx, y, clear_w, 1);
        f.render_widget(
            Paragraph::new(format!(" {} ", app.icons().get(Icon::Close))).style(theme::secondary()),
            rect,
        );
        app.hits.push((rect, HitAction::Button(Btn::SearchClear)));
    }
    cx + clear_w
}

fn draw_bottom_bar(f: &mut Frame, app: &mut App, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let icons = app.icons();
    let help_text = format!(" {} ", icons.get(Icon::Help));
    let help_w = (UnicodeWidthStr::width(help_text.as_str()) as u16).min(area.width);
    let mut hint_w = area.width;
    if help_w > 0 {
        let help_x = area.x + area.width - help_w;
        let rect = Rect::new(help_x, area.y, help_w, 1);
        f.render_widget(Paragraph::new(help_text).style(theme::accent()), rect);
        app.hits.push((rect, HitAction::Button(Btn::Help)));
        hint_w = hint_w.saturating_sub(help_w + 1);
    }
    if !app.settings.effective.show_key_hints {
        return;
    }
    let base_hint = t!("panel.main.bottom_hint").to_string();
    let hint = hovered_header_hint(app).unwrap_or(base_hint);
    if hint_w > 0 {
        let shown = truncate_width(&hint, hint_w as usize);
        f.render_widget(
            Paragraph::new(shown).style(theme::muted()),
            Rect::new(area.x, area.y, hint_w, 1),
        );
    }
}

const MODAL_WIDTH_PERCENT: u16 = 66;
const HEADER_LABEL_MIN_WIDTH: u16 = 72;
const HEADER_CONTROL_MIN_WIDTH: u16 = 18;
const HELP_WHEEL_STEP: u16 = 3;

fn panel_layout_icon(app: &App) -> Icon {
    if app.settings.effective.panel_layout == "sidecar" {
        Icon::Layout
    } else {
        Icon::LayoutOverlay
    }
}

fn hovered_header_hint(app: &App) -> Option<String> {
    let (col, row) = app.mouse_pos?;
    match hit_at(app, col, row)? {
        HitAction::Button(btn) => match btn {
            Btn::New => Some(t!("panel.main.hover_new").to_string()),
            Btn::Layout => Some(t!("panel.main.hover_layout").to_string()),
            Btn::Settings => Some(t!("panel.main.hover_settings").to_string()),
            Btn::Search => Some(t!("panel.main.hover_search").to_string()),
            Btn::Close => Some(t!("panel.main.hover_close").to_string()),
            Btn::Help => Some(t!("panel.main.hover_help").to_string()),
            _ => None,
        },
        _ => None,
    }
}

fn rect_hovered(app: &App, rect: Rect) -> bool {
    app.mouse_pos.is_some_and(|(c, r)| {
        c >= rect.x && c < rect.x + rect.width && r >= rect.y && r < rect.y + rect.height
    })
}

fn draw_main(f: &mut Frame, app: &mut App, area: Rect) {
    app.hits.clear();
    let layout = app.settings.effective.panel_layout.clone();
    let is_sidecar = layout == "sidecar";
    let layout_icon = panel_layout_icon(app);
    let inner = area;
    if inner.width == 0 || inner.height == 0 {
        return;
    }
    let warning = if !app.include_active {
        Some(t!("panel.main.include_warning").to_string())
    } else if !app.keyring.available {
        Some(t!("panel.main.keyring_warning").to_string())
    } else {
        None
    };
    let show_filters =
        app.group_filter != GroupFilter::All || app.source_filter != SourceFilter::All;
    let top_h = if show_filters {
        2u16.min(inner.height)
    } else {
        1u16.min(inner.height)
    };
    let toast_active = app
        .toast
        .as_ref()
        .is_some_and(|toast| Instant::now() < toast.expires);
    let extra_rows = u16::from(warning.is_some()) + u16::from(toast_active);
    // 1 hint row + 1 blank gap row keeping the content clear of the bottom hint.
    let bottom_h = (2 + extra_rows).min(inner.height.saturating_sub(top_h));
    let right_x = inner.x + inner.width;

    // Row 1: labeled left actions, left search, and close on the right.
    if top_h > 0 {
        let y = inner.y;
        let show_labels = !app.search_mode && inner.width >= HEADER_LABEL_MIN_WIDTH;
        let icons = app.icons();
        let right_limit = right_x;

        let mut left_x = inner.x.saturating_add(1).min(right_limit);
        if inner.width >= HEADER_CONTROL_MIN_WIDTH && !app.search_mode {
            let text = if show_labels {
                format!("{} {}  ", icons.get(Icon::New), t!("panel.main.new"))
            } else {
                format!("{}  ", icons.get(Icon::New))
            };
            let w = UnicodeWidthStr::width(text.as_str()) as u16;
            if left_x.saturating_add(w) <= right_limit {
                let rect = Rect::new(left_x, y, w, 1);
                let style = if rect_hovered(app, rect) {
                    theme::accent()
                } else {
                    theme::text()
                };
                f.render_widget(Paragraph::new(text).style(style), rect);
                app.hits.push((rect, HitAction::Button(Btn::New)));
                left_x = left_x.saturating_add(w);
            }
        }
        let layout_text = if show_labels {
            format!("{} {}  ", icons.get(layout_icon), t!("panel.main.layout"))
        } else {
            format!("{}  ", icons.get(layout_icon))
        };
        let layout_w = UnicodeWidthStr::width(layout_text.as_str()) as u16;
        let settings_text = if show_labels {
            format!(
                "{} {}  ",
                icons.get(Icon::Settings),
                t!("panel.main.settings")
            )
        } else {
            format!("{}  ", icons.get(Icon::Settings))
        };
        let settings_w = UnicodeWidthStr::width(settings_text.as_str()) as u16;
        if inner.width >= HEADER_CONTROL_MIN_WIDTH && app.search_mode {
            draw_search_control(f, app, left_x, y, right_limit, show_labels);
        } else {
            let mut after = left_x;
            if inner.width >= HEADER_CONTROL_MIN_WIDTH
                && after.saturating_add(layout_w) <= right_limit
            {
                let rect = Rect::new(after, y, layout_w, 1);
                let style = if rect_hovered(app, rect) {
                    theme::accent()
                } else {
                    theme::secondary()
                };
                f.render_widget(Paragraph::new(layout_text).style(style), rect);
                app.hits.push((rect, HitAction::Button(Btn::Layout)));
                after = after.saturating_add(layout_w);
            }
            if inner.width >= HEADER_CONTROL_MIN_WIDTH
                && after.saturating_add(settings_w) <= right_limit
            {
                let rect = Rect::new(after, y, settings_w, 1);
                let style = if rect_hovered(app, rect) {
                    theme::accent()
                } else {
                    theme::secondary()
                };
                f.render_widget(Paragraph::new(settings_text).style(style), rect);
                app.hits.push((rect, HitAction::Button(Btn::Settings)));
                after = after.saturating_add(settings_w);
            }
            draw_search_control(f, app, after, y, right_limit, show_labels);
        }
    }

    // Row 2: compact group/source filters, shown only when a filter is active.
    if top_h > 1 {
        let y = inner.y + 1;
        let mut x = inner.x;
        let mut has_filter = false;
        if app.group_filter != GroupFilter::All {
            let group_label = match &app.group_filter {
                GroupFilter::Group(g) => g.clone(),
                GroupFilter::Default => t!("panel.group.default").to_string(),
                GroupFilter::All => String::new(),
            };
            let label = format!(
                "{}: {}",
                t!("panel.detail.group"),
                truncate_width(&group_label, 16)
            );
            x = draw_compact_text(
                f,
                app,
                x,
                y,
                right_x,
                &label,
                theme::active_filter(),
                Some(HitAction::Button(Btn::GroupCycle)),
            );
            has_filter = true;
        }
        if app.source_filter != SourceFilter::All {
            if has_filter {
                x = draw_compact_text(f, app, x, y, right_x, " · ", theme::muted(), None);
            }
            let label = format!(
                "{}: {}",
                t!("panel.detail.source"),
                app.source_filter.label()
            );
            draw_compact_text(
                f,
                app,
                x,
                y,
                right_x,
                &label,
                theme::active_filter(),
                Some(HitAction::Button(Btn::SourceCycle)),
            );
        }
    }

    let content_top = inner.y + top_h;
    let bottom_y = inner.y + inner.height - bottom_h;
    if bottom_y > content_top {
        let raw = Rect::new(inner.x, content_top, inner.width, bottom_y - content_top);
        let pad_x: u16 = 2;
        let pad_top: u16 = 1;
        let content = if raw.width > pad_x * 2 && raw.height > pad_top + 1 {
            Rect::new(
                raw.x + pad_x,
                raw.y + pad_top,
                raw.width - pad_x * 2,
                raw.height - pad_top,
            )
        } else {
            raw
        };
        if is_sidecar || inner.width < 64 {
            let scrollbar_x = inner.x + inner.width.saturating_sub(1);
            draw_list(f, app, content, inner.width, Some(scrollbar_x));
        } else {
            let detail_w = ((content.width as u32 * 40 / 100) as u16)
                .clamp(30, 38)
                .min(content.width.saturating_sub(24));
            let list_w = content.width.saturating_sub(detail_w + 1);
            let chunks = Layout::default()
                .direction(Direction::Horizontal)
                .constraints([
                    Constraint::Length(list_w),
                    Constraint::Length(1),
                    Constraint::Length(detail_w),
                ])
                .split(content);
            let list_rect = Rect::new(
                chunks[0].x,
                chunks[0].y,
                chunks[0].width.saturating_sub(2),
                chunks[0].height,
            );
            let scrollbar_x = chunks[0].x + chunks[0].width.saturating_sub(1);
            draw_list(f, app, list_rect, inner.width, Some(scrollbar_x));
            let sep = Block::default()
                .borders(Borders::LEFT)
                .border_style(theme::border());
            f.render_widget(sep, chunks[1]);
            draw_detail(f, app, chunks[2]);
        }
    }

    let bottom_bar_y = inner.y + inner.height - 1;
    let mut extra_y = bottom_y;
    if let Some(warning) = warning {
        if extra_y < bottom_bar_y {
            let shown = truncate_width(&warning, inner.width as usize);
            f.render_widget(
                Paragraph::new(shown).style(theme::secondary()),
                Rect::new(inner.x, extra_y, inner.width, 1),
            );
            extra_y = extra_y.saturating_add(1);
        }
    }
    if toast_active && extra_y < bottom_bar_y {
        draw_toast(f, app, Rect::new(inner.x, extra_y, inner.width, 1));
    }
    draw_bottom_bar(f, app, Rect::new(inner.x, bottom_bar_y, inner.width, 1));
}

enum ListEntry {
    Header {
        key: Option<String>,
        label: String,
        count: usize,
        collapsed: bool,
    },
    Row(usize),
}

fn build_list_entries(app: &App) -> Vec<ListEntry> {
    let mut counts: BTreeMap<Option<String>, usize> = BTreeMap::new();
    for row in &app.rows {
        *counts.entry(row.group.clone()).or_default() += 1;
    }
    let mut entries = Vec::new();
    let mut last_group: Option<Option<String>> = None;
    for (idx, row) in app.rows.iter().enumerate() {
        let is_new_group = last_group.as_ref() != Some(&row.group);
        let header_visible = app.group_header_visible(&row.group);
        if header_visible && is_new_group {
            entries.push(ListEntry::Header {
                key: row.group.clone(),
                label: row
                    .group
                    .clone()
                    .unwrap_or_else(|| t!("panel.group.default").to_string()),
                count: *counts.get(&row.group).unwrap_or(&0),
                collapsed: app.collapsed_groups.contains(&row.group),
            });
            last_group = Some(row.group.clone());
        }
        if !(header_visible && app.collapsed_groups.contains(&row.group)) {
            entries.push(ListEntry::Row(idx));
        }
    }
    let mut empty_groups = app.visible_empty_groups();
    empty_groups.sort_by_key(|g| g.to_lowercase());
    for group in empty_groups {
        let insert_at = entries
            .iter()
            .position(|entry| match entry {
                ListEntry::Header { key: Some(key), .. } => {
                    key.to_lowercase() > group.to_lowercase()
                }
                _ => false,
            })
            .unwrap_or(entries.len());
        entries.insert(
            insert_at,
            ListEntry::Header {
                key: Some(group.clone()),
                label: group.clone(),
                count: 0,
                collapsed: app.collapsed_groups.contains(&Some(group)),
            },
        );
    }
    entries
}

fn draw_list(f: &mut Frame, app: &mut App, area: Rect, panel_width: u16, scrollbar_x: Option<u16>) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let entries = build_list_entries(app);
    if entries.is_empty() {
        let msg = if app.search.is_empty()
            && app.group_filter == GroupFilter::All
            && app.source_filter == SourceFilter::All
        {
            t!("panel.list.empty").to_string()
        } else {
            t!("panel.list.no_match").to_string()
        };
        let p = Paragraph::new(msg)
            .style(theme::secondary())
            .wrap(Wrap { trim: false });
        f.render_widget(p, area);
        return;
    }
    let height = area.height as usize;
    let selected_line = entries
        .iter()
        .position(|entry| matches!(entry, ListEntry::Row(idx) if *idx == app.selected));
    if let Some(sel) = selected_line {
        let anchor = if sel > 0 && matches!(entries.get(sel - 1), Some(ListEntry::Header { .. })) {
            sel - 1
        } else {
            sel
        };
        if anchor < app.list_scroll {
            app.list_scroll = anchor;
        }
        if sel >= app.list_scroll + height {
            app.list_scroll = sel + 1 - height;
        }
    }
    if app.list_scroll + height > entries.len() {
        app.list_scroll = entries.len().saturating_sub(height);
    }
    let show_scrollbar = entries.len() > height && area.height > 0;
    let list_width = area.width;
    let width = list_width as usize;
    let icons = app.icons();
    for i in 0..height {
        let line_idx = app.list_scroll + i;
        let Some(entry) = entries.get(line_idx) else {
            break;
        };
        let rect = Rect::new(area.x, area.y + i as u16, list_width, 1);
        match entry {
            ListEntry::Header {
                key,
                label,
                count,
                collapsed,
            } => {
                let arrow = if *collapsed {
                    icons.get(Icon::CollapsedRight)
                } else {
                    icons.get(Icon::Expand)
                };
                let hovered = rect_hovered(app, rect);
                let show_ops = hovered && key.is_some() && width >= 20;
                let count_text = count.to_string();
                let count_w = UnicodeWidthStr::width(count_text.as_str());
                let right_block = if show_ops { 5 } else { 1 + count_w };
                let label_max = width.saturating_sub(3 + 1 + right_block);
                let label_text = truncate_width(label, label_max.max(1));
                let label_w = UnicodeWidthStr::width(label_text.as_str());
                let line_w = width.saturating_sub(3 + label_w + right_block);
                let mut spans = vec![
                    Span::styled(format!("{arrow} "), theme::accent()),
                    Span::styled(
                        label_text,
                        if hovered {
                            theme::hovered()
                        } else {
                            theme::secondary()
                        },
                    ),
                ];
                if line_w > 0 {
                    spans.push(Span::styled(" ".to_string(), theme::muted()));
                    spans.push(Span::styled(
                        icons.get(Icon::Separator).repeat(line_w),
                        theme::muted(),
                    ));
                }
                if show_ops {
                    spans.push(Span::styled("  ".to_string(), theme::muted()));
                    spans.push(Span::styled(
                        icons.get(Icon::Edit).to_string(),
                        theme::accent(),
                    ));
                    spans.push(Span::styled(" ".to_string(), theme::muted()));
                    spans.push(Span::styled(
                        icons.get(Icon::Delete).to_string(),
                        theme::accent(),
                    ));
                    let ops_x = rect.x + rect.width.saturating_sub(3);
                    app.hits.push((
                        Rect::new(ops_x, rect.y, 1, 1),
                        HitAction::GroupRename(key.clone().unwrap_or_default()),
                    ));
                    app.hits.push((
                        Rect::new(ops_x + 2, rect.y, 1, 1),
                        HitAction::GroupDelete(key.clone().unwrap_or_default()),
                    ));
                } else if line_w > 0 {
                    spans.push(Span::styled(" ".to_string(), theme::muted()));
                    spans.push(Span::styled(count_text, theme::secondary()));
                } else {
                    spans.push(Span::styled(format!(" {count_text}"), theme::secondary()));
                }
                let line = Line::from(spans);
                f.render_widget(Paragraph::new(Text::from(vec![line])), rect);
                app.hits.push((rect, HitAction::GroupToggle(key.clone())));
            }
            ListEntry::Row(idx) => {
                let idx = *idx;
                let row = app.rows[idx].clone();
                let selected = idx == app.selected;
                let indent = if app.group_header_visible(&row.group) {
                    2u16
                } else {
                    0u16
                };
                let row_rect = Rect::new(
                    rect.x.saturating_add(indent),
                    rect.y,
                    rect.width.saturating_sub(indent),
                    rect.height,
                );
                let row_width = row_rect.width as usize;
                let hovered = rect_hovered(app, row_rect);
                let (line, action_hits) =
                    row_line(&row, selected, hovered, row_width, panel_width, icons);
                f.render_widget(Paragraph::new(Text::from(vec![line])), row_rect);
                for (offset, len, action) in action_hits {
                    let ax = row_rect.x.saturating_add(offset as u16);
                    let aw = (len as u16)
                        .min(row_rect.x.saturating_add(row_rect.width).saturating_sub(ax));
                    if aw > 0 {
                        app.hits.push((
                            Rect::new(ax, row_rect.y, aw, 1),
                            HitAction::RowAction(idx, action),
                        ));
                    }
                }
                app.hits.push((row_rect, HitAction::Row(idx)));
            }
        }
    }
    if show_scrollbar {
        let x = scrollbar_x.unwrap_or(area.x + area.width.saturating_sub(1));
        let max_scroll = entries.len().saturating_sub(height);
        let mut state = ScrollbarState::new(max_scroll + 1)
            .position(app.list_scroll)
            .viewport_content_length(height);
        let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
            .begin_symbol(Some("↑"))
            .end_symbol(Some("↓"))
            .track_symbol(Some("│"))
            .thumb_symbol("█")
            .style(theme::muted())
            .thumb_style(theme::accent());
        f.render_stateful_widget(scrollbar, Rect::new(x, area.y, 1, area.height), &mut state);
    }
}

fn draw_detail(f: &mut Frame, app: &mut App, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let inner = if area.width > 4 {
        Rect::new(area.x + 2, area.y, area.width - 4, area.height)
    } else {
        area
    };
    let Some(row) = app.selected_row_cloned() else {
        f.render_widget(
            Paragraph::new(t!("panel.detail.empty").to_string()).style(theme::muted()),
            inner,
        );
        return;
    };
    let lines = detail_lines(app, &row, inner.width as usize);
    let p = Paragraph::new(Text::from(lines)).wrap(Wrap { trim: false });
    f.render_widget(p, inner);
}

fn draw_toast(f: &mut Frame, app: &App, inner: Rect) {
    let Some(toast) = &app.toast else { return };
    if Instant::now() >= toast.expires {
        return;
    }
    if inner.height == 0 {
        return;
    }
    let msg = truncate_width(&format!(" {} ", toast.message), inner.width as usize);
    let rect = Rect::new(inner.x, inner.y, inner.width, 1);
    f.render_widget(Paragraph::new(msg).style(theme::toast(toast.level)), rect);
}

fn modal_block(title: &str, area: Rect) -> (Block<'static>, Rect) {
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::border())
        .title(Span::styled(format!(" {title} "), theme::title()))
        .title_alignment(Alignment::Center);
    let inner = block.inner(area);
    // Keep one blank column between the borders and modal content.
    let pad_x: u16 = if inner.width > 2 { 1 } else { 0 };
    let inner = Rect::new(
        inner.x + pad_x,
        inner.y,
        inner.width.saturating_sub(pad_x * 2),
        inner.height,
    );
    (block, inner)
}

fn select_bool_options() -> Vec<(String, String)> {
    vec![
        ("off".to_string(), t!("panel.settings.off").to_string()),
        ("on".to_string(), t!("panel.settings.on").to_string()),
    ]
}

fn settings_select_options(
    state: &SettingsState,
    field: usize,
) -> Option<(Vec<(String, String)>, usize)> {
    match field {
        S_LAYOUT => {
            let options = vec![
                (
                    "sidecar".to_string(),
                    t!("panel.settings.layout_sidecar").to_string(),
                ),
                (
                    "overlay".to_string(),
                    t!("panel.settings.layout_overlay").to_string(),
                ),
            ];
            let current = options
                .iter()
                .position(|(v, _)| v == &state.panel_layout)
                .unwrap_or(0);
            Some((options, current))
        }
        S_OPEN_MODE => {
            let options = vec![
                (
                    "tab".to_string(),
                    t!("panel.settings.open_mode_tab").to_string(),
                ),
                (
                    "session".to_string(),
                    t!("panel.settings.open_mode_session").to_string(),
                ),
            ];
            let current = options
                .iter()
                .position(|(v, _)| v == &state.open_mode)
                .unwrap_or(0);
            Some((options, current))
        }
        S_AUTO_IMPORT => Some((
            select_bool_options(),
            if state.auto_import_external { 1 } else { 0 },
        )),
        S_JUMP_ON_OPEN => Some((
            select_bool_options(),
            if state.jump_on_open { 1 } else { 0 },
        )),
        S_CONFIRM_DELETE => Some((
            select_bool_options(),
            if state.confirm_delete { 1 } else { 0 },
        )),
        S_HINTS => Some((
            select_bool_options(),
            if state.show_key_hints { 1 } else { 0 },
        )),
        S_LANGUAGE => {
            let options = vec![
                (
                    "auto".to_string(),
                    t!("panel.settings.language_auto").to_string(),
                ),
                (
                    "zh-CN".to_string(),
                    t!("panel.settings.language_zh_cn").to_string(),
                ),
                (
                    "en-US".to_string(),
                    t!("panel.settings.language_en_us").to_string(),
                ),
            ];
            let current = options
                .iter()
                .position(|(v, _)| v == &state.language)
                .unwrap_or(0);
            Some((options, current))
        }
        _ => None,
    }
}

fn settings_select_value_label(state: &SettingsState, field: usize) -> Option<String> {
    let (options, current) = settings_select_options(state, field)?;
    options.get(current).map(|(_, label)| label.clone())
}

fn settings_apply_select(state: &mut SettingsState, field: usize, value: &str) {
    match field {
        S_LAYOUT => {
            state.panel_layout = value.to_string();
            settings_fix_focus(state);
        }
        S_OPEN_MODE => {
            state.open_mode = value.to_string();
            settings_fix_focus(state);
        }
        S_AUTO_IMPORT => state.auto_import_external = value == "on",
        S_JUMP_ON_OPEN => state.jump_on_open = value == "on",
        S_CONFIRM_DELETE => state.confirm_delete = value == "on",
        S_HINTS => state.show_key_hints = value == "on",
        S_LANGUAGE => state.language = value.to_string(),
        _ => {}
    }
}

fn form_select_options(form: &FormState, field: usize) -> Option<(Vec<(String, String)>, usize)> {
    if field != F_GROUP {
        return None;
    }
    let mut options = vec![(String::new(), t!("panel.group.default").to_string())];
    let mut names = form.known_groups.clone();
    let current_group = form.group.trim().to_string();
    if !current_group.is_empty() {
        names.push(current_group.clone());
    }
    names.sort_by_key(|a| a.to_lowercase());
    names.dedup();
    for name in names {
        options.push((name.clone(), name));
    }
    options.push((
        GROUP_NEW_VALUE.to_string(),
        t!("panel.group.new_option").to_string(),
    ));
    let current = options
        .iter()
        .position(|(value, _)| value == &current_group)
        .unwrap_or(0);
    Some((options, current))
}

fn form_apply_select(form: &mut FormState, field: usize, value: &str) {
    if field == F_GROUP && value != GROUP_NEW_VALUE {
        form.group = value.to_string();
    }
}

fn open_settings_select(state: &SettingsState, field: usize) -> Option<SelectState> {
    let (options, current) = settings_select_options(state, field)?;
    Some(SelectState {
        field,
        options,
        current,
        cursor: current,
    })
}

fn open_form_select(form: &FormState, field: usize) -> Option<SelectState> {
    let (options, current) = form_select_options(form, field)?;
    Some(SelectState {
        field,
        options,
        current,
        cursor: current,
    })
}

fn draw_select_box(
    f: &mut Frame,
    app: &mut App,
    x: u16,
    y: u16,
    max_x: u16,
    label: &str,
    field: usize,
    open: bool,
) -> Rect {
    let text = format!("[ {label} {} ]", app.icons().get(Icon::Expand));
    let max_w = max_x.saturating_sub(x);
    let w = (UnicodeWidthStr::width(text.as_str()) as u16).min(max_w);
    let rect = Rect::new(x, y, w, 1);
    if w == 0 {
        return rect;
    }
    let style = if open {
        theme::form_focus()
    } else {
        theme::text()
    };
    f.render_widget(
        Paragraph::new(truncate_width(&text, w as usize)).style(style),
        rect,
    );
    app.hits.push((rect, HitAction::SelectField(field)));
    rect
}

fn draw_select_dropdown(
    f: &mut Frame,
    app: &mut App,
    bounds: Rect,
    anchor: Rect,
    select: &SelectState,
) {
    if select.options.is_empty() {
        return;
    }
    let label_w = select
        .options
        .iter()
        .map(|(_, label)| UnicodeWidthStr::width(label.as_str()))
        .max()
        .unwrap_or(0) as u16;
    let w = (label_w + 5).min(bounds.width);
    if w < 5 {
        return;
    }
    let need_h = select.options.len() as u16 + 2;
    let bottom = bounds.y + bounds.height;
    let mut y = anchor.y + anchor.height;
    if bottom.saturating_sub(y) < need_h && anchor.y > bounds.y {
        y = anchor.y.saturating_sub(need_h).max(bounds.y);
    }
    let h = need_h.min(bottom.saturating_sub(y));
    if h < 3 {
        return;
    }
    let x = anchor.x.min(bounds.x + bounds.width - w).max(bounds.x);
    let rect = Rect::new(x, y, w, h);
    f.render_widget(Clear, rect);
    let block = Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::border());
    let list = block.inner(rect);
    f.render_widget(block, rect);
    for (i, (value, label)) in select.options.iter().enumerate().take(list.height as usize) {
        let row = Rect::new(list.x, list.y + i as u16, list.width, 1);
        let marker = if select.field == F_GROUP && value == GROUP_NEW_VALUE {
            "+"
        } else if i == select.current {
            app.icons().get(Icon::HostActive)
        } else {
            " "
        };
        let text = format!("{marker} {label}");
        let style = if i == select.cursor {
            theme::form_focus()
        } else {
            theme::text()
        };
        f.render_widget(
            Paragraph::new(truncate_width(&text, list.width as usize)).style(style),
            row,
        );
        // Option rows are drawn on top of everything else, so their hit targets
        // must take priority over underlying fields/buttons.
        app.hits.insert(0, (row, HitAction::SelectOption(i)));
    }
}

fn draw_modal(f: &mut Frame, app: &mut App, full_area: Rect) {
    app.hits.clear();
    let Some(modal) = app.modal.clone() else {
        return;
    };
    match modal {
        Modal::Help => draw_help_modal(f, app, full_area),
        Modal::Message { title, message, .. } => {
            draw_message_modal(f, app, full_area, &title, &message)
        }
        Modal::Error { title, message, .. } => {
            draw_error_modal(f, app, full_area, &title, &message)
        }
        Modal::DeleteConfirm { alias, focus, .. } => draw_confirm_modal(
            f,
            app,
            full_area,
            &t!("panel.modal.delete_title"),
            &t!("panel.modal.delete_message", alias = alias),
            &[
                (t!("panel.modal.delete_cancel").as_ref(), Btn::DeleteCancel),
                (
                    t!("panel.modal.delete_confirm").as_ref(),
                    Btn::DeleteConfirm,
                ),
            ],
            focus,
        ),
        Modal::Conflict { alias, focus, .. } => draw_confirm_modal(
            f,
            app,
            full_area,
            &t!("panel.modal.conflict_title"),
            &t!("panel.modal.conflict_message", alias = alias),
            &[
                (
                    t!("panel.modal.conflict_cancel").as_ref(),
                    Btn::ConflictBack,
                ),
                (
                    t!("panel.modal.conflict_rename").as_ref(),
                    Btn::ConflictRename,
                ),
                (t!("panel.modal.conflict_copy").as_ref(), Btn::ConflictCopy),
            ],
            focus,
        ),
        Modal::DirtyConfirm { focus, .. } => draw_confirm_modal(
            f,
            app,
            full_area,
            &t!("panel.modal.dirty_title"),
            &t!("panel.modal.dirty_message"),
            &[
                (t!("panel.modal.dirty_cancel").as_ref(), Btn::DirtyCancel),
                (t!("panel.modal.dirty_discard").as_ref(), Btn::DirtyDiscard),
            ],
            focus,
        ),
        Modal::Form(form) => draw_form_modal(f, app, full_area, &form),
        Modal::HostKeyConfirm { prompt, focus, .. } => {
            draw_host_key_confirm(f, app, full_area, &prompt, focus)
        }
        Modal::Settings(state) => draw_settings_modal(f, app, full_area, &state),
        Modal::GroupInput {
            rename_from,
            value,
            error,
            ..
        } => draw_group_input(
            f,
            app,
            full_area,
            rename_from.as_deref(),
            &value,
            error.as_deref(),
        ),
        Modal::GroupDeleteConfirm {
            group,
            count,
            focus,
            delete_hosts,
        } => draw_group_delete_modal(f, app, full_area, &group, count, focus, delete_hosts),
    }
}

fn draw_group_input(
    f: &mut Frame,
    app: &mut App,
    full_area: Rect,
    rename_from: Option<&str>,
    value: &str,
    error: Option<&str>,
) {
    let rows = if error.is_some() { 7 } else { 5 };
    let area = centered_rect_rows(MODAL_WIDTH_PERCENT, rows, full_area);
    f.render_widget(Clear, area);
    let title = if rename_from.is_some() {
        t!("panel.group.rename_title").to_string()
    } else {
        t!("panel.group.new_title").to_string()
    };
    let (block, inner) = modal_block(&title, area);
    f.render_widget(block, area);
    if inner.height < 3 || inner.width < 20 {
        return;
    }
    let label_w = if inner.width >= 64 {
        18usize
    } else if inner.width >= 44 {
        14usize
    } else {
        10usize.min((inner.width as usize).saturating_sub(4).max(4))
    };
    let box_w = (inner.width as usize).saturating_sub(3 + label_w).max(4);
    let mut spans = vec![
        Span::styled(
            format!("{} ", app.icons().get(Icon::Selected)),
            theme::active_filter(),
        ),
        Span::styled(
            format!("{} ", pad_display(t!("panel.group.name").as_ref(), label_w)),
            theme::secondary(),
        ),
    ];
    let (box_spans, clear_off) = input_spans(
        value,
        box_w,
        true,
        app.search_cursor_visible,
        app.icons(),
        false,
    );
    let box_x = inner.x + spans_width(&spans) as u16;
    spans.extend(box_spans);
    f.render_widget(
        Paragraph::new(Line::from(spans)),
        Rect::new(inner.x, inner.y, inner.width, 1),
    );
    if let Some(off) = clear_off {
        if box_x as usize + off + 1 < inner.x as usize + inner.width as usize {
            app.hits.push((
                Rect::new(box_x + off as u16, inner.y, 2, 1),
                HitAction::ClearField(usize::MAX),
            ));
        }
    }
    if let Some(err) = error {
        if inner.height >= 4 {
            f.render_widget(
                Paragraph::new(truncate_width(err, inner.width as usize)).style(theme::error()),
                Rect::new(inner.x, inner.y + 2, inner.width, 1),
            );
        }
    }
    let y = inner.y + inner.height - 1;
    let buttons = [
        (
            Btn::FormCancel,
            t!("panel.modal.form_cancel").to_string(),
            false,
            false,
        ),
        (
            Btn::FormSave,
            t!("panel.modal.form_save").to_string(),
            true,
            false,
        ),
    ];
    draw_button_flow(f, app, inner, y, inner.y + inner.height, &buttons);
    draw_modal_hint(
        f,
        app,
        inner,
        y,
        last_button_row_width(inner.width, &buttons),
        &t!("panel.group.input_hint"),
    );
}

fn draw_group_delete_modal(
    f: &mut Frame,
    app: &mut App,
    full_area: Rect,
    group: &str,
    count: usize,
    focus: usize,
    delete_hosts: bool,
) {
    let message = if count == 0 {
        t!("panel.group.delete_confirm_empty", group = group).to_string()
    } else {
        t!(
            "panel.group.delete_choice_message",
            group = group,
            count = count
        )
        .to_string()
    };
    let width = modal_width(MODAL_WIDTH_PERCENT, full_area);
    let text_w = width.saturating_sub(4).max(4) as usize;
    let inner_w = width.saturating_sub(4);
    let msg_lines = wrapped_line_count(&message, text_w);
    let move_label = t!("panel.group.delete_choice_move").to_string();
    let delete_label = t!("panel.group.delete_choice_delete_hosts").to_string();
    let move_marker = if delete_hosts { "○" } else { "●" };
    let delete_marker = if delete_hosts { "●" } else { "○" };
    let move_text = format!("{move_marker} {move_label}");
    let delete_text = format!("{delete_marker} {delete_label}");
    let move_w = UnicodeWidthStr::width(move_text.as_str()) as u16;
    let delete_w = UnicodeWidthStr::width(delete_text.as_str()) as u16;
    let horizontal = move_w + 3 + delete_w <= inner_w;
    let choice_rows = if count == 0 {
        0u16
    } else if horizontal {
        1u16
    } else {
        2u16
    };
    let buttons: Vec<(Btn, String, bool, bool)> = if count == 0 {
        vec![
            (
                Btn::DeleteCancel,
                t!("panel.modal.delete_cancel").to_string(),
                focus == 0,
                false,
            ),
            (
                Btn::GroupDeleteConfirm,
                t!("panel.modal.confirm").to_string(),
                focus == 1,
                false,
            ),
        ]
    } else {
        vec![
            (
                Btn::DeleteCancel,
                t!("panel.modal.delete_cancel").to_string(),
                focus == 1,
                false,
            ),
            (
                Btn::GroupDeleteConfirm,
                t!("panel.modal.confirm").to_string(),
                focus == 2,
                false,
            ),
        ]
    };
    let btn_rows = button_rows_needed(inner_w, &buttons);
    let extra = if count == 0 {
        btn_rows
    } else {
        choice_rows + 1 + btn_rows
    };
    let area = centered_rect_rows(MODAL_WIDTH_PERCENT, msg_lines + extra + 3, full_area);
    f.render_widget(Clear, area);
    let (block, inner) = modal_block(&t!("panel.group.delete_title"), area);
    f.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    f.render_widget(
        wrapped_text(&message, inner.width as usize),
        Rect::new(inner.x, inner.y, inner.width, msg_lines),
    );
    if count > 0 {
        let choice_y = inner.y + msg_lines + 1;
        let selected_style = if focus == 0 {
            theme::accent().add_modifier(Modifier::BOLD)
        } else {
            theme::accent()
        };
        let normal_style = theme::secondary();
        let (move_style, delete_style) = if delete_hosts {
            (normal_style, selected_style)
        } else {
            (selected_style, normal_style)
        };
        let (move_marker_style, delete_marker_style) = if delete_hosts {
            (theme::muted(), theme::accent())
        } else {
            (theme::accent(), theme::muted())
        };
        let move_spans = vec![
            Span::styled(move_marker, move_marker_style),
            Span::raw(" "),
            Span::styled(move_label, move_style),
        ];
        let delete_spans = vec![
            Span::styled(delete_marker, delete_marker_style),
            Span::raw(" "),
            Span::styled(delete_label, delete_style),
        ];
        let delete_x = if horizontal {
            let mut spans = move_spans;
            spans.push(Span::raw("   "));
            spans.extend(delete_spans);
            f.render_widget(
                Paragraph::new(Line::from(spans)),
                Rect::new(inner.x, choice_y, inner.width, 1),
            );
            app.hits.push((
                Rect::new(inner.x, choice_y, move_w.min(inner.width), 1),
                HitAction::GroupDeleteChoice(false),
            ));
            inner.x + move_w + 3
        } else {
            f.render_widget(
                Paragraph::new(Line::from(move_spans)),
                Rect::new(inner.x, choice_y, inner.width, 1),
            );
            app.hits.push((
                Rect::new(inner.x, choice_y, move_w.min(inner.width), 1),
                HitAction::GroupDeleteChoice(false),
            ));
            f.render_widget(
                Paragraph::new(Line::from(delete_spans)),
                Rect::new(inner.x, choice_y + 1, inner.width, 1),
            );
            inner.x
        };
        let delete_y = if horizontal { choice_y } else { choice_y + 1 };
        let delete_rect_w = delete_w.min(inner.width.saturating_sub(delete_x - inner.x));
        app.hits.push((
            Rect::new(delete_x, delete_y, delete_rect_w, 1),
            HitAction::GroupDeleteChoice(true),
        ));
    }
    let btn_y = inner.y + inner.height.saturating_sub(btn_rows);
    draw_button_flow(f, app, inner, btn_y, inner.y + inner.height, &buttons);
    draw_modal_hint(
        f,
        app,
        inner,
        btn_y + btn_rows.saturating_sub(1),
        last_button_row_width(inner.width, &buttons),
        &t!("panel.group.delete_hint"),
    );
}

fn wrapped_line_count(message: &str, width: usize) -> u16 {
    if width == 0 {
        return 0;
    }
    message
        .lines()
        .map(|line| wrap_width(line, width).len() as u16)
        .sum()
}

fn modal_width(percent_x: u16, full_area: Rect) -> u16 {
    ((full_area.width as u32 * percent_x as u32) / 100)
        .max(20)
        .min(full_area.width as u32) as u16
}

fn draw_confirm_modal(
    f: &mut Frame,
    app: &mut App,
    full_area: Rect,
    title: &str,
    message: &str,
    buttons: &[(&str, Btn)],
    focus: usize,
) {
    let percent_x = MODAL_WIDTH_PERCENT;
    let text_w = modal_width(percent_x, full_area).saturating_sub(4).max(4) as usize;
    let msg_lines = wrapped_line_count(message, text_w);
    let area = centered_rect_rows(percent_x, msg_lines + 4, full_area);
    f.render_widget(Clear, area);
    let (block, inner) = modal_block(title, area);
    f.render_widget(block, area);
    let msg_h = inner.height.saturating_sub(2);
    let msg_rect = Rect::new(inner.x, inner.y, inner.width, msg_h);
    f.render_widget(wrapped_text(message, inner.width as usize), msg_rect);
    let y = inner.y + inner.height.saturating_sub(1);
    let items: Vec<(Btn, String, bool, bool)> = buttons
        .iter()
        .enumerate()
        .map(|(i, (label, btn))| (*btn, (*label).to_string(), focus == i, false))
        .collect();
    let item_rows = button_rows_needed(inner.width, &items);
    draw_button_flow(f, app, inner, y, inner.y + inner.height, &items);
    draw_modal_hint(
        f,
        app,
        inner,
        y + item_rows.saturating_sub(1),
        last_button_row_width(inner.width, &items),
        &t!("panel.modal.confirm_hint"),
    );
}

fn draw_message_modal(f: &mut Frame, app: &mut App, full_area: Rect, title: &str, message: &str) {
    let percent_x = MODAL_WIDTH_PERCENT;
    let text_w = modal_width(percent_x, full_area).saturating_sub(4).max(4) as usize;
    let msg_lines = wrapped_line_count(message, text_w);
    let area = centered_rect_rows(percent_x, msg_lines + 4, full_area);
    f.render_widget(Clear, area);
    let (block, inner) = modal_block(title, area);
    f.render_widget(block, area);
    let msg_h = inner.height.saturating_sub(2);
    if inner.width > 0 && msg_h > 0 {
        f.render_widget(
            Paragraph::new(wrapped_text(message, inner.width as usize)),
            Rect::new(inner.x, inner.y, inner.width, msg_h),
        );
    }
    let y = inner.y + inner.height.saturating_sub(1);
    let ok = [(
        Btn::MessageOk,
        t!("panel.modal.message_ok").to_string(),
        true,
        false,
    )];
    draw_button_flow(f, app, inner, y, inner.y + inner.height, &ok);
    draw_modal_hint(
        f,
        app,
        inner,
        y,
        last_button_row_width(inner.width, &ok),
        &t!("panel.modal.ok_hint"),
    );
}

fn draw_error_modal(f: &mut Frame, app: &mut App, full_area: Rect, title: &str, message: &str) {
    let percent_x = MODAL_WIDTH_PERCENT;
    let text_w = modal_width(percent_x, full_area).saturating_sub(4).max(4) as usize;
    let msg_lines = wrapped_line_count(message, text_w);
    let area = centered_rect_rows(percent_x, msg_lines + 4, full_area);
    f.render_widget(Clear, area);
    let (block, inner) = modal_block(title, area);
    f.render_widget(block, area);
    if inner.height == 0 || inner.width == 0 {
        return;
    }
    let msg_h = inner.height.saturating_sub(2);
    if msg_h > 0 {
        f.render_widget(
            Paragraph::new(wrapped_text(message, inner.width as usize)),
            Rect::new(inner.x, inner.y, inner.width, msg_h),
        );
    }
    let y = inner.y + inner.height.saturating_sub(1);
    let ok = [(
        Btn::MessageOk,
        t!("panel.modal.message_ok").to_string(),
        true,
        false,
    )];
    draw_button_flow(f, app, inner, y, inner.y + inner.height, &ok);
    draw_modal_hint(
        f,
        app,
        inner,
        y,
        last_button_row_width(inner.width, &ok),
        &t!("panel.modal.ok_hint"),
    );
}

fn wrapped_text(message: &str, width: usize) -> Text<'static> {
    let lines: Vec<Line<'static>> = message
        .lines()
        .flat_map(|line| {
            wrap_width(line, width)
                .into_iter()
                .map(|part| Line::from(Span::styled(part, theme::text())))
        })
        .collect();
    Text::from(lines)
}

fn error_modal(title: impl Into<String>, message: impl Into<String>, back: Option<Modal>) -> Modal {
    Modal::Error {
        title: title.into(),
        message: message.into(),
        back: back.map(Box::new),
    }
}

fn error_title() -> String {
    t!("panel.modal.error_title").to_string()
}

fn help_body_text(icons: &IconSet, layout_icon: Icon) -> String {
    let mut body = t!("panel.modal.help_body").to_string();
    for (placeholder, icon) in [
        ("[[HOST]]", Icon::Host),
        ("[[SELECTED]]", Icon::Selected),
        ("[[NEW]]", Icon::New),
        ("[[HELP]]", Icon::Help),
        ("[[LAYOUT]]", layout_icon),
        ("[[SETTINGS]]", Icon::Settings),
        ("[[SEARCH]]", Icon::Search),
        ("[[CLOSE]]", Icon::Close),
    ] {
        body = body.replace(placeholder, icons.get(icon));
    }
    body
}

const REPO_URL: &str = "https://github.com/hellolib/rex-ssh";

fn open_repo_url() {
    let _ = current().urls().open(REPO_URL);
}

fn about_panel_block(title: String) -> Block<'static> {
    Block::default()
        .borders(Borders::ALL)
        .border_type(BorderType::Rounded)
        .border_style(theme::border())
        .title(format!(" {title} "))
}

enum HelpEntry {
    Section(String),
    Key(String, String),
    Plain(String),
}

fn split_help_key_desc(line: &str) -> Option<(&str, &str)> {
    let mut run = 0usize;
    let mut run_start = 0usize;
    for (idx, ch) in line.char_indices() {
        if ch == ' ' {
            if run == 0 {
                run_start = idx;
            }
            run += 1;
            continue;
        }
        if run >= 2 {
            let key = line[..run_start].trim();
            if !key.is_empty() {
                return Some((key, line[idx..].trim_start()));
            }
        }
        run = 0;
    }
    None
}

fn parse_help_entries(raw: &str) -> Vec<HelpEntry> {
    let mut entries = Vec::new();
    for line in raw.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if !line.starts_with(' ') {
            entries.push(HelpEntry::Section(line.trim().to_string()));
            continue;
        }
        let content = line.trim_start();
        if let Some((key, desc)) = split_help_key_desc(content) {
            entries.push(HelpEntry::Key(key.to_string(), desc.to_string()));
        } else {
            entries.push(HelpEntry::Plain(content.to_string()));
        }
    }
    entries
}

fn build_help_lines(raw: &str, width: usize) -> Vec<Line<'static>> {
    let entries = parse_help_entries(raw);
    let max_key = entries
        .iter()
        .filter_map(|entry| match entry {
            HelpEntry::Key(key, _) => Some(UnicodeWidthStr::width(key.as_str())),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let key_col = max_key.min(width.saturating_sub(12)).saturating_add(2);
    let mut lines = Vec::new();
    for entry in entries {
        match entry {
            HelpEntry::Section(title) => {
                if !lines.is_empty() {
                    lines.push(Line::from(""));
                }
                lines.push(Line::from(Span::styled(title, theme::accent())));
            }
            HelpEntry::Key(key, desc) => {
                let key_w = UnicodeWidthStr::width(key.as_str());
                let desc_w = width.saturating_sub(key_col).max(4);
                let parts = wrap_width(&desc, desc_w);
                for (i, part) in parts.iter().enumerate() {
                    if i == 0 {
                        let pad = key_col.saturating_sub(key_w);
                        lines.push(Line::from(vec![
                            Span::styled(key.clone(), theme::accent()),
                            Span::styled(" ".repeat(pad), theme::text()),
                            Span::styled(part.clone(), theme::text()),
                        ]));
                    } else {
                        lines.push(Line::from(vec![
                            Span::styled(" ".repeat(key_col), theme::text()),
                            Span::styled(part.clone(), theme::text()),
                        ]));
                    }
                }
            }
            HelpEntry::Plain(text) => {
                for part in wrap_width(&text, width.max(4)) {
                    lines.push(Line::from(Span::styled(part, theme::secondary())));
                }
            }
        }
    }
    lines
}

fn draw_help_modal(f: &mut Frame, app: &mut App, full_area: Rect) {
    let area = centered_rect(MODAL_WIDTH_PERCENT, 72, full_area);
    f.render_widget(Clear, area);
    let (block, inner) = modal_block(&t!("panel.modal.about_title"), area);
    f.render_widget(block, area);
    if inner.height < 7 || inner.width < 20 {
        app.hits
            .push((full_area, HitAction::Button(Btn::HelpClose)));
        return;
    }
    let content_h = inner.height.saturating_sub(2);
    let sw_h = if content_h >= 10 { 4 } else { 3 }.min(content_h);
    let help_h = content_h.saturating_sub(sw_h);
    let sw_area = Rect::new(inner.x, inner.y, inner.width, sw_h);
    let help_area = Rect::new(inner.x, inner.y + sw_h, inner.width, help_h);

    // Software information panel
    let sw_block = about_panel_block(t!("panel.modal.about_software").to_string());
    let sw_inner = sw_block.inner(sw_area);
    f.render_widget(sw_block, sw_area);
    if sw_inner.height >= 1 && sw_inner.width > 0 {
        let ver_label = format!("{}:", t!("panel.modal.about_version"));
        let repo_label = format!("{}:", t!("panel.modal.about_repo"));
        let label_w = UnicodeWidthStr::width(ver_label.as_str())
            .max(UnicodeWidthStr::width(repo_label.as_str()));
        let version = format!("v{}", env!("CARGO_PKG_VERSION"));
        let ver_line = Line::from(vec![
            Span::styled(
                format!(
                    "{}{}  ",
                    ver_label,
                    " ".repeat(label_w.saturating_sub(UnicodeWidthStr::width(ver_label.as_str())))
                ),
                theme::muted(),
            ),
            Span::styled(version, theme::text()),
        ]);
        f.render_widget(
            Paragraph::new(ver_line),
            Rect::new(sw_inner.x, sw_inner.y, sw_inner.width, 1),
        );
        if sw_inner.height >= 2 {
            let row_y = sw_inner.y + 1;
            let label_text = format!(
                "{}{}  ",
                repo_label,
                " ".repeat(label_w.saturating_sub(UnicodeWidthStr::width(repo_label.as_str())))
            );
            let shown_label = truncate_width(&label_text, sw_inner.width as usize);
            let label_cells = UnicodeWidthStr::width(shown_label.as_str()) as u16;
            f.render_widget(
                Paragraph::new(Span::styled(shown_label, theme::muted())),
                Rect::new(sw_inner.x, row_y, label_cells.min(sw_inner.width), 1),
            );
            let link = t!("panel.modal.about_github").to_string();
            let avail = sw_inner.width.saturating_sub(label_cells) as usize;
            let shown_link = truncate_width(&link, avail);
            let link_w = UnicodeWidthStr::width(shown_link.as_str()) as u16;
            if link_w > 0 {
                let rect = Rect::new(sw_inner.x + label_cells, row_y, link_w, 1);
                f.render_widget(
                    Paragraph::new(Span::styled(
                        shown_link,
                        theme::accent().add_modifier(Modifier::UNDERLINED),
                    )),
                    rect,
                );
                app.hits.push((rect, HitAction::OpenRepo));
            }
        }
    }

    // Usage help panel
    let help_block = about_panel_block(t!("panel.modal.about_help").to_string());
    let help_inner = help_block.inner(help_area);
    f.render_widget(help_block, help_area);
    let mut max_scroll = 0u16;
    if help_inner.height > 0 && help_inner.width > 0 {
        let raw = help_body_text(app.icons(), panel_layout_icon(app));
        let msg_h = help_inner.height as usize;
        let mut all_lines = build_help_lines(&raw, help_inner.width as usize);
        let show_scrollbar = all_lines.len() > msg_h && help_inner.width > 1;
        let content_w = if show_scrollbar {
            let wrapped_w = help_inner.width - 1;
            all_lines = build_help_lines(&raw, wrapped_w as usize);
            wrapped_w
        } else {
            help_inner.width
        };
        let total_lines = all_lines.len();
        max_scroll = total_lines.saturating_sub(msg_h) as u16;
        app.help_scroll = app.help_scroll.min(max_scroll);
        let start = app.help_scroll as usize;
        let visible: Vec<Line<'static>> = all_lines.into_iter().skip(start).take(msg_h).collect();
        let help_view = Rect::new(help_inner.x, help_inner.y, content_w, help_inner.height);
        f.render_widget(Paragraph::new(Text::from(visible)), help_view);
        if show_scrollbar {
            let scrollbar_area = Rect::new(
                help_inner.x + help_inner.width - 1,
                help_inner.y,
                1,
                help_inner.height,
            );
            // Ratatui maps `position` over `0..=content_length - 1` and places the
            // thumb end at `content_length - 1 + viewport`. Passing the total line
            // count would leave the thumb short of the bottom when scrolled to the
            // last page; pass the number of scroll offsets instead.
            let mut state = ScrollbarState::new(max_scroll as usize + 1)
                .position(start)
                .viewport_content_length(msg_h);
            let scrollbar = Scrollbar::new(ScrollbarOrientation::VerticalRight)
                .begin_symbol(Some("↑"))
                .end_symbol(Some("↓"))
                .track_symbol(Some("│"))
                .thumb_symbol("█")
                .style(theme::muted())
                .thumb_style(theme::accent());
            f.render_stateful_widget(scrollbar, scrollbar_area, &mut state);
        }
    }

    let y = inner.y + inner.height.saturating_sub(1);
    let close_btns = [(
        Btn::HelpClose,
        t!("panel.modal.help_close").to_string(),
        true,
        false,
    )];
    let mut occupied_from = inner.x;
    if app.settings.effective.show_key_hints {
        let hint = if max_scroll > 0 {
            format!(
                "↑/↓ {} / {} · {}",
                app.help_scroll + 1,
                max_scroll + 1,
                t!("panel.modal.close_hint")
            )
        } else {
            t!("panel.modal.close_hint").to_string()
        };
        let avail = inner.width.saturating_sub(buttons_row_width(&close_btns) + 2);
        if avail >= 12 {
            f.render_widget(
                Paragraph::new(truncate_width(&hint, avail as usize)).style(theme::muted()),
                Rect::new(inner.x, y, avail, 1),
            );
            occupied_from = inner.x + avail + 1;
        }
    } else if max_scroll > 0 {
        let hint = format!("↑/↓ {} / {}", app.help_scroll + 1, max_scroll + 1);
        let w = UnicodeWidthStr::width(hint.as_str()) as u16;
        if w > 0 && w < inner.width {
            f.render_widget(
                Paragraph::new(truncate_width(&hint, w as usize)).style(theme::muted()),
                Rect::new(inner.x, y, w, 1),
            );
            occupied_from = inner.x + w + 1;
        }
    }
    let close_w = UnicodeWidthStr::width(t!("panel.modal.help_close").as_ref()) as u16;
    let close_x = (inner.x + inner.width).saturating_sub(close_w);
    if close_x > occupied_from || max_scroll == 0 {
        draw_button_flow(f, app, inner, y, inner.y + inner.height, &close_btns);
    }
    // Clicking anywhere dismisses the About dialog.
    app.hits
        .push((full_area, HitAction::Button(Btn::HelpClose)));
}
fn draw_host_key_confirm(
    f: &mut Frame,
    app: &mut App,
    full_area: Rect,
    prompt: &crate::ssh::HostKeyPrompt,
    focus: usize,
) {
    let buttons = [
        (
            Btn::HostKeyCancel,
            t!("panel.host_key.cancel").to_string(),
            focus == 1,
            false,
        ),
        (
            Btn::HostKeyConfirm,
            t!("panel.host_key.confirm").to_string(),
            focus == 0,
            false,
        ),
    ];
    let est_inner_w = modal_width(MODAL_WIDTH_PERCENT, full_area).saturating_sub(4);
    let btn_rows = button_rows_needed(est_inner_w, &buttons);
    // intro + warning + blank + one row per fingerprint + one blank above the
    // buttons + the button rows + the two border rows.
    let rows = (2 + prompt.entries.len() as u16) + 1 + btn_rows + 2;
    let rows = rows.max(6);
    let area = centered_rect_rows(MODAL_WIDTH_PERCENT, rows, full_area);
    f.render_widget(Clear, area);
    let (block, inner) = modal_block(&t!("panel.host_key.title"), area);
    f.render_widget(block, area);
    if inner.width < 20 || inner.height < 4 {
        return;
    }
    let mut lines: Vec<Line<'static>> = Vec::new();
    lines.push(Line::from(Span::styled(
        truncate_width(
            &t!("panel.host_key.intro", host = prompt.host_label),
            inner.width as usize,
        ),
        theme::text(),
    )));
    lines.push(Line::from(Span::styled(
        truncate_width(&t!("panel.host_key.warning"), inner.width as usize),
        theme::secondary(),
    )));
    for entry in &prompt.entries {
        let type_label = match entry.key_type.as_str() {
            "ssh-ed25519" => "ED25519",
            "ssh-rsa" => "RSA",
            k if k.starts_with("ecdsa-sha2-") => "ECDSA",
            other => other,
        };
        lines.push(Line::from(vec![
            Span::styled(
                format!("  {} ", app.icons().get(Icon::HostActive)),
                theme::accent(),
            ),
            Span::styled(format!("{type_label:<8}"), theme::secondary()),
            Span::styled(entry.fingerprint.clone(), theme::text()),
        ]));
    }
    let text_h = inner.height.saturating_sub(btn_rows + 1);
    f.render_widget(
        Paragraph::new(Text::from(lines)),
        Rect::new(inner.x, inner.y, inner.width, text_h),
    );
    let y = inner.y + inner.height.saturating_sub(1);
    draw_button_flow(f, app, inner, y, inner.y + inner.height, &buttons);
    draw_modal_hint(
        f,
        app,
        inner,
        y + btn_rows.saturating_sub(1),
        last_button_row_width(inner.width, &buttons),
        &t!("panel.host_key.hint"),
    );
}

/// Lines rendered for a test result: the summary line plus wrapped detail
/// lines capped at two (the rest is reachable via the copy button).
fn test_result_lines(result: &crate::ssh::TestResult, width: usize) -> Vec<String> {
    let mut first = format!("{} ({} ms)", result.summary, result.elapsed_ms);
    if result.timed_out {
        first.push_str(&format!(" {}", t!("panel.form.timeout")));
    }
    let mut lines = vec![first];
    let detail = result.detail.trim();
    if result.ok || detail.is_empty() || detail == result.summary {
        return lines;
    }
    let wrapped: Vec<String> = detail
        .lines()
        .flat_map(|l| wrap_width(l.trim(), width.max(4)))
        .filter(|l| !l.trim().is_empty())
        .collect();
    let cap = 2usize;
    for (i, line) in wrapped.iter().take(cap).enumerate() {
        if i + 1 == cap && wrapped.len() > cap {
            lines.push(format!("{}…", line));
        } else {
            lines.push(line.clone());
        }
    }
    lines
}

fn draw_form_modal(f: &mut Frame, app: &mut App, full_area: Rect, form: &FormState) {
    let title = if form.existing_id.is_some() {
        t!("panel.modal.form_title_edit")
    } else {
        t!("panel.modal.form_title_new")
    };
    let error_h: u16 = if form.error.is_some() { 1 } else { 0 };
    // Failed test results show the summary line plus up to two wrapped detail
    // lines; the full text stays available through the copy button.
    let result_lines: Vec<String> = form
        .test_result
        .as_ref()
        .map(|r| test_result_lines(r, modal_width(MODAL_WIDTH_PERCENT, full_area).saturating_sub(4) as usize))
        .unwrap_or_default();
    let result_h: u16 = result_lines.len() as u16;
    let keyring_h: u16 = if form.keyring_available { 0 } else { 1 };
    let field_rows = FORM_ORDER.len() as u16;
    let width = modal_width(MODAL_WIDTH_PERCENT, full_area);
    let inner_w_est = width.saturating_sub(4);
    let test_button = (
        Btn::FormTest,
        if form.testing {
            t!("panel.modal.form_testing").to_string()
        } else {
            t!("panel.modal.form_test").to_string()
        },
        form.focus == BTN_TEST,
        form.testing || app.test_rx.is_some(),
    );
    let buttons = [
        (
            Btn::FormCancel,
            t!("panel.modal.form_cancel").to_string(),
            form.focus == BTN_CANCEL,
            false,
        ),
        (
            Btn::FormSave,
            t!("panel.modal.form_save").to_string(),
            form.focus == BTN_SAVE,
            false,
        ),
    ];
    let copy_button = (
        Btn::FormCopyError,
        t!("panel.modal.form_copy_error").to_string(),
        false,
        false,
    );
    let show_copy = form.test_result.as_ref().is_some_and(|r| !r.ok);
    let all: Vec<(Btn, String, bool, bool)> = if show_copy {
        vec![
            buttons[0].clone(),
            test_button.clone(),
            copy_button.clone(),
            buttons[1].clone(),
        ]
    } else {
        vec![buttons[0].clone(), test_button.clone(), buttons[1].clone()]
    };
    let btn_rows = button_rows_needed(inner_w_est, &all);
    let status_lines = error_h + keyring_h + result_h;
    let status_block = if status_lines > 0 {
        status_lines + 1
    } else {
        0
    };
    let desired_rows = field_rows + status_block + 1 + btn_rows + 2;
    let area = centered_rect_rows(MODAL_WIDTH_PERCENT, desired_rows, full_area);
    f.render_widget(Clear, area);
    let (block, inner) = modal_block(&title, area);
    f.render_widget(block, area);
    if inner.height < 6 || inner.width < 20 {
        return;
    }
    let fields_h = field_rows;
    let label_w = if inner.width >= 64 {
        18usize
    } else if inner.width >= 44 {
        14usize
    } else {
        10usize.min((inner.width as usize).saturating_sub(4).max(4))
    };
    let value_w = (inner.width as usize).saturating_sub(3 + label_w).max(4);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut visible_rows: Vec<(usize, u16)> = Vec::new();
    let mut clear_hits: Vec<(usize, u16, usize)> = Vec::new();
    let mut group_anchor: Option<Rect> = None;
    for idx in FORM_ORDER {
        let row_no = lines.len() as u16;
        visible_rows.push((idx, row_no));
        let focused = form.focus == idx;
        let select_open = app.select.as_ref().is_some_and(|s| s.field == idx);
        let required = matches!(idx, F_HOSTNAME | F_USER | F_PORT);
        let mut spans: Vec<Span<'static>> = Vec::new();
        spans.push(Span::styled(
            if focused {
                format!("{} ", app.icons().get(Icon::Selected))
            } else {
                "  ".to_string()
            },
            theme::active_filter(),
        ));
        spans.push(Span::styled(
            format!("{} ", pad_display(&FormState::field_label(idx), label_w)),
            if required {
                theme::accent()
            } else {
                theme::secondary()
            },
        ));
        let (content, placeholder) = match idx {
            F_PASSWORD => {
                secret_display_value(&form.password, form.credentials_initial.password_saved)
            }
            F_PASSPHRASE => {
                secret_display_value(&form.passphrase, form.credentials_initial.passphrase_saved)
            }
            F_EXTRA => (form.extra_options.clone(), false),
            _ => (form.text(idx).to_string(), false),
        };
        // Tags and extra ssh options show trailing usage hints on wide dialogs.
        let hint = if inner.width >= HEADER_LABEL_MIN_WIDTH {
            match idx {
                F_TAGS => Some(t!("panel.form.tags_hint").to_string()),
                F_EXTRA => Some(t!("panel.form.extra_options_hint").to_string()),
                _ => None,
            }
        } else {
            None
        };
        let show_hint = hint.is_some();
        let hint_w = hint
            .as_ref()
            .map(|h| UnicodeWidthStr::width(h.as_str()) + 2)
            .unwrap_or(0);
        let box_w = if show_hint {
            value_w.saturating_sub(hint_w).max(8)
        } else {
            value_w
        };
        let box_spans = if idx == F_GROUP {
            let label = if form.group.trim().is_empty() {
                t!("panel.group.default").to_string()
            } else {
                form.group.trim().to_string()
            };
            let text = format!("[ {} {} ]", label, app.icons().get(Icon::Expand));
            let shown = truncate_width(&text, box_w);
            let shown_w = UnicodeWidthStr::width(shown.as_str());
            group_anchor = Some(Rect::new(
                inner.x + 3 + label_w as u16,
                inner.y + row_no,
                shown_w as u16,
                1,
            ));
            vec![Span::styled(
                shown,
                if focused || select_open {
                    theme::form_focus()
                } else {
                    theme::text()
                },
            )]
        } else {
            let (box_spans, clear_off) = input_spans(
                &content,
                box_w,
                focused,
                app.search_cursor_visible,
                app.icons(),
                placeholder,
            );
            if let Some(off) = clear_off {
                clear_hits.push((idx, row_no, 3 + label_w + off));
            }
            box_spans
        };
        let used = spans_width(&spans) + spans_width(&box_spans);
        spans.extend(box_spans);
        if let Some(hint) = hint {
            let avail = (inner.width as usize).saturating_sub(used);
            if avail >= hint_w {
                spans.push(Span::styled("  ".to_string(), theme::text()));
                spans.push(Span::styled(hint, theme::muted()));
            }
        }
        lines.push(Line::from(spans));
    }

    let fields_rect = Rect::new(inner.x, inner.y, inner.width, fields_h);
    f.render_widget(Paragraph::new(Text::from(lines)), fields_rect);
    let mut y = inner.y + field_rows + if status_lines > 0 { 1 } else { 0 };
    if let Some(err) = &form.error {
        f.render_widget(
            Paragraph::new(truncate_width(
                &t!("panel.form.error", error = err),
                inner.width as usize,
            ))
            .style(theme::error()),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }
    if !form.keyring_available {
        f.render_widget(
            Paragraph::new(truncate_width(
                &t!("panel.form.keyring_hint"),
                inner.width as usize,
            ))
            .style(theme::warning()),
            Rect::new(inner.x, y, inner.width, 1),
        );
        y += 1;
    }
    if let Some(result) = &form.test_result {
        let style = if result.ok {
            theme::success()
        } else {
            theme::error()
        };
        for line in &result_lines {
            f.render_widget(
                Paragraph::new(truncate_width(line, inner.width as usize)).style(style),
                Rect::new(inner.x, y, inner.width, 1),
            );
            y += 1;
        }
    }
    // Bottom-align the action rows: Cancel, Test Connection, Save, right-aligned.
    let btn_y = inner.y + inner.height.saturating_sub(btn_rows);
    draw_button_flow(f, app, inner, btn_y, inner.y + inner.height, &all);
    draw_modal_hint(
        f,
        app,
        inner,
        btn_y + btn_rows.saturating_sub(1),
        last_button_row_width(inner.width, &all),
        &t!("panel.form.hint"),
    );

    if let Some(sel) = app.select.clone() {
        if sel.field == F_GROUP {
            if let Some(anchor) = group_anchor {
                draw_select_dropdown(f, app, inner, anchor, &sel);
            }
        }
    }
    for (idx, row_no, off) in clear_hits {
        if row_no < fields_h && off + 1 < inner.width as usize {
            app.hits.push((
                Rect::new(inner.x + off as u16, inner.y + row_no, 2, 1),
                HitAction::ClearField(idx),
            ));
        }
    }
    // Clickable field rows
    for (idx, row_no) in visible_rows {
        if row_no >= fields_h {
            continue;
        }
        let rect = Rect::new(inner.x, inner.y + row_no, inner.width, 1);
        // Use a synthetic HitAction via app.hits handled in mouse code for form fields
        app.hits.push((rect, HitAction::Row(usize::MAX - idx)));
    }
}

fn section_line(_icons: &IconSet, title: &str, _width: usize) -> Line<'static> {
    Line::from(Span::styled(title.to_string(), theme::muted()))
}

fn draw_settings_modal(f: &mut Frame, app: &mut App, full_area: Rect, state: &SettingsState) {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut field_rows: Vec<(usize, u16)> = Vec::new();
    let mut clear_hits: Vec<(usize, u16, usize)> = Vec::new();
    let on_off = |b: bool| {
        if b {
            t!("panel.settings.on").to_string()
        } else {
            t!("panel.settings.off").to_string()
        }
    };
    let mut fields = vec![(
        S_LAYOUT,
        t!("panel.settings.layout").to_string(),
        settings_select_value_label(state, S_LAYOUT).unwrap_or_default(),
    )];
    if state.panel_layout == "sidecar" {
        fields.push((
            S_RATIO,
            t!("panel.settings.ratio", min = "0.05", max = "0.90").to_string(),
            state.panel_ratio.clone(),
        ));
    } else {
        fields.push((
            S_OVERLAY_RATIO,
            t!("panel.settings.overlay_ratio", min = "0.05", max = "0.90").to_string(),
            state.overlay_ratio.clone(),
        ));
    }
    fields.push((
        S_LANGUAGE,
        t!("panel.settings.language").to_string(),
        settings_select_value_label(state, S_LANGUAGE).unwrap_or_default(),
    ));
    fields.extend([
        (
            S_OPEN_MODE,
            t!("panel.settings.open_mode").to_string(),
            settings_select_value_label(state, S_OPEN_MODE).unwrap_or_default(),
        ),
        (
            S_AUTO_IMPORT,
            t!("panel.settings.auto_import_external").to_string(),
            on_off(state.auto_import_external),
        ),
        (
            S_JUMP_ON_OPEN,
            t!("panel.settings.jump_on_open").to_string(),
            on_off(state.jump_on_open),
        ),
        (
            S_CONFIRM_DELETE,
            t!("panel.settings.confirm_delete").to_string(),
            on_off(state.confirm_delete),
        ),
        (
            S_HINTS,
            t!("panel.settings.show_key_hints").to_string(),
            on_off(state.show_key_hints),
        ),
    ]);
    let buttons = [
        (
            Btn::SettingsCancel,
            t!("panel.modal.settings_cancel").to_string(),
            state.focus == S_BTN_CANCEL,
            false,
        ),
        (
            Btn::SettingsReset,
            t!("panel.modal.settings_reset").to_string(),
            state.focus == S_BTN_RESET,
            false,
        ),
        (
            Btn::SettingsSave,
            t!("panel.modal.settings_save").to_string(),
            state.focus == S_BTN_SAVE,
            false,
        ),
    ];
    let est_inner_w = modal_width(MODAL_WIDTH_PERCENT, full_area).saturating_sub(4);
    let btn_rows = button_rows_needed(est_inner_w, &buttons);
    let status_h = if state.error.is_some() { 2 } else { 0 };
    let desired_rows = fields.len() as u16 + 2 + 3 + btn_rows + status_h;
    let area = centered_rect_rows(MODAL_WIDTH_PERCENT, desired_rows, full_area);
    f.render_widget(Clear, area);
    let (block, inner) = modal_block(&t!("panel.settings.title"), area);
    f.render_widget(block, area);
    if inner.height < 5 || inner.width < 20 {
        return;
    }
    let longest_name = fields
        .iter()
        .map(|(_, display, _)| UnicodeWidthStr::width(display.as_str()))
        .max()
        .unwrap_or(12);
    let name_w = longest_name
        .min(26)
        .min((inner.width as usize).saturating_sub(4).max(4));
    let mut select_rows: Vec<(usize, u16, String)> = Vec::new();
    for (idx, display_name, shown) in fields {
        if idx == S_LAYOUT {
            lines.push(section_line(
                app.icons(),
                t!("panel.settings.section_appearance").as_ref(),
                inner.width as usize,
            ));
        }
        if idx == S_OPEN_MODE {
            lines.push(section_line(
                app.icons(),
                t!("panel.settings.section_behavior").as_ref(),
                inner.width as usize,
            ));
        }
        let focused = state.focus == idx;
        let value_w = (inner.width as usize).saturating_sub(3 + name_w).max(4);
        let mut spans = vec![
            Span::styled(
                if focused {
                    format!("{} ", app.icons().get(Icon::Selected))
                } else {
                    "  ".to_string()
                },
                theme::active_filter(),
            ),
            Span::styled(
                format!("{} ", pad_display(&display_name, name_w)),
                theme::secondary(),
            ),
        ];
        let is_select = settings_select_options(state, idx).is_some();
        if is_select {
            spans.push(Span::styled(" ".repeat(value_w), theme::text()));
            select_rows.push((idx, lines.len() as u16, shown));
        } else {
            let (box_spans, clear_off) = input_spans(
                &shown,
                value_w,
                focused,
                app.search_cursor_visible,
                app.icons(),
                false,
            );
            if let Some(off) = clear_off {
                clear_hits.push((idx, lines.len() as u16, 3 + name_w + off));
            }
            let used = spans_width(&box_spans);
            spans.extend(box_spans);
            if used < value_w {
                spans.push(Span::styled(" ".repeat(value_w - used), theme::text()));
            }
        }
        field_rows.push((idx, lines.len() as u16));
        lines.push(Line::from(spans));
    }
    let fields_h = inner.height.saturating_sub(btn_rows + 1 + status_h);
    f.render_widget(
        Paragraph::new(Text::from(lines)),
        Rect::new(inner.x, inner.y, inner.width, fields_h),
    );
    let mut open_dropdown: Option<(Rect, SelectState)> = None;
    for (idx, line_no, label) in &select_rows {
        if *line_no >= fields_h {
            continue;
        }
        let y = inner.y + *line_no;
        let open = app
            .select
            .as_ref()
            .map(|sel| sel.field == *idx)
            .unwrap_or(false);
        let rect = draw_select_box(
            f,
            app,
            inner.x + name_w as u16 + 3,
            y,
            inner.x + inner.width,
            label,
            *idx,
            open,
        );
        if open {
            if let Some(sel) = app.select.clone() {
                open_dropdown = Some((rect, sel));
            }
        }
    }
    let btn_rows = button_rows_needed(inner.width, &buttons);
    // Keep the buttons on the last inner rows so one blank row stays above the border.
    let btn_y = inner.y + inner.height.saturating_sub(btn_rows);
    if let Some(err) = &state.error {
        let err_y = btn_y.saturating_sub(2).max(inner.y);
        f.render_widget(
            Paragraph::new(truncate_width(
                &t!("panel.settings.error", error = err),
                inner.width as usize,
            ))
            .style(theme::error()),
            Rect::new(inner.x, err_y, inner.width, 1),
        );
    }
    draw_button_flow(f, app, inner, btn_y, inner.y + inner.height, &buttons);
    draw_modal_hint(
        f,
        app,
        inner,
        btn_y + btn_rows.saturating_sub(1),
        last_button_row_width(inner.width, &buttons),
        &t!("panel.settings.hint"),
    );
    if let Some((rect, sel)) = open_dropdown {
        draw_select_dropdown(f, app, inner, rect, &sel);
    }
    for (idx, line_no, off) in clear_hits {
        if line_no < fields_h && off + 1 < inner.width as usize {
            app.hits.push((
                Rect::new(inner.x + off as u16, inner.y + line_no, 2, 1),
                HitAction::ClearField(idx),
            ));
        }
    }
    for (idx, line_no) in field_rows {
        if line_no < fields_h {
            let rect = Rect::new(inner.x, inner.y + line_no, inner.width, 1);
            app.hits
                .push((rect, HitAction::Row(usize::MAX - 100 - idx)));
        }
    }
}

/* ------------------------------------------------------------------ */
/* Keyboard / mouse                                                    */
/* ------------------------------------------------------------------ */

fn cycle_form_focus(form: &mut FormState, delta: isize) {
    let n = FORM_FOCUS_ITEMS.len() as isize;
    let pos = FORM_FOCUS_ITEMS
        .iter()
        .position(|idx| *idx == form.focus)
        .unwrap_or(0) as isize;
    let next = (pos + delta).rem_euclid(n);
    form.focus = FORM_FOCUS_ITEMS[next as usize];
}

fn handle_form_key(app: &mut App, mut form: FormState, key: KeyEvent) -> Option<Modal> {
    if form.testing && app.test_rx.is_some() {
        // Allow navigation/cancel while testing, but not editing? keep simple: allow all except submit.
    }
    if app.select.is_some() {
        match key.code {
            KeyCode::Esc => app.select = None,
            KeyCode::Up => {
                if let Some(sel) = app.select.as_mut() {
                    sel.cursor = sel.cursor.saturating_sub(1);
                }
            }
            KeyCode::Down => {
                if let Some(sel) = app.select.as_mut() {
                    sel.cursor = (sel.cursor + 1).min(sel.options.len().saturating_sub(1));
                }
            }
            KeyCode::Enter => {
                if let Some(sel) = app.select.take() {
                    if let Some((value, _)) = sel.options.get(sel.cursor) {
                        if sel.field == F_GROUP && value == GROUP_NEW_VALUE {
                            return Some(Modal::GroupInput {
                                form: Some(form),
                                rename_from: None,
                                value: String::new(),
                                error: None,
                            });
                        }
                        form_apply_select(&mut form, sel.field, value);
                        form.focus = sel.field;
                    }
                }
            }
            _ => {}
        }
        return Some(Modal::Form(form));
    }
    match (key.code, key.modifiers) {
        (KeyCode::Esc, _) => {
            if form.is_dirty() {
                return Some(Modal::DirtyConfirm { form, focus: 0 });
            }
            return None;
        }
        (KeyCode::Tab, KeyModifiers::SHIFT) | (KeyCode::BackTab, _) => {
            cycle_form_focus(&mut form, -1);
            return Some(Modal::Form(form));
        }
        (KeyCode::Tab, _) => {
            cycle_form_focus(&mut form, 1);
            return Some(Modal::Form(form));
        }
        (KeyCode::Up, _) => {
            cycle_form_focus(&mut form, -1);
            return Some(Modal::Form(form));
        }
        (KeyCode::Down, _) => {
            cycle_form_focus(&mut form, 1);
            return Some(Modal::Form(form));
        }
        (KeyCode::Enter, _) => match form.focus {
            BTN_SAVE => return submit_form(app, form),
            BTN_TEST => {
                if let Some(err) = start_test_connection(app, &mut form) {
                    return Some(err);
                }
                return Some(Modal::Form(form));
            }
            BTN_CANCEL => {
                if form.is_dirty() {
                    return Some(Modal::DirtyConfirm { form, focus: 0 });
                }
                return None;
            }
            F_GROUP => {
                app.select = open_form_select(&form, F_GROUP);
                return Some(Modal::Form(form));
            }
            _ => {
                cycle_form_focus(&mut form, 1);
                return Some(Modal::Form(form));
            }
        },
        (KeyCode::Left, _) | (KeyCode::Right, _) => {
            match form.focus {
                BTN_SAVE | BTN_TEST | BTN_CANCEL => {
                    if matches!(key.code, KeyCode::Left) {
                        cycle_form_focus(&mut form, -1);
                    } else {
                        cycle_form_focus(&mut form, 1);
                    }
                }
                _ => {}
            }
            return Some(Modal::Form(form));
        }
        (KeyCode::Char('u'), KeyModifiers::CONTROL) => {
            if let Some(t) = form.text_mut(form.focus) {
                t.clear();
            }
            return Some(Modal::Form(form));
        }
        (KeyCode::Char('c'), KeyModifiers::CONTROL) => {
            if form.is_dirty() {
                return Some(Modal::DirtyConfirm { form, focus: 0 });
            }
            return None;
        }
        (KeyCode::Char('s'), KeyModifiers::CONTROL) => {
            if form.testing || app.test_rx.is_some() {
                return Some(Modal::Form(form));
            }
            return submit_form(app, form);
        }
        (KeyCode::Char(c), _) => {
            let focus = form.focus;
            if focus == F_GROUP {
                return Some(Modal::Form(form));
            }
            if focus == F_PORT && !c.is_ascii_digit() {
                return Some(Modal::Form(form));
            }
            if !c.is_control() {
                if let Some(t) = form.text_mut(focus) {
                    t.push(c);
                }
                form.test_result = None;
                form.error = None;
            }
            return Some(Modal::Form(form));
        }
        (KeyCode::Backspace, _) => {
            if form.focus == F_GROUP {
                return Some(Modal::Form(form));
            }
            if let Some(t) = form.text_mut(form.focus) {
                t.pop();
            }
            form.test_result = None;
            form.error = None;
            return Some(Modal::Form(form));
        }
        _ => {}
    }
    Some(Modal::Form(form))
}

fn settings_visible_items(state: &SettingsState) -> Vec<usize> {
    let ratio_field = if state.panel_layout == "sidecar" {
        S_RATIO
    } else {
        S_OVERLAY_RATIO
    };
    vec![
        S_LAYOUT,
        ratio_field,
        S_LANGUAGE,
        S_OPEN_MODE,
        S_AUTO_IMPORT,
        S_JUMP_ON_OPEN,
        S_CONFIRM_DELETE,
        S_HINTS,
        S_BTN_SAVE,
        S_BTN_RESET,
        S_BTN_CANCEL,
    ]
}

fn settings_fix_focus(state: &mut SettingsState) {
    let items = settings_visible_items(state);
    if !items.contains(&state.focus) {
        state.focus = items
            .iter()
            .copied()
            .find(|idx| *idx >= state.focus)
            .unwrap_or(items[0]);
    }
}

fn settings_move_focus(state: &mut SettingsState, delta: isize) {
    let items = settings_visible_items(state);
    let n = items.len() as isize;
    let next = match items.iter().position(|idx| *idx == state.focus) {
        Some(pos) => (pos as isize + delta).rem_euclid(n) as usize,
        None if delta > 0 => items
            .iter()
            .position(|idx| *idx >= state.focus)
            .unwrap_or(0),
        None => items
            .iter()
            .rposition(|idx| *idx <= state.focus)
            .unwrap_or(items.len() - 1),
    };
    state.focus = items[next];
}

fn settings_toggle_focus(state: &mut SettingsState) {
    match state.focus {
        S_LAYOUT => {
            state.panel_layout = if state.panel_layout == "sidecar" {
                "overlay"
            } else {
                "sidecar"
            }
            .into();
            settings_fix_focus(state);
        }
        S_OPEN_MODE => {
            state.open_mode = if state.open_mode == "tab" {
                "session"
            } else {
                "tab"
            }
            .into();
            settings_fix_focus(state);
        }
        S_AUTO_IMPORT => state.auto_import_external = !state.auto_import_external,
        S_JUMP_ON_OPEN => state.jump_on_open = !state.jump_on_open,
        S_CONFIRM_DELETE => state.confirm_delete = !state.confirm_delete,
        S_HINTS => state.show_key_hints = !state.show_key_hints,
        S_LANGUAGE => {
            state.language = match state.language.as_str() {
                "auto" => "zh-CN",
                "zh-CN" => "en-US",
                _ => "auto",
            }
            .to_string();
        }
        _ => {}
    }
}

fn handle_settings_key(app: &mut App, mut state: SettingsState, key: KeyEvent) -> Option<Modal> {
    if app.select.is_some() {
        match key.code {
            KeyCode::Esc => app.select = None,
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(sel) = app.select.as_mut() {
                    sel.cursor = sel.cursor.saturating_sub(1);
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(sel) = app.select.as_mut() {
                    sel.cursor = (sel.cursor + 1).min(sel.options.len().saturating_sub(1));
                }
            }
            KeyCode::Enter => {
                if let Some(sel) = app.select.take() {
                    if let Some((value, _)) = sel.options.get(sel.cursor) {
                        settings_apply_select(&mut state, sel.field, value);
                        state.focus = sel.field;
                    }
                }
            }
            _ => {}
        }
        return Some(Modal::Settings(state));
    }
    match key.code {
        KeyCode::Esc => return None,
        KeyCode::Tab | KeyCode::Down => {
            settings_move_focus(&mut state, 1);
            return Some(Modal::Settings(state));
        }
        KeyCode::BackTab | KeyCode::Up => {
            settings_move_focus(&mut state, -1);
            return Some(Modal::Settings(state));
        }
        KeyCode::Left | KeyCode::Right => {
            settings_toggle_focus(&mut state);
            return Some(Modal::Settings(state));
        }
        KeyCode::Char(' ') => {
            if state.focus != S_RATIO && state.focus != S_OVERLAY_RATIO {
                app.select = open_settings_select(&state, state.focus);
            }
            return Some(Modal::Settings(state));
        }
        KeyCode::Enter => {
            return match state.focus {
                S_BTN_SAVE => save_settings_modal(app, &state),
                S_BTN_RESET => stage_settings_reset(app, &state),
                S_BTN_CANCEL => None,
                S_LAYOUT | S_OPEN_MODE | S_AUTO_IMPORT | S_JUMP_ON_OPEN | S_CONFIRM_DELETE
                | S_HINTS | S_LANGUAGE => {
                    app.select = open_settings_select(&state, state.focus);
                    Some(Modal::Settings(state))
                }
                _ => {
                    settings_move_focus(&mut state, 1);
                    Some(Modal::Settings(state))
                }
            };
        }
        KeyCode::Char(c) if state.focus == S_RATIO || state.focus == S_OVERLAY_RATIO => {
            if !(c.is_ascii_digit() || c == '.') {
                return Some(Modal::Settings(state));
            }
            if let Some(t) = settings_text_mut(&mut state) {
                t.push(c);
            }
            return Some(Modal::Settings(state));
        }
        KeyCode::Backspace => {
            if let Some(t) = settings_text_mut(&mut state) {
                t.pop();
            }
            return Some(Modal::Settings(state));
        }
        _ => {}
    }
    Some(Modal::Settings(state))
}

fn settings_text_mut(state: &mut SettingsState) -> Option<&mut String> {
    settings_text_at_mut(state, state.focus)
}

fn settings_text_at_mut(state: &mut SettingsState, idx: usize) -> Option<&mut String> {
    match idx {
        S_RATIO => Some(&mut state.panel_ratio),
        S_OVERLAY_RATIO => Some(&mut state.overlay_ratio),
        _ => None,
    }
}

fn confirm_host_keys(
    app: &mut App,
    prompt: crate::ssh::HostKeyPrompt,
    mut form: FormState,
) -> Option<Modal> {
    match ssh::trust_host_keys(&app.paths, &prompt) {
        Ok(()) => {
            form.test_result = None;
            if let Some(err) = start_test_connection(app, &mut form) {
                return Some(err);
            }
            Some(Modal::Form(form))
        }
        Err(e) => {
            app.toast(
                ToastLevel::Error,
                t!("panel.host_key.save_failed", error = e).to_string(),
            );
            Some(Modal::HostKeyConfirm {
                prompt,
                form,
                focus: 0,
            })
        }
    }
}

fn submit_group_input(
    app: &mut App,
    form: Option<FormState>,
    rename_from: Option<String>,
    value: String,
) -> Option<Modal> {
    let name = value.trim().to_string();
    if name.is_empty() {
        return Some(Modal::GroupInput {
            form,
            rename_from,
            value,
            error: Some(t!("panel.group.name_empty").to_string()),
        });
    }
    if let Err(e) = crate::validation::validate_group_name(&name) {
        return Some(Modal::GroupInput {
            form,
            rename_from,
            value,
            error: Some(e),
        });
    }
    if let Some(old) = rename_from {
        return match service::rename_group(&app.paths, &old, &name) {
            Ok(_) => {
                if matches!(&app.group_filter, GroupFilter::Group(g) if g == &old) {
                    app.group_filter = GroupFilter::Group(name.clone());
                }
                if app.collapsed_groups.remove(&Some(old.clone())) {
                    app.collapsed_groups.insert(Some(name.clone()));
                }
                app.refresh_data(None);
                app.toast(
                    ToastLevel::Ok,
                    t!("panel.group.renamed", old = old, new = name).to_string(),
                );
                None
            }
            Err(e) => Some(Modal::GroupInput {
                form: None,
                rename_from: Some(old),
                value,
                error: Some(t!("panel.group.rename_failed", error = e).to_string()),
            }),
        };
    }
    if let Some(mut form) = form {
        if let Err(e) = service::create_group(&app.paths, &name) {
            return Some(Modal::GroupInput {
                form: Some(form),
                rename_from: None,
                value: name,
                error: Some(t!("panel.group.create_failed", error = e).to_string()),
            });
        }
        form.group = name.clone();
        if !form.known_groups.iter().any(|g| g == &name) {
            form.known_groups.push(name.clone());
            form.known_groups.sort_by_key(|a| a.to_lowercase());
        }
        if !app.groups.iter().any(|g| g == &name) {
            app.groups.push(name);
            app.groups.sort_by_key(|a| a.to_lowercase());
        }
        form.focus = F_GROUP;
        return Some(Modal::Form(form));
    }
    None
}

fn execute_group_delete_with_hosts(app: &mut App, group: &str) {
    let aliases: Vec<String> = app
        .hosts_map
        .values()
        .filter(|h| h.group.as_deref() == Some(group))
        .map(|h| h.alias.clone())
        .collect();
    match crate::service::delete_group_and_hosts(&app.paths, group) {
        Ok(count) => {
            if matches!(&app.group_filter, GroupFilter::Group(g) if g == group) {
                app.group_filter = GroupFilter::All;
            }
            app.collapsed_groups.remove(&Some(group.to_string()));
            let external = crate::external::scan_external_hosts(&app.paths);
            let hidden_aliases: Vec<String> = aliases
                .into_iter()
                .filter(|alias| external.hosts.contains_key(alias))
                .collect();
            if !hidden_aliases.is_empty() {
                let (mut hidden, scanned) =
                    storage::load_external_state(&app.paths).unwrap_or_default();
                for alias in hidden_aliases {
                    hidden.insert(alias);
                }
                let _ = storage::save_external_state(&app.paths, &hidden, scanned);
            }
            app.refresh_data(None);
            app.toast(
                ToastLevel::Ok,
                t!(
                    "panel.group.deleted_with_hosts",
                    group = group,
                    count = count
                )
                .to_string(),
            );
        }
        Err(e) => app.toast(
            ToastLevel::Error,
            t!("panel.group.delete_failed", error = e).to_string(),
        ),
    }
}

fn execute_group_delete(app: &mut App, group: &str) {
    match service::delete_group(&app.paths, group) {
        Ok(_) => {
            if matches!(&app.group_filter, GroupFilter::Group(g) if g == group) {
                app.group_filter = GroupFilter::All;
            }
            app.collapsed_groups.remove(&Some(group.to_string()));
            app.refresh_data(None);
            app.toast(
                ToastLevel::Ok,
                t!("panel.group.deleted", group = group).to_string(),
            );
        }
        Err(e) => app.toast(
            ToastLevel::Error,
            t!("panel.group.delete_failed", error = e).to_string(),
        ),
    }
}

fn handle_modal_key(app: &mut App, modal: Modal, key: KeyEvent) -> Option<Modal> {
    match modal {
        Modal::Form(form) => handle_form_key(app, form, key),
        Modal::Settings(state) => handle_settings_key(app, state, key),
        Modal::Help => {
            if matches!(
                key.code,
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char('q') | KeyCode::Char('?')
            ) {
                None
            } else {
                match key.code {
                    KeyCode::Up | KeyCode::Char('k') => {
                        app.help_scroll = app.help_scroll.saturating_sub(1);
                    }
                    KeyCode::Down | KeyCode::Char('j') => {
                        app.help_scroll = app.help_scroll.saturating_add(1);
                    }
                    KeyCode::PageUp => {
                        app.help_scroll = app.help_scroll.saturating_sub(10);
                    }
                    KeyCode::PageDown => {
                        app.help_scroll = app.help_scroll.saturating_add(10);
                    }
                    KeyCode::Home => {
                        app.help_scroll = 0;
                    }
                    KeyCode::End => {
                        app.help_scroll = u16::MAX;
                    }
                    _ => {}
                }
                Some(Modal::Help)
            }
        }
        Modal::HostKeyConfirm {
            prompt,
            mut form,
            focus,
        } => match key.code {
            KeyCode::Esc | KeyCode::Char('n') | KeyCode::Char('N') => {
                form.test_result = None;
                Some(Modal::Form(form))
            }
            KeyCode::Enter | KeyCode::Char('y') | KeyCode::Char('Y') => {
                if focus == 1 {
                    form.test_result = None;
                    Some(Modal::Form(form))
                } else {
                    confirm_host_keys(app, prompt, form)
                }
            }
            KeyCode::Left
            | KeyCode::Up
            | KeyCode::BackTab
            | KeyCode::Right
            | KeyCode::Down
            | KeyCode::Tab => Some(Modal::HostKeyConfirm {
                prompt,
                form,
                focus: 1 - focus.min(1),
            }),
            _ => Some(Modal::HostKeyConfirm {
                prompt,
                form,
                focus,
            }),
        },
        Modal::Message { title, message, .. } => {
            if matches!(key.code, KeyCode::Esc | KeyCode::Enter | KeyCode::Char(' ')) {
                None
            } else {
                Some(Modal::Message {
                    title,
                    message,
                    focus: 0,
                })
            }
        }
        Modal::Error {
            title,
            message,
            back,
        } => {
            if matches!(
                key.code,
                KeyCode::Esc | KeyCode::Enter | KeyCode::Char(' ') | KeyCode::Char('q')
            ) {
                back.map(|b| *b)
            } else {
                Some(Modal::Error {
                    title,
                    message,
                    back,
                })
            }
        }
        Modal::DeleteConfirm {
            host_id,
            alias,
            focus,
        } => {
            let n = 2usize;
            match key.code {
                KeyCode::Esc => None,
                KeyCode::Left | KeyCode::Up | KeyCode::BackTab => Some(Modal::DeleteConfirm {
                    host_id,
                    alias,
                    focus: (focus + n - 1) % n,
                }),
                KeyCode::Right | KeyCode::Down | KeyCode::Tab => Some(Modal::DeleteConfirm {
                    host_id,
                    alias,
                    focus: (focus + 1) % n,
                }),
                KeyCode::Enter => {
                    if focus == 1 {
                        delete_confirmed(app, &host_id, &alias);
                        None
                    } else {
                        None
                    }
                }
                _ => Some(Modal::DeleteConfirm {
                    host_id,
                    alias,
                    focus,
                }),
            }
        }
        Modal::Conflict {
            mut form,
            alias,
            focus,
        } => {
            let n = 3usize;
            match key.code {
                KeyCode::Esc => {
                    form.focus = F_ALIAS;
                    Some(Modal::Form(form))
                }
                KeyCode::Left | KeyCode::Up | KeyCode::BackTab => Some(Modal::Conflict {
                    form,
                    alias,
                    focus: (focus + n - 1) % n,
                }),
                KeyCode::Right | KeyCode::Down | KeyCode::Tab => Some(Modal::Conflict {
                    form,
                    alias,
                    focus: (focus + 1) % n,
                }),
                KeyCode::Enter => match focus {
                    0 | 1 => {
                        form.focus = F_ALIAS;
                        Some(error_modal(
                            error_title(),
                            t!("panel.error.alias_conflict", alias = alias).to_string(),
                            Some(Modal::Form(form)),
                        ))
                    }
                    2 => {
                        let base = form.alias.trim().trim_end_matches('-').to_string();
                        let mut idx = 2u32;
                        let candidate = loop {
                            let c = format!("{base}-{idx}");
                            if !alias_exists(app, &c) {
                                break c;
                            }
                            idx += 1;
                            if idx > 999 {
                                break format!("{base}-{}", uuid::Uuid::new_v4().simple());
                            }
                        };
                        form.alias = candidate;
                        form.existing_id = None;
                        form.credentials_initial = CredentialsState::default();
                        return submit_form(app, form);
                    }
                    _ => Some(Modal::Conflict { form, alias, focus }),
                },
                _ => Some(Modal::Conflict { form, alias, focus }),
            }
        }
        Modal::DirtyConfirm { form, focus } => {
            let n = 2usize;
            match key.code {
                KeyCode::Esc => Some(Modal::Form(form)),
                KeyCode::Left | KeyCode::Up | KeyCode::BackTab => Some(Modal::DirtyConfirm {
                    form,
                    focus: (focus + n - 1) % n,
                }),
                KeyCode::Right | KeyCode::Down | KeyCode::Tab => Some(Modal::DirtyConfirm {
                    form,
                    focus: (focus + 1) % n,
                }),
                KeyCode::Enter => {
                    if focus == 1 {
                        None
                    } else {
                        Some(Modal::Form(form))
                    }
                }
                _ => Some(Modal::DirtyConfirm { form, focus }),
            }
        }
        Modal::GroupInput {
            form,
            rename_from,
            mut value,
            error,
        } => match key.code {
            KeyCode::Esc => form.map(Modal::Form),
            KeyCode::Enter => submit_group_input(app, form, rename_from, value),
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                Some(Modal::GroupInput {
                    form,
                    rename_from,
                    value: String::new(),
                    error: None,
                })
            }
            KeyCode::Backspace => {
                value.pop();
                Some(Modal::GroupInput {
                    form,
                    rename_from,
                    value,
                    error,
                })
            }
            KeyCode::Char(c) if !c.is_control() => {
                value.push(c);
                Some(Modal::GroupInput {
                    form,
                    rename_from,
                    value,
                    error: None,
                })
            }
            _ => Some(Modal::GroupInput {
                form,
                rename_from,
                value,
                error,
            }),
        },
        Modal::GroupDeleteConfirm {
            group,
            count,
            focus,
            delete_hosts,
        } => {
            let n = if count > 0 { 3usize } else { 2usize };
            let keep = |focus: usize, delete_hosts: bool| {
                Some(Modal::GroupDeleteConfirm {
                    group: group.clone(),
                    count,
                    focus,
                    delete_hosts,
                })
            };
            match key.code {
                KeyCode::Esc => None,
                KeyCode::Tab => keep((focus.min(n - 1) + 1) % n, delete_hosts),
                KeyCode::BackTab => keep((focus.min(n - 1) + n - 1) % n, delete_hosts),
                KeyCode::Left | KeyCode::Up => {
                    if count > 0 && focus == 0 {
                        keep(0, false)
                    } else {
                        keep((focus.min(n - 1) + n - 1) % n, delete_hosts)
                    }
                }
                KeyCode::Right | KeyCode::Down => {
                    if count > 0 && focus == 0 {
                        keep(0, true)
                    } else {
                        keep((focus.min(n - 1) + 1) % n, delete_hosts)
                    }
                }
                KeyCode::Char(' ') if count > 0 && focus == 0 => keep(0, !delete_hosts),
                KeyCode::Enter => {
                    if count > 0 {
                        match focus.min(2) {
                            0 => keep(0, !delete_hosts),
                            1 => None,
                            2 => {
                                if delete_hosts {
                                    execute_group_delete_with_hosts(app, &group);
                                } else {
                                    execute_group_delete(app, &group);
                                }
                                None
                            }
                            _ => keep(focus, delete_hosts),
                        }
                    } else if focus.min(1) == 1 {
                        execute_group_delete(app, &group);
                        None
                    } else {
                        None
                    }
                }
                _ => keep(focus.min(n - 1), delete_hosts),
            }
        }
    }
}

fn alias_exists(app: &App, alias: &str) -> bool {
    let managed = app.hosts_map.values().any(|h| h.alias == alias);
    let external = app.external_map.contains_key(alias) && !managed;
    managed || external
}

fn delete_confirmed(app: &mut App, host_id: &str, alias: &str) {
    match service::delete_host(&app.paths, host_id) {
        Ok(Some(_)) => {
            // If this host came from ~/.ssh/config, remember to skip it on the
            // next external import so Delete actually removes it from the list.
            let external = crate::external::scan_external_hosts(&app.paths);
            if external.hosts.contains_key(alias) {
                let (mut hidden, scanned) =
                    storage::load_external_state(&app.paths).unwrap_or_default();
                hidden.insert(alias.to_string());
                let _ = storage::save_external_state(&app.paths, &hidden, scanned);
            }
            app.refresh_data(None);
            app.toast(
                ToastLevel::Ok,
                t!("panel.toast.deleted", alias = alias).to_string(),
            );
        }
        Ok(None) => {
            app.refresh_data(None);
            app.toast(ToastLevel::Info, t!("panel.toast.host_missing").to_string());
        }
        Err(e) => app.toast(
            ToastLevel::Error,
            t!("panel.toast.delete_failed", error = e).to_string(),
        ),
    }
}

fn test_error_text(result: &crate::ssh::TestResult) -> String {
    let mut text = format!("{} ({} ms)", result.summary, result.elapsed_ms);
    if result.timed_out {
        text.push_str(&format!(" {}", t!("panel.form.timeout")));
    }
    let detail = result.detail.trim();
    if !detail.is_empty() && detail != result.summary {
        text.push('\n');
        text.push_str(detail);
    }
    text
}

fn copy_test_error(app: &mut App, form: &FormState) {
    let Some(result) = form.test_result.as_ref() else {
        return;
    };
    let text = test_error_text(result);
    match current().clipboard().write(&text) {
        Ok(()) => app.toast(
            ToastLevel::Ok,
            t!("panel.toast.copy_error_done").to_string(),
        ),
        Err(e) => app.toast(
            ToastLevel::Error,
            t!("panel.toast.copy_error_failed", error = e).to_string(),
        ),
    }
}

fn handle_modal_button(app: &mut App, modal: Modal, btn: Btn) -> Option<Modal> {
    match modal {
        Modal::GroupInput {
            form,
            rename_from,
            value,
            error,
        } => match btn {
            Btn::FormSave => submit_group_input(app, form, rename_from, value),
            Btn::FormCancel => form.map(Modal::Form),
            _ => Some(Modal::GroupInput {
                form,
                rename_from,
                value,
                error,
            }),
        },
        Modal::GroupDeleteConfirm {
            group,
            count,
            focus,
            delete_hosts,
        } => match btn {
            Btn::GroupDeleteConfirm => {
                if count > 0 && delete_hosts {
                    execute_group_delete_with_hosts(app, &group);
                } else {
                    execute_group_delete(app, &group);
                }
                None
            }
            Btn::DeleteCancel => None,
            _ => Some(Modal::GroupDeleteConfirm {
                group,
                count,
                focus,
                delete_hosts,
            }),
        },
        Modal::DeleteConfirm { host_id, alias, .. } => match btn {
            Btn::DeleteConfirm => {
                delete_confirmed(app, &host_id, &alias);
                None
            }
            Btn::DeleteCancel => None,
            _ => Some(Modal::DeleteConfirm {
                host_id,
                alias,
                focus: 0,
            }),
        },
        Modal::Conflict {
            mut form, alias, ..
        } => match btn {
            Btn::ConflictBack => {
                form.focus = F_ALIAS;
                Some(Modal::Form(form))
            }
            Btn::ConflictRename => {
                form.focus = F_ALIAS;
                Some(error_modal(
                    error_title(),
                    t!("panel.error.alias_conflict", alias = alias).to_string(),
                    Some(Modal::Form(form)),
                ))
            }
            Btn::ConflictCopy => {
                let base = form.alias.trim().trim_end_matches('-').to_string();
                let mut idx = 2u32;
                let candidate = loop {
                    let c = format!("{base}-{idx}");
                    if !alias_exists(app, &c) {
                        break c;
                    }
                    idx += 1;
                    if idx > 999 {
                        break format!("{base}-{}", uuid::Uuid::new_v4().simple());
                    }
                };
                form.alias = candidate;
                form.existing_id = None;
                form.credentials_initial = CredentialsState::default();
                submit_form(app, form)
            }
            _ => Some(Modal::Conflict {
                form,
                alias,
                focus: 0,
            }),
        },
        Modal::DirtyConfirm { form, .. } => match btn {
            Btn::DirtyDiscard => None,
            Btn::DirtyCancel => Some(Modal::Form(form)),
            _ => Some(Modal::DirtyConfirm { form, focus: 0 }),
        },
        Modal::HostKeyConfirm {
            prompt, mut form, ..
        } => match btn {
            Btn::HostKeyConfirm => confirm_host_keys(app, prompt, form),
            Btn::HostKeyCancel => {
                form.test_result = None;
                Some(Modal::Form(form))
            }
            _ => Some(Modal::HostKeyConfirm {
                prompt,
                form,
                focus: 0,
            }),
        },
        Modal::Message { title, message, .. } => match btn {
            Btn::MessageOk => None,
            _ => Some(Modal::Message {
                title,
                message,
                focus: 0,
            }),
        },
        Modal::Error {
            title,
            message,
            back,
        } => match btn {
            Btn::MessageOk => back.map(|b| *b),
            _ => Some(Modal::Error {
                title,
                message,
                back,
            }),
        },
        Modal::Help => match btn {
            Btn::HelpClose => None,
            _ => Some(Modal::Help),
        },
        Modal::Settings(state) => match btn {
            Btn::SettingsSave => save_settings_modal(app, &state),
            Btn::SettingsReset => stage_settings_reset(app, &state),
            Btn::SettingsCancel => None,
            _ => Some(Modal::Settings(state)),
        },
        Modal::Form(mut form) => match btn {
            Btn::FormSave => submit_form(app, form),
            Btn::FormTest => {
                if let Some(err) = start_test_connection(app, &mut form) {
                    return Some(err);
                }
                Some(Modal::Form(form))
            }
            Btn::FormCopyError => {
                copy_test_error(app, &form);
                Some(Modal::Form(form))
            }
            Btn::FormCancel => {
                if form.is_dirty() {
                    Some(Modal::DirtyConfirm { form, focus: 0 })
                } else {
                    None
                }
            }
            _ => Some(Modal::Form(form)),
        },
    }
}

fn handle_form_field_click(app: &mut App, mut form: FormState, idx: usize) -> Option<Modal> {
    if idx >= FIELD_COUNT {
        return Some(Modal::Form(form));
    }
    form.focus = idx;
    app.select = open_form_select(&form, idx);
    Some(Modal::Form(form))
}

fn handle_settings_field_click(
    app: &mut App,
    mut state: SettingsState,
    idx: usize,
) -> Option<Modal> {
    if !settings_visible_items(&state).contains(&idx) {
        return Some(Modal::Settings(state));
    }
    state.focus = idx;
    settings_fix_focus(&mut state);
    app.select = open_settings_select(&state, idx);
    Some(Modal::Settings(state))
}

/// Apply the persisted UI language. Unit tests share one global rust-i18n
/// locale and run in parallel, so they keep the default locale untouched.
fn apply_panel_language(language: &str) {
    #[cfg(not(test))]
    crate::i18n::apply_configured_language(language);
    #[cfg(test)]
    let _ = language;
}

fn open_settings_modal(app: &mut App) {
    let eff = &app.settings.effective;
    let state = SettingsState {
        panel_layout: eff.panel_layout.clone(),
        panel_ratio: format!("{:.2}", eff.panel_ratio),
        overlay_ratio: format!("{:.2}", eff.overlay_ratio),
        open_mode: eff.open_mode.clone(),
        auto_import_external: eff.auto_import_external,
        jump_on_open: eff.jump_on_open,
        confirm_delete: eff.confirm_delete,
        show_key_hints: eff.show_key_hints,
        language: eff.language.clone(),
        reset_pending: false,
        focus: 0,
        error: None,
    };
    app.modal = Some(Modal::Settings(state));
}

fn handle_main_key(app: &mut App, key: KeyEvent) {
    if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
        app.request_close();
        return;
    }
    if app.search_mode {
        match key.code {
            KeyCode::Esc => {
                app.search_mode = false;
                app.search.clear();
                app.group_filter = GroupFilter::All;
                app.source_filter = SourceFilter::All;
                app.rebuild_rows(None);
            }
            KeyCode::Enter => {
                app.search_mode = false;
                app.rebuild_rows(None);
            }
            KeyCode::Backspace => {
                app.search.pop();
                app.rebuild_rows(None);
            }
            KeyCode::Char('u') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                app.search.clear();
                app.rebuild_rows(None);
            }
            KeyCode::Char(c) if !c.is_control() => {
                app.search.push(c);
                app.rebuild_rows(None);
            }
            _ => {}
        }
        return;
    }
    match key.code {
        KeyCode::Char('j') | KeyCode::Down => app.move_selection(1),
        KeyCode::Char('k') | KeyCode::Up => app.move_selection(-1),
        KeyCode::Home => {
            app.selected = app
                .rows
                .iter()
                .position(|r| !app.row_hidden_by_collapse(r))
                .unwrap_or(app.rows.len());
            app.list_scroll = 0;
        }
        KeyCode::End => {
            if !app.rows.is_empty() {
                app.selected = app
                    .rows
                    .iter()
                    .rposition(|r| !app.row_hidden_by_collapse(r))
                    .unwrap_or(app.rows.len());
            }
        }
        KeyCode::PageDown => app.move_selection(10),
        KeyCode::PageUp => app.move_selection(-10),
        KeyCode::Enter => app.connect_selected(),
        KeyCode::Char('/') => {
            app.search_mode = true;
            app.hits.clear();
        }
        KeyCode::Char('n') => {
            let group = match &app.group_filter {
                GroupFilter::Group(g) => Some(g.clone()),
                _ => None,
            };
            let form = app.new_form(group);
            app.modal = Some(Modal::Form(form));
        }
        KeyCode::Char('i') => app.scan_external_now(),
        KeyCode::Char('e') => app.open_form_for_selected(),
        KeyCode::Char('d') => app.request_delete(),
        KeyCode::Char('c') => app.copy_selected_external(),
        KeyCode::Char('h') => app.hide_selected_external(),
        KeyCode::Char('H') => app.restore_hidden_external(),
        KeyCode::Char('z') => app.toggle_selected_group_collapse(),
        KeyCode::Char('x') => app.cycle_source(),
        KeyCode::Char('s') => {
            open_settings_modal(app);
        }
        KeyCode::Char('l') => app.switch_layout_toggle(),
        KeyCode::Char('?') => {
            app.help_scroll = 0;
            app.modal = Some(Modal::Help);
        }
        KeyCode::Esc => {
            if !app.search.is_empty() {
                app.search.clear();
                app.rebuild_rows(None);
            } else if app.group_filter != GroupFilter::All || app.source_filter != SourceFilter::All
            {
                app.group_filter = GroupFilter::All;
                app.source_filter = SourceFilter::All;
                app.rebuild_rows(None);
                app.fix_selected_visible();
            } else {
                app.request_close();
            }
        }
        KeyCode::Char('q') => app.request_close(),
        _ => {}
    }
}

fn handle_button(app: &mut App, btn: Btn) {
    match btn {
        Btn::GroupCycle => {
            app.group_filter = GroupFilter::All;
            app.rebuild_rows(None);
            app.fix_selected_visible();
        }
        Btn::SourceCycle => app.cycle_source(),
        Btn::Search => {
            app.search_mode = true;
            app.hits.clear();
        }
        Btn::SearchClear => {
            app.search.clear();
            app.rebuild_rows(None);
        }
        Btn::New => {
            let group = match &app.group_filter {
                GroupFilter::Group(g) => Some(g.clone()),
                _ => None,
            };
            let form = app.new_form(group);
            app.modal = Some(Modal::Form(form));
        }
        Btn::Layout => app.switch_layout_toggle(),
        Btn::Settings => {
            open_settings_modal(app);
        }
        Btn::Help => {
            app.help_scroll = 0;
            app.modal = Some(Modal::Help);
        }
        Btn::Close => app.request_close(),
        _ => {}
    }
}

fn hit_at(app: &App, col: u16, row: u16) -> Option<HitAction> {
    for (rect, action) in &app.hits {
        if col >= rect.x && col < rect.x + rect.width && row >= rect.y && row < rect.y + rect.height
        {
            return Some(action.clone());
        }
    }
    None
}

fn apply_select_choice(app: &mut App, modal: Modal, option_idx: usize) -> Option<Modal> {
    let sel = app.select.take();
    match (modal, sel) {
        (Modal::Settings(mut state), Some(sel)) => {
            if let Some((value, _)) = sel.options.get(option_idx) {
                settings_apply_select(&mut state, sel.field, value);
                state.focus = sel.field;
            }
            Some(Modal::Settings(state))
        }
        (Modal::Form(mut form), Some(sel)) => {
            if let Some((value, _)) = sel.options.get(option_idx) {
                if sel.field == F_GROUP && value == GROUP_NEW_VALUE {
                    return Some(Modal::GroupInput {
                        form: Some(form),
                        rename_from: None,
                        value: String::new(),
                        error: None,
                    });
                }
                form_apply_select(&mut form, sel.field, value);
                form.focus = sel.field;
            }
            Some(Modal::Form(form))
        }
        (other, _) => Some(other),
    }
}

fn open_select_field(app: &mut App, modal: Modal, field: usize) -> Option<Modal> {
    match modal {
        Modal::Settings(mut state) => {
            if settings_visible_items(&state).contains(&field) {
                state.focus = field;
                settings_fix_focus(&mut state);
                app.select = open_settings_select(&state, field);
            }
            Some(Modal::Settings(state))
        }
        Modal::Form(mut form) => {
            if field < FIELD_COUNT {
                form.focus = field;
                app.select = open_form_select(&form, field);
            }
            Some(Modal::Form(form))
        }
        other => Some(other),
    }
}

fn handle_mouse(app: &mut App, kind: MouseEventKind, col: u16, row: u16) {
    app.mouse_pos = Some((col, row));
    match kind {
        MouseEventKind::Moved => {}
        MouseEventKind::ScrollDown => match app.modal.as_ref() {
            None => app.move_selection(1),
            Some(Modal::Help) => {
                app.help_scroll = app.help_scroll.saturating_add(HELP_WHEEL_STEP);
            }
            Some(_) => {}
        },
        MouseEventKind::ScrollUp => match app.modal.as_ref() {
            None => app.move_selection(-1),
            Some(Modal::Help) => {
                app.help_scroll = app.help_scroll.saturating_sub(HELP_WHEEL_STEP);
            }
            Some(_) => {}
        },
        MouseEventKind::Down(MouseButton::Left) => {
            let hit = hit_at(app, col, row);
            if app.modal.is_none() && app.search_mode {
                let inside_search = matches!(
                    hit.as_ref(),
                    Some(HitAction::Button(Btn::Search))
                        | Some(HitAction::Button(Btn::SearchClear))
                );
                if !inside_search {
                    app.search_mode = false;
                    app.rebuild_rows(None);
                }
            }
            let Some(hit) = hit else {
                // Clicking empty space outside any widget still dismisses an open select popup.
                if app.select.is_some() {
                    app.select = None;
                }
                return;
            };
            if let Some(mut modal) = app.modal.take() {
                if app.select.is_some() {
                    app.modal = match hit {
                        HitAction::SelectOption(i) => apply_select_choice(app, modal, i),
                        HitAction::SelectField(field) => open_select_field(app, modal, field),
                        _ => {
                            // Clicking outside the dropdown closes it and is swallowed.
                            app.select = None;
                            Some(modal)
                        }
                    };
                    return;
                }
                match hit {
                    HitAction::SelectField(field) => {
                        app.modal = open_select_field(app, modal, field);
                    }
                    HitAction::SelectOption(_) => {
                        app.modal = Some(modal);
                    }
                    HitAction::Button(btn) => {
                        app.modal = handle_modal_button(app, modal, btn);
                    }
                    HitAction::GroupDeleteChoice(delete_hosts) => {
                        if let Modal::GroupDeleteConfirm {
                            delete_hosts: selected,
                            ..
                        } = &mut modal
                        {
                            *selected = delete_hosts;
                        }
                        app.modal = Some(modal);
                    }
                    HitAction::GroupToggle(_)
                    | HitAction::GroupRename(_)
                    | HitAction::GroupDelete(_) => {
                        app.modal = Some(modal);
                    }
                    HitAction::OpenRepo => {
                        open_repo_url();
                        app.modal = if matches!(&modal, Modal::Help) {
                            None
                        } else {
                            Some(modal)
                        };
                    }
                    HitAction::RowAction(_, _) => {
                        app.modal = Some(modal);
                    }
                    HitAction::ClearField(idx) => match modal {
                        Modal::Form(mut form) => {
                            if idx < FIELD_COUNT {
                                form.focus = idx;
                                if let Some(field) = form.text_mut(idx) {
                                    field.clear();
                                }
                                form.error = None;
                            }
                            app.modal = Some(Modal::Form(form));
                        }
                        Modal::Settings(mut state) => {
                            state.focus = idx;
                            if let Some(field) = settings_text_at_mut(&mut state, idx) {
                                field.clear();
                            }
                            state.error = None;
                            app.modal = Some(Modal::Settings(state));
                        }
                        Modal::GroupInput {
                            form,
                            rename_from,
                            mut value,
                            error: _,
                        } => {
                            value.clear();
                            app.modal = Some(Modal::GroupInput {
                                form,
                                rename_from,
                                value,
                                error: None,
                            });
                        }
                        other => app.modal = Some(other),
                    }
                    HitAction::Row(encoded) => {
                        if encoded >= usize::MAX - 1000 {
                            if encoded <= usize::MAX - 100 {
                                // settings field index: usize::MAX - 100 - idx
                                let idx = usize::MAX - 100 - encoded;
                                if let Modal::Settings(state) = modal {
                                    app.modal = handle_settings_field_click(app, state, idx);
                                } else {
                                    app.modal = Some(modal);
                                }
                            } else {
                                // form field index: usize::MAX - idx
                                let idx = usize::MAX - encoded;
                                if let Modal::Form(form) = modal {
                                    app.modal = handle_form_field_click(app, form, idx);
                                } else {
                                    app.modal = Some(modal);
                                }
                            }
                        } else {
                            app.modal = Some(modal);
                        }
                    }
                }
                return;
            }
            match hit {
                HitAction::SelectField(_)
                | HitAction::SelectOption(_)
                | HitAction::GroupDeleteChoice(_)
                | HitAction::ClearField(_)
                | HitAction::OpenRepo => {}
                HitAction::GroupToggle(key) => app.toggle_group_collapse(key),
                HitAction::GroupRename(group) => {
                    app.modal = Some(Modal::GroupInput {
                        form: None,
                        rename_from: Some(group.clone()),
                        value: group,
                        error: None,
                    });
                }
                HitAction::GroupDelete(group) => {
                    let count = app
                        .group_counts()
                        .0
                        .into_iter()
                        .find(|(name, _)| name == &group)
                        .map(|(_, count)| count)
                        .unwrap_or(0);
                    app.modal = Some(Modal::GroupDeleteConfirm {
                        group,
                        count,
                        focus: 0,
                        delete_hosts: false,
                    });
                }
                HitAction::Button(btn) => handle_button(app, btn),
                HitAction::RowAction(idx, action) => {
                    if idx < app.rows.len() {
                        app.selected = idx;
                        app.search_mode = false;
                        app.last_click = None;
                        match action {
                            RowAction::Edit => app.open_form_for_selected(),
                            RowAction::Delete => app.request_delete(),
                            RowAction::Copy => app.copy_selected_row(),
                            RowAction::Hide => app.hide_selected_external(),
                        }
                    }
                }
                HitAction::Row(idx) => {
                    if idx < app.rows.len() {
                        let is_double = app
                            .last_click
                            .map(|(t, i)| i == idx && t.elapsed() < Duration::from_millis(450))
                            .unwrap_or(false);
                        app.selected = idx;
                        app.search_mode = false;
                        app.last_click = Some((Instant::now(), idx));
                        if is_double {
                            app.connect_selected();
                        }
                    }
                }
            }
        }
        _ => {}
    }
}

/* ------------------------------------------------------------------ */
/* Main loop                                                           */
/* ------------------------------------------------------------------ */

fn drain_test_result(app: &mut App) {
    let Some(rx) = &app.test_rx else { return };
    match rx.try_recv() {
        Ok(result) => {
            app.test_rx = None;
            let title = if result.ok {
                t!("panel.toast.test_success_title").to_string()
            } else {
                t!("panel.toast.test_failure_title").to_string()
            };
            let mut handled = false;
            if let Some(prompt) = result.host_key.clone() {
                if let Some(Modal::Form(mut form)) = app.modal.take() {
                    form.testing = false;
                    form.test_result = Some(result.clone());
                    app.modal = Some(Modal::HostKeyConfirm {
                        prompt,
                        form,
                        focus: 0,
                    });
                    handled = true;
                }
            } else if let Some(Modal::Form(form)) = &mut app.modal {
                form.testing = false;
                form.test_result = Some(result.clone());
                handled = true;
            }
            if !handled {
                app.toast(
                    if result.ok {
                        ToastLevel::Ok
                    } else {
                        ToastLevel::Error
                    },
                    t!(
                        "panel.toast.test_result_toast",
                        title = title,
                        summary = result.summary,
                        ms = result.elapsed_ms
                    )
                    .to_string(),
                );
            }
        }
        Err(TryRecvError::Empty) => {}
        Err(TryRecvError::Disconnected) => {
            app.test_rx = None;
            if let Some(Modal::Form(form)) = &mut app.modal {
                form.testing = false;
            }
            app.toast(
                ToastLevel::Error,
                t!("panel.toast.test_worker_crashed").to_string(),
            );
        }
    }
}

fn restore_terminal_best_effort() {
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    );
}

pub fn run_panel(socket: &str, label: &str) -> i32 {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        eprintln!("{}", t!("panel.error.terminal_required"));
        return 2;
    }
    current().signals().install_shutdown_handlers();
    let paths = Paths::from_env();
    let _ = paths.ensure_data_dir();
    let mut guard = match TermGuard::enter() {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{e}");
            return 1;
        }
    };
    let prev_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        restore_terminal_best_effort();
        prev_hook(info);
    }));
    let backend = CrosstermBackend::new(io::stdout());
    let mut terminal = match Terminal::new(backend) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{}", t!("panel.error.create_terminal_failed", error = e));
            guard.restore();
            return 1;
        }
    };
    let _ = terminal.hide_cursor();
    let mut app = App::new(paths, socket, label);
    let mut last_tick = Instant::now();
    let mut search_cursor_visible = true;
    let mut search_cursor_tick = Instant::now();
    let mut was_search_mode = false;
    loop {
        if current().signals().shutdown_requested() || app.quit {
            break;
        }
        drain_test_result(&mut app);
        let cursor_busy = app.search_mode || modal_input_focused(&app);
        if cursor_busy && !was_search_mode {
            search_cursor_visible = true;
            search_cursor_tick = Instant::now();
        } else if cursor_busy && search_cursor_tick.elapsed() >= Duration::from_millis(500) {
            search_cursor_visible = !search_cursor_visible;
            search_cursor_tick = Instant::now();
        } else if !cursor_busy {
            search_cursor_visible = true;
        }
        was_search_mode = cursor_busy;
        app.search_cursor_visible = search_cursor_visible;
        if let Some(toast) = &app.toast {
            if Instant::now() >= toast.expires {
                app.toast = None;
            }
        }
        if let Err(e) = terminal.draw(|f| {
            let area = f.area();
            draw_main(f, &mut app, area);
            if app.modal.is_some() {
                draw_modal(f, &mut app, area);
            }
        }) {
            eprintln!("{}", t!("panel.error.draw_failed", error = e));
            break;
        }
        let timeout = Duration::from_millis(50);
        match event::poll(timeout) {
            Ok(true) => {
                if let Ok(ev) = event::read() {
                    match ev {
                        Event::Key(key) if key.kind == KeyEventKind::Press => {
                            if let Some(modal) = app.modal.take() {
                                app.modal = handle_modal_key(&mut app, modal, key);
                            } else {
                                handle_main_key(&mut app, key);
                            }
                            if app.search_mode {
                                search_cursor_visible = true;
                                search_cursor_tick = Instant::now();
                            }
                        }
                        Event::Mouse(mouse) => {
                            handle_mouse(&mut app, mouse.kind, mouse.column, mouse.row);
                        }
                        Event::Resize(_, _) => {}
                        _ => {}
                    }
                }
            }
            Ok(false) => {}
            Err(_) => break,
        }
        if last_tick.elapsed() > Duration::from_secs(60) {
            // Keep long-running panel responsive even if no input arrives.
            last_tick = Instant::now();
            let _ = last_tick;
        }
    }
    // If the bridge disappeared entirely, try to close the panel only when we
    // still have a usable connection; Drop handles best-effort shutdown.
    guard.restore();
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_icons() -> &'static IconSet {
        &icons::UNICODE_TEXT
    }
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn temp_paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let vars = vec![
            ("HOME".to_string(), root.to_string_lossy().into_owned()),
            (
                "REX_SSH_DATA_DIR".to_string(),
                root.join("data").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_SSH_DIR".to_string(),
                root.join("ssh").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_SSH_CONFIG".to_string(),
                root.join("ssh/config").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_INIT_LUA".to_string(),
                root.join("init.lua").to_string_lossy().into_owned(),
            ),
        ];
        (dir, Paths::resolve(&vars))
    }

    fn test_app(paths: Paths) -> App {
        let settings =
            ResolvedSettings::load(&paths, SettingsPatch::default()).unwrap_or_else(|_| {
                ResolvedSettings {
                    setup: Default::default(),
                    file: Default::default(),
                    effective: Default::default(),
                }
            });
        let mut app = App {
            paths,
            settings,
            keyring: KeyringStatus {
                available: true,
                message: "test".into(),
            },
            include_active: false,
            hosts_map: BTreeMap::new(),
            external_map: BTreeMap::new(),
            hidden_external: BTreeSet::new(),
            manual_external_scan: false,
            rows: Vec::new(),
            groups: Vec::new(),
            group_filter: GroupFilter::All,
            collapsed_groups: BTreeSet::new(),
            source_filter: SourceFilter::All,
            search: String::new(),
            search_mode: false,
            search_cursor_visible: true,
            selected: 0,
            list_scroll: 0,
            modal: None,
            select: None,
            toast: None,
            hits: Vec::new(),
            bridge: BridgeClient::new("/tmp/rex-ssh-panel-nonexistent-test.sock"),
            label: "rex-ssh".into(),
            client_started_at: Instant::now(),
            mouse_pos: None,
            last_click: None,
            test_rx: None,
            help_scroll: 0,
            quit: false,
        };
        app.refresh_data(None);
        app
    }

    fn render_text(app: &mut App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal
            .draw(|f| {
                let area = f.area();
                draw_main(f, app, area);
                if app.modal.is_some() {
                    draw_modal(f, app, area);
                }
            })
            .unwrap();
        let buf = terminal.backend().buffer();
        let mut out = String::new();
        for y in 0..height {
            let mut x = 0u16;
            while x < width {
                let sym = buf.cell((x, y)).map(|c| c.symbol()).unwrap_or(" ");
                out.push_str(sym);
                let span = UnicodeWidthStr::width(sym).max(1) as u16;
                x = x.saturating_add(span);
            }
            out.push('\n');
        }
        out
    }

    fn seed_hosts(paths: &Paths) {
        service::ensure_ready(paths).unwrap();
        let mut prod = HostRecord::new("prod", "10.0.0.1");
        prod.user = Some("deploy".into());
        prod.group = Some("web".into());
        prod.tags = vec!["db".into(), "prod".into()];
        prod.notes = "production db".into();
        service::create_host(paths, &prod).unwrap();
        let mut stage = HostRecord::new("staging", "10.0.0.2");
        stage.group = Some("edge".into());
        service::create_host(paths, &stage).unwrap();
        let mut ext_dir = paths.ssh_dir.clone();
        std::fs::create_dir_all(&ext_dir).unwrap();
        let mut content = std::fs::read_to_string(&paths.ssh_config).unwrap_or_default();
        content.push_str("Host legacy\n  HostName 192.168.1.5\n  User ops\n");
        std::fs::write(&paths.ssh_config, content).unwrap();
        ext_dir.push("dummy");
    }

    fn press_key(app: &mut App, key: KeyEvent) {
        if let Some(modal) = app.modal.take() {
            app.modal = handle_modal_key(app, modal, key);
        } else {
            handle_main_key(app, key);
        }
    }

    #[test]
    fn renders_list_and_filters_without_panicking() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        assert_eq!(app.rows.len(), 2);
        let text = render_text(&mut app, 100, 30);
        assert!(text.contains("prod"), "missing prod: {text}");
        assert!(text.contains("staging"));
        assert!(!text.contains("legacy"));
        assert!(!text.contains("rex-ssh"));

        // Auto-import is off by default; `i` performs a one-time scan.
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('i'), KeyModifiers::NONE),
        );
        assert_eq!(app.rows.len(), 3);
        let text = render_text(&mut app, 100, 30);
        assert!(text.contains("legacy"));

        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
        );
        assert!(app.search_mode);
        for ch in "production".chars() {
            press_key(
                &mut app,
                KeyEvent::new(KeyCode::Char(ch), KeyModifiers::NONE),
            );
        }
        assert_eq!(app.rows.len(), 1);
        // Enter closes the input but keeps the query filter.
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.search_mode);
        assert_eq!(app.search, "production");
        assert_eq!(app.rows.len(), 1);
        // Re-enter search; Esc clears the query and closes the input.
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('/'), KeyModifiers::NONE),
        );
        press_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(!app.search_mode);
        assert!(app.search.is_empty());
        assert_eq!(app.rows.len(), 3);
    }

    #[test]
    fn search_control_sits_on_right_side_of_header() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let text = render_text(&mut app, 100, 30);
        let search_icon = test_icons().get(Icon::Search);
        let layout_label = t!("panel.main.layout").to_string();
        let header = text
            .lines()
            .find(|line| line.contains(&layout_label))
            .expect("header row");
        for key in ["panel.main.new", "panel.main.layout", "panel.main.settings"] {
            let label = match key {
                "panel.main.new" => t!("panel.main.new").to_string(),
                "panel.main.layout" => t!("panel.main.layout").to_string(),
                _ => t!("panel.main.settings").to_string(),
            };
            assert!(header.contains(&label), "missing {key}: {header}");
        }
        assert!(
            header.contains(&t!("panel.main.search_label").to_string()),
            "search button should show its label like other header buttons: {header}"
        );
        for icon in [Icon::New, Icon::LayoutOverlay, Icon::Settings, Icon::Search] {
            assert!(
                header.contains(test_icons().get(icon)),
                "missing header icon {icon:?}: {header}"
            );
        }
        assert!(
            !app.hits
                .iter()
                .any(|(_, hit)| matches!(hit, HitAction::Button(Btn::Close))),
            "header close button removed"
        );
        let settings_pos = header
            .find(&t!("panel.main.settings").to_string())
            .expect("settings label");
        let search_pos = header
            .find(&t!("panel.main.search_label").to_string())
            .expect("search label");
        assert!(
            settings_pos < search_pos,
            "search should follow settings: {header}"
        );
        app.settings.effective.panel_layout = "sidecar".into();
        let text = render_text(&mut app, 100, 30);
        let header = text
            .lines()
            .find(|line| line.contains(&layout_label))
            .expect("header row");
        assert!(!header.contains(test_icons().get(Icon::Close)), "{header}");
        app.settings.effective.panel_layout = "overlay".into();
        app.search_mode = true;
        app.rebuild_rows(None);
        let text = render_text(&mut app, 100, 30);
        let lines: Vec<&str> = text.lines().collect();
        let header_idx = lines
            .iter()
            .position(|line| line.contains('[') && line.contains(search_icon))
            .expect("header row");
        let header = lines[header_idx];
        assert!(header.contains(test_icons().get(Icon::Close)), "{header}");
        assert!(header.contains(']'), "{header}");
        assert!(!header.contains("rex-ssh"), "{header}");
        let before_input = header.split('[').next().unwrap_or(header);
        assert!(
            !before_input.contains(&t!("panel.main.search_label").to_string()),
            "search label should hide once the input is active: {header}"
        );
        app.search = "production".into();
        app.rebuild_rows(None);
        app.search_cursor_visible = true;
        let text = render_text(&mut app, 100, 30);
        let header = text
            .lines()
            .find(|line| line.contains("production"))
            .expect("header search input");
        assert!(!header.contains("rex-ssh"), "{header}");
        assert!(header.contains("production▏"), "{header}");
        assert!(
            !header.contains(&t!("panel.main.search_label").to_string()),
            "{header}"
        );
        app.search_cursor_visible = false;
        let text = render_text(&mut app, 100, 30);
        let header = text
            .lines()
            .find(|line| line.contains("production"))
            .expect("header search input");
        assert!(!header.contains('▏'), "{header}");
        assert!(header.contains("production"), "{header}");
    }

    #[test]
    fn header_layout_icon_tracks_panel_layout() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let search_icon = test_icons().get(Icon::Search);

        app.settings.effective.panel_layout = "sidecar".into();
        let text = render_text(&mut app, 60, 30);
        let header = text
            .lines()
            .find(|line| line.contains(search_icon))
            .expect("header row");
        assert!(header.contains(test_icons().get(Icon::Layout)), "{header}");
        assert!(
            !header.contains(test_icons().get(Icon::LayoutOverlay)),
            "{header}"
        );

        app.settings.effective.panel_layout = "overlay".into();
        let text = render_text(&mut app, 60, 30);
        let header = text
            .lines()
            .find(|line| line.contains(search_icon))
            .expect("header row");
        assert!(
            header.contains(test_icons().get(Icon::LayoutOverlay)),
            "{header}"
        );
        assert!(!header.contains(test_icons().get(Icon::Layout)), "{header}");
    }

    #[test]
    fn compact_header_spacing_matches_all_controls() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let text = render_text(&mut app, 60, 30);
        let expected = format!(
            "{}  {}  {}  {}",
            test_icons().get(Icon::New),
            test_icons().get(Icon::LayoutOverlay),
            test_icons().get(Icon::Settings),
            test_icons().get(Icon::Search)
        );
        assert!(
            text.contains(&expected),
            "missing compact header {expected:?}:\n{text}"
        );
    }

    #[test]
    fn clicking_outside_search_closes_input_and_keeps_query() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        app.search_mode = true;
        app.search = "production".into();
        app.rebuild_rows(None);
        render_text(&mut app, 100, 30);
        let (col, row) = (1u16..99)
            .flat_map(|c| (1u16..29).map(move |r| (c, r)))
            .find(|(c, r)| hit_at(&app, *c, *r).is_none())
            .expect("blank area");
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), col, row);
        assert!(!app.search_mode);
        assert_eq!(app.search, "production");
        assert_eq!(app.rows.len(), 1);
    }

    #[test]
    fn settings_modal_includes_language_control() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        handle_button(&mut app, Btn::Settings);
        let text = render_text(&mut app, 100, 30);
        assert!(
            text.contains(t!("panel.settings.language").as_ref()),
            "{text}"
        );
        assert!(
            text.contains(&format!("[ {} ▾ ]", t!("panel.settings.language_auto"))),
            "{text}"
        );
        let Some(Modal::Settings(mut state)) = app.modal.clone() else {
            panic!("settings modal should be open");
        };
        state.focus = S_LANGUAGE;
        settings_toggle_focus(&mut state);
        assert_eq!(state.language, "zh-CN");
        settings_toggle_focus(&mut state);
        assert_eq!(state.language, "en-US");
        settings_toggle_focus(&mut state);
        assert_eq!(state.language, "auto");
        // Clicking the language row opens the select box on the current value.
        let state = match app.modal.take().unwrap() {
            Modal::Settings(state) => state,
            _ => unreachable!(),
        };
        let modal = handle_settings_field_click(&mut app, state, S_LANGUAGE).unwrap();
        let Modal::Settings(state) = modal else {
            panic!("settings modal should remain open");
        };
        assert_eq!(state.focus, S_LANGUAGE);
        assert_eq!(state.language, "auto");
        let sel = app.select.clone().expect("select box should open");
        assert_eq!(sel.field, S_LANGUAGE);
        assert_eq!(sel.options[sel.current].0, "auto");
        // Down highlights the next option, Enter applies it and closes the box.
        let modal = handle_settings_key(
            &mut app,
            state,
            KeyEvent::new(KeyCode::Down, KeyModifiers::NONE),
        )
        .unwrap();
        let Modal::Settings(state) = modal else {
            panic!("settings modal should remain open");
        };
        let modal = handle_settings_key(
            &mut app,
            state,
            KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE),
        )
        .unwrap();
        let Modal::Settings(state) = modal else {
            panic!("settings modal should remain open");
        };
        assert!(app.select.is_none());
        assert_eq!(state.language, "zh-CN");
    }

    #[test]
    fn settings_ratio_field_follows_layout() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        handle_button(&mut app, Btn::Settings);
        let sidecar_label = t!("panel.settings.ratio", min = "0.05", max = "0.90").to_string();
        let overlay_label =
            t!("panel.settings.overlay_ratio", min = "0.05", max = "0.90").to_string();
        assert!(overlay_label.contains("0.90"), "label: {overlay_label}");
        assert!(sidecar_label.contains("0.90"), "label: {sidecar_label}");
        let text = render_text(&mut app, 100, 30);
        assert!(text.contains(&overlay_label), "{text}");
        assert!(!text.contains(&sidecar_label), "{text}");

        // Overlay layout: layout -> overlay ratio -> language -> open mode.
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        match &app.modal {
            Some(Modal::Settings(state)) => assert_eq!(state.focus, S_LANGUAGE),
            _ => panic!("settings modal missing"),
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        match &app.modal {
            Some(Modal::Settings(state)) => assert_eq!(state.focus, S_OPEN_MODE),
            _ => panic!("settings modal missing"),
        }

        // Switch to sidecar: only the sidecar ratio row is shown and in tab order.
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_LAYOUT;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        let text = render_text(&mut app, 100, 30);
        assert!(text.contains(&sidecar_label), "{text}");
        assert!(!text.contains(&overlay_label), "{text}");
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        match &app.modal {
            Some(Modal::Settings(state)) => assert_eq!(state.focus, S_RATIO),
            _ => panic!("settings modal missing"),
        }
    }

    #[test]
    fn renders_forms_settings_and_help_modals() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);

        // Help
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
        );
        assert!(matches!(app.modal, Some(Modal::Help)));
        let text = render_text(&mut app, 100, 30);
        assert!(text.contains("Help") || text.contains("帮助") || text.contains("Enter"));
        press_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        // Clicking anywhere closes the About dialog.
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('?'), KeyModifiers::NONE),
        );
        let _ = render_text(&mut app, 100, 30);
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), 1, 1);
        assert!(app.modal.is_none());

        // New form
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE),
        );
        assert!(matches!(app.modal, Some(Modal::Form(_))));
        let text = render_text(&mut app, 110, 34);
        assert!(
            text.contains("Alias") || text.contains("别名"),
            "form text: {text}"
        );
        assert!(
            text.to_lowercase().contains("hostname") || text.contains("主机名"),
            "form text: {text}"
        );
        // Esc on clean form closes directly
        press_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());

        // Edit form for managed host
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('e'), KeyModifiers::NONE),
        );
        assert!(matches!(app.modal, Some(Modal::Form(_))));
        // Type into alias field to make dirty, then Esc triggers dirty confirm
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        );
        press_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.modal, Some(Modal::DirtyConfirm { .. })));
        let _ = render_text(&mut app, 100, 30);
        // Esc cancels the confirm and returns to editing.
        press_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(matches!(app.modal, Some(Modal::Form(_))));
        // Esc again -> DirtyConfirm; Right moves to Discard, Enter discards.
        press_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());

        // Settings
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        assert!(matches!(app.modal, Some(Modal::Settings(_))));
        let text = render_text(&mut app, 100, 30);
        assert!(
            text.contains(t!("panel.settings.layout").as_ref()),
            "{text}"
        );
        press_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());

        // Delete confirm for managed host -> default focus Cancel, Esc closes
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('d'), KeyModifiers::NONE),
        );
        assert!(matches!(app.modal, Some(Modal::DeleteConfirm { .. })));
        let _ = render_text(&mut app, 100, 30);
        press_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());
    }

    #[test]
    fn settings_booleans_persist_and_control_auto_import() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        assert_eq!(app.rows.len(), 2);

        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        if let Some(Modal::Settings(state)) = &mut app.modal {
            assert!(!state.auto_import_external);
            assert!(state.jump_on_open);
            state.focus = S_AUTO_IMPORT;
        } else {
            panic!("settings modal not open");
        }
        // Enter opens the select box, Down picks "on", Enter applies.
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        match &app.modal {
            Some(Modal::Settings(state)) => {
                assert_eq!(state.focus, S_JUMP_ON_OPEN);
                assert!(state.auto_import_external);
            }
            _ => panic!("settings modal missing"),
        }
        // jump_on_open is on: Up selects "off".
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        assert!(app.settings.effective.auto_import_external);
        assert!(!app.settings.effective.jump_on_open);
        assert_eq!(app.rows.len(), 3);
        assert!(
            app.rows.iter().any(|r| r.managed && r.alias == "legacy"),
            "auto-import should import external host as managed"
        );
        let saved = storage::load_settings_patch(&app.paths).unwrap();
        assert_eq!(saved.auto_import_external, Some(true));
        assert_eq!(saved.jump_on_open, Some(false));
        assert_eq!(saved.panel_layout, None);

        // Turning auto-import off again hides unmanaged hosts unless manually scanned.
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_AUTO_IMPORT;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.settings.effective.auto_import_external);
        // Imported hosts stay managed after auto-import is disabled.
        assert_eq!(app.rows.len(), 3);
    }

    #[test]
    fn settings_open_mode_roundtrip_and_reset() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        let text = render_text(&mut app, 100, 32);
        assert!(
            text.contains(t!("panel.settings.auto_import_external").as_ref()),
            "{text}"
        );
        assert!(
            text.contains(t!("panel.settings.jump_on_open").as_ref()),
            "{text}"
        );
        assert!(!text.contains("tab_session"), "{text}");

        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_OPEN_MODE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        match &app.modal {
            Some(Modal::Settings(state)) => assert_eq!(state.open_mode, "session"),
            _ => panic!("settings modal missing"),
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        match &app.modal {
            Some(Modal::Settings(state)) => assert_eq!(state.focus, S_AUTO_IMPORT),
            _ => panic!("settings modal missing"),
        }
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let saved = storage::load_settings_patch(&app.paths).unwrap();
        assert_eq!(saved.open_mode.as_deref(), Some("session"));

        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_BTN_RESET;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        match &app.modal {
            Some(Modal::Settings(state)) => {
                assert!(state.reset_pending);
                assert_eq!(state.open_mode, "tab");
                assert_eq!(state.panel_ratio, "0.30");
                assert_eq!(state.overlay_ratio, "0.70");
                assert!(state.show_key_hints);
            }
            _ => panic!("settings modal missing after reset"),
        }
        let saved = storage::load_settings_patch(&app.paths).unwrap();
        assert_eq!(saved.open_mode.as_deref(), Some("session"));
        assert_eq!(app.settings.effective.open_mode, "session");

        // Cancelling after clicking Reset must leave the persisted settings untouched.
        press_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        assert_eq!(app.settings.effective.open_mode, "session");
        let saved = storage::load_settings_patch(&app.paths).unwrap();
        assert_eq!(saved.open_mode.as_deref(), Some("session"));

        // Clicking Reset and then Save applies the reset.
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE),
        );
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_BTN_RESET;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        assert_eq!(app.settings.effective.open_mode, "tab");
        assert_eq!(app.settings.effective.panel_ratio, 0.30);
        assert_eq!(app.settings.effective.overlay_ratio, 0.70);
        let saved = storage::load_settings_patch(&app.paths).unwrap();
        assert_eq!(saved, SettingsPatch::default());
    }

    #[test]
    fn row_line_shows_only_alias_and_hover_actions() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let row = app
            .rows
            .iter()
            .find(|r| r.alias == "prod")
            .cloned()
            .unwrap();
        let (line, _) = row_line(&row, false, false, 80, 100, test_icons());
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("prod"), "{text}");
        assert!(!text.contains("10.0.0.1"), "{text}");
        assert!(!text.contains("web"), "{text}");
        assert!(text.contains("#db"), "tags shown: {text}");
        assert!(text.contains("#prod"), "tags shown: {text}");
        assert!(!text.contains(test_icons().get(Icon::Host)), "{text}");
        assert!(!text.contains(test_icons().get(Icon::HostActive)), "{text}");
        let (selected_only, _) = row_line(&row, true, false, 80, 100, test_icons());
        let selected_text: String = selected_only
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(
            selected_text.starts_with(&format!("{} ", test_icons().get(Icon::Selected))),
            "{selected_text}"
        );
        assert!(
            !selected_text.contains(test_icons().get(Icon::HostActive)),
            "{selected_text}"
        );
        assert_eq!(
            selected_text.chars().position(|c| c == 'p'),
            text.chars().position(|c| c == 'p'),
            "selected={selected_text} unselected={text}"
        );
        let selected_alias = selected_only
            .spans
            .iter()
            .find(|span| span.content.as_ref() == "prod")
            .expect("selected alias span");
        assert_eq!(
            selected_alias.style,
            theme::accent(),
            "selected host should match the header color"
        );

        let edit_label = t!("panel.row.action_edit");
        let copy_label = t!("panel.row.action_duplicate");
        let delete_label = t!("panel.row.action_delete");
        let copy = t!("panel.row.action_copy");
        let (hovered, actions) = row_line(&row, true, true, 100, 100, test_icons());
        let hovered_text: String = hovered.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(hovered_text.contains(edit_label.as_ref()), "{hovered_text}");
        assert!(
            hovered_text.contains(test_icons().get(Icon::Edit)),
            "{hovered_text}"
        );
        assert!(
            hovered_text.contains(delete_label.as_ref()),
            "{hovered_text}"
        );
        assert!(
            hovered_text.contains(test_icons().get(Icon::Delete)),
            "{hovered_text}"
        );
        assert!(
            hovered_text.contains(test_icons().get(Icon::Copy)),
            "{hovered_text}"
        );
        assert!(hovered_text.contains(copy_label.as_ref()), "{hovered_text}");
        assert!(!hovered_text.contains(copy.as_ref()), "{hovered_text}");
        assert_eq!(actions.len(), 3);
        assert_eq!(actions[1].2, RowAction::Copy);
        // Full labels stay visible while there is room for them.
        let (narrow_line, _) = row_line(&row, true, true, 50, 100, test_icons());
        let narrow_text: String = narrow_line
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(narrow_text.contains(edit_label.as_ref()), "{narrow_text}");
        assert!(
            narrow_text.contains(test_icons().get(Icon::Edit)),
            "{narrow_text}"
        );
        assert!(
            narrow_text.contains(test_icons().get(Icon::Delete)),
            "{narrow_text}"
        );
        assert!(
            narrow_text.contains(test_icons().get(Icon::Copy)),
            "{narrow_text}"
        );
        assert!(narrow_text.contains(copy_label.as_ref()), "{narrow_text}");
        assert!(narrow_text.contains(delete_label.as_ref()), "{narrow_text}");

        // Header label breakpoint controls whether rows use labels or icons.
        let (header_compact_line, _) = row_line(&row, true, true, 50, 71, test_icons());
        let header_compact_text: String = header_compact_line
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(
            !header_compact_text.contains(edit_label.as_ref()),
            "{header_compact_text}"
        );
        let (header_full_line, _) = row_line(&row, true, true, 50, 72, test_icons());
        let header_full_text: String = header_full_line
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert!(
            header_full_text.contains(edit_label.as_ref()),
            "{header_full_text}"
        );

        // Narrower rows keep the actions as icon-only buttons.
        let (compact_line, compact_actions) = row_line(&row, true, true, 24, 24, test_icons());
        let compact_text: String = compact_line
            .spans
            .iter()
            .map(|s| s.content.as_ref())
            .collect();
        assert_eq!(compact_actions.len(), 3);
        assert!(
            compact_text.contains(test_icons().get(Icon::Edit)),
            "{compact_text}"
        );
        assert!(
            compact_text.contains(test_icons().get(Icon::Copy)),
            "{compact_text}"
        );
        assert!(
            compact_text.contains(test_icons().get(Icon::Delete)),
            "{compact_text}"
        );
        assert!(
            !compact_text.contains(edit_label.as_ref()),
            "{compact_text}"
        );
        assert!(
            !compact_text.contains(copy_label.as_ref()),
            "{compact_text}"
        );
        assert!(
            !compact_text.contains(delete_label.as_ref()),
            "{compact_text}"
        );

        let (tiny_line, tiny_actions) = row_line(&row, true, true, 10, 10, test_icons());
        let tiny_text: String = tiny_line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(tiny_actions.is_empty(), "{tiny_text}");

        // Leftover external rows expose import/hide actions instead of edit/delete.
        app.manual_external_scan = true;
        app.refresh_data(None);
        let ext = app.rows.iter().find(|r| !r.managed).cloned().unwrap();
        let (ext_line, ext_actions) = row_line(&ext, true, true, 100, 100, test_icons());
        let ext_text: String = ext_line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(ext_text.contains(copy.as_ref()), "{ext_text}");
        let hide = t!("panel.row.action_hide");
        assert!(ext_text.contains(hide.as_ref()), "{ext_text}");
        assert_eq!(ext_actions.len(), 2);
        assert_eq!(ext_actions[0].2, RowAction::Copy);
        assert_eq!(ext_actions[1].2, RowAction::Hide);
    }

    #[test]
    fn hide_external_host_persists_and_restores() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        app.manual_external_scan = true;
        app.refresh_data(None);
        let ext_idx = app
            .rows
            .iter()
            .position(|r| !r.managed)
            .expect("external row");
        let ext_alias = app.rows[ext_idx].alias.clone();
        app.selected = ext_idx;
        app.hide_selected_external();
        assert!(!app.rows.iter().any(|r| !r.managed && r.alias == ext_alias));
        let hidden = crate::storage::load_external_state(&app.paths).unwrap().0;
        assert!(hidden.contains(&ext_alias));
        app.restore_hidden_external();
        assert!(crate::storage::load_external_state(&app.paths)
            .unwrap()
            .0
            .is_empty());
        let restored = app
            .rows
            .iter()
            .find(|r| r.alias == ext_alias)
            .expect("restored host");
        assert!(restored.managed);
    }

    #[test]
    fn scanned_external_hosts_persist_across_reopen() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths.clone());
        app.scan_external_now();
        assert!(
            app.rows.iter().any(|r| r.managed && r.alias == "legacy"),
            "scan should import external hosts as managed"
        );
        drop(app);
        let reopened = test_app(paths);
        assert!(
            reopened
                .rows
                .iter()
                .any(|r| r.managed && r.alias == "legacy"),
            "imported hosts should persist across reopen"
        );
    }

    #[test]
    fn import_external_host_becomes_managed_with_edit_delete_actions() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        app.manual_external_scan = true;
        app.refresh_data(None);
        let ext_idx = app
            .rows
            .iter()
            .position(|r| !r.managed)
            .expect("external row");
        let ext_alias = app.rows[ext_idx].alias.clone();
        app.selected = ext_idx;
        app.copy_selected_external();
        let row = app
            .rows
            .iter()
            .find(|r| r.alias == ext_alias)
            .expect("imported row");
        assert!(row.managed, "imported host should be managed");
        assert_eq!(
            row_actions(row),
            vec![RowAction::Edit, RowAction::Copy, RowAction::Delete]
        );
    }

    #[test]
    fn narrow_header_hides_labels_and_shows_hover_hint() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let text = render_text(&mut app, 44, 20);
        let header = text.lines().nth(0).expect("header row");
        assert!(header.contains(test_icons().get(Icon::New)), "{header}");
        assert!(
            !header.contains(&t!("panel.main.new").to_string()),
            "labels should collapse on narrow panel: {header}"
        );
        let new_rect = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::Button(Btn::New) => Some(*rect),
                _ => None,
            })
            .expect("new button hit");
        handle_mouse(&mut app, MouseEventKind::Moved, new_rect.x + 1, new_rect.y);
        let text = render_text(&mut app, 44, 20);
        assert!(
            text.contains(&t!("panel.main.hover_new").to_string()),
            "{text}"
        );
    }

    #[test]
    fn host_list_shows_scrollbar_when_many_hosts() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let base = app.rows[0].clone();
        app.rows = (0..30)
            .map(|i| {
                let mut row = base.clone();
                row.id = format!("row-{i}");
                row.alias = format!("host-{i}");
                row.group = Some(format!("g{}", i / 5));
                row
            })
            .collect();
        app.selected = 0;
        let text = render_text(&mut app, 60, 20);
        assert!(text.contains('█'), "scrollbar thumb missing:\n{text}");
        assert!(text.contains('↑'), "scrollbar arrow missing:\n{text}");
        for _ in 0..29 {
            app.move_selection(1);
            render_text(&mut app, 60, 20);
        }
        for _ in 0..29 {
            app.move_selection(-1);
            render_text(&mut app, 60, 20);
        }
        let text = render_text(&mut app, 60, 20);
        assert!(
            app.list_scroll == 0,
            "scroll should return to top: {}",
            app.list_scroll
        );
        assert!(
            text.contains("g0"),
            "first group header should be visible:\n{text}"
        );
        assert!(
            text.contains("host-0"),
            "first host should be visible:\n{text}"
        );
    }

    #[test]
    fn toast_uses_row_above_bottom_hint_in_narrow_panel() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        app.toast(
            ToastLevel::Warn,
            "警告：Rex 桥接未就绪（bridge 未就绪：No such file or directory）",
        );
        let text = render_text(&mut app, 44, 20);
        let lines: Vec<&str> = text.lines().collect();
        let hint_text = t!("panel.main.bottom_hint").to_string();
        let hint_prefix = hint_text.split(" · ").next().unwrap_or("");
        let hint = lines
            .iter()
            .position(|line| line.contains(hint_prefix))
            .expect("bottom hint row");
        let toast = lines
            .iter()
            .position(|line| line.contains("警告"))
            .expect("toast row");
        assert!(toast < hint, "toast should sit above hint:\n{text}");
    }

    #[test]
    fn row_action_click_exits_search_and_opens_modal() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        app.search = "prod".into();
        app.search_mode = true;
        app.rebuild_rows(None);
        let _ = render_text(&mut app, 100, 30);
        let (rect, idx) = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::RowAction(idx, RowAction::Delete) => Some((*rect, *idx)),
                _ => None,
            })
            .expect("delete action hit");
        handle_mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            rect.x,
            rect.y,
        );
        assert!(!app.search_mode);
        assert!(matches!(app.modal, Some(Modal::DeleteConfirm { .. })));
        assert!(idx < app.rows.len());
    }

    #[test]
    fn bridge_error_and_warning_localize() {
        let params = serde_json::json!({"session": "ssh"});
        let err = localize_bridge_error("err.session_not_found", &params);
        assert!(err.contains("ssh"), "{err}");
        assert!(
            err.contains("session not found") || err.contains("找不到 session"),
            "{err}"
        );
        let err = localize_bridge_error("err.unknown_method", &serde_json::json!({"method": "x"}));
        assert!(err.contains('x'), "{err}");
        assert!(
            err.contains("unknown method") || err.contains("未知方法"),
            "{err}"
        );
        let warning = localize_bridge_warning(
            "warn.remote_control_disabled",
            &serde_json::json!({"error": "denied"}),
        );
        assert!(warning.contains("Remote Control"), "{warning}");
        assert!(warning.contains("denied"), "{warning}");
    }

    #[test]
    fn help_body_uses_remaining_panel_icons() {
        let body = help_body_text(test_icons(), Icon::Layout);
        assert!(body.contains(test_icons().get(Icon::Help)), "{body}");
        assert!(body.contains(test_icons().get(Icon::New)), "{body}");
        assert!(body.contains(test_icons().get(Icon::Layout)), "{body}");
        assert!(body.contains(test_icons().get(Icon::Settings)), "{body}");
        assert!(body.contains(test_icons().get(Icon::Search)), "{body}");
        assert!(body.contains(test_icons().get(Icon::Close)), "{body}");
        let overlay_body = help_body_text(test_icons(), Icon::LayoutOverlay);
        assert!(
            overlay_body.contains(test_icons().get(Icon::LayoutOverlay)),
            "{overlay_body}"
        );
    }

    #[test]
    fn select_boxes_open_and_choose_with_mouse() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        handle_button(&mut app, Btn::Settings);
        render_text(&mut app, 100, 30);
        // Click the language select box.
        let (col, row) = app
            .hits
            .iter()
            .find_map(|(rect, action)| match action {
                HitAction::SelectField(S_LANGUAGE) => Some((rect.x, rect.y)),
                _ => None,
            })
            .expect("language select box hit");
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), col, row);
        let sel = app.select.clone().expect("select should open on click");
        assert_eq!(sel.field, S_LANGUAGE);
        // Re-render so option hits are registered, then click "zh-CN".
        render_text(&mut app, 100, 30);
        let (col, row) = app
            .hits
            .iter()
            .find_map(|(rect, action)| match action {
                HitAction::SelectOption(1) => Some((rect.x, rect.y)),
                _ => None,
            })
            .expect("option hit");
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), col, row);
        assert!(app.select.is_none());
        match &app.modal {
            Some(Modal::Settings(state)) => assert_eq!(state.language, "zh-CN"),
            _ => panic!("settings modal missing"),
        }
    }

    #[test]
    fn modal_inputs_are_boxed_with_cursor_and_mask() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let host = app.hosts_map.values().next().unwrap().clone();
        let mut form = FormState::from_host(&host, true);
        form.password = "secret".into();
        form.focus = F_PASSWORD;
        app.modal = Some(Modal::Form(form));
        let text = render_text(&mut app, 110, 30);
        let row = text
            .lines()
            .find(|line| {
                line.contains(t!("panel.form.password").as_ref())
                    || line.contains("Login password")
                    || line.contains("登录密码")
            })
            .expect("password row");
        assert!(row.contains("[ ******▏ × ]"), "password box: {row}");
        assert!(!row.contains("secret"), "password masked: {row}");
        let row = text
            .lines()
            .find(|line| line.contains("Alias") || line.contains("别名"))
            .expect("alias row");
        assert!(row.contains("[ "), "alias boxed: {row}");
        assert!(!row.contains('▏'), "unfocused row has no cursor: {row}");
        // Focus a normal text field and expect the cursor inside its box.
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = F_ALIAS;
        }
        let text = render_text(&mut app, 110, 30);
        let row = text
            .lines()
            .find(|line| line.contains("Alias") || line.contains("别名"))
            .expect("alias row");
        assert!(row.contains("▏"), "focused alias shows cursor: {row}");

        // Settings: text inputs are boxed, focused one shows a cursor, hints wrap.
        handle_button(&mut app, Btn::Settings);
        if let Some(Modal::Settings(st)) = &mut app.modal {
            st.focus = S_OVERLAY_RATIO;
        }
        let text = render_text(&mut app, 80, 30);
        assert!(text.contains("[ 0.70▏ × ]"), "{text}");
        if let Some(Modal::Settings(st)) = &mut app.modal {
            st.panel_layout = "sidecar".into();
            st.focus = S_RATIO;
        }
        let text = render_text(&mut app, 80, 30);
        assert!(text.contains("[ 0.30▏ × ]"), "{text}");
    }

    fn form_row<'a>(text: &'a str, key: &str, fallback_en: &str, fallback_zh: &str) -> &'a str {
        text.lines()
            .find(|line| {
                line.contains(key) || line.contains(fallback_en) || line.contains(fallback_zh)
            })
            .unwrap_or_else(|| panic!("row {key} not found in:\n{text}"))
    }

    #[test]
    fn saved_secret_shows_placeholder_and_untouched_save_keeps_old() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let hosts = storage::load_hosts(&paths).unwrap();
        let id = hosts
            .hosts
            .values()
            .find(|h| h.alias == "prod")
            .unwrap()
            .id
            .clone();
        service::set_host_secret(&paths, &id, &CredentialKind::Password, "old-secret").unwrap();
        service::set_host_secret(&paths, &id, &CredentialKind::Passphrase, "old-phrase").unwrap();
        let host = service::get_host(&paths, &id).unwrap().unwrap();
        assert!(host.credentials.password_saved);
        assert!(host.credentials.passphrase_saved);
        let mut app = test_app(paths.clone());
        app.modal = Some(Modal::Form(FormState::from_host(&host, true)));
        let text = render_text(&mut app, 110, 34);
        let pass = form_row(
            &text,
            t!("panel.form.password").as_ref(),
            "Login password",
            "登录密码",
        );
        assert!(
            pass.contains("[ ****** ]"),
            "saved password placeholder: {pass}"
        );
        let phrase = form_row(&text, "Private key", "Private key", "私钥口令");
        assert!(
            phrase.contains("[ ****** ]"),
            "saved passphrase placeholder: {phrase}"
        );
        // Saving without editing the password must keep the existing keyring entry.
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none(), "save completed");
        assert_eq!(
            current()
                .credentials()
                .get(&id, &CredentialKind::Password)
                .unwrap()
                .as_deref(),
            Some("old-secret")
        );
        assert!(
            service::get_host(&paths, &id)
                .unwrap()
                .unwrap()
                .credentials
                .password_saved
        );
        assert_eq!(
            current()
                .credentials()
                .get(&id, &CredentialKind::Passphrase)
                .unwrap()
                .as_deref(),
            Some("old-phrase")
        );
    }

    #[test]
    fn edited_secret_replaces_saved_value_and_clearing_restores_placeholder() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let hosts = storage::load_hosts(&paths).unwrap();
        let id = hosts
            .hosts
            .values()
            .find(|h| h.alias == "prod")
            .unwrap()
            .id
            .clone();
        service::set_host_secret(&paths, &id, &CredentialKind::Password, "old-secret").unwrap();
        let host = service::get_host(&paths, &id).unwrap().unwrap();
        let mut app = test_app(paths.clone());
        app.modal = Some(Modal::Form(FormState::from_host(&host, true)));
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = F_PASSWORD;
        }
        for c in "newpass".chars() {
            press_key(
                &mut app,
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            );
        }
        let text = render_text(&mut app, 110, 34);
        let pass = form_row(
            &text,
            t!("panel.form.password").as_ref(),
            "Login password",
            "登录密码",
        );
        assert!(
            pass.contains("[ *******▏ × ]"),
            "typed password stars: {pass}"
        );
        // Clear the typed input back to empty: placeholder returns and save keeps old.
        for _ in 0..7 {
            press_key(
                &mut app,
                KeyEvent::new(KeyCode::Backspace, KeyModifiers::NONE),
            );
        }
        let text = render_text(&mut app, 110, 34);
        let pass = form_row(
            &text,
            t!("panel.form.password").as_ref(),
            "Login password",
            "登录密码",
        );
        assert!(pass.contains("[ ******▏ × ]"), "placeholder restored: {pass}");
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        assert_eq!(
            current()
                .credentials()
                .get(&id, &CredentialKind::Password)
                .unwrap()
                .as_deref(),
            Some("old-secret")
        );
        // Type a new password and save: keyring is replaced, placeholder returns on reopen.
        let host = service::get_host(&paths, &id).unwrap().unwrap();
        app.modal = Some(Modal::Form(FormState::from_host(&host, true)));
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = F_PASSWORD;
        }
        for c in "newpass".chars() {
            press_key(
                &mut app,
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            );
        }
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        assert_eq!(
            current()
                .credentials()
                .get(&id, &CredentialKind::Password)
                .unwrap()
                .as_deref(),
            Some("newpass")
        );
        let host = service::get_host(&paths, &id).unwrap().unwrap();
        app.modal = Some(Modal::Form(FormState::from_host(&host, true)));
        let text = render_text(&mut app, 110, 34);
        let pass = form_row(
            &text,
            t!("panel.form.password").as_ref(),
            "Login password",
            "登录密码",
        );
        assert!(
            pass.contains("[ ****** ]"),
            "placeholder after reopen: {pass}"
        );
    }

    #[test]
    fn tags_parse_normalize_filter_and_narrow_row() {
        assert_eq!(
            parse_tags(" prod ; db ； db\n新标签; my tag "),
            vec!["prod", "db", "db", "新标签", "my tag"]
        );
        assert_eq!(
            parse_tags("prod, db，新标签; my tag"),
            vec!["prod", "db", "新标签", "my tag"]
        );
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths.clone());
        let prod = app
            .rows
            .iter()
            .find(|r| r.alias == "prod")
            .cloned()
            .unwrap();
        assert_eq!(prod.tags, vec!["db", "prod"]);
        let (line, _) = row_line(&prod, false, false, 80, 100, test_icons());
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(text.contains("prod #db #prod"), "{text}");
        let (narrow, _) = row_line(&prod, false, false, 8, 100, test_icons());
        let narrow_text: String = narrow.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            !narrow_text.contains('#'),
            "tags omitted when narrow: {narrow_text}"
        );
        // Search matches tags.
        app.search = "db".into();
        app.rebuild_rows(None);
        assert_eq!(app.rows.len(), 1);
        assert_eq!(app.rows[0].alias, "prod");
        // Editing form joins tags with semicolons and saving normalizes sort/dedup.
        let host = service::get_host(&paths, &prod.id).unwrap().unwrap();
        let mut form = FormState::from_host(&host, true);
        assert_eq!(form.tags, "db;prod");
        form.tags = " prod; db; prod; 新标签 ".into();
        let record = form_to_record(&app, &form).expect("record");
        let saved = service::update_host(&paths, &record).expect("saved");
        assert_eq!(saved.tags, vec!["db", "prod", "新标签"]);
        // Spaces inside a tag are allowed; control characters are still rejected.
        let mut spaced = HostRecord::new("spaced", "10.0.0.9");
        spaced.tags = vec!["my tag".into()];
        assert!(validation::validate_host(&spaced).is_ok());
        let mut bad = HostRecord::new("bad", "10.0.0.9");
        bad.tags = vec!["bad\ttag".into()];
        assert!(validation::validate_host(&bad).is_err());
    }

    #[test]
    fn detail_pane_uses_localized_labels() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let text = render_text(&mut app, 120, 34);
        assert!(
            !text.contains("panel.detail."),
            "raw translation keys leaked into detail pane:\n{text}"
        );
        for key in [
            "panel.detail.identity_file",
            "panel.detail.password",
            "panel.detail.passphrase",
            "panel.detail.not_saved",
            "panel.detail.keyring",
            "panel.detail.available",
        ] {
            let label = t!(key).to_string();
            assert!(
                text.contains(&label),
                "missing localized detail label {key} ({label}):\n{text}"
            );
        }
    }

    #[test]
    fn detail_lines_wrap_aligned_and_stack() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut host = HostRecord::new("wide", "10.0.0.5");
        host.notes =
            "a long note value that needs to wrap across several lines of the detail pane".into();
        service::create_host(&paths, &host).unwrap();
        let mut app = test_app(paths);
        let row = app
            .rows
            .iter()
            .find(|r| r.alias == "wide")
            .cloned()
            .unwrap();
        let line_text =
            |line: &Line| -> String { line.spans.iter().map(|s| s.content.as_ref()).collect() };

        // Wide enough for label + value: continuations align with the value.
        let width = 60usize;
        let lines = detail_lines(&app, &row, width);
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        for t in &texts {
            assert!(
                UnicodeWidthStr::width(t.as_str()) <= width,
                "line too wide ({width}): {t}"
            );
        }
        let notes_label = t!("panel.detail.notes").to_string();
        let notes_line = texts.iter().find(|t| t.contains(&notes_label)).unwrap();
        let after = &notes_line[notes_label.len()..];
        let leading = after.chars().take_while(|c| *c == ' ').count();
        let value_indent = UnicodeWidthStr::width(&notes_line[..notes_label.len() + leading]);
        let notes_idx = texts.iter().position(|t| t.contains(&notes_label)).unwrap();
        let continuation = &texts[notes_idx + 1];
        assert!(
            continuation.starts_with(&" ".repeat(value_indent)),
            "continuation not aligned at {value_indent}: {continuation}"
        );

        // Too narrow for two columns: label gets its own line, value indents 2.
        let narrow_width = 16usize;
        let lines = detail_lines(&app, &row, narrow_width);
        let texts: Vec<String> = lines.iter().map(line_text).collect();
        let notes_idx = texts.iter().position(|t| *t == notes_label).unwrap();
        assert!(texts[notes_idx + 1].starts_with("  "));
        for t in texts.iter().skip(3) {
            assert!(
                UnicodeWidthStr::width(t.as_str()) <= narrow_width,
                "stacked line too wide ({narrow_width}): {t}"
            );
        }
    }

    #[test]
    fn group_sections_default_group_and_collapse() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut boxhost = HostRecord::new("box", "10.0.0.9");
        boxhost.user = Some("root".into());
        service::create_host(&paths, &boxhost).unwrap();
        let mut app = test_app(paths);
        app.settings.effective.panel_layout = "sidecar".into();
        let default_label = t!("panel.group.default").to_string();
        let text = render_text(&mut app, 100, 34);
        let has_header = |name: &str| {
            text.lines()
                .any(|line| line.contains(name) && line.contains('─'))
        };
        assert!(has_header("edge"), "{text}");
        assert!(has_header("web"), "{text}");
        assert!(has_header(&default_label), "{text}");
        let header_line = text.lines().find(|line| line.contains("edge")).unwrap();
        let row_line = text.lines().find(|line| line.contains("staging")).unwrap();
        assert_eq!(
            row_line.find("staging").unwrap(),
            header_line.find("edge").unwrap() + 2,
            "host rows should indent under group headers:\n{header_line}\n{row_line}"
        );
        assert_eq!(app.rows[app.selected].alias, "staging");
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('z'), KeyModifiers::NONE),
        );
        let text = render_text(&mut app, 100, 34);
        let collapsed_arrow = test_icons().get(Icon::CollapsedRight);
        assert!(
            text.lines()
                .any(|line| line.contains(&format!("{collapsed_arrow} edge"))),
            "{text}"
        );
        assert!(!text.contains("staging"), "collapsed row hidden: {text}");
        assert_eq!(app.rows[app.selected].alias, "prod");
        let (x, y) = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::GroupToggle(Some(g)) if g == "edge" => Some((rect.x + 1, rect.y)),
                _ => None,
            })
            .expect("edge header hit");
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
        let text = render_text(&mut app, 100, 34);
        assert!(text.contains("staging"), "expanded: {text}");
    }

    #[test]
    fn failed_test_result_shows_detail_lines_and_copy_button() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        let mut form = FormState::new_blank(None, true);
        form.test_result = Some(crate::ssh::TestResult {
            ok: false,
            summary: "Permission denied".into(),
            detail: "Permission denied (publickey,password).\nConnection closed by 10.0.0.1 port 22".into(),
            timed_out: false,
            elapsed_ms: 42,
            host_key: None,
        });
        app.modal = Some(Modal::Form(form));
        let text = render_text(&mut app, 100, 32);
        assert!(text.contains("Permission denied (42 ms)"), "{text}");
        assert!(
            text.contains("Permission denied (publickey,password)."),
            "detail line: {text}"
        );
        assert!(
            text.contains("Connection closed by 10.0.0.1 port 22"),
            "second detail line: {text}"
        );
        assert!(
            text.contains(t!("panel.modal.form_copy_error").as_ref()),
            "copy button: {text}"
        );

        crate::platform::testing::TestClipboard::reset();
        let hit = app
            .hits
            .iter()
            .find(|(_, action)| matches!(action, HitAction::Button(Btn::FormCopyError)))
            .cloned()
            .expect("copy error button hit");
        handle_mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            hit.0.x,
            hit.0.y,
        );
        let copied = crate::platform::testing::TestClipboard::last_written()
            .expect("clipboard written");
        assert!(copied.contains("Permission denied (42 ms)"), "{copied}");
        assert!(copied.contains("Connection closed by 10.0.0.1 port 22"), "{copied}");
    }

    #[test]
    fn classify_ssh_error_keeps_multiline_detail_without_known_hosts_noise() {
        let stderr = "Warning: Permanently added '10.0.0.1' (ED25519) to the list of known hosts.\nPermission denied (publickey,password).\nConnection closed by 10.0.0.1 port 22\n";
        let (summary, detail) = crate::ssh::classify_ssh_error(stderr, false);
        assert_eq!(summary, t!("ssh.permission_denied").to_string());
        assert!(!detail.contains("Permanently added"), "{detail}");
        assert!(detail.contains("Permission denied (publickey,password)."), "{detail}");
        assert!(detail.contains("Connection closed by 10.0.0.1 port 22"), "{detail}");
    }

    #[test]
    fn form_test_result_sits_directly_above_buttons() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        let mut form = FormState::new_blank(None, true);
        form.test_result = Some(crate::ssh::TestResult {
            ok: true,
            summary: "OK".into(),
            detail: String::new(),
            timed_out: false,
            elapsed_ms: 12,
            host_key: None,
        });
        app.modal = Some(Modal::Form(form));
        let text = render_text(&mut app, 100, 40);
        let lines: Vec<&str> = text.lines().collect();
        let result_idx = lines
            .iter()
            .position(|line| line.contains("OK (12 ms)"))
            .expect("test result line");
        let btn_idx = lines
            .iter()
            .rposition(|line| line.contains(t!("panel.modal.form_save").as_ref()))
            .expect("save button line");
        assert_eq!(
            result_idx + 2,
            btn_idx,
            "test result should sit one blank row above the action row:\n{text}"
        );
    }

    #[test]
    fn search_shows_default_header_when_other_groups_match() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut boxhost = HostRecord::new("box", "10.0.0.9");
        service::create_host(&paths, &boxhost).unwrap();
        let query = t!("panel.group.default").to_string();
        let named_group = format!("{query}边缘");
        let mut named = HostRecord::new("near", "10.0.0.10");
        named.group = Some(named_group.clone());
        service::create_host(&paths, &named).unwrap();
        let mut app = test_app(paths);
        app.search = query;
        app.rebuild_rows(None);
        let entries = build_list_entries(&app);
        let mut header_keys = Vec::new();
        for entry in &entries {
            if let ListEntry::Header { key, .. } = entry {
                header_keys.push(key.clone());
            }
        }
        assert!(
            header_keys.contains(&None),
            "default group header should show alongside other groups: {header_keys:?}"
        );
        assert!(
            header_keys
                .iter()
                .any(|k| k.as_deref() == Some(named_group.as_str())),
            "named group header should stay visible: {header_keys:?}"
        );
    }

    #[test]
    fn search_only_default_results_hides_default_header() {
        let (_dir, paths) = temp_paths();
        let boxhost = HostRecord::new("box", "10.0.0.9");
        service::create_host(&paths, &boxhost).unwrap();
        let mut app = test_app(paths);
        app.search = t!("panel.group.default").to_string();
        app.rebuild_rows(None);
        assert_eq!(app.rows.len(), 1);
        let entries = build_list_entries(&app);
        assert!(
            !entries
                .iter()
                .any(|e| matches!(e, ListEntry::Header { key: None, .. })),
            "only-default results should hide the default header"
        );
    }

    #[test]
    fn empty_group_persists_and_is_listed() {
        let (_dir, paths) = temp_paths();
        service::ensure_ready(&paths).unwrap();
        let mut host = HostRecord::new("box", "10.0.0.9");
        host.group = Some("temp".into());
        let saved = service::create_host(&paths, &host).unwrap();
        service::delete_host(&paths, &saved.id).unwrap();
        let mut app = test_app(paths.clone());
        assert!(app.groups.iter().any(|g| g == "temp"));
        let text = render_text(&mut app, 100, 30);
        assert!(
            text.contains("temp"),
            "empty group should be listed: {text}"
        );
        let stored = storage::load_hosts(&paths).unwrap();
        assert!(stored.groups.iter().any(|g| g == "temp"));
    }

    #[test]
    fn new_group_from_form_is_persisted() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths.clone());
        app.modal = Some(Modal::GroupInput {
            form: Some(app.new_form(None)),
            rename_from: None,
            value: "fresh".into(),
            error: None,
        });
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.modal, Some(Modal::Form(_))));
        let stored = storage::load_hosts(&paths).unwrap();
        assert!(stored.groups.iter().any(|g| g == "fresh"));
        assert!(app.groups.iter().any(|g| g == "fresh"));
    }

    #[test]
    fn search_matches_default_group_label() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut boxhost = HostRecord::new("box", "10.0.0.9");
        service::create_host(&paths, &boxhost).unwrap();
        let mut app = test_app(paths);
        app.search = t!("panel.group.default").to_string();
        app.rebuild_rows(None);
        assert!(
            app.rows.iter().any(|row| row.alias == "box"),
            "default group should be searchable"
        );
        assert!(app.rows.iter().all(|row| row.group.is_none()));
    }

    #[test]
    fn group_delete_choice_moves_hosts_to_default() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths.clone());
        app.modal = Some(Modal::GroupDeleteConfirm {
            group: "edge".into(),
            count: 1,
            focus: 0,
            delete_hosts: false,
        });
        let text = render_text(&mut app, 100, 30);
        assert!(
            text.contains(t!("panel.group.delete_choice_move").as_ref()),
            "{text}"
        );
        assert!(
            text.contains(t!("panel.group.delete_choice_delete_hosts").as_ref()),
            "{text}"
        );
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        let hosts = storage::load_hosts(&paths).unwrap();
        let staging = hosts.hosts.values().find(|h| h.alias == "staging").unwrap();
        assert!(staging.group.is_none(), "host should move to default group");
    }

    #[test]
    fn group_delete_choice_deletes_hosts() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths.clone());
        app.modal = Some(Modal::GroupDeleteConfirm {
            group: "edge".into(),
            count: 1,
            focus: 0,
            delete_hosts: false,
        });
        press_key(&mut app, KeyEvent::new(KeyCode::Right, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        let hosts = storage::load_hosts(&paths).unwrap();
        assert!(
            !hosts.hosts.values().any(|h| h.alias == "staging"),
            "host should be deleted with the group"
        );
        assert!(hosts.hosts.values().any(|h| h.alias == "prod"));
    }

    #[test]
    fn group_header_count_and_hover_actions() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        app.settings.effective.panel_layout = "sidecar".into();
        let text = render_text(&mut app, 80, 30);
        let header = text
            .lines()
            .find(|line| line.contains("edge"))
            .expect("edge header");
        assert!(
            header.contains('1'),
            "group count should be visible: {header}"
        );
        let (hx, hy) = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::GroupToggle(Some(g)) if g == "edge" => {
                    Some((rect.x + rect.width / 2, rect.y))
                }
                _ => None,
            })
            .expect("edge header hit");
        handle_mouse(&mut app, MouseEventKind::Moved, hx, hy);
        let text = render_text(&mut app, 80, 30);
        let header = text
            .lines()
            .find(|line| line.contains("edge"))
            .expect("edge header");
        assert!(
            header.contains(test_icons().get(Icon::Edit))
                && header.contains(test_icons().get(Icon::Delete)),
            "hover actions missing: {header}"
        );
        assert!(
            header.trim_end().ends_with(test_icons().get(Icon::Delete)),
            "delete icon should be flush at row end: {header:?}"
        );
        assert!(
            !header.contains(t!("panel.row.action_edit").as_ref())
                && !header.contains(t!("panel.row.action_delete").as_ref()),
            "group header actions must be icons only: {header}"
        );
        let (rx, ry) = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::GroupRename(g) if g == "edge" => Some((rect.x, rect.y)),
                _ => None,
            })
            .expect("rename hit");
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), rx, ry);
        assert!(matches!(
            &app.modal,
            Some(Modal::GroupInput { rename_from: Some(g), .. }) if g == "edge"
        ));
        press_key(&mut app, KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        render_text(&mut app, 80, 30);
        let (hx, hy) = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::GroupToggle(Some(g)) if g == "edge" => {
                    Some((rect.x + rect.width / 2, rect.y))
                }
                _ => None,
            })
            .expect("edge header hit after rerender");
        handle_mouse(&mut app, MouseEventKind::Moved, hx, hy);
        render_text(&mut app, 80, 30);
        let (dx, dy) = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::GroupDelete(g) if g == "edge" => Some((rect.x, rect.y)),
                _ => None,
            })
            .expect("delete hit");
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), dx, dy);
        assert!(matches!(
            &app.modal,
            Some(Modal::GroupDeleteConfirm { group, .. }) if group == "edge"
        ));
    }

    #[test]
    fn group_name_input_uses_key_value_layout_and_new_option_aligns() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        app.modal = Some(Modal::GroupInput {
            form: None,
            rename_from: None,
            value: "ops".into(),
            error: None,
        });
        let text = render_text(&mut app, 100, 30);
        let field = text
            .lines()
            .find(|line| line.contains(t!("panel.group.name").as_ref()))
            .expect("group name label");
        assert!(field.contains("ops"), "{field}");
        let hint = t!("panel.group.input_hint").to_string();
        assert!(
            text.lines().any(|line| line.contains(&hint)
                && line.contains(t!("panel.modal.form_cancel").as_ref())
                && line.contains(t!("panel.modal.form_save").as_ref())),
            "hint should share the bottom row with buttons:\n{text}"
        );
        app.modal = Some(Modal::Form(FormState::new_blank(None, true)));
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = F_GROUP;
            f.known_groups = vec!["dev".into()];
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let text = render_text(&mut app, 100, 30);
        let expected = format!("+ {}", t!("panel.group.new_option"));
        let new_row = text
            .lines()
            .find(|line| line.contains(&expected))
            .expect("new group option row");
        let idx = new_row.find(&expected).expect("new group option text");
        assert!(
            new_row[..idx].ends_with('│'),
            "new group option should start at line start: {new_row:?}"
        );
    }

    #[test]
    fn group_form_single_select_and_create_new_group() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths.clone());
        let host = app
            .hosts_map
            .values()
            .find(|h| h.alias == "prod")
            .cloned()
            .unwrap();
        let mut form = app.edit_form(&host);
        assert_eq!(form.group, "web");
        let (opts, cur) = form_select_options(&form, F_GROUP).unwrap();
        assert_eq!(opts[0].0, "");
        assert_eq!(opts[0].1, t!("panel.group.default").to_string());
        assert!(opts.iter().any(|(v, _)| v == "edge"));
        assert!(opts.iter().any(|(v, _)| v == GROUP_NEW_VALUE));
        assert_eq!(cur, opts.iter().position(|(v, _)| v == "web").unwrap());
        app.modal = Some(Modal::Form(form));
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = F_GROUP;
        }
        press_key(
            &mut app,
            KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE),
        );
        assert!(matches!(&app.modal, Some(Modal::Form(f)) if f.group == "web"));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.select.is_some());
        press_key(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(&app.modal, Some(Modal::Form(f)) if f.group.is_empty()));
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = F_GROUP;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        for _ in 0..10 {
            press_key(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(&app.modal, Some(Modal::GroupInput { .. })));
        for c in "ops".chars() {
            press_key(
                &mut app,
                KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE),
            );
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(&app.modal, Some(Modal::Form(f)) if f.group == "ops"));
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(app.modal.is_none());
        let saved = service::get_host(&paths, &host.id).unwrap().unwrap();
        assert_eq!(saved.group.as_deref(), Some("ops"));
        let text = render_text(&mut app, 100, 34);
        assert!(text.lines().any(|line| line.contains("ops")), "{text}");
    }

    #[test]
    fn unsaved_secret_fields_stay_empty() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let host = app
            .hosts_map
            .values()
            .find(|h| h.alias == "prod")
            .unwrap()
            .clone();
        assert!(!host.credentials.password_saved);
        assert!(!host.credentials.passphrase_saved);
        app.modal = Some(Modal::Form(FormState::from_host(&host, true)));
        let text = render_text(&mut app, 110, 34);
        let pass = form_row(
            &text,
            t!("panel.form.password").as_ref(),
            "Login password",
            "登录密码",
        );
        assert!(!pass.contains("******"), "unsaved password empty: {pass}");
        assert!(pass.contains("[  ]"), "unsaved password box empty: {pass}");
        let phrase = form_row(&text, "Private key", "Private key", "私钥口令");
        assert!(
            !phrase.contains("******"),
            "unsaved passphrase empty: {phrase}"
        );
    }

    #[test]
    fn settings_show_key_hints_toggles_and_hides_hints() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths.clone());
        // Hints are visible by default.
        let text = render_text(&mut app, 100, 32);
        let hint = t!("panel.main.bottom_hint").to_string();
        let hint_prefix = hint.split(" · ").next().unwrap_or("");
        assert!(text.contains(hint_prefix), "main hint missing:\n{text}");

        handle_button(&mut app, Btn::Settings);
        let text = render_text(&mut app, 100, 32);
        assert!(
            text.contains(t!("panel.settings.show_key_hints").as_ref()),
            "{text}"
        );
        if let Some(Modal::Settings(state)) = &app.modal {
            assert!(state.show_key_hints);
        }
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_HINTS;
        }
        // Enter opens the select box; Up picks "off", Enter applies it.
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Up, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        match &app.modal {
            Some(Modal::Settings(state)) => assert!(!state.show_key_hints),
            _ => panic!("settings modal missing"),
        }
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(!app.settings.effective.show_key_hints);
        let saved = storage::load_settings_patch(&app.paths).unwrap();
        assert_eq!(saved.show_key_hints, Some(false));

        // Main bottom hint disappears while the help icon stays.
        let text = render_text(&mut app, 100, 32);
        assert!(!text.contains(hint_prefix), "{text}");
        assert!(
            app.hits
                .iter()
                .any(|(_, hit)| matches!(hit, HitAction::Button(Btn::Help))),
            "help icon should stay visible"
        );
        // Hovering the header buttons no longer shows their hint either.
        let new_rect = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::Button(Btn::New) => Some(*rect),
                _ => None,
            })
            .expect("new button hit");
        handle_mouse(&mut app, MouseEventKind::Moved, new_rect.x + 1, new_rect.y);
        let text = render_text(&mut app, 100, 32);
        assert!(
            !text.contains(&t!("panel.main.hover_new").to_string()),
            "{text}"
        );

        // Turning it back on restores the hint on reload.
        let mut app = test_app(paths.clone());
        let text = render_text(&mut app, 100, 32);
        assert!(!text.contains(hint_prefix), "{text}");
        handle_button(&mut app, Btn::Settings);
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_HINTS;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Down, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        if let Some(Modal::Settings(state)) = &mut app.modal {
            state.focus = S_BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let text = render_text(&mut app, 100, 32);
        assert!(text.contains(hint_prefix), "{text}");
    }

    fn inner_blank(line: &str) -> bool {
        line.trim()
            .trim_matches(|c| c == '│' || c == '╭' || c == '╮' || c == '╰' || c == '╯')
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
            .is_empty()
    }

    #[test]
    fn inline_messages_keep_one_blank_row_above_and_below() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        let mut form = FormState::new_blank(None, true);
        form.error = Some("bad alias".into());
        app.modal = Some(Modal::Form(form));
        let text = render_text(&mut app, 100, 32);
        let lines: Vec<&str> = text.lines().collect();
        let err_idx = lines
            .iter()
            .position(|l| l.contains("bad alias"))
            .expect("form error line");
        assert!(inner_blank(lines[err_idx - 1]), "blank above error:\n{text}");
        assert!(inner_blank(lines[err_idx + 1]), "blank below error:\n{text}");

        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        open_settings_modal(&mut app);
        if let Some(Modal::Settings(st)) = &mut app.modal {
            st.error = Some("bad ratio".into());
        }
        let text = render_text(&mut app, 100, 26);
        let lines: Vec<&str> = text.lines().collect();
        let err_idx = lines
            .iter()
            .position(|l| l.contains("bad ratio"))
            .expect("settings error line");
        assert!(inner_blank(lines[err_idx - 1]), "blank above error:\n{text}");
        assert!(inner_blank(lines[err_idx + 1]), "blank below error:\n{text}");

        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        app.modal = Some(Modal::GroupInput {
            form: None,
            rename_from: None,
            value: "ops".into(),
            error: Some("dup".into()),
        });
        let text = render_text(&mut app, 100, 22);
        let lines: Vec<&str> = text.lines().collect();
        let err_idx = lines
            .iter()
            .position(|l| l.contains("dup"))
            .expect("group error line");
        assert!(inner_blank(lines[err_idx - 1]), "blank above error:\n{text}");
        assert!(inner_blank(lines[err_idx + 1]), "blank below error:\n{text}");
    }

    #[test]
    fn modals_keep_a_blank_row_above_buttons() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let cases: Vec<(&str, Modal)> = vec![
            (
                "delete",
                Modal::DeleteConfirm {
                    host_id: "x".into(),
                    alias: "prod".into(),
                    focus: 0,
                },
            ),
            (
                "message",
                Modal::Message {
                    title: "T".into(),
                    message: "msg".into(),
                    focus: 0,
                },
            ),
            (
                "error",
                Modal::Error {
                    title: "E".into(),
                    message: "msg".into(),
                    back: None,
                },
            ),
            (
                "group_input",
                Modal::GroupInput {
                    form: None,
                    rename_from: None,
                    value: "ops".into(),
                    error: None,
                },
            ),
            (
                "group_delete",
                Modal::GroupDeleteConfirm {
                    group: "edge".into(),
                    count: 0,
                    focus: 0,
                    delete_hosts: false,
                },
            ),
            ("form", Modal::Form(FormState::new_blank(None, true))),
        ];
        for (name, modal) in cases {
            app.modal = Some(modal);
            let text = render_text(&mut app, 100, 36);
            let lines: Vec<&str> = text.lines().collect();
            let labels = [
                t!("panel.modal.form_save").to_string(),
                t!("panel.modal.confirm").to_string(),
                t!("panel.modal.message_ok").to_string(),
                t!("panel.modal.delete_confirm").to_string(),
                t!("panel.modal.dirty_discard").to_string(),
            ];
            let btn_idx = lines
                .iter()
                .enumerate()
                .filter(|(_, l)| labels.iter().any(|label| l.contains(label.as_str())))
                .map(|(i, _)| i)
                .next_back()
                .unwrap_or_else(|| panic!("{name}: button row missing\n{text}"));
            let inner: String = lines[btn_idx - 1]
                .trim()
                .trim_matches(|c| c == '│' || c == '╭' || c == '╮')
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            assert!(inner.is_empty(), "{name}: row above buttons must be blank:\n{text}");
        }
        handle_button(&mut app, Btn::Settings);
        let text = render_text(&mut app, 100, 36);
        let lines: Vec<&str> = text.lines().collect();
        let btn_idx = lines
            .iter()
            .rposition(|l| l.contains(t!("panel.modal.settings_save").as_ref()))
            .expect("settings button row");
        let gap: String = lines[btn_idx - 1]
            .trim()
            .trim_matches(|c| c == '│' || c == '╭' || c == '╮')
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        assert!(gap.is_empty(), "settings: row above buttons must be blank:\n{text}");
    }

    #[test]
    fn form_buttons_are_right_aligned_in_cancel_test_save_order() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        app.modal = Some(Modal::Form(FormState::new_blank(None, true)));
        let text = render_text(&mut app, 100, 34);
        let lines: Vec<&str> = text.lines().collect();
        let btn_line = lines
            .iter()
            .rposition(|line| line.contains(t!("panel.modal.form_save").as_ref()))
            .expect("save button line");
        let line = lines[btn_line];
        let cancel_x = line.find(t!("panel.modal.form_cancel").as_ref()).unwrap();
        let test_x = line.find(t!("panel.modal.form_test").as_ref()).unwrap();
        let save_x = line.find(t!("panel.modal.form_save").as_ref()).unwrap();
        assert!(
            cancel_x < test_x && test_x < save_x,
            "button order should be Cancel, Test, Save:\n{line}"
        );
        // Buttons sit near the right edge (only the block border remains).
        let save_end = save_x + t!("panel.modal.form_save").as_ref().len();
        assert!(
            save_end >= line.trim_end().len().saturating_sub(4),
            "buttons should be right aligned:\n{line}"
        );
        // The form hint keeps Ctrl+S / Esc and sits left of the buttons, without Tab.
        let hint = t!("panel.form.hint").to_string();
        assert!(
            !hint.contains("Tab"),
            "form hint should not mention Tab: {hint}"
        );
        let hint_line = lines
            .iter()
            .position(|l| l.contains(hint.as_str()))
            .unwrap_or_else(|| panic!("form hint missing:\n{text}"));
        assert_eq!(hint_line, btn_line, "hint shares the button row:\n{text}");
        let hint_x = lines[btn_line].find(hint.as_str()).unwrap();
        assert!(hint_x < cancel_x, "hint sits left of buttons:\n{line}");
    }

    #[test]
    fn clicking_empty_area_closes_select_popup() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        handle_button(&mut app, Btn::Settings);
        render_text(&mut app, 100, 30);
        let (x, y) = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::SelectField(S_LANGUAGE) => Some((rect.x, rect.y)),
                _ => None,
            })
            .expect("language select hit");
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
        assert!(app.select.is_some(), "select should open");
        render_text(&mut app, 100, 30);
        // Find a point inside the settings modal with no hit target.
        let (cx, cy) = (1u16..99)
            .flat_map(|c| (1u16..29).map(move |r| (c, r)))
            .find(|(c, r)| hit_at(&app, *c, *r).is_none() && *r > 10)
            .expect("blank spot");
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), cx, cy);
        assert!(app.select.is_none(), "clicking empty space closes popup");
        assert!(matches!(app.modal, Some(Modal::Settings(_))));
    }

    #[test]
    fn input_box_shows_tail_and_clear_glyph() {
        let icons = &icons::UNICODE_TEXT;
        // Focused: tail kept behind an ellipsis and a trailing clear glyph.
        let (spans, clear) = input_spans("0123456789abcdef", 12, true, true, icons, false);
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert!(text.starts_with("[ …"), "tail kept: {text}");
        assert!(text.contains("cdef"), "tail kept: {text}");
        assert!(text.ends_with("× ]"), "clear glyph: {text}");
        assert!(clear.is_some());
        // Unfocused: no clear glyph.
        let (spans, clear) = input_spans("0123456789abcdef", 12, false, true, icons, false);
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert!(!text.contains('×'), "no clear when unfocused: {text}");
        assert!(clear.is_none());
        // Empty focused: no clear glyph either.
        let (spans, clear) = input_spans("", 12, true, true, icons, false);
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert!(!text.contains('×'), "empty field has no clear: {text}");
        assert!(clear.is_none());
    }

    #[test]
    fn clicking_clear_glyph_empties_the_field() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        let mut form = FormState::new_blank(None, true);
        form.alias = "demo".into();
        form.hostname = "10.0.0.1".into();
        form.focus = F_ALIAS;
        app.modal = Some(Modal::Form(form));
        let _ = render_text(&mut app, 110, 30);
        let hit = app
            .hits
            .iter()
            .find(|(_, action)| matches!(action, HitAction::ClearField(F_ALIAS)))
            .cloned()
            .expect("clear hit for alias");
        handle_mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            hit.0.x,
            hit.0.y,
        );
        match &app.modal {
            Some(Modal::Form(f)) => {
                assert!(f.alias.is_empty());
                assert_eq!(f.hostname, "10.0.0.1");
                assert_eq!(f.focus, F_ALIAS);
            }
            _ => panic!("form missing"),
        }
    }

    #[test]
    fn new_host_form_defaults_and_layout() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        app.modal = Some(Modal::Form(FormState::new_blank(None, true)));
        let text = render_text(&mut app, 100, 30);
        assert!(!text.contains("ProxyJump"), "proxyjump hidden: {text}");
        assert!(text.contains("[ 22 ]"), "port defaults to 22: {text}");
        assert!(
            !t!("panel.form.alias").to_string().contains('*'),
            "no asterisk marker in labels"
        );
        assert!(
            !t!("panel.form.password").to_string().contains('('),
            "parenthetical notes moved out of labels"
        );
        assert!(
            text.contains(t!("panel.form.tags").as_ref()),
            "tags field: {text}"
        );
        let mut form = FormState::new_blank(None, true);
        assert_eq!(form.focus, F_ALIAS);
        form.focus = F_IDENTITY;
        cycle_form_focus(&mut form, 1);
        assert_eq!(form.focus, F_PASSPHRASE);
        cycle_form_focus(&mut form, -1);
        assert_eq!(form.focus, F_IDENTITY);
    }

    #[test]
    fn alias_optional_falls_back_to_hostname() {
        let (_dir, paths) = temp_paths();
        let app = test_app(paths);
        let mut form = FormState::new_blank(None, true);
        form.hostname = "10.0.0.9".into();
        form.user = "root".into();
        let record = form_to_record(&app, &form).expect("alias falls back to hostname");
        assert_eq!(record.alias, "10.0.0.9");
        assert_eq!(record.hostname, "10.0.0.9");
        let empty = FormState::new_blank(None, true);
        let err = form_to_record(&app, &empty).unwrap_err();
        let lower = err.to_lowercase();
        assert!(
            lower.contains("hostname") || err.contains("主机名"),
            "empty hostname error: {err}"
        );
    }

    #[test]
    fn select_popup_options_win_click_priority() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        handle_button(&mut app, Btn::Settings);
        render_text(&mut app, 100, 30);
        // Open the open_mode select; its popup overlaps later select boxes.
        let (x, y) = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::SelectField(S_OPEN_MODE) => Some((rect.x, rect.y)),
                _ => None,
            })
            .expect("open_mode select hit");
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), x, y);
        assert!(app.select.is_some());
        render_text(&mut app, 100, 30);
        let (rect, _) = app
            .hits
            .iter()
            .find(|(_, hit)| matches!(hit, HitAction::SelectOption(1)))
            .cloned()
            .expect("session option hit");
        let cx = rect.x + rect.width / 2;
        let cy = rect.y;
        assert!(
            matches!(hit_at(&app, cx, cy), Some(HitAction::SelectOption(1))),
            "option row must win over underlying widgets"
        );
        handle_mouse(&mut app, MouseEventKind::Down(MouseButton::Left), cx, cy);
        assert!(app.select.is_none());
        match &app.modal {
            Some(Modal::Settings(state)) => assert_eq!(state.open_mode, "session"),
            _ => panic!("settings modal missing"),
        }
    }

    #[test]
    fn copying_managed_host_duplicates_with_suffix() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let idx = app
            .rows
            .iter()
            .position(|r| r.managed && r.alias == "prod")
            .expect("managed prod row");
        app.selected = idx;
        app.copy_selected_row();
        let copy_row = app
            .rows
            .iter()
            .find(|r| r.alias == "prod-copy")
            .expect("duplicated row");
        assert!(copy_row.managed);
        assert_eq!(copy_row.hostname, "10.0.0.1");
        assert_eq!(copy_row.group.as_deref(), Some("web"));
        assert!(!copy_row.credentials.password_saved);
        // Copying the original again picks the next free suffix.
        app.selected = app.rows.iter().position(|r| r.alias == "prod").unwrap();
        app.copy_selected_row();
        assert!(app.rows.iter().any(|r| r.alias == "prod-copy-2"));
    }

    #[test]
    fn form_validation_errors_stay_inline() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        app.modal = Some(Modal::Form(FormState::new_blank(None, true)));
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.focus = BTN_SAVE;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        let (err, focus) = match &app.modal {
            Some(Modal::Form(f)) => (f.error.clone(), f.focus),
            other => panic!("expected inline form error, got {other:?}"),
        };
        let err = err.expect("form.error should be set");
        assert_eq!(focus, BTN_SAVE);
        let text = render_text(&mut app, 100, 34);
        let line = t!("panel.form.error", error = err).to_string();
        assert!(
            text.lines().any(|l| l.contains(line.split('：').next().unwrap_or(&line))),
            "inline error line missing:\n{text}"
        );
        // Test Connection also reports missing fields inline.
        if let Some(Modal::Form(f)) = &mut app.modal {
            f.hostname.clear();
            f.user.clear();
            f.focus = BTN_TEST;
        }
        press_key(&mut app, KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        assert!(matches!(app.modal, Some(Modal::Form(_))));
        if let Some(Modal::Form(f)) = &app.modal {
            assert!(f.error.is_some(), "test connection should report missing fields");
            assert!(f.test_result.is_none(), "test should not start on invalid form");
        }
        let text = render_text(&mut app, 100, 34);
        let err = match &app.modal {
            Some(Modal::Form(f)) => f.error.clone().unwrap(),
            _ => unreachable!(),
        };
        let prefix = t!("panel.form.error", error = err)
            .chars()
            .take(6)
            .collect::<String>();
        assert!(
            text.lines().any(|l| l.contains(&prefix)),
            "inline error missing after test click:\n{text}"
        );
        // Errors clear as soon as the user edits a field.
        press_key(&mut app, KeyEvent::new(KeyCode::Tab, KeyModifiers::NONE));
        press_key(&mut app, KeyEvent::new(KeyCode::Char('x'), KeyModifiers::NONE));
        match &app.modal {
            Some(Modal::Form(f)) => assert!(f.error.is_none(), "edit should clear error"),
            other => panic!("expected form, got {other:?}"),
        }
    }

    #[test]
    fn tags_hint_is_responsive() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        app.modal = Some(Modal::Form(FormState::new_blank(None, true)));
        let hint = t!("panel.form.tags_hint").to_string();
        let wide = render_text(&mut app, 130, 30);
        assert!(
            wide.contains(&hint),
            "wide form should show tags hint: {wide}"
        );
        let narrow = render_text(&mut app, 60, 30);
        assert!(
            !narrow.contains(&hint),
            "narrow form should hide tags hint: {narrow}"
        );
    }

    #[test]
    fn extra_options_hint_is_responsive() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        app.modal = Some(Modal::Form(FormState::new_blank(None, true)));
        let hint = t!("panel.form.extra_options_hint").to_string();
        let wide = render_text(&mut app, 130, 30);
        assert!(wide.contains(&hint), "wide form should show hint: {wide}");
        let narrow = render_text(&mut app, 60, 30);
        assert!(
            !narrow.contains(&hint),
            "narrow form should hide hint: {narrow}"
        );
    }

    #[test]
    fn about_help_layout_icon_tracks_panel_layout() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        app.modal = Some(Modal::Help);
        let layout_label = t!("panel.main.layout").to_lowercase();
        let settings_label = t!("panel.main.settings").to_lowercase();

        app.settings.effective.panel_layout = "sidecar".into();
        let sidecar = render_text(&mut app, 71, 120);
        let row = sidecar
            .lines()
            .find(|line| {
                let lower = line.to_lowercase();
                lower.contains(&layout_label) && lower.contains(&settings_label)
            })
            .unwrap_or_else(|| panic!("about help layout legend row missing:\n{sidecar}"));
        assert!(row.contains(test_icons().get(Icon::Layout)), "{row}");
        assert!(
            !row.contains(test_icons().get(Icon::LayoutOverlay)),
            "{row}"
        );

        app.settings.effective.panel_layout = "overlay".into();
        let overlay = render_text(&mut app, 71, 120);
        let row = overlay
            .lines()
            .find(|line| {
                let lower = line.to_lowercase();
                lower.contains(&layout_label) && lower.contains(&settings_label)
            })
            .expect("about help layout legend row");
        assert!(row.contains(test_icons().get(Icon::LayoutOverlay)), "{row}");
        assert!(!row.contains(test_icons().get(Icon::Layout)), "{row}");
    }

    #[test]
    fn help_modal_shows_scrollbar_and_scrolls_with_mouse_wheel() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        app.modal = Some(Modal::Help);
        let text = render_text(&mut app, 60, 18);
        assert!(
            text.contains('█'),
            "scrollbar thumb should be visible:\n{text}"
        );
        assert_eq!(app.help_scroll, 0);

        handle_mouse(&mut app, MouseEventKind::ScrollDown, 10, 10);
        assert_eq!(app.help_scroll, HELP_WHEEL_STEP);
        handle_mouse(&mut app, MouseEventKind::ScrollUp, 10, 10);
        assert_eq!(app.help_scroll, 0);
    }

    #[test]
    fn help_modal_scrollbar_thumb_reaches_bottom_at_max_scroll() {
        let (_dir, paths) = temp_paths();
        let mut app = test_app(paths);
        app.modal = Some(Modal::Help);
        app.help_scroll = u16::MAX;
        let text = render_text(&mut app, 60, 18);
        let lines: Vec<&str> = text.lines().collect();
        let start_row = lines
            .iter()
            .position(|line| line.contains('↑'))
            .unwrap_or_else(|| panic!("scrollbar start arrow missing:\n{text}"));
        let col = lines[start_row].find('↑').unwrap();
        let end_row = lines
            .iter()
            .position(|line| line.contains('↓'))
            .unwrap_or_else(|| panic!("scrollbar end arrow missing:\n{text}"));
        let last_track_row = lines
            .get(end_row.wrapping_sub(1))
            .unwrap_or_else(|| panic!("scrollbar track missing:\n{text}"));
        assert_eq!(
            last_track_row[col..].chars().next(),
            Some('█'),
            "thumb should touch the bottom arrow at max scroll:\n{text}"
        );
    }

    #[test]
    fn about_modal_shows_version_repo_and_help_panels() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let version = format!("v{}", env!("CARGO_PKG_VERSION"));
        let text = render_text(&mut app, 100, 24);
        let lines: Vec<&str> = text.lines().collect();
        assert!(
            !text.contains(&version),
            "version should move out of the main view: {text}"
        );
        let help_rect = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::Button(Btn::Help) => Some(*rect),
                _ => None,
            })
            .expect("help button hit");
        assert_eq!(
            help_rect.y as usize,
            lines.len() - 1,
            "help should be on bottom bar"
        );
        assert!(
            help_rect.x >= 85,
            "help should be at bottom-right: {help_rect:?}"
        );
        handle_mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            help_rect.x + 1,
            help_rect.y,
        );
        assert!(matches!(app.modal, Some(Modal::Help)));
        let about = render_text(&mut app, 120, 34);
        assert!(
            about.contains(&t!("panel.modal.about_title").to_string()),
            "{about}"
        );
        assert!(
            about.contains(&t!("panel.modal.about_software").to_string()),
            "{about}"
        );
        assert!(
            about.contains(&t!("panel.modal.about_help").to_string()),
            "{about}"
        );
        assert!(
            about.contains(&t!("panel.modal.about_version").to_string()),
            "{about}"
        );
        assert!(about.contains(&version), "{about}");
        assert!(
            about.contains(&t!("panel.modal.about_repo").to_string()),
            "{about}"
        );
        assert!(
            about.contains(&t!("panel.modal.about_github").to_string()),
            "{about}"
        );
        assert!(
            app.hits
                .iter()
                .any(|(_, hit)| matches!(hit, HitAction::OpenRepo)),
            "GitHub link should be clickable"
        );
    }

    #[test]
    fn search_input_clear_button_clears_query_and_keeps_input_open() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        let all_count = app.rows.len();
        app.search_mode = true;
        app.search = "production".into();
        app.rebuild_rows(None);
        render_text(&mut app, 100, 30);
        let clear_rect = app
            .hits
            .iter()
            .find_map(|(rect, hit)| match hit {
                HitAction::Button(Btn::SearchClear) => Some(*rect),
                _ => None,
            })
            .expect("search clear button");
        handle_mouse(
            &mut app,
            MouseEventKind::Down(MouseButton::Left),
            clear_rect.x + 1,
            clear_rect.y,
        );
        assert!(app.search_mode, "clear keeps the search input open");
        assert!(app.search.is_empty());
        assert_eq!(app.rows.len(), all_count);
    }

    #[test]
    fn help_locales_use_placeholders_without_hardcoded_icons() {
        for (name, raw) in [
            ("en-US", include_str!("../locales/en-US.yml")),
            ("zh-CN", include_str!("../locales/zh-CN.yml")),
        ] {
            for placeholder in [
                "[[SELECTED]]",
                "[[NEW]]",
                "[[HELP]]",
                "[[LAYOUT]]",
                "[[SETTINGS]]",
                "[[SEARCH]]",
                "[[CLOSE]]",
            ] {
                assert!(
                    raw.contains(placeholder),
                    "{name} locale missing placeholder {placeholder}"
                );
            }
            for glyph in ['🔍', '🗑', '🗗', '🗖', '🛈', '✛', '✕', '❯', '⚠'] {
                assert!(
                    !raw.contains(glyph),
                    "{name} locale still contains hardcoded icon {glyph:?}"
                );
            }
        }
        let unicode = help_body_text(&icons::UNICODE_TEXT, Icon::Layout);
        assert!(!unicode.contains("[["));
    }

    #[test]
    fn settings_modal_has_no_icon_style_option() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        handle_button(&mut app, Btn::Settings);
        let text = render_text(&mut app, 100, 30);
        assert!(!text.contains("icon_style"), "{text}");
        assert!(!text.contains("ASCII"), "{text}");
        assert!(
            !text.contains(icons::UNICODE_TEXT.get(Icon::Host)),
            "{text}"
        );
    }

    #[test]
    fn panel_renders_at_multiple_widths() {
        let (_dir, paths) = temp_paths();
        seed_hosts(&paths);
        let mut app = test_app(paths);
        for (width, height) in [(24u16, 10u16), (40, 20), (80, 30), (120, 40)] {
            let text = render_text(&mut app, width, height);
            assert!(!text.is_empty(), "{width}x{height}");
            for (rect, _) in &app.hits {
                assert!(
                    rect.x.saturating_add(rect.width) <= width
                        && rect.y.saturating_add(rect.height) <= height,
                    "hitbox out of bounds at {width}x{height}: {rect:?}"
                );
            }
        }
    }

}
