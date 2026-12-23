//! What a `RequestContext` keeps between syncs, independent of JavaScript: the queued actions,
//! where each load's result goes, the objects named in the batch, and the properties known so
//! far, keyed by object path. Proxies are a context and a path, so `paragraph.font` reached
//! twice is the same object.

use std::collections::HashMap;

use serde_json::{Map, Value as Json, json};

/// A path from a root (`document`, `settings`) to an object: steps as JSON (`{"p": "body"}`,
/// `{"m": "getRange", "a": ["End"]}`).
pub type Path = Vec<Json>;

/// A property step.
pub fn prop(name: &str) -> Json {
    json!({"p": name})
}

/// A method step.
pub fn method(name: &str, args: Vec<Json>) -> Json {
    json!({"m": name, "a": args})
}

/// `path` with `step` after it.
pub fn child(path: &[Json], step: Json) -> Path {
    let mut p = path.to_vec();
    p.push(step);
    p
}

fn key(path: &[Json]) -> String {
    serde_json::to_string(path).unwrap_or_default()
}

/// An id as the host answers it (`"p:3"`, or a number), as a string.
pub fn id_string(v: &Json) -> Option<String> {
    match v {
        Json::String(s) => Some(s.clone()),
        Json::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The kinds of object the host names by id, and how: a paragraph by
/// `document.paragraphs.getById(id)`, a range by `document.getRangeById(id)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Named {
    Paragraph,
    Range,
}

impl Named {
    fn base(self) -> Path {
        match self {
            Named::Paragraph => vec![prop("document"), prop("paragraphs")],
            Named::Range => vec![prop("document")],
        }
    }
    fn method(self) -> &'static str {
        match self {
            Named::Paragraph => "getById",
            Named::Range => "getRangeById",
        }
    }
    /// The path naming the object `id` (an id, or a reference the context replaces on the wire).
    pub fn path(self, id: Json) -> Path {
        child(&self.base(), method(self.method(), vec![id]))
    }
}

/// An Office.js error (`OfficeExtension.Error`): its code, message and which action failed.
#[derive(Clone, Debug, PartialEq)]
pub struct OfficeError {
    pub code: String,
    pub message: String,
    pub action: Option<u64>,
}

impl OfficeError {
    pub fn new(code: &str, message: impl Into<String>) -> OfficeError {
        OfficeError { code: code.into(), message: message.into(), action: None }
    }
    pub fn not_loaded(prop: &str) -> OfficeError {
        OfficeError::new(
            "PropertyNotLoaded",
            format!(
                "The property '{prop}' is not available. Before reading the property's value, call the load method on the containing object and call \"context.sync()\" on the associated request context."
            ),
        )
    }
    pub fn not_implemented(what: &str) -> OfficeError {
        OfficeError::new("NotImplemented", format!("{what} isn't supported by WordCraft yet"))
    }
    pub fn invalid(message: impl Into<String>) -> OfficeError {
        OfficeError::new("InvalidArgument", message)
    }
}

/// An object named by reference (`{"ref": r}` in a path step): one an `insert*` call creates
/// (`nav` is `None`), or one a navigation method reaches (`nav`: the steps that reach it). While
/// a queued action answers its id (`action`), the wire names it `{"result": action}`; once a sync
/// answered, by `id`.
struct Ref {
    named: Named,
    action: Option<usize>,
    id: Option<String>,
    nav: Option<Path>,
    /// The sync that was to answer the id failed: the object names nothing (#8297).
    failed: bool,
    /// A pin (load of the id) is in flight: later actions must wait for it, not queue another.
    inflight: bool,
    /// A timeout left the outcome unknown: the proxy must not be pinned again.
    terminal: bool,
}

impl Ref {
    fn unpinned(&self) -> bool {
        !self.inflight && !self.terminal && self.action.is_none() && self.id.is_none() && self.nav.is_some()
    }
}

/// What a sync waits for: loads (the action's index, the object's path, how its items are
/// named, and the generation they were queued at), references (the reference, the action
/// answering its id) and listings (the action, the key its items are kept under, how they're
/// named, and the generation they were queued at).
pub struct Pending {
    loads: Vec<(usize, Path, Option<Named>, u64)>,
    refs: Vec<(usize, usize)>,
    listings: Vec<(usize, Path, Named, u64)>,
    /// Optimistic set entries in this batch: cache key, property, stamp, previous value, new value.
    optimistic: Vec<(String, String, u64, Option<Json>, Json)>,
}

#[derive(Default)]
pub struct Ctx {
    /// The stamp of the last `set`, per property: a load queued before it must not let its
    /// answer hide the write made while it was in flight (#8297).
    set_at: std::collections::HashMap<(String, String), u64>,
    /// Confirmed baseline values to restore when overlapping pending batches reject.
    baseline: std::collections::HashMap<(String, String), Option<Json>>,
    /// Stamp of the newest confirmed write/load for each property; older delayed replies must
    /// not replace a newer confirmed baseline.
    confirmed_at: std::collections::HashMap<(String, String), u64>,
    /// Optimistic values of writes still awaiting their batch, by property and stamp. A rejected
    /// later batch restores the newest surviving earlier write rather than the confirmed baseline.
    pending_writes: std::collections::HashMap<(String, String), Vec<(u64, Json)>>,
    stamp: u64,
    queue: Vec<Json>,
    loads: Vec<(usize, Path, Option<Named>, u64)>,
    listings: Vec<(usize, Path, Named, u64)>,
    refs: Vec<Ref>,
    listed: usize,
    cache: HashMap<String, Map<String, Json>>,
}

/// The references (`{"ref": r}` arguments) in a path, in order.
fn refs_in(path: &[Json]) -> impl Iterator<Item = usize> + '_ {
    path.iter()
        .filter_map(|step| step.get("a").and_then(Json::as_array))
        .flatten()
        .filter_map(|a| a.get("ref").and_then(Json::as_u64).and_then(|r| usize::try_from(r).ok()))
}

impl Ctx {
    pub fn new() -> Ctx {
        Ctx::default()
    }

    /// Whether actions are waiting for a sync.
    pub fn has_queued(&self) -> bool {
        !self.queue.is_empty()
    }

    fn first_unpinned(&self, path: &[Json]) -> Option<usize> {
        refs_in(path).find(|r| self.refs.get(*r).is_some_and(Ref::unpinned))
    }

    /// The unpinned reference to pin first for `path`: one whose own steps name no unpinned
    /// reference (a navigation from an object that isn't pinned yet pins that object first).
    fn next_to_pin(&self, path: &[Json]) -> Option<usize> {
        let mut r = self.first_unpinned(path)?;
        // References only name earlier ones, so this ends; the bound is a guard.
        for _ in 0..=self.refs.len() {
            match self.refs.get(r).and_then(|x| x.nav.as_deref()).and_then(|nav| self.first_unpinned(nav)) {
                Some(inner) if inner != r => r = inner,
                _ => return Some(r),
            }
        }
        Some(r)
    }

    /// Pins every unpinned reference `path` names: queues a load of its id along its steps.
    fn pin(&mut self, path: &[Json]) {
        for _ in 0..=self.refs.len() {
            let Some(r) = self.next_to_pin(path) else { return };
            let Some(nav) = self.refs.get(r).and_then(|x| x.nav.clone()) else { return };
            // Keep the raw path: `take` wires it only when its dependencies are ready (#8297).
            self.queue.push(json!({"op": "load", "path": nav, "props": ["id"]}));
            let i = self.queue.len() - 1;
            if let Some(x) = self.refs.get_mut(r) {
                x.action = Some(i);
            }
        }
    }

    /// `path` as the host reads it: references replaced by the objects' ids, by `{"result": i}`
    /// (the id action `i` of the same sync answers), or (an object whose sync failed) by `""`,
    /// which no object has.
    pub fn wire(&self, path: &[Json]) -> Path {
        path.iter()
            .map(|step| {
                let Some(args) = step.get("a").and_then(Json::as_array) else { return step.clone() };
                if !args.iter().any(|a| a.get("ref").is_some()) {
                    return step.clone();
                }
                let args: Vec<Json> = args
                    .iter()
                    .map(|a| match a.get("ref").and_then(Json::as_u64).and_then(|r| usize::try_from(r).ok()) {
                        Some(r) => match self.refs.get(r) {
                            Some(Ref { id: Some(id), .. }) => json!(id),
                            Some(Ref { action: Some(i), .. }) => json!({"result": i}),
                            _ => json!(""),
                        },
                        None => a.clone(),
                    })
                    .collect();
                let mut step = step.clone();
                step["a"] = Json::Array(args);
                step
            })
            .collect()
    }

    fn push(&mut self, mut action: Json) -> usize {
        if let Some(path) = action.get("path").and_then(Json::as_array).cloned() {
            self.pin(&path);
            // Wired when the batch is taken: a navigation pin may still be in flight now, and an
            // action that used `""` would name nothing (#8297).
            action["path"] = Json::Array(path);
        }
        self.queue.push(action);
        self.queue.len() - 1
    }

    fn push_load(&mut self, path: &[Json], props: Vec<String>, items: Option<Named>, stamp: u64) {
        let i = self.push(json!({"op": "load", "path": path, "props": props}));
        self.loads.push((i, path.to_vec(), items, stamp));
    }

    /// Queues loading `props` of the object at `path`. A property path (`font/bold`) loads that
    /// property of the object it leads to; `items` and `items/text` load a collection's items
    /// (with `text` of each), named as `items` says; no properties loads the host's defaults.
    pub fn load(&mut self, path: &[Json], props: &[String], items_named: Option<Named>) -> Result<(), OfficeError> {
        let stamp = self.stamp;
        let mut own = Vec::new();
        let mut items: Option<Vec<String>> = None;
        let mut nested: Vec<(Path, Vec<String>)> = Vec::new();
        for p in props.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
            let parts: Vec<&str> = p.split('/').map(str::trim).collect();
            if parts.first() == Some(&"items") {
                let list = items.get_or_insert_with(Vec::new);
                match parts.as_slice() {
                    [_] => {}
                    [_, sub] => {
                        if !list.iter().any(|q| q == sub) {
                            list.push(sub.to_string());
                        }
                    }
                    _ => return Err(OfficeError::not_implemented(&format!("loading '{p}' (a property of the items' objects)"))),
                }
                continue;
            }
            match parts.split_last() {
                Some((last, [])) => own.push(last.to_string()),
                Some((last, steps)) => {
                    let mut sub = path.to_vec();
                    sub.extend(steps.iter().map(|s| prop(s)));
                    match nested.iter_mut().find(|(q, _)| *q == sub) {
                        Some((_, list)) => list.push(last.to_string()),
                        None => nested.push((sub, vec![last.to_string()])),
                    }
                }
                None => {}
            }
        }
        let had_items = items.is_some();
        if let Some(list) = items {
            let mut props = vec!["items".to_string()];
            props.extend(list);
            self.push_load(path, props, items_named, stamp);
        }
        if !own.is_empty() {
            self.push_load(path, own, None, stamp);
        } else if nested.is_empty() && !had_items {
            // No properties named: every default the host answers is this load's.
            self.push_load(path, own, None, stamp);
        }
        for (sub, list) in nested {
            self.push_load(&sub, list, None, stamp);
        }
        Ok(())
    }

    /// Queues setting a property; the new value is known at once.
    pub fn set(&mut self, path: &[Json], prop: &str, value: Json) {
        let k = key(path);
        let kp = (k.clone(), prop.to_string());
        let old = if self.set_at.contains_key(&kp) {
            self.cache.get(&k).and_then(|m| m.get(prop)).cloned()
        } else {
            self.baseline.get(&kp).cloned().unwrap_or_else(|| self.cache.get(&k).and_then(|m| m.get(prop)).cloned())
        };
        let stamp = self.stamp + 1;
        let mut action = json!({"op": "set", "path": path, "prop": prop, "value": value.clone(), "__stamp": stamp});
        if let Some(old) = old {
            action["__old"] = old;
        }
        self.push(action);
        self.stamp = stamp;
        self.set_at.insert((k.clone(), prop.to_string()), stamp);
        self.pending_writes.entry((k.clone(), prop.to_string())).or_default().push((stamp, value.clone()));
        self.cache.entry(k).or_default().insert(prop.to_string(), value);
    }

    /// Queues a method called for its effect.
    pub fn call(&mut self, path: &[Json], method: &str, args: Vec<Json>) {
        self.push(json!({"op": "call", "path": path, "method": method, "args": args}));
    }

    /// Queues a method that creates an object and answers its id (`insertParagraph`,
    /// `insertText`); the path naming the new object, before and after the sync.
    pub fn call_creating(&mut self, path: &[Json], method: &str, args: Vec<Json>, named: Named) -> Path {
        let i = self.push(json!({"op": "call", "path": path, "method": method, "args": args}));
        self.refs.push(Ref { named, action: Some(i), id: None, nav: None, failed: false, inflight: false, terminal: false });
        named.path(json!({"ref": self.refs.len() - 1}))
    }

    /// The path naming the object the steps `nav` reach (`getSelection()`, `getNext()`), pinned
    /// by the first action that uses it.
    pub fn navigate(&mut self, nav: Path, named: Named) -> Path {
        self.refs.push(Ref { named, action: None, id: None, nav: Some(nav), failed: false, inflight: false, terminal: false });
        named.path(json!({"ref": self.refs.len() - 1}))
    }

    /// Queues a method that answers a list of objects (`search` → `{"items": [{id, …}]}`); the
    /// key the list is kept under (a path the host never sees).
    pub fn call_listing(&mut self, path: &[Json], method: &str, args: Vec<Json>, named: Named) -> Path {
        let i = self.push(json!({"op": "call", "path": path, "method": method, "args": args}));
        self.listed += 1;
        let at = child(path, json!({"listing": self.listed, "m": method}));
        self.listings.push((i, at.clone(), named, self.stamp));
        at
    }

    /// A property known so far (loaded, or set since).
    pub fn get(&self, path: &[Json], prop: &str) -> Option<&Json> {
        self.cache.get(&key(path)).and_then(|m| m.get(prop))
    }

    /// Every property known so far of the object at `path`.
    pub fn object(&self, path: &[Json]) -> Option<&Map<String, Json>> {
        self.cache.get(&key(path))
    }

    /// The queued actions, taken for one sync, and what waits for its answer.
    pub fn take(&mut self) -> (Vec<Json>, Pending) {
        // Decide readiness from the raw references, keeping a map from queue index to emitted
        // action index so load/listing/reference metadata stays with its action (#8297).
        let queue = std::mem::take(&mut self.queue);
        // A held creator makes its consumers wait too; repeat until no new action is held.
        let mut held_old = std::collections::HashSet::new();
        loop {
            let mut added = false;
            for (old, a) in queue.iter().enumerate() {
                if held_old.contains(&old) {
                    continue;
                }
                let waiting = a.get("path").and_then(Json::as_array).is_some_and(|path| {
                    refs_in(path).any(|r| {
                        self.refs.get(r).is_some_and(|x| {
                            x.inflight
                                || (x.action.is_none() && x.id.is_none() && x.nav.is_none() && !x.failed)
                                || x.action.is_some_and(|ai| ai >= old || held_old.contains(&ai))
                        })
                    })
                });
                if waiting {
                    held_old.insert(old);
                    added = true;
                }
            }
            if !added {
                break;
            }
        }
        if !held_old.is_empty() {
            // Do not dispatch a partial batch and report success while dependencies keep other
            // queued actions retained; wait until the next sync can emit a complete batch.
            for i in 0..queue.len() {
                held_old.insert(i);
            }
        }
        let mut ready = Vec::new();
        let mut held = Vec::new();
        let mut map = HashMap::new();
        let mut held_map = HashMap::new();
        for (old, a) in queue.into_iter().enumerate() {
            if held_old.contains(&old) {
                held_map.insert(old, held.len());
                held.push(a);
            } else {
                map.insert(old, ready.len());
                ready.push(a);
            }
        }
        let mut emitted = Vec::new();
        for (r, x) in self.refs.iter_mut().enumerate() {
            let Some(old) = x.action else { continue };
            if let Some(new) = map.get(&old).copied() {
                x.action = Some(new);
                emitted.push((r, new));
            } else if let Some(new) = held_map.get(&old).copied() {
                x.action = Some(new);
            }
        }
        let mut optimistic = Vec::new();
        for a in &mut ready {
            let orig = a.get("path").and_then(Json::as_array).cloned();
            let stamp = a.as_object_mut().and_then(|o| o.remove("__stamp")).and_then(|v| v.as_u64());
            let old = a.as_object_mut().and_then(|o| o.remove("__old"));
            if let (Some(path), Some(stamp), Some(prop)) = (orig.as_ref(), stamp, a.get("prop").and_then(Json::as_str).map(str::to_string)) {
                let value = a.get("value").cloned().unwrap_or(Json::Null);
                optimistic.push((key(path), prop, stamp, old, value));
            }
            if let Some(path) = orig {
                a["path"] = Json::Array(self.wire(&path));
            }
        }
        let mut ready_loads = Vec::new();
        let mut held_loads = Vec::new();
        for mut entry in std::mem::take(&mut self.loads) {
            let old = entry.0;
            if let Some(new) = map.get(&old) {
                entry.0 = *new;
                ready_loads.push(entry);
            } else if let Some(new) = held_map.get(&old) {
                entry.0 = *new;
                held_loads.push(entry);
            }
        }
        self.loads = held_loads;
        let mut ready_listings = Vec::new();
        let mut held_listings = Vec::new();
        for mut entry in std::mem::take(&mut self.listings) {
            let old = entry.0;
            if let Some(new) = map.get(&old) {
                entry.0 = *new;
                ready_listings.push(entry);
            } else if let Some(new) = held_map.get(&old) {
                entry.0 = *new;
                held_listings.push(entry);
            }
        }
        self.listings = held_listings;
        let mut refs = Vec::new();
        for (r, new) in emitted {
            if let Some(x) = self.refs.get_mut(r) {
                x.action = None;
                if x.nav.is_some() {
                    x.inflight = true;
                }
            }
            refs.push((r, new));
        }
        self.queue = held;
        let pending = Pending { loads: ready_loads, refs, listings: ready_listings, optimistic };
        (ready, pending)
    }

    /// A timed-out sync has an unknown outcome: its pins name nothing and must not be reused.
    pub fn fail(&mut self, pending: Pending) {
        // A timed-out write may have committed on the host: record its optimistic value as the
        // confirmed-or-possible baseline so a later rejection does not restore the pre-timeout
        // value while the host may hold the new one.
        let mut possible = Vec::new();
        for (k, prop, stamp, _old, value) in pending.optimistic {
            let kp = (k, prop);
            if let Some(pending) = self.pending_writes.get_mut(&kp) {
                pending.retain(|(s, _)| *s != stamp);
                if pending.is_empty() {
                    self.pending_writes.remove(&kp);
                }
            }
            // A later sync may already have confirmed this property; never replace its baseline
            // with an older timed-out write.
            if self.confirmed_at.get(&kp).is_some_and(|s| *s > stamp) {
                continue;
            }
            // A later write may own the cache stamp; still retain this timed-out write's value
            // as the possible confirmed baseline without replacing the visible optimistic value.
            possible.push((kp, Some(value)));
        }
        for (kp, v) in possible {
            self.baseline.insert(kp, v);
        }
        for (r, _) in pending.refs {
            if let Some(x) = self.refs.get_mut(r) {
                x.failed = true;
                x.inflight = false;
                x.terminal = true;
            }
        }
    }

    /// Restores the pre-batch value for optimistic sets that still own the cache entry.
    fn rollback_optimistic(&mut self, optimistic: Vec<(String, String, u64, Option<Json>, Json)>) {
        let mut baselines: HashMap<(String, String), (Option<Json>, u64)> = HashMap::new();
        let mut rejected: HashMap<(String, String), Vec<u64>> = HashMap::new();
        for (k, prop, stamp, old, _) in optimistic {
            let kp = (k, prop);
            baselines.entry(kp.clone()).and_modify(|(_, last)| *last = stamp).or_insert((old, stamp));
            rejected.entry(kp).or_default().push(stamp);
        }
        for ((k, prop), stamps) in rejected {
            let kp = (k.clone(), prop.clone());
            if let Some(pending) = self.pending_writes.get_mut(&kp) {
                pending.retain(|(stamp, _)| !stamps.contains(stamp));
                if pending.is_empty() {
                    self.pending_writes.remove(&kp);
                }
            }
            let (old, last) = baselines.remove(&kp).unwrap_or((None, 0));
            let surviving = self.pending_writes.get(&kp).and_then(|p| {
                let confirmed = self.confirmed_at.get(&kp).copied();
                p.iter().filter(|(s, _)| confirmed.is_none_or(|c| *s > c)).max_by_key(|(s, _)| *s).map(|(s, v)| (*s, v.clone()))
            });
            let confirmed = self.baseline.get(&kp).cloned().unwrap_or(old);
            let (target, owner) = match surviving {
                Some((s, v)) => (Some(v), Some(s)),
                None => (confirmed.clone(), None),
            };
            if self.set_at.get(&kp) == Some(&last) {
                match owner {
                    Some(s) => {
                        self.set_at.insert(kp.clone(), s);
                    }
                    None => {
                        self.set_at.remove(&kp);
                    }
                }
                if let Some(value) = target.clone() {
                    self.cache.entry(k.clone()).or_default().insert(prop.clone(), value);
                } else if let Some(map) = self.cache.get_mut(&k) {
                    map.remove(&prop);
                    if map.is_empty() {
                        self.cache.remove(&k);
                    }
                }
            }
            if owner.is_none() {
                self.baseline.insert(kp, confirmed);
            }
        }
    }

    /// A sync that never reached the host: release its in-flight pins so a retry can queue them.
    pub fn abandon(&mut self, pending: Pending) {
        let mut repin = Vec::new();
        for (r, _) in pending.refs {
            if let Some(x) = self.refs.get_mut(r) {
                x.inflight = false;
                if x.nav.is_none() {
                    // A creation whose batch never reached the host names nothing.
                    x.failed = true;
                } else if x.id.is_none()
                    && let Some(nav) = x.nav.clone()
                {
                    repin.push((r, nav));
                }
            }
        }
        // A failed send never dropped the navigation itself: queue its pin again.
        for (r, nav) in repin {
            self.queue.push(json!({"op": "load", "path": nav, "props": ["id"]}));
            let i = self.queue.len() - 1;
            if let Some(x) = self.refs.get_mut(r) {
                x.action = Some(i);
            }
        }
        self.rollback_optimistic(pending.optimistic);
    }

    fn keep_items(&mut self, path: &[Json], props: &Map<String, Json>, named: Option<Named>, stamp: u64) {
        // A property set after this load was queued wins over its answer; the check is against
        // the generation the load was queued at, so a later load cannot make an earlier reply
        // look current. Collection items are objects of their own and are checked on their own
        // paths (`paragraphs.items[0].text`).
        let fresh_at = |set_at: &std::collections::HashMap<(String, String), u64>, at: &[Json], fields: &Map<String, Json>| -> Map<String, Json> {
            fields
                .iter()
                .filter(|(p, _)| !set_at.get(&(key(at), (*p).clone())).is_some_and(|s| *s > stamp))
                .map(|(p, v)| (p.clone(), v.clone()))
                .collect()
        };
        if let (Some(named), Some(Json::Array(items))) = (named, props.get("items")) {
            for item in items {
                if let Some(id) = item.get("id").and_then(id_string)
                    && let Json::Object(fields) = item
                {
                    let at = named.path(json!(id));
                    for (p, v) in fields {
                        let kp = (key(&at), p.clone());
                        if self.confirmed_at.get(&kp).is_none_or(|s| stamp >= *s) {
                            self.baseline.insert(kp.clone(), Some(v.clone()));
                            self.confirmed_at.insert(kp, stamp);
                        }
                    }
                    let fresh = fresh_at(&self.set_at, &at, fields);
                    self.cache.entry(key(&at)).or_default().extend(fresh);
                }
            }
        }
        for (p, v) in props {
            let kp = (key(path), p.clone());
            if self.confirmed_at.get(&kp).is_none_or(|s| stamp >= *s) {
                self.baseline.insert(kp.clone(), Some(v.clone()));
                self.confirmed_at.insert(kp, stamp);
            }
        }
        let fresh = fresh_at(&self.set_at, path, props);
        self.cache.entry(key(path)).or_default().extend(fresh);
    }

    /// Reads a sync's answer: `{"results": [...]}` fills the loaded objects, the listings and the
    /// ids of the named ones; `{"error": …}` is the error the sync rejects with.
    pub fn apply(&mut self, pending: Pending, reply: &Json) -> Result<Json, OfficeError> {
        let touched = !pending.optimistic.is_empty() || !pending.loads.is_empty();
        let results = match results(reply) {
            Ok(r) => r,
            Err(e) => {
                // The batch was rejected whole: the objects it was to create name nothing, and
                // nothing waits for them. Undo optimistic writes whose stamp still owns the cache
                // entry, preserving writes queued after this batch (#8297).
                for (r, _) in &pending.refs {
                    if let Some(x) = self.refs.get_mut(*r) {
                        x.inflight = false;
                        // A rejected navigation pin is retryable; only non-navigation creations
                        // become terminal failures.
                        if x.nav.is_none() {
                            x.failed = true;
                        }
                    }
                }
                self.rollback_optimistic(pending.optimistic);
                return Err(e);
            }
        };
        for (r, i) in pending.refs {
            let Some(id) = results.get(i).and_then(|v| v.get("id")).and_then(id_string) else { continue };
            if let Some(x) = self.refs.get_mut(r) {
                x.id = Some(id.clone());
                x.inflight = false;
                let at = x.named.path(json!({"ref": r}));
                self.cache.entry(key(&at)).or_default().insert("id".into(), json!(id));
            }
        }
        for (i, path, named, stamp) in pending.loads {
            if let Some(Json::Object(props)) = results.get(i) {
                self.keep_items(&path, props, named, stamp);
            }
        }
        for (i, path, named, stamp) in pending.listings {
            if let Some(Json::Object(props)) = results.get(i) {
                self.keep_items(&path, props, Some(named), stamp);
            }
        }
        if touched {
            for (k, prop, stamp, _old, value) in &pending.optimistic {
                let kp = (k.clone(), prop.clone());
                if let Some(pending) = self.pending_writes.get_mut(&kp) {
                    pending.retain(|(s, _)| s != stamp);
                    if pending.is_empty() {
                        self.pending_writes.remove(&kp);
                    }
                }
                if self.confirmed_at.get(&kp).is_none_or(|s| *stamp > *s) {
                    self.baseline.insert(kp.clone(), Some(value.clone()));
                    self.confirmed_at.insert(kp, *stamp);
                }
            }
        }
        Ok(Json::Array(results.to_vec()))
    }
}

/// A sync's answer: the results, one per action, or the error it carries.
pub fn results(reply: &Json) -> Result<&[Json], OfficeError> {
    if let Some(e) = reply.get("error") {
        return Err(OfficeError {
            code: e.get("code").and_then(Json::as_str).unwrap_or("GeneralException").to_string(),
            message: e.get("message").and_then(Json::as_str).unwrap_or("The request failed").to_string(),
            action: e.get("action").and_then(Json::as_u64),
        });
    }
    reply
        .get("results")
        .and_then(Json::as_array)
        .map(Vec::as_slice)
        .ok_or_else(|| OfficeError::new("GeneralException", "the host's answer has no results"))
}

/// The property names a `load()` argument names: `"a, b"`, `["a", "b"]`, `{select: "a,b"}` or
/// `{a: true, b: true}` (already turned into JSON).
pub fn load_props(arg: &Json) -> Vec<String> {
    match arg {
        Json::String(s) => s.split(',').map(|p| p.trim().to_string()).filter(|p| !p.is_empty()).collect(),
        Json::Array(list) => list.iter().filter_map(Json::as_str).map(str::to_string).collect(),
        Json::Object(o) => match o.get("select") {
            Some(sel) => load_props(sel),
            None => o.iter().filter(|(_, v)| v.as_bool() == Some(true)).map(|(k, _)| k.clone()).collect(),
        },
        _ => Vec::new(),
    }
}

/// A collection's `load()` properties as its items' (Word's collections have no scalar
/// properties of their own: `paragraphs.load("text")` is `items/text`).
pub fn as_item_props(props: &[String]) -> Vec<String> {
    props
        .iter()
        .map(|p| p.trim())
        .filter(|p| !p.is_empty())
        .map(|p| if p == "items" || p.starts_with("items/") { p.to_string() } else { format!("items/{p}") })
        .collect()
}

/// An enum's value as the API spells it: `end` → `"End"`, `gridTable1Light_Accent1` →
/// `"GridTable1Light_Accent1"`.
pub fn enum_value(key: &str) -> String {
    let mut chars = key.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// A function command as the host hands it to the page: `__craftOfficeRunFunction({"call",
/// "name", "control"})`.
#[derive(Clone, Debug, PartialEq)]
pub struct FunctionCall {
    pub call: Json,
    pub name: String,
    pub control: String,
}

impl FunctionCall {
    /// Reads the host's `{"call", "name", "control"}`; `None` without a usable name.
    pub fn parse(text: &str) -> Option<FunctionCall> {
        let v: Json = serde_json::from_str(text).ok()?;
        let name = v.get("name").and_then(Json::as_str).map(str::trim).filter(|n| !n.is_empty() && n.len() <= 256)?.to_string();
        let control = v.get("control").and_then(Json::as_str).unwrap_or_default().chars().take(256).collect();
        Some(FunctionCall { call: v.get("call").cloned().unwrap_or(Json::Null), name, control })
    }

    /// The event telling the host the call is over (`event.completed()`), or what went wrong.
    pub fn done(&self, error: Option<&str>) -> Json {
        let mut m = json!({"event": "functionDone", "call": self.call});
        if let Some(e) = error {
            m["error"] = json!(e.chars().take(500).collect::<String>());
        }
        m
    }
}

/// The requirement sets reported as supported, with the highest version.
/// WordApi is answered as 1.3 although only its text, paragraph, range, font and properties
/// objects are there (no content controls, pictures, tables or HTML/OOXML): add-ins check the set
/// before they start, and the other craft apps report their partial ExcelApi and PowerPointApi
/// sets the same way. What's missing is listed in docs/officejs.md. The plugin host checks Office
/// add-ins' `<Requirements>` against the same table (`wordcraft_plugin::office::API_SETS`; a test
/// there keeps them equal).
pub const REQUIREMENT_SETS: &[(&str, (u32, u32))] = &[
    ("WordApi", (1, 3)),
    ("Settings", (1, 1)),
    ("Selection", (1, 1)),
    ("TextCoercion", (1, 1)),
    ("DocumentEvents", (1, 1)),
    ("AddinCommands", (1, 1)),
];

/// The Common API methods this library implements (`<Requirements><Methods>`), as the plugin
/// host checks them (`wordcraft_plugin::office::API_METHODS`).
pub const SUPPORTED_METHODS: &[&str] =
    &["Document.getSelectedDataAsync", "Document.setSelectedDataAsync", "Settings.get", "Settings.set", "Settings.remove", "Settings.saveAsync"];

/// `Office.context.requirements.isSetSupported(name, minVersion)`.
pub fn is_set_supported(name: &str, min: Option<&str>) -> bool {
    let Some((_, have)) = REQUIREMENT_SETS.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) else { return false };
    let want = min.map(version).unwrap_or((1, 1));
    want <= *have
}

fn version(v: &str) -> (u32, u32) {
    let mut parts = v.trim().split('.').map(|p| p.parse::<u32>().unwrap_or(0));
    (parts.next().unwrap_or(1), parts.next().unwrap_or(0))
}

/// One sync's answer: the host's results, or the error the host reported for the batch. A reply
/// that is only `{"timeout": true}` — the timer gave up before the host answered — is neither: the
/// outcome is **unknown**, not a refusal. The host may still have committed the batch after the
/// timer fired, so a timeout never means the edit was rejected or rolled back; a rejected edit is
/// the host's own error, which comes back here as it stands.
pub fn sync_answer(reply: Json) -> Result<Json, OfficeError> {
    if reply.get("timeout").and_then(Json::as_bool).unwrap_or(false) {
        return Err(OfficeError::new(
            "Timeout",
            "the document host didn't answer the add-in's sync in time: the outcome is unknown, not a refusal (nothing is rolled back, and the host may still have committed the batch)",
        ));
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body() -> Path {
        vec![prop("document"), prop("body")]
    }

    #[test]
    fn loads_fill_the_objects_their_paths_name() {
        let mut c = Ctx::new();
        let para = Named::Paragraph.path(json!("p:2"));
        assert!(c.get(&para, "text").is_none());
        c.load(&para, &["text".into(), "font/bold".into(), "style".into()], None).unwrap();
        let (actions, pending) = c.take();
        assert_eq!(actions.len(), 2);
        assert_eq!(
            actions[0],
            json!({"op": "load", "path": [{"p": "document"}, {"p": "paragraphs"}, {"m": "getById", "a": ["p:2"]}], "props": ["text", "style"]})
        );
        assert_eq!(actions[1]["path"][3], json!({"p": "font"}));
        assert!(!c.has_queued());
        c.apply(pending, &json!({"results": [{"text": "Hello", "style": "Normal"}, {"bold": null}]})).unwrap();
        assert_eq!(c.get(&para, "text"), Some(&json!("Hello")));
        assert_eq!(c.get(&child(&para, prop("font")), "bold"), Some(&Json::Null), "a mixed value is known, as null");
    }

    #[test]
    fn empty_load_asks_for_the_defaults_once() {
        let mut c = Ctx::new();
        c.load(&body(), &[], None).unwrap();
        assert_eq!(c.take().0, vec![json!({"op": "load", "path": body(), "props": []})]);
    }

    #[test]
    fn a_set_made_while_a_load_is_in_flight_wins_over_its_answer() {
        // A nested load's answer carries the host's pre-set value: the set queued after it stays.
        let mut c = Ctx::new();
        let font = child(&body(), prop("font"));
        c.load(&body(), &["font/bold".into()], None).unwrap();
        c.set(&font, "bold", json!(true));
        let (actions, pending) = c.take();
        assert_eq!(actions[1], json!({"op": "set", "path": [{"p": "document"}, {"p": "body"}, {"p": "font"}], "prop": "bold", "value": true}));
        c.apply(pending, &json!({"results": [{"bold": false}, {}]})).unwrap();
        assert_eq!(c.get(&font, "bold"), Some(&json!(true)), "the load's older value doesn't replace the set");

        // An empty load asks for every default: a property set after it keeps the new value.
        let mut c = Ctx::new();
        c.load(&body(), &[], None).unwrap();
        c.set(&body(), "text", json!("new"));
        let (_, pending) = c.take();
        c.apply(pending, &json!({"results": [{"text": "old", "style": "Normal"}]})).unwrap();
        assert_eq!(c.get(&body(), "text"), Some(&json!("new")));
        assert_eq!(c.get(&body(), "style"), Some(&json!("Normal")), "a default the load alone knows is kept");
    }

    #[test]
    fn a_later_load_does_not_restore_an_earlier_answer_over_a_set() {
        let mut c = Ctx::new();
        let font = child(&body(), prop("font"));
        c.load(&body(), &["font/bold".into()], None).unwrap();
        let (_, first) = c.take();
        c.set(&font, "bold", json!(true));
        c.load(&body(), &["font/bold".into()], None).unwrap();
        let (_, second) = c.take();
        // The earlier load's answer arrives after the set and the later load were queued.
        c.apply(first, &json!({"results": [{"bold": false}]})).unwrap();
        assert_eq!(c.get(&font, "bold"), Some(&json!(true)), "the earlier load's generation skips its stale answer");
        c.apply(second, &json!({"results": [{"bold": true}]})).unwrap();
        assert_eq!(c.get(&font, "bold"), Some(&json!(true)));
    }

    #[test]
    fn collection_item_fields_keep_a_set_made_while_the_load_is_in_flight() {
        let mut c = Ctx::new();
        let paras = child(&body(), prop("paragraphs"));
        let item = Named::Paragraph.path(json!("p:0"));
        c.load(&paras, &["items/text".into()], Some(Named::Paragraph)).unwrap();
        let (_, pending) = c.take();
        c.set(&item, "text", json!("new"));
        c.apply(pending, &json!({"results": [{"items": [{"id": "p:0", "text": "old"}]}]})).unwrap();
        assert_eq!(c.get(&item, "text"), Some(&json!("new")), "the item's older loaded text doesn't replace the set");
        assert_eq!(c.get(&paras, "items").and_then(Json::as_array).map(Vec::len), Some(1));
    }

    #[test]
    fn sets_are_known_at_once_and_errors_carry_their_code() {
        let mut c = Ctx::new();
        let font = child(&body(), prop("font"));
        c.set(&font, "bold", json!(true));
        assert_eq!(c.get(&font, "bold"), Some(&json!(true)));
        c.call(&body(), "clear", vec![]);
        let (actions, pending) = c.take();
        assert_eq!(actions[1]["method"], "clear");
        let e = c.apply(pending, &json!({"error": {"code": "ItemNotFound", "message": "no paragraph", "action": 1}})).unwrap_err();
        assert_eq!((e.code.as_str(), e.action), ("ItemNotFound", Some(1)));
        assert_eq!(results(&json!({})).unwrap_err().code, "GeneralException");
    }

    #[test]
    fn collection_items_become_objects_by_id() {
        let mut c = Ctx::new();
        let paras = child(&body(), prop("paragraphs"));
        let props = as_item_props(&["text".into(), "items/style".into(), "items".into()]);
        assert_eq!(props, ["items/text", "items/style", "items"]);
        c.load(&paras, &props, Some(Named::Paragraph)).unwrap();
        let (actions, pending) = c.take();
        assert_eq!(actions, vec![json!({"op": "load", "path": paras, "props": ["items", "text", "style"]})]);
        c.apply(pending, &json!({"results": [{"items": [{"id": "p:0", "text": "A", "style": "Normal"}, {"id": "p:1", "text": "B"}]}]})).unwrap();
        assert_eq!(c.get(&Named::Paragraph.path(json!("p:1")), "text"), Some(&json!("B")));
        assert_eq!(c.get(&paras, "items").and_then(Json::as_array).map(Vec::len), Some(2));
        assert!(c.load(&paras, &["items/font/bold".into()], Some(Named::Paragraph)).is_err());
    }

    #[test]
    fn created_objects_are_named_by_result_then_by_id() {
        let mut c = Ctx::new();
        c.set(&child(&body(), prop("font")), "italic", json!(false));
        let p = c.call_creating(&body(), "insertParagraph", vec![json!("Hi"), json!("End")], Named::Paragraph);
        c.set(&p, "styleBuiltIn", json!("Heading1"));
        let r = c.call_creating(&p, "insertText", vec![json!("!"), json!("End")], Named::Range);
        c.load(&child(&r, prop("font")), &["bold".into()], None).unwrap();
        let (actions, pending) = c.take();
        assert_eq!(actions[2]["path"], json!([{"p": "document"}, {"p": "paragraphs"}, {"m": "getById", "a": [{"result": 1}]}]));
        assert_eq!(actions[3]["path"][2], json!({"m": "getById", "a": [{"result": 1}]}));
        assert_eq!(actions[4]["path"], json!([{"p": "document"}, {"m": "getRangeById", "a": [{"result": 3}]}, {"p": "font"}]));
        c.apply(pending, &json!({"results": [null, {"id": "p:4"}, null, {"id": "r:p:4:2-p:4:3"}, {"bold": false}]})).unwrap();
        assert_eq!(c.get(&p, "id"), Some(&json!("p:4")));
        assert_eq!(c.get(&child(&r, prop("font")), "bold"), Some(&json!(false)));
        c.call(&p, "delete", vec![]);
        c.call(&r, "select", vec![]);
        let (actions, _) = c.take();
        assert_eq!(actions[0]["path"][2], json!({"m": "getById", "a": ["p:4"]}));
        assert_eq!(actions[1]["path"][1], json!({"m": "getRangeById", "a": ["r:p:4:2-p:4:3"]}));
        // An object whose sync failed names no object.
        let gone = c.call_creating(&body(), "insertParagraph", vec![json!(""), json!("Start")], Named::Paragraph);
        let (_, pending) = c.take();
        assert!(c.apply(pending, &json!({"error": {"code": "InvalidArgument"}})).is_err());
        c.call(&gone, "delete", vec![]);
        assert_eq!(c.take().0[0]["path"][2], json!({"m": "getById", "a": [""]}));
    }

    #[test]
    fn navigated_objects_are_pinned_by_their_first_use() {
        let mut c = Ctx::new();
        let paras = child(&body(), prop("paragraphs"));
        let first = c.navigate(child(&paras, method("getFirst", vec![])), Named::Paragraph);
        let next = c.navigate(child(&first, method("getNext", vec![])), Named::Paragraph);
        let unused = c.navigate(child(&next, method("getNext", vec![])), Named::Paragraph);
        assert!(!c.has_queued(), "an object that's only reached sends nothing");
        // Using `next` pins `first` (which it's reached from), then `next`.
        c.set(&next, "alignment", json!("Centered"));
        c.call(&first, "select", vec![]);
        let (actions, pending) = c.take();
        assert_eq!(
            actions,
            vec![
                json!({"op": "load", "path": [{"p": "document"}, {"p": "body"}, {"p": "paragraphs"}, {"m": "getFirst", "a": []}], "props": ["id"]}),
                json!({"op": "load", "path": [{"p": "document"}, {"p": "paragraphs"}, {"m": "getById", "a": [{"result": 0}]}, {"m": "getNext", "a": []}], "props": ["id"]}),
                json!({"op": "set", "path": [{"p": "document"}, {"p": "paragraphs"}, {"m": "getById", "a": [{"result": 1}]}], "prop": "alignment", "value": "Centered"}),
                json!({"op": "call", "path": [{"p": "document"}, {"p": "paragraphs"}, {"m": "getById", "a": [{"result": 0}]}], "method": "select", "args": []}),
            ]
        );
        c.apply(pending, &json!({"results": [{"id": "p:0"}, {"id": "p:1"}, null, null]})).unwrap();
        assert_eq!(c.get(&next, "alignment"), Some(&json!("Centered")));
        c.load(&unused, &["text".into()], None).unwrap();
        let (actions, pending) = c.take();
        assert_eq!(actions[0]["path"], json!([{"p": "document"}, {"p": "paragraphs"}, {"m": "getById", "a": ["p:1"]}, {"m": "getNext", "a": []}]));
        assert_eq!(actions[1]["path"][2], json!({"m": "getById", "a": [{"result": 0}]}));
        // A failed pin is tried again by the next use.
        assert!(c.apply(pending, &json!({"error": {"code": "ItemNotFound", "action": 0}})).is_err());
        c.call(&unused, "select", vec![]);
        let (actions, _) = c.take();
        assert_eq!(actions[0]["props"], json!(["id"]));
        assert_eq!(actions[1]["path"][2], json!({"m": "getById", "a": [{"result": 0}]}));
    }

    #[test]
    fn actions_wait_for_a_navigation_pin_in_flight() {
        let mut c = Ctx::new();
        let first = c.navigate(child(&body(), method("getFirst", vec![])), Named::Paragraph);
        c.call(&first, "select", vec![]);
        let (actions, pending) = c.take();
        assert_eq!(actions.len(), 2);
        c.call(&first, "select", vec![]);
        let (second, _) = c.take();
        assert!(second.is_empty(), "the second action waits while the first pin is in flight: {second:?}");
        c.apply(pending, &json!({"results": [{"id": "p:0"}, {"id": "p:1"}]})).unwrap();
        let (third, _) = c.take();
        let path = third.first().and_then(|a| a.get("path")).map(ToString::to_string).unwrap_or_default();
        assert!(path.contains("\"p:"), "the released action uses the pinned id: {path}");
        assert!(!path.contains("\"\""), "the released action has no empty id: {path}");
    }

    #[test]
    fn a_long_navigation_chain_is_pinned_without_recursion() {
        let mut c = Ctx::new();
        let mut p = c.navigate(vec![prop("document"), prop("body"), prop("paragraphs"), method("getFirst", vec![])], Named::Paragraph);
        for _ in 0..2000 {
            p = c.navigate(child(&p, method("getNext", vec![])), Named::Paragraph);
        }
        c.call(&p, "select", vec![]);
        let (actions, _) = c.take();
        assert_eq!(actions.len(), 2002);
        assert_eq!(actions[2001]["path"][2], json!({"m": "getById", "a": [{"result": 2000}]}));
    }

    #[test]
    fn listings_keep_their_items() {
        let mut c = Ctx::new();
        let at = c.call_listing(&body(), "search", vec![json!("fox"), json!({"matchCase": true})], Named::Range);
        let at2 = c.call_listing(&body(), "search", vec![json!("fox"), json!({})], Named::Range);
        assert_ne!(at, at2);
        let (actions, pending) = c.take();
        assert_eq!(actions[0], json!({"op": "call", "path": body(), "method": "search", "args": ["fox", {"matchCase": true}]}));
        c.apply(pending, &json!({"results": [{"items": [{"id": "r:p:0:4-p:0:7", "text": "fox"}]}, {"items": []}]})).unwrap();
        assert_eq!(c.get(&at, "items").and_then(Json::as_array).map(Vec::len), Some(1));
        assert_eq!(c.get(&Named::Range.path(json!("r:p:0:4-p:0:7")), "text"), Some(&json!("fox")));
    }

    #[test]
    fn a_timeout_is_an_unknown_outcome_and_a_rejection_is_the_hosts_error() {
        // The timer gave up: an unknown outcome, which says nothing about the batch the host may
        // still have committed (#8297).
        let unknown = sync_answer(json!({"id": 7, "timeout": true})).unwrap_err();
        assert_eq!(unknown.code, "Timeout");
        assert!(unknown.message.contains("unknown"));
        // A host that answered with an error rejected the edit: it is not a timeout, so it passes
        // this check untouched and `results` decodes the host's own code and words.
        let rejected = sync_answer(json!({"id": 8, "error": {"code": "InvalidArgument", "message": "no", "action": 0}})).unwrap();
        let rejected = results(&rejected).unwrap_err();
        assert_eq!(rejected.code, "InvalidArgument");
        // A host that committed answers with the batch's results.
        assert!(sync_answer(json!({"id": 9, "results": [null]})).is_ok());
    }

    #[test]
    fn function_calls_read_the_hosts_call_and_answer_done() {
        let c = FunctionCall::parse(r#"{"call": 4, "name": " writeValue ", "control": "Contoso.Button"}"#).unwrap();
        assert_eq!((c.name.as_str(), c.control.as_str()), ("writeValue", "Contoso.Button"));
        assert_eq!(c.done(None), json!({"event": "functionDone", "call": 4}));
        assert_eq!(c.done(Some("boom")), json!({"event": "functionDone", "call": 4, "error": "boom"}));
        for bad in ["", "{}", r#"{"call": 1, "name": ""}"#, r#"{"name": 3}"#, "[1]"] {
            assert!(FunctionCall::parse(bad).is_none(), "{bad}");
        }
        assert!(FunctionCall::parse(&json!({"name": "x".repeat(300)}).to_string()).is_none());
    }

    #[test]
    fn enums_and_load_arguments_and_requirement_sets() {
        assert_eq!(enum_value("end"), "End");
        assert_eq!(enum_value("gridTable1Light_Accent1"), "GridTable1Light_Accent1");
        assert_eq!(enum_value(""), "");
        assert_eq!(load_props(&json!("text, style")), ["text", "style"]);
        assert_eq!(load_props(&json!(["text"])), ["text"]);
        assert_eq!(load_props(&json!({"select": "a,b"})), ["a", "b"]);
        assert_eq!(load_props(&json!({"text": true, "style": false})), ["text"]);
        assert!(is_set_supported("Settings", Some("1.1")) && is_set_supported("textcoercion", None));
        assert!(is_set_supported("WordApi", Some("1.3")) && is_set_supported("WordApi", None));
        assert!(is_set_supported("AddinCommands", Some("1.1")) && is_set_supported("DocumentEvents", None));
        assert!(!is_set_supported("WordApi", Some("1.4")));
        assert!(!is_set_supported("Settings", Some("1.2")) && !is_set_supported("ExcelApi", Some("1.1")));
        assert_eq!(id_string(&json!(3)), Some("3".into()));
    }

    #[test]
    fn a_rejected_batch_invalidates_only_its_optimistic_writes() {
        let at = body();
        let mut c = Ctx::new();
        c.set(&at, "bold", json!(true));
        let (_, pending) = c.take();
        c.set(&at, "bold", json!(false));
        assert!(c.apply(pending, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(false)), "newer write survives");

        let mut c = Ctx::new();
        c.set(&at, "bold", json!(true));
        let (_, pending) = c.take();
        assert!(c.apply(pending, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), None, "rejected write is discarded");

        // Two writes of the same property in one rejected batch restore the batch-entry value.
        let mut c = Ctx::new();
        c.set(&at, "bold", json!(false));
        let (_, pending) = c.take();
        c.apply(pending, &json!({"results": []})).unwrap();
        c.set(&at, "bold", json!(true));
        c.set(&at, "bold", json!(false));
        let (_, pending) = c.take();
        assert!(c.apply(pending, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(false)));

        // Two overlapping rejected batches must return to the confirmed baseline.
        c.set(&at, "bold", json!(true));
        let (_, first) = c.take();
        c.set(&at, "bold", json!(false));
        let (_, second) = c.take();
        assert!(c.apply(first, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert!(c.apply(second, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(false)));
    }

    #[test]
    fn a_timed_out_write_is_the_possible_baseline_for_a_later_rejection() {
        let at = body();
        let mut c = Ctx::new();
        c.keep_items(&at, &json!({"bold": false}).as_object().unwrap().clone(), None, 1);
        c.set(&at, "bold", json!(true));
        let (_, timed_out) = c.take();
        c.fail(timed_out);
        c.set(&at, "bold", json!(false));
        let (_, second) = c.take();
        assert!(c.apply(second, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(true)), "host may have committed the timed-out write");
    }

    #[test]
    fn rejecting_newer_write_restores_older_pending_write_overlay() {
        let at = body();
        let mut c = Ctx::new();
        c.set(&at, "bold", json!(false));
        let (_, loaded) = c.take();
        c.apply(loaded, &json!({"results": []})).unwrap();
        c.set(&at, "bold", json!(true));
        let (_, older) = c.take();
        c.set(&at, "bold", json!(false));
        let (_, newer) = c.take();
        assert!(c.apply(newer, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(true)), "older pending write remains visible");
        c.apply(older, &json!({"results": []})).unwrap();
        assert_eq!(c.get(&at, "bold"), Some(&json!(true)), "older write success keeps its value");
    }

    #[test]
    fn rejecting_older_write_after_newer_rejection_restores_loaded_baseline() {
        let at = body();
        let mut c = Ctx::new();
        c.set(&at, "bold", json!(false));
        let (_, loaded) = c.take();
        c.apply(loaded, &json!({"results": []})).unwrap();
        c.set(&at, "bold", json!(true));
        let (_, older) = c.take();
        c.set(&at, "bold", json!(false));
        let (_, newer) = c.take();
        assert!(c.apply(newer, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(true)));
        assert!(c.apply(older, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(false)), "both writes failed, getter returns loaded baseline");
    }

    #[test]
    fn rejecting_new_write_restores_confirmed_value_over_older_pending_write() {
        let at = body();
        let mut c = Ctx::new();
        c.set(&at, "bold", json!(false));
        let (_, loaded) = c.take();
        c.apply(loaded, &json!({"results": []})).unwrap();
        c.set(&at, "bold", json!(false)); // A: stays unanswered
        let (_, _older) = c.take();
        c.set(&at, "bold", json!(true)); // B: confirmed
        let (_, middle) = c.take();
        c.apply(middle, &json!({"results": []})).unwrap();
        c.set(&at, "bold", json!(false)); // C: rejects
        let (_, newer) = c.take();
        assert!(c.apply(newer, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(true)), "confirmed B wins over older unanswered A");
    }

    #[test]
    fn delayed_timeout_does_not_replace_newer_confirmed_baseline() {
        let at = body();
        let mut c = Ctx::new();
        c.set(&at, "bold", json!(true));
        let (_, first) = c.take();
        c.set(&at, "bold", json!(false));
        let (_, second) = c.take();
        c.apply(second, &json!({"results": []})).unwrap();
        c.fail(first);
        c.set(&at, "bold", json!(true));
        let (_, third) = c.take();
        assert!(c.apply(third, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(false)), "newer confirmed value stays");
    }

    #[test]
    fn a_load_reply_keeps_its_confirmed_baseline_when_a_pending_set_rejects() {
        let at = body();
        let mut c = Ctx::new();
        c.set(&at, "bold", json!(true));
        let (_, pending) = c.take();
        c.keep_items(&at, &json!({"bold": false}).as_object().unwrap().clone(), None, 0);
        assert_eq!(c.get(&at, "bold"), Some(&json!(true)), "optimistic write remains visible");
        assert!(c.apply(pending, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(false)), "confirmed load value restored");
    }

    #[test]
    fn host_loaded_baseline_survives_confirmation_at_equal_stamp() {
        let at = body();
        let mut c = Ctx::new();
        c.set(&at, "highlightColor", json!(""));
        let (_, pending) = c.take();
        c.keep_items(&at, &json!({"highlightColor": null}).as_object().unwrap().clone(), None, 1);
        assert!(c.apply(pending, &json!({"results": []})).is_ok());
        c.set(&at, "highlightColor", json!("#ffff00"));
        let (_, next) = c.take();
        assert!(c.apply(next, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "highlightColor"), Some(&json!(null)), "loaded baseline null survives equal-stamp confirmation");
    }

    #[test]
    fn an_earlier_successful_write_is_the_rollback_baseline_for_a_later_rejection() {
        let at = body();
        let mut c = Ctx::new();
        c.keep_items(&at, &json!({"bold": false}).as_object().unwrap().clone(), None, 0);
        c.set(&at, "bold", json!(true));
        let (_, first) = c.take();
        c.set(&at, "bold", json!(false));
        let (_, second) = c.take();
        c.apply(first, &json!({"results": []})).unwrap();
        assert!(c.apply(second, &json!({"error": {"code": "ItemNotFound"}})).is_err());
        assert_eq!(c.get(&at, "bold"), Some(&json!(true)), "the confirmed first write survives");
    }
}
