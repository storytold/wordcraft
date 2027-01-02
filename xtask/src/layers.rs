//! Dependency layering rules (docs/architecture.md, Layers).
//!
//! The rule engine works on a small, metadata-independent model so it can be
//! unit-tested; `from_metadata` builds that model from `cargo metadata`.

use serde_json::Value;

/// Where a workspace crate sits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// Regular layered crate.
    Layer(u8),
    /// A layered crate that only builds natively (it talks to the network with a blocking HTTP
    /// stack): left out of the wasm check, and no wasm-built crate may depend on it.
    Native(u8),
    /// Layer 0, and additionally may depend on no workspace crate at all.
    Standalone,
    /// Test tooling: may depend on anything up to L5 (it sits at L6 for rule
    /// purposes); other crates may use it only as a dev-dependency.
    Testkit,
    /// Binaries and build tooling: exempt from the rules.
    Exempt,
}

impl Class {
    fn layer(self) -> Option<u8> {
        match self {
            Class::Layer(l) | Class::Native(l) => Some(l),
            Class::Standalone => Some(0),
            Class::Testkit => Some(6),
            Class::Exempt => None,
        }
    }
}

/// The layering table. Names are package names without the `wordcraft-`
/// prefix.
pub const TABLE: &[(&str, Class)] = &[
    ("geom", Class::Layer(0)),
    ("control-key", Class::Standalone),
    ("validate", Class::Standalone),
    ("doc", Class::Layer(1)),
    ("fonts", Class::Layer(1)),
    ("layout", Class::Layer(2)),
    ("docx", Class::Layer(2)),
    ("docbin", Class::Layer(2)),
    ("formats", Class::Layer(2)),
    ("render", Class::Layer(3)),
    ("pdf", Class::Layer(3)),
    ("engine", Class::Layer(4)),
    ("mcp", Class::Layer(5)),
    ("assistant", Class::Layer(5)),
    ("fantastico", Class::Native(5)),
    ("zotero", Class::Layer(5)),
    ("ui-egui", Class::Layer(6)),
    ("testkit", Class::Testkit),
    // apps and tooling
    ("wordcraft", Class::Exempt),
    ("cli", Class::Exempt),
    ("web", Class::Exempt),
    ("xtask", Class::Exempt),
];

/// Explicit orderings *within* a layer (earlier may be used by later):
/// in L1 `fonts` may use `doc`, in L2 `formats` uses `docx`, and in L5 the
/// assistant offers the MCP tools to its model, which `fantastico` brings.
pub const INTRA_LAYER_ORDER: &[&[&str]] = &[&["doc", "fonts"], &["docx", "formats"], &["mcp", "assistant", "fantastico"]];

/// Whether a crate of `class` is built for the web (`cargo xtask wasm`).
pub fn built_for_wasm(name: &str, class: Class) -> bool {
    match class {
        Class::Layer(l) => l <= 5 || short_name(name) == "ui-egui",
        Class::Standalone => true,
        Class::Native(_) | Class::Testkit | Class::Exempt => false,
    }
}

fn intra_layer_allowed(from: &str, to: &str) -> bool {
    let (from, to) = (short_name(from), short_name(to));
    INTRA_LAYER_ORDER.iter().any(|chain| match (chain.iter().position(|n| *n == from), chain.iter().position(|n| *n == to)) {
        (Some(f), Some(t)) => t < f,
        _ => false,
    })
}

/// External crates that constitute a UI toolkit / windowing dependency.
/// Entries ending in `*` are prefixes.
/// `craft-ui` depends on `egui`, `craft-ui-test-kit` wraps `egui_kittest`, and
/// `craft-window` and `craft-update` carry `egui` features enabled in this workspace;
/// those crates also arrive through the `craft` umbrella crate's features ([`CRAFT_UI_FEATURES`]),
/// so neither the crate names nor those facade features may be depended on below L6.
pub const UI_CRATES: &[&str] =
    &["egui", "eframe", "winit", "egui_kittest", "rfd", "bevy*", "craft-ui", "craft-ui-test-kit", "craft-window", "craft-update", "craft-dialogs"];

/// Features on the `craft` umbrella crate that pull in `egui` or UI/windowing crates, including
/// facade aliases that transitively enable one of them (e.g. `ui-app` enables `ui`).
/// Derived from the `[features]` table of `craft` at the pinned craft-libs rev.
pub const CRAFT_UI_FEATURES: &[&str] = &[
    "ui",
    "ui-testing",
    "ui-app",
    "ui-cloud",
    "ui-color_fonts",
    "ui-esign",
    "ui-share",
    "ui-snapshot",
    "ui-system_fonts",
    "screen-testing",
    "suite",
    "window",
    "window-appkit",
    "update",
    "update-local-mirror",
    "update-oci_migration",
    "cloud-ui",
    "cloud-ui-cloud",
    "cloud-ui-esign",
    "cloud-ui-share",
    "color-ui",
    "color-ui-drawingml",
    "draw",
    "imaging",
    "keymap-egui",
    "dialogs",
];

/// First layer allowed to use UI crates.
pub const UI_MIN_LAYER: u8 = 6;

pub fn short_name(pkg: &str) -> &str {
    pkg.strip_prefix("wordcraft-").unwrap_or(pkg)
}

pub fn classify(pkg: &str) -> Option<Class> {
    let s = short_name(pkg);
    TABLE.iter().find(|(n, _)| *n == s).map(|(_, c)| *c)
}

fn is_ui_crate(name: &str) -> bool {
    UI_CRATES.iter().any(|p| match p.strip_suffix('*') {
        Some(prefix) => name.starts_with(prefix),
        None => name == *p,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DepKind {
    Normal,
    Dev,
    Build,
}

#[derive(Debug, Clone)]
pub struct Dep {
    pub name: String,
    pub kind: DepKind,
    /// `true` if the dependency is a workspace member.
    pub workspace: bool,
    /// Features enabled on this dependency edge.
    pub features: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Crate {
    pub name: String,
    pub deps: Vec<Dep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Violation {
    Unregistered { krate: String },
    Upward { krate: String, dep: String, from: u8, to: u8, kind: DepKind },
    StandaloneHasWorkspaceDep { krate: String, dep: String },
    TestkitAsNormalDep { krate: String },
    UiBelowL6 { krate: String, dep: String, layer: u8 },
    NativeInWasm { krate: String, dep: String },
}

impl std::fmt::Display for Violation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Violation::Unregistered { krate } => {
                write!(f, "{krate}: unknown workspace crate; register it in xtask/src/layers.rs TABLE (see docs/architecture.md, Layers)")
            }
            Violation::Upward { krate, dep, from, to, kind } => {
                write!(f, "{krate} (L{from}) -> {dep} (L{to}) [{kind:?}]: may only depend on strictly lower layers")
            }
            Violation::StandaloneHasWorkspaceDep { krate, dep } => {
                write!(f, "{krate}: standalone crate must not depend on workspace crate {dep}")
            }
            Violation::TestkitAsNormalDep { krate } => {
                write!(f, "{krate}: wordcraft-testkit may only be a dev-dependency")
            }
            Violation::UiBelowL6 { krate, dep, layer } => {
                write!(f, "{krate} (L{layer}) depends on UI crate `{dep}`; UI toolkits are only allowed in L6+")
            }
            Violation::NativeInWasm { krate, dep } => {
                write!(f, "{krate} is built for the web but depends on native-only crate {dep}")
            }
        }
    }
}

/// Check all rules. Returns violations sorted for stable output.
pub fn check(crates: &[Crate]) -> Vec<Violation> {
    let mut out = Vec::new();
    for c in crates {
        let Some(class) = classify(&c.name) else {
            out.push(Violation::Unregistered { krate: c.name.clone() });
            continue;
        };
        if class == Class::Exempt {
            continue;
        }
        let layer = class.layer().unwrap_or(0);
        for d in &c.deps {
            // Self dev-dependencies (e.g. to enable features in tests) are fine.
            if d.name == c.name {
                continue;
            }
            if layer < UI_MIN_LAYER {
                if is_ui_crate(&d.name) {
                    out.push(Violation::UiBelowL6 { krate: c.name.clone(), dep: d.name.clone(), layer });
                }
                if d.name == "craft" {
                    for feat in d.features.iter().filter(|f| CRAFT_UI_FEATURES.contains(&f.as_str())) {
                        out.push(Violation::UiBelowL6 { krate: c.name.clone(), dep: format!("craft[{feat}]"), layer });
                    }
                }
            }
            if d.workspace {
                if class == Class::Standalone {
                    out.push(Violation::StandaloneHasWorkspaceDep { krate: c.name.clone(), dep: d.name.clone() });
                    continue;
                }
                match classify(&d.name) {
                    Some(Class::Testkit) if d.kind != DepKind::Dev => {
                        out.push(Violation::TestkitAsNormalDep { krate: c.name.clone() });
                    }
                    // Unregistered deps are reported on their own entry; testkit dev deps are allowed.
                    None | Some(Class::Testkit) => {}
                    Some(dc) => {
                        if matches!(dc, Class::Native(_)) && built_for_wasm(&c.name, class) && d.kind != DepKind::Dev {
                            out.push(Violation::NativeInWasm { krate: c.name.clone(), dep: d.name.clone() });
                        }
                        let to = dc.layer().unwrap_or(u8::MAX);
                        if to >= layer && !(to == layer && intra_layer_allowed(&c.name, &d.name)) {
                            out.push(Violation::Upward {
                                krate: c.name.clone(),
                                dep: d.name.clone(),
                                from: layer,
                                to: if to == u8::MAX { 7 } else { to },
                                kind: d.kind,
                            });
                        }
                    }
                }
            }
        }
    }
    out.sort_by_key(ToString::to_string);
    out.dedup();
    out
}

/// Catch new facade features and aliases after a craft-libs repin (#9650). The
/// manifest checks above still give a more specific diagnostic for known features.
pub fn check_craft_trees(crates: &[Crate], tree: impl Fn(&str) -> Result<String, String>) -> Result<Vec<Violation>, String> {
    let mut violations = Vec::new();
    for c in crates {
        let Some(layer) = classify(&c.name).and_then(Class::layer) else { continue };
        if layer >= UI_MIN_LAYER || !c.deps.iter().any(|d| d.name == "craft") {
            continue;
        }
        let resolved = tree(&c.name)?;
        if let Some(ui) = craft_ui_dependency(&resolved).map_err(|e| format!("{}: {e}", c.name))? {
            violations.push(Violation::UiBelowL6 { krate: c.name.clone(), dep: format!("{ui} via craft"), layer });
        }
    }
    Ok(violations)
}

/// Walk only the direct `craft` dependency's subtree. Cargo prints a shared
/// subtree once and marks later references with (*), so index the edges first.
/// Keep version, source and enabled features in the key to distinguish builds.
fn craft_ui_dependency(tree: &str) -> Result<Option<&str>, String> {
    use std::collections::{HashMap, HashSet};

    let mut path = Vec::new();
    let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut pending = Vec::new();
    for line in tree.lines() {
        let (depth, package) = line.split_once(' ').ok_or("cargo tree: missing package")?;
        let depth = depth.parse::<usize>().map_err(|_| "cargo tree: invalid depth")?;
        if depth > path.len() {
            return Err("cargo tree: missing parent".into());
        }
        let package = package.strip_suffix(" (*)").unwrap_or(package);
        path.truncate(depth);
        if let Some(&parent) = path.last() {
            edges.entry(parent).or_default().push(package);
        }
        if depth == 1 && package.starts_with("craft ") {
            pending.push(package);
        }
        path.push(package);
    }
    if pending.is_empty() {
        return Err("cargo tree: missing direct craft dependency".into());
    }
    let mut seen = HashSet::new();
    while let Some(package) = pending.pop() {
        if !seen.insert(package) {
            continue;
        }
        let name = package.split_whitespace().next().ok_or("cargo tree: empty package")?;
        if is_ui_crate(name) {
            return Ok(Some(name));
        }
        if let Some(children) = edges.get(package) {
            pending.extend(children);
        }
    }
    Ok(None)
}

/// Extract `dep/feature` and `dep?/feature` activations from a package's `[features]` map (#9648).
fn feature_table_dep_features(pkg: &Value) -> Vec<(&str, &str)> {
    let mut out = Vec::new();
    for entries in pkg["features"].as_object().into_iter().flat_map(|m| m.values()) {
        for item in entries.as_array().into_iter().flatten().filter_map(Value::as_str) {
            if let Some((raw_dep, feat)) = item.split_once('/') {
                let dep = raw_dep.strip_suffix('?').unwrap_or(raw_dep);
                if !dep.is_empty() && !feat.is_empty() {
                    out.push((dep, feat));
                }
            }
        }
    }
    out
}

/// Build the model from `cargo metadata --format-version 1 --no-deps`.
pub fn from_metadata(meta: &Value) -> Result<Vec<Crate>, String> {
    let pkgs = meta["packages"].as_array().ok_or("metadata: no packages array")?;
    let members: Vec<&str> = pkgs.iter().filter_map(|p| p["name"].as_str()).collect();
    let mut out = Vec::new();
    for p in pkgs {
        let name = p["name"].as_str().ok_or("package without name")?.to_owned();
        let table_features = feature_table_dep_features(p);
        let mut deps = Vec::new();
        for d in p["dependencies"].as_array().into_iter().flatten() {
            let dname = d["name"].as_str().unwrap_or_default().to_owned();
            let dep_key = d["rename"].as_str().unwrap_or(&dname);
            let kind = match d["kind"].as_str() {
                Some("dev") => DepKind::Dev,
                Some("build") => DepKind::Build,
                _ => DepKind::Normal,
            };
            let workspace = members.contains(&dname.as_str()) || d["path"].is_string();
            let mut features: Vec<String> = d["features"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(str::to_owned)).collect();
            for &(target, feat) in &table_features {
                if target == dep_key && !features.iter().any(|existing| existing == feat) {
                    features.push(feat.to_owned());
                }
            }
            deps.push(Dep { name: dname, kind, workspace, features });
        }
        out.push(Crate { name, deps });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

pub fn describe(class: Option<Class>) -> String {
    match class {
        Some(Class::Layer(l)) => format!("L{l}"),
        Some(Class::Native(l)) => format!("L{l} native"),
        Some(Class::Standalone) => "L0 standalone".into(),
        Some(Class::Testkit) => "testkit".into(),
        Some(Class::Exempt) => "exempt".into(),
        None => "UNREGISTERED".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(name: &str, deps: &[(&str, DepKind, bool)]) -> Crate {
        Crate {
            name: name.into(),
            deps: deps.iter().map(|(n, k, w)| Dep { name: (*n).into(), kind: *k, workspace: *w, features: Vec::new() }).collect(),
        }
    }

    fn c_feat(name: &str, dep: &str, features: &[&str]) -> Crate {
        Crate {
            name: name.into(),
            deps: vec![Dep { name: dep.into(), kind: Normal, workspace: false, features: features.iter().map(|f| (*f).into()).collect() }],
        }
    }
    use DepKind::*;

    #[test]
    fn clean_downward_graph_passes() {
        let g = [
            c("wordcraft-geom", &[("kurbo", Normal, false)]),
            c("wordcraft-doc", &[("wordcraft-geom", Normal, true)]),
            c("wordcraft-engine", &[("wordcraft-doc", Normal, true), ("wordcraft-testkit", Dev, true)]),
            c("wordcraft-ui-egui", &[("wordcraft-engine", Normal, true), ("egui", Normal, false)]),
            c("wordcraft-cli", &[("wordcraft-ui-egui", Normal, true)]),
        ];
        assert!(check(&g).is_empty(), "{:?}", check(&g));
    }

    #[test]
    fn upward_dependency_flagged() {
        let v = check(&[c("wordcraft-doc", &[("wordcraft-engine", Normal, true)])]);
        assert!(matches!(v[..], [Violation::Upward { from: 1, to: 4, .. }]));
    }

    #[test]
    fn sideways_dependency_flagged() {
        let v = check(&[c("wordcraft-layout", &[("wordcraft-docx", Normal, true)])]);
        assert!(matches!(v[..], [Violation::Upward { from: 2, to: 2, .. }]));
    }

    #[test]
    fn l0_foundation_chain_allowed_one_way() {
        assert!(check(&[c("wordcraft-doc", &[("wordcraft-geom", Normal, true)])]).is_empty());
        let v = check(&[c("wordcraft-geom", &[("wordcraft-doc", Normal, true)])]);
        assert!(matches!(v[..], [Violation::Upward { from: 0, to: 1, .. }]));
    }

    #[test]
    fn self_dev_dependency_ignored() {
        assert!(check(&[c("wordcraft-doc", &[("wordcraft-doc", Dev, true)])]).is_empty());
    }

    #[test]
    fn upward_dev_dependency_flagged() {
        let v = check(&[c("wordcraft-geom", &[("wordcraft-doc", Dev, true)])]);
        assert!(matches!(v[..], [Violation::Upward { kind: Dev, .. }]));
    }

    #[test]
    fn ui_crates_below_l6_flagged() {
        for dep in [
            "egui",
            "eframe",
            "winit",
            "egui_kittest",
            "rfd",
            "bevy_ecs",
            "bevy",
            "craft-ui",
            "craft-ui-test-kit",
            "craft-window",
            "craft-update",
            "craft-dialogs",
        ] {
            for workspace in [false, true] {
                let v = check(&[c("wordcraft-engine", &[(dep, Normal, workspace)])]);
                assert!(matches!(v[..], [Violation::UiBelowL6 { layer: 4, .. }]), "{dep} (workspace={workspace})");
            }
        }
        assert!(check(&[c("wordcraft-engine", &[("egui_extras_not", Normal, false)])]).is_empty());
        assert!(!check(&[c("wordcraft-mcp", &[("winit", Normal, false)])]).is_empty());
    }

    #[test]
    fn craft_ui_features_below_l6_flagged() {
        for feat in CRAFT_UI_FEATURES {
            let v = check(&[c_feat("wordcraft-mcp", "craft", &["automation", feat])]);
            assert!(
                matches!(&v[..], [Violation::UiBelowL6 { layer: 5, dep, .. }] if dep == &format!("craft[{feat}]")),
                "expected UiBelowL6 for craft[{feat}], got {v:?}"
            );
        }
        let v = check(&[c_feat("wordcraft-mcp", "craft", &["ui-app"])]);
        assert!(matches!(&v[..], [Violation::UiBelowL6 { dep, .. }] if dep == "craft[ui-app]"), "{v:?}");
        assert!(check(&[c_feat("wordcraft-mcp", "craft", &["automation", "control", "settings"])]).is_empty());
        assert!(check(&[c_feat("wordcraft-ui-egui", "craft", &["ui", "window"])]).is_empty());
    }

    #[test]
    fn resolved_craft_features_catch_new_ui_aliases_below_l6() {
        let crates =
            [c_feat("wordcraft-mcp", "craft", &["new-alias"]), c_feat("wordcraft-ui-egui", "craft", &["new-alias"]), c("wordcraft-doc", &[])];
        let violations = check_craft_trees(&crates, |name| {
            assert_eq!(name, "wordcraft-mcp");
            Ok("0 wordcraft-mcp v1 []\n1 common v1 [picker]\n2 rfd v1 []\n1 craft v1 [new-alias]\n2 common v1 [picker] (*)".into())
        })
        .unwrap();
        assert!(matches!(&violations[..], [Violation::UiBelowL6 { layer: 5, dep, .. }] if dep.contains("rfd")));
    }

    #[test]
    fn resolved_craft_features_do_not_inherit_a_siblings_ui() {
        let tree = "0 wordcraft-mcp v1 []\n1 common v1 [picker]\n2 rfd v1 []\n1 craft v1 [control]\n2 common v1 []";
        assert_eq!(craft_ui_dependency(tree).unwrap(), None);
    }

    #[test]
    fn incomplete_craft_tree_cannot_pass_the_layer_check() {
        assert!(craft_ui_dependency("0 wordcraft-mcp v1 []").is_err());
        assert!(craft_ui_dependency("0 wordcraft-mcp v1 []\n1 craft v1 []\n3 egui v1 []").is_err());
    }

    #[test]
    fn unregistered_crate_is_error() {
        let v = check(&[c("wordcraft-mystery", &[])]);
        assert!(matches!(&v[..], [Violation::Unregistered { krate }] if krate == "wordcraft-mystery"));
        let msg = v[0].to_string();
        assert!(msg.contains("register") && msg.contains("docs/architecture.md"), "{msg}");
    }

    #[test]
    fn testkit_only_as_dev_dependency() {
        let v = check(&[c("wordcraft-render", &[("wordcraft-testkit", Normal, true)])]);
        assert!(matches!(v[..], [Violation::TestkitAsNormalDep { .. }]));
        assert!(check(&[c("wordcraft-render", &[("wordcraft-testkit", Dev, true)])]).is_empty());
        // testkit itself may use anything up to L5 but not L6 crates.
        assert!(check(&[c("wordcraft-testkit", &[("wordcraft-engine", Normal, true)])]).is_empty());
        assert!(!check(&[c("wordcraft-testkit", &[("wordcraft-ui-egui", Normal, true)])]).is_empty());
    }

    #[test]
    fn apps_and_xtask_exempt() {
        for app in ["wordcraft", "wordcraft-cli", "wordcraft-web", "xtask"] {
            assert!(check(&[c(app, &[("egui", Normal, false), ("wordcraft-ui-egui", Normal, true)])]).is_empty());
        }
    }

    #[test]
    fn metadata_parsing() {
        let meta: Value = serde_json::from_str(
            r#"{"packages":[
                {"name":"wordcraft-doc","dependencies":[
                    {"name":"wordcraft-geom","kind":null,"path":"/x/crates/geom"},
                    {"name":"serde","kind":null,"features":["derive"]},
                    {"name":"proptest","kind":"dev"}]},
                {"name":"wordcraft-geom","dependencies":[]}
            ]}"#,
        )
        .unwrap();
        let g = from_metadata(&meta).unwrap();
        assert_eq!(g.len(), 2);
        let doc = g.iter().find(|c| c.name == "wordcraft-doc").unwrap();
        assert!(doc.deps[0].workspace && !doc.deps[1].workspace);
        assert_eq!(doc.deps[1].features, vec!["derive"]);
        assert_eq!(doc.deps[2].kind, Dev);
        assert!(check(&g).is_empty());
    }

    #[test]
    fn craft_ui_features_from_package_features_table_flagged() {
        let meta: Value = serde_json::from_str(
            r#"{"packages":[
                {
                    "name": "wordcraft-mcp",
                    "dependencies": [
                        {"name": "craft", "kind": null, "features": ["automation"]},
                        {"name": "craft", "rename": "craft_opt", "kind": null, "optional": true, "features": []}
                    ],
                    "features": {
                        "gui": ["craft/ui"],
                        "weak": ["craft?/window"],
                        "renamed": ["craft_opt/ui-app"],
                        "safe": ["craft/control"]
                    }
                },
                {
                    "name": "wordcraft-engine",
                    "dependencies": [
                        {"name": "craft", "kind": null, "features": []}
                    ],
                    "features": {
                        "safe": ["craft/automation", "craft?/settings"]
                    }
                },
                {
                    "name": "wordcraft-ui-egui",
                    "dependencies": [
                        {"name": "craft", "kind": null, "features": []}
                    ],
                    "features": {
                        "test-ui": ["craft/ui-testing", "craft?/ui"]
                    }
                }
            ]}"#,
        )
        .unwrap();
        let g = from_metadata(&meta).unwrap();
        let v = check(&g);
        let deps: Vec<(&str, &str)> = v
            .iter()
            .filter_map(|item| match item {
                Violation::UiBelowL6 { krate, dep, layer: 5 } => Some((krate.as_str(), dep.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            deps,
            vec![("wordcraft-mcp", "craft[ui-app]"), ("wordcraft-mcp", "craft[ui]"), ("wordcraft-mcp", "craft[window]")],
            "unexpected violations: {v:?}"
        );
        assert_eq!(v.len(), 3, "non-UI features and L6 crates must not be flagged: {v:?}");
    }
}
