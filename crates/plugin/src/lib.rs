//! WordCraft's plugin host.
//!
//! A plugin is a separate program, written in any language, described by a `plugin.json`
//! manifest. WordCraft starts it on first use and talks JSON-RPC 2.0 with it over its standard
//! input and output, one message per line. A plugin contributes **commands**, run through
//! `plugins.run`: the plugin answers with engine commands, which the engine executes as one
//! undoable step. Its manifest can put those commands on the ribbon and in the right-click menu.
//!
//! The manifest and the protocol are the ones the other craft apps speak (GridCraft's plugins
//! add spreadsheet functions too), so one plugin can serve several apps: `apps` says which,
//! `uiFor` gives each app its own ribbon and menus, and `initialize` tells the plugin which app
//! started it. A plugin runs in its own process, so a crash, a hang or a bad answer from it fails
//! the command, never the document. The protocol is documented in `docs/plugins.md`.
//!
//! Protocol 1.1: while a plugin works on a request of WordCraft's it may ask the host for the
//! document (`host/*`), and a plugin that declares `macros` runs the document's macros
//! (`macros/*`, the Developer tab). Office add-ins (`manifest.xml`) load as plugins whose
//! commands open task panes ([`office`]).
//!
//! Protocol 1.2: a command's answer may ask for a dialog the app draws, or a local file to open
//! ([`dialog`]); a plugin whose manifest declares `events` hears when documents open, save and
//! close ([`events`]). `initialize` lists these in `host.features`.
//!
//! Protocol 2: every running plugin's standard output is read all the time; what a plugin says
//! on its own (notifications, `collab/snapshot` and `host/log` requests) lands in [`push`] for
//! the app's main loop. A plugin whose manifest declares `collab` is a co-editing transport: a
//! command's answer may carry `collab.join`, and the app talks `collab/*` with it.
//!
//! Manifest 1.3: a manifest's `requires` names the app versions, protocol and features it needs,
//! and other add-ins with version ranges ([`requires`]). All loaded plugins are resolved together
//! ([`refresh`]): one whose requirements aren't met is blocked (its commands, ribbon and menu
//! items are gone, and it says why), and required add-ins start first.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![forbid(unsafe_code)]

pub mod dialog;
pub mod events;
pub mod install;
pub mod office;
mod process;
pub mod push;
pub mod requires;
pub mod version;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

pub use dialog::{Dialog, DialogKind, OpenRequest};
pub use events::{DocumentEvent, EventOutcome, events_in_flight, send_event, take_event_outcomes, wait_for_events};
pub use process::{Connection, HostError, HostHandler, KillHandle, Notifier, RequestError};

/// The protocol version this host speaks (sent in `initialize`). Protocol 1.1 and 1.2 add to 1
/// without changing it; a plugin checks `host.features` instead.
pub const PROTOCOL_VERSION: u32 = 1;
/// The plugin protocol this host speaks, as manifests' `requires.protocol` is checked against
/// (`initialize`'s `host.protocol`): protocol 2 (the push channel), with manifests 1.3, and the
/// additions of 2.2 that apply to a word processor (the document `id`, multi-line form fields,
/// literal text). 2.2's formula-function additions are GridCraft's and aren't announced here.
pub const PROTOCOL: &str = "2.2";
/// What this host does beyond protocol 1.1 (`initialize`'s `host.features`): host drawn dialogs,
/// opening files, document events and `context.document` (protocol 1.2); the push channel and
/// co-editing (protocol 2); multi-line form fields and `text.insert {literal: true}` (2.2).
/// Exactly what's implemented: no `functionDocument`, `openedBeforeCalc`, `emptyResult` or
/// `invalidate` (WordCraft has no plugin functions).
pub const FEATURES: &[&str] = &["dialogs", "open", "events", "document", "push", "collab", "multiline", "literalValues"];
/// This app's id in a manifest's `apps` and `uiFor`, and in `initialize`'s `host.id`.
pub const HOST_ID: &str = "wordcraft";
/// This app's name in `initialize`'s `host.name`.
pub const HOST_NAME: &str = "WordCraft";
/// The manifest's file name inside a plugin folder.
pub const MANIFEST: &str = "plugin.json";
/// Environment variable listing extra plugin folders (the platform's path-list separator).
pub const PATH_ENV: &str = "WORDCRAFT_PLUGIN_PATH";

pub(crate) const MAX_MANIFEST_BYTES: u64 = 1 << 20;
const MAX_DECLARATIONS: usize = 1_000;
/// Commands run on request, so they may take a while (a web lookup, a long document).
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
const INIT_TIMEOUT: Duration = Duration::from_secs(10);
/// A plugin that crashes or times out this many times is not started again until reloaded.
const MAX_FAILURES: u32 = 3;

// ---------------------------------------------------------------- manifest

/// `plugin.json`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    /// Unique id, e.g. `org.example.citations` (letters, digits, `.`, `-`, `_`).
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    /// The plugin's web page (documentation, support): an `https://` or `http://` URL.
    #[serde(default)]
    pub homepage: String,
    #[serde(default)]
    pub author: String,
    /// The apps the plugin is made for (`wordcraft`, `gridcraft`, …); empty: any.
    #[serde(default)]
    pub apps: Vec<String>,
    /// The program to start; empty for an Office add-in, whose commands open its task pane.
    #[serde(default)]
    pub run: RunSpec,
    /// Spreadsheet functions (GridCraft's). WordCraft lists them and doesn't call them.
    #[serde(default)]
    pub functions: Vec<Json>,
    #[serde(default)]
    pub commands: Vec<CommandDecl>,
    /// Ribbon groups and menu items, as written: read with [`Manifest::ui`].
    #[serde(default, rename = "ui")]
    pub ui_json: Json,
    /// Per-app ribbon groups and menu items (`{"wordcraft": {…}, "gridcraft": {…}}`): this app's
    /// entry, when there is one, is used instead of `ui`.
    #[serde(default)]
    pub ui_for: BTreeMap<String, Json>,
    /// The `ui` this app uses, read from `uiFor.wordcraft` or `ui` by [`Manifest::parse`].
    #[serde(skip)]
    ui: UiDecl,
    /// A scripting language the plugin runs macros in (protocol 1.1: `macros/*`), e.g. VBA.
    #[serde(default)]
    pub macros: Option<MacrosDecl>,
    /// An Office add-in (read from its `manifest.xml`): its task panes and permissions.
    #[serde(skip)]
    pub office: Option<office::OfficeInfo>,
    /// The document events the plugin hears (protocol 1.2): `documentOpened`, `documentSaved`,
    /// `documentClosed`. Names this host doesn't know are ignored.
    #[serde(default)]
    pub events: Vec<String>,
    /// A co-editing transport (protocol 2): `{"transport": "mqtt", "label": "Live (MQTT)"}`.
    /// Only such a plugin may join rooms.
    #[serde(default)]
    pub collab: Option<CollabDecl>,
    /// What the add-in needs (manifest 1.3): app versions, protocol, host features, other add-ins.
    #[serde(default, skip_serializing_if = "requires::Requires::is_empty")]
    pub requires: requires::Requires,
}

/// A transport plugin's declaration (protocol 2).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct CollabDecl {
    /// The kind of transport (`mqtt`, `loopback`, `y-websocket`…).
    pub transport: String,
    /// What the Share dialog calls it.
    #[serde(default)]
    pub label: String,
}

/// A plugin that runs macros (`"macros": {"language": "VBA"}`): the Developer tab's Macros and
/// Visual Basic use it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct MacrosDecl {
    pub language: String,
}

/// How to start the plugin. A `command` containing a path separator is relative to the plugin
/// folder; a bare name is looked up on `PATH`. The plugin runs in its folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RunSpec {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CommandDecl {
    /// Unique within the plugin.
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// Params documentation, like the engine's commands.
    #[serde(default)]
    pub params: String,
}

/// Where the plugin's commands appear in the app.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UiDecl {
    /// Groups of buttons on a ribbon tab: a built-in tab (`Home`, `Review`, …) or a new one.
    #[serde(default)]
    pub ribbon: Vec<RibbonGroupDecl>,
    /// Items added to the right-click menu.
    #[serde(default)]
    pub menus: Vec<MenuItemDecl>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RibbonGroupDecl {
    /// A built-in tab's name (English, as in [`RIBBON_TABS`]) adds the group at the end of that
    /// tab; any other name makes a new tab after the built-in ones.
    pub tab: String,
    pub group: String,
    pub buttons: Vec<ButtonDecl>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ButtonDecl {
    /// One of the plugin's `commands[].id`.
    pub command: String,
    /// Default: the command's label.
    #[serde(default)]
    pub label: Option<String>,
    /// Default: the command's description.
    #[serde(default)]
    pub tooltip: Option<String>,
    /// An icon name from the app's icon set (see `docs/plugins.md`); unknown names get a default.
    #[serde(default)]
    pub icon: Option<String>,
    /// `large` (default) or `small` (stacked three high).
    #[serde(default)]
    pub size: ButtonSize,
    /// Passed to the command.
    #[serde(default)]
    pub params: Json,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ButtonSize {
    #[default]
    Large,
    Small,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuItemDecl {
    /// When the item shows: `text` (always, the default), `table` (in a table), `picture` (a
    /// picture, shape or text box selected).
    #[serde(default)]
    pub menu: MenuKind,
    pub command: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub params: Json,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MenuKind {
    #[default]
    Text,
    Table,
    Picture,
}

/// The built-in ribbon tabs a plugin can add groups to.
pub const RIBBON_TABS: &[&str] = &["Home", "Insert", "Draw", "Design", "Layout", "References", "Mailings", "Review", "View", "Developer", "Help"];
/// Longest tab, group and label text.
const MAX_LABEL: usize = 64;

fn valid_label(s: &str) -> bool {
    !s.trim().is_empty() && s.chars().count() <= MAX_LABEL
}

pub(crate) fn valid_id(s: &str) -> bool {
    // Starts with a letter or digit: an id is also the folder an installed plugin goes in.
    s.chars().next().is_some_and(|c| c.is_ascii_alphanumeric())
        && s.len() <= 128
        && s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
}

impl Manifest {
    /// Parses and validates a manifest.
    pub fn parse(text: &str) -> Result<Manifest, String> {
        Manifest::parse_with(text, false)
    }

    /// [`Manifest::parse`]; an Office add-in (`office`) has no program to run.
    pub(crate) fn parse_with(text: &str, office: bool) -> Result<Manifest, String> {
        let mut m: Manifest = serde_json::from_str(text).map_err(|e| format!("{MANIFEST}: {e}"))?;
        if !m.for_this_app() {
            let apps = m.apps.join(", ");
            return Err(format!("{MANIFEST}: plugin {} is made for {apps}, not WordCraft", m.id));
        }
        // Another app's `ui` (GridCraft's cell menus…) means nothing here: only this app's is read.
        let own = m.ui_for.get(HOST_ID).unwrap_or(&m.ui_json);
        m.ui = if own.is_null() { UiDecl::default() } else { serde_json::from_value(own.clone()).map_err(|e| format!("{MANIFEST}: ui: {e}"))? };
        m.validate(office)?;
        Ok(m)
    }

    /// Whether `apps` names this app (or nothing).
    pub fn for_this_app(&self) -> bool {
        self.apps.is_empty() || self.apps.iter().any(|a| a.eq_ignore_ascii_case(HOST_ID))
    }

    /// The ribbon groups and menu items this app shows.
    pub fn ui(&self) -> &UiDecl {
        &self.ui
    }

    fn validate(&self, office: bool) -> Result<(), String> {
        if !valid_id(&self.id) {
            return Err(format!("{MANIFEST}: id `{}` must be 1–128 letters, digits, `.`, `-` or `_`, starting with a letter or digit", self.id));
        }
        if self.name.trim().is_empty() {
            return Err(format!("{MANIFEST}: `name` is empty"));
        }
        let homepage = self.homepage.trim();
        if !homepage.is_empty()
            && (!(homepage.starts_with("https://") || homepage.starts_with("http://"))
                || homepage.len() > 2048
                || homepage.contains(char::is_whitespace))
        {
            return Err(format!("{MANIFEST}: `homepage` must be an http(s) URL"));
        }
        if !office && self.run.command.trim().is_empty() {
            return Err(format!("{MANIFEST}: `run.command` is empty"));
        }
        if self.functions.len() > MAX_DECLARATIONS || self.commands.len() > MAX_DECLARATIONS || self.apps.len() > 64 {
            return Err(format!("{MANIFEST}: at most {MAX_DECLARATIONS} functions and {MAX_DECLARATIONS} commands"));
        }
        if let Some(c) = &self.collab
            && (c.transport.trim().is_empty() || c.transport.len() > 64 || c.label.chars().count() > MAX_LABEL)
        {
            return Err(format!("{MANIFEST}: `collab.transport` needs 1–64 characters and `collab.label` at most {MAX_LABEL}"));
        }
        self.requires.validate(&self.id)?;
        if self.events.len() > 64 || self.events.iter().any(|e| e.len() > MAX_LABEL) {
            return Err(format!("{MANIFEST}: `events` holds at most 64 event names"));
        }
        let mut seen = std::collections::HashSet::new();
        for c in &self.commands {
            if !valid_id(&c.id) {
                return Err(format!("{MANIFEST}: command id `{}` must be letters, digits, `.`, `-` or `_`", c.id));
            }
            if !seen.insert(c.id.as_str()) {
                return Err(format!("{MANIFEST}: command `{}` is declared twice", c.id));
            }
        }
        let ui = &self.ui;
        let buttons: usize = ui.ribbon.iter().map(|g| g.buttons.len()).sum();
        if ui.ribbon.len() > MAX_DECLARATIONS || buttons > MAX_DECLARATIONS || ui.menus.len() > MAX_DECLARATIONS {
            return Err(format!("{MANIFEST}: at most {MAX_DECLARATIONS} ribbon groups, buttons and menu items"));
        }
        let known = |id: &str, what: &str| {
            if seen.contains(id) { Ok(()) } else { Err(format!("{MANIFEST}: {what} runs `{id}`, which isn't one of the plugin's commands")) }
        };
        for g in &ui.ribbon {
            if !valid_label(&g.tab) || !valid_label(&g.group) {
                return Err(format!("{MANIFEST}: ribbon `tab` and `group` need 1–{MAX_LABEL} characters"));
            }
            if g.buttons.is_empty() {
                return Err(format!("{MANIFEST}: ribbon group `{}` has no buttons", g.group));
            }
            for b in &g.buttons {
                known(&b.command, &format!("a button in ribbon group `{}`", g.group))?;
                if b.label.as_deref().is_some_and(|l| !valid_label(l)) {
                    return Err(format!("{MANIFEST}: button labels need 1–{MAX_LABEL} characters"));
                }
            }
        }
        for item in &ui.menus {
            known(&item.command, "a menu item")?;
            if item.label.as_deref().is_some_and(|l| !valid_label(l)) {
                return Err(format!("{MANIFEST}: menu item labels need 1–{MAX_LABEL} characters"));
            }
        }
        Ok(())
    }

    /// The command a button or menu item runs.
    pub fn command(&self, id: &str) -> Option<&CommandDecl> {
        self.commands.iter().find(|c| c.id == id)
    }
}

// ---------------------------------------------------------------- plugins

enum State {
    /// Not started yet, or stopped after a failure (started again on the next call).
    Idle,
    Running(Connection),
    /// Failed too often; not started again until the plugin is reloaded.
    Failed(String),
}

impl State {
    fn generation(&self) -> Option<u64> {
        match self {
            State::Running(conn) => Some(conn.generation()),
            _ => None,
        }
    }
}

/// A loaded plugin.
pub struct Plugin {
    pub manifest: Manifest,
    pub dir: PathBuf,
    state: Mutex<(State, u32)>,
    /// Off: listed, but its commands and ribbon and menu items are gone.
    enabled: AtomicBool,
    /// The generation of the running connection, readable without the state lock (#8297).
    current_generation: AtomicU64,
    /// Where it was installed from (`.craft-source.json`), for plugins installed from GitHub.
    pub source: Option<Json>,
    /// Sends to the running process without its lock (protocol 2's notifications).
    notifier: Mutex<Option<Notifier>>,
    /// Kills the running process without the state lock (shutdown/retire), with its generation.
    kill: Mutex<Option<(u64, KillHandle)>>,
    /// Failures recorded while a request held the state lock, applied when it is free.
    pending_failures: AtomicU32,
    /// Why it can't run (manifest 1.3): empty unless blocked. Set by [`refresh`].
    blocked: Mutex<Vec<requires::Blocker>>,
    /// Stopped after failing too often (mirrors `State::Failed`, readable without the state lock).
    failed: AtomicBool,
    /// The last generation retired by `exited`, so a late Exited marker can still count a failure.
    last_exited: AtomicU64,
    failure_counted: AtomicU64,
    /// Startup rollback restored the replaced files; reload the registration from them.
    rollback_reload: AtomicBool,
    /// This plugin was loaded over a replaced backup and owns settling that update.
    update_backup: AtomicBool,
    /// The generation a blocked cleanup killed and still has to retire (0: none); retry later.
    stop_pending: AtomicU64,
    publication: Option<String>,
}

thread_local! {
    /// Plugins this thread is waiting for (see [`Plugin::request_with`]).
    static BUSY: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    match m.lock() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

impl Plugin {
    fn new(manifest: Manifest, dir: PathBuf) -> Plugin {
        let publication = crate::install::publication_token(&dir);
        let update_backup =
            crate::install::update_backup_exists(&dir) && !publication.as_deref().is_some_and(|t| crate::install::publication_settled(&dir, t));
        Plugin {
            manifest,
            state: Mutex::new((State::Idle, 0)),
            enabled: AtomicBool::new(true),
            current_generation: AtomicU64::new(0),
            source: install::read_source(&dir),
            dir,
            notifier: Mutex::new(None),
            kill: Mutex::new(None),
            pending_failures: AtomicU32::new(0),
            blocked: Mutex::new(Vec::new()),
            failed: AtomicBool::new(false),
            last_exited: AtomicU64::new(0),
            failure_counted: AtomicU64::new(0),
            rollback_reload: AtomicBool::new(false),
            update_backup: AtomicBool::new(update_backup),
            stop_pending: AtomicU64::new(0),
            publication,
        }
    }

    /// Replaces `state` under the state lock, keeping the lock-free generation mirror in step.
    fn store_state(&self, state: &mut State, next: State) -> State {
        let generation = next.generation().unwrap_or(0);
        let old = std::mem::replace(state, next);
        self.current_generation.store(generation, Ordering::Release);
        old
    }

    /// Records that the plugin failed too often (its state is `Failed`).
    fn mark_failed(&self) {
        self.failed.store(true, Ordering::Relaxed);
    }

    /// Stopped after failing too often, until reloaded or turned off and on.
    pub fn failed(&self) -> bool {
        self.failed.load(Ordering::Relaxed)
    }

    /// Why it's blocked (manifest 1.3); empty when it isn't.
    pub fn blocked_by(&self) -> Vec<requires::Blocker> {
        lock(&self.blocked).clone()
    }

    pub fn is_blocked(&self) -> bool {
        !lock(&self.blocked).is_empty()
    }

    /// Turned on and not blocked: its commands, ribbon and menu items are there.
    pub fn active(&self) -> bool {
        self.enabled() && !self.is_blocked()
    }

    /// Refuses a blocked plugin, naming the first reason.
    fn check_blocked(&self) -> Result<(), String> {
        match lock(&self.blocked).first() {
            Some(b) => Err(format!("plugin {} is blocked: {}", self.manifest.id, b.message)),
            None => Ok(()),
        }
    }

    /// Starts the required add-ins that aren't running yet, before this one starts (they start
    /// first). Nothing to do when this one is already running or busy.
    fn start_requirements(&self, deadline: Option<std::time::Instant>) -> Result<(), String> {
        if self.manifest.requires.addins.is_empty() || !self.enabled() {
            return Ok(());
        }
        let idle = match self.state.try_lock() {
            Ok(g) => !matches!(g.0, State::Running(_)),
            Err(std::sync::TryLockError::Poisoned(g)) => !matches!(g.into_inner().0, State::Running(_)),
            Err(std::sync::TryLockError::WouldBlock) => false,
        };
        if !idle {
            return Ok(());
        }
        for r in self.manifest.requires.required() {
            if deadline.is_some_and(|d| std::time::Instant::now() >= d) {
                return Err(format!("plugin {}: the request timed out waiting for its requirements", self.manifest.id));
            }
            let Some(dep) = get(&r.id) else { continue };
            if dep.manifest.office.is_some() || BUSY.with(|b| b.borrow().contains(&dep.manifest.id)) {
                continue;
            }
            dep.ensure_running_by(deadline).map_err(|e| format!("{} needs {}, which couldn't start: {e}", self.manifest.id, dep.manifest.name))?;
        }
        Ok(())
    }

    /// Sends a request and waits for its result, starting the plugin when needed, answering
    /// the plugin's `host/…` requests with `host` meanwhile (protocol 1.1).
    fn request_with(&self, method: &str, params: Json, timeout: Duration, host: &mut HostHandler<'_>) -> Result<Json, String> {
        self.request_guarded(method, params, timeout, false, None, host)
    }

    /// An event (protocol 1.2): `timeout` is the whole time it has, host requests or not.
    pub(crate) fn request_event(&self, method: &str, params: Json, timeout: Duration, host: &mut HostHandler<'_>) -> Result<Json, String> {
        // The event's advertised time is a whole-request deadline: it includes waiting for the
        // plugin's state lock behind another request.
        self.request_guarded(method, params, timeout, true, Some(std::time::Instant::now() + timeout), host)
    }

    fn request_guarded(
        &self,
        method: &str,
        params: Json,
        timeout: Duration,
        hard: bool,
        deadline: Option<std::time::Instant>,
        host: &mut HostHandler<'_>,
    ) -> Result<Json, String> {
        // A host request of this plugin's can run a command that calls the plugin again: that
        // waits for nobody, it fails.
        if BUSY.with(|b| b.borrow().contains(&self.manifest.id)) {
            return Err(format!("plugin {} is busy", self.manifest.id));
        }
        self.retry_stop_if_needed();
        self.check_blocked()?;
        self.start_requirements(deadline)?;
        let was_failed = self.failed();
        BUSY.with(|b| b.borrow_mut().push(self.manifest.id.clone()));
        let r = self.request_inner(method, params, timeout, hard, deadline, host);
        BUSY.with(|b| {
            let mut b = b.borrow_mut();
            if let Some(i) = b.iter().rposition(|x| *x == self.manifest.id) {
                b.remove(i);
            }
        });
        // refresh() may have found this plugin blocked while this request held its state lock;
        // now that the request is done, apply deferred failures and stop as needed.
        self.apply_pending_failures();
        self.stop_if_blocked();
        // Failing for good blocks the add-ins that need this one.
        if self.failed() != was_failed {
            refresh();
        }
        self.reload_after_rollback();
        r
    }

    fn request_inner(
        &self,
        method: &str,
        params: Json,
        timeout: Duration,
        hard: bool,
        deadline: Option<std::time::Instant>,
        host: &mut HostHandler<'_>,
    ) -> Result<Json, String> {
        if self.manifest.office.is_some() {
            return Err(format!("{} is an Office add-in: it runs in its task pane", self.manifest.id));
        }
        let expired = || deadline.is_some_and(|d| std::time::Instant::now() >= d);
        if expired() {
            let msg = format!("plugin {}: the request timed out before it could start", self.manifest.id);
            if let Ok(mut guard) = self.state.try_lock() {
                let (state, failures) = &mut *guard;
                *failures += 1;
                if *failures >= MAX_FAILURES {
                    self.store_state(state, State::Failed(format!("stopped after {failures} failures: {msg}")));
                    self.mark_failed();
                }
            }
            return Err(msg);
        }
        let mut guard = if let Some(d) = deadline {
            loop {
                match self.state.try_lock() {
                    Ok(g) => break g,
                    Err(std::sync::TryLockError::Poisoned(p)) => break p.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        if std::time::Instant::now() >= d {
                            let msg = format!("plugin {}: the request timed out while waiting for its lock", self.manifest.id);
                            self.record_lock_timeout(&msg);
                            return Err(msg);
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            }
        } else {
            lock(&self.state)
        };
        if expired() {
            let msg = format!("plugin {}: the request timed out while waiting for its lock", self.manifest.id);
            let (state, failures) = &mut *guard;
            *failures += 1;
            if *failures >= MAX_FAILURES {
                self.store_state(state, State::Failed(format!("stopped after {failures} failures: {msg}")));
                self.mark_failed();
            }
            return Err(msg);
        }
        // Checked under the lock: turning off stores the flag, then stops the process under it.
        if !self.enabled() {
            return Err(format!("plugin {} is turned off", self.manifest.id));
        }
        self.check_blocked()?;
        let (state, failures) = &mut *guard;
        if let State::Failed(why) = state {
            return Err(why.clone());
        }
        if !matches!(state, State::Running(_)) {
            if expired() {
                let msg = format!("plugin {}: the request timed out before starting it", self.manifest.id);
                *failures += 1;
                if *failures >= MAX_FAILURES {
                    self.store_state(state, State::Failed(format!("stopped after {failures} failures: {msg}")));
                    self.mark_failed();
                }
                return Err(msg);
            }
            match self.start(failures, deadline) {
                Ok(conn) => {
                    if !self.enabled() {
                        // Retirement or turning off raced the start: never publish a dead connection.
                        conn.shutdown();
                        let _ = lock(&self.kill).take();
                        return Err(format!("plugin {} is turned off", self.manifest.id));
                    }
                    *lock(&self.notifier) = conn.sender();
                    self.store_state(state, State::Running(conn));
                }
                Err(e) => {
                    if *failures >= MAX_FAILURES {
                        self.store_state(state, State::Failed(format!("stopped after {failures} failures: {e}")));
                        self.mark_failed();
                    }
                    return Err(e);
                }
            }
        }
        let State::Running(conn) = state else { return Err("plugin not running".into()) };
        let wait = match deadline {
            Some(deadline) => {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    let msg = format!("plugin {}: the request timed out while waiting for it", self.manifest.id);
                    *failures += 1;
                    if *failures >= MAX_FAILURES {
                        self.store_state(state, State::Failed(format!("stopped after {failures} failures: {msg}")));
                        self.mark_failed();
                    }
                    return Err(msg);
                }
                left
            }
            None => timeout,
        };
        match conn.request_bounded(method, params, wait, hard, host) {
            Ok(v) => Ok(v),
            Err(e) if e.fatal => {
                // The connection is gone or out of step: stop the process and start afresh next time.
                let generation = match state {
                    State::Running(conn) => conn.generation(),
                    _ => 0,
                };
                if generation != 0 {
                    self.last_exited.store(generation, Ordering::Relaxed);
                    self.failure_counted.store(generation, Ordering::Relaxed);
                }
                *failures += 1;
                log::warn!("plugin {}: {} (failure {failures} of {MAX_FAILURES})", self.manifest.id, e.message);
                self.store_state(
                    state,
                    if *failures >= MAX_FAILURES { State::Failed(format!("stopped after {failures} failures: {}", e.message)) } else { State::Idle },
                );
                if *failures >= MAX_FAILURES {
                    self.mark_failed();
                }
                *lock(&self.notifier) = None;
                // Report the advertised timeout, not the sub-millisecond-truncated remaining
                // deadline after lock setup.
                if deadline.is_some() && e.message.contains("took longer than") {
                    Err(format!("{method} took longer than {} ms", timeout.as_millis()))
                } else {
                    Err(e.message)
                }
            }
            Err(e) => Err(e.message),
        }
    }

    /// Whether the folder on disk still holds exactly the manifest this registration loaded.
    /// Only that registration may settle an update backup (an old registration can start after
    /// unpack but before the candidate loads).
    fn is_update_candidate(&self) -> bool {
        crate::read_manifest(&self.dir).is_ok_and(|(m, _)| m == self.manifest)
    }

    /// Restores the backup of a failed update candidate, remembering to reload the registration.
    fn settle_failed_update(&self, candidate: bool) {
        if candidate && crate::install::settle_update(&self.dir, false, self.publication.as_deref()) {
            self.rollback_reload.store(true, Ordering::Relaxed);
        }
    }

    /// Starts the process and sends `initialize`. A failure counts.
    fn start(&self, failures: &mut u32, deadline: Option<std::time::Instant>) -> Result<Connection, String> {
        let candidate = self.update_backup.load(Ordering::Relaxed)
            && self.publication.is_some()
            && self.is_update_candidate()
            && crate::install::publication_token(&self.dir) == self.publication;
        // Retirement takes this same mutex before killing. Holding it from the enabled check
        // through the spawn and handle publication means retirement can neither miss a child
        // created meanwhile nor let a startup that observed `enabled` spawn one afterwards (#8297).
        let mut kill_guard = lock(&self.kill);
        if !self.enabled() {
            return Err(format!("plugin {} is turned off", self.manifest.id));
        }
        let mut conn = match Connection::start(&self.manifest, &self.dir) {
            Ok(conn) => {
                *kill_guard = Some((conn.generation(), conn.kill_handle()));
                drop(kill_guard);
                conn
            }
            Err(e) => {
                drop(kill_guard);
                *failures += 1;
                self.settle_failed_update(candidate);
                return Err(e);
            }
        };
        let mut host_info =
            json!({"id": HOST_ID, "name": HOST_NAME, "version": env!("CARGO_PKG_VERSION"), "protocol": PROTOCOL, "features": FEATURES});
        if let Some(lang) = host_language() {
            host_info["language"] = json!(lang);
        }
        host_info["collab"] = json!({
            "formats": [wordcraft_collab::FORMAT],
            "app": wordcraft_collab::APP,
            "schema": wordcraft_collab::SCHEMA,
            "encryption": ["aes-256-gcm"],
        });
        let init = json!({
            "protocolVersion": PROTOCOL_VERSION,
            "host": host_info,
            "plugin": {"id": self.manifest.id, "dir": self.dir.display().to_string()},
            // Manifest 1.3: every installed add-in, so this one can adapt to optional ones.
            "addins": list().iter().map(|p| json!({
                "id": p.manifest.id, "version": p.manifest.version, "enabled": p.active() && !p.failed(),
            })).collect::<Vec<_>>(),
        });
        let init_timeout = match deadline {
            Some(d) => {
                let left = d.saturating_duration_since(std::time::Instant::now());
                if left.is_zero() {
                    *failures += 1;
                    conn.shutdown();
                    let _ = lock(&self.kill).take();
                    self.settle_failed_update(candidate);
                    return Err(format!("plugin {}: the request timed out during startup", self.manifest.id));
                }
                INIT_TIMEOUT.min(left)
            }
            None => INIT_TIMEOUT,
        };
        let mut no_host = |_: &str, _: &Json| Err(HostError { code: -32601, message: "not available during initialize".into(), data: Json::Null });
        if let Err(e) = conn.request_bounded("initialize", init, init_timeout, true, &mut no_host) {
            let retired = !self.enabled();
            if !retired {
                *failures += 1;
            }
            conn.shutdown();
            let _ = lock(&self.kill).take();
            if retired {
                return Err(format!("plugin {} is turned off", self.manifest.id));
            }
            self.settle_failed_update(candidate);
            return Err(e.message);
        }
        // First executable startup proof succeeded: only this loaded update candidate may settle
        // its backup; an old registration starting after unpack must leave it for the candidate.
        if candidate && let Some(token) = self.publication.as_deref() {
            crate::install::settle_update(&self.dir, true, Some(token));
            if crate::install::publication_settled(&self.dir, token) {
                self.update_backup.store(false, Ordering::Relaxed);
            }
        }
        if !self.enabled() {
            conn.shutdown();
            let _ = lock(&self.kill).take();
            return Err(format!("plugin {} is turned off", self.manifest.id));
        }
        Ok(conn)
    }

    /// Stops a blocked plugin's process if it is still running (refresh() skips it while a
    /// request holds the state lock). Non-blocking: if a reader briefly holds the lock, record
    /// the cleanup obligation and retry it when that reader finishes or on the next request.
    fn stop_if_blocked(&self) {
        let pending = self.stop_pending.load(Ordering::Relaxed);
        if !self.is_blocked() && pending == 0 {
            return;
        }
        // Retire the generation the blocker stopped, or the deferred one: a replacement
        // connection started later keeps its handle and state (#8297).
        let target = if pending != 0 {
            pending
        } else {
            lock(&self.kill).as_ref().map(|(g, _)| *g).unwrap_or_else(|| self.current_generation.load(Ordering::Acquire))
        };
        if target == 0 {
            return;
        }
        // Kill the child before checking the blocker again: once termination started, the
        // connection must be retired even if a refresh clears the blocker meanwhile (#8297).
        let handle = {
            let mut kill = lock(&self.kill);
            match kill.as_ref() {
                Some((generation, _)) if *generation == target => kill.take().map(|(_, handle)| handle),
                _ => None,
            }
        };
        if let Some(handle) = handle {
            handle.terminate();
        }
        let conn = {
            let mut guard = match self.state.try_lock() {
                Ok(g) => g,
                Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    self.stop_pending.store(target, Ordering::Relaxed);
                    return;
                }
            };
            if guard.0.generation() != Some(target) {
                // The target already retired; a newer connection may be running: drop the
                // obligation without touching it.
                if self.stop_pending.load(Ordering::Relaxed) == target {
                    self.stop_pending.store(0, Ordering::Relaxed);
                }
                return;
            }
            self.stop_pending.store(0, Ordering::Relaxed);
            *lock(&self.notifier) = None;
            if let State::Running(conn) = self.store_state(&mut guard.0, State::Idle) { Some(conn) } else { None }
        };
        if let Some(conn) = conn {
            conn.shutdown();
        }
    }

    fn retry_stop_if_needed(&self) {
        self.apply_pending_failures();
        if self.stop_pending.load(Ordering::Relaxed) != 0 {
            self.stop_if_blocked();
        }
    }

    /// Counts a timed-out request without waiting for the state lock; the active request or the
    /// next reader applies the failure and any required shutdown.
    fn record_lock_timeout(&self, _msg: &str) {
        self.pending_failures.fetch_add(1, Ordering::Relaxed);
        self.apply_pending_failures();
    }

    fn apply_pending_failures(&self) {
        if self.pending_failures.load(Ordering::Relaxed) == 0 {
            return;
        }
        let mut guard = match self.state.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return,
        };
        // Consume the count only while holding the state lock: set_enabled clears it under the
        // same lock, so failures from before an off/on toggle cannot quarantine the fresh start (#8297).
        let pending = self.pending_failures.swap(0, Ordering::Relaxed);
        if pending == 0 {
            return;
        }
        let mut conn = None;
        let mut retired_kill = None;
        let was_failed = self.failed();
        {
            let (state, failures) = &mut *guard;
            *failures = failures.saturating_add(pending);
            if *failures >= MAX_FAILURES {
                self.mark_failed();
                if let State::Running(old) = self
                    .store_state(state, State::Failed(format!("stopped after {failures} failures: a request timed out while waiting for its lock")))
                {
                    // Clear only the retired connection's handles while the state lock is held,
                    // so a plugin restarted in the meantime keeps its own (#8297).
                    *lock(&self.notifier) = None;
                    retired_kill = lock(&self.kill).take().map(|(_, handle)| handle);
                    conn = Some(old);
                }
            }
        }
        drop(guard);
        if let Some(handle) = retired_kill {
            handle.terminate();
        }
        if let Some(conn) = conn {
            conn.shutdown();
        }
        if self.failed() != was_failed {
            refresh();
        }
    }

    /// Reloads the plugin registration from the restored folder after a startup rollback.
    fn reload_after_rollback(&self) {
        if self.rollback_reload.swap(false, Ordering::Relaxed)
            && let Err(e) = crate::load(&self.dir)
        {
            log::warn!("plugin {}: reloading the restored version failed: {e}", self.manifest.id);
        }
    }

    /// Starts the process when it isn't running (protocol 2: a transport runs while it's in a
    /// room, not only during calls).
    pub fn ensure_running(&self) -> Result<(), String> {
        self.ensure_running_by(None)
    }

    fn ensure_running_by(&self, deadline: Option<std::time::Instant>) -> Result<(), String> {
        if self.manifest.office.is_some() {
            return Err(format!("{} is an Office add-in: it runs in its task pane", self.manifest.id));
        }
        self.retry_stop_if_needed();
        self.check_blocked()?;
        self.start_requirements(deadline)?;
        let was_failed = self.failed();
        let r = self.ensure_running_inner(deadline);
        // Failures recorded while startup held the state lock could not be applied until now.
        self.apply_pending_failures();
        self.stop_if_blocked();
        let r = match r {
            Ok(()) if self.failed() => {
                let why = match &lock(&self.state).0 {
                    State::Failed(why) => why.clone(),
                    _ => format!("plugin {} stopped while starting", self.manifest.id),
                };
                Err(why)
            }
            r => r,
        };
        if let Err(e) = self.check_blocked() {
            self.reload_after_rollback();
            return Err(e);
        }
        if self.failed() != was_failed {
            refresh();
        }
        self.reload_after_rollback();
        r
    }

    fn ensure_running_inner(&self, deadline: Option<std::time::Instant>) -> Result<(), String> {
        let mut guard = if let Some(d) = deadline {
            loop {
                match self.state.try_lock() {
                    Ok(g) => break g,
                    Err(std::sync::TryLockError::Poisoned(p)) => break p.into_inner(),
                    Err(std::sync::TryLockError::WouldBlock) => {
                        if std::time::Instant::now() >= d {
                            let msg = format!("plugin {}: the request timed out while waiting for its lock", self.manifest.id);
                            self.record_lock_timeout(&msg);
                            return Err(msg);
                        }
                        #[cfg(not(target_arch = "wasm32"))]
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            }
        } else {
            lock(&self.state)
        };
        if !self.enabled() {
            return Err(format!("plugin {} is turned off", self.manifest.id));
        }
        let (state, failures) = &mut *guard;
        match state {
            State::Running(_) => Ok(()),
            State::Failed(why) => Err(why.clone()),
            State::Idle => match self.start(failures, deadline) {
                Ok(conn) => {
                    if !self.enabled() {
                        conn.shutdown();
                        let _ = lock(&self.kill).take();
                        return Err(format!("plugin {} is turned off", self.manifest.id));
                    }
                    *lock(&self.notifier) = conn.sender();
                    self.store_state(state, State::Running(conn));
                    Ok(())
                }
                Err(e) => {
                    if *failures >= MAX_FAILURES {
                        self.store_state(state, State::Failed(format!("stopped after {failures} failures: {e}")));
                        self.mark_failed();
                    }
                    Err(e)
                }
            },
        }
    }

    /// Sends a notification (protocol 2), without waiting for a request in progress.
    pub fn notify(&self, method: &str, params: Json) -> Result<(), String> {
        let n = lock(&self.notifier).clone().ok_or_else(|| format!("plugin {} isn't running", self.manifest.id))?;
        n.send(&json!({"jsonrpc": "2.0", "method": method, "params": params}))
    }

    /// Sends several notifications in one outbound queue entry, so a failed second half cannot
    /// leave a partial Join/Share announcement delivered.
    pub fn notify_all(&self, msgs: &[(&str, Json)]) -> Result<(), String> {
        let n = lock(&self.notifier).clone().ok_or_else(|| format!("plugin {} isn't running", self.manifest.id))?;
        let msgs: Vec<Json> = msgs.iter().map(|(method, params)| json!({"jsonrpc": "2.0", "method": method, "params": params})).collect();
        n.send_all(&msgs)
    }

    /// Answers one of the plugin's own requests (protocol 2's *anytime* requests).
    pub fn respond(&self, id: &Json, answer: Result<Json, HostError>) -> Result<(), String> {
        let n = lock(&self.notifier).clone().ok_or_else(|| format!("plugin {} isn't running", self.manifest.id))?;
        let msg = match answer {
            Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
            Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": {"code": e.code, "message": e.message, "data": e.data}}),
        };
        n.send(&msg)
    }

    /// Records a failure that happened outside a request (the process exited, a message was too
    /// long). The next use starts it again, until it failed too often.
    pub fn count_failure(&self, why: &str) {
        let was_failed = self.failed();
        self.count_failure_inner(why);
        if self.failed() != was_failed {
            refresh();
        }
    }

    fn count_failure_inner(&self, why: &str) {
        let mut guard = lock(&self.state);
        let (state, failures) = &mut *guard;
        *failures += 1;
        log::warn!("plugin {}: {why} (failure {failures} of {MAX_FAILURES})", self.manifest.id);
        if *failures >= MAX_FAILURES {
            self.mark_failed();
            if let State::Running(conn) = self.store_state(state, State::Failed(format!("stopped after {failures} failures: {why}"))) {
                conn.shutdown();
            }
            *lock(&self.notifier) = None;
        }
    }

    /// The process exited on its own: it's started again on next use. A marker from an older
    /// connection does not stop the replacement (#8297).
    pub fn exited(&self, generation: u64) {
        let mut guard = lock(&self.state);
        if matches!(&guard.0, State::Running(conn) if conn.generation() == generation) {
            self.store_state(&mut guard.0, State::Idle);
            self.last_exited.store(generation, Ordering::Relaxed);
            *lock(&self.notifier) = None;
        }
    }

    /// Whether `generation` was the last connection retired by `exited`.
    pub fn recently_exited(&self, generation: u64) -> bool {
        generation != 0 && self.last_exited.load(Ordering::Relaxed) == generation
    }

    /// Whether retirement of `generation` already counted its failure in a pending request.
    pub fn failure_counted(&self, generation: u64) -> bool {
        generation != 0 && self.failure_counted.load(Ordering::Relaxed) == generation
    }

    /// Whether any connection is running.
    pub fn is_running(&self) -> bool {
        self.retry_stop_if_needed();
        matches!(lock(&self.state).0, State::Running(_))
    }

    /// Whether `generation` is the currently running connection. Reads the generation without
    /// the state lock, so a slow request holding it never blocks the UI (#8297).
    pub fn is_current(&self, generation: u64) -> bool {
        self.retry_stop_if_needed();
        generation != 0 && self.current_generation.load(Ordering::Acquire) == generation
    }

    /// Records a failure from `generation`, ignoring a stale connection's marker.
    pub fn count_failure_from(&self, generation: u64, why: &str) {
        let was_failed = self.failed();
        let mut conn = None;
        {
            let mut guard = lock(&self.state);
            if guard.0.generation() != Some(generation) {
                return;
            }
            let (state, failures) = &mut *guard;
            *failures += 1;
            log::warn!("plugin {}: {why} (failure {failures} of {MAX_FAILURES})", self.manifest.id);
            if *failures >= MAX_FAILURES {
                self.mark_failed();
                if let State::Running(old) = self.store_state(state, State::Failed(format!("stopped after {failures} failures: {why}"))) {
                    conn = Some(old);
                }
                *lock(&self.notifier) = None;
            }
        }
        if let Some(conn) = conn {
            conn.shutdown();
        }
        if self.failed() != was_failed {
            refresh();
        }
    }

    /// Stops the plugin for a marker from `generation`, ignoring a stale connection's marker.
    pub fn fail_from(&self, generation: u64, why: &str) {
        let was_failed = self.failed();
        {
            let mut guard = lock(&self.state);
            if guard.0.generation() != Some(generation) {
                return;
            }
            if let State::Running(conn) = self.store_state(&mut guard.0, State::Failed(why.to_string())) {
                conn.shutdown();
            }
            self.mark_failed();
            *lock(&self.notifier) = None;
        }
        log::warn!("plugin {}: {why}", self.manifest.id);
        if !was_failed {
            refresh();
        }
    }

    /// Stops the plugin and marks it failed (it flooded the app, say) until it is reloaded.
    pub fn fail(&self, why: &str) {
        let was_failed = self.failed();
        {
            let mut guard = lock(&self.state);
            if let State::Running(conn) = self.store_state(&mut guard.0, State::Failed(why.to_string())) {
                conn.shutdown();
            }
            self.mark_failed();
            *lock(&self.notifier) = None;
        }
        log::warn!("plugin {}: {why}", self.manifest.id);
        if !was_failed {
            refresh();
        }
    }

    /// A co-editing transport (its manifest has `collab`).
    pub fn is_transport(&self) -> bool {
        self.manifest.collab.is_some() && self.manifest.office.is_none()
    }

    /// False once turned off with [`set_enabled`].
    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::Relaxed)
    }

    /// `off`, `blocked: …`, `ready` (not started), `running`, or `failed: …`.
    pub fn status(&self) -> String {
        self.retry_stop_if_needed();
        self.status_inner()
    }

    fn status_inner(&self) -> String {
        if !self.enabled() {
            return "off".into();
        }
        if let Some(b) = lock(&self.blocked).first() {
            return format!("blocked: {}", b.message);
        }
        // A plugin busy with an event (on another thread) is running; asking doesn't wait for it.
        let guard = match self.state.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return "running".into(),
        };
        match &guard.0 {
            State::Idle => "ready".into(),
            State::Running(_) => "running".into(),
            State::Failed(why) => format!("failed: {why}"),
        }
    }

    /// `disabled` (turned off), `blocked` (manifest 1.3), `failed`, `running` or `loaded` (not
    /// started yet).
    pub fn state(&self) -> &'static str {
        self.retry_stop_if_needed();
        self.state_inner()
    }

    fn state_inner(&self) -> &'static str {
        if !self.enabled() {
            "disabled"
        } else if self.is_blocked() {
            "blocked"
        } else if self.failed() {
            "failed"
        } else {
            match self.state.try_lock() {
                Ok(g) if !matches!(g.0, State::Running(_)) => "loaded",
                Err(std::sync::TryLockError::Poisoned(g)) if !matches!(g.get_ref().0, State::Running(_)) => "loaded",
                // Busy in a request: running.
                _ => "running",
            }
        }
    }

    /// The plugin as `plugins.list` reports it.
    pub fn info(&self) -> Json {
        let m = &self.manifest;
        json!({
            "state": self.state(),
            "blockedBy": self.blocked_by(),
            "requires": m.requires,
            "requiredBy": required_by(&m.id),
            "id": m.id,
            "name": m.name,
            "version": m.version,
            "description": m.description,
            "homepage": m.homepage,
            "author": m.author,
            "apps": m.apps,
            "enabled": self.enabled(),
            "dir": self.dir.display().to_string(),
            "source": self.source.clone().unwrap_or(Json::Null),
            "status": self.status(),
            "commands": m.commands.iter().map(|c| json!({
                "id": c.id, "label": c.label, "description": c.description, "params": c.params,
            })).collect::<Vec<_>>(),
            "ui": m.ui(),
            "macros": m.macros,
            "kind": if m.office.is_some() { "office" } else { "native" },
            "collab": m.collab,
            "office": m.office.as_ref().map(|o| json!({
                "id": o.office_id, "permissions": o.permissions, "sourceLocation": o.source_location,
                "requirements": o.requirements, "methods": o.methods, "iconUrl": o.icon_url,
            })),
        })
    }

    fn stop(&self) {
        // Terminate the child first: a slow request (a document event, say) holds the state lock
        // while waiting for the plugin, and killing it unblocks that request before we wait here (#8297).
        let handle = lock(&self.kill).take().map(|(_, handle)| handle);
        if let Some(handle) = handle {
            handle.terminate();
        }
        let conn = {
            let mut guard = lock(&self.state);
            *lock(&self.notifier) = None;
            if matches!(&guard.0, State::Running(_))
                && let State::Running(conn) = self.store_state(&mut guard.0, State::Idle)
            {
                Some(conn)
            } else {
                None
            }
        };
        if let Some(conn) = conn {
            conn.shutdown();
        }
    }
}

/// The interface language `initialize` passes as `host.language` (protocol 1.2), a BCP 47 tag.
fn language_slot() -> &'static Mutex<Option<String>> {
    static LANGUAGE: Mutex<Option<String>> = Mutex::new(None);
    &LANGUAGE
}

/// Sets the interface language plugins started from now on are told (`host.language`). Tags
/// that aren't BCP 47-shaped (letters, digits and `-`, at most 35 characters) are ignored.
pub fn set_host_language(tag: &str) {
    let ok = !tag.is_empty() && tag.len() <= 35 && tag.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    if ok {
        *lock(language_slot()) = Some(tag.to_string());
    }
}

/// The interface language plugins are told, if the app set one.
pub fn host_language() -> Option<String> {
    lock(language_slot()).clone()
}

// ---------------------------------------------------------------- the registry

/// Plugins are application-wide, like Word's add-ins: one set per process.
fn loaded() -> &'static Mutex<Vec<Arc<Plugin>>> {
    static LOADED: OnceLock<Mutex<Vec<Arc<Plugin>>>> = OnceLock::new();
    LOADED.get_or_init(|| Mutex::new(Vec::new()))
}

/// The plugin with this id.
pub fn get(id: &str) -> Option<Arc<Plugin>> {
    lock(loaded()).iter().find(|p| p.manifest.id == id).cloned()
}

/// Every loaded plugin, in load order.
pub fn list() -> Vec<Arc<Plugin>> {
    lock(loaded()).clone()
}

/// Loads the plugin in `path` (a folder holding `plugin.json`, or the manifest itself). A plugin
/// with the same id is unloaded first. The process starts on first use.
pub fn load(path: &Path) -> Result<Arc<Plugin>, String> {
    let (manifest, dir) = read_manifest(path)?;
    Ok(add(manifest, dir))
}

/// Reads the manifest in `path` (a folder holding `plugin.json` or `manifest.xml`, or the
/// manifest itself) without loading it. Returns it and the plugin's folder.
pub fn read_manifest(path: &Path) -> Result<(Manifest, PathBuf), String> {
    let (dir, file) = if path.is_dir() {
        // An Office add-in's folder holds `manifest.xml` instead of `plugin.json`.
        let office = path.join(office::MANIFEST_FILE);
        let file = if !path.join(MANIFEST).is_file() && office.is_file() { office } else { path.join(MANIFEST) };
        (path.to_path_buf(), file)
    } else {
        (path.parent().unwrap_or(Path::new(".")).to_path_buf(), path.to_path_buf())
    };
    let len = std::fs::metadata(&file).map_err(|e| format!("{}: {e}", file.display()))?.len();
    if len > MAX_MANIFEST_BYTES {
        return Err(format!("{}: manifest larger than 1 MiB", file.display()));
    }
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let is_office = file.extension().is_some_and(|e| e.eq_ignore_ascii_case("xml"));
    let manifest = if is_office { office::parse_manifest(&text, HOST_ID)? } else { Manifest::parse(&text)? };
    let dir = std::fs::canonicalize(&dir).unwrap_or(dir);
    Ok((manifest, dir))
}

/// Adds a parsed manifest, replacing a plugin with the same id (tests and [`load`]).
pub fn add(manifest: Manifest, dir: PathBuf) -> Arc<Plugin> {
    let plugin = Arc::new(Plugin::new(manifest, dir));
    let old = {
        let mut all = lock(loaded());
        let old = all.iter().position(|p| p.manifest.id == plugin.manifest.id).map(|i| all.remove(i));
        all.push(plugin.clone());
        old
    };
    if let Some(old) = old {
        old.enabled.store(false, std::sync::atomic::Ordering::Relaxed);
        old.stop();
    }
    log::info!("plugin {} {} loaded from {}", plugin.manifest.id, plugin.manifest.version, plugin.dir.display());
    // Its requirements, and those of the add-ins that need it, are resolved again.
    refresh();
    plugin
}

// ---------------------------------------------------------------- requirements (manifest 1.3)

fn resolution() -> &'static Mutex<requires::Resolution> {
    static RESOLUTION: OnceLock<Mutex<requires::Resolution>> = OnceLock::new();
    RESOLUTION.get_or_init(|| Mutex::new(requires::Resolution::default()))
}

/// This app as requirements see it: its version, protocol, features and the Office.js API sets.
pub fn host_info() -> requires::HostInfo {
    requires::HostInfo {
        id: HOST_ID.into(),
        name: HOST_NAME.into(),
        version: version::Version::parse(env!("CARGO_PKG_VERSION")).unwrap_or(version::Version::new(0, 0, 0)),
        protocol: version::Version::parse(PROTOCOL).unwrap_or(version::Version::new(1, 0, 0)),
        features: FEATURES.iter().map(|f| f.to_string()).collect(),
        api_sets: office::API_SETS.iter().map(|(n, (major, minor))| (n.to_string(), version::Version::new(*major, *minor, 0))).collect(),
        methods: office::API_METHODS.iter().map(|m| m.to_string()).collect(),
    }
}

/// The loaded plugins as [`requires::resolve`] sees them.
pub fn nodes() -> Vec<requires::Node> {
    list().iter().map(|p| node_of(p)).collect()
}

fn node_of(p: &Plugin) -> requires::Node {
    requires::Node {
        id: p.manifest.id.clone(),
        name: p.manifest.name.clone(),
        version: p.manifest.version.clone(),
        enabled: p.enabled(),
        failed: p.failed(),
        requires: p.manifest.requires.clone(),
        office: p.manifest.office.as_ref().map(|o| requires::OfficeNeeds { sets: o.requirements.clone(), methods: o.methods.clone() }),
    }
}

/// Resolves every loaded plugin's requirements together and applies the outcome: blocked
/// plugins lose their commands, ribbon and menu items (and their process stops), unblocked ones
/// get them back. Runs whenever plugins arrive, leave or turn on or off, and when one fails for
/// good.
pub fn refresh() -> requires::Resolution {
    // One at a time: a resolution computed from an older list must not land after a newer one.
    static REFRESHING: Mutex<()> = Mutex::new(());
    let _one = lock(&REFRESHING);
    let plugins = list();
    let nodes: Vec<requires::Node> = plugins.iter().map(|p| node_of(p)).collect();
    let r = requires::resolve(&nodes, &host_info());
    for p in &plugins {
        let now = r.blocked.get(&p.manifest.id).cloned().unwrap_or_default();
        let was_blocked = {
            let mut b = lock(&p.blocked);
            let was = !b.is_empty();
            *b = now;
            was
        };
        let blocked = p.is_blocked();
        if blocked && !was_blocked {
            log::info!("plugin {} is blocked: {}", p.manifest.id, p.blocked_by().first().map(|b| b.message.as_str()).unwrap_or(""));
        }
        if blocked {
            // Not while it's answering (this may run from inside one of its requests); if a
            // reader holds state, leave a pending cleanup that reader or the next request runs.
            p.stop_if_blocked();
        }
    }
    *lock(resolution()) = r.clone();
    r
}

/// The loaded plugins that require `id` (not optionally).
pub fn required_by(id: &str) -> Vec<String> {
    lock(resolution()).required_by.get(id).cloned().unwrap_or_default()
}

/// The plugins in start order: required ones before those that need them.
pub fn start_order() -> Vec<String> {
    lock(resolution()).order.clone()
}

/// The turned-on plugins that need `id`, directly or through others (what turning it off or
/// removing it would block), in start order.
pub fn dependents(id: &str) -> Vec<String> {
    let r = lock(resolution()).clone();
    let mut out: Vec<String> = Vec::new();
    let mut todo = vec![id.to_string()];
    while let Some(x) = todo.pop() {
        for u in r.required_by.get(&x).into_iter().flatten() {
            if u != id && !out.contains(u) && get(u).is_some_and(|p| p.enabled()) {
                out.push(u.clone());
                todo.push(u.clone());
            }
        }
        if out.len() > 10_000 {
            break;
        }
    }
    out.sort_by_key(|x| r.order.iter().position(|o| o == x));
    out
}

/// Installing `manifest` would put it out of range for these turned-on plugins that require it.
pub fn conflicts(manifest: &Manifest) -> Vec<requires::Conflict> {
    requires::conflicts(&nodes(), &manifest.id, &manifest.name, &manifest.version)
}

/// `id`'s requirements that are missing or out of range (optional ones too).
pub fn missing(id: &str) -> Vec<requires::Missing> {
    let all = nodes();
    all.iter().find(|n| n.id == id).map(|n| requires::missing(n, &all)).unwrap_or_default()
}

/// `plugins.requirements`: whether `id`'s requirements are met, and the tree of the add-ins it
/// needs (`{id, need, have, state, optional, children}`, `state` `missing` for one that isn't
/// installed). Bounded by [`requires::MAX_DEPTH`] and cycles.
pub fn requirements(id: &str) -> Result<Json, String> {
    let p = get(id).ok_or_else(|| format!("no plugin `{id}` is loaded"))?;
    fn tree(p: &Plugin, seen: &mut Vec<String>, depth: usize, budget: &mut usize) -> Vec<Json> {
        p.manifest
            .requires
            .addins
            .iter()
            .map(|r| {
                let dep = get(&r.id);
                if *budget == 0 {
                    return json!({"id": r.id, "name": r.label(), "state": "limit", "children": []});
                }
                *budget -= 1;
                let mut node = json!({
                    "id": r.id, "name": dep.as_ref().map(|d| d.manifest.name.clone()).unwrap_or_else(|| r.label()),
                    "need": r.need(), "have": dep.as_ref().map(|d| d.manifest.version.clone()),
                    "state": dep.as_ref().map_or("missing", |d| d.state()), "optional": r.optional, "why": r.why,
                    "github": r.github, "children": [],
                });
                if let Some(d) = dep
                    && depth < requires::MAX_DEPTH
                    && !seen.contains(&r.id)
                {
                    seen.push(r.id.clone());
                    node["children"] = Json::Array(tree(&d, seen, depth + 1, budget));
                    seen.pop();
                }
                node
            })
            .collect()
    }
    let mut seen = vec![id.to_string()];
    let mut budget = 10_000usize;
    Ok(json!({
        "id": id,
        "satisfied": !p.is_blocked(),
        "blockedBy": p.blocked_by(),
        "tree": tree(&p, &mut seen, 0, &mut budget),
    }))
}

/// Turns a loaded plugin off or back on. Off, it stays listed, but its commands are refused, its
/// ribbon and menu items are gone and its process is stopped. Returns whether anything changed.
pub fn set_enabled(id: &str, on: bool) -> Result<bool, String> {
    let plugin = get(id).ok_or_else(|| format!("no plugin `{id}` is loaded"))?;
    if plugin.enabled() == on {
        return Ok(false);
    }
    if on {
        // A plugin that failed too often gets a fresh start; deferred timeouts from before the
        // toggle are cleared under the same state lock apply_pending_failures uses (#8297).
        let mut guard = lock(&plugin.state);
        plugin.store_state(&mut guard.0, State::Idle);
        guard.1 = 0;
        plugin.pending_failures.store(0, Ordering::Relaxed);
        plugin.stop_pending.store(0, Ordering::Relaxed);
        plugin.failed.store(false, Ordering::Relaxed);
        plugin.enabled.store(true, Ordering::Relaxed);
    } else {
        plugin.enabled.store(false, Ordering::Relaxed);
        plugin.stop();
    }
    log::info!("plugin {id} turned {}", if on { "on" } else { "off" });
    // Blocks or unblocks the plugins that need it.
    refresh();
    Ok(true)
}

/// Retires every loaded plugin and stops its process without waiting on a hung worker, so
/// plugins don't outlive the app on shutdown. Queued event workers can no longer restart a
/// retired plugin because its `enabled` flag is cleared.
pub fn retire_all() {
    let plugins: Vec<Arc<Plugin>> = {
        let mut all = lock(loaded());
        std::mem::take(&mut *all)
    };
    for p in &plugins {
        p.enabled.store(false, Ordering::Relaxed);
        let handle = lock(&p.kill).take().map(|(_, handle)| handle);
        if let Some(handle) = handle {
            handle.terminate();
        }
        if let Ok(mut guard) = p.state.try_lock() {
            *lock(&p.notifier) = None;
            if let State::Running(conn) = p.store_state(&mut guard.0, State::Idle) {
                conn.shutdown();
            }
        }
    }
    refresh();
}

/// Unloads a plugin and asks its process to exit. True when it was loaded.
pub fn unload(id: &str) -> bool {
    let removed = remove(id);
    if removed {
        // The plugins that needed it are blocked now.
        refresh();
    }
    removed
}

/// Takes a plugin out of the list and stops it (no resolution).
fn remove(id: &str) -> bool {
    let plugin = {
        let mut all = lock(loaded());
        let Some(i) = all.iter().position(|p| p.manifest.id == id) else { return false };
        all.remove(i)
    };
    // A queued event worker may still hold this instance: its `enabled` flag is cleared so it
    // cannot start the removed plugin's process again after unload returns.
    plugin.enabled.store(false, std::sync::atomic::Ordering::Relaxed);
    plugin.stop();
    true
}

/// Plugin folders to load at startup: each folder in [`PATH_ENV`], then `extra`. A folder holding
/// `plugin.json` is one plugin; otherwise each of its subfolders holding one is.
pub fn discover(extra: &[PathBuf]) -> Vec<PathBuf> {
    let env: Vec<PathBuf> = std::env::var_os(PATH_ENV).map(|v| std::env::split_paths(&v).collect()).unwrap_or_default();
    discover_folders(&env, extra)
}

/// Restores the `.replaced-<id>-<pid>` predecessor beside a directly named pending root.
fn restore_direct_root(root: &Path, is_plugin: &impl Fn(&Path) -> bool) {
    let (Some(parent), Some(name)) = (root.parent(), root.file_name().and_then(|n| n.to_str())) else { return };
    let Ok(entries) = std::fs::read_dir(parent) else { return };
    let mut best: Option<(std::time::SystemTime, u32, PathBuf)> = None;
    for e in entries.flatten() {
        let fname = e.file_name();
        let Some(fname) = fname.to_str() else { continue };
        let Some(rest) = fname.strip_prefix(".replaced-") else { continue };
        let Some((id, pid)) = rest.rsplit_once('-') else { continue };
        let Ok(pid) = pid.parse::<u32>() else { continue };
        let backup = e.path();
        if id != name || !is_plugin(&backup) || backup.join(crate::install::PENDING_CONSENT).exists() {
            continue;
        }
        let mtime = std::fs::metadata(&backup).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(t, p, _)| (mtime, pid) > (*t, *p)) {
            best = Some((mtime, pid, backup));
        }
    }
    if let Some((_, _, backup)) = best {
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::rename(&backup, root);
    }
}

/// [`discover`] from the environment folders given outright, without reading [`PATH_ENV`]: a
/// test of discovery itself can then say exactly what discovery sees (#8297).
pub fn discover_folders(env: &[PathBuf], extra: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = env.to_vec();
    roots.extend(extra.iter().cloned());
    let mut out = Vec::new();
    let is_plugin = |p: &Path| p.join(MANIFEST).is_file() || p.join(office::MANIFEST_FILE).is_file();
    for root in roots {
        if !root.exists()
            && let Some(parent) = root.parent()
            && let Some(_swap) = crate::install::swap_lock(parent)
            && !root.exists()
        {
            restore_direct_root(&root, &is_plugin);
        }
        if is_plugin(&root) {
            let scoped = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
            if let Some(parent) = scoped.parent()
                && let Some(name) = scoped.file_name().and_then(|n| n.to_str())
            {
                if let Some(_swap) = crate::install::swap_lock_wait(parent, std::time::Duration::from_secs(2)) {
                    crate::install::recover_settlements_for(parent, Some(name));
                }
                if crate::install::has_rollback_marker(parent, name, &scoped) {
                    continue;
                }
            }
            if root.join(crate::install::PENDING_CONSENT).exists()
                && let Some(parent) = root.parent()
                && let Some(_swap) = crate::install::swap_lock(parent)
                && root.join(crate::install::PENDING_CONSENT).exists()
            {
                restore_direct_root(&root, &is_plugin);
            }
            if !root.join(crate::install::PENDING_CONSENT).exists() {
                out.push(if scoped.exists() { scoped } else { root });
            }
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        // Only the lock owner may recover a swap; a missing target beside a backup may simply be
        // the middle of another process's two renames.
        let swap_guard = crate::install::swap_lock_wait(&root, std::time::Duration::from_secs(2));
        let mut best_backup: std::collections::BTreeMap<String, (std::time::SystemTime, u32, PathBuf)> = std::collections::BTreeMap::new();
        for e in entries.flatten() {
            if swap_guard.is_none() {
                break;
            }
            let name = e.file_name();
            let Some(name) = name.to_str() else { continue };
            let Some(rest) = name.strip_prefix(".replaced-") else { continue };
            let Some((id, pid)) = rest.rsplit_once('-') else { continue };
            let Ok(pid) = pid.parse::<u32>() else { continue };
            let target = root.join(id);
            let backup = e.path();
            let backup_is_plugin = backup.join(MANIFEST).is_file() || backup.join(office::MANIFEST_FILE).is_file();
            if !backup_is_plugin || backup.join(crate::install::PENDING_CONSENT).exists() {
                continue;
            }
            let pending_target = target.join(crate::install::PENDING_CONSENT).exists();
            if !target.exists() || pending_target {
                let mtime = std::fs::metadata(&backup).and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
                let slot = best_backup.entry(id.to_string()).or_insert((mtime, pid, backup.clone()));
                if (mtime, pid) > (slot.0, slot.1) {
                    *slot = (mtime, pid, backup);
                }
            }
        }
        for (id, (_, _, backup)) in best_backup {
            // An interrupted update whose candidate never got consent: restore the newest
            // proven predecessor; a pending first install has no backup and stays excluded.
            let target = root.join(&id);
            if target.join(crate::install::PENDING_CONSENT).exists() {
                let _ = std::fs::remove_dir_all(&target);
            }
            let _ = std::fs::rename(&backup, &target);
        }
        if swap_guard.is_some() {
            crate::install::recover_settlements(&root);
        }
        let Ok(entries) = std::fs::read_dir(&root) else { continue };
        let mut dirs: Vec<PathBuf> = entries
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| is_plugin(p))
            // An install interrupted between staging and its swap leaves `.installing-…` or
            // `.replaced-…` beside the plugins; they are not for normal autoload to register.
            .filter(|p| {
                !p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with(".installing-") || n.starts_with(".replaced-") || n.starts_with(".discard-"))
            })
            .filter(|p| !p.join(crate::install::PENDING_CONSENT).exists())
            .filter(|p| {
                !p.parent()
                    .zip(p.file_name().and_then(|n| n.to_str()))
                    .is_some_and(|(parent, name)| crate::install::has_rollback_marker(parent, name, p))
            })
            .collect();
        dirs.sort();
        out.extend(dirs);
    }
    out
}

/// Loads every plugin [`discover`] finds; failures (a plugin made only for other apps among
/// them) are returned and logged, not fatal.
pub fn autoload(extra: &[PathBuf]) -> Vec<(PathBuf, Result<String, String>)> {
    discover(extra)
        .into_iter()
        .map(|dir| {
            let r = load(&dir).map(|p| p.manifest.id.clone());
            if let Err(e) = &r {
                log::warn!("plugin {}: {e}", dir.display());
            }
            (dir, r)
        })
        .collect()
}

// ---------------------------------------------------------------- commands

/// What a plugin command asks the engine to do.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CommandReply {
    /// Engine commands to run, in order: `(id, params)`.
    pub commands: Vec<(String, Json)>,
    /// A message to show the user.
    pub message: Option<String>,
    /// Anything else the plugin returned (handed back to the caller).
    pub result: Json,
    /// An Office add-in's command: what the app opens or calls (no process is involved).
    pub office: Option<office::OfficeCommand>,
    /// A local file to open after the step (protocol 1.2).
    pub open: Option<OpenRequest>,
    /// A dialog to show after the step (protocol 1.2).
    pub dialog: Option<Dialog>,
    /// `collab.join`: a room to join or start (protocol 2), as the plugin gave it.
    pub collab_join: Option<Json>,
}

/// Most engine commands one plugin command may run.
pub const MAX_REPLY_COMMANDS: usize = 10_000;

/// Runs one of a plugin's commands. `context` describes the document (selection, paragraph).
pub fn run_command(plugin_id: &str, command: &str, params: Json, context: Json) -> Result<CommandReply, String> {
    run_command_with(plugin_id, command, params, context, &mut |_, _| Err(HostError::unknown()))
}

/// [`run_command`], answering the plugin's `host/…` requests with `host` while it runs.
pub fn run_command_with(plugin_id: &str, command: &str, params: Json, context: Json, host: &mut HostHandler<'_>) -> Result<CommandReply, String> {
    let plugin = get(plugin_id).ok_or_else(|| format!("no plugin `{plugin_id}` is loaded"))?;
    if !plugin.enabled() {
        return Err(format!("plugin {plugin_id} is turned off (File › Options › Add-ins)"));
    }
    plugin.check_blocked()?;
    if !plugin.manifest.commands.iter().any(|c| c.id == command) {
        return Err(format!("plugin {plugin_id} has no command `{command}`"));
    }
    if let Some(o) = &plugin.manifest.office {
        let what = o.commands.get(command).cloned().ok_or_else(|| format!("plugin {plugin_id} has no command `{command}`"))?;
        return Ok(CommandReply { office: Some(what), ..Default::default() });
    }
    let r = plugin.request_with("commands/run", json!({"command": command, "params": params, "context": context}), COMMAND_TIMEOUT, host)?;
    let reply = parse_reply(r)?;
    // What the dialog's OK and buttons run must be the plugin's commands, or they could only fail.
    if let Some(d) = &reply.dialog
        && let Some(unknown) = d.commands().find(|c| plugin.manifest.command(c).is_none())
    {
        return Err(format!("the dialog runs `{unknown}`, which isn't one of plugin {plugin_id}'s commands"));
    }
    Ok(reply)
}

/// Sends a macro plugin one of its `macros/…` requests (protocol 1.1), answering its `host/…`
/// requests with `host` meanwhile.
pub fn call_macros(plugin_id: &str, method: &str, params: Json, host: &mut HostHandler<'_>) -> Result<Json, String> {
    let plugin = get(plugin_id).ok_or_else(|| format!("no plugin `{plugin_id}` is loaded"))?;
    if !plugin.enabled() {
        return Err(format!("plugin {plugin_id} is turned off (File › Options › Add-ins)"));
    }
    plugin.check_blocked()?;
    if plugin.manifest.macros.is_none() || !method.starts_with("macros/") {
        return Err(format!("plugin {plugin_id} doesn't run macros"));
    }
    plugin.request_with(method, params, COMMAND_TIMEOUT, host)
}

/// The active plugins that run macros, with their language.
pub fn macro_plugins() -> Vec<(String, String)> {
    list()
        .into_iter()
        .filter(|p| p.active())
        .filter_map(|p| p.manifest.macros.as_ref().map(|m| (p.manifest.id.clone(), m.language.clone())))
        .collect()
}

fn parse_reply(r: Json) -> Result<CommandReply, String> {
    let mut reply = CommandReply {
        message: r.get("message").and_then(Json::as_str).map(str::to_string),
        result: r.get("result").cloned().unwrap_or(Json::Null),
        open: r.get("open").filter(|o| !o.is_null()).map(dialog::parse_open).transpose()?,
        dialog: r.get("dialog").filter(|d| !d.is_null()).map(dialog::parse_dialog).transpose()?,
        ..Default::default()
    };
    if let Some(list) = r.get("commands") {
        let list = list.as_array().ok_or("`commands` must be an array")?;
        if list.len() > MAX_REPLY_COMMANDS {
            return Err(format!("a plugin command may run at most {MAX_REPLY_COMMANDS} commands"));
        }
        for c in list {
            let id = c.get("command").and_then(Json::as_str).ok_or("each entry of `commands` needs a `command` id")?;
            reply.commands.push((id.to_string(), c.get("params").cloned().unwrap_or(Json::Null)));
        }
    }
    if let Some(j) = r.get("collab").and_then(|c| c.get("join")).filter(|j| !j.is_null()) {
        if !j.is_object() {
            return Err("`collab.join` must be an object".into());
        }
        reply.collab_join = Some(j.clone());
    }
    Ok(reply)
}

/// The active co-editing transports (protocol 2), in load order.
pub fn transports() -> Vec<Arc<Plugin>> {
    list().into_iter().filter(|p| p.active() && p.is_transport()).collect()
}

#[cfg(test)]
mod tests;
