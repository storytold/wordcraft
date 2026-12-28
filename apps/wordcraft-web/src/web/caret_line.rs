//! Text for the browser live region. Follow the laid-out line, not the paragraph's
//! raw text (which would include hidden runs and field placeholders).
use std::sync::{Arc, Weak};

use wordcraft_doc::Pos;
use wordcraft_engine::Session;
use wordcraft_engine::layout::{DocLayout, Placed, para::ClKind};

#[derive(Default)]
pub(crate) struct CaretLine {
    layout: Weak<DocLayout>,
    caret: Option<(Pos, usize)>,
    shown: Option<(u64, Pos, String)>,
}

impl CaretLine {
    /// None leaves the DOM alone. An empty string clears the last document's text.
    pub fn update(&mut self, s: &mut Session, focused: bool) -> Option<String> {
        if !focused {
            self.caret = None;
            return self.shown.take().map(|_| String::new());
        }
        let layout = s.layout();
        let pos = &s.sel.focus;
        let weak = Arc::downgrade(&layout);
        if self.layout.ptr_eq(&weak) && self.caret.as_ref().is_some_and(|(p, page)| p == pos && *page == s.page_hint) {
            return None;
        }
        self.layout = weak;
        self.caret = Some((pos.clone(), s.page_hint));
        let next = displayed_line(s, &layout, pos).map(|(start, text)| (s.document_id(), start, text));
        if next == self.shown {
            return None;
        }
        self.shown = next;
        Some(self.shown.as_ref().map(|(_, _, text)| text.clone()).unwrap_or_default())
    }
}

fn displayed_line(s: &Session, layout: &DocLayout, pos: &Pos) -> Option<(Pos, String)> {
    let source = s.doc.para_at(pos)?;
    let page = layout.pages.get(layout.caret_on(pos, s.page_hint)?.page)?;
    for item in page.items.iter().chain(&page.header).chain(&page.footer) {
        let Placed::Lines { story, path, para, l0, l1, .. } = item else { continue };
        if *story != pos.story || *path != pos.path {
            continue;
        }
        let index = para.line_of(pos.off);
        if index < *l0 || index >= *l1 {
            continue;
        }
        let line = para.lines.get(index)?;
        let mut text = String::new();
        // Keep even a very long unbroken line or expanded field bounded.
        let mut remaining = 2048;
        'line: for k in line.c0..line.c1 {
            let cluster = para.clusters.get(k)?;
            if cluster.kind == ClKind::Marker {
                continue;
            }
            let shown = para.shown.binary_search_by_key(&k, |p| p.0).ok().and_then(|i| para.shown.get(i));
            let part = match (shown, cluster.kind) {
                (Some((_, value, _)), _) => value.as_str(),
                (_, ClKind::Text | ClKind::Space) => source.text.get(cluster.start..cluster.end)?,
                (_, ClKind::Tab) => "\t",
                _ => continue,
            };
            for ch in part.chars() {
                if remaining == 0 {
                    text.push('…');
                    break 'line;
                }
                text.push(ch);
                remaining -= 1;
            }
        }
        let text = if text.trim().is_empty() { wordcraft_ui_egui::i18n::t("Blank line") } else { text.trim() };
        return Some((Pos { off: line.start, ..pos.clone() }, text.to_owned()));
    }
    None
}
