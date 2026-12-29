use super::i18n;

/// How Save in the Save Changes prompt went.
pub(crate) enum PromptSave {
    /// Written, keeping everything: the held-back command may run.
    Saved,
    /// Not saved (a format that doesn't keep everything); the command is cancelled.
    NotSaved,
    /// Web: the browser's save picker finishes later; its ticket.
    Later,
}

/// Why AutoSave can't cover the document ([`WordApp::autosave_block`]); the switch is greyed out
/// and its tooltip gives [`AutoSaveBlock::reason`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AutoSaveBlock {
    /// The web app: saving is a download, there is no file to keep writing to.
    Browser,
    /// A new document that has never been saved.
    Unsaved,
    /// A file in a format that can't keep everything (Markdown, plain text, HTML…), by file name.
    Format { name: String },
    /// A file whose format cannot keep the document's gradient, pattern or picture transparency.
    PageFills { name: String, protected: bool },
    /// A file that was opened but not yet saved in this session; the switch shows off and lifts it.
    NotSavedHere,
}

impl AutoSaveBlock {
    /// What the user (or a script) is told, in the interface language.
    pub fn reason(&self) -> String {
        match self {
            AutoSaveBlock::Browser => {
                tl!("AutoSave isn't available in the browser: it can't write to your files. Save downloads a copy.").to_string()
            }
            AutoSaveBlock::Unsaved => tl!("Save the document to turn on AutoSave").to_string(),
            AutoSaveBlock::Format { name } => i18n::fmt(
                tl!("AutoSave only keeps .docx, .odt and .rtf files; {name} can't keep all formatting. Save as .docx to turn on AutoSave."),
                &[("name", name)],
            ),
            AutoSaveBlock::PageFills { name, protected } => i18n::fmt(
                if *protected {
                    tl!(
                        "AutoSave can't keep the page gradient, pattern or picture transparency in {name}. A confirmed JSON export keeps the fill in an unprotected copy but doesn't enable AutoSave for this password-protected document; revert the fill to keep the password."
                    )
                } else {
                    tl!(
                        "AutoSave can't keep the page gradient, pattern or picture transparency in {name}. Save as a .json document to keep them and turn on AutoSave."
                    )
                },
                &[("name", name)],
            ),
            AutoSaveBlock::NotSavedHere => {
                tl!("Save the document to turn on AutoSave (a file you have only opened isn't rewritten until you save it)").to_string()
            }
        }
    }

    /// Whether Save As can lift the block. The browser has no Save As, and a password-protected
    /// document's page-fill block cannot be lifted by Save As: password-capable formats lose the
    /// fill, and Save As retains the password so it refuses JSON.
    pub fn save_as_helps(&self) -> bool {
        !matches!(self, AutoSaveBlock::Browser | AutoSaveBlock::PageFills { protected: true, .. })
    }
}

/// Whether saving to `name` keeps the whole document (the formats `file.save` treats as the
/// document's own file, including macro-enabled documents and templates); anything else is a
/// copy that leaves it unsaved, unless it is the file the document was opened from (#2376).
/// AutoSave writes only these formats.
pub fn keeps_everything(name: &str) -> bool {
    let ext = std::path::Path::new(name).extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    matches!(ext.as_str(), "docx" | "docm" | "dotx" | "dotm" | "odt" | "ott" | "fodt" | "rtf" | "json" | "xml")
}
