/// Platform services injected by the host. Files, the clipboard, animations and preferences
/// reach the app through the framework's host, not through here.
#[derive(Default)]
pub struct Services {
    /// Printing: the print job layer over the host's jobs (desktop printers, the browser's print
    /// dialog on the web).
    pub print: Option<craft::print::spool::Spool>,
    /// Web: told whether the document has unsaved changes after each pass, for the browser's
    /// leave-page guard (`beforeunload` runs between frames and can't ask the app).
    pub on_dirty: Option<Box<dyn Fn(bool)>>,
    /// Web views for Office add-ins' task panes (the desktop app on macOS and Windows).
    pub office: Option<Box<dyn crate::office_pane::OfficeHost>>,
    /// Web: keep a font the user added (stored file name, original bytes) for the next visit
    /// (#582). Desktop fonts are stored by the font database itself, in the app's font folder.
    pub store_font: Option<Box<dyn Fn(&str, &[u8])>>,
    /// Web: forget a stored font (its stored file name) once the user removes it.
    pub forget_font: Option<Box<dyn Fn(&str)>>,
    /// Web: request browser to query and load local installed fonts (`window.queryLocalFonts()`).
    pub load_system_fonts: Option<Box<dyn Fn()>>,
    /// Desktop: File › Options › General › Make WordCraft the default for Word documents (#295),
    /// only from that button (never a programmatic command). Windows opens the Settings app's
    /// Default apps page (apps can't set defaults themselves); Linux and BSD set it with
    /// `xdg-mime`. `None` (web, macOS) hides the button; macOS shows how to do it in Finder
    /// instead. An error means nothing changed.
    #[cfg(not(target_arch = "wasm32"))]
    pub make_default_app: Option<Box<dyn Fn() -> Result<craft::platform::default_app::DefaultApp, craft::platform::default_app::DefaultAppError>>>,
    /// Desktop: the app's own user templates folder (`Templates` in the settings folder, #2852),
    /// used while File › Options names none. File › New lists personal templates from it and Save
    /// as Word Template starts in it. `None` (web) hides personal templates.
    pub templates_dir: Option<std::path::PathBuf>,
    /// Files the system asked the app to open, and files dropped on a window, read once per frame.
    pub intake: Option<craft::platform::open::FileIntake>,
    /// Web, inside craft-live (a Nextcloud file edited live, `docs/collab.md`): the page that
    /// embeds the app saves and closes the document. File › Save (Ctrl+S) asks the room to save
    /// into Nextcloud, File › Close (Ctrl+W) and the title bar's Close button hand the document
    /// back to Nextcloud; Save As still downloads a copy. `None` everywhere else.
    pub host: Option<Box<dyn Fn(HostRequest)>>,
    /// The document the host owns (the live room's); the hook is not used after a document switch.
    pub host_document: Option<u64>,
}

/// What [`Services::host`] is asked to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostRequest {
    /// Save the document where it lives (craft-live: the room saves into Nextcloud).
    Save,
    /// Close the document (craft-live: Nextcloud closes the editor).
    Close,
}
