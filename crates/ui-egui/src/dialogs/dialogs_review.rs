//! Review dialogs on the form host (#412): Compare / Combine Documents (with the More >>
//! comparison settings) and AutoCorrect Options (AutoCorrect, AutoFormat As You Type and Math
//! AutoCorrect). Each ends by running a command (`review.compare`, `review.combine`,
//! `tools.autocorrect`), so scripts and agents get the same result without them. The Restrict
//! Editing pane lives in `restrict_pane`.

use craft::behavior::{ColumnKey, ColumnWidth, SelectionChange, keyed};
use craft::host::{PickId, PickRequest};
use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::choice::{Checkbox, Radio, RadioGroup};
use craft::ui::contract::{Bind, CollectionEvent, ColumnSpec, Props as _, SelectMode, Show as _, ShowCollection as _, ShowContainer as _, clicked};
use craft::ui::dialog::DialogId;
use craft::ui::display::Text;
use craft::ui::form::Field;
use craft::ui::layout_components::{Row, Stack};
use craft::ui::list::ListRow;
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::patterns::form_dialogs::{FormCx, PathRow};
use craft::ui::runtime::env::{Env, Label};
use craft::ui::sections::GroupBox;
use craft::ui::table::Table;
use craft::ui::tabs::{Tab, TabKind, TabStrip};
use craft::ui::text::TextField;
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wordcraft_engine::cmd::tools::AutoCorrectPrefs;

use crate::WordApp;
use crate::dialogs::host::{Asks, DialogHooks, Filed, FormHost, Settle, WordForm, open_form, open_form_with};

/// The dialog `ui.dialog` opens by `name`: `compare`, `combine` or `autoCorrect` (its `tab`
/// parameter picks the page). Other names open nothing here.
pub(crate) fn open(app: &mut WordApp, name: &str, params: &Value, parent: Option<DialogId>) -> Option<DialogId> {
    match name {
        "compare" | "combine" => {
            let form = CompareForm::new(app, name == "combine");
            Some(open_form(app, parent, form))
        }
        "autoCorrect" => {
            let mut form = AutoCorrectForm::new(app);
            if let Some(tab) = params.get("tab").and_then(Value::as_u64) {
                form.tab = u8::try_from(tab).unwrap_or(0).min(2);
            }
            Some(open_form_with(app, parent, form, DialogHooks { prepare: None, settle: settle_lists }))
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Compare / Combine

/// The comparison settings (More >>), in the order the dialog shows them, with their
/// `review.compare` parameter names.
pub const COMPARE_SETTINGS: [(&str, &str); 10] = [
    ("moves", "Moves"),
    ("comments", "Comments"),
    ("formatting", "Formatting"),
    ("caseChanges", "Case changes"),
    ("whiteSpace", "White space"),
    ("tables", "Tables"),
    ("headersFooters", "Headers and footers"),
    ("footnotes", "Footnotes and endnotes"),
    ("textBoxes", "Text boxes"),
    ("fields", "Fields"),
];

/// The Compare / Combine Documents dialog's values.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CompareForm {
    pub combine: bool,
    /// The original is the open document (else the file `original`).
    pub original_current: bool,
    pub original: String,
    pub revised: String,
    /// Label changes with.
    pub author: String,
    /// More >> shown.
    pub more: bool,
    /// [`COMPARE_SETTINGS`], all on by default as in Word.
    pub settings: [bool; 10],
    pub character_level: bool,
    /// Show changes in: `original`, `revised` or `new`.
    pub show_in: String,
    #[cfg(not(target_arch = "wasm32"))]
    #[serde(skip)]
    default_file_location: Option<String>,
    /// The pick Browse filed for the Another file row, until the file service answers.
    #[serde(skip)]
    original_ticket: Option<PickId>,
    /// The pick Browse filed for the Revised document row, until the file service answers.
    #[serde(skip)]
    revised_ticket: Option<PickId>,
}

impl Default for CompareForm {
    fn default() -> Self {
        CompareForm {
            combine: false,
            original_current: true,
            original: String::new(),
            revised: String::new(),
            author: String::new(),
            more: false,
            settings: [true; 10],
            character_level: false,
            show_in: "new".into(),
            #[cfg(not(target_arch = "wasm32"))]
            default_file_location: None,
            original_ticket: None,
            revised_ticket: None,
        }
    }
}

impl CompareForm {
    pub fn new(app: &WordApp, combine: bool) -> CompareForm {
        CompareForm {
            combine,
            author: app.session.author.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            default_file_location: app.session.prefs.default_file_location.clone(),
            ..CompareForm::default()
        }
    }

    /// The pick Browse asks for. The default folder is resolved here, when the user browses, so
    /// drawing the dialog never touches the filesystem.
    fn browse_request(&self) -> PickRequest {
        let request = PickRequest::open("document");
        #[cfg(not(target_arch = "wasm32"))]
        let request = crate::file_dialogs::with_default_folder(request, self.default_file_location.as_deref(), false);
        request
    }

    /// The `review.compare` / `review.combine` parameters; `None` until a revised document is
    /// chosen.
    pub fn params(&self) -> Option<Value> {
        let revised = self.revised.trim();
        if revised.is_empty() || (!self.original_current && self.original.trim().is_empty()) {
            return None;
        }
        let mut v = json!({
            "path": revised,
            "author": self.author.trim(),
            "showIn": self.show_in,
        });
        // Word level is the engine's default, so it is left out: an explicit "word" also turns
        // off the character diff of mostly-CJK paragraphs.
        if self.character_level {
            v["level"] = json!("character");
        }
        if !self.original_current {
            v["original"] = json!(self.original.trim());
        }
        for ((key, _), on) in COMPARE_SETTINGS.iter().zip(self.settings) {
            v[*key] = json!(on);
        }
        Some(v)
    }
}

impl WordForm for CompareForm {
    fn key(&self) -> &'static str {
        if self.combine { "combine" } else { "compare" }
    }

    fn title(&self) -> Label {
        Label::from(if self.combine { tl!("Combine Documents").to_string() } else { tl!("Compare Documents").to_string() })
    }

    fn body(&mut self, ui: &mut Ui, cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        let can = Env::of(ui).view().host().is_some_and(|h| h.files().can_pick());
        let answered = |ticket: &mut Option<PickId>, cx: &FormCx<'_, '_>| {
            let answer = ticket.and_then(|id| cx.take_pick_answer(id))?;
            *ticket = None;
            answer.first_path().map(|path| path.to_string_lossy().into_owned())
        };
        let original_pick = answered(&mut self.original_ticket, cx);
        let revised_pick = answered(&mut self.revised_ticket, cx);
        let (mut browse_original, mut browse_revised) = (false, false);
        let reason = (!can).then(|| Label::from(tl!("Comparing with another file needs the desktop app.").to_string()));
        let another = !self.original_current;
        Stack::new().show(ui, |ui, _| {
            if let Some(reason) = &reason {
                Notice::new(Tone::Neutral, reason.clone()).layout(NoticeLayout::Inline).show(ui);
            }
            Row::new().show(ui, |ui, _| {
                Field::new(Label::from(tl!("Original document").to_string())).show(ui, |ui, _| {
                    RadioGroup::new(Label::from(tl!("Original document").to_string()), Bind::bound(&mut self.original_current)).show(ui, |ui, _| {
                        Stack::new().show(ui, |ui, _| {
                            Radio::new(true).label(Label::from(tl!("This document").to_string())).show(ui);
                            Radio::new(false).label(Label::from(tl!("Another file").to_string())).show(ui);
                        });
                    });
                });
                // The field greys the row while "This document" is chosen.
                Field::new(Label::from(tl!("Another file").to_string())).enabled(another).show(ui, |ui, _| {
                    let mut row = PathRow::new(Label::from(tl!("Another file").to_string()), Bind::bound(&mut self.original))
                        .placeholder(Label::from(tl!("Another file").to_string()));
                    if let Some(r) = &reason {
                        row = row.browse_reason(r.clone());
                    }
                    browse_original = row.show(ui).browse;
                });
                Field::new(Label::from(tl!("Revised document").to_string())).show(ui, |ui, _| {
                    let mut row = PathRow::new(Label::from(tl!("Revised document").to_string()), Bind::bound(&mut self.revised));
                    if let Some(r) = &reason {
                        row = row.browse_reason(r.clone());
                    }
                    browse_revised = row.show(ui).browse;
                });
            });
            Field::new(Label::from(tl!("Label changes with:").to_string())).show(ui, |ui, _| {
                TextField::new(Label::from(tl!("Label changes with:").to_string()), Bind::bound(&mut self.author)).show(ui);
            });
            let more = (if self.more { tl!("<< Less") } else { tl!("More >>") }).to_string();
            if clicked(&Button::new(Label::from(more)).show(ui)) {
                self.more = !self.more;
            }
            if self.more {
                GroupBox::new(Label::from(tl!("Comparison settings").to_string()), None).show(ui, |ui, _| {
                    Row::new().show(ui, |ui, _| {
                        for column in 0..2 {
                            Stack::new().show(ui, |ui, _| {
                                for (at, (_, name)) in COMPARE_SETTINGS.iter().enumerate().filter(|(at, _)| at % 2 == column) {
                                    if let Some(on) = self.settings.get_mut(at) {
                                        Checkbox::new(Bind::bound(on)).label(Label::from(tl!(name).to_string())).show(ui);
                                    }
                                }
                            });
                        }
                    });
                    Text::new(Label::from(
                        tl!("Formatting, case changes, white space and tables are compared; the other settings are kept for later.").to_string(),
                    ))
                    .show(ui);
                });
                Row::new().show(ui, |ui, _| {
                    Field::new(Label::from(tl!("Show changes at:").to_string())).show(ui, |ui, _| {
                        RadioGroup::new(Label::from(tl!("Show changes at:").to_string()), Bind::bound(&mut self.character_level)).show(
                            ui,
                            |ui, _| {
                                Stack::new().show(ui, |ui, _| {
                                    Radio::new(false).label(Label::from(tl!("Word level").to_string())).show(ui);
                                    Radio::new(true).label(Label::from(tl!("Character level").to_string())).show(ui);
                                });
                            },
                        );
                    });
                    Field::new(Label::from(tl!("Show changes in:").to_string())).show(ui, |ui, _| {
                        RadioGroup::new(Label::from(tl!("Show changes in:").to_string()), Bind::bound(&mut self.show_in)).show(ui, |ui, _| {
                            Stack::new().show(ui, |ui, _| {
                                for (v, l) in [("original", "Original document"), ("revised", "Revised document"), ("new", "New document")] {
                                    Radio::new(v.to_string()).label(Label::from(tl!(l).to_string())).show(ui);
                                }
                            });
                        });
                    });
                });
            }
        });
        if browse_original || browse_revised {
            let request = self.browse_request();
            if let Some(id) = Env::of(ui).view().host().map(|h| h.files().pick(request)) {
                if browse_original {
                    self.original_ticket = Some(id);
                } else {
                    self.revised_ticket = Some(id);
                }
            }
        }
        // A picked file replaces what the row shows, as a set.
        if let Some(path) = original_pick {
            self.original = path;
            self.original_current = false;
        }
        if let Some(path) = revised_pick {
            self.revised = path;
        }
        self.params().is_some()
    }

    fn commands(&self) -> Vec<(String, Value)> {
        let id = if self.combine { "review.combine" } else { "review.compare" };
        self.params().map(|p| (id.to_string(), p)).into_iter().collect()
    }

    fn applied(&mut self, app: &mut WordApp, filed: Filed, outcome: Result<&[Value], &str>) {
        if matches!(filed, Filed::Ok)
            && let Ok(results) = outcome
            && let Some(result) = results.first()
        {
            app.status(compare_status_message(result));
        }
    }
}

fn compare_status_message(v: &Value) -> String {
    let n = v.get("changes").and_then(Value::as_u64).unwrap_or(0).to_string();
    let base = crate::i18n::fmt(tl!("Compared: {changes} changes"), &[("changes", &n)]);
    let unsupported: Vec<&str> = v
        .get("notHonoured")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|k| matches!(*k, "tables" | "level"))
                .map(|k| match k {
                    "tables" => tl!("Tables"),
                    "level" => tl!("Character level"),
                    _ => k,
                })
                .collect()
        })
        .unwrap_or_default();
    if unsupported.is_empty() {
        base
    } else {
        let list = unsupported.join(", ");
        crate::i18n::fmt(tl!("{status} (not compared: {items})"), &[("status", &base), ("items", &list)])
    }
}

// ---------------------------------------------------------------------------------------------
// AutoCorrect Options

/// A change to one of the AutoCorrect lists, run at once (as in Word) by [`settle_lists`].
#[derive(Clone, Debug, PartialEq)]
pub enum ListEdit {
    /// An entry of the Replace / With list; success clears both boxes.
    Entry(Value),
    /// An exception; success clears its box.
    Exception(Value),
}

/// The AutoCorrect Options dialog's values.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutoCorrectForm {
    /// 0 AutoCorrect, 1 AutoFormat As You Type, 2 Math AutoCorrect.
    pub tab: u8,
    /// The options as edited (applied on OK); the lists change at once, as in Word.
    pub options: AutoCorrectPrefs,
    /// Replace / With boxes.
    pub from: String,
    pub to: String,
    /// Exceptions shown, and the exception being typed.
    pub show_exceptions: bool,
    pub exception: String,
    /// Math AutoCorrect filter.
    pub math_filter: String,
    pub message: String,
    /// List changes filed by the body, run by the dialog's settle step.
    #[serde(skip)]
    pub pending: Vec<ListEdit>,
}

impl AutoCorrectForm {
    pub fn new(app: &WordApp) -> AutoCorrectForm {
        AutoCorrectForm { options: app.session.prefs.autocorrect.clone(), ..AutoCorrectForm::default() }
    }

    /// The `tools.autocorrect` switches.
    pub fn params(&self) -> Value {
        let o = &self.options;
        json!({
            "replaceText": o.replace_text,
            "twoInitialCaps": o.two_initial_caps,
            "capSentences": o.cap_sentences,
            "capCells": o.cap_cells,
            "capDays": o.cap_days,
            "capPronounI": o.cap_pronoun_i,
            "capsLock": o.caps_lock,
            "smartQuotes": o.smart_quotes,
            "fractions": o.fractions,
            "ordinals": o.ordinals,
            "boldItalic": o.bold_italic,
            "dashes": o.dashes,
            "links": o.links,
            "bullets": o.bullets,
            "numbering": o.numbering,
            "borderLines": o.border_lines,
            "tabIndent": o.tab_indent,
            "headingStyles": o.heading_styles,
            "doubleSpacePeriod": o.double_space_period,
            "autoAddFirstLetter": o.auto_add_first_letter,
            "autoAddInitialCaps": o.auto_add_initial_caps,
        })
    }
}

/// Run a list change at once and take the lists it reports back.
fn list_change(app: &mut WordApp, f: &mut AutoCorrectForm, params: Value) -> bool {
    match app.run("tools.autocorrect", params) {
        Ok(_) => {
            let now = app.session.prefs.autocorrect.clone();
            f.options.entries = now.entries;
            f.options.removed = now.removed;
            f.options.exceptions = now.exceptions;
            f.options.exceptions_removed = now.exceptions_removed;
            f.message.clear();
            true
        }
        Err(e) => {
            f.message = e;
            false
        }
    }
}

/// Runs the list changes the body filed. The body never holds the app, so the changes run here,
/// in the frame that filed them. Always `false`: the hook lives as long as the dialog, which may
/// file again.
fn settle_lists(app: &mut WordApp, _ctx: &egui::Context, id: DialogId) -> Settle {
    let Some(host) = app.dialog_host.get_mut_by_id::<FormHost<AutoCorrectForm>>(id) else { return Settle::Keep };
    let mut form = host.form().clone();
    if form.pending.is_empty() {
        return Settle::Keep;
    }
    for edit in std::mem::take(&mut form.pending) {
        match edit {
            ListEdit::Entry(params) => {
                if list_change(app, &mut form, params) {
                    form.from.clear();
                    form.to.clear();
                }
            }
            ListEdit::Exception(params) => {
                if list_change(app, &mut form, params) {
                    form.exception.clear();
                }
            }
        }
    }
    if let Some(host) = app.dialog_host.get_mut_by_id::<FormHost<AutoCorrectForm>>(id) {
        *host.form_mut() = form;
    }
    Settle::Keep
}

const REPLACE: ColumnKey = ColumnKey::new("replace");
const WITH: ColumnKey = ColumnKey::new("with");
const TABS: [u8; 3] = [0, 1, 2];

fn tab_name(tab: u8) -> Label {
    match tab {
        0 => Label::from(tl!("AutoCorrect").to_string()),
        1 => Label::from(tl!("AutoFormat As You Type").to_string()),
        _ => Label::from(tl!("Math AutoCorrect").to_string()),
    }
}

/// A table of `(first, second)` rows keyed by the first column; the key of the row the user
/// picked this pass. `second` adds the With column.
fn list_table(ui: &mut Ui, name: &str, rows: &[(String, String)], second: bool, selectable: bool) -> Option<String> {
    let mut columns = vec![ColumnSpec::new(REPLACE, Label::from(name.to_string()), ColumnWidth::Controls(12.0))];
    if second {
        columns.push(ColumnSpec::new(WITH, Label::from(tl!("With:").to_string()), ColumnWidth::Content));
    }
    let source = keyed(rows, |r: &(String, String)| r.0.clone());
    let out = Table::<String>::new(Label::from(name.to_string()), columns)
        .select(if selectable { SelectMode::Single } else { SelectMode::None })
        .striped(true)
        // The dialog's body scrolls, so the table caps its rows and scrolls the rest itself.
        .max_rows(8)
        .empty(Label::from(tl!("(none)").to_string()))
        .show_items(ui, &source, &mut |key, icx| {
            let with = rows.iter().find(|r| r.0 == *key).map(|r| r.1.clone()).unwrap_or_default();
            let row = ListRow::new(key.clone()).cells(icx.cells());
            if second { row.cell(WITH, with) } else { row }
        });
    let mut picked = None;
    for event in out.events {
        if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
            && let Some(key) = keys.into_iter().last()
        {
            picked = Some(key);
        }
    }
    picked
}

impl AutoCorrectForm {
    /// The AutoCorrect page: capitalisation and replacement switches, the Exceptions editor and the
    /// Replace / With list.
    fn autocorrect_tab(&mut self, ui: &mut Ui) {
        Checkbox::new(Bind::bound(&mut self.options.two_initial_caps)).label(Label::from(tl!("Correct TWo INitial CApitals").to_string())).show(ui);
        Checkbox::new(Bind::bound(&mut self.options.cap_sentences))
            .label(Label::from(tl!("Capitalize first letter of sentences").to_string()))
            .show(ui);
        if clicked(&Button::new(Label::from(tl!("Exceptions…").to_string())).show(ui)) {
            self.show_exceptions = !self.show_exceptions;
        }
        if self.show_exceptions {
            self.exceptions(ui);
        }
        Checkbox::new(Bind::bound(&mut self.options.cap_cells))
            .label(Label::from(tl!("Capitalize first letter of table cells").to_string()))
            .show(ui);
        Checkbox::new(Bind::bound(&mut self.options.cap_days)).label(Label::from(tl!("Capitalize names of days").to_string())).show(ui);
        Checkbox::new(Bind::bound(&mut self.options.caps_lock))
            .label(Label::from(tl!("Correct accidental usage of cAPS LOCK key").to_string()))
            .show(ui);
        Checkbox::new(Bind::bound(&mut self.options.replace_text)).label(Label::from(tl!("Replace text as you type").to_string())).show(ui);
        Checkbox::new(Bind::bound(&mut self.options.cap_pronoun_i))
            .label(Label::from(tl!("Capitalize standalone English i to I").to_string()))
            .show(ui);
        Row::new().show(ui, |ui, _| {
            Field::new(Label::from(tl!("Replace:").to_string())).show(ui, |ui, _| {
                TextField::new(Label::from(tl!("Replace:").to_string()), Bind::bound(&mut self.from)).show(ui);
            });
            Field::new(Label::from(tl!("With:").to_string())).show(ui, |ui, _| {
                TextField::new(Label::from(tl!("With:").to_string()), Bind::bound(&mut self.to)).show(ui);
            });
        });
        // The list, filtered to what's typed in Replace (as Word scrolls to it).
        let list = self.options.list();
        let typed = self.from.trim().to_lowercase();
        let shown: Vec<(String, String)> = list
            .iter()
            .filter(|(a, _, _)| typed.is_empty() || a.to_lowercase().starts_with(&typed))
            .take(500)
            .map(|(a, b, _)| (a.clone(), b.clone()))
            .collect();
        if let Some(key) = list_table(ui, tl!("Replace:"), &shown, true, true)
            && let Some((a, b)) = shown.iter().find(|(a, _)| *a == key)
        {
            self.from = a.clone();
            self.to = b.clone();
        }
        let exists = list.iter().any(|(a, _, _)| *a == self.from);
        let same = list.iter().any(|(a, b, _)| *a == self.from && *b == self.to);
        let can_add = !self.from.trim().is_empty() && !same;
        Row::new().show(ui, |ui, _| {
            let name = if exists { tl!("Replace") } else { tl!("Add") };
            if clicked(&Button::new(Label::from(name.to_string())).enabled(can_add).show(ui)) {
                let edit = ListEdit::Entry(json!({"add": {"from": self.from, "to": self.to}}));
                self.pending.push(edit);
            }
            if clicked(&Button::new(Label::from(tl!("Delete").to_string())).enabled(exists).show(ui)) {
                let edit = ListEdit::Entry(json!({"delete": self.from}));
                self.pending.push(edit);
            }
        });
    }

    /// The exceptions editor under the Exceptions… button.
    fn exceptions(&mut self, ui: &mut Ui) {
        GroupBox::new(Label::from(tl!("Exceptions…").to_string()), None).show(ui, |ui, _| {
            Checkbox::new(Bind::bound(&mut self.options.auto_add_first_letter))
                .label(Label::from(tl!("Automatically add words to list (First Letter)").to_string()))
                .show(ui);
            Checkbox::new(Bind::bound(&mut self.options.auto_add_initial_caps))
                .label(Label::from(tl!("Automatically add words to list (INitial CAps)").to_string()))
                .show(ui);
            let list = self.options.exception_list();
            let rows: Vec<(String, String)> = list.iter().map(|e| (e.clone(), String::new())).collect();
            if let Some(picked) = list_table(ui, tl!("Don't capitalize after:"), &rows, false, true) {
                self.exception = picked;
            }
            TextField::new(Label::from(tl!("Don't capitalize after:").to_string()), Bind::bound(&mut self.exception)).show(ui);
            let known = list.contains(&self.exception.trim().to_lowercase());
            let can_add = !self.exception.trim().is_empty() && !known;
            Row::new().show(ui, |ui, _| {
                if clicked(&Button::new(Label::from(tl!("Add").to_string())).enabled(can_add).show(ui)) {
                    let edit = ListEdit::Exception(json!({"addException": self.exception}));
                    self.pending.push(edit);
                }
                if clicked(&Button::new(Label::from(tl!("Delete").to_string())).enabled(known).show(ui)) {
                    let edit = ListEdit::Exception(json!({"deleteException": self.exception}));
                    self.pending.push(edit);
                }
            });
        });
    }

    /// The AutoFormat As You Type page.
    fn autoformat_tab(&mut self, ui: &mut Ui) {
        let o = &mut self.options;
        GroupBox::new(Label::from(tl!("Replace as you type").to_string()), None).show(ui, |ui, _| {
            Checkbox::new(Bind::bound(&mut o.smart_quotes)).label(Label::from(tl!("Smart quotes instead of straight quotes").to_string())).show(ui);
            Checkbox::new(Bind::bound(&mut o.fractions)).label(Label::from(tl!("Fractions (1/2) as fraction characters (½)").to_string())).show(ui);
            Checkbox::new(Bind::bound(&mut o.ordinals)).label(Label::from(tl!("Ordinals (1st) as superscript").to_string())).show(ui);
            Checkbox::new(Bind::bound(&mut o.bold_italic)).label(Label::from(tl!("*Bold* and _italic_ as real formatting").to_string())).show(ui);
            Checkbox::new(Bind::bound(&mut o.dashes)).label(Label::from(tl!("Hyphens (--) as dashes (—)").to_string())).show(ui);
            Checkbox::new(Bind::bound(&mut o.links)).label(Label::from(tl!("Internet addresses as links").to_string())).show(ui);
            Checkbox::new(Bind::bound(&mut o.double_space_period)).label(Label::from(tl!("Add a period with double-space").to_string())).show(ui);
        });
        GroupBox::new(Label::from(tl!("Apply as you type").to_string()), None).show(ui, |ui, _| {
            Checkbox::new(Bind::bound(&mut o.bullets)).label(Label::from(tl!("Automatic bulleted lists").to_string())).show(ui);
            Checkbox::new(Bind::bound(&mut o.numbering)).label(Label::from(tl!("Automatic numbered lists").to_string())).show(ui);
            Checkbox::new(Bind::bound(&mut o.border_lines)).label(Label::from(tl!("Border lines").to_string())).show(ui);
            Checkbox::new(Bind::bound(&mut o.heading_styles)).label(Label::from(tl!("Built-in Heading styles").to_string())).show(ui);
        });
        GroupBox::new(Label::from(tl!("Automatically as you type").to_string()), None).show(ui, |ui, _| {
            Checkbox::new(Bind::bound(&mut o.tab_indent))
                .label(Label::from(tl!("Set left- and first-indent with tabs and backspaces").to_string()))
                .show(ui);
        });
    }

    /// The Math AutoCorrect page: each `\name` with its character, filtered by the typed prefix.
    fn math_tab(&mut self, ui: &mut Ui) {
        Text::new(Label::from(tl!("In equations, typing a name after a backslash replaces it with its symbol.").to_string())).show(ui);
        Field::new(Label::from(tl!("Replace:").to_string())).show(ui, |ui, _| {
            TextField::new(Label::from(tl!("Replace:").to_string()), Bind::bound(&mut self.math_filter)).show(ui);
        });
        let filter = self.math_filter.trim().trim_start_matches('\\').to_string();
        let rows: Vec<(String, String)> = wordcraft_doc::math_symbols::SYMBOLS
            .iter()
            .filter(|(n, _)| filter.is_empty() || n.starts_with(filter.as_str()))
            .map(|(name, c)| (format!("\\{name}"), c.to_string()))
            .collect();
        list_table(ui, tl!("Replace:"), &rows, true, false);
    }
}

impl WordForm for AutoCorrectForm {
    fn key(&self) -> &'static str {
        "autoCorrect"
    }

    fn title(&self) -> Label {
        Label::from(tl!("AutoCorrect").to_string())
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        Stack::new().show(ui, |ui, _| {
            let source = keyed(&TABS, |t: &u8| *t);
            let strip = TabStrip::new(Label::from(tl!("AutoCorrect Options").to_string()))
                .kind(TabKind::Text)
                .shown(self.tab)
                .natural_height(true)
                .show_items(ui, &source, &mut |key, _| Tab::new(tab_name(*key)));
            for event in strip.response.events {
                if let CollectionEvent::Selection { change: SelectionChange::Set(keys), .. } = event
                    && let Some(key) = keys.into_iter().last()
                {
                    self.tab = key.min(2);
                }
            }
            match self.tab {
                0 => self.autocorrect_tab(ui),
                1 => self.autoformat_tab(ui),
                _ => self.math_tab(ui),
            }
            if !self.message.is_empty() {
                Notice::new(Tone::Bad, Label::from(self.message.clone())).layout(NoticeLayout::Inline).show(ui);
            }
        });
        true
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("tools.autocorrect".to_string(), self.params())]
    }
}

#[cfg(test)]
mod tests {
    use egui::vec2;
    use serde_json::json;
    use wordcraft_engine::Session;

    use super::*;
    use crate::{Services, WordApp};

    fn app(text: &str) -> WordApp {
        WordApp::new(Session::new(wordcraft_doc::Document::from_text(text)), Services::default())
    }

    #[test]
    fn autocorrect_entries_persist_in_prefs_and_junk_is_ignored() {
        let mut a = app("");
        a.run("tools.autocorrect", json!({"add": {"from": "brb", "to": "be right back"}, "capDays": false})).unwrap();
        let saved = serde_json::to_string(&a.prefs()).unwrap();
        let mut b = app("");
        b.apply_prefs(serde_json::from_str(&saved).unwrap());
        assert_eq!(b.session.prefs.autocorrect.replacement("brb").as_deref(), Some("be right back"));
        assert!(!b.session.prefs.autocorrect.cap_days);
        for c in "brb ".chars() {
            b.session.run("text.insert", &json!({"text": c.to_string()})).unwrap();
        }
        assert_eq!(b.session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Be right back ");
        // A damaged AutoCorrect section reads as the defaults; the rest of the file still loads.
        let mut v: Value = serde_json::from_str(&saved).unwrap();
        v["editing"]["autocorrect"] = json!({"entries": 7, "capDays": "x"});
        v["author"] = json!("Ada");
        let mut c = app("");
        c.apply_prefs(serde_json::from_value(v).unwrap());
        assert_eq!(c.session.prefs.autocorrect, AutoCorrectPrefs::default());
        assert_eq!(c.session.author, "Ada");
        // Hostile entries are dropped on load.
        let mut v: Value = serde_json::from_str(&saved).unwrap();
        v["editing"]["autocorrect"]["entries"] = json!([["", "x"], ["ok", "fine"], ["ok", "dup"], ["a\nb", "x"]]);
        let mut d = app("");
        d.apply_prefs(serde_json::from_value(v).unwrap());
        assert_eq!(d.session.prefs.autocorrect.entries, vec![("ok".to_string(), "fine".to_string())]);
    }

    /// #8082: "Capitalize standalone English i to I" off round-trips through `tools.autocorrect`
    /// and the saved prefs (and gates the built-in "i" only); saved prefs predating the key
    /// load as true.
    #[test]
    fn cap_pronoun_i_persists_and_old_prefs_load_as_true() {
        let mut a = app("");
        let result = a.run("tools.autocorrect", json!({"capPronounI": false})).unwrap();
        assert_eq!(result["capPronounI"], json!(false));
        assert!(!a.session.prefs.autocorrect.cap_pronoun_i);
        let saved = serde_json::to_string(&a.prefs()).unwrap();
        let mut b = app("");
        b.apply_prefs(serde_json::from_str(&saved).unwrap());
        assert!(!b.session.prefs.autocorrect.cap_pronoun_i);
        assert_eq!(b.session.prefs.autocorrect.replacement_in("i", true), None);
        assert_eq!(b.session.prefs.autocorrect.replacement_in("teh", true).as_deref(), Some("the"));
        let mut v: Value = serde_json::from_str(&saved).unwrap();
        v["editing"]["autocorrect"].as_object_mut().unwrap().remove("capPronounI");
        let mut c = app("");
        c.apply_prefs(serde_json::from_value(v).unwrap());
        assert!(c.session.prefs.autocorrect.cap_pronoun_i, "prefs without the key load as true");
    }

    /// #2848 through the real dialog: tick "Add a period with double-space" on the AutoFormat As
    /// You Type tab, press OK, and a double Space typed in the page makes a period.
    #[test]
    fn the_double_space_option_is_set_in_the_dialog_and_works_when_typing() {
        use egui_kittest::kittest::Queryable;
        let mut app = app("");
        app.run("tools.autocorrect", json!({})).unwrap();
        let mut h = crate::test_harness::builder().allow_missing_glyphs().with_size(vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        for _ in 0..4 {
            h.step();
        }
        h.get_by_label("AutoFormat As You Type").click();
        for _ in 0..3 {
            h.step();
        }
        h.get_by_label("Add a period with double-space").click();
        for _ in 0..3 {
            h.step();
        }
        h.get_by_label("OK").click();
        for _ in 0..4 {
            h.step();
        }
        assert!(h.state().dialog_host.stack().is_empty(), "OK closes the dialog");
        assert!(h.state().session.prefs.autocorrect.double_space_period, "the option is on");
        let ctx = h.ctx.clone();
        h.state_mut().canvas.focus_page(&ctx);
        for t in ["Hello", " ", " ", "world"] {
            h.event(egui::Event::Text(t.to_string()));
            h.step();
        }
        assert_eq!(h.state().session.doc.plain_text(wordcraft_doc::StoryRef::Body), "Hello. world");
    }

    /// #8082 through the real dialog: untick "Capitalize standalone English i to I" on the
    /// AutoCorrect tab, press OK, and the pref is off.
    #[test]
    fn cap_pronoun_i_off_is_set_in_the_dialog() {
        use egui_kittest::kittest::Queryable;
        let mut app = app("");
        app.run("tools.autocorrect", json!({})).unwrap();
        assert!(app.session.prefs.autocorrect.cap_pronoun_i, "on by default");
        let mut h = crate::test_harness::builder().allow_missing_glyphs().with_size(vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        for _ in 0..4 {
            h.step();
        }
        h.get_by_label("Capitalize standalone English i to I").click();
        for _ in 0..3 {
            h.step();
        }
        h.get_by_label("OK").click();
        for _ in 0..4 {
            h.step();
        }
        assert!(h.state().dialog_host.stack().is_empty(), "OK closes the dialog");
        assert!(!h.state().session.prefs.autocorrect.cap_pronoun_i, "the option is off");
    }

    /// #3036: the Replace list says so when the filter matches nothing instead of going blank.
    #[test]
    fn the_autocorrect_list_says_when_the_filter_matches_nothing() {
        let mut app = app("");
        app.session.prefs.autocorrect.entries.push(("brb".to_string(), "be right back".to_string()));
        app.run("tools.autocorrect", json!({})).unwrap();
        fn texts(h: &egui_kittest::Harness<'_, WordApp>) -> Vec<String> {
            fn extract(shape: &egui::Shape, out: &mut Vec<String>) {
                match shape {
                    egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
                    egui::Shape::Vec(v) => v.iter().for_each(|s| extract(s, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for clipped in &h.output().shapes {
                extract(&clipped.shape, &mut out);
            }
            out
        }
        let mut h = crate::test_harness::builder().allow_missing_glyphs().with_size(vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        for _ in 0..4 {
            h.step();
        }
        assert!(!texts(&h).iter().any(|t| t.contains("(none)")), "entries show, no hint");
        if let Some(host) = h.state_mut().dialog_host.get_mut::<FormHost<AutoCorrectForm>>() {
            host.form_mut().from = "zzz".to_string();
        } else {
            panic!("the AutoCorrect form is open");
        }
        for _ in 0..2 {
            h.step();
        }
        assert!(texts(&h).iter().any(|t| t.contains("(none)")), "no matches: the hint shows");
    }

    /// #6046: Compare › More shows "Show changes at:" and its two choices each on one line. The
    /// column is not the grid's last, so it first gets the grid's minimum cell width; wrapped to
    /// that, its text broke after every few letters and the column stayed that narrow.
    #[test]
    fn compare_more_keeps_the_show_changes_at_column_on_one_line() {
        use egui_kittest::kittest::Queryable;
        let mut app = app("Original text.");
        app.run("review.compare", json!({})).unwrap();
        let mut h = crate::test_harness::builder().allow_missing_glyphs().with_size(vec2(1440.0, 900.0)).build_ui_state(
            |ui, app: &mut WordApp| {
                let ctx = ui.ctx().clone();
                app.logic(&ctx);
                app.ui(ui);
            },
            app,
        );
        h.run_steps(4);
        h.get_by_label("More >>").click();
        h.run_steps(4);
        let one_line = h.get_by_label("New document").rect().height();
        for label in ["Word level", "Character level"] {
            let r = h.get_by_label(label).rect();
            assert!(r.height() <= one_line + 1.0, "{label} wraps: {r:?}, one line is {one_line}");
        }
        fn find_galley<'a>(shape: &'a egui::Shape, text: &str) -> Option<&'a std::sync::Arc<egui::Galley>> {
            match shape {
                egui::Shape::Text(t) if t.galley.text() == text => Some(&t.galley),
                egui::Shape::Vec(v) => v.iter().find_map(|s| find_galley(s, text)),
                _ => None,
            }
        }
        let galley = h.output().shapes.iter().find_map(|s| find_galley(&s.shape, "Show changes at:")).expect("Show changes at: text galley");
        assert_eq!(galley.rows.len(), 1, "Show changes at: must be on one line, but has {} rows", galley.rows.len());
        // The next column starts after the widest of them.
        let (left, right) = (h.get_by_label("Character level").rect(), h.get_by_label("Show changes in:").rect());
        assert!(right.left() >= left.right(), "the columns overlap: {left:?} {right:?}");
    }

    #[test]
    fn compare_word_level_leaves_the_level_to_the_engine() {
        let mut form = CompareForm { revised: "revised.docx".into(), ..CompareForm::default() };
        assert_eq!(form.params().unwrap().get("level"), None);
        form.character_level = true;
        assert_eq!(form.params().unwrap()["level"], "character");
    }

    #[test]
    fn compare_status_message_surfaces_not_honoured_limitations() {
        assert_eq!(compare_status_message(&json!({"changes": 3, "notHonoured": []})), "Compared: 3 changes");
        assert_eq!(compare_status_message(&json!({"changes": 1, "notHonoured": ["moves", "comments"]})), "Compared: 1 changes");
        assert_eq!(compare_status_message(&json!({"changes": 0, "notHonoured": ["moves", "tables"]})), "Compared: 0 changes (not compared: Tables)");
        assert_eq!(
            compare_status_message(&json!({"changes": 2, "notHonoured": ["tables", "level"]})),
            "Compared: 2 changes (not compared: Tables, Character level)"
        );
    }
}
