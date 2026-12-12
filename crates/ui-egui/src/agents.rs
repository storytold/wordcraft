//! Agents in the open window, as in every Craft app: while the person lets agents in, the agent
//! link serves the control channel on loopback with a token and publishes where in the settings
//! folder, so `wordcraft-cli mcp` finds the window by itself. Without the suite's `AI-MCP` flag
//! the person lets them in with File › Options › Agents › Let AI agents use this window
//! (`connectAgents`); with the flag the ArtCraft Launcher's switch (Settings › AI agents › Let AI
//! agents use Craft apps) decides instead. Turning either off stops the link, with no restart. The
//! link, the switch and the Agents page are the framework's (`craft::automation::agents`,
//! `craft::automation::ui::agents`); WordCraft supplies its consent without the flag, the folders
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
use craft::automation::ui::agents::{AgentsPage, AgentsWords};
use craft::theme::variant::Tone;
use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Politeness, Props as _, Show as _};
use craft::ui::display::{Shade, Text};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::preferences::SettingsDraft;
use craft::ui::runtime::env::{Env, Label};
use craft::ui::runtime::windows::WindowHost;
use wordcraft_engine::file_access::AutomationRoots;

use crate::prefs::Integrations;
use crate::{WordApp, i18n};

/// The id the ArtCraft Launcher's app list names WordCraft by (its catalog id).
pub const LAUNCHER_APP_ID: &str = "wordcraft";
/// WordCraft's name in its default agent folder, `Documents/ArtCraft/Agents/WordCraft`.
pub const AGENT_APP_NAME: &str = "WordCraft";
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

    /// Brings the agent link in line with the person's consent and the agent settings: it starts,
    /// moves or stops its control server, and does nothing while neither changed. With the suite's
    /// `AI-MCP` flag the launcher's switch alone lets agents in; without it File › Options › Agents
    /// › Let AI agents use this window (`connectAgents`).
    pub(crate) fn sync_agents(&mut self, ctx: &egui::Context) {
        let Some(agents) = self.agents.as_mut() else { return };
        let allowed = agents.switch.allows(self.ui.integrations.connect_agents);
        let update = agents.link.sync(allowed.then_some(&self.ui.integrations.agents), &WindowHost::of(ctx));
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
            let (roots, problem) = roots_for(&self.ui.integrations.agents, agents.default_folder.as_deref());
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

    /// The folders the AI Assistant's file commands are confined to ([`crate::assistant`]): the agent
    /// folders of File › Options › Agents, whether or not the agent link serves. Folders that can't be
    /// used give no access at all.
    pub(crate) fn agent_folders(&self) -> Arc<AutomationRoots> {
        let default = match &self.agents {
            Some(agents) => agents.default_folder.clone(),
            None => craft::control::agents::default_folder(AGENT_APP_NAME),
        };
        roots_for(&self.ui.integrations.agents, default.as_deref()).0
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

/// File › Options › Agents: without the suite's `AI-MCP` flag, WordCraft's own consent first (Let
/// AI agents use this window) with where the link stands, then the framework's Agents page over
/// the agent settings. A change applies at once, as every other Options row does, and the agent
/// link follows on the next frame. Only the person changes these settings: the page writes them
/// directly, not through a command, and in a pass that plays input an automation client sent (an
/// agent's or a `--control` script's click or key) only turning agents off applies; anything else
/// is dropped and the page says why, so agents can't let themselves in or widen their own folders,
/// and can't keep the person from turning them off by flooding the window with input.
pub(crate) fn page(app: &mut WordApp, ui: &mut egui::Ui) -> bool {
    let status = app.agents.as_ref().map(|agents| agents.link.status().clone()).unwrap_or_default();
    let mcp_flag = app.agents.as_ref().is_some_and(|agents| agents.switch.mcp_flag());
    // The pass a refused change was last shown in: the notice stays while the page stays open and
    // goes once the person leaves the page or closes Options.
    let refused_id = egui::Id::unique("wordcraft-agents-page-refused");
    let pass = ui.ctx().cumulative_pass_nr();
    match ui.ctx().data(|d| d.get_temp::<u64>(refused_id)) {
        Some(shown) if shown + 1 >= pass => {
            ui.ctx().data_mut(|d| d.insert_temp(refused_id, pass));
            Notice::new(Tone::Bad, Label::from(tl!("Only you can change these settings: a click or key an automation client sends doesn't count.")))
                .layout(NoticeLayout::Inline)
                .announce(Politeness::Assertive)
                .show(ui);
        }
        Some(_) => ui.ctx().data_mut(|d| d.remove::<u64>(refused_id)),
        None => {}
    }
    let mut next = app.ui.integrations.clone();
    if !mcp_flag {
        consent_rows(&mut next.connect_agents, ui, &status);
    }
    let mut draft = SettingsDraft::default();
    if draft.replace(&serde_json::json!({ PAGE: next.agents })).is_ok() {
        let out = AgentsPage::new(PAGE, &mut draft, &status).mcp_flag(mcp_flag).show(ui);
        if out.changed
            && let Some(settings) = draft.get::<AgentSettings>(PAGE)
        {
            next.agents = settings;
        }
    }
    if next == app.ui.integrations {
        return false;
    }
    // A pass that plays an automation client's input may hold the person's own click or key too, so
    // turning agents off always applies: an agent that keeps sending input can't stop the person
    // revoking it. Only what would let agents in further is dropped.
    let applied = if WindowHost::of(ui.ctx()).injected_pass() { only_revoked(&app.ui.integrations, &next) } else { next.clone() };
    if applied == next {
        ui.ctx().data_mut(|d| d.remove::<u64>(refused_id));
    } else {
        ui.ctx().data_mut(|d| d.insert_temp(refused_id, pass));
    }
    if applied == app.ui.integrations {
        return false;
    }
    app.ui.integrations = applied;
    true
}

/// `current` with what `next` turns off of it: Let AI agents use this window and Allow Agent
/// Control. Nothing else changes (the port, the folders, the closed-app choice, turning either on).
fn only_revoked(current: &Integrations, next: &Integrations) -> Integrations {
    let mut kept = current.clone();
    kept.connect_agents &= next.connect_agents;
    kept.agents.allow_agent_control &= next.agents.allow_agent_control;
    kept
}

/// Without the suite's `AI-MCP` flag: the checkbox that lets agents use this window (`on`), what it
/// means, and where the link stands while it is on (the port agents connect on, or why they
/// can't).
fn consent_rows(on: &mut bool, ui: &mut egui::Ui, status: &AgentLinkStatus) {
    let saved = *on;
    Checkbox::new(Bind::bound(on)).label(Label::from(tl!("Let AI agents use this window"))).show(ui);
    Text::new(tl!("AI apps on this computer connect through `wordcraft-cli mcp` given WordCraft's agent folders as its roots (Documents/ArtCraft/Agents/WordCraft, unless WordCraft's settings file names others), and open and save files only there."))
        .shade(Shade::Muted)
        .show(ui);
    if !saved {
        return;
    }
    let words = Env::of(ui).words::<AgentsWords>();
    if status.launch_flags {
        Text::new(words.managed.clone()).shade(Shade::Muted).show(ui);
    } else if let Some(problem) = &status.problem {
        Notice::new(Tone::Bad, Label::from(words.problem(problem, AGENT_APP_NAME))).layout(NoticeLayout::Inline).show(ui);
    } else if let Some(port) = status.port {
        Text::new(words.listening.fill(&[("port", &port.to_string())])).show(ui);
    }
}

#[cfg(test)]
#[path = "agents/tests.rs"]
mod tests;
