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

/// Coalesced loss signals, outside the payload budgets: one per (plugin, generation).
fn losses() -> &'static Mutex<Vec<(String, u64)>> {
    static L: OnceLock<Mutex<Vec<(String, u64)>>> = OnceLock::new();
    L.get_or_init(Default::default)
}

/// Pushes a connection-level marker tagged with the connection generation that produced it.
#[cfg(test)]
pub(crate) fn push(plugin: &str, incoming: Incoming) {
    push_from(plugin, incoming, 0);
}

pub(crate) fn push_from(plugin: &str, incoming: Incoming, generation: u64) {
    let mut q = crate::lock(queue());
    let mut lost = crate::lock(losses());
    let mut bytes = QUEUED_BYTES.load(Ordering::Relaxed);
    enqueue(&mut q, &mut bytes, &mut lost, Pushed { plugin: plugin.to_string(), incoming, generation });
    QUEUED_BYTES.store(bytes, Ordering::Relaxed);
}

/// Adds one message to a queue under the count and byte budgets. Control markers are never
/// evicted; a lost collaboration message leaves one deduplicated signal in `lost`, which sits
/// outside the payload budgets so it cannot itself be dropped.
fn enqueue(q: &mut VecDeque<Pushed>, bytes: &mut usize, lost: &mut Vec<(String, u64)>, p: Pushed) {
    let size = queued_size(&p);
    let protected = |p: &Pushed| !matches!(p.incoming, Incoming::Message(_));
    if protected(&p) {
        // Lifecycle/control markers are never dropped under payload pressure and do not count
        // toward payload count/byte budgets (#8297).
        q.push_back(p);
        return;
    }
    let mut payload = q.iter().filter(|x| !protected(x)).count();
    while payload > 0 && (payload >= MAX_QUEUED || bytes.saturating_add(size) > MAX_QUEUED_BYTES) {
        // Byte/count pressure from one producer must never evict another plugin's messages.
        let victim = q.iter().position(|x| x.plugin == p.plugin && !protected(x));
        let Some(i) = victim else {
            // No same-plugin message to evict: drop the incoming message instead of another producer's.
            log::warn!("plugin {}: the app isn't taking pushed messages; this message was dropped", p.plugin);
            if matches!(&p.incoming, Incoming::Message(v) if v.get("method").and_then(Json::as_str).is_some_and(|m| m.starts_with("collab/"))) {
                let pair = (p.plugin.clone(), p.generation);
                if !lost.contains(&pair) {
                    lost.push(pair);
                }
            }
            return;
        };
        if let Some(old) = q.remove(i) {
            payload -= 1;
            *bytes = bytes.saturating_sub(queued_size(&old));
            if matches!(&old.incoming, Incoming::Message(v) if v.get("method").and_then(Json::as_str).is_some_and(|m| m.starts_with("collab/"))) {
                let pair = (old.plugin, old.generation);
                if !lost.contains(&pair) {
                    lost.push(pair);
                }
            }
        }
        log::warn!("plugin {}: the app isn't taking pushed messages; one of its oldest was dropped", p.plugin);
    }
    q.push_back(p);
    *bytes = bytes.saturating_add(size);
}

/// A queued message's approximate footprint (JSON values dominate). Control markers are not
/// payload and take no part in the payload count/byte budgets, so they count as zero.
fn queued_size(p: &Pushed) -> usize {
    match &p.incoming {
        Incoming::Message(v) => p.plugin.len() + serde_json::to_vec(v).map_or(0, |b| b.len()),
        Incoming::Exited(_) | Incoming::Overlong | Incoming::Flood | Incoming::SyncLost => 0,
    }
}

/// Everything pushed since the last call, oldest first.
pub fn take() -> Vec<Pushed> {
    let mut out: Vec<Pushed> =
        crate::lock(losses()).drain(..).map(|(plugin, generation)| Pushed { plugin, incoming: Incoming::SyncLost, generation }).collect();
    let mut q = crate::lock(queue());
    out.extend(q.drain(..));
    QUEUED_BYTES.store(0, Ordering::Relaxed);
    out
}

/// Takes only `plugin`'s messages (tests, and hosts that serve one plugin at a time).
pub fn take_for(plugin: &str) -> Vec<Pushed> {
    let mut q = crate::lock(queue());
    let mut out: Vec<Pushed> = {
        let mut lost = crate::lock(losses());
        let (mine, rest) = lost.drain(..).partition(|(p, _)| p == plugin);
        *lost = rest;
        mine.into_iter().map(|(plugin, generation)| Pushed { plugin, incoming: Incoming::SyncLost, generation }).collect()
    };
    let (mine, rest): (VecDeque<Pushed>, VecDeque<Pushed>) = q.drain(..).partition(|p| p.plugin == plugin);
    QUEUED_BYTES.store(rest.iter().map(queued_size).sum(), Ordering::Relaxed);
    *q = rest;
    out.extend(mine);
    out
}

/// Whether anything is waiting.
pub fn pending() -> bool {
    !crate::lock(queue()).is_empty() || !crate::lock(losses()).is_empty()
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
        let mut lost = Vec::new();
        enqueue(
            &mut q,
            &mut bytes,
            &mut lost,
            Pushed { plugin: plugin.into(), incoming: Incoming::Message(serde_json::json!({"blob": blob.clone()})), generation: 0 },
        );
        enqueue(
            &mut q,
            &mut bytes,
            &mut lost,
            Pushed { plugin: plugin.into(), incoming: Incoming::Message(serde_json::json!({"blob": blob})), generation: 0 },
        );
        assert_eq!(q.len(), 1, "the oldest message is evicted once the byte budget is exceeded");
        assert!(q.iter().all(|p| p.plugin == plugin));
    }

    #[test]
    fn control_markers_do_not_count_toward_payload_budgets() {
        let mut q = VecDeque::new();
        let mut bytes = 0;
        let mut lost = Vec::new();
        enqueue(&mut q, &mut bytes, &mut lost, Pushed { plugin: "org.test.marker".into(), incoming: Incoming::Exited("done".into()), generation: 0 });
        let huge = "x".repeat(MAX_QUEUED_BYTES + 1);
        enqueue(
            &mut q,
            &mut bytes,
            &mut lost,
            Pushed { plugin: "org.test.payload".into(), incoming: Incoming::Message(serde_json::json!({"blob": huge})), generation: 0 },
        );
        assert_eq!(q.len(), 2, "a lone oversized payload is admitted despite a queued marker");
        assert!(q.iter().any(|p| matches!(p.incoming, Incoming::Exited(_))));
        assert!(q.iter().any(|p| p.plugin == "org.test.payload"));
        assert_eq!(bytes, queued_size(q.back().unwrap()));
    }

    #[test]
    fn rebuilding_queued_bytes_ignores_control_markers() {
        let marker = Pushed { plugin: "org.test.marker".into(), incoming: Incoming::Exited("a long exit reason".into()), generation: 0 };
        let message = Pushed { plugin: "org.test.payload".into(), incoming: Incoming::Message(serde_json::json!({"x": 1})), generation: 0 };
        assert_eq!(queued_size(&marker), 0);
        assert_eq!(queued_size(&message), message.plugin.len() + serde_json::to_vec(&serde_json::json!({"x": 1})).unwrap().len());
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
