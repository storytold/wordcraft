//! File › Options › Models: the AI model Review › AI Grammar Checker ([`crate::ai_check`]) uses and its skills, the
//! kinds of check to pick from. Only the person changes these settings, since the address says where the document's
//! text goes: no command writes them, and a change made in a pass that plays an automation client's input is dropped
//! with a notice. A command only picks among the skills listed here ([`pick_skill`]).

use std::io::Read as _;

use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Gap, Politeness, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::windows::WindowHost;
use craft::ui::style::TypeRole;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{WordApp, i18n};

/// Saved as the `models` section.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Models {
    /// The model server's HTTP address, as typed; empty until the person enters one.
    pub address: String,
    /// The model to use there; empty for the first it lists.
    pub default_model: String,
    /// The person's own skills: Markdown or text files with instructions for the checker, by path.
    pub skills: Vec<String>,
    /// The skill in use: a [`BUILT_IN`] id or one of `skills`; anything else means the first built-in one.
    pub skill: String,
}

/// A kind of check that comes with WordCraft.
struct BuiltIn {
    id: &'static str,
    name: &'static str,
    /// What the model is told to look for.
    instructions: &'static str,
}

const BUILT_IN: [BuiltIn; 5] = [
    BuiltIn { id: "grammar", name: "Spelling and Grammar Only", instructions: include_str!("../skills/spelling-and-grammar.md") },
    BuiltIn { id: "corporate", name: "Corporate Communication", instructions: include_str!("../skills/corporate-communication.md") },
    BuiltIn { id: "cleanWriting", name: "Clean Writing Style Skill", instructions: include_str!("../skills/clean-writing.md") },
    BuiltIn { id: "academic", name: "Academic Writing", instructions: include_str!("../skills/academic-writing.md") },
    BuiltIn { id: "plain", name: "Plain Language", instructions: include_str!("../skills/plain-language.md") },
];

/// A skill to pick from.
pub(crate) struct Skill {
    /// What [`Models::skill`] holds for it.
    pub key: String,
    pub name: String,
    pub current: bool,
}

/// The most characters of a skill file: it goes with every request.
const MAX_SKILL: usize = 40_000;

impl Skill {
    /// What the model is told to look for, and whether that is more than spelling and grammar.
    pub(crate) fn instructions(&self) -> Result<(String, bool), String> {
        if let Some(skill) = BUILT_IN.iter().find(|s| s.id == self.key) {
            return Ok((skill.instructions.to_string(), skill.id != BUILT_IN[0].id));
        }
        let failed = |why: String| i18n::fmt(tl!("Can't use the skill {skill}: {error}"), &[("skill", &self.name), ("error", &why)]);
        let mut bytes = Vec::new();
        let file = std::fs::File::open(&self.key).map_err(|e| failed(e.to_string()))?;
        // A character is at most four bytes.
        let most = 4 * MAX_SKILL;
        file.take(most as u64 + 1).read_to_end(&mut bytes).map_err(|e| failed(e.to_string()))?;
        let too_long = || failed(tl!("the file is too long. The limit is 40,000 characters.").to_string());
        if bytes.len() > most {
            return Err(too_long());
        }
        let text = String::from_utf8(bytes).map_err(|e| failed(e.to_string()))?;
        if text.chars().count() > MAX_SKILL {
            return Err(too_long());
        }
        let text = text.trim_start_matches('\u{feff}').trim();
        if text.is_empty() {
            return Err(failed(tl!("the file is empty.").to_string()));
        }
        Ok((text.to_string(), true))
    }
}

impl Models {
    /// Takes over a change to the connection. Another server has other models.
    pub(crate) fn connect(&mut self, new: crate::ai_check::Connected) {
        if let Some(address) = new.address.filter(|address| *address != self.address) {
            self.address = address;
            self.default_model.clear();
        }
        if let Some(model) = new.model {
            self.default_model = model;
        }
    }

    /// The built-in skills, then the person's own.
    pub(crate) fn skill_list(&self) -> Vec<Skill> {
        let built_in = BUILT_IN.iter().map(|s| (s.id.to_string(), tl!(s.name).to_string()));
        let own = self.skills.iter().map(|path| (path.clone(), skill_name(path)));
        let mut list: Vec<Skill> = built_in.chain(own).map(|(key, name)| Skill { current: key == self.skill, key, name }).collect();
        if !list.iter().any(|s| s.current)
            && let Some(first) = list.first_mut()
        {
            first.current = true;
        }
        list
    }

    pub(crate) fn current_skill(&self) -> Skill {
        let first = || Skill { key: BUILT_IN[0].id.into(), name: tl!(BUILT_IN[0].name).to_string(), current: true };
        self.skill_list().into_iter().find(|s| s.current).unwrap_or_else(first)
    }
}

/// A skill file's name in the lists: the file's, without its extension.
fn skill_name(path: &str) -> String {
    std::path::Path::new(path).file_stem().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned())
}

/// `ui.checkerSkill {"skill"?}`: picks one of the listed skills; the result lists them. It adds none: only the
/// person does, in Options.
pub(crate) fn pick_skill(app: &mut WordApp, params: &Value) -> Result<Value, String> {
    if let Some(key) = params.get("skill").and_then(Value::as_str) {
        let Some(skill) = app.ui.models.skill_list().into_iter().find(|s| s.key == key) else {
            return Err(format!("no checker skill `{key}`: run ui.checkerSkill without parameters for the list"));
        };
        app.ui.models.skill = skill.key;
        app.status(i18n::fmt(tl!("AI Grammar Checker uses {skill}"), &[("skill", &skill.name)]));
    }
    let list: Vec<Value> = app.ui.models.skill_list().into_iter().map(|s| json!({"skill": s.key, "name": s.name, "current": s.current})).collect();
    Ok(json!({"skills": list}))
}

/// Whether this pass carries an automation client's input. Without a window yet, nobody has clicked.
pub(crate) fn injected(app: &WordApp) -> bool {
    app.ctx.as_ref().is_some_and(|ctx| WindowHost::of(ctx).injected_pass())
}

/// Keeps the skill file the person picked. A skill just added is the one wanted next.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn picked(app: &mut WordApp, path: String) -> Result<Value, String> {
    if injected(app) {
        return Err(tl!("Only you can choose this file.").to_string());
    }
    if !app.ui.models.skills.contains(&path) {
        app.ui.models.skills.push(path.clone());
    }
    app.ui.models.skill = path;
    Ok(json!({"picked": true}))
}

/// The Models page; whether a setting changed.
pub(crate) fn page(app: &mut WordApp, ui: &mut egui::Ui) -> bool {
    let refused_id = egui::Id::unique("wordcraft-models-page-refused");
    let injected = WindowHost::of(ui.ctx()).injected_pass();
    let mut next = app.ui.models.clone();
    let mut add = false;
    Stack::new().gap(Gap::Section).show(ui, |ui, _| {
        if ui.ctx().data(|d| d.get_temp::<bool>(refused_id)).unwrap_or(false) {
            Notice::new(Tone::Bad, Label::from(tl!("Only you can change these settings: a click or key an automation client sends doesn't count.")))
                .layout(NoticeLayout::Inline)
                .announce(Politeness::Assertive)
                .show(ui);
        }
        Text::new(tl!("The AI model that Review › AI Grammar Checker uses: one you run, such as in Ollama or LM Studio, or a hosted one such as on OpenRouter. Your text goes there when you start a check, and nowhere else."))
            .shade(Shade::Muted)
            .show(ui);
        let new = crate::ai_check::connection(&mut app.ai_check, &next, ui, injected);
        next.connect(new);
        Text::new(tl!("Checker skills")).role(TypeRole::Heading).show(ui);
        Text::new(tl!("What the checker looks for. Pick one from the arrow under Review › AI Grammar Checker. Spelling and Grammar Only does just that; the others also edit wording and style. Add a Markdown or text file with your own instructions for more."))
            .shade(Shade::Muted)
            .show(ui);
        let mut removed = None;
        for skill in next.skill_list() {
            let own = next.skills.contains(&skill.key);
            let label = if skill.current { i18n::fmt(tl!("{skill} (in use)"), &[("skill", &skill.name)]) } else { skill.name.clone() };
            Row::new().id_salt(&skill.key).indent(1).show(ui, |ui, _| {
                Text::new(label.clone()).show(ui);
                if own && Button::new(i18n::fmt(tl!("Remove {skill}"), &[("skill", &skill.name)])).show(ui).clicked() {
                    removed = Some(skill.key.clone());
                }
            });
        }
        if let Some(path) = removed {
            next.skills.retain(|own| *own != path);
        }
        add = !cfg!(target_arch = "wasm32") && Button::new(tl!("Add Skill…")).show(ui).clicked();
    });
    if !add && next == app.ui.models {
        return false;
    }
    ui.ctx().data_mut(|d| d.insert_temp(refused_id, injected));
    if injected {
        return false;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if add {
        app.pick_skill_file();
    }
    let changed = next != app.ui.models;
    app.ui.models = next;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The person's own file is read when it is in use, and one that can't be is an error, not the standard check.
    #[test]
    fn the_picked_skill_is_what_the_model_is_told() {
        let file = std::env::temp_dir().join(format!("wordcraft-skill-{}.md", std::process::id()));
        std::fs::write(&file, "Only commas.").unwrap();
        let path = file.to_string_lossy().into_owned();
        let mut models = Models { skills: vec![path.clone()], skill: path, ..Default::default() };
        let told = models.current_skill().instructions();
        // The limit counts characters: these are more bytes than it.
        std::fs::write(&file, "é".repeat(30_000)).unwrap();
        assert!(models.current_skill().instructions().is_ok());
        std::fs::write(&file, "é".repeat(50_000)).unwrap();
        assert!(models.current_skill().instructions().is_err());
        std::fs::remove_file(&file).unwrap();
        assert_eq!(told, Ok(("Only commas.".to_string(), true)));
        assert!(models.current_skill().instructions().is_err(), "the file is gone");
        models.skills.clear();
        assert!(!models.current_skill().instructions().unwrap().1, "back to spelling and grammar");
    }
}
