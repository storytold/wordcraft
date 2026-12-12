//! How the AI Assistant signs in to the Claude API.
//!
//! In order: an API key in `ANTHROPIC_API_KEY`, a token in `ANTHROPIC_AUTH_TOKEN`, the API key
//! saved from the pane, then the browser sign-in of the Claude CLI (`ant auth login`, a Claude
//! Console account). The sign-in keeps its tokens in the CLI's own store; the assistant never
//! reads that store, it asks `ant auth print-credentials --access-token` for a fresh token before
//! each request (the CLI renews it when needed). Neither keys nor tokens are ever logged.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{Receiver, Sender, channel};

/// The local port the browser comes back to after the person approves the sign-in, so no code
/// has to be pasted anywhere.
const CALLBACK_PORT: &str = "8765";

/// Where the Claude CLI's install steps are.
pub const CLI_DOCS: &str = "https://platform.claude.com/docs/en/cli-sdks-libraries/cli/quickstart";

/// What a request authenticates with.
#[derive(Clone, Debug)]
pub enum Credential {
    /// An API key, sent as `x-api-key`.
    Key(String),
    /// A token from the environment, sent as a bearer token.
    Token(String),
    /// The Claude CLI's browser sign-in: a fresh bearer token from `ant` for each request.
    Profile(PathBuf),
}

impl Credential {
    /// The header a request carries, fetching a fresh token for a sign-in.
    pub fn header(&self) -> Result<(&'static str, String), String> {
        match self {
            Self::Key(k) => Ok(("x-api-key", k.clone())),
            Self::Token(t) => Ok(("authorization", format!("Bearer {t}"))),
            Self::Profile(ant) => access_token(ant).map(|t| ("authorization", format!("Bearer {t}"))),
        }
    }

    /// For the settings menu.
    pub fn describe(&self) -> &'static str {
        match self {
            Self::Key(_) => "Using an API key.",
            Self::Token(_) => "Using the token in ANTHROPIC_AUTH_TOKEN.",
            Self::Profile(_) => "Signed in to the Claude Console in the browser (Claude CLI). `ant auth logout` signs out.",
        }
    }
}

/// The Claude CLI: the first `ant` on `PATH`, or the one in Go's or the user's own bin folder
/// (a desktop launcher may start the app without those on `PATH`).
pub fn find_ant() -> Option<PathBuf> {
    let name = if cfg!(windows) { "ant.exe" } else { "ant" };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect()).unwrap_or_default();
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        dirs.push(Path::new(&home).join("go").join("bin"));
        dirs.push(Path::new(&home).join(".local").join("bin"));
    }
    dirs.into_iter().map(|d| d.join(name)).find(|p| p.is_file())
}

/// A fresh access token of the signed-in profile.
pub fn access_token(ant: &Path) -> Result<String, String> {
    let out = Command::new(ant)
        .args(["auth", "print-credentials", "--access-token"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Couldn't run the Claude CLI: {e}"))?;
    let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
    // A bare token is one word; anything else (an error, JSON, another program called `ant`) is
    // not one, and is not sent.
    if out.status.success() && !token.is_empty() && !token.contains(char::is_whitespace) && !token.starts_with('{') {
        Ok(token)
    } else {
        Err("The browser sign-in has run out or isn't there. Sign in again from the assistant's pane.".into())
    }
}

/// Opens `url` in the person's browser through the operating system (egui's own URL opening
/// isn't wired to the system browser in this app).
pub fn open_in_browser(url: &str) -> Result<(), String> {
    let mut cmd = if cfg!(target_os = "macos") {
        Command::new("open")
    } else if cfg!(windows) {
        // `start` through cmd would split the link at its `&`s.
        let mut c = Command::new("rundll32");
        c.arg("url.dll,FileProtocolHandler");
        c
    } else {
        Command::new("xdg-open")
    };
    cmd.arg(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Couldn't open the browser ({e}); open the sign-in link below yourself."))
}

/// Checks, off the UI thread, whether the CLI has a usable sign-in: the CLI's path when it has.
pub fn check() -> Receiver<Option<PathBuf>> {
    let (tx, rx) = channel();
    let _ = std::thread::Builder::new().name("assistant-auth".into()).spawn(move || {
        let found = find_ant().filter(|ant| access_token(ant).is_ok());
        let _ = tx.send(found);
    });
    rx
}

/// What a browser sign-in in progress reports.
pub enum Login {
    /// The page to approve the sign-in on; the window opens it in the browser.
    Url(String),
    /// The CLI finished: signed in, or why not.
    Done(Result<(), String>),
}

/// Starts `ant auth login`, which waits for the person to approve in the browser and comes back
/// to a local port. Its output holds the approval link, the organization and the email, never a
/// token; only the link and a failure's last line are passed on.
pub fn login(ant: &Path, ctx: &egui::Context) -> Receiver<Login> {
    let (tx, rx) = channel();
    let ant = ant.to_path_buf();
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new().name("assistant-login".into()).spawn(move || {
        let done = run_login(&ant, &tx, &ctx);
        let _ = tx.send(Login::Done(done));
        ctx.request_repaint();
    });
    rx
}

fn run_login(ant: &Path, tx: &Sender<Login>, ctx: &egui::Context) -> Result<(), String> {
    let mut child = Command::new(ant)
        .args(["auth", "login", "--no-browser", "--callback-port", CALLBACK_PORT])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Couldn't run the Claude CLI: {e}"))?;
    let watch = |stream: Box<dyn std::io::Read + Send>, tx: Sender<Login>, ctx: egui::Context| {
        std::thread::Builder::new()
            .name("assistant-login-output".into())
            .spawn(move || {
                let mut last = String::new();
                for line in BufReader::new(stream).lines().map_while(Result::ok) {
                    if let Some(url) = line.split_whitespace().find(|w| w.starts_with("https://")) {
                        let _ = tx.send(Login::Url(url.to_string()));
                        ctx.request_repaint();
                    }
                    if !line.trim().is_empty() {
                        last = line;
                    }
                }
                last
            })
            .ok()
    };
    let out = child.stdout.take().and_then(|s| watch(Box::new(s), tx.clone(), ctx.clone()));
    let err = child.stderr.take().and_then(|s| watch(Box::new(s), tx.clone(), ctx.clone()));
    let status = child.wait().map_err(|e| format!("The Claude CLI stopped: {e}"))?;
    let last_err = err.and_then(|h| h.join().ok()).unwrap_or_default();
    let last_out = out.and_then(|h| h.join().ok()).unwrap_or_default();
    if status.success() {
        Ok(())
    } else {
        let why = if last_err.is_empty() { last_out } else { last_err };
        Err(format!("The sign-in didn't finish: {why}"))
    }
}
