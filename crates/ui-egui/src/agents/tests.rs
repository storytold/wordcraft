//! Agents in the open window (`agents.rs`): the agent link follows the person's consent (File ›
//! Options › Agents without the suite's flag, the launcher's switch with it), and what
//! agents do reads and writes only inside their folders. The link, the switch and the Agents page
//! have their own tests in craft-automation.

use std::path::{Path, PathBuf};
use std::time::Duration;

use craft::automation::agents::{AgentLink, AgentSwitch, CONNECTION_FILE, find_window};
use craft::automation::client::ControlClient;
use craft::automation::control::{ControlRequest, Reply};
use serde_json::json;
use wordcraft_engine::file_access::AutomationRoots;

use super::Agents;
use crate::{Services, WordApp, control};

/// A fresh folder, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("wordcraft-agents-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn settings(&self) -> PathBuf {
        self.0.join("settings")
    }

    fn agent_folder(&self) -> PathBuf {
        self.0.join("Agents").join("WordCraft")
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// An app whose agent link keeps its files in `dir`'s settings folder and whose default agent
/// folder is in `dir`, with `switch` as the launcher's switch.
fn linked(dir: &Folder, switch: AgentSwitch) -> WordApp {
    let link = AgentLink::new(Some(dir.settings()), "WordCraft test");
    let agents = Agents::new(link, switch).with_default_folder(Some(dir.agent_folder()));
    let mut app = WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::new()), Services::default()).with_agents(agents);
    app.fonts_frames = 2;
    app
}

impl Agents {
    /// A confined link for ordinary UI passes without starting a server.
    pub(crate) fn confined_for_test() -> Self {
        let mut agents = Self::new(AgentLink::new(None, "WordCraft test"), AgentSwitch::fixed(true, true));
        agents.roots = Some(AutomationRoots::none());
        agents
    }
}

fn port(app: &WordApp) -> Option<u16> {
    app.agents.as_ref().and_then(|agents| agents.status().port)
}

fn set_switch(app: &mut WordApp, switch: AgentSwitch) {
    if let Some(agents) = app.agents.as_mut() {
        agents.switch = switch;
    }
}

/// With the AI-MCP flag the launcher's switch alone starts the agent link and publishes where it
/// listens; turning it off there stops it and removes the file, with no restart.
#[test]
fn the_launcher_switch_starts_and_stops_the_agent_link() {
    let dir = Folder::new("switch");
    let ctx = crate::test_harness::context();
    let mut app = linked(&dir, AgentSwitch::fixed(true, false));
    app.sync_agents(&ctx);
    assert!(port(&app).is_none() && app.control.is_none(), "off in the launcher: nothing listens");
    assert!(!dir.settings().join(CONNECTION_FILE).exists());

    set_switch(&mut app, AgentSwitch::fixed(true, true));
    app.sync_agents(&ctx);
    let on = port(&app);
    assert!(on.is_some() && app.control.is_some(), "on in the launcher: the link serves");
    assert!(dir.settings().join(CONNECTION_FILE).is_file(), "and says where");
    let roots = app.agent_roots().expect("agent requests are confined");
    assert!(roots.write_root().is_some_and(|root| root.ends_with("WordCraft")), "to the agent folder");
    app.sync_agents(&ctx);
    assert_eq!(port(&app), on, "no change, no restart");
    assert_eq!(app.agent_link_json()["port"], json!(on));

    set_switch(&mut app, AgentSwitch::fixed(true, false));
    app.sync_agents(&ctx);
    assert!(port(&app).is_none() && app.control.is_none() && app.agent_roots().is_none(), "off again: it stops");
    assert!(!dir.settings().join(CONNECTION_FILE).exists(), "and the file goes");
}

/// Without the AI-MCP flag the launcher's list means nothing: until the person lets agents in,
/// they stay out.
#[test]
fn without_the_flag_agents_stay_out() {
    let dir = Folder::new("flag");
    let ctx = crate::test_harness::context();
    let mut app = linked(&dir, AgentSwitch::fixed(false, true));
    app.sync_agents(&ctx);
    assert!(port(&app).is_none() && app.control.is_none());
}

/// Without the AI-MCP flag, File › Options › Agents › Let AI agents use this window starts the same
/// agent link the launcher's switch does (port, connection file, agent folder) and turning it off
/// stops it; with the flag it counts for nothing, the launcher's switch decides.
#[test]
fn without_the_flag_the_persons_consent_starts_and_stops_the_agent_link() {
    let dir = Folder::new("consent");
    let ctx = crate::test_harness::context();
    let mut app = linked(&dir, AgentSwitch::fixed(false, false));
    app.ui.integrations.connect_agents = true;
    app.sync_agents(&ctx);
    assert!(port(&app).is_some() && app.control.is_some(), "let in: the link serves");
    assert!(find_window(&dir.settings(), "WordCraft").unwrap().is_some(), "and `wordcraft-cli mcp` finds it");
    let roots = app.agent_roots().expect("agent requests are confined");
    assert!(roots.write_root().is_some_and(|root| root.ends_with("WordCraft")), "to the agent folder");

    app.ui.integrations.connect_agents = false;
    app.sync_agents(&ctx);
    assert!(port(&app).is_none() && app.control.is_none() && app.agent_roots().is_none(), "off again: it stops");
    assert!(!dir.settings().join(CONNECTION_FILE).exists(), "and the file goes");

    app.ui.integrations.connect_agents = true;
    set_switch(&mut app, AgentSwitch::fixed(true, false));
    app.sync_agents(&ctx);
    assert!(port(&app).is_none() && app.control.is_none(), "with the flag the launcher's switch decides");
}

#[test]
fn macos_dismissing_home_pauses_the_agent_link_until_a_regular_window_returns() {
    use craft::host::target::{Caps, Os, ShellInfo};
    use craft::ui::testing::windows::FakeSystem;

    for launcher in [false, true] {
        let dir = Folder::new("windowless");
        let mut app = linked(&dir, AgentSwitch::fixed(launcher, launcher));
        app.ui.integrations.connect_agents = !launcher;
        app.ui.start_screen = true;
        assert!(app.start_screen());
        let shell = ShellInfo::default().os(Os::Mac).caps(Caps::native(Os::Mac));
        let spec = craft::ui::InstallSpec::new(shell, std::sync::Arc::new(FakeSystem::new())).windowless_root();
        let kit = craft_ui_test_kit::windows::Windows::with(spec);
        let frame = |app: &mut WordApp| {
            kit.frame(vec![], vec![], |ui| {
                app.logic(ui.ctx());
                app.ui(ui);
            });
        };
        frame(&mut app);
        assert!(port(&app).is_some());
        app.run("file.close", json!({})).unwrap();
        frame(&mut app);
        assert_eq!(app.window_count(), 0);
        assert!(port(&app).is_none() && app.control.is_none() && app.agent_roots().is_none());
        assert!(!dir.settings().join(CONNECTION_FILE).exists());

        app.run("ui.dialog", json!({"name": "about"})).unwrap();
        frame(&mut app);
        frame(&mut app);
        assert!(port(&app).is_none(), "a temporary dialog does not grant access");
        app.run("ui.closeDialog", json!({})).unwrap();
        app.run("ui.backstage", json!({"page": "home", "value": true})).unwrap();
        frame(&mut app);
        assert!(port(&app).is_some() && app.control.is_some() && app.agent_roots().is_some());
    }
}

/// End to end over the agent link's port, token file and challenge handshake: an agent's save goes
/// into the agent folder and is refused outside it.
#[test]
fn an_agent_saves_inside_its_folder_and_is_refused_outside() {
    let dir = Folder::new("save");
    let ctx = crate::test_harness::context();
    let mut app = linked(&dir, AgentSwitch::fixed(true, true));
    app.sync_agents(&ctx);
    let window = find_window(&dir.settings(), "WordCraft").unwrap().expect("the window accepts agents");
    let addr = window.addr().parse().unwrap();
    let token = window.token.clone();
    let inside = dir.agent_folder().join("inside.docx");
    let outside = dir.0.join("outside.docx");
    let (to_inside, to_outside) = (inside.clone(), outside.clone());
    let agent = std::thread::spawn(move || {
        let mut client = ControlClient::connect_challenged(addr, &token).unwrap();
        let save = |client: &mut ControlClient, path: &Path| client.call("engine.execute", json!({"command": "file.save", "params": {"path": path}}));
        (save(&mut client, &to_inside), save(&mut client, &to_outside))
    });
    while !agent.is_finished() {
        app.control_logic(&ctx);
        std::thread::sleep(Duration::from_millis(5));
    }
    let (saved, refused) = agent.join().unwrap();
    assert!(saved.is_ok(), "{saved:?}");
    assert!(inside.is_file());
    assert!(refused.is_err_and(|e| e.contains("outside")), "refused outside the agent folder");
    assert!(!outside.exists());
}

/// A key an agent sends acts for the agent: its Ctrl+S doesn't save a document outside the agent
/// folder. The person's own save of the same document does.
#[test]
fn an_agents_shortcut_saves_only_inside_its_folder() {
    let dir = Folder::new("keys");
    let outside = dir.0.join("person.docx");
    let mut app = linked(&dir, AgentSwitch::fixed(true, true));
    app.run("document.setText", json!({"text": "Seed"})).unwrap();
    app.session.path = Some(outside.clone());
    let mut h = crate::test_harness::builder().with_size(egui::vec2(1440.0, 900.0)).build_ui_state(
        |ui, a: &mut WordApp| {
            let ctx = ui.ctx().clone();
            crate::test_harness::logic(&ctx, a);
            a.ui(ui);
        },
        app,
    );
    let frames = |h: &mut egui_kittest::Harness<'_, WordApp>, n: usize| {
        for _ in 0..n {
            let ctx = h.ctx.clone();
            craft::ui::shell::embed::before_input(&ctx, |out| h.state_mut().frame_input(out));
            h.step();
        }
    };
    frames(&mut h, 6);
    assert!(h.state().agent_roots().is_some(), "the agent link serves");
    let ctx = h.ctx.clone();
    h.state_mut().canvas.focus_page(&ctx);
    frames(&mut h, 4);
    let (req, _reply) = ControlRequest::new("ui.key", json!({"key": "S", "command": true}));
    let queued = control::handle(h.state_mut(), &ctx, &req);
    if let Reply::Done(v) = &queued {
        panic!("the key is queued, not answered: {v}");
    }
    frames(&mut h, 8);
    assert!(!outside.exists(), "the agent's Ctrl+S saved nothing outside its folder");

    h.state_mut().run("file.save", json!({})).unwrap();
    assert!(outside.is_file(), "the person's own save writes it");
}

/// A request `wordcraft-cli mcp` sent for its roots runs only while they are the roots the window
/// confines agents to now, whatever the settings file says (RFC-0015 §6): other roots, or a window
/// with none, refuse it before it runs. The roots are taken out of the parameters either way, and a
/// request without them (a `--control` script, the launcher's route) is left as it is.
#[test]
fn a_request_runs_only_for_the_roots_the_window_confines_agents_to() {
    use crate::app::bind_agent_roots;
    let base = std::env::temp_dir().join(format!("wordcraft-bound-roots-{}", std::process::id()));
    let (mine, other) = (base.join("mine"), base.join("other"));
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let active = AutomationRoots::new(Some(&mine), Some(&mine)).unwrap().unwrap();
    let shown = |p: Option<&Path>| p.unwrap().to_string_lossy().into_owned();
    let (read, write) = (shown(active.read_root()), shown(active.write_root()));
    let other = AutomationRoots::new(Some(&other), Some(&other)).unwrap().unwrap();
    let elsewhere = shown(other.write_root());

    let mut params = serde_json::json!({"command": "file.save", "agentRoots": {"read": read, "write": write}});
    assert!(bind_agent_roots(&mut params, Some(&active)).is_ok(), "its own roots");
    assert_eq!(params, serde_json::json!({"command": "file.save"}), "taken out before the request runs");
    for (r, w) in [(&read, &elsewhere), (&elsewhere, &write), (&elsewhere, &elsewhere)] {
        let mut params = serde_json::json!({"agentRoots": {"read": r, "write": w}});
        assert!(bind_agent_roots(&mut params, Some(&active)).is_err(), "read {r}, write {w}");
    }
    let mut params = serde_json::json!({"agentRoots": {"read": read}});
    assert!(bind_agent_roots(&mut params, Some(&active)).is_err(), "a root left out");
    let mut params = serde_json::json!({"agentRoots": {"read": read, "write": write}});
    assert!(bind_agent_roots(&mut params, None).is_err(), "a window with no agent folders");
    let mut params = serde_json::json!({"command": "file.save"});
    assert!(bind_agent_roots(&mut params, None).is_ok() && params == serde_json::json!({"command": "file.save"}), "no roots sent");
    let _ = std::fs::remove_dir_all(&base);
}
