//! The desktop's light or dark choice, known before the first window is drawn (#12317).
//!
//! On Linux and the BSDs the choice comes from the settings portal, over D-Bus. A window drawn
//! before the answer is light, and turns dark when it arrives: a white flash on a dark desktop.
//! So the reading starts early in the launch, and the first window waits for it, for a short
//! while. Windows and macOS hand the choice over with the window itself; nothing waits there.

#[cfg(all(unix, not(target_os = "macos")))]
use craft::platform::appearance::Watcher;
use craft::platform::appearance::{SystemReader, Theme};
use std::time::{Duration, Instant};

/// The longest the first window waits. A desktop that takes longer gets a light window first.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
const PATIENCE: Duration = Duration::from_millis(250);

/// The app's reader of the system's appearance, started ahead of the first window.
pub struct FirstTheme {
    reader: SystemReader,
    /// Tells when the desktop has answered, also when its answer is "no preference", which the
    /// reader can't tell from no answer yet. `None` when the interface does not follow the system.
    first: Option<First>,
}

#[cfg(all(unix, not(target_os = "macos")))]
type First = Watcher;
/// Windows and macOS have no auxiliary watcher.
#[cfg(not(all(unix, not(target_os = "macos"))))]
type First = ();

impl FirstTheme {
    /// Starts reading. `follows_system`: the interface theme is "Use system setting".
    pub fn start(follows_system: bool, wake: impl Fn() + Send + Sync + 'static) -> Self {
        #[cfg(not(all(unix, not(target_os = "macos"))))]
        let _ = follows_system;
        Self {
            reader: SystemReader::start(wake),
            #[cfg(all(unix, not(target_os = "macos")))]
            first: follows_system.then(|| Watcher::start(|| {})).flatten(),
            #[cfg(not(all(unix, not(target_os = "macos"))))]
            first: None,
        }
    }

    /// The reader, once it knows the desktop's choice or [`PATIENCE`] is over.
    pub fn into_reader(self) -> SystemReader {
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(first) = &self.first {
            settle(PATIENCE, |patience| first.wait_first(patience), || self.reader.read().theme);
        }
        drop_apart(self.first);
        self.reader
    }
}

/// Drops `value` on a thread of its own. Dropping a [`Watcher`] waits up to 100 ms for its worker,
/// which would add to [`PATIENCE`] on the first window's path.
fn drop_apart<T: Send + 'static>(value: Option<T>) {
    let Some(value) = value else { return };
    // When no thread can be made, the closure, and so the value, is dropped here instead.
    let _ = std::thread::Builder::new().name("first-theme-cleanup".into()).spawn(move || drop(value));
}

/// Waits until `answer` has the desktop's first answer and, when that is a choice, until `read`
/// gives one too: they ask over connections of their own. At most `patience` in all.
#[cfg_attr(not(all(unix, not(target_os = "macos"))), allow(dead_code))]
fn settle(patience: Duration, answer: impl FnOnce(Duration) -> Option<Theme>, read: impl Fn() -> Option<Theme>) {
    let end = Instant::now() + patience;
    if read().is_some() || answer(patience).is_none() {
        return;
    }
    while read().is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const LONG: Duration = Duration::from_secs(60);

    #[test]
    fn the_first_window_waits_until_the_reader_knows_the_theme() {
        let reads = Cell::new(0);
        let read = || {
            reads.set(reads.get() + 1);
            (reads.get() > 3).then_some(Theme::Dark)
        };
        settle(LONG, |_| Some(Theme::Dark), read);
        assert_eq!(read(), Some(Theme::Dark));
        assert_eq!(reads.get(), 5, "it stops at the first read that has the theme");
    }

    #[test]
    fn a_desktop_without_a_preference_does_not_hold_the_window() {
        let start = Instant::now();
        settle(LONG, |_| None, || None);
        assert!(start.elapsed() < LONG / 2);
    }

    #[test]
    fn a_theme_that_is_already_known_is_not_waited_for() {
        settle(LONG, |_| panic!("asked again"), || Some(Theme::Light));
    }

    #[test]
    fn dropping_the_first_watcher_does_not_hold_the_window() {
        use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
        /// Its drop waits for `release`, then tells `done`.
        struct Slow(Receiver<()>, Sender<()>);
        impl Drop for Slow {
            fn drop(&mut self) {
                let _ = self.0.recv_timeout(LONG);
                let _ = self.1.send(());
            }
        }
        let (release, wait) = channel();
        let (finished, done) = channel();
        drop_apart(Some(Slow(wait, finished)));
        // `drop_apart` has returned while the drop is still waiting for the release.
        assert_eq!(done.try_recv(), Err(TryRecvError::Empty));
        release.send(()).unwrap();
        assert!(done.recv_timeout(LONG).is_ok(), "the value is dropped all the same");
    }

    #[test]
    fn a_reader_that_never_answers_holds_the_window_only_for_the_patience() {
        let start = Instant::now();
        settle(Duration::from_millis(20), |_| Some(Theme::Dark), || None);
        assert!(start.elapsed() >= Duration::from_millis(20));
        assert!(start.elapsed() < LONG / 2);
    }
}
