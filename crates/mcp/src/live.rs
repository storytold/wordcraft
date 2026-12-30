//! `wordcraft-cli mcp` without `--headless`: each tool call goes to the open WordCraft window while the person
//! lets agents use it (File › Options › Agents › Let AI agents use this window; with the suite's
//! `AI-MCP` flag, the ArtCraft Launcher's switch), found through the connection file its
//! agent link publishes, and otherwise to a session without a window. The file is read again
//! before every call, so the app may start, quit or move to another port while the MCP client
//! stays connected, and the client's configuration holds no port and no token.
//!
//! While agents may use the app but it is closed, the closed-app choice of File › Options › Agents
//! (or `--when-closed`) decides: start WordCraft and wait for it, work without a window in the
//! agent folders, or answer with an error that asks to open it. A session that went headless stays
//! headless, so documents don't move under the agent.
//!
//! The lookup is the framework's, shared by every Craft app (`craft::automation::agents::Live`);
//! this module supplies WordCraft's parts: its saved agent settings, its window client
//! ([`Remote::window`], with the challenge handshake) and its headless session ([`Headless`],
//! always confined to folders).

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use craft::automation::agents::{self, AgentSettings, Consent, HeadlessFolders, LaunchFn, Route, Window};
use craft::settings::{Location, OpenOptions, Settings, SettingsStore};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use wordcraft_engine::file_access::{self, AutomationRoots};

use crate::Headless;
use crate::backend::{Backend, Remote};

pub use craft::automation::agents::WhenAppClosed;
pub use craft::control::agents::AgentFolders;

/// The id the ArtCraft Launcher's app list names WordCraft by (its catalog id).
pub const LAUNCHER_APP_ID: &str = "wordcraft";
/// The app's name in messages and in its default agent folder.
pub const APP_NAME: &str = "WordCraft";
/// The desktop app's file name beside the CLI (without `.exe`).
const APP_EXE: &str = "wordcraft";

/// The part of the app's saved settings `mcp` reads: File › Options › Agents, the `integrations`
/// section of `config.toml`, read as the app's settings store reads it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct AgentPrefs {
    integrations: Integrations,
}

/// File › Options › Agents as the app saves it (`wordcraft_ui_egui::prefs::Integrations`): the
/// framework's agent settings flat in the `integrations` section, and the person's own consent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Integrations {
    #[serde(flatten)]
    pub agents: AgentSettings,
    /// Without the suite's `AI-MCP` flag, the person lets agents use the open window
    /// (`connectAgents`, File › Options › Agents › Let AI agents use this window).
    pub connect_agents: bool,
}

impl Settings for AgentPrefs {
    const APP_ID: &'static str = "wordcraft";
    const SCHEMA_VERSION: u32 = 1;
}

/// The agent settings saved in the settings folder `dir`; the defaults when nothing is saved or
/// the file can't be read (a value that doesn't fit resets only itself, as in the app). The CLI
/// never fails over the app's settings.
pub fn read_agent_settings(dir: &Path) -> AgentSettings {
    read_integrations(dir).agents
}

/// [`read_agent_settings`] with the person's own consent.
pub fn read_integrations(dir: &Path) -> Integrations {
    SettingsStore::<AgentPrefs>::read(&OpenOptions::new(Location::Dir(dir.to_path_buf()))).0.integrations
}

/// The suite's `AI-MCP` flag (`ArtCraft/flags.toml` or `CRAFT_FLAGS`): with it the launcher's
/// switch decides whether agents may use the window; without it the person's consent in File ›
/// Options › Agents.
pub fn mcp_flag() -> bool {
    agents::mcp_flag()
}

/// Whether the person lets agents use the open window now ([`agents::agents_allowed`]): with the
/// suite's `AI-MCP` flag the launcher's switch, without it `connect_agents` (File › Options ›
/// Agents › Let AI agents use this window).
pub fn agents_allowed_now(connect_agents: bool) -> bool {
    agents::agents_allowed(agents::mcp_flag(), agents::launcher_allows(LAUNCHER_APP_ID), connect_agents)
}

/// Where the person lets agents use WordCraft's window, for messages: the launcher's switch with the
/// suite's `AI-MCP` flag, otherwise File › Options › Agents.
pub fn how_to_let_agents_in() -> &'static str {
    if agents::mcp_flag() {
        "turn on AI agents in ArtCraft Launcher › Settings › AI agents"
    } else {
        "turn on File › Options › Agents › Let AI agents use this window in WordCraft"
    }
}

/// Whether `folders` (the window's saved agent folders) are `read` and `write`, compared as
/// resolved paths: then `mcp` sends its calls to the window, which checks each against the roots it
/// confines agents to now ([`AGENT_ROOTS`]). A saved folder that is relative (the window resolves it
/// in its own working folder, not this one), missing or can't be resolved matches nothing.
pub fn same_folders(folders: &AgentFolders, read: Option<&Path>, write: Option<&Path>) -> bool {
    let same = |a: Option<&Path>, b: Option<&Path>| match (a.filter(|a| a.is_absolute()).map(std::fs::canonicalize), b.map(std::fs::canonicalize)) {
        (Some(Ok(a)), Some(Ok(b))) => a == b,
        _ => false,
    };
    same(folders.read.as_deref(), read) && same(folders.write.as_deref(), write)
}

/// The request parameter that carries the roots `mcp` was started with to the window, which runs
/// the request only while they are the roots it confines agents to (RFC-0015 §6).
pub const AGENT_ROOTS: &str = "agentRoots";

/// `params` with [`AGENT_ROOTS`] set to `read` and `write`, so the window checks them against its
/// own roots when it runs the request rather than this process reading its settings file.
fn bound_to_roots(params: Value, read: &Path, write: &Path) -> Result<Value, String> {
    let mut params = match params {
        Value::Object(map) => map,
        Value::Null => serde_json::Map::new(),
        _ => return Err("a request to the window must take named parameters, so it can carry this server's roots".into()),
    };
    params.insert(AGENT_ROOTS.into(), serde_json::json!({"read": read.to_string_lossy(), "write": write.to_string_lossy()}));
    Ok(Value::Object(params))
}

/// What `mcp` needs to find the window, and to work without one.
pub struct LiveConfig {
    /// The app's settings folder: connection file, token file and settings.
    pub config_dir: PathBuf,
    /// Overrides the closed-app choice (`--when-closed`).
    pub when_closed: Option<WhenAppClosed>,
    /// The folders a headless session uses (`--automation-read-root`, `--automation-write-root`);
    /// while agents may use the app they replace its agent folders.
    pub read_root: Option<PathBuf>,
    pub write_root: Option<PathBuf>,
    /// The author of a headless session's tracked changes and comments (`--author`).
    pub author: Option<String>,
    /// The region a headless session starts in, so its first document and `file.new` use the
    /// region's paper (#4728); `None` keeps the engine's default.
    pub system_region: Option<wordcraft_engine::Region>,
    /// Starts the app; `None` when this install can't ([`launcher`]).
    pub launch: Option<LaunchFn>,
    pub launch_timeout: Duration,
    /// Whether the person lets agents use the app now, given the saved `connect_agents`
    /// ([`agents_allowed_now`]); tests replace it.
    pub allowed: fn(bool) -> bool,
    /// The folder agents use when the person chose none: `Documents/ArtCraft/Agents/WordCraft`;
    /// tests replace it.
    pub default_folder: Option<PathBuf>,
    /// Whether calls to the window carry the roots ([`AGENT_ROOTS`]), so the window runs them only
    /// while those are the roots it confines agents to (RFC-0015 §6): without the suite's `AI-MCP`
    /// flag. With it the roots are for headless work only and the window confines calls to its own
    /// agent folders, as before the person's own consent.
    pub bind_roots: bool,
    /// Prepares each headless session as the host's own headless sessions are prepared (an
    /// optional module the person turned on, such as LawCraft), so falling back from the window
    /// keeps what the host offers. `None`: a core session.
    pub prepare: Option<fn(&mut wordcraft_engine::Session)>,
}

impl LiveConfig {
    /// The app with its settings in `config_dir`, as it is installed.
    pub fn new(config_dir: PathBuf) -> Self {
        Self {
            config_dir,
            when_closed: None,
            read_root: None,
            write_root: None,
            author: None,
            system_region: None,
            launch: None,
            launch_timeout: agents::LAUNCH_TIMEOUT,
            allowed: agents_allowed_now,
            default_folder: craft::control::agents::default_folder(APP_NAME),
            bind_roots: true,
            prepare: None,
        }
    }

    /// [`Self::new`] for the app's own settings folder (`WORDCRAFT_PROFILE_DIR`, otherwise the
    /// platform's); `None` without one (no home folder).
    pub fn installed() -> Option<Self> {
        wordcraft_control_key::settings_dir().map(Self::new)
    }
}

type Shared = agents::Live<Arc<Mutex<Remote>>, Arc<Mutex<Headless>>>;

/// The backend of plain `mcp`; see the module docs.
pub struct Live {
    shared: Shared,
    config_dir: PathBuf,
    default_folder: Option<PathBuf>,
    /// What `agent_folders` needs to tell where the next call will work before any call ran.
    when_closed: Option<WhenAppClosed>,
    read_root: Option<PathBuf>,
    write_root: Option<PathBuf>,
    allowed: fn(bool) -> bool,
    bind_roots: bool,
}

/// A headless session confined to `folders`: never one without folders (rule 18).
fn headless(
    folders: &HeadlessFolders,
    author: Option<&str>,
    region: Option<&wordcraft_engine::Region>,
    prepare: Option<fn(&mut wordcraft_engine::Session)>,
) -> Result<Arc<Mutex<Headless>>, String> {
    let read = folders.read.first().map(PathBuf::as_path);
    let roots = AutomationRoots::new(read, folders.write.as_deref())?.ok_or_else(|| {
        format!(
            "no folders to work in: give --automation-read-root DIR and --automation-write-root DIR, or {} to use {APP_NAME}'s agent folder",
            how_to_let_agents_in()
        )
    })?;
    let mut session = Headless::default().with_automation_roots(Some(roots.clone()));
    if let Some(region) = region {
        session.session.system_region = region.clone();
        session.session.doc = session.session.normal_document();
    }
    if let Some(prepare) = prepare {
        // Under the session's own folders, as its calls run: what the host loads here (a module's
        // saved files) can be read back by a later call, so it is read only where a call may read.
        file_access::invoke_automation(|| file_access::confine(Some(&roots), || prepare(&mut session.session)));
    }
    if let Some(name) = author {
        session.session.run("file.setAuthor", &serde_json::json!({"name": name})).map_err(|e| format!("--author: {e}"))?;
    }
    Ok(Arc::new(Mutex::new(session)))
}

impl Live {
    pub fn new(cfg: LiveConfig) -> Self {
        let LiveConfig {
            config_dir,
            when_closed,
            read_root,
            write_root,
            author,
            system_region,
            launch,
            launch_timeout,
            allowed,
            default_folder,
            bind_roots,
            prepare,
        } = cfg;
        let consent = move |dir: &Path| {
            let saved = read_integrations(dir);
            Consent::new(allowed(saved.connect_agents), saved.agents)
        };
        let connect = |w: &Window| Ok(Arc::new(Mutex::new(Remote::window(&w.addr(), w.token.clone()))));
        let make_headless = move |folders: &HeadlessFolders| headless(folders, author.as_deref(), system_region.as_ref(), prepare);
        let mut shared = agents::LiveConfig::new(APP_NAME, config_dir.clone(), consent, connect, make_headless);
        shared.when_closed = when_closed;
        shared.read_roots = read_root.clone().into_iter().collect();
        shared.write_root = write_root.clone();
        shared.launch = launch;
        shared.launch_timeout = launch_timeout;
        shared.default_folder = default_folder.clone();
        Self { shared: agents::Live::new(shared), config_dir, default_folder, when_closed, read_root, write_root, allowed, bind_roots }
    }
}

impl Backend for Live {
    fn call(&mut self, method: &str, params: Value) -> Result<Value, String> {
        match self.shared.resolve()? {
            Route::Window(window) => {
                let params = match (&self.read_root, &self.write_root) {
                    (Some(read), Some(write)) if self.bind_roots => bound_to_roots(params, read, write)?,
                    _ => params,
                };
                window.lock().unwrap_or_else(PoisonError::into_inner).call(method, params)
            }
            Route::Headless(session) => session.lock().unwrap_or_else(PoisonError::into_inner).call(method, params),
        }
    }

    fn has_ui(&self) -> bool {
        matches!(self.shared.current(), Some(Route::Window(_)))
    }

    fn describe(&self) -> String {
        match self.shared.current() {
            Some(Route::Window(window)) => window.lock().unwrap_or_else(PoisonError::into_inner).describe(),
            Some(Route::Headless(_)) => "headless session (no window)".into(),
            None => {
                let how = if agents::mcp_flag() {
                    "AI agents are on in ArtCraft Launcher › Settings › AI agents"
                } else {
                    "File › Options › Agents lets AI agents use it"
                };
                format!("the open {APP_NAME} window while {how}, otherwise a headless session")
            }
        }
    }

    /// A headless session's own folders; the window's when calls go to it: its saved agent folders,
    /// the default agent folder for an empty one, as the app's agent link opens them. Before the
    /// first call, the folders the next call will work in, found as `Live` would without starting
    /// anything: the window's while one accepts agents or the app would be opened or asked for,
    /// otherwise those of the headless session it would make (the folders given to `mcp` win).
    fn agent_folders(&mut self) -> Result<Value, String> {
        let answer = |folders: &craft::control::agents::AgentFolders| Ok(craft::control::agents::folders_answer(folders));
        match self.shared.current() {
            Some(Route::Headless(session)) => return session.lock().unwrap_or_else(PoisonError::into_inner).agent_folders(),
            Some(Route::Window(_)) => return answer(&read_agent_settings(&self.config_dir).folders_with(self.default_folder.as_deref())),
            None => {}
        }
        let saved = read_integrations(&self.config_dir);
        let settings = saved.agents;
        let window = matches!(agents::find_window(&self.config_dir, APP_NAME), Ok(Some(_)));
        let allowed = (self.allowed)(saved.connect_agents) && settings.allow_agent_control;
        let headless = !window && (!allowed || self.when_closed.unwrap_or(settings.when_app_closed) == WhenAppClosed::Headless);
        if !headless {
            return answer(&settings.folders_with(self.default_folder.as_deref()));
        }
        let (read, write) = (self.read_root.clone(), self.write_root.clone());
        if !allowed {
            let mut folders = craft::control::agents::AgentFolders::default();
            (folders.read, folders.write) = (read, write);
            return answer(&folders);
        }
        // Only looked up (and the default made) when the command leaves a direction open, as `Live` does.
        let mut folders = if read.is_some() && write.is_some() { Default::default() } else { settings.folders_with(self.default_folder.as_deref()) };
        folders.read = read.or(folders.read);
        folders.write = write.or(folders.write);
        answer(&folders)
    }
}

/// How to start the desktop app that ships beside the CLI at `cli` (detached, with no standard
/// streams: the CLI's carry the MCP protocol, and the app must outlive the MCP client).
pub fn launcher(cli: &Path) -> Option<LaunchFn> {
    agents::launcher(cli, APP_EXE)
}

#[cfg(test)]
#[path = "live/tests.rs"]
mod tests;
