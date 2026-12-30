//! Developer › Code: the document's VBA macros, run by a macro add-in (craft-vba). Macros (list,
//! run, edit, create), Visual Basic (the code modules in an editor) and Macro Security. Everything
//! goes through the `developer.*` commands; the add-in owns the language, WordCraft the interface.
//! WordCraft's own recorded command macros stay in View › Macros.
//!
//! The document's own ribbon buttons (Developer › Ribbon Buttons, `developer.*RibbonButton`) run
//! its macros. They show on the tab they name, a built-in one or their own, whether or not a
//! macro add-in is loaded (without one, a click says to install one), and are saved with the
//! document so Word shows them too.

use std::rc::Rc;

use egui::{RichText, Ui};
use serde::Serialize;
use serde_json::{Value, json};
use wordcraft_doc::{Ribbon, RibbonGroup};

use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::pickers::ComboBox;

use crate::WordApp;
use crate::widgets::{big, group_titled, small};

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "form", rename_all = "camelCase")]
pub enum DevDialog {
    Macros(MacrosForm),
    VisualBasic(Editor),
    Security,
    RibbonButtons(ButtonsForm),
}

/// Developer › Ribbon Buttons: the document's buttons, and the form adding one.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ButtonsForm {
    /// The document the form was opened for: its macro, label and tab are that document's, and
    /// Add must not write them into another one (#8297).
    pub document: Option<u64>,
    /// The document's macros, to pick one from.
    pub macros: Vec<String>,
    /// The provider for each entry in `macros` (parallel vector).
    pub macro_plugins: Vec<Option<String>>,
    /// The index of the picked list entry, when one was selected from the list.
    #[serde(skip)]
    pub macro_pick: String,
    pub macro_name: String,
    /// The macro add-in the name belongs to, when the form came from one provider's list.
    pub plugin: Option<String>,
    pub label: String,
    pub tab: String,
    pub group: String,
    pub image: String,
    pub small: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct MacrosForm {
    pub list: Vec<Value>,
    pub selected: usize,
    pub new_name: String,
    pub error: Option<String>,
    /// The document the list was read from; another one gets its own list (#8297).
    #[serde(skip)]
    pub document: Option<u64>,
    /// Remembered (list, selected, error) per document, so revisiting a window restores its form.
    #[serde(skip)]
    pub lists: std::collections::HashMap<u64, (Vec<Value>, usize, Option<String>)>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Editor {
    /// (name, kind, source)
    pub modules: Vec<(String, String, String)>,
    pub current: usize,
    pub text: String,
    pub dirty: bool,
    /// Unsaved text parked by module name while another module is edited: each module keeps its
    /// own draft, so saving one never clears another's (#8297).
    pub parked: Vec<(String, String)>,
    /// Original provider baseline captured when each module draft was parked.
    #[serde(skip)]
    pub parked_baselines: Vec<(String, Option<String>)>,
    /// The document the modules were read from; writing them into another would cross the two.
    pub document: Option<u64>,
    /// The add-in whose modules are open; writes must go back to that provider.
    pub plugin: Option<String>,
    pub error: Option<String>,
    /// Whether `developer.modules` succeeded; insertion would otherwise show a partial list.
    pub loaded: bool,
    pub new_module: String,
    /// Module name and text for which a Reload confirmation was requested.
    #[serde(skip)]
    pub confirm_reload: Option<(String, String)>,
}

impl DevDialog {
    pub fn name(&self) -> &'static str {
        match self {
            DevDialog::Macros(_) => "vbaMacros",
            DevDialog::VisualBasic(_) => "visualBasic",
            DevDialog::Security => "macroSecurity",
            DevDialog::RibbonButtons(_) => "ribbonButtons",
        }
    }
    pub fn title(&self) -> &'static str {
        match self {
            DevDialog::Macros(_) => "Macros",
            DevDialog::VisualBasic(_) => "Visual Basic",
            DevDialog::Security => "Macro Security",
            DevDialog::RibbonButtons(_) => "Ribbon Buttons",
        }
    }
}

/// Whether the Code group shows: an add-in that runs macros is loaded.
pub fn visible() -> bool {
    !wordcraft_plugin::macro_plugins().is_empty()
}

fn language() -> String {
    wordcraft_plugin::macro_plugins().into_iter().next().map(|(_, l)| l).unwrap_or_else(|| "VBA".into())
}

pub fn open(name: &str, app: &mut WordApp) -> Option<DevDialog> {
    match name {
        "vbaMacros" => {
            let mut f = MacrosForm::default();
            match app.session.run("developer.macros", &json!({})) {
                Ok(r) => f.list = r.get("macros").and_then(Value::as_array).cloned().unwrap_or_default(),
                Err(e) => f.error = Some(e.to_string()),
            }
            f.document = Some(app.session.document_id());
            Some(DevDialog::Macros(f))
        }
        "visualBasic" => Some(DevDialog::VisualBasic(editor(app, None))),
        "macroSecurity" => Some(DevDialog::Security),
        "ribbonButtons" => Some(buttons_dialog(app, None, None)),
        _ => None,
    }
}

/// Developer › Ribbon Buttons, with `macro_name` filled in (the first macro when `None`).
pub fn buttons_dialog(app: &mut WordApp, macro_name: Option<&str>, plugin: Option<&str>) -> DevDialog {
    let mut f = ButtonsForm {
        document: Some(app.session.document_id()),
        plugin: plugin.map(str::to_string),
        tab: "Macros".into(),
        group: "Macros".into(),
        image: "MacroPlay".into(),
        ..Default::default()
    };
    if visible()
        && let Ok(r) = app.session.run("developer.macros", &json!({}))
    {
        let list = r.get("macros").and_then(Value::as_array).into_iter().flatten().take(1000);
        for m in list {
            if let Some(name) = m.get("name").and_then(Value::as_str) {
                f.macros.push(name.to_string());
                f.macro_plugins.push(m.get("plugin").and_then(Value::as_str).map(str::to_string));
            }
        }
    }
    f.macro_name = macro_name.map(str::to_string).or_else(|| f.macros.first().cloned()).unwrap_or_default();
    if let Some(i) = f.macros.iter().position(|n| n == &f.macro_name)
        && f.plugin.is_none()
    {
        f.macro_pick = i.to_string();
        f.plugin = f.macro_plugins.get(i).cloned().flatten();
    }
    if let Some(p) = plugin {
        f.plugin = Some(p.to_string());
    }
    DevDialog::RibbonButtons(f)
}

/// The document's ribbon tabs (WordCraft tab name, groups) and whether WordCraft may change them.
fn book(app: &WordApp) -> (Vec<(String, Vec<RibbonGroup>)>, bool) {
    thread_local! {
        // A richer ribbon kept from the file, parsed once: (the document, its bytes' address and
        // length, buttons). The document id keeps a freed document's bytes from hitting the cache
        // when another allocation lands at the same address and length.
        static KEPT: std::cell::RefCell<Option<((u64, usize, usize), Rc<Ribbon>)>> = const { std::cell::RefCell::new(None) };
    }
    let doc = &app.session.doc;
    let (r, editable): (Rc<Ribbon>, bool) = match wordcraft_docx::custom_ui::kept_part(doc) {
        Some(data) => {
            let key = (app.session.document_id(), data.as_ptr() as usize, data.len());
            let r = KEPT.with_borrow_mut(|k| match k {
                Some((at, r)) if *at == key => r.clone(),
                _ => {
                    let r = Rc::new(wordcraft_docx::custom_ui::parse_buttons(data));
                    *k = Some((key, r.clone()));
                    r
                }
            });
            (r, false)
        }
        None => match &doc.ribbon {
            Some(r) if !r.is_empty() => (Rc::new(r.clone()), true),
            _ => return (Vec::new(), true),
        },
    };
    let mut tabs: Vec<(String, Vec<RibbonGroup>)> = Vec::new();
    for t in &r.tabs {
        let name = wordcraft_engine::cmd::developer_vba::tab_name(t);
        match tabs.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&name)) {
            Some((_, groups)) => groups.extend(t.groups.iter().cloned()),
            None => tabs.push((name, t.groups.clone())),
        }
    }
    (tabs, editable)
}

/// The tabs the document's buttons sit on (the tab row adds those it doesn't have).
pub fn book_tabs(app: &WordApp) -> Vec<String> {
    book(app).0.into_iter().filter(|(_, g)| !g.is_empty()).map(|(n, _)| n).collect()
}

/// The document's ribbon groups for `tab`, in tab order.
pub fn book_groups(app: &WordApp, tab: &str) -> Vec<wordcraft_doc::RibbonGroup> {
    book(app).0.into_iter().filter(|(n, _)| n.eq_ignore_ascii_case(tab)).flat_map(|(_, g)| g).collect()
}

/// Whether the document has buttons on `tab`.
pub fn has_book_groups(app: &WordApp, tab: &str) -> bool {
    book(app).0.iter().any(|(n, g)| n.eq_ignore_ascii_case(tab) && !g.is_empty())
}

/// The picture names offered for a button (Office's `imageMso` names, kept for Word) and the
/// icon WordCraft draws for each.
const PICTURES: &[(&str, &str)] = &[
    ("MacroPlay", "macros"),
    ("HappyFace", "check"),
    ("FileSave", "save"),
    ("FilePrint", "print"),
    ("Copy", "copy"),
    ("Paste", "paste"),
    ("Cut", "cut"),
    ("Undo", "undo"),
    ("Redo", "redo"),
];

pub(crate) fn picture(name: Option<&str>) -> &'static str {
    name.and_then(|n| PICTURES.iter().find(|(k, _)| k.eq_ignore_ascii_case(n))).map(|(_, i)| *i).unwrap_or("macros")
}

/// The button's name for screen readers (and tests), and its tip on hover.
fn described(resp: egui::Response, label: &str, tip: &str) {
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    resp.on_hover_text(tip);
}

/// Draws the document's groups on `tab`, after the tab's own; small buttons stack three high.
pub fn book_ribbon_groups(app: &mut WordApp, ui: &mut Ui, tab: &str) {
    let (tabs, _) = book(app);
    let groups: Vec<RibbonGroup> = tabs.into_iter().filter(|(n, _)| n.eq_ignore_ascii_case(tab)).flat_map(|(_, g)| g).collect();
    for (i, g) in groups.iter().enumerate() {
        let title = if g.label.trim().is_empty() { g.id.clone() } else { g.label.clone() };
        group_titled(ui, &format!("document:{i}:{}", g.id), &title, None, app, |ui, app| {
            let tip = |b: &wordcraft_doc::RibbonButton| {
                b.screentip.clone().unwrap_or_else(|| crate::i18n::fmt(tl!("Runs the macro {macro}"), &[("macro", &b.on_action)]))
            };
            let mut k = 0;
            while let Some(b) = g.buttons.get(k) {
                if b.large {
                    let resp = big(ui, app, picture(b.image.as_deref()), &b.label, "developer.pressRibbonButton", json!({"id": b.id}), false);
                    described(resp, &b.label, &tip(b));
                    k += 1;
                    continue;
                }
                let column: Vec<_> = g.buttons.iter().skip(k).take_while(|b| !b.large).take(3).collect();
                k += column.len().max(1);
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(1.0, 0.0);
                    for b in column {
                        let resp = small(
                            ui,
                            app,
                            picture(b.image.as_deref()),
                            Some(&b.label),
                            &b.label,
                            crate::widgets::ButtonAction::new("developer.pressRibbonButton", json!({"id": b.id}), false),
                        );
                        described(resp, &b.label, &tip(b));
                    }
                });
            }
        });
    }
}

fn editor(app: &mut WordApp, module: Option<&str>) -> Editor {
    editor_of(app, module, None)
}

/// The Visual Basic editor over `plugin`'s modules with `module` selected (`None`: the default
/// macro add-in's modules).
fn editor_of(app: &mut WordApp, module: Option<&str>, plugin: Option<&str>) -> Editor {
    let mut e = Editor::default();
    let params = plugin.map_or_else(|| json!({}), |p| json!({"plugin": p}));
    match app.session.run("developer.modules", &params) {
        Ok(r) => {
            let entries = match r.get("modules").and_then(Value::as_array) {
                Some(a) => a.clone(),
                None => {
                    e.error = Some("the provider returned a malformed module list".into());
                    Vec::new()
                }
            };
            let mut modules = Vec::with_capacity(entries.len());
            let mut bad = r.get("modules").and_then(Value::as_array).is_none().then(|| "the provider returned a malformed module list".to_string());
            for m in entries {
                match (m.get("name").and_then(Value::as_str), m.get("kind").and_then(Value::as_str), m.get("source").and_then(Value::as_str)) {
                    (Some(name), Some(kind), Some(source)) => modules.push((name.to_string(), kind.to_string(), source.to_string())),
                    _ => {
                        bad = Some("a module entry is missing a string name, kind or source".to_string());
                        break;
                    }
                }
            }
            if let Some(bad) = bad {
                e.error = Some(bad);
            } else {
                e.modules = modules;
                e.plugin = r.get("plugin").and_then(Value::as_str).map(str::to_string).or_else(|| plugin.map(str::to_string));
                e.loaded = true;
            }
        }
        Err(err) => e.error = Some(err.to_string()),
    }
    if let Some(m) = module {
        e.current = e.modules.iter().position(|(n, _, _)| n == m).unwrap_or(0);
    }
    e.text = e.modules.get(e.current).map(|(_, _, s)| s.clone()).unwrap_or_default();
    e.document = Some(app.session.document_id());
    e
}

/// Unsaved module drafts carried by an editor: new module name and source.
pub(crate) fn dirty_sources(e: &Editor) -> Vec<(Option<String>, String, String)> {
    let current = e.dirty.then(|| e.modules.get(e.current).map(|(name, _, _)| name.clone())).flatten();
    let mut out = Vec::new();
    if let Some(name) = &current {
        out.push((e.plugin.clone(), name.clone(), e.text.clone()));
    }
    for (name, source) in &e.parked {
        if current.as_deref() != Some(name.as_str()) {
            out.push((e.plugin.clone(), name.clone(), source.clone()));
        }
    }
    out
}

fn current_modules(app: &mut WordApp, e: &Editor) -> Result<Vec<(String, String, String)>, String> {
    let mut read = json!({});
    if let Some(plugin) = &e.plugin {
        read["plugin"] = json!(plugin);
    }
    let r = app.session.run("developer.modules", &read).map_err(|err| err.to_string())?;
    let entries = r.get("modules").and_then(Value::as_array).ok_or_else(|| "the provider returned a malformed module list".to_string())?;
    let mut out = Vec::with_capacity(entries.len());
    for m in entries {
        match (m.get("name").and_then(Value::as_str), m.get("kind").and_then(Value::as_str), m.get("source").and_then(Value::as_str)) {
            (Some(n), Some(k), Some(src)) => out.push((n.to_string(), k.to_string(), src.to_string())),
            _ => return Err("the provider returned a malformed module entry".into()),
        }
    }
    Ok(out)
}

fn park_draft(e: &mut Editor, name: String, source: String) {
    let baseline = e.modules.iter().find(|(n, _, _)| *n == name).map(|(_, _, s)| s.clone());
    e.parked.retain(|(n, _)| *n != name);
    e.parked.push((name.clone(), source));
    if !e.parked_baselines.iter().any(|(n, _)| *n == name) {
        e.parked_baselines.push((name, baseline));
    }
}

fn check_baseline_decision(
    current: Option<&str>,
    baseline: Option<String>,
    has_parked_draft: bool,
    source: &str,
    allow_recreate: bool,
) -> Result<(), String> {
    if current.is_none() && has_parked_draft {
        return if allow_recreate {
            Ok(())
        } else {
            Err("removed outside this editor; select its parked draft and choose Save to recreate it".into())
        };
    }
    if baseline.is_none() && current.is_none() {
        return Err("removed outside this editor; its draft is preserved until the module returns".into());
    }
    if current != baseline.as_deref() && current != Some(source) {
        return Err("changed outside this editor; reopen or reload it before saving".into());
    }
    Ok(())
}

fn check_module_baseline(app: &mut WordApp, e: &Editor, name: &str, source: &str, allow_recreate: bool) -> Result<(), String> {
    let current = current_modules(app, e)?.into_iter().find(|(n, _, _)| n == name).map(|(_, _, s)| s);
    let has_parked = e.parked_baselines.iter().any(|(n, _)| n == name);
    let baseline = e
        .parked_baselines
        .iter()
        .find(|(n, _)| n == name)
        .and_then(|(_, b)| b.clone())
        .or_else(|| e.modules.iter().find(|(n, _, _)| n == name).map(|(_, _, s)| s.clone()));
    check_baseline_decision(current.as_deref(), baseline, has_parked, source, allow_recreate).map_err(|err| format!("module {name} {err}"))
}

fn module_removed_while_parked(app: &mut WordApp, e: &Editor, name: &str) -> Result<bool, String> {
    let current = current_modules(app, e)?.into_iter().any(|(n, _, _)| n == name);
    Ok(!current && e.parked_baselines.iter().any(|(n, _)| n == name))
}

fn save_module(app: &mut WordApp, e: &mut Editor, name: String, source: String) -> Result<(), String> {
    check_module_baseline(app, e, &name, &source, false)?;
    let mut params = json!({"name": name, "source": source});
    if let Some(plugin) = &e.plugin {
        params["plugin"] = json!(plugin);
    }
    app.run("developer.saveModule", params).map(|_| ()).map_err(|err| err.to_string())?;
    if let Some(m) = e.modules.iter_mut().find(|m| m.0 == name) {
        m.2 = source;
    }
    Ok(())
}

/// Commits the open Visual Basic editor's current and parked drafts before a document save.
pub(crate) fn save_drafts(app: &mut WordApp) -> Result<(), String> {
    let Some(dialog) = app.dialog.take() else { return Ok(()) };
    let doc = app.session.document_id();
    if let crate::office_dialog::OfficeDialog::Developer(DevDialog::VisualBasic(mut e)) = dialog {
        let result = (|| -> Result<(), String> {
            if e.document != Some(doc) {
                return Err("this Visual Basic editor belongs to another document: open that document to save its drafts".into());
            }
            let mut committed = false;
            let mut skipped = Vec::new();
            if e.dirty
                && let Some(m) = e.modules.get(e.current).cloned()
            {
                if module_removed_while_parked(app, &e, &m.0)? {
                    // A reload can move a parked draft into the selected editor; its module is
                    // still gone outside, so this Save did not commit it (#8297).
                    skipped.push(m.0);
                } else {
                    let text = e.text.clone();
                    save_module(app, &mut e, m.0.clone(), text)?;
                    e.parked.retain(|(name, _)| name != &m.0);
                    e.parked_baselines.retain(|(name, _)| name != &m.0);
                    e.dirty = false;
                    committed = true;
                }
            }
            let mut rest = std::mem::take(&mut e.parked);
            let mut index = 0;
            let mut failure = None;
            while index < rest.len() {
                let (name, source) = rest[index].clone();
                match module_removed_while_parked(app, &e, &name) {
                    Ok(true) => {
                        // Keep the parked draft (never recreate a removed module implicitly), but
                        // the Save did not commit it: report an incomplete commit, not success.
                        skipped.push(name);
                        index += 1;
                        continue;
                    }
                    Ok(false) => {}
                    Err(err) => {
                        failure = Some(err);
                        break;
                    }
                }
                match save_module(app, &mut e, name.clone(), source) {
                    Ok(()) => {
                        rest.remove(index);
                        e.parked_baselines.retain(|(n, _)| n != &name);
                        committed = true;
                    }
                    Err(err) => {
                        failure = Some(err);
                        break;
                    }
                }
            }
            e.parked = rest;
            if let Some(err) = failure {
                return Err(err);
            }
            if !skipped.is_empty() {
                let what = if skipped.len() == 1 { format!("module {}", skipped[0]) } else { format!("modules {}", skipped.join(", ")) };
                return Err(format!(
                    "{what} was removed outside this editor: its draft was kept and not saved; select the draft and choose Save to recreate the module"
                ));
            }
            if committed {
                e.error = None;
            }
            Ok(())
        })();
        app.dialog = Some(crate::office_dialog::OfficeDialog::Developer(DevDialog::VisualBasic(e)));
        result?;
    } else {
        app.dialog = Some(dialog);
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::office_dialog::OfficeDialog;

    /// A parked draft whose module was removed outside the editor is kept (never recreated
    /// implicitly), and the Save is reported as an incomplete commit instead of Ok.
    #[test]
    fn a_removed_modules_parked_draft_makes_save_an_incomplete_commit() {
        const PLUGIN: &str = "org.wordcraft.test-vba-save-drafts";
        let dir = std::env::temp_dir().join(format!("wordcraft-vba-save-drafts-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                wordcraft_plugin::unload(PLUGIN);
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(dir.clone());
        let script = dir.join("serve.sh");
        std::fs::write(
            &script,
            r#"#!/bin/sh
mods="$1"
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/^{"id":\([0-9][0-9]*\),.*/\1/p')
  [ -z "$id" ] && continue
  case "$line" in
    *macros/modules*) printf '{"jsonrpc":"2.0","id":%s,"result":{"modules":%s}}\n' "$id" "$(cat "$mods")" ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"result":{}}\n' "$id" ;;
  esac
done
"#,
        )
        .unwrap();
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let modules = dir.join("modules.json");
        std::fs::write(&modules, r#"[{"name":"Keep","kind":"module","source":"kept old source"}]"#).unwrap();
        let manifest = json!({
            "id": PLUGIN, "name": "VBA save drafts test", "apps": ["wordcraft"], "macros": {"language": "VBA"},
            "run": {"command": script, "args": [modules]}
        });
        std::fs::write(dir.join("plugin.json"), manifest.to_string()).unwrap();
        wordcraft_plugin::load(&dir).unwrap();
        let mut app = crate::WordApp::new(wordcraft_engine::Session::new(wordcraft_doc::Document::from_text("Body")), crate::Services::default());
        let doc = app.session.document_id();
        app.dialog = Some(OfficeDialog::Developer(DevDialog::VisualBasic(Editor {
            modules: vec![("Keep".into(), "module".into(), "kept old source".into()), ("Gone".into(), "module".into(), "gone old source".into())],
            current: 0,
            parked: vec![("Keep".into(), "keep new source".into()), ("Gone".into(), "gone new source".into())],
            parked_baselines: vec![("Keep".into(), Some("kept old source".into())), ("Gone".into(), Some("gone old source".into()))],
            document: Some(doc),
            plugin: Some(PLUGIN.into()),
            error: Some("earlier failure".into()),
            ..Default::default()
        })));
        let err = save_drafts(&mut app).unwrap_err();
        assert!(err.contains("Gone"), "{err}");
        let Some(OfficeDialog::Developer(DevDialog::VisualBasic(e))) = &app.dialog else { panic!("the editor stays open") };
        assert_eq!(e.parked, vec![("Gone".to_string(), "gone new source".to_string())], "Keep committed, Gone kept");
        assert_eq!(e.error.as_deref(), Some("earlier failure"), "an incomplete commit does not clear the editor's error");
        // A reload moved a parked draft into the selected editor (only its baseline remains in
        // parked_baselines); removed outside, it must still make the Save an incomplete commit.
        app.dialog = Some(OfficeDialog::Developer(DevDialog::VisualBasic(Editor {
            modules: vec![("Gone".into(), "module".into(), "gone old source".into())],
            current: 0,
            dirty: true,
            text: "gone new source".into(),
            parked_baselines: vec![("Gone".into(), Some("gone old source".into()))],
            document: Some(doc),
            plugin: Some(PLUGIN.into()),
            ..Default::default()
        })));
        let err = save_drafts(&mut app).unwrap_err();
        assert!(err.contains("Gone"), "{err}");
        let Some(OfficeDialog::Developer(DevDialog::VisualBasic(e))) = &app.dialog else { panic!("the editor stays open") };
        assert!(e.dirty, "the removed module's selected draft stays unsaved");
    }
}

/// Draws the dialog; true when it closes.
pub fn body(app: &mut WordApp, ui: &mut Ui, d: &mut DevDialog) -> bool {
    match d {
        DevDialog::Macros(f) => {
            let (close, edit, to_ribbon) = macros(app, ui, f);
            if let Some((module, plugin)) = edit {
                *d = DevDialog::VisualBasic(editor_of(app, Some(&module), plugin.as_deref()));
                return false;
            }
            if let Some((name, plugin)) = to_ribbon {
                *d = buttons_dialog(app, Some(&name), plugin.as_deref());
                return false;
            }
            close
        }
        DevDialog::VisualBasic(e) => visual_basic(app, ui, e),
        DevDialog::Security => security(app, ui),
        DevDialog::RibbonButtons(f) => buttons(app, ui, f),
    }
}

/// The built-in tabs a button may go on, besides a tab of the document's own.
const BUTTON_TABS: &[&str] = &["Macros", "Home", "Insert", "Design", "Layout", "References", "Mailings", "Review", "View", "Developer"];

/// Developer › Ribbon Buttons: the document's buttons (Remove) and a form adding one. True when it closes.
fn buttons(app: &mut WordApp, ui: &mut Ui, f: &mut ButtonsForm) -> bool {
    let mut close = false;
    let (tabs, editable) = book(app);
    let mut remove = None;
    ui.set_min_width(480.0);
    ui.weak(tl!("Buttons that run this document's macros. They are saved with the document, and Word shows them too."));
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_width(460.0);
        egui::ScrollArea::vertical().max_height(160.0).show(ui, |ui| {
            if tabs.iter().all(|(_, g)| g.iter().all(|g| g.buttons.is_empty())) {
                ui.weak(tl!("No buttons yet."));
            }
            for (tab, groups) in &tabs {
                for g in groups {
                    for b in &g.buttons {
                        ui.horizontal(|ui| {
                            ui.label(format!("{} › {} › {}", tl!(tab.as_str()), g.label, b.label));
                            ui.weak(crate::i18n::fmt(tl!("runs {macro}"), &[("macro", &b.on_action)]));
                            if editable && ui.small_button(tl!("Remove")).clicked() {
                                remove = Some(b.id.clone());
                            }
                        });
                    }
                }
            }
        });
    });
    if let Some(id) = remove {
        f.error = app.run("developer.removeRibbonButton", json!({"id": id})).err();
    }
    if !editable {
        ui.label(
            RichText::new(tl!(
                "This document's ribbon came from another program with more than buttons: its buttons run, but WordCraft doesn't change it."
            ))
            .weak(),
        );
        return ui.button(tl!("Close")).clicked();
    }
    ui.add_space(4.0);
    ui.strong(tl!("New button"));
    egui::Grid::new("dev_button_form").num_columns(2).spacing(egui::vec2(8.0, 4.0)).show(ui, |ui| {
        ui.label(tl!("Macro:"));
        let duplicate = f.macros.iter().enumerate().any(|(i, n)| f.macros.iter().enumerate().any(|(j, m)| i != j && m == n));
        let macros: Vec<Entry<String>> = f
            .macros
            .iter()
            .enumerate()
            .map(|(i, m)| {
                let label = if duplicate {
                    match f.macro_plugins.get(i).and_then(|p| p.as_deref()) {
                        Some(p) if !p.is_empty() => format!("{m} ({p})"),
                        _ => m.clone(),
                    }
                } else {
                    m.clone()
                };
                Entry::new(i.to_string(), label)
            })
            .collect();
        let before_pick = f.macro_pick.clone();
        ComboBox::new("", Bind::bound(&mut f.macro_pick), &macros).show(ui);
        if f.macro_pick != before_pick
            && let Ok(i) = f.macro_pick.parse::<usize>()
            && let Some(name) = f.macros.get(i).cloned()
        {
            f.macro_name = name;
            f.plugin = f.macro_plugins.get(i).cloned().flatten();
        }
        ui.end_row();
        ui.label("");
        let typed = ui.add(egui::TextEdit::singleline(&mut f.macro_name).hint_text(tl!("or type a name: Module1.Go")).desired_width(260.0));
        if typed.changed() {
            f.plugin = None;
            f.macro_pick.clear();
        }
        ui.end_row();
        ui.label(tl!("Label:"));
        ui.add(egui::TextEdit::singleline(&mut f.label).hint_text(tl!("the macro's name")).desired_width(260.0));
        ui.end_row();
        ui.label(tl!("Tab:"));
        let tabs: Vec<Entry<String>> = BUTTON_TABS.iter().map(|t| Entry::new(t.to_string(), tl!(t))).collect();
        ComboBox::new("", Bind::bound(&mut f.tab), &tabs).show(ui);
        ui.end_row();
        ui.label("");
        ui.add(egui::TextEdit::singleline(&mut f.tab).hint_text(tl!("or a new tab's name")).desired_width(260.0));
        ui.end_row();
        ui.label(tl!("Group:"));
        ui.add(egui::TextEdit::singleline(&mut f.group).desired_width(260.0));
        ui.end_row();
        ui.label(tl!("Picture:"));
        ui.horizontal(|ui| {
            for (name, icon) in PICTURES {
                let on = f.image == *name;
                let (r, resp) = ui.allocate_exact_size(egui::vec2(26.0, 26.0), egui::Sense::click());
                let t = crate::theme::Tokens::get(ui.ctx());
                if on || resp.hovered() {
                    ui.painter().rect_filled(r, 4.0, if on { t.accent.gamma_multiply(0.25) } else { t.panel });
                }
                crate::icons::paint(ui.painter(), egui::Rect::from_center_size(r.center(), egui::vec2(18.0, 18.0)), icon, t.icon, t.accent);
                resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, *name));
                if resp.on_hover_text(*name).clicked() {
                    f.image = name.to_string();
                }
            }
        });
        ui.end_row();
        ui.label("");
        ui.checkbox(&mut f.small, tl!("Small button (three to a column)"));
        ui.end_row();
    });
    ui.horizontal(|ui| {
        if ui.add_enabled(!f.macro_name.trim().is_empty(), egui::Button::new(tl!("Add"))).clicked() {
            if f.document != Some(app.session.document_id()) {
                // Another document is open than the one this form was filled for: close rather
                // than write those choices into it (#8297).
                close = true;
            } else {
                let mut params = json!({
                    "macro": f.macro_name.trim(),
                    "label": f.label.trim(),
                    "tab": f.tab.trim(),
                    "group": f.group.trim(),
                    "image": f.image,
                    "large": !f.small
                });
                if let Some(plugin) = &f.plugin {
                    params["plugin"] = json!(plugin);
                }
                match app.run("developer.addRibbonButton", params) {
                    Ok(_) => {
                        f.error = None;
                        f.label.clear();
                    }
                    Err(e) => f.error = Some(e),
                }
            }
        }
        if ui.button(tl!("Close")).clicked() {
            close = true;
        }
    });
    error(ui, &f.error);
    close
}

fn error(ui: &mut Ui, e: &Option<String>) {
    if let Some(e) = e {
        ui.label(RichText::new(e).color(ui.visuals().error_fg_color));
    }
}

/// The Macros dialog: (close, the module to open in the editor, the macro to put on the ribbon).
fn macros(app: &mut WordApp, ui: &mut Ui, f: &mut MacrosForm) -> (bool, Option<(String, Option<String>)>, Option<(String, Option<String>)>) {
    // The list is one document's: another one now gets its own, so Run never sends a name from a
    // document that is no longer open to whichever is (#8297).
    let current = app.session.document_id();
    if f.document.is_some_and(|d| d != current) {
        if let Some(old) = f.document {
            f.lists.insert(old, (std::mem::take(&mut f.list), f.selected, f.error.clone()));
        }
        f.document = Some(current);
        f.new_name = String::new();
        if let Some((list, selected, error)) = f.lists.remove(&current) {
            f.list = list;
            f.selected = selected;
            f.error = error;
        } else {
            f.selected = 0;
            f.error = None;
            f.list = match app.session.run("developer.macros", &json!({})) {
                Ok(r) => r.get("macros").and_then(Value::as_array).cloned().unwrap_or_default(),
                Err(e) => {
                    f.error = Some(e.to_string());
                    Vec::new()
                }
            };
        }
    }
    let enabled = wordcraft_engine::cmd::developer_vba::macros_allowed(&app.session);
    let mut close = false;
    let mut edit: Option<(String, Option<String>)> = None;
    let mut to_ribbon: Option<(String, Option<String>)> = None;
    if !enabled {
        ui.label(RichText::new(tl!("Macros are disabled for this document. Enable Content in the message bar, or change Macro Security.")).weak());
    }
    ui.horizontal(|ui| {
        ui.label(tl!("Macro name:"));
        ui.add(egui::TextEdit::singleline(&mut f.new_name).desired_width(260.0));
    });
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_min_size(egui::vec2(420.0, 160.0));
        egui::ScrollArea::vertical().max_height(200.0).show(ui, |ui| {
            if f.list.is_empty() {
                ui.weak(tl!("This document has no macros yet: type a name and Create."));
            }
            for (i, m) in f.list.iter().enumerate() {
                let name = m.get("name").and_then(Value::as_str).unwrap_or("");
                let duplicate = f.list.iter().enumerate().any(|(j, other)| j != i && other.get("name").and_then(Value::as_str) == Some(name));
                let label = if duplicate {
                    match m.get("plugin").and_then(Value::as_str) {
                        Some(p) if !p.is_empty() => format!("{name} ({p})"),
                        _ => name.to_string(),
                    }
                } else {
                    name.to_string()
                };
                if ui.selectable_label(i == f.selected, label).clicked() {
                    f.selected = i;
                    f.new_name = name.to_string();
                }
            }
        });
    });
    let chosen = f.list.get(f.selected).and_then(|m| m.get("name")).and_then(Value::as_str).map(str::to_string);
    ui.horizontal(|ui| {
        if ui.add_enabled(enabled && chosen.is_some(), egui::Button::new(tl!("Run"))).clicked()
            && let Some(name) = &chosen
        {
            // The selected row's own add-in: two providers can list the same procedure name,
            // and the first one loaded must not take the run (#8297).
            let mut params = json!({"name": name});
            if let Some(plugin) = f.list.get(f.selected).and_then(|m| m.get("plugin")).and_then(Value::as_str) {
                params["plugin"] = json!(plugin);
            }
            match app.run("developer.runMacro", params) {
                Ok(_) => close = true,
                Err(e) => f.error = Some(e),
            }
        }
        if ui.add_enabled(chosen.is_some(), egui::Button::new(tl!("Edit"))).clicked()
            && let Some(m) = f.list.get(f.selected)
        {
            // The module with the provider it belongs to: the editor must list that add-in's
            // modules, not the default provider's (#8297).
            edit = m
                .get("module")
                .and_then(Value::as_str)
                .map(|module| (module.to_string(), m.get("plugin").and_then(Value::as_str).map(str::to_string)));
        }
        if ui
            .add_enabled(chosen.is_some(), egui::Button::new(tl!("Add to Ribbon…")))
            .on_hover_text(tl!("A ribbon button that runs this macro, saved with the document"))
            .clicked()
        {
            to_ribbon =
                chosen.clone().map(|name| (name, f.list.get(f.selected).and_then(|m| m.get("plugin").and_then(Value::as_str).map(str::to_string))));
        }
        let name = f.new_name.trim().to_string();
        let valid =
            !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_') && !name.chars().next().is_some_and(|c| c.is_ascii_digit());
        let exists = f.list.iter().any(|m| m.get("procedure").and_then(Value::as_str) == Some(name.as_str()));
        if ui.add_enabled(valid && !exists, egui::Button::new(tl!("Create"))).clicked()
            && let Some(module) = create_macro(app, &name, &mut f.error)
        {
            edit = Some((module, None));
        }
        if ui.button(tl!("Close")).clicked() {
            close = true;
        }
    });
    error(ui, &f.error);
    (close, edit, to_ribbon)
}

/// Adds `Sub name()` to Module1 (made when missing); the module's name, or `None` when reading
/// or saving failed (the error is already in `err`, and the form stays visible).
fn create_macro(app: &mut WordApp, name: &str, err: &mut Option<String>) -> Option<String> {
    let module = "Module1".to_string();
    // A failed read is not "no Module1": saving on it would replace the module's procedures with
    // only this one (#8297).
    let read = match app.session.run("developer.modules", &json!({})) {
        Ok(r) => r,
        Err(e) => {
            *err = Some(e.to_string());
            return None;
        }
    };
    let Some(entries) = read.get("modules").and_then(Value::as_array) else {
        *err = Some("the provider returned a malformed module list".into());
        return None;
    };
    let module1 = entries.iter().find(|x| x.get("name").and_then(Value::as_str) == Some("Module1")).cloned();
    let existing = match module1 {
        None => String::new(),
        Some(m) => match m.get("source").and_then(Value::as_str) {
            Some(t) => format!("{}\r\n\r\n", t.trim_end()),
            None => {
                *err = Some("the Module1 entry is missing a string source".into());
                return None;
            }
        },
    };
    let source = format!("{existing}Sub {name}()\r\n\r\nEnd Sub\r\n");
    if let Err(e) = app.run("developer.saveModule", json!({"name": module, "source": source})) {
        *err = Some(e);
        return None;
    }
    Some(module)
}

fn visual_basic(app: &mut WordApp, ui: &mut Ui, e: &mut Editor) -> bool {
    let mut close = false;
    // The editor holds one document's modules: writing them into whichever document is active now
    // would put them in the wrong file (#8297).
    let elsewhere = e.document.is_some_and(|d| d != app.session.document_id());
    let crossed =
        |e: &mut Editor| {
            e.error = Some(
            tl!("The editor read another document's modules, which is no longer the active one: close the editor and open it again on that document.")
                .to_string(),
        );
        };
    ui.set_min_width(760.0);
    ui.horizontal(|ui| {
        if ui
            .add_enabled(e.dirty, egui::Button::new(tl!("Save")))
            .on_hover_text(tl!("Saves the module into the document (save the document as .docm to keep it)"))
            .clicked()
        {
            e.confirm_reload = None;
            let name = e.modules.get(e.current).map(|(n, _, _)| n.clone()).unwrap_or_else(|| "Module1".into());
            if elsewhere {
                crossed(e);
            } else {
                let text = e.text.clone();
                match check_module_baseline(app, e, &name, &text, true) {
                    Err(err) => e.error = Some(err),
                    Ok(()) => {
                        let mut params = json!({"name": name, "source": text.clone()});
                        if let Some(plugin) = &e.plugin {
                            params["plugin"] = json!(plugin);
                        }
                        match app.run("developer.saveModule", params) {
                            Ok(_) => {
                                if let Some(m) = e.modules.get_mut(e.current) {
                                    m.2 = text;
                                }
                                e.parked.retain(|(n, _)| *n != name);
                                e.parked_baselines.retain(|(n, _)| n != &name);
                                e.dirty = false;
                                e.error = None;
                            }
                            Err(err) => e.error = Some(err),
                        }
                    }
                }
            }
        }
        ui.separator();
        let can_reload = e.plugin.is_some() && e.error.is_some();
        if ui
            .add_enabled(can_reload, egui::Button::new(tl!("Reload")))
            .on_hover_text(tl!("Discards this module's draft and reloads the provider's version"))
            .clicked()
        {
            if elsewhere {
                crossed(e);
            } else {
                let current_name = e.modules.get(e.current).map(|m| m.0.clone()).unwrap_or_default();
                let confirm_key = (current_name.clone(), e.text.clone());
                if e.confirm_reload.as_ref() != Some(&confirm_key) {
                    e.confirm_reload = Some(confirm_key);
                    e.error = Some(tl!("Press Reload again to discard this module's draft and load the provider's version.").to_string());
                } else {
                    let params = e.plugin.as_deref().map_or_else(|| json!({}), |p| json!({"plugin": p}));
                    match app.session.run("developer.modules", &params) {
                        Ok(_) => {
                            let old_modules = e.modules.clone();
                            let mut fresh = editor_of(app, None, e.plugin.as_deref());
                            if fresh.loaded {
                                fresh.modules = fresh
                                    .modules
                                    .drain(..)
                                    .map(|m| if m.0 == current_name { m } else { old_modules.iter().find(|o| o.0 == m.0).cloned().unwrap_or(m) })
                                    .collect();
                                fresh.current = fresh.modules.iter().position(|m| m.0 == current_name).unwrap_or(0);
                                let mut parked = std::mem::take(&mut e.parked);
                                parked.retain(|(n, _)| n != &current_name);
                                let mut baselines = std::mem::take(&mut e.parked_baselines);
                                baselines.retain(|(n, _)| n != &current_name);
                                let selected = fresh.modules.get(fresh.current).map(|m| m.0.clone()).unwrap_or_default();
                                if let Some(pos) = parked.iter().position(|(n, _)| *n == selected) {
                                    fresh.text = parked.remove(pos).1;
                                    fresh.dirty = true;
                                } else {
                                    fresh.text = fresh.modules.get(fresh.current).map(|m| m.2.clone()).unwrap_or_default();
                                    fresh.dirty = false;
                                }
                                for (name, source) in &parked {
                                    if !fresh.modules.iter().any(|m| &m.0 == name) {
                                        fresh.modules.push((name.clone(), "standard".into(), source.clone()));
                                    }
                                }
                                let selected_after = fresh.modules.get(fresh.current).map(|m| m.0.clone()).unwrap_or_default();
                                if selected_after != selected {
                                    if let Some(pos) = parked.iter().position(|(n, _)| *n == selected_after) {
                                        fresh.text = parked.remove(pos).1;
                                        fresh.dirty = true;
                                    } else {
                                        fresh.text = fresh.modules.get(fresh.current).map(|m| m.2.clone()).unwrap_or_default();
                                        fresh.dirty = false;
                                    }
                                }
                                fresh.parked = parked;
                                fresh.parked_baselines = baselines;
                                fresh.confirm_reload = None;
                                *e = fresh;
                            } else {
                                e.confirm_reload = None;
                                e.error = fresh.error.or_else(|| Some(tl!("the provider returned a malformed module list").to_string()));
                            }
                        }
                        Err(err) => e.error = Some(err.to_string()),
                    }
                }
            }
        }
        ui.separator();
        ui.add(egui::TextEdit::singleline(&mut e.new_module).hint_text("Module2").desired_width(110.0));
        let valid = e.loaded && !e.new_module.trim().is_empty() && !e.modules.iter().any(|(n, _, _)| n.eq_ignore_ascii_case(e.new_module.trim()));
        if ui.add_enabled(valid, egui::Button::new(tl!("Insert Module"))).clicked() {
            let name = e.new_module.trim().to_string();
            let source = format!("Attribute VB_Name = \"{name}\"\r\n");
            if elsewhere {
                crossed(e);
            } else {
                let insert = match current_modules(app, e) {
                    Err(err) => {
                        e.error = Some(err);
                        false
                    }
                    Ok(ms) if ms.iter().any(|(n, _, _)| n.eq_ignore_ascii_case(&name)) => {
                        e.error = Some(format!("module {name} already exists; reopen the editor to refresh the module list"));
                        false
                    }
                    Ok(_) => true,
                };
                if insert {
                    let mut params = json!({"name": name, "source": source});
                    if let Some(plugin) = &e.plugin {
                        params["plugin"] = json!(plugin);
                    }
                    match app.run("developer.saveModule", params) {
                        Ok(_) => {
                            // The open module's unsaved text stays with it, as switching does (#8297).
                            if e.dirty
                                && let Some(m) = e.modules.get(e.current).cloned()
                            {
                                park_draft(e, m.0, e.text.clone());
                            }
                            e.modules.push((name, "standard".into(), source.clone()));
                            e.current = e.modules.len() - 1;
                            e.text = source;
                            e.dirty = false;
                            e.error = None;
                            e.new_module.clear();
                        }
                        Err(err) => e.error = Some(err),
                    }
                }
            }
        }
        let standard = e.modules.get(e.current).is_some_and(|(_, k, _)| k == "standard");
        if ui.add_enabled(standard, egui::Button::new(tl!("Remove Module"))).clicked()
            && let Some((name, _, _)) = e.modules.get(e.current).cloned()
        {
            if elsewhere {
                crossed(e);
            } else {
                let mut params = json!({"name": name});
                if let Some(plugin) = &e.plugin {
                    params["plugin"] = json!(plugin);
                }
                match app.run("developer.deleteModule", params) {
                    Ok(_) => {
                        e.parked.retain(|(n, _)| *n != name);
                        e.parked_baselines.retain(|(n, _)| n != &name);
                        e.modules.remove(e.current);
                        e.current = 0;
                        let first = e.modules.first().map(|(n, _, _)| n.clone()).unwrap_or_default();
                        e.text = e
                            .parked
                            .iter()
                            .find(|(n, _)| *n == first)
                            .map(|(_, t)| t.clone())
                            .or_else(|| e.modules.first().map(|(_, _, s)| s.clone()))
                            .unwrap_or_default();
                        e.dirty = e.parked.iter().any(|(n, _)| *n == first);
                        e.error = None;
                    }
                    Err(err) => e.error = Some(err),
                }
            }
        }
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button(tl!("Close")).clicked() {
                close = true;
            }
            ui.weak(language());
        });
    });
    error(ui, &e.error);
    ui.separator();
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(160.0);
            ui.weak(tl!("Modules"));
            if e.modules.is_empty() {
                ui.weak(tl!("No code yet: Insert Module."));
            }
            let mut pick = None;
            for (i, (name, kind, _)) in e.modules.iter().enumerate() {
                let label = if kind == "standard" { name.clone() } else { format!("{name} ({kind})") };
                if ui.selectable_label(i == e.current, label).clicked() {
                    pick = Some(i);
                }
            }
            if let Some(i) = pick
                && i != e.current
            {
                if e.dirty
                    && let Some(m) = e.modules.get(e.current).cloned()
                {
                    // Unsaved text stays with its module until saved or closed: parked, not
                    // written into the source the document holds for it (#8297).
                    park_draft(e, m.0, e.text.clone());
                }
                e.current = i;
                let picked = e.modules.get(i).map(|(n, _, _)| n.clone()).unwrap_or_default();
                e.text = e
                    .parked
                    .iter()
                    .find(|(n, _)| *n == picked)
                    .map(|(_, t)| t.clone())
                    .or_else(|| e.modules.get(i).map(|(_, _, s)| s.clone()))
                    .unwrap_or_default();
                e.dirty = e.parked.iter().any(|(n, _)| *n == picked);
            }
        });
        ui.separator();
        egui::ScrollArea::both().id_salt("vba_code").max_height(420.0).show(ui, |ui| {
            let resp = ui.add(
                egui::TextEdit::multiline(&mut e.text)
                    .code_editor()
                    .desired_width(560.0)
                    .desired_rows(22)
                    .lock_focus(true)
                    .interactive(!e.modules.is_empty()),
            );
            if resp.changed() {
                e.dirty = true;
            }
        });
    });
    close
}

fn security(app: &mut WordApp, ui: &mut Ui) -> bool {
    let level = app.session.prefs.macro_security.clone();
    for (value, text) in [
        ("disable", tl!("Disable all macros")),
        ("prompt", tl!("Disable macros with notification (enable them per document)")),
        ("enable", tl!("Enable all macros (not recommended: a macro is a program)")),
    ] {
        if ui.radio(level == value, text).clicked()
            && let Err(e) = app.run("developer.macroSecurity", json!({"level": value}))
        {
            app.status(e);
        }
    }
    ui.add_space(6.0);
    ui.button(tl!("Close")).clicked()
}

/// The bar under the ribbon for a document whose macros are disabled (Macro Security: prompt).
pub fn macro_bar(app: &mut WordApp, ui: &mut Ui) {
    if !visible() || app.session.prefs.macro_security != "prompt" || app.session.macros_enabled {
        return;
    }
    let id = app.session.document_id();
    if app.macro_bar_done == Some(id) || !wordcraft_docx::has_macros(&app.session.doc) {
        return;
    }
    let t = crate::theme::Tokens::get(ui.ctx());
    egui::Panel::top("macro_bar").exact_size(32.0).frame(egui::Frame::NONE.fill(t.panel).inner_margin(egui::Margin::symmetric(14, 4))).show(
        ui,
        |ui| {
            ui.horizontal_centered(|ui| {
                ui.label(RichText::new(tl!("SECURITY WARNING")).strong());
                ui.label(tl!("Macros have been disabled."));
                if ui.button(tl!("Enable Content")).clicked() {
                    match app.run("developer.enableMacros", json!({})) {
                        // Macros stay off on failure: the bar stays to try again.
                        Ok(_) => app.macro_bar_done = Some(id),
                        Err(e) => app.status(e),
                    }
                }
                if crate::widgets::icon_button(ui, "close", tl!("Close")).clicked() {
                    app.macro_bar_done = Some(id);
                }
            });
        },
    );
}

/// Whether [`macro_bar`] shows: a document with macros, macros off for it, and the bar not
/// dismissed for it yet. What the shell's top slot asks before drawing the bar.
pub fn macro_bar_offer(app: &WordApp) -> bool {
    visible()
        && app.session.prefs.macro_security == "prompt"
        && !app.session.macros_enabled
        && app.macro_bar_done != Some(app.session.document_id())
        && wordcraft_docx::has_macros(&app.session.doc)
}

/// The macros-disabled bar where the shell draws a top slot.
pub fn macro_bar_slot(ui: &mut egui::Ui, _cx: &mut craft::ui::contract::BodyCx<'_>, app: &mut WordApp) {
    macro_bar(app, ui);
}

#[cfg(test)]
mod baseline_tests {
    use super::check_baseline_decision;

    #[test]
    fn implicit_document_save_never_recreates_a_removed_parked_module() {
        assert!(check_baseline_decision(None, Some("old".into()), true, "draft", false).is_err());
        assert!(check_baseline_decision(None, Some("old".into()), true, "draft", true).is_ok());
        assert!(check_baseline_decision(Some("old"), Some("old".into()), false, "draft", false).is_ok());
        assert!(check_baseline_decision(Some("new"), Some("old".into()), true, "draft", true).is_err());
    }
}
