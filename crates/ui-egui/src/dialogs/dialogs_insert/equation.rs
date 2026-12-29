//! Preview the same native equation that `insert.equation` will insert.

use craft::ui::choice::Checkbox;
use craft::ui::contract::{Bind, Props as _, Show as _};
use craft::ui::display::{PictureSize, Text};
use craft::ui::patterns::form_dialogs::FormCx;
use craft::ui::runtime::env::{Env, Label};
use egui::Ui;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use wordcraft_doc::math::{Arg, to_linear};
use wordcraft_doc::math_latex::parse_latex;

use super::{text_field, word};
use crate::WordApp;
use crate::dialogs::host::{Asks, WordForm};
use crate::previews::{MathSource, math_picture, math_thumbnails, picture_key};

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct EquationForm {
    latex: String,
    display: bool,
}

impl EquationForm {
    fn nodes(&self) -> Result<Arg, Label> {
        // Bound the work on each keystroke. Never insert a prefix of a pasted formula.
        const LIMIT: usize = 4096;
        if self.latex.chars().nth(LIMIT).is_some() {
            return Err(Label::from(crate::i18n::fmt(tl!("Enter at most {count} characters."), &[("count", &LIMIT.to_string())])));
        }
        let nodes = parse_latex(&self.latex);
        if nodes.is_empty() || self.latex.trim().is_empty() {
            return Err(word("Enter a formula to see a preview."));
        }
        Ok(nodes)
    }
}

impl WordForm for EquationForm {
    fn key(&self) -> &'static str {
        "equation"
    }

    fn title(&self) -> Label {
        word("Insert Equation from LaTeX")
    }

    fn ok_label(&self) -> Option<Label> {
        Some(word("Insert"))
    }

    fn body(&mut self, ui: &mut Ui, _cx: &mut FormCx<'_, '_>, _asks: &mut Vec<Asks>) -> bool {
        text_field(ui, "equation-latex", &word("LaTeX math"), &mut self.latex);
        Text::new(word("Unknown commands stay as text.")).show(ui);
        Checkbox::new(Bind::bound(&mut self.display)).label(word("Use display style")).show(ui);
        let nodes = match self.nodes() {
            Ok(nodes) => nodes,
            Err(reason) => {
                Text::new(reason).show(ui);
                return false;
            }
        };
        let label = crate::i18n::fmt(tl!("Preview of {formula}"), &[("formula", &to_linear(&nodes))]);
        let pt = Env::of(ui).tokens.typography.body.size;
        let source = MathSource::new(nodes, self.display, pt, [4, 1], crate::equation_tab::ink(ui)).fitted();
        let thumbnails = math_thumbnails(ui.ctx());
        let key = picture_key(&("equation-input", &self.latex, self.display));
        math_picture(label, key, &thumbnails, &source).aspect(source.thumb_aspect()).extent(PictureSize::Fill).show(ui);
        true
    }

    fn check(&self, _app: &WordApp) -> Result<(), Label> {
        self.nodes().map(|_| ())
    }

    fn commands(&self) -> Vec<(String, Value)> {
        vec![("insert.equation".into(), json!({"latex": self.latex, "display": self.display}))]
    }
}
