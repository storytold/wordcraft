//! Office add-ins (Office.js) as plugins.
//!
//! An Office add-in is a web app described by an XML manifest (`OfficeApp`, the add-in manifest
//! schema published on learn.microsoft.com). Its task pane is a web page that calls the Office
//! JavaScript API (`Office.*`, `Word.run`). WordCraft reads the manifest into a plugin
//! [`Manifest`](crate::Manifest), so the add-in's ribbon buttons and right-click items are
//! ordinary plugin ones, and its commands open its task pane instead of starting a process.
//! The task pane runs WordCraft's own implementation of the API (never Microsoft's `office.js`),
//! which sends batches of [`Action`]s to the engine (`office.sync`).
//!
//! Only the public manifest schema and API reference are used (clean room).

use std::collections::BTreeMap;

use quick_xml::Reader;
use quick_xml::events::Event;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::{ButtonDecl, ButtonSize, CommandDecl, Manifest, MenuItemDecl, MenuKind, RibbonGroupDecl, RunSpec, UiDecl};

/// The manifest's file name in an add-in folder.
pub const MANIFEST_FILE: &str = "manifest.xml";
const MAX_NODES: usize = 50_000;
const MAX_DEPTH: usize = 64;
/// Longest URL kept from a manifest.
const MAX_URL: usize = 2048;

/// The requirement sets WordCraft's Office.js library (`crates/office-js`) supports, with the
/// highest version of each: an add-in whose `<Requirements>` ask for more is blocked. The
/// library's `isSetSupported` answers from the same table (a test there keeps them equal).
pub const API_SETS: &[(&str, (u64, u64))] =
    &[("Settings", (1, 1)), ("Selection", (1, 1)), ("TextCoercion", (1, 1)), ("DocumentEvents", (1, 1)), ("AddinCommands", (1, 1))];

/// The Common API methods the library implements (`<Requirements><Methods>`).
pub const API_METHODS: &[&str] =
    &["Document.getSelectedDataAsync", "Document.setSelectedDataAsync", "Settings.get", "Settings.set", "Settings.remove", "Settings.saveAsync"];

/// Most requirement sets and methods kept from a manifest.
const MAX_REQUIREMENTS: usize = 200;
/// Most controls kept from one ribbon group or menu in a manifest.
const MAX_CONTROLS: usize = 200;

/// What an Office add-in may do with the document (`<Permissions>`), weakest first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Permission {
    /// Settings and the selection's type only.
    #[default]
    Restricted,
    ReadDocument,
    ReadAllDocument,
    WriteDocument,
    ReadWriteDocument,
}

impl Permission {
    fn parse(s: &str) -> Option<Permission> {
        match s.trim() {
            "Restricted" => Some(Permission::Restricted),
            "ReadDocument" => Some(Permission::ReadDocument),
            "ReadAllDocument" => Some(Permission::ReadAllDocument),
            "WriteDocument" => Some(Permission::WriteDocument),
            "ReadWriteDocument" => Some(Permission::ReadWriteDocument),
            _ => None,
        }
    }
    /// May read cell values, formulas and formats.
    pub fn reads(self) -> bool {
        matches!(self, Permission::ReadDocument | Permission::ReadAllDocument | Permission::ReadWriteDocument)
    }
    /// May change the document.
    pub fn writes(self) -> bool {
        matches!(self, Permission::WriteDocument | Permission::ReadWriteDocument)
    }
}

/// What one of the add-in's commands does.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum OfficeCommand {
    /// Opens a task pane on this page.
    ShowTaskpane {
        url: String,
        /// Buttons naming the same task pane share one pane.
        #[serde(default)]
        taskpane_id: Option<String>,
    },
    /// Calls a function of the add-in's function file (a page without a pane).
    ExecuteFunction {
        function: String,
        url: String,
        /// The control's id in the manifest (`<Control id="…">`), which the function reads as
        /// `event.source.id`; the command id is made from it.
        #[serde(default)]
        control: String,
    },
}

/// What WordCraft keeps of an add-in manifest beyond the plugin manifest.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OfficeInfo {
    /// The manifest's `<Id>` (a GUID).
    pub office_id: String,
    pub permissions: Permission,
    /// The default task pane (`<DefaultSettings><SourceLocation>`).
    pub source_location: String,
    /// Origins the add-in may navigate to besides its own (`<AppDomains>`).
    pub app_domains: Vec<String>,
    /// Requirement sets it asks for: (name, minimum version; `DefaultMinVersion`, else 1.1, when
    /// the set has no `MinVersion`).
    pub requirements: Vec<(String, String)>,
    /// Common API methods it asks for (`<Methods><Method Name="Document.getSelectedDataAsync"/>`).
    #[serde(default)]
    pub methods: Vec<String>,
    pub icon_url: String,
    /// The plugin command id → what it does.
    pub commands: BTreeMap<String, OfficeCommand>,
}

// ---------------------------------------------------------------- a small XML tree

#[derive(Debug, Default)]
struct Node {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Node>,
    text: String,
}

impl Node {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
    }
    fn child(&self, name: &str) -> Option<&Node> {
        self.children.iter().find(|c| c.name == name)
    }
    fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a Node> + 'a {
        self.children.iter().filter(move |c| c.name == name)
    }
    /// `<X DefaultValue="…"/>` or `<X>…</X>`.
    fn value(&self) -> String {
        self.attr("DefaultValue").map(str::to_string).unwrap_or_else(|| self.text.trim().to_string())
    }
    fn child_value(&self, name: &str) -> String {
        self.child(name).map(Node::value).unwrap_or_default()
    }
    /// `xsi:type`, without a prefix.
    fn xsi_type(&self) -> &str {
        let t = self.attr("type").unwrap_or("");
        t.rsplit(':').next().unwrap_or(t)
    }
}

fn local(name: &[u8]) -> String {
    let s = String::from_utf8_lossy(name);
    s.rsplit(':').next().unwrap_or(&s).to_string()
}

fn parse_xml(text: &str) -> Result<Node, String> {
    let mut reader = Reader::from_str(text);
    let mut stack: Vec<Node> = vec![Node::default()];
    let mut count = 0usize;
    loop {
        let event = reader.read_event().map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
        if matches!(event, Event::Start(_) | Event::Empty(_)) {
            count += 1;
            if count > MAX_NODES {
                return Err(format!("{MANIFEST_FILE}: too many elements"));
            }
        }
        match event {
            Event::Start(e) => {
                if stack.len() > MAX_DEPTH {
                    return Err(format!("{MANIFEST_FILE}: nested too deeply"));
                }
                stack.push(element(&e)?);
            }
            Event::Empty(e) => {
                let node = element(&e)?;
                if let Some(top) = stack.last_mut() {
                    top.children.push(node);
                }
            }
            Event::End(_) => {
                let Some(node) = stack.pop() else { break };
                match stack.last_mut() {
                    Some(parent) => parent.children.push(node),
                    None => return Err(format!("{MANIFEST_FILE}: unbalanced elements")),
                }
            }
            Event::Text(t) => {
                let text = t.decode().map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&text);
                }
            }
            Event::CData(c) => {
                // CDATA is literal text: no entity expansion, but it is still a node's value.
                let text = c.decode().map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&text);
                }
            }
            Event::GeneralRef(r) => {
                // `&amp;` and friends, and numeric references. Anything else is refused rather
                // than silently dropped, which would change the text the manifest means.
                if let Some(top) = stack.last_mut() {
                    let name = String::from_utf8_lossy(&r);
                    let ch = match name.as_ref() {
                        "amp" => Some('&'),
                        "lt" => Some('<'),
                        "gt" => Some('>'),
                        "quot" => Some('"'),
                        "apos" => Some('\''),
                        other => numeric_ref(other),
                    };
                    match ch {
                        Some(ch) => top.text.push(ch),
                        None => return Err(format!("{MANIFEST_FILE}: unknown entity `&{name};`")),
                    }
                }
            }
            Event::DocType(_) => return Err(format!("{MANIFEST_FILE}: a DOCTYPE isn't allowed")),
            Event::Eof => break,
            _ => {}
        }
    }
    let root = stack.pop().ok_or_else(|| format!("{MANIFEST_FILE}: empty"))?;
    if !stack.is_empty() {
        return Err(format!("{MANIFEST_FILE}: unclosed elements"));
    }
    root.children
        .into_iter()
        .find(|n| n.name == "OfficeApp")
        .ok_or_else(|| format!("{MANIFEST_FILE}: not an Office add-in manifest (no <OfficeApp>)"))
}

/// A numeric character reference (`#65`, `#x41`).
fn numeric_ref(name: &str) -> Option<char> {
    let digits = name.strip_prefix('#')?;
    let code = match digits.strip_prefix(['x', 'X']) {
        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
        None => digits.parse::<u32>().ok()?,
    };
    char::from_u32(code)
}

fn element(e: &quick_xml::events::BytesStart) -> Result<Node, String> {
    let mut attrs = Vec::new();
    for a in e.attributes() {
        let a = a.map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
        let value = a.normalized_value(quick_xml::XmlVersion::Explicit1_0).map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
        attrs.push((local(a.key.as_ref()), value.into_owned()));
    }
    Ok(Node { name: local(e.name().as_ref()), attrs, ..Default::default() })
}

// ---------------------------------------------------------------- the manifest

/// The app (plugin host id) an Office host name is: `Presentation` is PowerPoint's, `Workbook`
/// Excel's, `Document` Word's.
fn app_of_host(host: &str) -> Option<&'static str> {
    match host {
        "Presentation" => Some("deckcraft"),
        "Workbook" => Some("gridcraft"),
        "Document" => Some("wordcraft"),
        _ => None,
    }
}

/// WordCraft's tab for an Office tab id (`<OfficeTab id="TabReferences">`).
fn tab_of(office_tab: &str) -> String {
    match office_tab {
        "TabHome" => "Home",
        "TabInsert" => "Insert",
        "TabDraw" => "Draw",
        "TabDesign" => "Design",
        "TabPageLayoutWord" | "TabLayout" => "Layout",
        "TabReferences" => "References",
        "TabMailings" => "Mailings",
        "TabReview" => "Review",
        "TabView" => "View",
        "TabDeveloper" => "Developer",
        "TabHelp" => "Help",
        _ => "Add-ins",
    }
    .to_string()
}

fn https_url(s: &str) -> Option<String> {
    let s = s.trim();
    if s.len() > MAX_URL || !s.starts_with("https://") || s.contains(char::is_whitespace) || s.contains('\\') {
        return None;
    }
    if s.get("https://".len()..).is_none_or(|rest| rest.starts_with('/')) {
        return None;
    }
    // Reject malformed percent-escapes even where the parser would pass them through.
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && (i + 2 >= bytes.len() || !bytes[i + 1].is_ascii_hexdigit() || !bytes[i + 2].is_ascii_hexdigit()) {
            return None;
        }
        i += 1;
    }
    let parsed = url::Url::parse(s).ok()?;
    if parsed.scheme() != "https" || parsed.host_str().is_none() || !parsed.username().is_empty() || parsed.password().is_some() {
        return None;
    }
    if parsed.port() == Some(0) {
        return None;
    }
    Some(s.to_string())
}

/// Whether a VersionOverrides' additional requirement sets are supported by this host.
fn override_requirements_ok(vo: &Node) -> bool {
    let Some(sets) = vo.child("Requirements").and_then(|r| r.child("Sets")) else { return true };
    let default_min = sets.attr("DefaultMinVersion").unwrap_or("1.1").trim();
    sets.children("Set").all(|s| {
        let name = s.attr("Name").unwrap_or("").trim();
        let min = s.attr("MinVersion").unwrap_or(default_min).trim();
        let Some((maj, minv)) = min.split_once('.').and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))) else {
            return false;
        };
        API_SETS.iter().any(|(n, (hmaj, hmin))| n.eq_ignore_ascii_case(name) && (maj, minv) <= (*hmaj, *hmin))
    })
}

/// One `<AppDomain>`: an `https` origin, or a domain (`example.com`, `*.example.com`) as Office
/// also allows. Anything else is dropped: it would only widen where the page may go.
fn app_domain(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > MAX_URL || value.contains(char::is_whitespace) || value.contains('\\') {
        return None;
    }
    if value.starts_with("https://") {
        return https_url(value);
    }
    // A bare domain has no scheme and no port; `javascript:`, `data:` and `host:port` stay out.
    if value.contains(':') {
        return None;
    }
    let authority = value.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.strip_prefix("*.").unwrap_or(authority);
    if host.is_empty() || host.starts_with('.') || host.ends_with('.') {
        return None;
    }
    Some(value.to_string())
}

/// The manifest's `<Id>` as a GUID in lower case; `None` when it isn't one. Braces are accepted.
fn guid(text: &str) -> Option<String> {
    let text = text.trim();
    let text = text.strip_prefix('{').and_then(|t| t.strip_suffix('}')).unwrap_or(text);
    let groups: Vec<&str> = text.split('-').collect();
    let lengths = [8, 4, 4, 4, 12];
    (groups.len() == lengths.len()
        && groups.iter().zip(lengths).all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit())))
    .then(|| text.to_ascii_lowercase())
}

/// A command id made from a control id: letters, digits, `.`, `-`, `_`.
fn command_id(control: &str, taken: &BTreeMap<String, OfficeCommand>) -> String {
    let mut id: String = control.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') { c } else { '_' }).take(100).collect();
    if !id.chars().next().is_some_and(|c| c.is_ascii_alphanumeric()) {
        id.insert(0, 'c');
    }
    let base = id.clone();
    let mut n = 2;
    while taken.contains_key(&id) || id == "taskpane" {
        id = format!("{base}_{n}");
        n += 1;
    }
    id
}

/// Short labels are at most 64 characters (a plugin label's limit).
fn label(s: &str) -> String {
    let s = s.trim();
    let s: String = s.chars().take(64).collect();
    if s.is_empty() { "Add-in".into() } else { s }
}

/// The `resid` lookups of `<Resources>`: images, URLs, short and long strings.
struct Resources(BTreeMap<String, String>);

impl Resources {
    fn read(overrides: &Node) -> Resources {
        let mut map = BTreeMap::new();
        if let Some(res) = overrides.child("Resources") {
            for group in &res.children {
                for item in &group.children {
                    if let Some(id) = item.attr("id") {
                        map.insert(id.to_string(), item.value());
                    }
                }
            }
        }
        Resources(map)
    }
    fn get(&self, node: Option<&Node>) -> String {
        node.and_then(|n| n.attr("resid")).and_then(|id| self.0.get(id)).cloned().unwrap_or_default()
    }
}

/// Reads an Office add-in manifest (XML) into a plugin manifest for `host` (`wordcraft`).
pub fn parse_manifest(text: &str, host: &str) -> Result<Manifest, String> {
    if text.len() > crate::MAX_MANIFEST_BYTES as usize {
        return Err(format!("{MANIFEST_FILE}: larger than {} bytes", crate::MAX_MANIFEST_BYTES));
    }
    let app = parse_xml(text)?;
    let office_id = guid(&app.child_value("Id")).ok_or_else(|| format!("{MANIFEST_FILE}: <Id> must be a GUID (8-4-4-4-12 hexadecimal digits)"))?;
    let name = label(&app.child_value("DisplayName"));
    let hosts: Vec<String> =
        app.child("Hosts").map(|h| h.children("Host").filter_map(|n| n.attr("Name")).map(str::to_string).collect()).unwrap_or_default();
    if hosts.is_empty() {
        return Err(format!("{MANIFEST_FILE}: <Hosts> names no host"));
    }
    let apps: Vec<String> = hosts.iter().filter_map(|h| app_of_host(h)).map(str::to_string).collect();
    if !apps.iter().any(|a| a == host) {
        return Err(format!("{MANIFEST_FILE}: {name} is an add-in for {}, not this app", hosts.join(", ")));
    }
    let permissions_text = app.child_value("Permissions");
    let permissions = Permission::parse(&permissions_text)
        .ok_or_else(|| format!("{MANIFEST_FILE}: <Permissions> `{}` is missing or not an Office permission", permissions_text.trim()))?;
    let source_text = app.child("DefaultSettings").map(|d| d.child_value("SourceLocation")).unwrap_or_default();
    let source_location = if source_text.trim().is_empty() {
        String::new()
    } else {
        https_url(&source_text).ok_or_else(|| format!("{MANIFEST_FILE}: <SourceLocation> `{}` is not an https:// URL", source_text.trim()))?
    };
    let set_count = app.child("Requirements").and_then(|r| r.child("Sets")).map_or(0, |s| s.children("Set").count());
    if set_count > MAX_REQUIREMENTS {
        return Err(format!("{MANIFEST_FILE}: too many requirement sets ({set_count}; limit {MAX_REQUIREMENTS})"));
    }
    let method_count = app.child("Requirements").and_then(|r| r.child("Methods")).map_or(0, |m| m.children("Method").count());
    if method_count > MAX_REQUIREMENTS {
        return Err(format!("{MANIFEST_FILE}: too many requirement methods ({method_count}; limit {MAX_REQUIREMENTS})"));
    }
    let mut office = OfficeInfo {
        office_id,
        permissions,
        source_location: source_location.clone(),
        app_domains: app
            .child("AppDomains")
            .map(|d| d.children("AppDomain").filter_map(|n| app_domain(&n.value())).take(100).collect())
            .unwrap_or_default(),
        requirements: {
            let sets = app.child("Requirements").and_then(|r| r.child("Sets"));
            let mut out = Vec::new();
            if let Some(s) = sets {
                let default: String = s.attr("DefaultMinVersion").unwrap_or("1.1").trim().chars().take(64).collect();
                for n in s.children("Set") {
                    let name = n.attr("Name").map(str::trim).unwrap_or("");
                    if name.is_empty() || name.len() > 128 {
                        return Err(format!("{MANIFEST_FILE}: requirement Set has a missing or invalid Name"));
                    }
                    let min = n.attr("MinVersion").unwrap_or(&default).trim().to_string();
                    if min.is_empty() || min.len() > 64 {
                        return Err(format!("{MANIFEST_FILE}: requirement Set `{name}` has an invalid MinVersion"));
                    }
                    if out.len() >= MAX_REQUIREMENTS {
                        return Err(format!("{MANIFEST_FILE}: too many requirement sets (limit {MAX_REQUIREMENTS})"));
                    }
                    out.push((name.to_string(), min));
                }
            }
            out
        },
        methods: {
            let methods = app.child("Requirements").and_then(|r| r.child("Methods"));
            let mut out = Vec::new();
            if let Some(m) = methods {
                for n in m.children("Method") {
                    let name = n.attr("Name").map(str::trim).unwrap_or("");
                    if name.is_empty() || name.len() > 128 {
                        return Err(format!("{MANIFEST_FILE}: requirement Method has a missing or invalid Name"));
                    }
                    if out.len() >= MAX_REQUIREMENTS {
                        return Err(format!("{MANIFEST_FILE}: too many requirement methods (limit {MAX_REQUIREMENTS})"));
                    }
                    out.push(name.to_string());
                }
            }
            out
        },
        icon_url: https_url(&app.child_value("IconUrl")).unwrap_or_default(),
        commands: BTreeMap::new(),
    };
    let mut commands = Vec::new();
    if !source_location.is_empty() {
        office.commands.insert("taskpane".into(), OfficeCommand::ShowTaskpane { url: source_location.clone(), taskpane_id: None });
        commands.push(CommandDecl {
            id: "taskpane".into(),
            label: format!("Show {name}"),
            description: app.child_value("Description"),
            params: String::new(),
        });
    }
    let mut ui = UiDecl::default();
    // Add-in commands: <VersionOverrides><Hosts><Host xsi:type="Document"><DesktopFormFactor>.
    if let Some(vo) = app.child("VersionOverrides").filter(|vo| override_requirements_ok(vo)) {
        let res = Resources::read(vo);
        let form = vo
            .child("Hosts")
            .into_iter()
            .flat_map(|h| h.children("Host"))
            .find(|h| app_of_host(h.xsi_type()) == Some(host))
            .and_then(|h| h.child("DesktopFormFactor"));
        if let Some(form) = form {
            let function_file = match form.child("FunctionFile") {
                Some(node) => https_url(&res.get(Some(node))).ok_or_else(|| "every FunctionFile must be an https URL".to_string())?,
                None => String::new(),
            };
            for point in form.children("ExtensionPoint") {
                let kind = point.xsi_type();
                for container in point.children.iter().filter(|c| matches!(c.name.as_str(), "OfficeTab" | "CustomTab" | "OfficeMenu")) {
                    let tab = match container.name.as_str() {
                        "OfficeTab" => tab_of(container.attr("id").unwrap_or("")),
                        _ => label(&res.get(container.child("Label"))),
                    };
                    for group in container.children("Group") {
                        let group_label = label(&res.get(group.child("Label")));
                        let buttons = controls(group, &res, &function_file, &mut office.commands, &mut commands)?;
                        if !buttons.is_empty() && kind == "PrimaryCommandSurface" {
                            ui.ribbon.push(RibbonGroupDecl { tab: tab.clone(), group: group_label, buttons });
                        }
                    }
                    if kind == "ContextMenu" && container.name == "OfficeMenu" {
                        let menu = match container.attr("id") {
                            Some("ContextMenuText") => Some(MenuKind::Text),
                            _ => None,
                        };
                        for b in controls(container, &res, &function_file, &mut office.commands, &mut commands)? {
                            if let Some(menu) = menu {
                                ui.menus.push(MenuItemDecl { menu, command: b.command, label: b.label, params: Json::Null });
                            }
                        }
                    }
                }
            }
        }
    }
    if office.commands.is_empty() {
        return Err(format!("{MANIFEST_FILE}: {name} has no task pane (no <SourceLocation> or add-in commands with an https:// page)"));
    }
    let manifest = json!({
        "id": format!("office.{}", office.office_id),
        "name": name,
        "version": app.child_value("Version"),
        "description": app.child_value("Description").chars().take(2000).collect::<String>(),
        "author": app.child_value("ProviderName").chars().take(200).collect::<String>(),
        "homepage": https_url(&app.child_value("SupportUrl")).unwrap_or_default(),
        "apps": apps,
        "run": RunSpec::default(),
        "commands": commands,
        "ui": ui,
    });
    let mut m = Manifest::parse_with(&manifest.to_string(), true)?;
    m.office = Some(office);
    Ok(m)
}

/// The buttons in a group or menu (`<Control xsi:type="Button">`, and the items of a
/// `<Control xsi:type="Menu">`), registering their commands.
fn controls(
    parent: &Node,
    res: &Resources,
    function_file: &str,
    office: &mut BTreeMap<String, OfficeCommand>,
    commands: &mut Vec<CommandDecl>,
) -> Result<Vec<ButtonDecl>, String> {
    let mut out = Vec::new();
    let mut items: Vec<&Node> = Vec::new();
    for c in parent.children("Control") {
        if c.xsi_type() == "Menu" {
            items.extend(c.child("Items").into_iter().flat_map(|i| i.children("Item")));
        } else {
            items.push(c);
        }
    }
    if items.len() > MAX_CONTROLS {
        return Err(format!("{MANIFEST_FILE}: too many controls in one group ({}, limit {MAX_CONTROLS})", items.len()));
    }
    for c in items {
        let Some(action) = c.child("Action") else { continue };
        let what = match action.xsi_type() {
            "ShowTaskpane" => match https_url(&res.get(action.child("SourceLocation"))) {
                Some(url) => OfficeCommand::ShowTaskpane { url, taskpane_id: action.child("TaskpaneId").map(Node::value).filter(|v| !v.is_empty()) },
                None => return Err("every command SourceLocation must be an https URL".into()),
            },
            "ExecuteFunction" if !function_file.is_empty() => {
                let function = action.child_value("FunctionName");
                if function.is_empty() {
                    continue;
                }
                OfficeCommand::ExecuteFunction {
                    function,
                    url: function_file.to_string(),
                    control: c.attr("id").unwrap_or_default().chars().take(200).collect(),
                }
            }
            _ => continue,
        };
        let id = command_id(c.attr("id").unwrap_or("command"), office);
        let text = label(&res.get(c.child("Label")));
        // A manifest can point many buttons at one large string: cap the expanded tooltip so
        // the command and button copies stay bounded (the manifest itself is capped at 1 MiB).
        let tip: String = c.child("Supertip").map(|s| res.get(s.child("Description"))).unwrap_or_default().chars().take(2000).collect();
        office.insert(id.clone(), what);
        commands.push(CommandDecl { id: id.clone(), label: text.clone(), description: tip.clone(), params: String::new() });
        out.push(ButtonDecl {
            command: id,
            label: Some(text),
            tooltip: (!tip.is_empty()).then_some(tip),
            icon: Some("script".into()),
            size: ButtonSize::Large,
            params: Json::Null,
        });
    }
    Ok(out)
}

// ---------------------------------------------------------------- the bridge's messages

/// One step from the root object (the document, or the add-in's settings) to another
/// object: a property (`{"p": "body"}`) or a method returning an object
/// (`{"m": "getItem", "a": ["Sheet1"]}`).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Step {
    Prop {
        p: String,
    },
    Method {
        m: String,
        #[serde(default)]
        a: Vec<Json>,
    },
}

/// What the task pane asks of the document in one `context.sync()`, in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "op")]
pub enum Action {
    /// Read properties of an object (`paragraph.load("text,style")`).
    Load {
        path: Vec<Step>,
        #[serde(default)]
        props: Vec<String>,
    },
    /// Set a property (`paragraph.style = "Heading 1"`, `range.font.bold = true`).
    Set { path: Vec<Step>, prop: String, value: Json },
    /// Call a method for its effect (`paragraph.delete()`, `body.insertParagraph("Hi", "End")`), or one whose
    /// result comes back (`paragraphs.getFirst()` is a step instead).
    Call {
        path: Vec<Step>,
        method: String,
        #[serde(default)]
        args: Vec<Json>,
    },
}

/// Most actions one sync may carry.
pub const MAX_ACTIONS: usize = 10_000;
