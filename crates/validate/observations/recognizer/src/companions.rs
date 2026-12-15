//! Hash-manifest admission for fn_spans snapshot companions (#10829).
//!
//! A companion file is never parsed or interpreted here. It is admitted only
//! when the edge that reaches it is pinned for one manifest tree and every
//! file in that tree's closure from the request's edges is present with the
//! pinned sha256. Anything else leaves the result incomplete.

use crate::{Check, SourceHash, sha256};
use serde_json::{Map, Value};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::OnceLock,
};

const MANIFEST: &str = include_str!("../span-companions.manifest");

#[derive(Default)]
pub(crate) struct Tree {
    // The library root this tree was measured from. A request directed at a
    // companion is admitted only when the snapshot's root matches it too.
    root: Option<(String, SourceHash)>,
    files: HashMap<String, SourceHash>,
    // (parent, included) -> children, as measured from the traversal.
    edges: HashMap<(String, bool), Vec<String>>,
}

pub(crate) struct Manifest {
    trees: Vec<Tree>,
}

fn parse_hash(text: &str) -> Option<SourceHash> {
    if text.len() != 64 || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut hash = [0; 32];
    for (byte, pair) in hash.iter_mut().zip(text.as_bytes().chunks(2)) {
        *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(hash)
}

impl Manifest {
    pub(crate) fn parse(text: &str) -> Check<Self> {
        let mut trees: Vec<(String, Tree)> = Vec::new();
        for (number, line) in text.lines().enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let bad = || format!("span companion manifest line {}: {line:?}", number + 1);
            let fields: Vec<&str> = line.split_ascii_whitespace().collect();
            if let ["tree", name] = fields.as_slice() {
                if trees.iter().any(|(existing, _)| existing == name) {
                    return Err(bad());
                }
                trees.push(((*name).to_owned(), Tree::default()));
                continue;
            }
            let Some((_, tree)) = trees.last_mut() else { return Err(bad()) };
            match fields.as_slice() {
                ["file", hash, path] => {
                    let hash = parse_hash(hash).ok_or_else(bad)?;
                    if tree.files.insert((*path).to_owned(), hash).is_some() {
                        return Err(bad());
                    }
                }
                ["root", hash, path] => {
                    let hash = parse_hash(hash).ok_or_else(bad)?;
                    if tree.root.replace(((*path).to_owned(), hash)).is_some() {
                        return Err(bad());
                    }
                }
                ["edge", parent, kind @ ("mod" | "include"), child] => {
                    tree.edges.entry(((*parent).to_owned(), *kind == "include")).or_default().push((*child).to_owned());
                }
                _ => return Err(bad()),
            }
        }
        for (name, tree) in &trees {
            if tree.edges.values().flatten().any(|child| !tree.files.contains_key(child)) {
                return Err(format!("span companion manifest tree {name} has an edge to an unlisted file"));
            }
        }
        Ok(Self { trees: trees.into_iter().map(|(_, tree)| tree).collect() })
    }

    // `root` is the requested file. `root_text` is Some for a request directed
    // at a file other than the library root: that file is itself a companion
    // and must be pinned too, and the snapshot's library root must match the
    // tree's pinned root, so a child cannot claim a tree whose parent it
    // does not have. `reached` lists the edges the root followed.
    pub(crate) fn admits(&self, root: &Path, root_text: Option<&str>, reached: &[(PathBuf, bool)], sources: &Map<String, Value>) -> bool {
        let Some(root) = root.to_str() else { return false };
        let Some(reached) = reached.iter().map(|(path, included)| Some((path.to_str()?, *included))).collect::<Option<Vec<_>>>() else {
            return false;
        };
        // Each supplied file is hashed at most once per request.
        let mut hashes: HashMap<String, SourceHash> = HashMap::new();
        let mut hash_of = |path: &str| -> Option<SourceHash> {
            let text = sources.get(path)?.as_str()?;
            Some(*hashes.entry(path.to_owned()).or_insert_with(|| sha256(text.as_bytes())))
        };
        let root_hash = root_text.map(|text| sha256(text.as_bytes()));
        self.trees.iter().any(|tree| {
            if let Some(hash) = root_hash {
                if tree.files.get(root) != Some(&hash) {
                    return false;
                }
                let Some((parent, pinned)) = &tree.root else { return false };
                if hash_of(parent).as_ref() != Some(pinned) {
                    return false;
                }
            }
            let mut pending = Vec::new();
            for (child, included) in &reached {
                if !tree.edges.get(&(root.to_owned(), *included)).is_some_and(|children| children.iter().any(|c| c == child)) {
                    return false;
                }
                pending.push(((*child).to_owned(), *included));
            }
            let mut checked = HashSet::new();
            while let Some((path, included)) = pending.pop() {
                if !checked.insert((path.clone(), included)) {
                    continue;
                }
                if path == root || tree.files.get(&path).is_none_or(|pinned| hash_of(&path).as_ref() != Some(pinned)) {
                    return false;
                }
                for kind in [false, true] {
                    for child in tree.edges.get(&(path.clone(), kind)).into_iter().flatten() {
                        pending.push((child.clone(), kind));
                    }
                }
            }
            true
        })
    }
}

pub(crate) fn manifest() -> Check<&'static Manifest> {
    static PARSED: OnceLock<Check<Manifest>> = OnceLock::new();
    PARSED.get_or_init(|| Manifest::parse(MANIFEST)).as_ref().map_err(Clone::clone)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn hex(text: &str) -> String {
        sha256(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
    }

    fn sources(pairs: &[(&str, &str)]) -> Map<String, Value> {
        pairs.iter().map(|(path, text)| ((*path).to_owned(), json!(text))).collect()
    }

    // Each tree is matched as a unit: a snapshot mixing files pinned only in
    // different trees is not admitted, even though every hash is listed.
    #[test]
    fn trees_do_not_mix_and_closure_drift_refuses() {
        let manifest = Manifest::parse(&format!(
            "tree a\nroot {} src/lib.rs\nfile {} src/x.rs\nfile {} src/y.rs\nedge src/lib.rs mod src/x.rs\nedge src/x.rs mod src/y.rs\n\
             tree b\nroot {} src/lib.rs\nfile {} src/x.rs\nfile {} src/y.rs\nedge src/lib.rs mod src/x.rs\nedge src/x.rs mod src/y.rs\n",
            hex("la"),
            hex("xa"),
            hex("ya"),
            hex("lb"),
            hex("xb"),
            hex("yb"),
        ))
        .unwrap();
        let lib = Path::new("src/lib.rs");
        let edge = [(PathBuf::from("src/x.rs"), false)];
        assert!(manifest.admits(lib, None, &edge, &sources(&[("src/x.rs", "xa"), ("src/y.rs", "ya")])));
        assert!(manifest.admits(lib, None, &edge, &sources(&[("src/x.rs", "xb"), ("src/y.rs", "yb")])));
        assert!(!manifest.admits(lib, None, &edge, &sources(&[("src/x.rs", "xa"), ("src/y.rs", "yb")])));
        assert!(!manifest.admits(lib, None, &edge, &sources(&[("src/x.rs", "xa"), ("src/y.rs", "yA")])));
        assert!(!manifest.admits(lib, None, &edge, &sources(&[("src/x.rs", "xa")])));
        assert!(!manifest.admits(lib, None, &[(PathBuf::from("src/x.rs"), true)], &sources(&[("src/x.rs", "xa"), ("src/y.rs", "ya")])));
        let child = Path::new("src/x.rs");
        let to_y = [(PathBuf::from("src/y.rs"), false)];
        assert!(manifest.admits(child, Some("xa"), &to_y, &sources(&[("src/lib.rs", "la"), ("src/y.rs", "ya")])));
        assert!(!manifest.admits(child, Some("xA"), &to_y, &sources(&[("src/lib.rs", "la"), ("src/y.rs", "ya")])));
        assert!(!manifest.admits(child, Some("xa"), &to_y, &sources(&[("src/lib.rs", "la"), ("src/y.rs", "yb")])));
        // #10829 m-1: the child's tree must also match the snapshot's root.
        for root in [None, Some("lb"), Some("lA")] {
            let mut snapshot = sources(&[("src/y.rs", "ya")]);
            if let Some(root) = root {
                snapshot.insert("src/lib.rs".into(), json!(root));
            }
            assert!(!manifest.admits(child, Some("xa"), &to_y, &snapshot), "{root:?}");
        }
        // A tree without a pinned root admits no child-directed request.
        let rootless = Manifest::parse(&format!("tree a\nfile {} src/x.rs\n", hex("xa"))).unwrap();
        assert!(!rootless.admits(child, Some("xa"), &[], &sources(&[("src/lib.rs", "la")])));
        assert!(rootless.admits(lib, None, &[], &sources(&[])));
    }

    #[test]
    fn shipped_manifest_parses_and_malformed_lines_refuse() {
        assert!(manifest().is_ok_and(|m| m.trees.len() == 2));
        for text in [
            "file 00 src/x.rs\n",
            "tree a\nfile 00 src/x.rs\n",
            "tree a\nedge src/lib.rs mod src/x.rs\n",
            "tree a\nedge src/lib.rs use src/x.rs\n",
            "tree a\ntree a\n",
            "root 00 src/lib.rs\n",
            &format!("tree a\nroot {} src/lib.rs\nroot {} src/lib.rs\n", hex("la"), hex("la")),
        ] {
            assert!(Manifest::parse(text).is_err(), "{text}");
        }
    }
}
