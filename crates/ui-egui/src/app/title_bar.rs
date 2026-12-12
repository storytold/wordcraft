//! File › Options › General › Use system title bar (#78): the window's frame follows the setting at
//! once. craft-window decides the frame (`policy::decide_for`, as at start-up); the root window's
//! frame is the one further windows open with.

use craft::ui::runtime::windows::WindowHost;
use craft::ui::shell::Frame;
use craft::window::Prefix;
use craft::window::policy::{self, TitleBarPref};

use super::WordApp;

/// The override variable's prefix, `WORDCRAFT_TITLEBAR`, as at start-up.
const PREFIX: &str = "WORDCRAFT";

/// The framework's title-bar choice for Use system title bar's value.
#[must_use]
pub fn title_bar_pref(system_title_bar: bool) -> TitleBarPref {
    if system_title_bar { TitleBarPref::System } else { TitleBarPref::Integrated }
}

impl WordApp {
    /// Follow Use system title bar at once, from the window being drawn. The window opened with the
    /// saved setting's frame, so the first pass only notes it; a later change gets the frame the
    /// policy decides for it, read from the desktop as at start-up (its button layout included).
    pub(crate) fn follow_title_bar(&mut self, ctx: &egui::Context) {
        let system = self.ui.system_title_bar;
        if self.title_bar_applied.replace(system).is_none_or(|was| was == system) {
            return;
        }
        let host = WindowHost::of(ctx);
        host.set_root_frame(policy::decide_for(Prefix::new(PREFIX), host.shell().backend, title_bar_pref(system)));
    }

    /// Whether Use system title bar changes anything here: the policy gives the desktop the window
    /// was framed for another frame for each setting. It doesn't on the web, on a tiling window
    /// manager, or where `WORDCRAFT_TITLEBAR` decides; nor before the window's frame is known.
    pub(crate) fn system_title_bar_applies(&self) -> bool {
        let Some(ctx) = &self.ctx else { return false };
        let host = WindowHost::of(ctx);
        let Some(desktop) = host.desktop() else { return false };
        let env = std::env::var(Prefix::new(PREFIX).var_name()).or_else(|_| std::env::var(Prefix::default().var_name())).ok();
        let frame = |pref| {
            policy::decide(
                policy::Os::current(),
                policy::Runtime::current(),
                host.shell().backend,
                &desktop,
                policy::WindowKind::Main,
                pref,
                env.as_deref(),
            )
            .frame
        };
        frame(TitleBarPref::Integrated) != frame(TitleBarPref::System)
    }

    /// Whether the app draws the window buttons (the command's `appDrawsFrame`): what the setting
    /// asks for where it applies, otherwise the frame the window has.
    pub(crate) fn draws_window_frame(&self) -> bool {
        if self.system_title_bar_applies() {
            return !self.ui.system_title_bar;
        }
        self.ctx.as_ref().is_some_and(|ctx| matches!(WindowHost::of(ctx).frame(), Frame::Integrated(_)))
    }
}
