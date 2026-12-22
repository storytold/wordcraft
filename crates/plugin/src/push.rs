//! Protocol 2: the push channel. Every running plugin's standard output is read all the time;
//! what a plugin sends on its own (notifications, and requests to the *anytime* methods) lands
//! here, for the app to take in its main loop ([`take`]) and answer ([`crate::Plugin::respond`]).
//! Answers to the app's own requests still go to the request that waits for them.
// The browser build runs no plugins: nothing pushes there.
#![cfg_attr(target_arch = "wasm32", allow(dead_code))]

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use serde_json::Value as Json;

/// Longest line (64 MiB, protocol 2.0.1: a 16 MiB update in base64 must fit); a longer
/// notification is dropped and counts as one failure.
pub const MAX_PUSH_LINE: usize = 64 << 20;
/// More messages than this per second, for [`FLOOD_SECONDS`] seconds in a row, and the plugin
/// is stopped and marked failed.
pub const FLOOD_RATE: u32 = 1_000;
pub const FLOOD_SECONDS: u32 = 5;
/// Messages kept for the app; older ones go first when a host never takes them.
const MAX_QUEUED: usize = 20_000;
/// Bytes kept for the app across all queued messages; a single larger message is still kept.
const MAX_QUEUED_BYTES: usize = 32 << 20;
static QUEUED_BYTES: AtomicUsize = AtomicUsize::new(0);

/// What a plugin pushed.
#[derive(Clone, Debug, PartialEq)]
pub enum Incoming {
    /// A JSON-RPC notification (no `id`) or request (with the plugin's own `id`).
    Message(Json),
    /// The process exited (or its output broke): `why`.
    Exited(String),
    /// A message longer than [`MAX_PUSH_LINE`] was dropped.
    Overlong,
    /// The plugin flooded the app and was cut off.
    Flood,
    /// Queued collaboration messages were evicted: the room must resynchronize.
    SyncLost,
}

/// One pushed message and the plugin it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Pushed {
    pub plugin: String,
    pub incoming: Incoming,
    /// The connection that produced a connection-level marker (0 for ordinary messages).
    pub generation: u64,
}

fn queue() -> &'static Mutex<VecDeque<Pushed>> {
    static Q: OnceLock<Mutex<VecDeque<Pushed>>> = OnceLock::new();
    Q.get_or_init(Default::default)
}

pub(crate) fn push(plugin: &str, incoming: Incoming) {
    push_from(plugin, incoming, 0);
}

/// Pushes a connection-level marker tagged with the connection generation that produced it.
pub(crate) fn push_from(plugin: &str, incoming: Incoming, generation: u64) {
    let mut q = crate::lock(queue());
    let mut bytes = QUEUED_BYTES.load(Ordering::Relaxed);
    enqueue(&mut q, &mut bytes, Pushed { plugin: plugin.to_string(), incoming, generation });
    QUEUED_BYTES.store(bytes, Ordering::Relaxed);
}

/// Adds one message to a queue under the count and byte budgets.
fn enqueue(q: &mut VecDeque<Pushed>, bytes: &mut usize, p: Pushed) {
    let size = queued_size(&p);
    let mut lost_collab: Vec<(String, u64)> = Vec::new();
    let markers = q.iter().filter(|p| matches!(p.incoming, Incoming::SyncLost)).count();
    while !q.is_empty() && (q.len() >= MAX_QUEUED || bytes.saturating_add(size) > MAX_QUEUED_BYTES) {
        if q.front().is_some_and(|p| matches!(p.incoming, Incoming::SyncLost)) {
            // The sync-loss marker is the one message that must survive the budget, but keep
            // evicting other messages until the new one fits.
            if markers == q.len() {
                break;
            }
            if let Some(p) = q.pop_front() {
                q.push_back(p);
            }
            continue;
        }
        if let Some(old) = q.pop_front() {
            *bytes = bytes.saturating_sub(queued_size(&old));
            if matches!(&old.incoming, Incoming::Message(v) if v.get("method").and_then(Json::as_str).is_some_and(|m| m.starts_with("collab/"))) {
                let pair = (old.plugin.clone(), old.generation);
                if !lost_collab.contains(&pair) {
                    lost_collab.push(pair);
                }
            }
        }
        log::warn!("plugin {}: the app isn't taking pushed messages; the oldest was dropped", p.plugin);
    }
    q.push_back(p);
    *bytes = bytes.saturating_add(size);
    for (plugin, generation) in lost_collab {
        let marker = Pushed { plugin, incoming: Incoming::SyncLost, generation };
        if q.iter().any(|p| matches!(p.incoming, Incoming::SyncLost) && p.plugin == marker.plugin && p.generation == marker.generation) {
            continue;
        }
        let marker_size = queued_size(&marker);
        while q.len() >= MAX_QUEUED || bytes.saturating_add(marker_size) > MAX_QUEUED_BYTES {
            let non_markers = q.iter().filter(|p| !matches!(p.incoming, Incoming::SyncLost)).count();
            let Some(pos) = q.iter().position(|p| !matches!(p.incoming, Incoming::SyncLost)) else {
                break;
            };
            // Never evict the message that just arrived merely to make room for its own loss
            // marker; there is nowhere else for the signal to go.
            if non_markers == 1 && pos + 1 == q.len() {
                break;
            }
            if let Some(old) = q.remove(pos) {
                *bytes = bytes.saturating_sub(queued_size(&old));
            }
        }
        if q.len() < MAX_QUEUED && bytes.saturating_add(marker_size) <= MAX_QUEUED_BYTES {
            q.push_back(marker);
            *bytes = bytes.saturating_add(marker_size);
        }
    }
}

/// A queued message's approximate footprint (JSON values dominate; small markers are tiny).
fn queued_size(p: &Pushed) -> usize {
    p.plugin.len()
        + match &p.incoming {
            Incoming::Message(v) => serde_json::to_vec(v).map_or(0, |b| b.len()),
            Incoming::Exited(s) => s.len(),
            Incoming::Overlong | Incoming::Flood | Incoming::SyncLost => 0,
        }
}

/// Everything pushed since the last call, oldest first.
pub fn take() -> Vec<Pushed> {
    let mut q = crate::lock(queue());
    let out = q.drain(..).collect();
    QUEUED_BYTES.store(0, Ordering::Relaxed);
    out
}

/// Takes only `plugin`'s messages (tests, and hosts that serve one plugin at a time).
pub fn take_for(plugin: &str) -> Vec<Pushed> {
    let mut q = crate::lock(queue());
    let (mine, rest): (VecDeque<Pushed>, VecDeque<Pushed>) = q.drain(..).partition(|p| p.plugin == plugin);
    QUEUED_BYTES.store(rest.iter().map(queued_size).sum(), Ordering::Relaxed);
    *q = rest;
    mine.into_iter().collect()
}

/// Whether anything is waiting.
pub fn pending() -> bool {
    !crate::lock(queue()).is_empty()
}

/// Counts messages per second and says when a plugin floods.
#[derive(Debug, Default)]
pub(crate) struct FloodMeter {
    second: u64,
    count: u32,
    over: u32,
}

impl FloodMeter {
    /// Records a message at `now_secs`; true once the plugin has flooded for long enough.
    pub(crate) fn hit(&mut self, now_secs: u64) -> bool {
        if now_secs != self.second {
            if now_secs == self.second + 1 && self.count > FLOOD_RATE {
                self.over += 1;
            } else {
                self.over = 0;
            }
            self.second = now_secs;
            self.count = 0;
        }
        self.count += 1;
        // The current second counts once it is over the rate.
        self.over + u32::from(self.count > FLOOD_RATE) >= FLOOD_SECONDS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_bytes_are_bounded_but_one_large_message_is_kept() {
        let plugin = "org.test.queue-bytes";
        let blob = "x".repeat(MAX_QUEUED_BYTES / 2 + 1);
        let mut q = VecDeque::new();
        let mut bytes = 0;
        enqueue(
            &mut q,
            &mut bytes,
            Pushed { plugin: plugin.into(), incoming: Incoming::Message(serde_json::json!({"blob": blob.clone()})), generation: 0 },
        );
        enqueue(&mut q, &mut bytes, Pushed { plugin: plugin.into(), incoming: Incoming::Message(serde_json::json!({"blob": blob})), generation: 0 });
        assert_eq!(q.len(), 1, "the oldest message is evicted once the byte budget is exceeded");
        assert!(q.iter().all(|p| p.plugin == plugin));
    }

    #[test]
    fn flooding_is_measured_over_five_seconds() {
        let mut m = FloodMeter::default();
        for s in 0..4 {
            for _ in 0..=FLOOD_RATE {
                assert!(!m.hit(s));
            }
        }
        for _ in 0..FLOOD_RATE {
            assert!(!m.hit(4));
        }
        assert!(m.hit(4));
        // A quiet second resets it.
        let mut m = FloodMeter::default();
        for s in [0, 1, 2, 3, 5, 6] {
            for _ in 0..=FLOOD_RATE {
                assert!(!m.hit(s));
            }
        }
    }
}
