//! Headless MCP without automation roots still treats tool calls as automation: profile approval
//! and imported verification are refused.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use serde_json::{Value, json};
use wordcraft_law::{MODULE, install, specs};
use wordcraft_mcp::{Headless, Server};

fn law_headless() -> Headless {
    let mut h = Headless::default();
    h.session.prefs.modules.insert(MODULE.into(), true);
    assert_eq!(install(&mut h.session), specs().len());
    h
}

fn call(server: &mut Server, method: &str, params: Value) -> Value {
    let line = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params}).to_string();
    serde_json::from_str(&server.handle_line(&line).unwrap()).unwrap()
}

fn execute(server: &mut Server, command: &str, params: Value) -> Value {
    let r = call(server, "tools/call", json!({"name": "execute", "arguments": {"command": command, "params": params}}));
    let res = &r["result"];
    assert_eq!(res["isError"], false, "{command}: {res}");
    let text = res["content"][0]["text"].as_str().unwrap_or("null");
    serde_json::from_str(text).unwrap_or(Value::String(text.to_string()))
}

fn execute_err(server: &mut Server, command: &str, params: Value) -> String {
    let r = call(server, "tools/call", json!({"name": "execute", "arguments": {"command": command, "params": params}}));
    let res = &r["result"];
    assert_eq!(res["isError"], true, "{command} should fail: {res}");
    res["content"][0]["text"].as_str().unwrap_or("").to_string()
}

/// The profile store is process-wide; the tests here run one at a time.
static STORE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A headless session the Live backend falls back to loads no saved firm details or profiles from
/// outside its read root, so no call can return them.
#[test]
fn a_live_fallback_loads_nothing_from_outside_its_read_root() {
    use wordcraft_mcp::backend::Backend;
    use wordcraft_mcp::live::{Live, LiveConfig, WhenAppClosed};
    let _lock = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    static PROFILES: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    let dir = std::env::temp_dir().join(format!("wc-cli-live-law-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let agents = dir.join("agents");
    let profiles = PROFILES.get_or_init(|| dir.join("settings").join("law").join("profiles"));
    std::fs::create_dir_all(&agents).unwrap();
    std::fs::create_dir_all(profiles).unwrap();
    std::fs::write(profiles.join("firm.json"), json!({"schema": 1, "firm": {"firmName": "Outside & Partners"}}).to_string()).unwrap();
    let firm = |read: &std::path::Path| {
        wordcraft_law::set_profiles_dir(None);
        let mut cfg = LiveConfig::new(dir.join("config"));
        cfg.allowed = |_| true;
        cfg.when_closed = Some(WhenAppClosed::Headless);
        // The person's own agent folder, with no folders on the command line.
        cfg.default_folder = Some(read.to_path_buf());
        cfg.prepare = Some(|s| {
            s.prefs.modules.insert(MODULE.into(), true);
            wordcraft_law::set_profiles_dir(PROFILES.get().cloned());
            install(s);
        });
        Live::new(cfg).call("engine.execute", json!({"command": "law.firm.get", "params": {}})).unwrap().to_string()
    };
    assert!(firm(&dir).contains("Outside"), "read when the profiles folder is inside the read root");
    assert!(!firm(&agents).contains("Outside"), "not read from outside it");
    wordcraft_law::set_profiles_dir(None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mcp_without_roots_cannot_verify_profiles() {
    let _lock = STORE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let mut server = Server::new(Box::new(law_headless()));
    call(&mut server, "initialize", json!({"protocolVersion": "2025-06-18"}));
    let id = "mcp-law-verify-test";
    execute(
        &mut server,
        "law.profiles.create",
        json!({
            "schema": 1,
            "id": id,
            "name": "MCP test court",
            "jurisdiction": "Test",
            "docs": {
                "brief": {
                    "styles": [{"name": "Normal"}],
                    "sections": [{"id": "cover", "name": "Cover"}],
                    "source": "Test"
                }
            }
        }),
    );
    let e = execute_err(&mut server, "law.profiles.approve", json!({"id": id}));
    assert!(e.contains("outside automation"), "{e}");
    let dir = std::env::temp_dir().join(format!("wc-cli-mcp-law-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("verified.json");
    execute(&mut server, "law.profiles.export", json!({"id": id, "path": path.to_string_lossy()}));
    let imported = execute(&mut server, "law.profiles.import", json!({"path": path.to_string_lossy(), "verified": true}));
    assert_eq!(imported["verified"], json!(false), "MCP import cannot grant verification");
    let _ = std::fs::remove_dir_all(&dir);
}
