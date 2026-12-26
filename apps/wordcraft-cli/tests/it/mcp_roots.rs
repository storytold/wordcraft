//! Shared rule 18 (#7124): `wordcraft-cli mcp` refuses to start without both
//! `--automation-read-root` and `--automation-write-root` unless the person lets agents into
//! WordCraft's window (File › Options › Agents, or with the suite's AI-MCP flag the ArtCraft
//! Launcher's switch), which confines them to its agent folder, takes the
//! deprecated `--connect` with a note, and with both roots refuses files outside them, through the
//! real binary. Each run gets its own suite flags, launcher folder and settings folder, so this
//! machine's own never count.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};

/// An exclusively created folder holding `in` (the read root, with `a.txt`), `out` (the write
/// root) and `outside` (with `secret.txt`). Removed on drop, even when an assertion fails.
struct Folders(PathBuf);

impl Folders {
    fn new(tag: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("wc-cli-mcp-roots-{tag}-{}-{n}", std::process::id()));
            // `create_dir` fails when the path exists, so a leftover or a planted folder is never reused. Any
            // other failure (no temp folder, no permission) fails every name: report it instead of looping.
            match std::fs::create_dir(&dir) {
                Ok(()) => break dir,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("scratch folder {}: {e}", dir.display()),
            }
        };
        let folders = Self(base);
        for d in ["in", "out", "outside"] {
            std::fs::create_dir_all(folders.0.join(d)).unwrap();
        }
        std::fs::write(folders.0.join("in/a.txt"), "Inside text").unwrap();
        std::fs::write(folders.0.join("outside/secret.txt"), "TOP SECRET").unwrap();
        folders
    }
}

impl Drop for Folders {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Run `wordcraft-cli mcp <args>` without the suite's AI-MCP flag and with a settings folder that
/// doesn't exist (nothing saved, so agents aren't let into the window), send `lines` on stdin, then
/// hang up.
fn mcp(args: &[String], lines: &[Value]) -> Output {
    let no_profile = std::env::temp_dir().join(format!("wc-cli-mcp-roots-no-profile-{}", std::process::id()));
    mcp_with(args, lines, &[("CRAFT_FLAGS", "-AI-MCP".into()), ("WORDCRAFT_PROFILE_DIR", no_profile.into_os_string())])
}

/// [`mcp`] with these environment variables.
fn mcp_with(args: &[String], lines: &[Value], env: &[(&str, std::ffi::OsString)]) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"))
        .arg("mcp")
        .args(args)
        // A caller's own `WORDCRAFT_NO_PREFS` must not hide what preferences would change.
        .env_remove("WORDCRAFT_NO_PREFS")
        .envs(env.iter().map(|(k, v)| (*k, v)))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    for line in lines {
        // A server that refused to start has closed its end: that is the expected outcome.
        let _ = writeln!(stdin, "{line}");
    }
    drop(stdin);
    child.wait_with_output().unwrap()
}

const PING: &str = r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

fn refused_at_start(args: &[String], why: &[&str]) {
    let out = mcp(args, &[serde_json::from_str(PING).unwrap()]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{args:?} started: stderr {stderr}");
    assert!(out.stdout.is_empty(), "{args:?} served: {}", String::from_utf8_lossy(&out.stdout));
    for w in why {
        assert!(stderr.contains(w), "{args:?}: `{w}` missing from {stderr}");
    }
    assert!(!stderr.contains("panicked"), "{stderr}");
}

#[test]
fn mcp_refuses_to_start_without_both_roots() {
    let folders = Folders::new("start");
    let base = folders.0.clone();
    let (read, write) = (s(&base.join("in")), s(&base.join("out")));
    let both = ["--automation-read-root", "--automation-write-root"];
    refused_at_start(&[], &both);
    refused_at_start(&["--author".into(), "Claude".into()], &both);
    refused_at_start(&["--automation-read-root".into(), read.clone()], &both);
    refused_at_start(&[format!("--automation-write-root={write}")], &both);
    // Both: it serves.
    let out = mcp(&["--automation-read-root".into(), read, "--automation-write-root".into(), write], &[serde_json::from_str(PING).unwrap()]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    let reply: Value = serde_json::from_slice(out.stdout.split(|b| *b == b'\n').next().unwrap()).unwrap();
    assert_eq!(reply["id"], 1, "{reply}");
    assert!(reply.get("error").is_none(), "{reply}");
}

/// `--connect` is kept for one release: it says it is deprecated and is otherwise ignored, so a
/// client configuration that still has it keeps working, and it opens no way around the roots.
#[test]
fn mcp_connect_is_a_deprecated_alias_of_plain_mcp() {
    let folders = Folders::new("connect");
    let base = folders.0.clone();
    let (read, write) = (s(&base.join("in")), s(&base.join("out")));
    let out = mcp(
        &["--connect".into(), "127.0.0.1:9".into(), "--automation-read-root".into(), read, "--automation-write-root".into(), write],
        &[serde_json::from_str(PING).unwrap()],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    assert!(stderr.contains("--connect is deprecated"), "{stderr}");
    let reply: Value = serde_json::from_slice(out.stdout.split(|b| *b == b'\n').next().unwrap()).unwrap();
    assert_eq!(reply["id"], 1, "{reply}");
    refused_at_start(&["--connect".into(), "127.0.0.1:9".into()], &["--connect is deprecated", "--automation-read-root"]);
}

/// With the suite's AI-MCP flag: while the launcher's switch keeps agents out, `mcp` still needs
/// both roots and says how to let agents in; once the launcher's list names WordCraft, plain `mcp`
/// starts without roots and follows the closed-app choice (here: ask to open WordCraft).
#[test]
fn with_the_flag_the_launcher_switch_lets_plain_mcp_start() {
    let folders = Folders::new("switch");
    let base = folders.0.clone();
    let launcher = base.join("launcher");
    let settings = base.join("settings");
    std::fs::create_dir_all(&launcher).unwrap();
    std::fs::create_dir_all(&settings).unwrap();
    std::fs::write(settings.join("config.toml"), "schema_version = 1\n[integrations]\nwhenAppClosed = \"error\"\n").unwrap();
    let env = [
        ("CRAFT_FLAGS", std::ffi::OsString::from("AI-MCP")),
        ("CRAFT_MCP_DIR", launcher.clone().into_os_string()),
        ("WORDCRAFT_PROFILE_DIR", settings.into_os_string()),
    ];
    let ping: Value = serde_json::from_str(PING).unwrap();
    let off = mcp_with(&[], std::slice::from_ref(&ping), &env);
    let stderr = String::from_utf8_lossy(&off.stderr);
    assert!(!off.status.success() && off.stdout.is_empty(), "started with the switch off: {stderr}");
    assert!(stderr.contains("ArtCraft Launcher") && stderr.contains("--automation-read-root"), "{stderr}");

    let cli = s(Path::new(env!("CARGO_BIN_EXE_wordcraft-cli")));
    let list = json!({"version": 1, "apps": [{"id": "wordcraft", "name": "WordCraft", "command": cli, "args": ["mcp"]}]});
    std::fs::write(launcher.join("apps.json"), list.to_string()).unwrap();
    let on = mcp_with(&[], &[ping, tool(2, "list_documents", json!({}))], &env);
    let stderr = String::from_utf8_lossy(&on.stderr);
    assert!(on.status.success(), "stderr: {stderr}");
    let replies: Vec<Value> =
        String::from_utf8_lossy(&on.stdout).lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(replies.iter().any(|r| r["id"] == 1 && r.get("error").is_none()), "{replies:?}");
    let call = replies.iter().find(|r| r["id"] == 2).expect("the tool call is answered");
    assert_eq!(call["result"]["isError"], true, "{call}");
    assert!(call.to_string().contains("isn't running"), "the closed-app choice answers: {call}");
}

/// Without the suite's AI-MCP flag, plain `mcp` needs both roots also while File › Options › Agents
/// › Let AI agents use this window (`connectAgents`) is on (shared rule 18), and goes to the window
/// only when the roots are its agent folders (RFC-0015 §6; here the app is closed, so the closed-app
/// choice answers); other roots keep their headless session.
#[test]
fn without_the_flag_plain_mcp_reaches_the_window_only_with_its_agent_folders_as_roots() {
    let folders = Folders::new("consent");
    let settings = folders.0.join("settings");
    let agent = folders.0.join("agent");
    let elsewhere = folders.0.join("elsewhere");
    for dir in [&settings, &agent, &elsewhere] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let env = [("CRAFT_FLAGS", std::ffi::OsString::from("-AI-MCP")), ("WORDCRAFT_PROFILE_DIR", settings.clone().into_os_string())];
    let ping: Value = serde_json::from_str(PING).unwrap();
    let saved = |connect: bool| {
        let config = format!(
            "schema_version = 1
[integrations]
connectAgents = {connect}
whenAppClosed = \"error\"
readRoot = '{0}'
writeRoot = '{0}'
",
            agent.display()
        );
        std::fs::write(settings.join("config.toml"), config).unwrap();
    };
    let roots = |dir: &std::path::Path| ["--automation-read-root".to_string(), s(dir), "--automation-write-root".to_string(), s(dir)];
    let replies = |out: &std::process::Output| -> Vec<Value> {
        String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).unwrap()).collect()
    };
    for connect in [false, true] {
        saved(connect);
        let rootless = mcp_with(&[], std::slice::from_ref(&ping), &env);
        let stderr = String::from_utf8_lossy(&rootless.stderr);
        assert!(!rootless.status.success() && rootless.stdout.is_empty(), "started without roots (consent {connect}): {stderr}");
        assert!(stderr.contains("File › Options › Agents") && stderr.contains("--automation-read-root"), "{stderr}");
    }

    let window = mcp_with(&roots(&agent), &[ping.clone(), tool(2, "list_documents", json!({}))], &env);
    let stderr = String::from_utf8_lossy(&window.stderr);
    assert!(window.status.success(), "stderr: {stderr}");
    let answers = replies(&window);
    assert!(answers.iter().any(|r| r["id"] == 1 && r.get("error").is_none()), "{answers:?}");
    let call = answers.iter().find(|r| r["id"] == 2).expect("the tool call is answered");
    assert!(call.to_string().contains("isn't running"), "its agent folders: the closed-app choice answers: {call}");

    let other = mcp_with(&roots(&elsewhere), &[ping, tool(2, "list_documents", json!({}))], &env);
    let stderr = String::from_utf8_lossy(&other.stderr);
    assert!(other.status.success(), "stderr: {stderr}");
    assert!(stderr.contains("aren't WordCraft's agent folders"), "{stderr}");
    let call = replies(&other).into_iter().find(|r| r["id"] == 2).expect("the tool call is answered");
    assert!(!call.to_string().contains("isn't running"), "other roots: headless, not the app: {call}");
}

/// `tools/call` request `id` for `name` with `arguments`.
fn tool(id: u64, name: &str, arguments: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": {"name": name, "arguments": arguments}})
}

fn execute(id: u64, command: &str, params: Value) -> Value {
    tool(id, "execute", json!({"command": command, "params": params}))
}

#[test]
fn mcp_with_both_roots_refuses_files_outside_them() {
    let folders = Folders::new("files");
    let base = folders.0.clone();
    let sep = std::path::MAIN_SEPARATOR;
    let (inside, outside) = (base.join("in"), base.join("outside"));
    let secret = s(&outside.join("secret.txt"));
    let up = |root: &str, rest: &str| format!("{}{sep}..{sep}{rest}", s(&base.join(root)));
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&outside, base.join("out/away")).is_ok()
        && std::os::unix::fs::symlink(outside.join("secret.txt"), inside.join("leak.txt")).is_ok();
    #[cfg(not(unix))]
    let linked = false;

    // (id, request, refused with). Reads first, then writes, then the allowed ones.
    let mut cases = vec![
        (2, tool(2, "open_document", json!({"path": secret})), Some("outside the read root")),
        (3, execute(3, "file.open", json!({"path": secret})), Some("outside the read root")),
        (4, execute(4, "file.open", json!({"path": up("in", "outside/secret.txt")})), Some("outside the read root")),
        (5, execute(5, "insert.picture", json!({"path": s(&outside.join("pic.png"))})), Some("outside the read root")),
        (6, execute(6, "insert.textFromFile", json!({"path": secret})), Some("outside the read root")),
        (7, tool(7, "save_document", json!({"path": s(&outside.join("a.docx"))})), Some("outside the write root")),
        (8, execute(8, "file.saveAs", json!({"path": s(&outside.join("b.docx"))})), Some("outside the write root")),
        (9, execute(9, "file.exportPdf", json!({"path": s(&outside.join("c.pdf"))})), Some("outside the write root")),
        (10, execute(10, "file.exportPng", json!({"path": s(&outside.join("d.png"))})), Some("outside the write root")),
        (11, execute(11, "file.saveAs", json!({"path": up("out", "outside/e.docx")})), Some("outside the write root")),
        // The write root isn't readable, nor the read root writable.
        (12, execute(12, "file.saveAs", json!({"path": s(&inside.join("f.docx"))})), Some("outside the write root")),
        (13, tool(13, "open_document", json!({"path": s(&inside.join("a.txt"))})), None),
        (14, execute(14, "file.saveAs", json!({"path": s(&base.join("out/g.docx"))})), None),
    ];
    if linked {
        cases.push((15, tool(15, "open_document", json!({"path": s(&inside.join("leak.txt"))})), Some("outside the read root")));
        cases.push((16, execute(16, "file.saveAs", json!({"path": s(&base.join("out/away/h.docx"))})), Some("outside the write root")));
    }
    let requests: Vec<Value> = cases.iter().map(|(_, r, _)| r.clone()).collect();
    let out = mcp(&["--automation-read-root".into(), s(&inside), "--automation-write-root".into(), s(&base.join("out"))], &requests);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}");
    let replies: Vec<Value> =
        String::from_utf8_lossy(&out.stdout).lines().filter(|l| !l.trim().is_empty()).map(|l| serde_json::from_str(l).unwrap()).collect();
    for (id, request, why) in &cases {
        let reply = replies.iter().find(|r| r["id"] == *id).unwrap_or_else(|| panic!("no reply to {request}"));
        let result = &reply["result"];
        let text: String = result["content"].as_array().into_iter().flatten().filter_map(|c| c["text"].as_str()).collect();
        match why {
            Some(why) => assert!(result["isError"] == true && text.contains(why), "{request} should be refused ({why}): {reply}"),
            None => assert!(result["isError"] != true, "{request}: {reply}"),
        }
    }
    let mut written: Vec<String> = std::fs::read_dir(&outside).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    written.sort();
    assert_eq!(written, ["secret.txt"], "nothing was written outside the roots");
    assert!(!inside.join("f.docx").exists());
    assert!(base.join("out/g.docx").is_file());
}

/// Fonts added in the desktop app are startup inputs for `run`, but headless `mcp` loads none: its read root does not
/// cover the profile folder, so `font.list` must not name them.
#[test]
fn headless_mcp_does_not_load_the_profile_fonts() {
    let folders = Folders::new("profile-fonts");
    let profile = folders.0.join("profile");
    std::fs::create_dir_all(profile.join("fonts")).unwrap();
    let mut font = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/SourceSans3-Regular.ttf")).unwrap();
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<_>>();
    let (name, family) = ("Source Sans 3", "Profile Face1");
    for (from, to) in [(utf16(name), utf16(family)), (name.as_bytes().to_vec(), family.as_bytes().to_vec())] {
        while let Some(at) = font.windows(from.len()).position(|w| w == from) {
            font[at..at + from.len()].copy_from_slice(&to);
        }
    }
    std::fs::write(profile.join("fonts/profile-only.ttf"), &font).unwrap();

    // The same profile does reach `run`, so the folder below is a real source of added fonts.
    let run = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli"))
        .env("WORDCRAFT_PROFILE_DIR", &profile)
        .env_remove("WORDCRAFT_NO_PREFS")
        .args(["run", "--print", "--cmd", "font.list"])
        .output()
        .unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    assert!(String::from_utf8_lossy(&run.stdout).contains(family), "{}", String::from_utf8_lossy(&run.stdout));

    let roots = ["--automation-read-root".to_string(), s(&folders.0.join("in")), "--automation-write-root".to_string(), s(&folders.0.join("out"))];
    let env = [("CRAFT_FLAGS", std::ffi::OsString::from("-AI-MCP")), ("WORDCRAFT_PROFILE_DIR", profile.into_os_string())];
    let out = mcp_with(&roots, &[execute(2, "font.list", json!({}))], &env);
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let reply: Value = stdout
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .find(|r| r["id"] == 2)
        .unwrap_or_else(|| panic!("no reply to font.list: {stdout}"));
    assert!(reply["result"]["isError"] != true && reply.get("error").is_none(), "font.list failed: {reply}");
    assert!(!stdout.contains(family) && !stdout.contains("profile-only"), "{stdout}");
}
