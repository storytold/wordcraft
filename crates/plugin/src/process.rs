//! The connection to a plugin process: newline-delimited JSON-RPC 2.0 over its standard input
//! and output. Reading and writing happen on their own threads, so a plugin that stops reading
//! or never answers costs a timeout, never a hung app. Standard error goes to the log.

use std::path::Path;
use std::time::Duration;

use serde_json::Value as Json;

use crate::Manifest;

/// A failed request. `fatal`: the connection can't be trusted any more (the process exited, a
/// timeout left an answer in flight, the stream broke) and is restarted.
#[derive(Debug)]
pub struct RequestError {
    pub message: String,
    pub fatal: bool,
}

/// The host's answer to a plugin's request (protocol 1.1): `Ok(result)` or an error.
pub type HostHandler<'a> = dyn FnMut(&str, &Json) -> Result<Json, HostError> + 'a;

/// A JSON-RPC error the host answers a plugin's request with.
#[derive(Debug)]
pub struct HostError {
    pub code: i64,
    pub message: String,
    pub data: Json,
}

impl HostError {
    /// The plugin asked for a method the host doesn't have.
    pub fn unknown() -> HostError {
        HostError { code: -32601, message: "the host has no such method".into(), data: Json::Null }
    }
}

impl RequestError {
    fn fatal(message: impl Into<String>) -> RequestError {
        RequestError { message: message.into(), fatal: true }
    }
}

/// Sends lines to a running plugin without waiting for anything (protocol 2: notifications and
/// answers to the plugin's own requests, interleaved with the app's requests).
#[derive(Clone)]
pub struct Notifier(std::sync::mpsc::SyncSender<Vec<u8>>);

/// A handle that terminates the plugin process without its connection's state lock.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
pub struct KillHandle(std::sync::Arc<std::sync::Mutex<Option<std::process::Child>>>);

#[cfg(not(target_arch = "wasm32"))]
impl KillHandle {
    pub fn terminate(&self) {
        let Ok(mut guard) = self.0.lock() else { return };
        if let Some(mut child) = guard.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// The browser has no plugin processes to terminate.
#[cfg(target_arch = "wasm32")]
#[derive(Clone)]
pub struct KillHandle;

#[cfg(target_arch = "wasm32")]
impl KillHandle {
    pub fn terminate(&self) {}
}

/// Most messages waiting for a plugin that has stopped reading its standard input.
const MAX_OUTBOUND: usize = 256;

impl Notifier {
    /// Sends one JSON-RPC message.
    pub fn send(&self, msg: &Json) -> Result<(), String> {
        self.send_all(std::slice::from_ref(msg))
    }

    /// Sends several JSON-RPC messages as one queue entry, so either all lines reach the plugin
    /// stream or none are queued (no half of a Join/Share announcement is delivered).
    pub fn send_all(&self, msgs: &[Json]) -> Result<(), String> {
        let mut bytes = Vec::new();
        for msg in msgs {
            serde_json::to_writer(&mut bytes, msg).map_err(|e| format!("encoding a message: {e}"))?;
            bytes.push(b'\n');
        }
        match self.0.try_send(bytes) {
            Ok(()) => Ok(()),
            Err(std::sync::mpsc::TrySendError::Full(_)) => Err("the plugin stopped reading (outbound queue full)".to_string()),
            Err(std::sync::mpsc::TrySendError::Disconnected(_)) => Err("the plugin stopped reading".to_string()),
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::Connection;

#[cfg(target_arch = "wasm32")]
pub use web::Connection;

#[cfg(target_arch = "wasm32")]
mod web {
    use super::*;

    /// The browser can't start processes: plugins need the desktop app or the CLI.
    pub struct Connection;

    impl Connection {
        pub fn start(_m: &Manifest, _dir: &Path) -> Result<Connection, String> {
            Err("plugins need the desktop app or the CLI".into())
        }
        pub fn generation(&self) -> u64 {
            0
        }
        pub fn request(&mut self, _method: &str, _params: Json, _timeout: Duration) -> Result<Json, RequestError> {
            Err(RequestError::fatal("plugins need the desktop app or the CLI"))
        }
        pub fn request_with(&mut self, _method: &str, _params: Json, _timeout: Duration, _host: &mut HostHandler<'_>) -> Result<Json, RequestError> {
            Err(RequestError::fatal("plugins need the desktop app or the CLI"))
        }
        pub fn request_bounded(
            &mut self,
            _method: &str,
            _params: Json,
            _timeout: Duration,
            _hard: bool,
            _host: &mut HostHandler<'_>,
        ) -> Result<Json, RequestError> {
            Err(RequestError::fatal("plugins need the desktop app or the CLI"))
        }
        pub fn sender(&self) -> Option<Notifier> {
            None
        }
        pub fn kill_handle(&self) -> super::KillHandle {
            super::KillHandle
        }
        pub fn shutdown(self) {}
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[allow(clippy::disallowed_methods)] // off wasm only: the clock works here
mod native {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, channel};
    use std::time::Instant;

    use serde_json::json;

    use crate::push::{self, FloodMeter, Incoming};

    use super::{Duration, HostError, HostHandler, Json, MAX_OUTBOUND, Manifest, Notifier, Path, RequestError};

    /// Longest line read from a plugin (a large array result fits).
    const MAX_LINE: u64 = 64 << 20;
    const MAX_STDERR_LINE: u64 = 64 << 10;
    static GENERATION: AtomicU64 = AtomicU64::new(0);

    pub struct Connection {
        id: String,
        /// This connection's identity in push markers; a stale exit marker must not stop a
        /// replacement connection (#8297).
        pub generation: u64,
        /// The plugin's last lines of standard error, for the message when it exits.
        stderr_tail: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
        child: std::sync::Arc<std::sync::Mutex<Option<Child>>>,
        to_plugin: SyncSender<Vec<u8>>,
        from_plugin: Receiver<Result<Json, String>>,
        next_id: u64,
        /// A request of the app's is waiting for its answer: the plugin's own requests go to it
        /// (protocol 1.1 `host/…`), not to the push queue.
        in_request: std::sync::Arc<AtomicBool>,
        active_request: std::sync::Arc<std::sync::atomic::AtomicU64>,
    }

    impl Connection {
        pub fn start(m: &Manifest, dir: &Path) -> Result<Connection, String> {
            let program =
                if m.run.command.contains('/') || m.run.command.contains('\\') { dir.join(&m.run.command) } else { m.run.command.clone().into() };
            let mut child = Command::new(&program)
                .args(&m.run.args)
                .current_dir(dir)
                .env("WORDCRAFT_PLUGIN_DIR", dir)
                .env("CRAFT_PLUGIN_DIR", dir)
                .env("CRAFT_HOST", crate::HOST_ID)
                .env("WORDCRAFT_VERSION", env!("CARGO_PKG_VERSION"))
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .map_err(|e| format!("can't start {}: {e}", program.display()))?;
            let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
                let _ = child.kill();
                let _ = child.wait();
                return Err("the plugin's standard input and output are not available".into());
            };
            let id = m.id.clone();
            let generation = GENERATION.fetch_add(1, Ordering::Relaxed) + 1;

            let (to_plugin, outbox) = std::sync::mpsc::sync_channel::<Vec<u8>>(MAX_OUTBOUND);
            let writer = std::thread::Builder::new().name(format!("plugin-{id}-in")).spawn(move || {
                let mut stdin = stdin;
                while let Ok(bytes) = outbox.recv() {
                    if stdin.write_all(&bytes).and_then(|_| stdin.flush()).is_err() {
                        break;
                    }
                }
            });

            let (inbox, from_plugin) = channel::<Result<Json, String>>();
            let rid = id.clone();
            let in_request: std::sync::Arc<AtomicBool> = Default::default();
            let active_request: std::sync::Arc<std::sync::atomic::AtomicU64> = Default::default();
            let busy = in_request.clone();
            let active = active_request.clone();
            let marker = generation;
            // Protocol 2: standard output is read all the time. Answers to the app's requests go
            // to the request waiting for them; what the plugin says on its own goes to the push
            // queue the app's main loop takes from.
            let reader = std::thread::Builder::new().name(format!("plugin-{id}-out")).spawn(move || {
                let mut out = BufReader::new(stdout);
                let mut line = Vec::new();
                let mut meter = FloodMeter::default();
                let start = Instant::now();
                let mut flooded = false;
                loop {
                    line.clear();
                    match out.by_ref().take(MAX_LINE).read_until(b'\n', &mut line) {
                        Ok(0) => {
                            push::push_from(&rid, Incoming::Exited("the plugin exited".into()), marker);
                            let _ = inbox.send(Err("the plugin exited".into()));
                            break;
                        }
                        Ok(_) if !line.ends_with(b"\n") && line.len() as u64 >= MAX_LINE => {
                            push::push_from(&rid, Incoming::Exited("the plugin sent a message larger than 64 MiB".into()), marker);
                            let _ = inbox.send(Err("the plugin sent a message larger than 64 MiB".into()));
                            break;
                        }
                        Ok(_) => match serde_json::from_slice::<Json>(&line) {
                            Ok(msg) => {
                                if flooded {
                                    continue;
                                }
                                // Every line counts, not only pushed methods: responses and junk
                                // would otherwise fill the inbox or the log unmetered.
                                if meter.hit(start.elapsed().as_secs()) {
                                    log::warn!("plugin {rid}: more than {} messages a second: stopped", push::FLOOD_RATE);
                                    flooded = true;
                                    push::push_from(&rid, Incoming::Flood, marker);
                                    continue;
                                }
                                let method = msg.get("method").and_then(Json::as_str);
                                // A response with no request in flight is junk: keeping it in the
                                // inbox would let an idle plugin retain memory indefinitely.
                                // A real terminal response ends the synchronous routing phase here,
                                // before any following `host/…` line is read, so messages after it
                                // go to the push queue rather than being stranded in the inbox.
                                if method.is_none() && msg.get("id").is_some() {
                                    let id = msg.get("id").and_then(Json::as_u64);
                                    let expected = active.load(Ordering::SeqCst);
                                    if !busy.load(Ordering::SeqCst) || expected == 0 || id != Some(expected) {
                                        log::debug!("plugin {rid}: dropped an unsolicited or stale response");
                                        continue;
                                    }
                                    active.store(0, Ordering::SeqCst);
                                    busy.store(false, Ordering::SeqCst);
                                    if inbox.send(Ok(msg)).is_err() {
                                        break;
                                    }
                                    continue;
                                }
                                // `host/…` requests during one of the app's requests are still
                                // answered by that request (protocol 1.1).
                                let pushed = method.is_some_and(|m| m.starts_with("collab/") || !busy.load(Ordering::SeqCst));
                                if pushed {
                                    if line.len() > push::MAX_PUSH_LINE {
                                        log::warn!("plugin {rid}: dropped a message of {} bytes", line.len());
                                        push::push_from(&rid, Incoming::Overlong, marker);
                                        continue;
                                    }
                                    push::push_from(&rid, Incoming::Message(msg), marker);
                                } else if inbox.send(Ok(msg)).is_err() {
                                    break;
                                }
                            }
                            Err(_) => {
                                if flooded {
                                    continue;
                                }
                                if meter.hit(start.elapsed().as_secs()) {
                                    log::warn!("plugin {rid}: more than {} messages a second: stopped", push::FLOOD_RATE);
                                    flooded = true;
                                    push::push_from(&rid, Incoming::Flood, marker);
                                    continue;
                                }
                                let text = String::from_utf8_lossy(&line);
                                if !text.trim().is_empty() {
                                    let shown: String = text.trim().chars().take(300).collect();
                                    log::warn!("plugin {rid}: ignored a line that is not JSON: {shown}");
                                }
                            }
                        },
                        Err(e) => {
                            push::push_from(&rid, Incoming::Exited(format!("reading from the plugin: {e}")), marker);
                            let _ = inbox.send(Err(format!("reading from the plugin: {e}")));
                            break;
                        }
                    }
                }
            });

            let stderr_tail: std::sync::Arc<std::sync::Mutex<Vec<String>>> = Default::default();
            if let Some(stderr) = child.stderr.take() {
                let eid = id.clone();
                let tail = stderr_tail.clone();
                let _ = std::thread::Builder::new().name(format!("plugin-{id}-err")).spawn(move || {
                    let mut err = BufReader::new(stderr);
                    let mut line = Vec::new();
                    loop {
                        line.clear();
                        match err.by_ref().take(MAX_STDERR_LINE).read_until(b'\n', &mut line) {
                            Ok(0) | Err(_) => break,
                            Ok(_) => {
                                let text = String::from_utf8_lossy(&line).trim_end().to_string();
                                log::info!("plugin {eid}: {text}");
                                let mut t = match tail.lock() {
                                    Ok(g) => g,
                                    Err(p) => p.into_inner(),
                                };
                                if t.len() >= 3 {
                                    t.remove(0);
                                }
                                t.push(text.chars().take(300).collect());
                            }
                        }
                    }
                });
            }

            if writer.is_err() || reader.is_err() {
                let _ = child.kill();
                let _ = child.wait();
                return Err("can't start the plugin's I/O threads".into());
            }
            Ok(Connection {
                id,
                generation,
                stderr_tail,
                child: std::sync::Arc::new(std::sync::Mutex::new(Some(child))),
                to_plugin,
                from_plugin,
                next_id: 1,
                in_request,
                active_request,
            })
        }

        pub fn request(&mut self, method: &str, params: Json, timeout: Duration) -> Result<Json, RequestError> {
            self.request_with(method, params, timeout, &mut |_, _| Err(HostError::unknown()))
        }

        /// [`Connection::request`], answering the plugin's own requests (protocol 1.1: `host/…`)
        /// with `host` while it works. Each answer starts the timeout again: a macro that keeps
        /// calling the host is working, not hung.
        pub fn request_with(&mut self, method: &str, params: Json, timeout: Duration, host: &mut HostHandler<'_>) -> Result<Json, RequestError> {
            self.request_bounded(method, params, timeout, false, host)
        }

        /// [`Connection::request_with`]; `hard`: `timeout` is the whole time the request has,
        /// however often the plugin calls the host meanwhile (events, protocol 1.2).
        pub fn request_bounded(
            &mut self,
            method: &str,
            params: Json,
            timeout: Duration,
            hard: bool,
            host: &mut HostHandler<'_>,
        ) -> Result<Json, RequestError> {
            self.in_request.store(true, Ordering::SeqCst);
            let r = self.request_inner(method, params, timeout, hard, host);
            self.active_request.store(0, Ordering::SeqCst);
            self.in_request.store(false, Ordering::SeqCst);
            r
        }

        /// A handle that sends to this plugin from anywhere, without the connection.
        pub fn sender(&self) -> Option<Notifier> {
            Some(Notifier(self.to_plugin.clone()))
        }

        /// A handle that kills the process without the caller holding this connection.
        pub fn kill_handle(&self) -> super::KillHandle {
            super::KillHandle(self.child.clone())
        }

        pub fn generation(&self) -> u64 {
            self.generation
        }

        fn request_inner(
            &mut self,
            method: &str,
            params: Json,
            timeout: Duration,
            hard: bool,
            host: &mut HostHandler<'_>,
        ) -> Result<Json, RequestError> {
            let id = self.next_id;
            self.next_id = self.next_id.wrapping_add(1);
            self.active_request.store(id, Ordering::SeqCst);
            let mut bytes = serde_json::to_vec(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}))
                .map_err(|e| RequestError::fatal(format!("encoding the request: {e}")))?;
            bytes.push(b'\n');
            self.to_plugin.try_send(bytes).map_err(|e| {
                RequestError::fatal(match e {
                    std::sync::mpsc::TrySendError::Full(_) => "the plugin stopped reading (outbound queue full)",
                    std::sync::mpsc::TrySendError::Disconnected(_) => "the plugin stopped reading",
                })
            })?;
            let mut deadline = Instant::now() + timeout;
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                // A hard deadline is absolute: `recv_timeout(0)` would still take a reply that
                // sat queued while the request ran past it, reporting success after the timeout.
                if hard && left.is_zero() {
                    return Err(RequestError::fatal(format!("{method} took longer than {} ms", timeout.as_millis())));
                }
                let msg = match self.from_plugin.recv_timeout(left) {
                    Ok(Ok(msg)) => msg,
                    Ok(Err(e)) => return Err(RequestError::fatal(self.with_stderr(e))),
                    Err(RecvTimeoutError::Timeout) => {
                        return Err(RequestError::fatal(format!("{method} took longer than {} ms", timeout.as_millis())));
                    }
                    Err(RecvTimeoutError::Disconnected) => return Err(RequestError::fatal("the plugin exited")),
                };
                if let Some(call) = msg.get("method").and_then(Json::as_str) {
                    // The plugin asks the host something while it works (or notifies it).
                    let answer = host(call, msg.get("params").unwrap_or(&Json::Null));
                    if let Some(rid) = msg.get("id") {
                        let reply = match answer {
                            Ok(result) => json!({"jsonrpc": "2.0", "id": rid, "result": result}),
                            Err(e) => json!({"jsonrpc": "2.0", "id": rid, "error": {"code": e.code, "message": e.message, "data": e.data}}),
                        };
                        let mut bytes = serde_json::to_vec(&reply).map_err(|e| RequestError::fatal(format!("encoding an answer: {e}")))?;
                        bytes.push(b'\n');
                        self.to_plugin.try_send(bytes).map_err(|e| {
                            RequestError::fatal(match e {
                                std::sync::mpsc::TrySendError::Full(_) => "the plugin stopped reading (outbound queue full)",
                                std::sync::mpsc::TrySendError::Disconnected(_) => "the plugin stopped reading",
                            })
                        })?;
                    }
                    if !hard {
                        deadline = Instant::now() + timeout;
                    }
                    continue;
                }
                if msg.get("id").and_then(Json::as_u64) != Some(id) {
                    log::debug!("plugin {}: ignored message {msg}", self.id);
                    continue;
                }
                if let Some(err) = msg.get("error") {
                    let text = err.get("message").and_then(Json::as_str).map(str::to_string).unwrap_or_else(|| err.to_string());
                    return Err(RequestError { message: text, fatal: false });
                }
                if let Some(result) = msg.get("result") {
                    return Ok(result.clone());
                }
                return Err(RequestError { message: "the add-in's reply has neither result nor error".into(), fatal: false });
            }
        }

        /// `message`, then what the plugin last wrote to standard error (why it exited, say).
        fn with_stderr(&self, message: String) -> String {
            // Give the error reader a moment to catch the process's last words.
            std::thread::sleep(Duration::from_millis(50));
            let tail = match self.stderr_tail.lock() {
                Ok(g) => g.join(" / "),
                Err(p) => p.into_inner().join(" / "),
            };
            if tail.is_empty() { message } else { format!("{message}: {tail}") }
        }

        /// Asks the plugin to exit, then waits briefly for it. The child stays in its shared
        /// slot throughout, so a concurrent [`super::KillHandle::terminate`] never finds it
        /// missing and can always stop the process (#8297).
        pub fn shutdown(self) {
            let _ = self.to_plugin.try_send(b"{\"jsonrpc\":\"2.0\",\"method\":\"shutdown\"}\n".to_vec());
            let deadline = Instant::now() + Duration::from_millis(500);
            while Instant::now() < deadline {
                {
                    let Ok(mut guard) = self.child.lock() else { return };
                    let Some(child) = guard.as_mut() else { return };
                    match child.try_wait() {
                        Ok(Some(_)) => {
                            let _ = child.wait();
                            return;
                        }
                        Ok(None) => {}
                        Err(_) => return,
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }

    impl Drop for Connection {
        fn drop(&mut self) {
            let child = self.child.lock().ok().and_then(|mut g| g.take());
            if let Some(mut child) = child {
                if matches!(child.try_wait(), Ok(None)) {
                    let _ = child.kill();
                }
                let _ = child.wait();
            }
        }
    }
}
