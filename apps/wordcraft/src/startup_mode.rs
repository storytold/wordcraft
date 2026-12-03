//! Which root WordCraft starts with, and the one fallback to normal windows.
//!
//! The windowless root is the default. `WORDCRAFT_WINDOWLESS_TRIAL=0` (exactly `0`) rolls back to
//! a windowed root; any other value, or none, keeps the default. On Linux and the BSDs the
//! windowless bootstrap supports only native Wayland, so a start whose event loop winit will open
//! on X11 or XWayland starts windowed from the outset and never retries ([`winit_picks_x11`]).
//!
//! Everything else is decided by eframe, from the display it actually connected to: its windowless
//! bootstrap returns [`eframe::Error::UnsupportedConfiguration`] for an X11 display handle (and,
//! on macOS and Windows, for a renderer bootstrap it cannot use) before it calls the app creator
//! and before any root window exists. With `run_and_return` that error comes back out of
//! `run_native`, the thread's event loop stays cached, and a second `run_native` on this thread
//! reuses it. [`run`] then starts once more with normal windows, only when the creator has not
//! started. Every other error, a second `UnsupportedConfiguration`, and any error after the
//! creator started (including a document window whose surface cannot be attached later, which
//! eframe reports per document) is returned unchanged.
//!
//! Source-only caveat: on a native Wayland display eframe's logical root takes the launcher's
//! activation token before the renderer starts, so a fallback window there may open without it.

use std::cell::RefCell;
use std::rc::Rc;

use eframe::RootViewportMode;

/// The variable that rolls the windowless root back to a windowed one, with the value `0`.
pub(crate) const ROLLBACK_VAR: &str = "WORDCRAFT_WINDOWLESS_TRIAL";

/// The root mode of the first start: windowed when rolled back or when winit opens X11.
pub(crate) fn first_mode(rollback: Option<&std::ffi::OsStr>, x11: bool) -> RootViewportMode {
    if x11 || rollback.is_some_and(|v| v == "0") { RootViewportMode::Windowed } else { RootViewportMode::Windowless }
}

/// Whether winit's event loop opens on X11 (XWayland included): forced by the app, or unforced
/// with no Wayland display and an X server. Mirrors the pinned winit's choice exactly: empty and
/// non-Unicode values count as unset, and Wayland wins over `DISPLAY` when unforced. Neither set
/// means winit fails to start at all, which no mode changes.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn winit_picks_x11(forced_x11: bool, env: impl Fn(&str) -> Option<std::ffi::OsString>) -> bool {
    let set = |name: &str| env(name).is_some_and(|v| v.to_str().is_some_and(|v| !v.is_empty()));
    forced_x11 || (!set("WAYLAND_DISPLAY") && !set("WAYLAND_SOCKET") && set("DISPLAY"))
}

/// The app's one-shot startup inputs, shared by every start but taken by one app creator only.
pub(crate) struct OneShot<T>(Rc<RefCell<Option<T>>>);

impl<T> Clone for OneShot<T> {
    fn clone(&self) -> Self {
        Self(Rc::clone(&self.0))
    }
}

impl<T> OneShot<T> {
    /// The inputs, for the app creator that runs; `None` once any creator has taken them.
    pub(crate) fn take(&self) -> Option<T> {
        self.0.borrow_mut().take()
    }

    fn untouched(&self) -> bool {
        self.0.borrow().is_some()
    }
}

/// Starts the app in `first` mode through `launch`, and once more with normal windows when a
/// windowless start was refused as unsupported before its app creator took `inputs`.
pub(crate) fn run<T>(first: RootViewportMode, inputs: T, mut launch: impl FnMut(RootViewportMode, OneShot<T>) -> eframe::Result) -> eframe::Result {
    let inputs = OneShot(Rc::new(RefCell::new(Some(inputs))));
    match launch(first, inputs.clone()) {
        Err(eframe::Error::UnsupportedConfiguration(reason)) if first == RootViewportMode::Windowless && inputs.untouched() => {
            log::warn!("windowless start unsupported here ({reason}); opening normal windows instead");
            launch(RootViewportMode::Windowed, inputs)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use RootViewportMode::{Windowed, Windowless};

    fn unsupported() -> eframe::Result {
        Err(eframe::Error::UnsupportedConfiguration("windowless root: X11".into()))
    }

    /// Runs the real policy with scripted starts; each step sees whether it may create the app and
    /// returns that start's result. Returns the modes started, the modes that created the app, and
    /// the result.
    fn script(first: RootViewportMode, mut steps: Vec<(bool, eframe::Result)>) -> (Vec<RootViewportMode>, Vec<RootViewportMode>, eframe::Result) {
        steps.reverse();
        let mut started = Vec::new();
        let mut created = Vec::new();
        let result = run(first, "inputs", |mode, inputs| {
            started.push(mode);
            let (creates, result) = steps.pop().unwrap_or((false, Ok(())));
            if creates && inputs.take().is_some() {
                created.push(mode);
            }
            result
        });
        (started, created, result)
    }

    #[test]
    fn an_unsupported_windowless_bootstrap_starts_once_more_with_windows() {
        let (started, created, result) = script(Windowless, vec![(false, unsupported()), (true, Ok(()))]);
        assert_eq!(started, [Windowless, Windowed]);
        assert_eq!(created, [Windowed], "the inputs reach the windowed start's creator, once");
        assert!(result.is_ok());
    }

    #[test]
    fn the_windowed_start_is_the_last_one() {
        let (started, created, result) = script(Windowless, vec![(false, unsupported()), (false, unsupported())]);
        assert_eq!(started, [Windowless, Windowed]);
        assert!(created.is_empty());
        assert!(matches!(result, Err(eframe::Error::UnsupportedConfiguration(_))));
    }

    #[test]
    fn a_windowed_start_is_never_retried() {
        let (started, _, result) = script(first_mode(None, true), vec![(false, unsupported())]);
        assert_eq!(started, [Windowed], "X11 starts windowed, once");
        assert!(matches!(result, Err(eframe::Error::UnsupportedConfiguration(_))));
    }

    #[test]
    fn other_errors_come_back_unchanged() {
        let (started, _, result) = script(Windowless, vec![(false, Err(eframe::Error::AppCreation("no runtime".into())))]);
        assert_eq!(started, [Windowless]);
        assert!(matches!(result, Err(eframe::Error::AppCreation(e)) if e.to_string() == "no runtime"));
    }

    #[test]
    fn nothing_starts_again_once_the_app_creator_ran() {
        let (started, created, result) = script(Windowless, vec![(true, unsupported())]);
        assert_eq!((started, created), (vec![Windowless], vec![Windowless]));
        assert!(matches!(result, Err(eframe::Error::UnsupportedConfiguration(_))));
    }

    #[test]
    fn only_exactly_zero_rolls_back() {
        let var = |v: &str| Some(std::ffi::OsString::from(v));
        assert_eq!(first_mode(var("0").as_deref(), false), Windowed);
        for value in [None, var("1"), var(""), var("off"), var(" 0")] {
            assert_eq!(first_mode(value.as_deref(), false), Windowless, "{value:?}");
        }
    }

    /// The pinned winit opens Wayland whenever a Wayland display is named and the app forces
    /// nothing, even with `DISPLAY` set; X11 only when forced or with no Wayland display.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn x11_is_what_winit_opens_not_what_the_session_says() {
        use std::os::unix::ffi::OsStringExt;
        let picks = |forced, vars: &[(&str, &str)]| {
            winit_picks_x11(forced, |name| vars.iter().find(|(k, _)| *k == name).map(|(_, v)| std::ffi::OsString::from(v)))
        };
        let both = [("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "wayland-0")];
        assert!(picks(true, &both), "forced XWayland");
        assert!(!picks(false, &both), "unforced, Wayland wins");
        assert!(!picks(false, &[("DISPLAY", ":0"), ("WAYLAND_SOCKET", "3")]));
        assert!(picks(false, &[("DISPLAY", ":0"), ("WAYLAND_DISPLAY", "")]), "an empty Wayland display is unset");
        assert!(!picks(false, &[]));
        let non_unicode = |name: &str| match name {
            "DISPLAY" => Some(":0".into()),
            "WAYLAND_DISPLAY" => Some(std::ffi::OsString::from_vec(b"w\xe9".to_vec())),
            _ => None,
        };
        assert!(winit_picks_x11(false, non_unicode), "winit reads a non-Unicode Wayland display as unset");
    }
}
