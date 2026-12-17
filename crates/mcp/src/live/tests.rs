//! Plain `wordcraft-cli mcp` (`live.rs`): calls reach the open window through its connection file
//! with the challenge handshake, and otherwise run headless, never unconfined. The lookup itself
//! (closed-app choice, launch, stale files) has its own tests in craft-control.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

use craft::automation::agents::{Connection, TOKEN_FILE, write_connection};
use craft::automation::security::{AuthStep, CHALLENGE_METHOD, ServerHandshake};
use serde_json::{Value, json};

use super::*;

const TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

/// A fresh folder, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!("wordcraft-live-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn sub(&self, name: &str) -> PathBuf {
        let dir = self.0.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A config for the settings folder `dir`, the person letting agents in or not, an agent folder in
/// `dir`, and nothing to start.
fn config(dir: &Folder, allowed: fn(bool) -> bool) -> LiveConfig {
    let mut cfg = LiveConfig::new(dir.sub("settings"));
    cfg.allowed = allowed;
    cfg.default_folder = Some(dir.0.join("Agents").join("WordCraft"));
    cfg.when_closed = Some(WhenAppClosed::Error);
    cfg
}

/// The window's control server as the app's agent link runs it: the shared handshake with `TOKEN`
/// on loopback, its connection file in `settings` and the token in an owner-only file. Answers
/// every request with its method; sends the first frame of each connection on `first`.
fn serve_window(settings: &std::path::Path) -> mpsc::Receiver<Value> {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let token_file = settings.join(TOKEN_FILE);
    std::fs::write(&token_file, TOKEN).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&token_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    write_connection(settings, &Connection::new(port, token_file, "WordCraft test")).unwrap();
    let (first, frames) = mpsc::channel();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { return };
            let first = first.clone();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut out = stream;
                let mut handshake = ServerHandshake::new();
                let mut authenticated = false;
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 0) {
                    let request: Value = serde_json::from_str(&line).unwrap_or(Value::Null);
                    let reply = if authenticated {
                        json!({"id": request["id"], "ok": true, "result": {"window": request["method"], "agentRoots": request["params"][AGENT_ROOTS]}})
                    } else {
                        if request["id"] == json!(0) || request["method"] == "auth" && request["id"] == json!(1) {
                            let _ = first.send(request.clone());
                        }
                        let (reply, step) = handshake.reply(&line, TOKEN);
                        authenticated = step == AuthStep::Authenticated;
                        if step == AuthStep::Rejected {
                            let _ = out.write_all(format!("{reply}\n").as_bytes());
                            return;
                        }
                        reply
                    };
                    let _ = out.write_all(format!("{reply}\n").as_bytes());
                    line.clear();
                }
            });
        }
    });
    frames
}

/// While agents may use the app and its window publishes a connection, calls go to the window,
/// signed in with the challenge handshake: the token never crosses the wire.
#[test]
fn a_call_reaches_the_open_window_with_the_challenge_handshake() {
    let dir = Folder::new("window");
    let cfg = config(&dir, |_| true);
    let frames = serve_window(&cfg.config_dir);
    let mut live = Live::new(cfg);
    let reply = live.call("document.inspect", json!({})).unwrap();
    assert_eq!(reply["window"], "document.inspect");
    assert!(live.has_ui());
    let challenge = frames.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(challenge["method"], CHALLENGE_METHOD, "the first frame is the challenge");
    let proof = frames.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(proof["params"].get("token").is_none() && !proof.to_string().contains(TOKEN), "{proof}");
}

/// Without the suite's `AI-MCP` flag the person's own consent saved in File › Options › Agents
/// (`connectAgents`) decides: off, a call with no folders is refused as a headless one; on, it is
/// the app's (here closed, so the closed-app choice answers), and once the window publishes, it
/// goes there.
#[test]
fn without_the_flag_the_saved_consent_lets_calls_reach_the_window() {
    let dir = Folder::new("consent");
    // `agents_allowed` without the flag: the saved consent alone.
    let cfg = config(&dir, |connect_agents| connect_agents);
    let settings = cfg.config_dir.clone();
    let mut live = Live::new(cfg);
    std::fs::write(settings.join("config.toml"), "schema_version = 1\n[integrations]\nconnectAgents = false\n").unwrap();
    let refused = live.call("document.inspect", json!({})).unwrap_err();
    assert!(refused.contains("--automation-read-root") && !refused.contains("isn't running"), "not let in: {refused}");
    std::fs::write(settings.join("config.toml"), "schema_version = 1\n[integrations]\nconnectAgents = true\n").unwrap();
    let closed = live.call("document.inspect", json!({})).unwrap_err();
    assert!(closed.contains("isn't running"), "let in: the app's call, {closed}");
    let _frames = serve_window(&settings);
    let reply = live.call("document.inspect", json!({})).unwrap();
    assert_eq!(reply["window"], "document.inspect", "let in: the window answers");
    assert!(live.has_ui());
}

/// Given roots, every call to the window carries them, so the window checks them against the roots
/// it confines agents to when it runs the call (RFC-0015 §6) instead of this process trusting the
/// settings file; without roots (the launcher's route with the flag) calls carry none, and with the
/// flag neither do calls given roots: those are for headless work, and the window confines the call
/// to its own agent folders, so roots other than those still work in the window.
#[test]
fn calls_to_the_window_carry_the_servers_roots() {
    let dir = Folder::new("bound-roots");
    let work = dir.sub("work");
    let mut cfg = config(&dir, |_| true);
    let settings = cfg.config_dir.clone();
    cfg.read_root = Some(work.clone());
    cfg.write_root = Some(work.clone());
    let mut bound = Live::new(cfg);
    let mut unbound = Live::new(config(&dir, |_| true));
    let mut flagged = config(&dir, |_| true);
    flagged.read_root = Some(work.clone());
    flagged.write_root = Some(work.clone());
    flagged.bind_roots = false;
    let mut flagged = Live::new(flagged);
    let _frames = serve_window(&settings);
    let reply = bound.call("document.inspect", json!({"x": 1})).unwrap();
    assert_eq!(reply["window"], "document.inspect");
    let sent = &reply["agentRoots"];
    assert_eq!(sent["read"].as_str().map(PathBuf::from), Some(work.clone()), "{reply}");
    assert_eq!(sent["write"].as_str().map(PathBuf::from), Some(work), "{reply}");
    assert!(bound.call("document.inspect", Value::Null).unwrap()["agentRoots"].is_object(), "no params: the roots still go");
    assert!(unbound.call("document.inspect", json!({})).unwrap()["agentRoots"].is_null(), "no roots given: none sent");
    let reply = flagged.call("document.inspect", json!({})).unwrap();
    assert!(reply["window"] == "document.inspect" && reply["agentRoots"].is_null(), "with the flag: the window's call, no roots: {reply}");
}

/// A saved agent folder that is relative matches no root: the window resolves it in its own working
/// folder, which isn't this process's.
#[test]
fn a_relative_saved_folder_matches_no_root() {
    let dir = Folder::new("relative");
    let work = dir.sub("work");
    let folders = |read: PathBuf, write: PathBuf| {
        let mut folders = AgentFolders::default();
        (folders.read, folders.write) = (Some(read), Some(write));
        folders
    };
    let absolute = folders(work.clone(), work.clone());
    assert!(same_folders(&absolute, Some(&work), Some(&work)));
    let cwd = std::env::current_dir().unwrap();
    let relative = folders(PathBuf::from("."), PathBuf::from("."));
    assert!(!same_folders(&relative, Some(&cwd), Some(&cwd)), "\".\" is the window's working folder, not this one");
}

/// Without the launcher's switch (the app then publishes no window) a call runs headless in the
/// folders given to the command; with no folders at all it is refused rather than run unconfined.
#[test]
fn without_the_switch_calls_run_headless_and_never_unconfined() {
    let dir = Folder::new("off");
    let mut live = Live::new(config(&dir, |_| false));
    let refused = live.call("document.inspect", json!({})).unwrap_err();
    assert!(refused.contains("--automation-read-root"), "{refused}");

    let work = dir.sub("work");
    let mut cfg = config(&dir, |_| false);
    cfg.read_root = Some(work.clone());
    cfg.write_root = Some(work.clone());
    let mut live = Live::new(cfg);
    assert!(live.call("document.inspect", json!({})).is_ok());
    assert!(!live.has_ui(), "headless, not the window");
    let outside = dir.0.join("outside.docx");
    assert!(live.call("engine.execute", json!({"command": "file.save", "params": {"path": outside}})).is_err());
    assert!(!outside.exists());
    let folders = live.agent_folders().unwrap();
    assert!(folders["write_folder"].as_str().is_some_and(|f| f.ends_with("work")), "{folders}");
}

/// The host's preparation (an optional module turned on) reaches the headless session a call
/// falls back to, as it does the host's own headless sessions.
#[test]
fn a_headless_fallback_is_prepared_as_the_hosts_headless_sessions_are() {
    let dir = Folder::new("prepared");
    let work = dir.sub("work");
    let mut cfg = config(&dir, |_| false);
    cfg.read_root = Some(work.clone());
    cfg.write_root = Some(work);
    cfg.prepare = Some(|s: &mut wordcraft_engine::Session| {
        s.install_commands(vec![wordcraft_engine::CommandSpec::new("test.prepared", "Prepared", "Test", |_, _| Ok(json!({"prepared": true})))]);
    });
    let mut live = Live::new(cfg);
    let r = live.call("engine.execute", json!({"command": "test.prepared", "params": {}})).unwrap();
    assert!(r.to_string().contains("prepared"), "{r}");
}

/// With agents allowed and the app closed, "work without a window" uses the agent folder: files go
/// there and nowhere else.
#[test]
fn a_closed_app_works_without_a_window_in_the_agent_folder() {
    let dir = Folder::new("closed");
    let mut cfg = config(&dir, |_| true);
    cfg.when_closed = Some(WhenAppClosed::Headless);
    let agent_folder = cfg.default_folder.clone().unwrap();
    let mut live = Live::new(cfg);
    let inside = agent_folder.join("made.docx");
    live.call("engine.execute", json!({"command": "file.save", "params": {"path": inside}})).unwrap();
    assert!(inside.is_file());
    let outside = dir.0.join("outside.docx");
    assert!(live.call("engine.execute", json!({"command": "file.save", "params": {"path": outside}})).is_err());
    assert!(!outside.exists());
}

/// The person's consent is off until they turn it on: a saved Control Port is no consent, and only
/// a saved `connectAgents = true` lets agents in.
#[test]
fn a_saved_control_port_is_no_consent() {
    let dir = Folder::new("consent-saved");
    let settings = dir.sub("settings");
    let read = |toml: &str| {
        std::fs::write(settings.join("config.toml"), format!("schema_version = 1\n[integrations]\n{toml}\n")).unwrap();
        read_integrations(&settings).connect_agents
    };
    assert!(!read_integrations(&settings).connect_agents, "nothing saved: off");
    assert!(!read("controlPort = 7878"), "a chosen port alone lets no agent in");
    assert!(!read("controlPort = 7878\nconnectAgents = false"));
    assert!(read("controlPort = 7878\nconnectAgents = true"), "only the person's own choice lets agents in");
}

/// The agent settings come from the app's `config.toml` as its store reads them: a value that
/// doesn't fit resets only itself, and a missing or broken file gives the defaults.
#[test]
fn the_agent_settings_come_from_the_apps_config_file() {
    let dir = Folder::new("prefs");
    let settings = dir.sub("settings");
    assert_eq!(read_agent_settings(&settings), AgentSettings::default());
    std::fs::write(settings.join("config.toml"), "not toml [").unwrap();
    assert_eq!(read_agent_settings(&settings), AgentSettings::default());
    std::fs::write(
        settings.join("config.toml"),
        "schema_version = 1\ntab = \"home\"\n[integrations]\nwhenAppClosed = \"headless\"\nreadRoot = \"/in\"\ncontrolPort = \"x\"\n",
    )
    .unwrap();
    let read = read_agent_settings(&settings);
    assert_eq!(read.when_app_closed, WhenAppClosed::Headless);
    assert_eq!(read.read_folder(), Some(PathBuf::from("/in")));
    assert_eq!(read.control_port, AgentSettings::default().control_port, "the bad port alone takes its default");

    // The window's folders, as `agent_folders` reports them before any call: the saved ones, the
    // default agent folder for an empty one.
    let mut live = Live::new(config(&dir, |_| true));
    let folders = live.agent_folders().unwrap();
    assert_eq!(folders["read_folder"], json!("/in"));
    assert!(folders["write_folder"].as_str().is_some_and(|f| f.ends_with("WordCraft")), "{folders}");
}

/// Before the first call, `agent_folders` names the folders the next call will work in: with the
/// app closed and "work without a window", the folders given to `mcp` win over the agent folder.
#[test]
fn agent_folders_before_the_first_call_follow_the_given_roots() {
    let dir = Folder::new("folders-first");
    let work = dir.sub("work");
    let mut cfg = config(&dir, |_| true);
    cfg.when_closed = Some(WhenAppClosed::Headless);
    cfg.read_root = Some(work.clone());
    cfg.write_root = Some(work.clone());
    let mut live = Live::new(cfg);
    let before = live.agent_folders().unwrap();
    live.call("document.inspect", json!({})).unwrap();
    let after = live.agent_folders().unwrap();
    assert!(before["write_folder"].as_str().is_some_and(|f| f.ends_with("work")), "{before}");
    assert!(after["write_folder"].as_str().is_some_and(|f| f.ends_with("work")), "{after}");
}
