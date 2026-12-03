//! Native parent windows for document-owned file pickers in windowless mode.

use std::collections::HashMap;
use std::num::NonZeroU64;
use std::sync::{Arc, Mutex, Weak};

use craft::dialogs::service::FilePanels;
use craft::platform::open::IntakeSender;
use craft::ui::dialog::DialogHost;
use eframe::{ViewportHooks, ViewportWindowKey};
use egui::{Context, RawInput, ViewportId};
use winit::window::Window;
use wordcraft_ui_egui::file_dialogs::{NativeWindowLookup, OwnerPanels, ParentLease};

use crate::drop_intake::ChildDrops;

/// The latest successful attachment for each viewport. The registry does not keep windows alive.
#[derive(Clone, Default)]
pub(crate) struct DocumentWindows(Arc<Mutex<HashMap<ViewportId, (ViewportWindowKey, Weak<Window>)>>>);

impl DocumentWindows {
    pub(crate) fn hooks(&self, drops: IntakeSender) -> Arc<dyn ViewportHooks> {
        Arc::new(DocumentHooks { windows: self.clone(), drops: ChildDrops(drops) })
    }
}

struct DocumentHooks {
    windows: DocumentWindows,
    drops: ChildDrops,
}

impl ViewportHooks for DocumentHooks {
    fn window_attached(&self, key: ViewportWindowKey, window: Weak<Window>) {
        let mut attached = self.windows.0.lock().unwrap_or_else(|e| e.into_inner());
        attached.insert(key.viewport_id(), (key, window));
    }

    fn window_detached(&self, key: ViewportWindowKey) {
        let mut attached = self.windows.0.lock().unwrap_or_else(|e| e.into_inner());
        if attached.get(&key.viewport_id()).is_some_and(|(current, _)| *current == key) {
            attached.remove(&key.viewport_id());
        }
    }

    fn raw_input(&self, ctx: &Context, raw: &mut RawInput) {
        self.drops.raw_input(ctx, raw);
    }
}

impl NativeWindowLookup for DocumentWindows {
    fn incarnation(&self, viewport: ViewportId) -> Option<NonZeroU64> {
        let attached = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let (key, weak) = attached.get(&viewport)?;
        (weak.strong_count() > 0).then(|| key.incarnation())
    }
}

impl OwnerPanels for DocumentWindows {
    fn pump_parented(
        &mut self,
        viewport: ViewportId,
        incarnation: NonZeroU64,
        panels: &mut FilePanels,
        host: &mut DialogHost,
    ) -> Option<ParentLease> {
        // Upgrade only the exact live incarnation, on the event-loop thread. Never hold the
        // registry lock across the pump (macOS can enter native dialog code here).
        let parent = {
            let attached = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let (key, weak) = attached.get(&viewport)?;
            if key.incarnation() != incarnation {
                return None;
            }
            weak.upgrade()?
        };
        panels.pump_with(host, Some(parent.as_ref()));
        // rfd can use the copied handles on a later worker callback. The router retains this
        // lease through backend completion even if the initiating document detached meanwhile.
        Some(ParentLease::new(parent))
    }

    fn pump_unparented(&mut self, panels: &mut FilePanels, host: &mut DialogHost) {
        // The router allows this only for an explicitly in-app request or an already launched
        // operation with an empty native queue. It cannot open an unowned system dialog here.
        panels.pump_with::<eframe::Frame>(host, None);
    }
}
