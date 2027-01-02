//! Set As Default and the Normal template (#4237, ADR 0002): the commands that save formatting
//! for new documents (Design › Set as Default, the Font, Paragraph and Page Setup dialogs' Set As
//! Default, Modify Style › New documents based on this template), Reset, and
//! [`Session::normal_document`], the one function every new blank document comes from.
//!
//! Each Set As Default takes `"scope": "document" | "new"`. `"document"` changes the open
//! document only; `"new"` (the default) changes the open document too, in the same undo step,
//! then saves the change into the Normal template. The template write itself isn't undone, and
//! a session without a template store (headless, tests) refuses `"new"`.

use serde_json::{Value, json};
use std::sync::Arc;
use wordcraft_doc::Document;
use wordcraft_doc::props::{CharProps, ParaProps};

use super::sel_result;
use crate::normal_template::{self as nt, Part};
use crate::{CmdError, CmdResult, CommandSpec, Session, p};

pub fn specs() -> Vec<CommandSpec> {
    vec![
        CommandSpec::new("format.setDefault", "Set As Default (Font)", "Home › Font › Font", font_default)
            .params(r#"{"props": CharProps (as format.set; text language is left out), "scope"?: "document" (this document only) | "new" (this document and all new documents based on the Normal template; the default)} — the document's default character formatting and the Normal style's"#),
        CommandSpec::new("para.setDefault", "Set As Default (Paragraph)", "Home › Paragraph › Paragraph", para_default)
            .params(r#"{"props": ParaProps (as para.set), "scope"?: "document" (this document only) | "new" (this document and all new documents based on the Normal template; the default)} — the document's default paragraph formatting and the Normal style's"#),
        CommandSpec::new("layout.setDefault", "Set As Default (Page Setup)", "Layout › Page Setup", page_default)
            .params(r#"{"scope"?: "document" (this document only) | "new" (this document and all new documents based on the Normal template; the default)} — the caret's section's paper, orientation, margins, header and footer distance, vertical alignment and different first page, and the document's different odd and even pages and mirrored margins, for new documents ("document" changes nothing: Page Setup's OK already did)"#)
            .pure(),
        CommandSpec::new("styles.setDefault", "New Documents Based on This Template", "Home › Styles › Modify Style", style_default)
            .params(r#"{"style": string (id or name), "scope"?: "document" (this document only) | "new" (this document and all new documents based on the Normal template; the default)} — the style, with the styles it is based on, its next and linked styles and the lists it uses, saved for new documents ("document" changes nothing)"#)
            .pure(),
        CommandSpec::new("defaults.font", "Default Font for New Documents", "File › Options › General", default_font)
            .params(r#"{} reads the effective Normal font's name and size; {"name"?: string, "size"?: number (1–1638 pt)} updates the supplied values for new documents only"#)
            .pure(),
        CommandSpec::new("defaults.reset", "Reset Default Formatting", "File › Options › Advanced", reset)
            .params(r#"{} — deletes the Normal template: new documents use WordCraft's built-in formatting again. Can't be undone. Open documents don't change."#)
            .pure(),
    ]
}

/// Design › Set as Default: the document's style set, document defaults, theme fonts and
/// colours and paragraph spacing, for new documents.
pub(crate) fn design_default(s: &mut Session, v: &Value) -> CmdResult {
    if scope_is_new(v)? {
        let doc = Box::new(s.doc.clone());
        queue(s, TemplateEdit::Design(doc))?;
        s.status = "These settings will be used for new documents.".into();
    }
    done(s, v)
}

/// `scope`: true for all new documents (the default), false for this document only.
fn scope_is_new(v: &Value) -> Result<bool, CmdError> {
    match v.get("scope") {
        None | Some(Value::Null) => Ok(true),
        Some(Value::String(x)) if x == "new" => Ok(true),
        Some(Value::String(x)) if x == "document" => Ok(false),
        Some(_) => Err(CmdError::Params(r#"`scope` must be "document" or "new""#.into())),
    }
}

fn done(s: &Session, v: &Value) -> CmdResult {
    let mut r = sel_result(s)?;
    if let Some(o) = r.as_object_mut() {
        o.insert("scope".into(), json!(if scope_is_new(v)? { "new" } else { "document" }));
    }
    Ok(r)
}

/// A change waiting for the Normal template. A Set As Default queues it; [`Session::run`] writes
/// the queue once the command has succeeded, passed Restrict Editing's post-check and finished its
/// after-command hooks, so a refused or failed command never leaves its change in the template
/// (#4237 review, #3721).
pub(crate) enum TemplateEdit {
    Char(CharProps),
    Para(ParaProps),
    /// The page setup on this document's last section and settings.
    Page(Box<Document>),
    /// The whole Design state of this document.
    Design(Box<Document>),
    /// The style with this id, from this document.
    Style(Box<Document>, String),
    /// Reset: back to the built-in formatting. Queued like the others, so a macro's edits keep
    /// their order around it and a failed macro leaves the saved template alone (#4237 review).
    Reset,
}

/// Queue `edit` for the template; refused when the session has none.
fn queue(s: &mut Session, edit: TemplateEdit) -> Result<(), CmdError> {
    if s.normal_store.is_none() {
        return Err(CmdError::Failed("this session has no Normal template (headless or without preferences): use \"scope\": \"document\"".into()));
    }
    s.pending_template.push(edit);
    Ok(())
}

/// Write the queued `edits` into the template, in one read-modify-write; ending on a Reset deletes
/// it instead.
pub(crate) fn commit_template(s: &mut Session, edits: Vec<TemplateEdit>) -> Result<(), CmdError> {
    if matches!(edits.last(), Some(TemplateEdit::Reset)) {
        let store =
            s.normal_store.clone().ok_or_else(|| CmdError::Failed("this session has no Normal template (headless or without preferences)".into()))?;
        return store.reset().map_err(|e| CmdError::Failed(format!("the Normal template couldn't be deleted: {e}")));
    }
    update_template(s, |t| {
        for e in edits {
            match e {
                TemplateEdit::Char(c) => {
                    apply_char(t, &c);
                    nt::mark(t, Part::Styles);
                }
                TemplateEdit::Para(pp) => {
                    apply_para(t, &pp);
                    nt::mark(t, Part::Styles);
                }
                TemplateEdit::Page(from) => {
                    nt::copy_page(t, &from);
                    nt::mark(t, Part::Page);
                }
                TemplateEdit::Design(doc) => {
                    crate::cmd::templates::apply_template_styles(t, &doc);
                    nt::copy_theme(&mut t.settings, &doc.settings);
                    nt::mark(t, Part::Styles);
                    nt::mark(t, Part::Theme);
                }
                TemplateEdit::Style(doc, id) => {
                    crate::cmd::templates::copy_styles(t, &doc, std::slice::from_ref(&id));
                    nt::mark(t, Part::Styles);
                }
                TemplateEdit::Reset => *t = nt::empty(),
            }
        }
    })
}

/// Re-read the template, change it with `f`, write it back. A missing template, or one whose
/// content is damaged, starts from the built-in formatting (a damaged one is replaced). One that
/// can't be read at all (permissions, a sharing violation, too large) fails and writes nothing,
/// so a passing fault never costs the saved defaults.
fn update_template(s: &mut Session, f: impl FnOnce(&mut Document)) -> Result<(), CmdError> {
    let store = s.normal_store.clone().ok_or_else(|| {
        CmdError::Failed("this session has no Normal template (headless or without preferences): use \"scope\": \"document\"".into())
    })?;
    let mut t = match store.load() {
        Ok(Some(bytes)) => nt::parse(&bytes).unwrap_or_else(|e| {
            log::warn!("Normal template unreadable ({e}); replacing it");
            nt::empty()
        }),
        Ok(None) => nt::empty(),
        Err(e) => return Err(CmdError::Failed(format!("the Normal template couldn't be read, so it was left as it was: {e}"))),
    };
    f(&mut t);
    nt::drop_unused_lists(&mut t);
    let bytes = nt::to_bytes(&t).map_err(CmdError::Failed)?;
    store.save(&bytes).map_err(|e| CmdError::Failed(format!("the Normal template couldn't be saved: {e}")))?;
    Ok(())
}

/// The template, if there is one and it reads; a damaged one is reported in the status bar.
fn load_template(s: &mut Session) -> Option<Document> {
    let store = s.normal_store.clone()?;
    // Reading runs outside `Session::run` (start-up, closing the last document), so a panic in the
    // store or the reader is treated like a damaged template instead of ending the app.
    let read = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match store.load() {
        Ok(None) => None,
        Ok(Some(bytes)) => Some(nt::parse(&bytes)),
        Err(e) => Some(Err(e)),
    }))
    .unwrap_or_else(|_| Some(Err("reading it panicked".to_string())))?;
    match read {
        Ok(t) => Some(t),
        Err(e) => {
            log::warn!("Normal template unreadable: {e}");
            s.status = "The Normal template couldn't be read, so this document uses WordCraft's built-in formatting.".into();
            None
        }
    }
}

/// Run `apply` (a template's formatting onto `d`). Like [`load_template`] it runs outside
/// `Session::run` (start-up, closing the last document), and the template is file content, so a
/// panic in it must not end the app or lose the document: `d` goes back as it was (the plain
/// blank document, or the unmodified import) and the status bar says why. False when it did.
fn apply_guarded(s: &mut Session, d: &mut Document, apply: impl FnOnce(&mut Document)) -> bool {
    let backup = d.clone();
    if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| apply(d))).is_ok() {
        return true;
    }
    *d = backup;
    log::warn!("Normal template couldn't be applied (it panicked); using the document without it");
    s.status = "The Normal template couldn't be applied, so this document uses WordCraft's built-in formatting.".into();
    false
}

impl Session {
    /// A new blank document: the built-in one on the region's paper (#838), with the Normal
    /// template's saved formatting on it, written in the saved proofing language (else the
    /// editing language). Every blank document comes from here: start-up (desktop and web), File
    /// › New › Blank, closing the last document, opening an empty file.
    pub fn normal_document(&mut self) -> Document {
        let mut d = self.blank_document();
        if let Some(t) = load_template(self) {
            apply_guarded(self, &mut d, |d| nt::apply_to_blank(d, &t));
        }
        if let Some(lang) = self.prefs.default_language.as_ref().or(self.editing_lang.as_ref()) {
            Arc::make_mut(&mut d.styles).default_chr.lang = Some(lang.clone());
        }
        d
    }

    /// Give a document read from plain text or Markdown the Normal template's formatting
    /// (they carry none of their own) and the saved proofing language.
    pub(crate) fn apply_normal_to_import(&mut self, d: &mut Document) {
        if let Some(t) = load_template(self) {
            apply_guarded(self, d, |d| nt::apply_to_import(d, &t));
        }
        if let Some(lang) = self.prefs.default_language.as_ref().or(self.editing_lang.as_ref()) {
            Arc::make_mut(&mut d.styles).default_chr.lang = Some(lang.clone());
        }
    }
}

/// The character formatting a default may carry: no style, link, revision or language.
fn char_patch(v: &Value) -> Result<CharProps, CmdError> {
    let mut c: CharProps = serde_json::from_value(v.get("props").cloned().unwrap_or(Value::Null)).map_err(|e| CmdError::Params(e.to_string()))?;
    c.style = None;
    c.link = None;
    c.ins = None;
    c.del = None;
    c.fmt_change = None;
    c.lang = None;
    c.lang_ea = None;
    c.lang_bidi = None;
    let size = |x: f32| if x.is_finite() { x.clamp(1.0, 1638.0) } else { wordcraft_doc::props::DEFAULT_FONT_SIZE };
    c.size = c.size.map(size);
    c.size_cs = c.size_cs.map(size).or(c.size);
    c.bold_cs = c.bold_cs.or(c.bold);
    c.italic_cs = c.italic_cs.or(c.italic);
    Ok(c)
}

fn apply_char(d: &mut Document, c: &CharProps) {
    let styles = Arc::make_mut(&mut d.styles);
    styles.default_chr.overlay(c);
    if let Some(n) = styles.get_mut("Normal") {
        n.chr.overlay(c);
    }
}

/// Options reads the same Normal font that File › New will actually use. A write queues
/// only the supplied properties on that template, without applying them to the open document.
fn default_font(s: &mut Session, v: &Value) -> CmdResult {
    let fields = v.as_object().ok_or_else(|| CmdError::Params("expected an object".into()))?;
    if let Some(key) = fields.keys().find(|k| !matches!(k.as_str(), "name" | "size")) {
        return Err(CmdError::Params(format!("unknown default font parameter: {key}")));
    }
    let name = super::format::font_name(v, "name")?;
    if name.as_ref().is_some_and(|name| name.chars().any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))) {
        return Err(CmdError::Params("Font name contains invalid characters".into()));
    }
    let size = v.get("size").map(|_| super::format::font_size(v)).transpose()?;
    if name.is_none() && size.is_none() {
        let doc = s.normal_document();
        let font = doc.styles.resolve_char(Some("Normal"), &Default::default());
        return Ok(json!({"name": font.font, "size": font.size, "canPersist": s.normal_store.is_some()}));
    }
    if s.normal_store.is_none() {
        return Err(CmdError::Failed("This session has no Normal template store for new documents".into()));
    }
    let east_asia = name.clone().filter(|n| super::format::is_east_asian_font(n));
    let props = CharProps { font: name.clone(), font_cs: name.clone(), font_ea: east_asia, size, size_cs: size, ..Default::default() };
    queue(s, TemplateEdit::Char(props))?;
    s.status = "New documents will use this font.".into();
    Ok(json!({"name": name, "size": size}))
}

/// Font › Set As Default.
fn font_default(s: &mut Session, v: &Value) -> CmdResult {
    let all = scope_is_new(v)?;
    let c = char_patch(v)?;
    apply_char(&mut s.doc, &c);
    crate::cmd::para::touch_all(s);
    if all {
        queue(s, TemplateEdit::Char(c))?;
        s.status = "New documents will use this font.".into();
    }
    done(s, v)
}

/// The paragraph formatting a default may carry: no style, list, frame or revision (formatting
/// or numbering change).
fn para_patch(v: &Value) -> Result<ParaProps, CmdError> {
    let mut pp: ParaProps = serde_json::from_value(v.get("props").cloned().unwrap_or(Value::Null)).map_err(|e| CmdError::Params(e.to_string()))?;
    pp.style = None;
    pp.numbering = None;
    pp.frame = None;
    pp.fmt_change = None;
    pp.num_change = None;
    pp.drop_cap = None;
    Ok(pp)
}

fn apply_para(d: &mut Document, pp: &ParaProps) {
    let styles = Arc::make_mut(&mut d.styles);
    styles.default_para.overlay(pp);
    if let Some(n) = styles.get_mut("Normal") {
        n.para.overlay(pp);
    }
}

/// Paragraph › Set As Default.
fn para_default(s: &mut Session, v: &Value) -> CmdResult {
    let all = scope_is_new(v)?;
    let pp = para_patch(v)?;
    apply_para(&mut s.doc, &pp);
    crate::cmd::para::touch_all(s);
    if all {
        queue(s, TemplateEdit::Para(pp))?;
        s.status = "New documents will use this paragraph formatting.".into();
    }
    done(s, v)
}

/// Page Setup › Set As Default: the caret's section's page setup.
fn page_default(s: &mut Session, v: &Value) -> CmdResult {
    if scope_is_new(v)? {
        // The caret's section from any story: a header, footnote or text box finds the section
        // it belongs to, as the Page Setup dialog does.
        let mut from = Document::new();
        nt::page_setup_onto(&mut from.last_section, &crate::cmd::page::sect(s));
        from.settings.even_odd_headers = s.doc.settings.even_odd_headers;
        from.settings.mirror_margins = s.doc.settings.mirror_margins;
        queue(s, TemplateEdit::Page(Box::new(from)))?;
        s.status = "New documents will use this page setup.".into();
    }
    done(s, v)
}

/// Modify Style › New documents based on this template.
fn style_default(s: &mut Session, v: &Value) -> CmdResult {
    let name = p::req_str(v, "style")?;
    let st = s
        .doc
        .styles
        .get(name)
        .or_else(|| s.doc.styles.styles.iter().find(|st| st.name.eq_ignore_ascii_case(name)))
        .ok_or_else(|| CmdError::Params(format!("no style `{name}`")))?;
    let id = st.id.clone();
    if scope_is_new(v)? {
        let doc = Box::new(s.doc.clone());
        queue(s, TemplateEdit::Style(doc, id))?;
        s.status = "New documents will use this style.".into();
    }
    done(s, v)
}

/// File › Options › Advanced › Reset: delete the template, once the command (or the macro it is
/// in) has succeeded.
fn reset(s: &mut Session, _: &Value) -> CmdResult {
    if s.normal_store.is_none() {
        return Err(CmdError::Failed("this session has no Normal template (headless or without preferences)".into()));
    }
    s.pending_template.push(TemplateEdit::Reset);
    s.status = "New documents will use WordCraft's built-in formatting.".into();
    Ok(json!({"reset": true}))
}

#[cfg(test)]
mod apply_guard_tests {
    use super::*;

    /// Applying a template can't panic that we know of (every step is bounded, `get`-based or
    /// plain assignment), so this guard is defence in depth: the test forces a panic part-way
    /// through and checks the document comes back untouched and the user is told.
    #[test]
    fn a_panic_applying_the_template_leaves_the_document_as_it_was() {
        let mut s = Session::new(Document::new());
        let mut d = s.blank_document();
        let before = d.clone();
        let ok = apply_guarded(&mut s, &mut d, |d| {
            d.last_section.margin_left = 1.0;
            Arc::make_mut(&mut d.styles).default_chr.size = Some(99.0);
            panic!("hostile template");
        });
        assert!(!ok);
        assert_eq!(d.last_section.margin_left, before.last_section.margin_left);
        assert_eq!(d.styles.default_chr.size, before.styles.default_chr.size);
        assert!(s.status.contains("Normal template couldn't be applied"), "{}", s.status);
    }

    #[test]
    fn a_template_that_applies_cleanly_is_kept() {
        let mut s = Session::new(Document::new());
        let mut d = s.blank_document();
        assert!(apply_guarded(&mut s, &mut d, |d| d.last_section.margin_left = 1.0));
        assert_eq!(d.last_section.margin_left, 1.0);
    }
}
