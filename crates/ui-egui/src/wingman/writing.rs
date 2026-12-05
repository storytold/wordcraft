use super::{Host, Value, WordApp, json};
use craft_wingman::Suggestions;
use std::{fs::File, io::Read, path::Path};
use wordcraft_doc::{Pos, StoryRef};
#[derive(Default)]
pub(crate) struct Writing {
    target: String,
    job: Option<Suggestions>,
    options: Vec<String>,
    note: String,
    picture: Option<(u64, String, Vec<u8>)>,
    revision: u64,
}
const MAX: u64 = 16 * 1024 * 1024;

impl WordApp {
    pub(super) fn picture_token(&self) -> u64 {
        self.writing.revision
    }
    pub(super) fn image_info(&self) -> Value {
        self.writing
            .picture
            .as_ref()
            .filter(|p| p.0 == self.session.document_id())
            .map(|(_, name, bytes)| json!({"name":name,"bytes":bytes.len()}))
            .unwrap_or(Value::Null)
    }
    pub(super) fn attachment_row(&mut self, ui: &mut egui::Ui) {
        if self.writing.picture.as_ref().is_some_and(|p| p.0 != self.session.document_id()) {
            self.writing.picture = None;
        }
        ui.horizontal_wrapped(|ui| {
            if ui.button(tl!("Attach picture…").to_string()).clicked() {
                self.pick_wingman_picture();
            }
            if let Some((_, name, _)) = &self.writing.picture {
                ui.label(name);
                if ui.button(tl!("Remove attachment").to_string()).clicked() {
                    self.writing.picture = None;
                    self.writing.revision = self.writing.revision.wrapping_add(1);
                }
            }
        });
    }
    pub(crate) fn store_word_image(&mut self, uid: u64, name: &str, bytes: Vec<u8>) -> Result<Value, String> {
        if uid != self.session.document_id() {
            return Err("The active document changed.".into());
        }
        if bytes.is_empty() || bytes.len() as u64 > MAX {
            return Err("Choose an image of at most 16 MiB.".into());
        }
        let probe = wordcraft_geom::picture::probe(&bytes).map_err(|_| "Unsupported or invalid picture")?;
        if u64::from(probe.width) * u64::from(probe.height) > 32_000_000 {
            return Err("Picture exceeds 32 megapixels.".into());
        }
        let name = Path::new(name).file_name().unwrap_or_default().to_string_lossy().into_owned();
        self.writing.picture = Some((uid, name, bytes));
        self.writing.revision = self.writing.revision.wrapping_add(1);
        Ok(self.image_info())
    }
    pub(crate) fn store_word_image_path(&mut self, uid: u64, path: &str) -> Result<Value, String> {
        let f = File::open(path).map_err(|e| e.to_string())?;
        if !f.metadata().map_err(|e| e.to_string())?.is_file() {
            return Err("Choose a regular file.".into());
        }
        let mut bytes = Vec::new();
        f.take(MAX + 1).read_to_end(&mut bytes).map_err(|e| e.to_string())?;
        self.store_word_image(uid, path, bytes)
    }
    pub(super) fn use_word_picture(&mut self, args: &Value) -> Result<Value, String> {
        let (_, _, bytes) =
            self.writing.picture.as_ref().filter(|p| p.0 == self.session.document_id()).ok_or("Attach a picture to this document first.")?;
        let id = match args["use"].as_str() {
            Some("insert") => "insert.picture",
            Some("replace") => "picture.change",
            Some("background") => "design.pagePicture",
            _ => return Err("Use insert, replace or background.".into()),
        };
        let mut payload = json!({"data":wordcraft_engine::cmd::insert::base64_encode(bytes)});
        if let Some(fill) = args.get("fill") {
            if id != "design.pagePicture" {
                return Err("Fill applies only to page backgrounds.".into());
            }
            payload["fill"] = fill.clone();
        }
        for k in ["width", "alt"] {
            if let Some(v) = args.get(k) {
                if id != "insert.picture" {
                    return Err("Width and alt apply only when inserting.".into());
                }
                payload[k] = v.clone();
            }
        }
        self.session.close_typing();
        let result = self.execute(id, payload);
        self.session.close_typing();
        result
    }
    pub(super) fn occurrence(&self, args: &Value) -> Result<(Pos, Pos), String> {
        let (word, count) = args["pointer"].as_str().and_then(|s| s.rsplit_once(':')).ok_or("Use word:occurrence, for example the:34.")?;
        let mut n = count.parse::<usize>().ok().filter(|n| *n > 0).ok_or("Occurrence numbers start at 1.")?;
        if word.trim().is_empty() || word.len() > 512 {
            return Err("Supply a nonempty word or phrase (up to 512 bytes).".into());
        }
        // Check the characters outside the phrase, regardless of whether the phrase itself
        // begins or ends with a word character (for example, "#tag" or "C++").
        let pattern = format!(r"\b{{start-half}}{}\b{{end-half}}", regex::escape(word));
        let re =
            regex::RegexBuilder::new(&pattern).case_insensitive(!args["matchCase"].as_bool().unwrap_or(false)).build().map_err(|e| e.to_string())?;
        let story = StoryRef::Body;
        for path in self.session.doc.para_paths(story) {
            if let Some(p) = self.session.doc.para(story, &path) {
                for m in re.find_iter(&p.text) {
                    n -= 1;
                    if n == 0 {
                        return Ok((Pos::new(story, path.clone(), m.start()), Pos::new(story, path, m.end())));
                    }
                }
            }
        }
        Err("No such occurrence in the document body.".into())
    }
    pub(crate) fn rewrite_menu(&mut self, ui: &mut egui::Ui) {
        use craft::ui::menu::Menu;
        if !self.ui.show_wingman {
            return;
        }
        let word = if self.session.sel.is_collapsed() {
            let at = &self.session.sel.focus;
            let Some(p) = self.session.doc.para_at(at) else { return };
            let (lo, hi) = p.word_at(at.off);
            let Some(value) = p.text.get(lo..hi).map(str::trim_end).filter(|t| t.chars().any(char::is_alphanumeric)) else { return };
            Some((Pos { off: lo, ..at.clone() }, Pos { off: lo + value.len(), ..at.clone() }, value.to_owned()))
        } else {
            None
        };
        let target = self.target();
        if self.writing.target != target {
            self.writing.job = None;
            self.writing.options.clear();
            self.writing.note.clear();
            self.writing.target = target;
        }
        let _ = Menu::submenu_row(ui, tl!("Wingman rephrase").to_string(), |ui, _| {
            ui.label(tl!("Send the selected text to your configured agent.").to_string());
            for (label, style) in [("Synonyms", "synonyms"), ("More precise", "precise"), ("More concise", "concise"), ("More natural", "natural")] {
                if ui.button(tl!(label).to_string()).clicked() {
                    let selected = word.as_ref().map_or_else(|| self.session.selected_text(), |(_, _, s)| s.clone());
                    self.writing.job = None;
                    self.writing.options.clear();
                    self.writing.note.clear();
                    match self.wingman.suggestions(&selected, style, ui.ctx()) {
                        Ok(j) => self.writing.job = Some(j),
                        Err(e) => self.writing.note = e,
                    }
                }
            }
            if let Some(j) = &mut self.writing.job {
                if let Some(result) = j.poll() {
                    self.writing.job = None;
                    match result {
                        Ok(items) => self.writing.options = items,
                        Err(e) => self.writing.note = e,
                    }
                } else {
                    ui.spinner();
                }
            }
            if !self.writing.note.is_empty() {
                ui.label(&self.writing.note);
            }
            let choice = self.writing.options.iter().find(|s| ui.button(s.as_str()).clicked()).cloned();
            if let Some(text) = choice {
                self.session.close_typing();
                let (a, b) = word.as_ref().map_or_else(|| self.session.sel.ordered(), |(a, b, _)| (a.clone(), b.clone()));
                let r = self.execute("text.insertAtPosition", json!({"at":a,"end":b,"text":text,"raw":true}));
                self.session.close_typing();
                match r {
                    Ok(_) => {
                        self.writing.options.clear();
                        ui.close();
                    }
                    Err(e) => self.writing.note = e,
                }
            }
        });
    }
}
