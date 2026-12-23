//! Find: the AI model servers running on this computer. It asks the ports that listen here for their list of models
//! and sends no text and no key.

use std::collections::BTreeSet;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use craft::ai::{AiError, OpenAiCompat, Provider as _};

/// The usual ports, with the server's name.
const USUAL: &[(u16, &str)] = &[
    (11434, "Ollama"),
    (1234, "LM Studio"),
    (1337, "Jan"),
    (4000, "LiteLLM"),
    (5001, "KoboldCpp"),
    (8000, "vLLM"),
    (8080, "llama.cpp"),
    (8888, "Strata"),
];
/// The most ports asked in one search.
const MAX_PORTS: usize = 64;
/// How long a search waits for answers.
const PATIENCE: Duration = Duration::from_secs(3);

/// A server that answered.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Server {
    pub port: u16,
    /// The program that usually has this port.
    pub name: Option<&'static str>,
    pub models: Vec<String>,
    pub needs_key: bool,
}

impl Server {
    pub fn address(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }
}

/// Starts a search; the answer comes through the receiver, and `ctx` is woken for it.
pub(crate) fn search(ctx: Option<egui::Context>) -> Result<mpsc::Receiver<Vec<Server>>, String> {
    let (tx, rx) = mpsc::channel();
    let look = move || {
        let _ = tx.send(ask_all(&ports()));
        if let Some(ctx) = ctx {
            ctx.request_repaint();
        }
    };
    std::thread::Builder::new().name("find-ai-servers".into()).spawn(look).map_err(|e| e.to_string())?;
    Ok(rx)
}

/// The usual ports, then every other one that listens on this computer (Linux says which).
fn ports() -> Vec<u16> {
    let usual = USUAL.iter().map(|(port, _)| *port);
    let mut others = BTreeSet::new();
    for table in ["/proc/net/tcp", "/proc/net/tcp6"] {
        others.extend(listening(&std::fs::read_to_string(table).unwrap_or_default()));
    }
    let others = others.into_iter().filter(|port| *port >= 1024 && !USUAL.iter().any(|(usual, _)| usual == port));
    usual.chain(others).take(MAX_PORTS).collect()
}

/// The listening ports of a `/proc/net/tcp` table.
fn listening(table: &str) -> Vec<u16> {
    let row = |line: &str| {
        let mut cells = line.split_whitespace().skip(1);
        let (local, _, state) = (cells.next()?, cells.next()?, cells.next()?);
        (state == "0A").then(|| u16::from_str_radix(local.rsplit(':').next()?, 16).ok())?
    };
    table.lines().skip(1).filter_map(row).collect()
}

/// Asks every port at once. A program that listens but never answers keeps its thread until the client gives up; the
/// search doesn't wait for it.
fn ask_all(ports: &[u16]) -> Vec<Server> {
    let (tx, rx) = mpsc::channel();
    let mut asked = 0;
    for port in ports.iter().copied() {
        let tx = tx.clone();
        let ask = move || {
            let _ = tx.send(ask(port));
        };
        asked += usize::from(std::thread::Builder::new().name("ask-ai-server".into()).spawn(ask).is_ok());
    }
    let until = Instant::now() + PATIENCE;
    let mut found: Vec<Server> = Vec::new();
    for _ in 0..asked {
        let Ok(answer) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) else { break };
        found.extend(answer);
    }
    found.sort_by_key(|server| server.port);
    found
}

fn ask(port: u16) -> Option<Server> {
    let name = USUAL.iter().find(|(p, _)| *p == port).map(|(_, name)| *name);
    match OpenAiCompat::new(format!("http://127.0.0.1:{port}/v1"), None, "").test() {
        Ok(info) if !info.models.is_empty() => Some(Server { port, name, models: info.models, needs_key: false }),
        // Any program may refuse a stranger; only a port an AI server usually has is worth listing.
        Err(AiError::Rejected(why)) if name.is_some() && why.starts_with("authentication") => {
            Some(Server { port, name, models: Vec::new(), needs_key: true })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};

    use super::*;

    /// A server that gives every request `body`; its port.
    fn serve(body: &'static str) -> u16 {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let _ = stream.read(&mut [0; 2048]);
                let _ = write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        });
        port
    }

    /// Only a program that lists models is a server; one that never answers doesn't hold the search up.
    #[test]
    fn a_search_lists_the_programs_that_have_models() {
        let model = serve(r#"{"data": [{"id": "small-model"}]}"#);
        let page = serve("<html>not a model server</html>");
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let found = ask_all(&[model, page, silent.local_addr().unwrap().port()]);
        assert_eq!(found.iter().map(|s| (s.port, s.models.clone())).collect::<Vec<_>>(), [(model, vec!["small-model".to_string()])]);
    }

    #[test]
    fn only_listening_ports_are_read_from_the_table() {
        let table = "  sl  local_address rem_address   st\n   0: 0100007F:1F9F 00000000:0000 0A 0\n   1: 0100007F:2CAA 0100007F:9999 01 0\n junk\n";
        assert_eq!(listening(table), [0x1F9F]);
    }
}
