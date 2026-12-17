//! Desktop Help preview. Collection begins on request and copying requires a second gesture.

use std::sync::{Arc, Mutex, MutexGuard, Weak, mpsc};

use craft::platform::diagnostics::{self, RuntimeDiagnostics, SystemDiagnostics};
use craft::ui::buttons::Button;
use craft::ui::contract::{Props as _, Show as _, ShowContainer as _};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::display::Text;
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::commands::ClipItem;
use craft::ui::runtime::windows::WindowHost;
use craft::ui::sections::{DialogRole, FooterButton};

use crate::{
    WordApp,
    system_clipboard::{ClipboardOffer, offer_with_text_fallback},
};

#[derive(Default)]
pub(crate) struct Preview {
    pending: Vec<Weak<Mutex<Phase>>>,
}

#[derive(Default)]
enum Phase {
    #[default]
    Closed,
    NeedsRuntime,
    Collecting(mpsc::Receiver<ReportFields>),
    Ready(String),
    Unavailable,
}

fn lock(state: &Mutex<Phase>) -> MutexGuard<'_, Phase> {
    state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Preview {
    pub(crate) fn open(&mut self) -> PreviewDialog {
        let state = Arc::new(Mutex::new(Phase::NeedsRuntime));
        self.pending.push(Arc::downgrade(&state));
        PreviewDialog { state, copied: None }
    }

    fn needs_runtime(&self) -> bool {
        self.pending.iter().filter_map(Weak::upgrade).any(|state| matches!(*lock(&state), Phase::NeedsRuntime))
    }
}

pub(crate) struct PreviewDialog {
    state: Arc<Mutex<Phase>>,
    copied: Option<ClipboardOffer>,
}

impl Drop for PreviewDialog {
    fn drop(&mut self) {
        *lock(&self.state) = Phase::Closed;
    }
}

impl StackDialog for PreviewDialog {
    type Result = ();

    fn id(&self) -> DialogId {
        dialog_id("systemInformation")
    }

    fn key(&self) -> Option<&str> {
        Some("systemInformation")
    }

    fn show(&mut self, ui: &mut egui::Ui, _: &DialogStack) -> Option<DialogResult<()>> {
        let mut state = lock(&self.state);
        if matches!(*state, Phase::Closed) {
            return Some(DialogResult::Cancel);
        }
        if let Phase::Collecting(rx) = &*state {
            match rx.try_recv() {
                Ok(report) => *state = Phase::Ready(format_fields(&report)),
                Err(mpsc::TryRecvError::Disconnected) => *state = Phase::Unavailable,
                Err(mpsc::TryRecvError::Empty) => ui.ctx().request_repaint_after(std::time::Duration::from_millis(100)),
            }
        }
        let shown = Dialog::new(tl!("Copy System Information").to_string())
            .buttons([FooterButton::new(tl!("Close").to_string(), DialogRole::Cancel)])
            .show(ui, |ui, _| {
                Text::new(tl!("Review this information before copying it. No documents or logs are included.").to_string()).show(ui);
                match &*state {
                    Phase::Ready(text) => {
                        Text::new(text.clone()).show(ui);
                        if Button::new(tl!("Copy").to_string()).id_salt("copy_system_information").show(ui).clicked()
                            && !WindowHost::of(ui.ctx()).injected_pass()
                        {
                            let result = offer_with_text_fallback(ui.ctx(), &[ClipItem::Text(text.as_str().into())], text, |_| {});
                            self.copied = Some(result);
                            announce(ui.ctx(), feedback(result), Politeness::Polite);
                        }
                        if let Some(result) = self.copied {
                            Text::new(feedback(result)).show(ui);
                        }
                    }
                    Phase::Unavailable => {
                        Text::new(tl!("System information is unavailable on this device.").to_string()).show(ui);
                    }
                    _ => {
                        Text::new(tl!("Collecting system information…").to_string()).show(ui);
                    }
                }
            });
        shown.output.closed.map(|_| DialogResult::Cancel)
    }
}

fn feedback(result: ClipboardOffer) -> &'static str {
    match result {
        ClipboardOffer::Native => tl!("System information copied"),
        ClipboardOffer::Submitted => tl!("System information submitted to the clipboard"),
        ClipboardOffer::Failed => tl!("Could not copy system information"),
    }
}

/// Reject multiline, path-like and address-like values, and bound each displayed field.
fn field(value: Option<&str>) -> String {
    let Some(value) = value.filter(|s| s.chars().count() <= 160 && !s.chars().any(char::is_control)).map(str::trim).filter(|s| !s.is_empty()) else {
        return "Unknown".into();
    };
    if !value.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '(' | ')' | '+' | ','))
        || value.split(|c: char| !c.is_ascii_digit() && c != '.').any(|s| s.parse::<std::net::Ipv4Addr>().is_ok())
        || value.split_whitespace().any(|word| {
            word.rsplit_once('.')
                .is_some_and(|(name, suffix)| !name.is_empty() && suffix.len() >= 2 && suffix.bytes().all(|b| b.is_ascii_alphabetic()))
        })
    {
        return "Unknown".into();
    }
    value.to_owned()
}

/// Preserve these OS names whose standard spelling contains punctuation rejected by `field`.
fn os_field(value: Option<&str>) -> String {
    match value {
        Some(name @ ("Debian GNU/Linux" | "Pop!_OS")) => name.to_owned(),
        _ => field(value),
    }
}

/// Preserve the conventional CPU frequency suffix only when it is a bounded number and unit.
fn cpu_field(value: Option<&str>) -> String {
    let Some(value) = value.filter(|s| s.chars().count() <= 160 && !s.chars().any(char::is_control)) else {
        return "Unknown".into();
    };
    let Some((model, frequency)) = value.split_once(" @ ") else { return field(Some(value)) };
    let Some(number) = ["GHz", "MHz", "kHz", "Hz"].iter().find_map(|unit| frequency.strip_suffix(unit)) else {
        return "Unknown".into();
    };
    let mut parts = number.split('.');
    let valid_number = |part: &str| !part.is_empty() && part.len() <= 5 && part.bytes().all(|b| b.is_ascii_digit());
    if !parts.next().is_some_and(valid_number) || parts.next().is_some_and(|part| !valid_number(part)) || parts.next().is_some() {
        return "Unknown".into();
    }
    let model = field(Some(model));
    if model == "Unknown" { "Unknown".into() } else { format!("{model} @ {frequency}") }
}

#[derive(Default)]
struct ReportFields {
    os: Option<String>,
    os_version: Option<String>,
    architecture: Option<String>,
    cpu: Option<String>,
    logical_cpus: Option<usize>,
    memory_gib: Option<u64>,
    adapter: Option<String>,
    backend: Option<String>,
}

impl From<&SystemDiagnostics> for ReportFields {
    fn from(info: &SystemDiagnostics) -> Self {
        Self {
            os: Some(info.os.clone()),
            os_version: info.os_version.clone(),
            architecture: Some(info.architecture.into()),
            cpu: info.cpu_model.clone(),
            logical_cpus: info.logical_cpus,
            memory_gib: info.memory_gib,
            adapter: info.runtime.graphics_adapter.clone(),
            backend: info.runtime.graphics_backend.clone(),
        }
    }
}

fn format_fields(info: &ReportFields) -> String {
    let sha = option_env!("WORDCRAFT_BUILD_SHA").filter(|s| s.len() >= 8 && s.bytes().all(|b| b.is_ascii_hexdigit())).and_then(|s| s.get(..8));
    [
        format!("WordCraft version: {}", env!("CARGO_PKG_VERSION")),
        format!("Build: {}", field(sha)),
        format!("OS: {}", os_field(info.os.as_deref())),
        format!("OS version: {}", field(info.os_version.as_deref())),
        format!("Architecture: {}", field(info.architecture.as_deref())),
        format!("CPU: {}", cpu_field(info.cpu.as_deref())),
        format!("Logical CPUs: {}", info.logical_cpus.map_or_else(|| "Unknown".into(), |v| v.to_string())),
        format!("Memory (GiB): {}", info.memory_gib.map_or_else(|| "Unknown".into(), |v| v.to_string())),
        format!("Graphics adapter: {}", field(info.adapter.as_deref())),
        format!("Graphics backend: {}", field(info.backend.as_deref())),
    ]
    .join("\n")
        + "\n"
}

impl WordApp {
    /// Open from the desktop Help widget after its input provenance has been checked.
    pub(crate) fn open_system_information(&mut self) {
        if self.services.system_information && !self.dialog_host.is_open::<PreviewDialog>() {
            let _ = self.dialog_host.take::<PreviewDialog>();
            self.dialog_host.open(self.system_information.open());
        }
    }

    /// The desktop host takes its existing renderer snapshot only after Help requests a preview.
    pub fn system_information_needs_runtime(&self) -> bool {
        self.system_information.needs_runtime()
    }

    /// Start one worker for the open preview. Closing drops its receiver.
    pub fn collect_system_information(&mut self, runtime: RuntimeDiagnostics) {
        for state in self.system_information.pending.drain(..).filter_map(|state| state.upgrade()) {
            let mut state = lock(&state);
            if !matches!(*state, Phase::NeedsRuntime) {
                continue;
            }
            let (tx, rx) = mpsc::channel();
            let runtime = runtime.clone();
            let worker = std::thread::Builder::new().spawn(move || {
                let fallback = ReportFields {
                    os: Some(std::env::consts::OS.into()),
                    architecture: Some(std::env::consts::ARCH.into()),
                    adapter: runtime.graphics_adapter.clone(),
                    backend: runtime.graphics_backend.clone(),
                    ..Default::default()
                };
                let report = diagnostics::collect(runtime).as_ref().map_or(fallback, ReportFields::from);
                let _ = tx.send(report);
            });
            *state = if worker.is_ok() { Phase::Collecting(rx) } else { Phase::Unavailable };
        }
    }
}

#[cfg(test)]
mod tests {
    use craft::ui::runtime::commands::ClipboardHandle;
    use egui_kittest::kittest::Queryable;
    use serde_json::json;

    use super::*;

    #[test]
    fn report_contains_only_bounded_allowlisted_fields() {
        let report = format_fields(&ReportFields {
            os: Some("Example OS".into()),
            architecture: Some("x86_64".into()),
            cpu: Some("Example CPU".into()),
            logical_cpus: Some(8),
            memory_gib: Some(16),
            adapter: Some("Example GPU".into()),
            backend: None,
            ..Default::default()
        });
        assert!(report.contains("OS: Example OS\n"));
        assert!(report.contains("CPU: Example CPU\n"));
        assert!(report.contains("Memory (GiB): 16\n"));
        assert!(report.contains("Graphics backend: Unknown\n"));
        assert_eq!(report.lines().count(), 10);
        for private in ["/home/person/file", "C:\\Users\\person", "name@example.com", "one\ntwo", "192.0.2.1"] {
            assert_eq!(field(Some(private)), "Unknown");
        }
        assert_eq!(field(Some(&"x".repeat(161))), "Unknown");
        assert_eq!(field(None), "Unknown");
        assert_eq!(cpu_field(Some("Example CPU @ 2.60GHz")), "Example CPU @ 2.60GHz");
        for private in ["Example @ name", "Example @ 1.2.3.4GHz", "Example @ /tmp", "Example@2GHz", "Example @ 2GHz\n", "example.com"] {
            assert_eq!(cpu_field(Some(private)), "Unknown");
        }
    }

    #[test]
    fn os_names_preserve_only_recognized_distro_punctuation() {
        for name in ["Debian GNU/Linux", "Pop!_OS"] {
            let report = format_fields(&ReportFields { os: Some(name.into()), os_version: Some(name.into()), ..Default::default() });
            assert!(report.contains(&format!("OS: {name}\n")));
            assert!(report.contains("OS version: Unknown\n"));
            assert_eq!(field(Some(name)), "Unknown");
        }
        for private in [
            "/home/person",
            "Debian GNU/Linux/secret",
            "Pop!_OS@example.com",
            "name@example.com",
            "192.0.2.1",
            "Debian GNU/Linux\n",
            "Pop!_OS\0",
            "C:\\Users\\person",
        ] {
            assert_eq!(os_field(Some(private)), "Unknown");
        }
        assert_eq!(os_field(Some(&"x".repeat(161))), "Unknown");
        assert_eq!(os_field(None), "Unknown");
        assert_eq!(os_field(Some("Windows")), "Windows");
    }

    #[test]
    fn system_information_requests_stay_with_their_window() {
        let mut app = WordApp::new(
            wordcraft_engine::Session::new(wordcraft_doc::Document::new()),
            crate::Services { system_information: true, ..Default::default() },
        );
        let first_window = app.windows.shown();
        app.open_system_information();
        let Some(first) = app.dialog_host.get::<PreviewDialog>().map(|dialog| dialog.state.clone()) else {
            panic!("first window has no preview");
        };
        app.new_window();
        let second_window = app.windows.shown();
        assert_ne!(first_window, second_window);
        assert!(!app.dialog_host.is_open::<PreviewDialog>());
        app.open_system_information();
        let Some(second) = app.dialog_host.get::<PreviewDialog>().map(|dialog| dialog.state.clone()) else {
            panic!("second window has no preview");
        };
        assert!(!Arc::ptr_eq(&first, &second));
        assert!(app.system_information.needs_runtime());
        *lock(&second) = Phase::Ready("second report".into());
        assert!(app.system_information.needs_runtime(), "the first request still awaits its worker");
        assert!(app.enter_window(first_window));
        assert!(app.dialog_host.get::<PreviewDialog>().is_some_and(|dialog| Arc::ptr_eq(&dialog.state, &first)));
        *lock(&first) = Phase::Ready("first report".into());
        assert!(!app.system_information.needs_runtime());
        assert!(app.enter_window(second_window));
        assert!(app.dialog_host.get::<PreviewDialog>().is_some_and(|dialog| Arc::ptr_eq(&dialog.state, &second)));
        assert!(matches!(&*lock(&second), Phase::Ready(report) if report == "second report"));
    }

    #[test]
    fn preview_copies_only_on_explicit_click_and_reopens_cleanly() {
        let app = WordApp::new(
            wordcraft_engine::Session::new(wordcraft_doc::Document::new()),
            crate::Services { system_information: true, ..Default::default() },
        );
        let mut h = crate::test_harness::builder_with(|| {
            crate::test_harness::install_spec()
                .clipboard(craft::platform::clipboard::Clipboard::new(craft::platform::clipboard::MemoryClipboard::default()))
        })
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        crate::test_harness::frame(&mut h);
        let clip = ClipboardHandle::of(&h.ctx);
        let _ = clip.offer(&[ClipItem::Text("original".into())]);
        let args = json!({"name": "systemInformation"});
        assert!(h.state_mut().execute("ui.dialog", args.clone()).is_err());
        assert!(h.state_mut().run("ui.tab", json!({"tab": "Help"})).is_ok());
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        h.get_by_label("Copy System Information").click();
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        let report = format_fields(&ReportFields { os: Some("Test OS".into()), ..Default::default() });
        if let Some(state) = h.state().dialog_host.get::<PreviewDialog>().map(|dialog| &dialog.state) {
            *lock(state) = Phase::Ready(report.clone());
        }
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        assert_eq!(clip.read_text().ok().flatten().as_deref(), Some("original"));
        let first = h.state().dialog_host.get::<PreviewDialog>().map(|dialog| dialog.state.clone());
        assert!(h.state_mut().run("ui.dialog", args.clone()).is_err());
        h.state_mut().open_system_information();
        assert!(first.as_ref().zip(h.state().dialog_host.get::<PreviewDialog>().map(|dialog| &dialog.state)).is_some_and(|(a, b)| Arc::ptr_eq(a, b)));
        h.get_by_label("Close").click();
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        assert_eq!(clip.read_text().ok().flatten().as_deref(), Some("original"));
        h.get_by_label("Copy System Information").click();
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        if let Some(state) = h.state().dialog_host.get::<PreviewDialog>().map(|dialog| &dialog.state) {
            *lock(state) = Phase::Ready(report.clone());
        }
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        h.get_by_label("Copy").click();
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        assert_eq!(clip.read_text().ok().flatten().as_deref(), Some(report.as_str()));
        h.get_by_label("Close").click();
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        assert!(!h.state().dialog_host.is_open::<PreviewDialog>());
        assert!(h.state_mut().run("ui.dialog", args).is_err());
        h.state_mut().open_system_information();
        assert!(h.state().system_information.needs_runtime());
        assert_eq!(clip.read_text().ok().flatten().as_deref(), Some(report.as_str()));
    }

    #[test]
    fn unavailable_clipboard_submits_only_the_explicit_preview_copy() {
        let app = WordApp::new(
            wordcraft_engine::Session::new(wordcraft_doc::Document::new()),
            crate::Services { system_information: true, ..Default::default() },
        );
        let mut h = crate::test_harness::builder_with(|| {
            use craft::platform::clipboard::{Clipboard, ClipboardError};
            let error = crate::system_clipboard::tests::WriteErrorClipboard(|| ClipboardError::Unavailable);
            crate::test_harness::install_spec().clipboard(Clipboard::new(error))
        })
        .with_size(egui::vec2(1440.0, 900.0))
        .build_ui_state(
            |ui, app: &mut WordApp| {
                app.logic(ui.ctx());
                app.ui(ui);
            },
            app,
        );
        let outputs = |output: &egui::FullOutput| {
            output
                .platform_output
                .commands
                .iter()
                .filter_map(|c| match c {
                    egui::OutputCommand::CopyText(text) => Some(text.clone()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        crate::test_harness::frame(&mut h);
        assert!(outputs(h.output()).is_empty());
        h.state_mut().open_system_information();
        let report = format_fields(&ReportFields { os: Some("Test OS".into()), ..Default::default() });
        if let Some(state) = h.state().dialog_host.get::<PreviewDialog>().map(|dialog| &dialog.state) {
            *lock(state) = Phase::Ready(report.clone());
        }
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
            assert!(outputs(h.output()).is_empty());
        }
        h.get_by_label("Close").click();
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
            assert!(outputs(h.output()).is_empty());
        }
        h.state_mut().open_system_information();
        if let Some(state) = h.state().dialog_host.get::<PreviewDialog>().map(|dialog| &dialog.state) {
            *lock(state) = Phase::Ready(report.clone());
        }
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
            assert!(outputs(h.output()).is_empty());
        }
        h.get_by_label("Copy").click();
        let mut copied = Vec::new();
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
            copied.extend(outputs(h.output()));
        }
        assert_eq!(copied, [report]);
        assert!(h.query_by_label("System information submitted to the clipboard").is_some());
    }
}
