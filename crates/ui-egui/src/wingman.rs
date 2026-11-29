//! Bounded reads and user-facing commands against the open WordCraft document.
use crate::WordApp;
use craft_wingman::{Host, Tool, commands::Action};
use serde_json::{Value, json};
use wordcraft_doc::{Block, Blocks};

impl WordApp {
    pub(crate) fn wingman_launcher(&mut self, ui: &mut egui::Ui) -> egui::Response {
        let button = craft_wingman::commands::launcher(ui, self.wingman_open, "Wingman");
        if button.clicked() {
            self.wingman_open = !self.wingman_open;
            if !self.wingman_open {
                self.wingman.close();
            }
        }
        button
    }

    pub(crate) fn wingman_pane(&mut self, ui: &mut egui::Ui) {
        if !self.ui.show_wingman {
            if self.wingman_open {
                self.wingman.close();
                self.wingman_open = false;
            }
            return;
        }
        if !self.wingman_open || !self.has_document() {
            return;
        }
        let mut wingman = std::mem::take(&mut self.wingman);
        egui::Panel::right("wingman-pane").resizable(true).default_size(350.0).size_range(230.0..=720.0).show(ui, |ui| {
            wingman.show(ui, self);
        });
        self.wingman = wingman;
    }
}

const COMMANDS: &[Action] = &[
    Action::new("document.readBlocks", "Document", false, "start?:index limit?:index"),
    Action::new("document.searchBody", "Document", false, "text:text start?:index"),
    Action::new("document.comments", "Review", false, "start?:index"),
    Action::new("edit.find", "Navigation", true, "text:text"),
    Action::new("select.range", "Navigation", true, "anchor:object focus:object"),
    Action::new("text.insert", "Edit", true, "text:text"),
    Action::new("edit.replaceAll", "Edit", true, "text:text with:text"),
    Action::new("para.style", "Paragraph", true, "style:string"),
    Action::new("para.align", "Paragraph", true, "value:string"),
    Action::new("para.bullets", "Paragraph", true, "off?:boolean"),
    Action::new("para.numbering", "Paragraph", true, "off?:boolean"),
    Action::new("format.bold", "Font", true, "value?:boolean"),
    Action::new("format.italic", "Font", true, "value?:boolean"),
    Action::new("format.font", "Font", true, "name:string"),
    Action::new("format.size", "Font", true, "size:number"),
    Action::new("format.color", "Font", true, "color:string"),
    Action::new("insert.table", "Tables", true, "rows:index cols:index"),
    Action::new("table.insertRowBelow", "Tables", true, ""),
    Action::new("table.insertColumnRight", "Tables", true, ""),
    Action::new("review.newComment", "Review", true, "text:text"),
    Action::new("review.reply", "Review", true, "id:index text:text"),
];

fn custom_description(id: &str) -> Option<&'static str> {
    match id {
        "document.readBlocks" => Some("Read body paragraphs or table rows at zero-based block indices. Up to 32 blocks; use next to page."),
        "document.searchBody" => {
            Some("Find literal text in paragraphs or nested table cells, ignoring case. Results include body block indices. Resume at next.")
        }
        "document.comments" => Some("List review comments including author, resolved state and text, 32 at a time."),
        _ => None,
    }
}

fn block_text(b: &Block, text: &mut String, budget: usize) {
    if text.len() >= budget {
        return;
    }
    match b {
        Block::Para(p) => {
            let plain = p.plain_text();
            let remaining = budget.saturating_sub(text.len());
            let mut end = plain.len().min(remaining);
            while !plain.is_char_boundary(end) {
                end -= 1;
            }
            text.push_str(&plain[..end]);
        }
        Block::Table(t) => {
            for row in &t.rows {
                for cell in &row.cells {
                    for child in &cell.blocks {
                        if text.len() >= budget {
                            return;
                        }
                        block_text(child, text, budget);
                        text.push(' ');
                    }
                    text.push('\t');
                }
                text.push('\n');
            }
        }
    }
}

/// Find the first matching paragraph in a body block, including tables nested in cells.
fn excerpt(block: &Block, query: &regex::Regex, path: &mut Vec<usize>) -> Option<Value> {
    match block {
        Block::Para(p) => {
            let text = p.plain_text();
            let hit = query.find(&text)?;
            let from = text.ceil_char_boundary(hit.start().saturating_sub(120));
            let to = text.floor_char_boundary((hit.end() + 240).min(from + 2048).min(text.len()));
            Some(json!({"block":path[0],"path":path,"excerpt":&text[from..to]}))
        }
        Block::Table(t) => {
            for (r, row) in t.rows.iter().enumerate() {
                for (c, cell) in row.cells.iter().enumerate() {
                    for (b, child) in cell.blocks.iter().enumerate() {
                        path.extend([r, c, b]);
                        if let Some(found) = excerpt(child, query, path) {
                            return Some(found);
                        }
                        path.truncate(path.len() - 3);
                    }
                }
            }
            None
        }
    }
}

fn block_page(blocks: &Blocks, start: usize, count: usize, query: Option<&regex::Regex>) -> Value {
    let mut found = Vec::new();
    let mut next = start.min(blocks.len());
    for (i, b) in blocks.iter().enumerate().skip(start).take(256) {
        next = i + 1;
        if let Some(query) = query {
            if let Some(hit) = excerpt(b, query, &mut vec![i]) {
                found.push(hit)
            }
        } else {
            let mut text = String::new();
            block_text(b, &mut text, 2048);
            found.push(json!({"block":i,"kind":if b.as_para().is_some() {"paragraph"} else {"table"},"text":text}));
        }
        if found.len() >= count {
            break;
        }
    }
    json!({"blocks":found,"next":(next<blocks.len()).then_some(next),"total":blocks.len()})
}

impl Host for WordApp {
    fn app_name(&self) -> &'static str {
        "WordCraft"
    }

    fn supports_visual(&self) -> bool {
        self.has_document()
    }

    fn visual_png(&self) -> Result<Vec<u8>, String> {
        if !self.has_document() {
            return Err("No document is active".into());
        }
        let layout = self.session.export_layout();
        let (first, _) = self.session.current_pages(&layout);
        let page = layout.pages.get(first).ok_or("No rendered page for the selection")?;
        let size = page.w.max(page.h);
        if !size.is_finite() || size <= 0.0 {
            return Err("Invalid page dimensions".into());
        }
        let img = wordcraft_render::render_page(&self.session.doc, page, (1024.0 / size).min(2.0), &Default::default());
        Ok(img.to_png())
    }

    fn target(&self) -> String {
        format!("{}:{}:{:?}", self.session.document_id(), self.session.rev(), self.session.sel)
    }

    fn tools(&self) -> Vec<Tool> {
        COMMANDS
            .iter()
            .filter_map(|a| {
                if let Some(desc) = custom_description(a.id) {
                    return Some(a.tool(desc));
                }
                let cmd = self.session.registry.get(a.id)?;
                Some(a.tool(&format!("{}. {}", cmd.label, cmd.params)))
            })
            .collect()
    }

    fn reference(&self, name: &str) -> Option<Value> {
        if !self.has_document() {
            return None;
        }
        match name {
            "document" | "editor" => {
                Some(json!({"title":self.title_stem(),"blocks":self.session.doc.body.len(),"comments": self.session.doc.comments.len()}))
            }
            "selection" => Some(json!({"range":self.session.sel,"text":self.session.selected_text().chars().take(8192).collect::<String>()})),
            _ => None,
        }
    }

    fn references(&self) -> &'static [&'static str] {
        &["document", "editor", "selection"]
    }

    fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        if !self.has_document() || self.ui.backstage || !self.dialog_host.is_empty() {
            return Err("Return to the document editor first".into());
        }
        let a = Action::find(COMMANDS, name)?;
        a.validate(args)?;
        let start = args["start"].as_u64().unwrap_or(0) as usize;
        match a.id {
            "document.readBlocks" => Ok(block_page(&self.session.doc.body, start, args["limit"].as_u64().unwrap_or(12).clamp(1, 32) as usize, None)),
            "document.searchBody" => {
                let q = args["text"].as_str().unwrap_or("");
                if q.is_empty() {
                    return Err("Supply nonempty search text".into());
                }
                let pattern = regex::RegexBuilder::new(&regex::escape(q)).case_insensitive(true).build().map_err(|e| e.to_string())?;
                Ok(block_page(&self.session.doc.body, start, 32, Some(&pattern)))
            }
            "document.comments" => {
                let comments = &self.session.doc.comments;
                let rows = comments
                    .iter()
                    .skip(start)
                    .take(32)
                    .map(|(id, c)| {
                        json!({
                            "id":id,"author":c.author,"resolved":c.resolved,
                            "text":self.session.doc.plain_text(wordcraft_doc::StoryRef::Part(c.part)).chars().take(2048).collect::<String>()
                        })
                    })
                    .collect::<Vec<_>>();
                Ok(json!({"comments":rows,"total":comments.len()}))
            }
            _ => {
                if a.id == "insert.table" && (!matches!(args["rows"].as_u64(), Some(1..=100)) || !matches!(args["cols"].as_u64(), Some(1..=63))) {
                    return Err("Use 1–100 rows and 1–63 columns".into());
                }
                // Start and finish the typing group so one Undo cannot remove the user's preceding text.
                self.session.close_typing();
                let mut params = args.clone();
                if matches!(a.id, "edit.find" | "edit.replaceAll") {
                    for key in ["regex", "wildcards", "special", "wholeWord", "matchPrefix", "matchSuffix", "ignorePunct", "ignoreSpace"] {
                        params[key] = false.into();
                    }
                }
                let answer = self.execute(a.id, params);
                self.session.close_typing();
                answer
            }
        }
    }
}
