//! Agents in the open window, as in every Craft app: while the ArtCraft Launcher's switch
//! (Settings › AI agents › Let AI agents use Craft apps) names WordCraft, the agent link serves the
//! control channel on loopback with a token and publishes where in the settings folder, so
//! `wordcraft-cli mcp` finds the window by itself. Turning the switch off stops it, with no
//! restart. The link, the switch and the Agents page are the framework's
//! (`craft::automation::agents`, `craft::automation::ui::agents`); WordCraft supplies the folders
//! agent requests are confined to ([`Agents::roots`]) and the settings they come from
//! ([`crate::prefs::Prefs::integrations`]), which only the person changes, in File › Options ›
//! Agents.
//!
//! What agents do in the window reads and writes only inside those folders
//! (`wordcraft_engine::file_access`): their requests, the screenshots they save, and the frames
//! that play the input they send (a Ctrl+S an agent sends must not save outside them). The
//! person's own work in the window is not confined. A server the launch options started
//! (`--control`) is not the agent link's and stays as it was.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use craft::automation::agents::{AgentLink, AgentLinkStatus, AgentSettings, AgentSwitch, LinkProblem};
use craft::automation::control::ControlChannel;
use craft::automation::ui::agents::AgentsPage;
use craft::ui::patterns::preferences::SettingsDraft;
use craft::ui::runtime::windows::WindowHost;
use wordcraft_engine::file_access::AutomationRoots;

use crate::{WordApp, i18n};

/// The id the ArtCraft Launcher's app list names WordCraft by (its catalog id).
pub const LAUNCHER_APP_ID: &str = "sigmawriter";
/// WordCraft's name in its default agent folder, `Documents/ArtCraft/Agents/WordCraft`.
pub const AGENT_APP_NAME: &str = "SigmaWriter";
/// The settings section and Options page the agent settings live in.
pub const PAGE: &str = "integrations";

/// The agent link, the launcher's switch and the folders agent requests are confined to.
pub struct Agents {
    link: AgentLink,
    switch: AgentSwitch,
    /// The folder agents use when the person chose none ([`craft::control::agents::default_folder`]).
    default_folder: Option<PathBuf>,
    /// While the agent link serves: what its requests may read and write. Never `None` then.
    roots: Option<Arc<AutomationRoots>>,
}

impl Agents {
    /// Agents through `link` while `switch` lets them in. A link the launch options started
    /// (`AgentLink::from_launch`) keeps serving whatever the switch says.
    pub fn new(link: AgentLink, switch: AgentSwitch) -> Self {
        Self { link, switch, default_folder: craft::control::agents::default_folder(AGENT_APP_NAME), roots: None }
    }

    /// `folder` replaces the default agent folder, so a test doesn't touch the person's Documents.
    #[doc(hidden)]
    #[must_use]
    pub fn with_default_folder(mut self, folder: Option<PathBuf>) -> Self {
        self.default_folder = folder;
        self
    }

    /// Where the link stands: its port, whether the launch options run it, what went wrong.
    pub fn status(&self) -> &AgentLinkStatus {
        self.link.status()
    }

    /// The launcher's switch.
    pub fn switch(&self) -> &AgentSwitch {
        &self.switch
    }

    /// What the agent link's requests may read and write, while it serves.
    pub fn roots(&self) -> Option<&Arc<AutomationRoots>> {
        self.roots.as_ref()
    }
}

/// The roots for agents with `settings`: their folders, the default agent folder for an empty one
/// ([`AgentSettings::folders_with`]). Folders that can't be used grant nothing, with the reason,
/// so agents are refused rather than left unconfined.
fn roots_for(settings: &AgentSettings, default: Option<&Path>) -> (Arc<AutomationRoots>, Option<String>) {
    let folders = settings.folders_with(default);
    match AutomationRoots::new(folders.read.as_deref(), folders.write.as_deref()) {
        Ok(Some(roots)) => (roots, None),
        Ok(None) => (AutomationRoots::none(), Some(tl!("Agents can't open or save files: there is no agent folder. Choose one below.").to_string())),
        Err(error) => (AutomationRoots::none(), Some(i18n::fmt(tl!("Agents can't open or save files: {error}"), &[("error", &error)]))),
    }
}

impl WordApp {
    /// Lets agents into this window through `agents` ([`crate::agents`]).
    #[must_use]
    pub fn with_agents(mut self, agents: Agents) -> Self {
        self.agents = Some(agents);
        self
    }

    /// Brings the agent link in line with the launcher's switch and the agent settings: it starts,
    /// moves or stops its control server, and does nothing while neither changed. WordCraft had no
    /// consent of its own before the switch, so without the suite's `AI-MCP` flag agents stay out
    /// (only `--control` serves then).
    pub(crate) fn sync_agents(&mut self, ctx: &egui::Context) {
        let Some(agents) = self.agents.as_mut() else { return };
        let allowed = agents.switch.allows(false);
        let update = agents.link.sync(allowed.then_some(&self.ui.integrations), &WindowHost::of(ctx));
        if update.stopped {
            self.control = None;
        }
        if let Some(requests) = update.requests {
            self.control = Some(ControlChannel::new(requests));
        }
        if !update.changed {
            return;
        }
        agents.roots = None;
        if agents.link.status().port.is_some() && !agents.link.status().launch_flags {
            let (roots, problem) = roots_for(&self.ui.integrations, agents.default_folder.as_deref());
            agents.roots = Some(roots);
            if let Some(problem) = problem {
                agents.link.note(LinkProblem::App(problem));
            }
        }
    }

    /// What the agent link's requests may read and write; `None` without the link (the launch
    /// options' server is not confined).
    pub(crate) fn agent_roots(&self) -> Option<Arc<AutomationRoots>> {
        self.agents.as_ref().and_then(|agents| agents.roots.clone())
    }

    /// The roots for this frame: the agent link's while the frame plays input it sent. A click or a
    /// key from the channel acts for the agent, not the person; a click of the person's in the same
    /// frame is confined too, which errs the safe way.
    pub(crate) fn frame_roots(&self, ctx: &egui::Context) -> Option<Arc<AutomationRoots>> {
        self.agent_roots().filter(|_| !WindowHost::of(ctx).injected_idle())
    }

    /// The link's state for `ui.inspect`: `port`, `launchFlags`, `error`, the suite's `AI-MCP` flag
    /// (`mcpFlag`) and the launcher's switch (`launcher`).
    pub(crate) fn agent_link_json(&self) -> serde_json::Value {
        let Some(agents) = &self.agents else { return serde_json::Value::Null };
        let mut v = serde_json::json!(agents.link.status());
        if let Some(m) = v.as_object_mut() {
            m.insert("mcpFlag".into(), agents.switch.mcp_flag().into());
            m.insert("launcher".into(), agents.switch.launcher().into());
        }
        v
    }
}

/// File › Options › Agents: the framework's Agents page over the agent settings. A change applies
/// at once, as every other Options row does, and the agent link follows on the next frame. The
/// page writes the settings directly, not through a command: agents must not widen their own
/// folders.
pub(crate) fn page(app: &mut WordApp, ui: &mut egui::Ui) -> bool {
    let status = app.agents.as_ref().map(|agents| agents.link.status().clone()).unwrap_or_default();
    let mcp_flag = app.agents.as_ref().is_some_and(|agents| agents.switch.mcp_flag());
    let mut draft = SettingsDraft::default();
    if draft.replace(&serde_json::json!({ PAGE: app.ui.integrations })).is_err() {
        return false;
    }
    let out = AgentsPage::new(PAGE, &mut draft, &status).mcp_flag(mcp_flag).show(ui);
    if !out.changed {
        return false;
    }
    match draft.get::<AgentSettings>(PAGE) {
        Some(settings) => {
            app.ui.integrations = settings;
            true
        }
        None => false,
    }
}

#[cfg(test)]
#[path = "agents/tests.rs"]
mod tests;
