//! File › Options › Models: the AI model programs beside WordCraft use, and the checker program Review › AI Grammar
//! Checker starts. WordCraft connects to no model itself: it hands the address and the model's name to the connected
//! checker ([`handed_over`]). Only the person changes these settings, since the address says where the document's
//! text goes and the program runs on their computer: no command writes them, and a change made in a pass that plays
//! an automation client's input is dropped with a notice.

use craft::theme::variant::Tone;
use craft::ui::buttons::Button;
use craft::ui::contract::{Bind, Gap, Politeness, Props as _, Show as _, ShowContainer as _};
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::notices::{Notice, NoticeLayout};
use craft::ui::runtime::env::Label;
use craft::ui::runtime::windows::WindowHost;
use craft::ui::style::TypeRole;
use craft::ui::text::TextField;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::dialogs::host::labelled;
use crate::{WordApp, i18n};

/// Saved as the `models` section.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Models {
    /// The model server's HTTP address, as typed; empty until the person enters one.
    pub address: String,
    /// The model to use there; empty leaves the choice to the checker.
    pub default_model: String,
    /// The program AI Grammar Checker starts when no checker is connected; empty for the one beside WordCraft.
    pub checker_program: String,
    /// The person's own skills: Markdown or text files with instructions for the checker, by path.
    pub skills: Vec<String>,
    /// The skill in use: a [`BUILT_IN`] id or one of `skills`; anything else means the first built-in one.
    pub skill: String,
}

/// A kind of check that comes with WordCraft.
struct BuiltIn {
    id: &'static str,
    name: &'static str,
    /// What the checker is told to look for; empty for the checker's own spelling and grammar check.
    instructions: &'static str,
}

const BUILT_IN: [BuiltIn; 5] = [
    BuiltIn { id: "grammar", name: "Spelling and Grammar Only", instructions: "" },
    BuiltIn { id: "corporate", name: "Corporate Communication", instructions: include_str!("../skills/corporate-communication.md") },
    BuiltIn { id: "fantasy", name: "Fantasy Style Skill", instructions: include_str!("../skills/fantasy-style.md") },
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

/// The file names a checker beside WordCraft may have.
const DEFAULT_PROGRAMS: &[&str] = if cfg!(windows) { &["wordcraft-checker.exe"] } else { &["wordcraft-checker", "wordcraft_checker.py"] };

/// The checker in WordCraft's own program folder. No other folder is searched: a file there is as trusted as
/// WordCraft itself, one in the working folder or a document's is not.
fn default_program() -> Option<String> {
    default_program_in(std::env::current_exe().ok()?.parent()?)
}

fn default_program_in(folder: &std::path::Path) -> Option<String> {
    DEFAULT_PROGRAMS.iter().map(|name| folder.join(name)).find(|path| path.is_file()).map(|path| path.to_string_lossy().into_owned())
}

/// A file picked for these settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ModelFile {
    Program,
    Skill,
}

/// The last part of `path`, or `None` for an empty one.
fn file_name(path: &str) -> Option<String> {
    std::path::Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned())
}

impl Models {
    /// The checker program to start: the person's choice, else the one that came beside WordCraft.
    pub(crate) fn program(&self) -> Option<String> {
        if self.checker_program.is_empty() { default_program() } else { Some(self.checker_program.clone()) }
    }

    /// That program's file name.
    pub(crate) fn program_name(&self) -> Option<String> {
        self.program().as_deref().and_then(file_name)
    }
}

impl Models {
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

    fn current_skill(&self) -> Option<Skill> {
        self.skill_list().into_iter().find(|s| s.current)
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

/// `answer`, a `review.checker` result, with the person's model settings for the checker.
pub(crate) fn handed_over(models: &Models, mut answer: Value) -> Value {
    answer["model"] = json!({"address": models.address, "name": models.default_model});
    if let Some(skill) = models.current_skill() {
        let built_in = BUILT_IN.iter().find(|s| s.id == skill.key);
        let file = if built_in.is_some() { "" } else { skill.key.as_str() };
        answer["skill"] = json!({"name": skill.name, "instructions": built_in.map_or("", |s| s.instructions), "file": file});
    }
    answer
}

/// A chosen file's name with its Choose and Clear buttons; whether Choose was pressed.
fn file_row(ui: &mut egui::Ui, id: &str, label: String, choose: &'static str, clear: &'static str, path: &mut String) -> bool {
    let mut chosen = false;
    Row::new().id_salt(id).show(ui, |ui, _| {
        Text::new(label.clone()).show(ui);
        chosen = Button::new(choose).show(ui).clicked();
        if Button::new(clear).enabled(!path.is_empty()).show(ui).clicked() {
            path.clear();
        }
    });
    chosen
}

/// The Models page; whether a setting changed.
pub(crate) fn page(app: &mut WordApp, ui: &mut egui::Ui) -> bool {
    let refused_id = egui::Id::unique("wordcraft-models-page-refused");
    let injected = WindowHost::of(ui.ctx()).injected_pass();
    let mut next = app.ui.models.clone();
    let mut choose = None;
    Stack::new().gap(Gap::Section).show(ui, |ui, _| {
        if ui.ctx().data(|d| d.get_temp::<bool>(refused_id)).unwrap_or(false) {
            Notice::new(Tone::Bad, Label::from(tl!("Only you can change these settings: a click or key an automation client sends doesn't count.")))
                .layout(NoticeLayout::Inline)
                .announce(Politeness::Assertive)
                .show(ui);
        }
        Text::new(tl!("The AI model your checker uses. WordCraft gives these to the checker and doesn't connect to the model itself."))
            .shade(Shade::Muted)
            .show(ui);
        labelled(ui, tl!("Model address:"), |label, ui| {
            let field = TextField::new(label, Bind::given(next.address.clone())).limit(None).placeholder("http://localhost:11434/v1").show(ui);
            if let Some(typed) = field.events.committed() {
                next.address = typed.trim().to_string();
            }
        });
        labelled(ui, tl!("Default model:"), |label, ui| {
            let field = TextField::new(label, Bind::given(next.default_model.clone())).limit(None).placeholder(tl!("The server's first model")).show(ui);
            if let Some(typed) = field.events.committed() {
                next.default_model = typed.trim().to_string();
            }
        });
        let program = next.program_name().unwrap_or_else(|| tl!("none chosen").to_string());
        let label = if next.checker_program.is_empty() && next.program().is_some() {
            i18n::fmt(tl!("Checker program: {program} (default)"), &[("program", &program)])
        } else {
            i18n::fmt(tl!("Checker program: {program}"), &[("program", &program)])
        };
        if file_row(ui, "checker", label, tl!("Choose Program…"), tl!("Clear Program"), &mut next.checker_program) {
            choose = Some(ModelFile::Program);
        }
        Text::new(tl!("Review › AI Grammar Checker starts this program when it isn't running.")).shade(Shade::Muted).show(ui);
        Text::new(tl!("Checker skills")).role(TypeRole::Heading).show(ui);
        Text::new(tl!("What the checker looks for. Pick one from the arrow under Review › AI Grammar Checker. Spelling and Grammar Only does just that; the others also edit wording and style. Add a Markdown or text file with your own instructions for more."))
            .shade(Shade::Muted)
            .show(ui);
        let mut removed = None;
        for skill in next.skill_list() {
            let own = next.skills.contains(&skill.key);
            let label = if skill.current { i18n::fmt(tl!("{skill} (in use)"), &[("skill", &skill.name)]) } else { skill.name.clone() };
            Row::new().id_salt(&skill.key).show(ui, |ui, _| {
                Text::new(label.clone()).show(ui);
                if own && Button::new(i18n::fmt(tl!("Remove {skill}"), &[("skill", &skill.name)])).show(ui).clicked() {
                    removed = Some(skill.key.clone());
                }
            });
        }
        if let Some(path) = removed {
            next.skills.retain(|own| *own != path);
        }
        if Button::new(tl!("Add Skill…")).show(ui).clicked() {
            choose = Some(ModelFile::Skill);
        }
    });
    if choose.is_none() && next == app.ui.models {
        return false;
    }
    ui.ctx().data_mut(|d| d.insert_temp(refused_id, injected));
    if injected {
        return false;
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(file) = choose {
        app.pick_model_file(file);
    }
    let changed = next != app.ui.models;
    app.ui.models = next;
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The checker beside WordCraft is used until the person chooses another.
    #[test]
    fn the_checker_beside_wordcraft_is_the_default() {
        let folder = std::env::temp_dir().join(format!("wordcraft-default-checker-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        assert_eq!(default_program_in(&folder), None);
        let program = folder.join(DEFAULT_PROGRAMS[0]);
        std::fs::write(&program, "").unwrap();
        let found = default_program_in(&folder);
        std::fs::remove_dir_all(&folder).unwrap();
        assert_eq!(found.as_deref(), program.to_str());
        let chosen = Models { checker_program: "/apps/mine".into(), ..Default::default() };
        assert_eq!(chosen.program().as_deref(), Some("/apps/mine"));
    }

    /// The picked skill reaches the checker, a built-in one as text and the person's own as a file; removing it goes
    /// back to spelling and grammar.
    #[test]
    fn the_checker_gets_the_picked_skill() {
        let mut models = Models { skills: vec!["/books/My Style.md".into()], ..Default::default() };
        let told = |models: &Models| handed_over(models, json!({}))["skill"].clone();
        assert_eq!(told(&models)["instructions"], "", "spelling and grammar are the checker's own");
        models.skill = "corporate".into();
        assert!(told(&models)["instructions"].as_str().is_some_and(|text| text.contains("business")));
        models.skill = "/books/My Style.md".into();
        assert_eq!(told(&models), json!({"name": "My Style", "instructions": "", "file": "/books/My Style.md"}));
        models.skills.clear();
        assert_eq!(told(&models)["file"], "");
    }
}
