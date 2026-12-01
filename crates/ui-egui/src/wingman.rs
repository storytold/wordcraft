//! Bounded reads and user-facing commands against the open WordCraft document.
#[cfg(all(test, not(target_arch = "wasm32")))]
mod parity;

use crate::WordApp;
use craft_wingman::{Host, Tool, commands::Action};
use serde_json::{Value, json};
use wordcraft_doc::{Block, Blocks};

mod writing;
pub(crate) use writing::Writing;

impl WordApp {
    pub(crate) fn wingman_tile(&mut self, ui: &mut egui::Ui, band: egui::Rect, compact: bool) {
        let mut tile =
            ui.new_child(egui::UiBuilder::new().id_salt("wingman-ribbon").max_rect(band).layout(egui::Layout::top_down(egui::Align::Center)));
        let button = craft_wingman::commands::ribbon_tile(&mut tile, &mut self.wingman_open, tl!("Wingman").as_ref(), compact);
        if button.clicked() && !self.wingman_open {
            self.wingman.close();
        }
        let key = egui::Id::unique(("wingman-launcher", ui.ctx().viewport_id()));
        ui.data_mut(|d| d.insert_temp(key, button.id));
    }

    pub(crate) fn wingman_pane(&mut self, ui: &mut egui::Ui) {
        if !self.ui.show_wingman || !self.wingman_open {
            return;
        }
        let mut wingman = std::mem::take(&mut self.wingman);
        let max = (ui.available_width() * 0.65).max(160.0);
        let closed = egui::Panel::right("wingman-pane")
            .resizable(true)
            .min_size(195.0f32.min(max))
            .default_size(330.0f32.min(max))
            .max_size(max)
            .frame(egui::Frame::NONE.fill(ui.visuals().panel_fill).inner_margin(8))
            .show(ui, |ui| {
                self.attachment_row(ui);
                wingman.show(ui, self)
            })
            .inner;
        if closed {
            self.wingman_open = false;
            let key = egui::Id::unique(("wingman-launcher", ui.ctx().viewport_id()));
            if let Some(launcher) = ui.data(|d| d.get_temp::<egui::Id>(key)) {
                ui.memory_mut(|m| m.request_focus(launcher));
            }
        }
        self.wingman = wingman;
    }
}

const COMMANDS: &[Action] = &[
    Action::new("document.wordOccurrence", "Document", false, "pointer:string matchCase?:boolean"),
    Action::new("text.insertAtWord", "Edit", true, "pointer:string matchCase?:boolean side:string text:text paragraphs?:boolean"),
    Action::new("text.newParagraph", "Edit", true, ""),
    Action::new("text.lineBreak", "Edit", true, ""),
    Action::new("text.pageBreak", "Edit", true, ""),
    Action::new("review.wordCount", "Review", false, ""),
    Action::new("review.thesaurus", "Review", false, "word?:string"),
    Action::new("picture.useAttachment", "Pictures", true, "use:string width?:number alt?:text fill?:string"),
    Action::new("picture.size", "Pictures", true, "width?:number height?:number lockAspect?:boolean scale?:number original?:boolean"),
    Action::new("picture.crop", "Pictures", true, "left?:number right?:number top?:number bottom?:number width?:number height?:number"),
    Action::new("picture.corrections", "Pictures", true, "brightness?:number contrast?:number sharpen?:number"),
    Action::new("picture.color", "Pictures", true, "mode:string saturation?:number"),
    Action::new("picture.iconColor", "Pictures", true, "color:string"),
    Action::new("picture.effects", "Pictures", true, "effect:string"),
    Action::new("picture.removeBackground", "Pictures", true, "tolerance?:index"),
    Action::new("picture.compress", "Pictures", true, "maxPixels?:index"),
    Action::new("picture.reset", "Pictures", true, ""),
    Action::new("picture.style", "Pictures", true, "style:string"),
    Action::new("picture.transparency", "Pictures", true, "percent:number"),
    Action::new("picture.border", "Pictures", true, "color?:string width?:number"),
    Action::new("object.altText", "Pictures", true, "text?:text title?:text decorative?:boolean"),
    Action::new("arrange.rotate", "Arrange", true, "direction:string"),
    Action::new("arrange.rotation", "Arrange", true, "degrees:number flipH?:boolean flipV?:boolean"),
    Action::new("arrange.wrap", "Arrange", true, "wrap:string"),
    Action::new("arrange.wrapText", "Arrange", true, "side:string"),
    Action::new("arrange.moveWithText", "Arrange", true, "value:boolean"),
    Action::new("arrange.position", "Arrange", true, "preset?:string x?:number y?:number"),
    Action::new("arrange.bounds", "Arrange", true, "width?:number height?:number x?:number y?:number page?:index to?:object"),
    Action::new("arrange.nudge", "Arrange", true, "dx?:number dy?:number"),
    Action::new("arrange.align", "Arrange", true, "value:string"),
    Action::new("arrange.bringForward", "Arrange", true, ""),
    Action::new("arrange.sendBackward", "Arrange", true, ""),
    Action::new("arrange.group", "Arrange", true, ""),
    Action::new("arrange.ungroup", "Arrange", true, ""),
    Action::new("arrange.copyTo", "Arrange", true, "x:number y:number page?:index"),
    Action::new("arrange.selectionPane", "Arrange", false, ""),
    Action::new("select.addObject", "Arrange", true, "index?:index pos?:object"),
    Action::new("select.objects", "Arrange", true, "index?:index"),
    Action::new("design.theme", "Design", true, "name:string"),
    Action::new("design.pageColor", "Design", true, "color:string"),
    Action::new("design.themes", "Design", false, ""),
    Action::new("format.underline", "Font", true, "value?:boolean"),
    Action::new("format.doubleUnderline", "Font", true, "value?:boolean"),
    Action::new("format.wordUnderline", "Font", true, "value?:boolean"),
    Action::new("format.strikethrough", "Font", true, "value?:boolean"),
    Action::new("format.doubleStrikethrough", "Font", true, "value?:boolean"),
    Action::new("format.subscript", "Font", true, "value?:boolean"),
    Action::new("format.superscript", "Font", true, "value?:boolean"),
    Action::new("format.allCaps", "Font", true, "value?:boolean"),
    Action::new("format.smallCaps", "Font", true, "value?:boolean"),
    Action::new("format.hidden", "Font", true, "value?:boolean"),
    Action::new("format.outline", "Font", true, "value?:boolean"),
    Action::new("format.shadow", "Font", true, "value?:boolean"),
    Action::new("format.emboss", "Font", true, "value?:boolean"),
    Action::new("format.engrave", "Font", true, "value?:boolean"),
    Action::new("format.growFont", "Font", true, ""),
    Action::new("format.shrinkFont", "Font", true, ""),
    Action::new("format.clear", "Font", true, ""),
    Action::new("format.resetChar", "Font", true, ""),
    Action::new("para.alignLeft", "Paragraph", true, ""),
    Action::new("para.alignCenter", "Paragraph", true, ""),
    Action::new("para.alignRight", "Paragraph", true, ""),
    Action::new("para.justify", "Paragraph", true, ""),
    Action::new("para.indent", "Paragraph", true, ""),
    Action::new("para.outdent", "Paragraph", true, ""),
    Action::new("para.single", "Paragraph", true, ""),
    Action::new("para.double", "Paragraph", true, ""),
    Action::new("para.oneAndHalf", "Paragraph", true, ""),
    Action::new("para.normal", "Paragraph", true, ""),
    Action::new("para.heading1", "Paragraph", true, ""),
    Action::new("para.heading2", "Paragraph", true, ""),
    Action::new("para.heading3", "Paragraph", true, ""),
    Action::new("para.moveUp", "Paragraph", true, ""),
    Action::new("para.moveDown", "Paragraph", true, ""),
    Action::new("table.distributeColumns", "Tables", true, ""),
    Action::new("table.distributeRows", "Tables", true, ""),
    Action::new("table.insertRowAbove", "Tables", true, ""),
    Action::new("table.insertColumnLeft", "Tables", true, ""),
    Action::new("table.deleteRow", "Tables", true, ""),
    Action::new("table.deleteColumn", "Tables", true, ""),
    Action::new("table.splitTable", "Tables", true, ""),
    Action::new("table.selectTable", "Tables", true, ""),
    Action::new("table.selectCell", "Tables", true, ""),
    Action::new("table.selectColumn", "Tables", true, ""),
    Action::new("table.selectRow", "Tables", true, ""),
    Action::new("document.readBlocks", "Document", false, "start?:index limit?:index"),
    Action::new("document.searchBody", "Document", false, "text:text start?:index"),
    Action::new("document.comments", "Review", false, "start?:index"),
    Action::new("edit.find", "Navigation", true, "text:text"),
    Action::new("select.range", "Navigation", true, "anchor:object focus:object"),
    Action::new("text.insert", "Edit", true, "text:text paragraphs?:boolean"),
    Action::new("edit.replaceAll", "Edit", true, "text:text with:text"),
    Action::new("format.state", "Font", false, ""),
    Action::new("styles.list", "Paragraph", false, ""),
    Action::new("styles.apply", "Paragraph", true, "style:string"),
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
    Action::new("review.editComment", "Review", true, "id:index text:text"),
    Action::new("review.resolveComment", "Review", true, "id:index value:boolean"),
    Action::new("review.deleteComment", "Review", true, "id?:index resolved?:boolean all?:boolean"),
];

fn custom_description(id: &str) -> Option<&'static str> {
    match id {
        "document.wordOccurrence" => {
            Some("Resolve word:N, one-based whole-word occurrence in body paragraphs and nested tables. Returns exact start/end positions.")
        }
        "text.insertAtWord" => Some(
            "Insert immediately before or after word:N. side is before or after. Include desired punctuation/space; paragraphs:true makes newlines real paragraphs. One undo.",
        ),
        "picture.useAttachment" => Some(
            "Use the attached picture: insert at selection, replace selected picture, or background (fill: frame or tile); insert optionally accepts width in points and alt text.",
        ),
        "document.readBlocks" => Some("Read body paragraphs or table rows at zero-based block indices. Up to 32 blocks; use next to page."),
        "document.searchBody" => {
            Some("Find literal text in paragraphs or nested table cells, ignoring case. Results include body block indices. Resume at next.")
        }
        "document.comments" => Some("List review comments including author, resolved state and text, 32 at a time."),
        "review.deleteComment" => Some(
            "Delete a comment and its replies by id, all resolved threads (resolved:true), or every comment (all:true). Choose exactly one scope.",
        ),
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
                        block_text(child, text, budget);
                        if text.len() == budget {
                            return;
                        }
                        text.push(' ');
                    }
                    if text.len() == budget {
                        return;
                    }
                    text.push('\t');
                }
                if text.len() == budget {
                    return;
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
        format!(
            "{}:{}:{:?}:{:?}:{:?}:{:?}:{:?}:{}",
            self.session.document_id(),
            self.session.rev(),
            self.session.sel,
            self.session.also_selected,
            self.session.member,
            self.session.cell_range(),
            self.session.column,
            self.picture_token()
        )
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
            "attachment" => Some(self.image_info()),
            "document" | "editor" => {
                Some(json!({"title":self.title_stem(),"blocks":self.session.doc.body.len(),"comments": self.session.doc.comments.len()}))
            }
            "selection" => Some(json!({"range":self.session.sel,"text":self.session.selected_text().chars().take(8192).collect::<String>()})),
            _ => None,
        }
    }

    fn references(&self) -> &'static [&'static str] {
        &["document", "editor", "selection", "attachment"]
    }

    fn call(&mut self, name: &str, args: &Value) -> Result<Value, String> {
        if !self.has_document() || self.ui.backstage || !self.dialog_host.is_empty() {
            return Err("Return to the document editor first".into());
        }
        let a = Action::find(COMMANDS, name)?;
        a.validate(args)?;
        let start = args["start"].as_u64().unwrap_or(0) as usize;
        match a.id {
            "review.wordCount" => Ok(wordcraft_engine::cmd::review::word_count_snapshot(&mut self.session)),
            "format.state" => Ok(wordcraft_engine::cmd::format::state(&self.session)),
            "styles.list" => Ok(wordcraft_engine::cmd::para::style_list(&self.session)),
            "picture.useAttachment" => self.use_word_picture(args),
            "document.wordOccurrence" => {
                let (start, end) = self.occurrence(args)?;
                Ok(json!({"start":start,"end":end}))
            }
            "text.insertAtWord" => {
                let (start, end) = self.occurrence(args)?;
                let at = match args["side"].as_str() {
                    Some("after") => end,
                    Some("before") => start,
                    _ => return Err("Use before or after.".into()),
                };
                self.session.close_typing();
                let r = self.execute(
                    "text.insertAtPosition",
                    json!({"at":at,"text":args["text"],"paragraphs":args["paragraphs"].as_bool().unwrap_or(false),"raw":true}),
                );
                self.session.close_typing();
                r
            }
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
                if a.id == "review.deleteComment" {
                    let scopes = [args["id"].is_u64(), args["resolved"] == true, args["all"] == true];
                    if scopes.into_iter().filter(|v| *v).count() != 1 {
                        return Err("Choose one comment id, resolved:true, or all:true.".into());
                    }
                }
                if a.id == "design.pageColor" && args["color"].as_str().and_then(wordcraft_doc::props::Rgb::parse).is_none() {
                    return Err("Use an RGB hex color".into());
                }
                if a.id == "insert.table" && (!matches!(args["rows"].as_u64(), Some(1..=100)) || !matches!(args["cols"].as_u64(), Some(1..=63))) {
                    return Err("Use 1–100 rows and 1–63 columns".into());
                }
                let mut params = args.clone();
                if matches!(a.id, "edit.find" | "edit.replaceAll") {
                    for key in ["regex", "wildcards", "special", "wholeWord", "matchPrefix", "matchSuffix", "ignorePunct", "ignoreSpace"] {
                        params[key] = false.into();
                    }
                }
                if !a.writes() {
                    return self.execute(a.id, params);
                }
                // An agent edit has its own undo group; inspecting must not split the user's typing.
                self.session.close_typing();
                let answer = self.execute(a.id, params);
                self.session.close_typing();
                answer
            }
        }
    }
}
