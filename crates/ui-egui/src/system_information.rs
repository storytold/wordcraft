//! Desktop Help preview. Collection begins on request and copying requires a second gesture.

use std::sync::{Arc, Mutex, MutexGuard, mpsc};

use craft::platform::diagnostics::{self, RuntimeDiagnostics, SystemDiagnostics};
use craft::ui::dialog::{Dialog, DialogId, DialogResult, DialogStack, StackDialog, dialog_id};
use craft::ui::runtime::access::{Politeness, announce};
use craft::ui::runtime::commands::{ClipItem, ClipboardHandle};
use craft::ui::sections::{DialogRole, FooterButton};

use crate::{WordApp, tl};

#[derive(Default)]
pub(crate) struct Preview {
    current: Option<Arc<Mutex<Phase>>>,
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
        if let Some(previous) = self.current.take() {
            *lock(&previous) = Phase::Closed;
        }
        let state = Arc::new(Mutex::new(Phase::NeedsRuntime));
        self.current = Some(state.clone());
        PreviewDialog { state, copied: None }
    }

    fn needs_runtime(&self) -> bool {
        self.current.as_ref().is_some_and(|state| matches!(*lock(state), Phase::NeedsRuntime))
    }
}

pub(crate) struct PreviewDialog {
    state: Arc<Mutex<Phase>>,
    copied: Option<bool>,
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
                ui.label(tl!("Review this information before copying it. No documents or logs are included."));
                match &*state {
                    Phase::Ready(text) => {
                        ui.add(egui::Label::new(text.as_str()).selectable(true));
                        if ui.button(tl!("Copy")).clicked() {
                            let copied = ClipboardHandle::of(ui.ctx())
                                .offer(&[ClipItem::Text(text.as_str().into())])
                                .is_ok_and(|r| matches!(r, craft::platform::clipboard::Written::Written));
                            self.copied = Some(copied);
                            announce(
                                ui.ctx(),
                                if copied { tl!("System information copied") } else { tl!("Could not copy system information") },
                                Politeness::Polite,
                            );
                        }
                        if let Some(copied) = self.copied {
                            ui.label(if copied { tl!("System information copied") } else { tl!("Could not copy system information") });
                        }
                    }
                    Phase::Unavailable => {
                        ui.label(tl!("System information is unavailable on this device."));
                    }
                    _ => {
                        ui.spinner();
                        ui.label(tl!("Collecting system information…"));
                    }
                }
            });
        shown.output.closed.map(|_| DialogResult::Cancel)
    }
}

/// Reject multiline, path-like and address-like values, and bound each displayed field.
fn field(value: Option<&str>) -> String {
    let Some(value) = value.map(str::trim).filter(|s| !s.is_empty() && s.chars().count() <= 160) else {
        return "Unknown".into();
    };
    if !value.chars().all(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_' | '.' | '(' | ')' | '+' | ','))
        || value.split(|c: char| !c.is_ascii_digit() && c != '.').any(|s| s.parse::<std::net::Ipv4Addr>().is_ok())
    {
        return "Unknown".into();
    }
    value.to_owned()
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
        format!("OS: {}", field(info.os.as_deref())),
        format!("OS version: {}", field(info.os_version.as_deref())),
        format!("Architecture: {}", field(info.architecture.as_deref())),
        format!("CPU: {}", field(info.cpu.as_deref())),
        format!("Logical CPUs: {}", info.logical_cpus.map_or_else(|| "Unknown".into(), |v| v.to_string())),
        format!("Memory (GiB): {}", info.memory_gib.map_or_else(|| "Unknown".into(), |v| v.to_string())),
        format!("Graphics adapter: {}", field(info.adapter.as_deref())),
        format!("Graphics backend: {}", field(info.backend.as_deref())),
    ]
    .join("\n")
        + "\n"
}

impl WordApp {
    /// The desktop host takes its existing renderer snapshot only after Help requests a preview.
    pub fn system_information_needs_runtime(&self) -> bool {
        self.system_information.needs_runtime()
    }

    /// Start one worker for the open preview. Closing drops its receiver.
    pub fn collect_system_information(&mut self, runtime: RuntimeDiagnostics) {
        let Some(state) = &self.system_information.current else { return };
        let mut state = lock(state);
        if !matches!(*state, Phase::NeedsRuntime) {
            return;
        }
        let (tx, rx) = mpsc::channel();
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

#[cfg(test)]
mod tests {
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
        if let Some(state) = &h.state().system_information.current {
            *lock(state) = Phase::Ready(report.clone());
        }
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        assert_eq!(clip.read_text().ok().flatten().as_deref(), Some("original"));
        let first = h.state().system_information.current.clone();
        assert!(h.state_mut().run("ui.dialog", args.clone()).is_ok());
        assert!(first.as_ref().zip(h.state().system_information.current.as_ref()).is_some_and(|(a, b)| Arc::ptr_eq(a, b)));
        h.get_by_label("Close").click();
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        assert_eq!(clip.read_text().ok().flatten().as_deref(), Some("original"));
        h.get_by_label("Copy System Information").click();
        for _ in 0..3 {
            crate::test_harness::frame(&mut h);
        }
        if let Some(state) = &h.state().system_information.current {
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
        assert!(h.state_mut().run("ui.dialog", args).is_ok());
        assert!(h.state().system_information.needs_runtime());
        assert_eq!(clip.read_text().ok().flatten().as_deref(), Some(report.as_str()));
    }
}
