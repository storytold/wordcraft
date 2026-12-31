use std::sync::mpsc::{self, Receiver, TryRecvError};

use serde_json::{Value, json};

use crate::{PrintPaper, WordApp, print_page::NO_SCALING};

/// A selection key belongs to one generation of one queue's catalog.
pub(super) fn is_key(key: &str) -> bool {
    key.starts_with("queue:")
}

#[derive(Default)]
pub(crate) struct QueuePapers {
    queue: String,
    generation: u64,
    requested: bool,
    pending: Option<(u64, Receiver<Vec<PrintPaper>>)>,
    pub(crate) forms: Vec<(String, PrintPaper)>,
}

impl QueuePapers {
    /// Resolve a driver form using the active queue and the last catalog it returned.
    pub(crate) fn form(&self, queue: &str, key: &str) -> Option<&PrintPaper> {
        (self.queue == queue).then_some(())?;
        self.forms.iter().find(|(id, _)| id == key).map(|(_, form)| form)
    }

    /// Without a media key, the driver's form is selected by its exact dimensions.
    pub(crate) fn requires_exact(&self, queue: &str, key: &str) -> bool {
        self.form(queue, key).is_some_and(|form| form.media.is_none())
    }

    /// Use the same physical sheet dimensions in the preview, export and spool PDF.
    pub(crate) fn resolve(&self, params: &mut Value, queue: &str) -> Result<Option<&PrintPaper>, String> {
        // Only a form from this queue's catalog sets a physical size; a raw [width, height] would bypass it.
        if params.get("paper").is_some_and(Value::is_array) {
            return Err(tl!("Choose a paper size from the selected printer.").to_owned());
        }
        let Some(key) = params.get("paper").and_then(Value::as_str).filter(|key| is_key(key)) else { return Ok(None) };
        let form = self.form(queue, key).ok_or_else(|| tl!("Choose a paper size from the selected printer.").to_owned())?;
        params["paper"] = json!([form.size.0, form.size.1]);
        Ok(Some(form))
    }

    fn update(&mut self, queue: &str, refresh: bool, provider: Option<fn(&str) -> Vec<PrintPaper>>, ctx: Option<&egui::Context>) -> bool {
        let reset = self.queue != queue || refresh;
        if reset {
            self.queue = queue.to_owned();
            self.generation = self.generation.wrapping_add(1);
            self.requested = false;
            self.forms.clear();
            // An obsolete lookup must not hold up the new queue's: its result is dropped (the generation check
            // would reject it anyway), and the new queue's lookup starts on this same pass.
            self.pending = None;
        }
        if let Some((generation, receiver)) = &self.pending {
            match receiver.try_recv() {
                Ok(forms) => {
                    if *generation == self.generation {
                        self.forms = forms
                            .into_iter()
                            .filter(|form| [form.size.0, form.size.1].iter().all(|n| (1.0..=14_400.0).contains(n)))
                            .enumerate()
                            .map(|(index, form)| (format!("queue:{generation}:{}:{index}", self.queue), form))
                            .collect();
                    }
                    self.pending = None;
                }
                Err(TryRecvError::Disconnected) => self.pending = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if !self.requested
            && self.pending.is_none()
            && !queue.is_empty()
            && let Some(provider) = provider
        {
            self.requested = true;
            let (send, receive) = mpsc::channel();
            let queue = queue.to_owned();
            let ctx = ctx.cloned();
            if std::thread::Builder::new()
                .name("printer-paper".to_owned())
                .spawn(move || {
                    let _ = send.send(provider(&queue));
                    if let Some(ctx) = ctx {
                        ctx.request_repaint();
                    }
                })
                .is_ok()
            {
                self.pending = Some((self.generation, receive));
            }
        }
        reset
    }
}

pub(crate) fn update(app: &mut WordApp, refresh: bool, ctx: Option<&egui::Context>) {
    let queue = super::printer_name(&app.printing.settings);
    if app.print.papers.update(queue, refresh, app.services.print_papers, ctx) && is_key(&app.print.settings.paper) {
        app.print.settings.paper = NO_SCALING.into();
    }
    if app.print.papers.pending.is_some()
        && let Some(ctx) = ctx
    {
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

#[cfg(windows)]
pub fn native_print_papers(queue: &str) -> Vec<PrintPaper> {
    let mut forms: Vec<PrintPaper> = Vec::new();
    for form in craft::print::printer_papers(queue) {
        let (w, h) = (form.width as f32, form.height as f32);
        let size = (w.min(h), w.max(h));
        // The Windows API selects a form by size. Same-size driver choices belong in Properties.
        if !forms.iter().any(|form| (form.size.0 - size.0).abs() < 0.1 && (form.size.1 - size.1).abs() < 0.1) {
            forms.push(PrintPaper { name: form.name, size, media: None });
        }
    }
    forms
}

#[cfg(unix)]
pub fn native_print_papers(queue: &str) -> Vec<PrintPaper> {
    craft::print::cups::media_catalog(queue)
        .sizes
        .into_iter()
        .map(|form| PrintPaper { name: form.label, size: (form.width as f32, form.height as f32), media: Some(form.key) })
        .collect()
}
