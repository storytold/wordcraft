//! Stop, for a request a model is still working on. The AI client can't be interrupted while it waits for an answer,
//! so a request to a plain-http server on this computer goes through a pair of sockets held here: closing them tells
//! the server that nobody waits any more. An https request isn't routed this way (its encryption belongs to the
//! address), nor is one to another computer; there Stop only keeps the next part from being sent.

#[cfg(not(target_arch = "wasm32"))]
use std::io::{self, ErrorKind};
#[cfg(not(target_arch = "wasm32"))]
use std::net::{Ipv4Addr, TcpListener};
use std::net::{Shutdown, TcpStream};
#[cfg(not(target_arch = "wasm32"))]
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, PoisonError};
#[cfg(not(target_arch = "wasm32"))]
use std::time::{Duration, Instant};

/// How long a request may take to reach the socket opened for it.
#[cfg(not(target_arch = "wasm32"))]
const PATIENCE: Duration = Duration::from_secs(10);

/// Whether a check was stopped, and the sockets to close when it is.
#[derive(Default)]
pub(crate) struct Halt {
    stopped: AtomicBool,
    open: Mutex<Vec<TcpStream>>,
}

impl Halt {
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Stops the check and closes what it has open.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        self.close();
    }

    fn close(&self) {
        for socket in self.open.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Halt {
    /// Waits for `time`; false when the check is stopped meanwhile.
    pub fn wait(&self, time: Duration) -> bool {
        let until = Instant::now() + time;
        while !self.stopped() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
        !self.stopped()
    }

    fn hold(&self, socket: &TcpStream) -> io::Result<()> {
        self.open.lock().unwrap_or_else(PoisonError::into_inner).push(socket.try_clone()?);
        // Stopped just before it was held.
        if self.stopped() {
            self.close();
        }
        Ok(())
    }

    /// Runs `ask` with an address that leads to the plain-http server at `base` through sockets that [`Halt::stop`]
    /// closes.
    pub fn through<T>(self: &Arc<Self>, base: &str, ask: impl FnOnce(String) -> T) -> io::Result<T> {
        let rest = base.strip_prefix("http://").ok_or(ErrorKind::InvalidInput)?;
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let has_port = host.rsplit_once(':').is_some_and(|(_, port)| port.parse::<u16>().is_ok());
        let server = if has_port { TcpStream::connect(host)? } else { TcpStream::connect((host.trim_matches(['[', ']']), 80))? };
        self.hold(&server)?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let halt = Arc::clone(self);
        let carry = move || {
            if let Err(e) = halt.carry(&listener, &server) {
                log::warn!("AI Grammar Checker: {e}");
            }
            let _ = server.shutdown(Shutdown::Both);
        };
        std::thread::Builder::new().name("ai-grammar-request".into()).spawn(carry)?;
        let answer = ask(format!("http://127.0.0.1:{port}/{path}"));
        self.close();
        Ok(answer)
    }

    /// Carries one connection between the client and `server` until either closes it.
    fn carry(&self, listener: &TcpListener, server: &TcpStream) -> io::Result<()> {
        let until = Instant::now() + PATIENCE;
        let client = loop {
            match listener.accept() {
                Ok((client, _)) => break client,
                Err(e) if e.kind() == ErrorKind::WouldBlock && !self.stopped() && Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(e) => return Err(e),
            }
        };
        client.set_nonblocking(false)?;
        self.hold(&client)?;
        let (mut from_client, mut to_server) = (client.try_clone()?, server.try_clone()?);
        let up = move || {
            let _ = io::copy(&mut from_client, &mut to_server);
            let _ = to_server.shutdown(Shutdown::Both);
        };
        std::thread::Builder::new().name("ai-grammar-request-up".into()).spawn(up)?;
        let _ = io::copy(&mut &*server, &mut &client);
        client.shutdown(Shutdown::Both)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read as _, Write as _};
    use std::sync::mpsc::channel;

    use super::*;

    /// Reads a request's head from `socket`.
    fn head(socket: &mut TcpStream) -> String {
        let mut seen = Vec::new();
        let mut buffer = [0; 1024];
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = socket.read(&mut buffer).unwrap();
            assert!(n > 0, "closed before the request came");
            seen.extend_from_slice(&buffer[..n]);
        }
        String::from_utf8_lossy(&seen).into_owned()
    }

    /// Stop reaches a server that is still generating: it sees the connection close, and the request ends.
    #[test]
    fn stop_closes_the_connection_the_server_works_on() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let halt = Arc::new(Halt::default());
        let asking = Arc::clone(&halt);
        let ask = std::thread::spawn(move || {
            asking.through(&base, |at| {
                let mut client = craft::ai::OpenAiCompat::new(at, None, "m");
                craft::ai::Provider::test(&mut client).is_err()
            })
        });
        let (mut socket, _) = listener.accept().unwrap();
        assert!(head(&mut socket).starts_with("GET /v1/models"));
        socket.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            // No answer: this returns when the other side closes.
            let left = socket.read_to_end(&mut Vec::new());
            tx.send(!matches!(left, Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut))).unwrap();
        });
        halt.stop();
        assert!(rx.recv().unwrap(), "the server saw it close");
        assert!(ask.join().unwrap().unwrap(), "the request ended without an answer");
    }

    #[test]
    fn an_answer_comes_through_whole() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            head(&mut socket);
            let models: Vec<String> = (0..5000).map(|n| format!(r#"{{"id": "model-{n}"}}"#)).collect();
            let body = format!(r#"{{"data": [{}]}}"#, models.join(","));
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        });
        let list = |at| craft::ai::Provider::test(&mut craft::ai::OpenAiCompat::new(at, None, "")).unwrap().models.len();
        assert_eq!(Arc::new(Halt::default()).through(&base, list).unwrap(), 5000);
    }
}
