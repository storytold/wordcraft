//! What the files dropped on the page may read into memory, which holds 4 GB in all: an aborted page loses unsaved work.

use std::cell::Cell;
use std::rc::Rc;

/// Most bytes of dropped files read at one time, and so the largest one (as for a pasted picture).
const MAX_BYTES: f64 = (200u32 << 20) as f64;
/// Most dropped files read at one time: a folder's worth, not a disk's.
const MAX_FILES: u32 = 200;

/// The dropped files being read now.
#[derive(Clone, Default)]
pub(crate) struct DropBudget(Rc<Cell<(u32, f64)>>);

/// Room for one file, given back when this is dropped: once the file was read, or couldn't be.
pub(crate) struct Room {
    budget: DropBudget,
    size: f64,
}

impl DropBudget {
    /// Room for a file of `size` bytes, which the browser tells without reading it; or why there is none.
    pub fn room_for(&self, size: f64) -> Result<Room, &'static str> {
        let (files, bytes) = self.0.get();
        if size.is_nan() || size > MAX_BYTES {
            return Err("the file is larger than 200 MB");
        }
        if files >= MAX_FILES || bytes + size > MAX_BYTES {
            return Err("too many files were dropped at once");
        }
        self.0.set((files + 1, bytes + size));
        Ok(Room { budget: self.clone(), size })
    }

    /// Whether no dropped file is being read.
    pub fn is_idle(&self) -> bool {
        self.0.get().0 == 0
    }
}

impl Drop for Room {
    fn drop(&mut self) {
        let (files, bytes) = self.budget.0.get();
        self.budget.0.set((files.saturating_sub(1), (bytes - self.size).max(0.0)));
    }
}

/// Most refused files a message names.
const MAX_NAMED: usize = 3;

/// What the user is told of the files that were `refused` since the last such message, each with why: their names, the
/// first few of many, and a reason that holds for all. There is one line for it, so they share it.
pub(crate) fn refusal(refused: &[(String, &'static str)]) -> Option<(String, &'static str)> {
    let (_, first) = refused.first()?;
    let mut names = refused.iter().take(MAX_NAMED).map(|(name, _)| name.as_str()).collect::<Vec<_>>().join(", ");
    if let Some(more) = refused.len().checked_sub(MAX_NAMED).filter(|more| *more > 0) {
        names.push_str(&format!(" (+{more})"));
    }
    let same = refused.iter().all(|(_, why)| why == first);
    Some((names, if same { first } else { "the files are larger than 200 MB, or too many were dropped at once" }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: f64 = 1024.0 * 1024.0;

    #[test]
    fn a_file_over_the_limit_is_refused_and_the_next_one_is_read() {
        let budget = DropBudget::default();
        assert_eq!(budget.room_for(3000.0 * MB).err(), Some("the file is larger than 200 MB"));
        assert!(budget.room_for(f64::NAN).is_err());
        assert!(budget.room_for(200.0 * MB).is_ok());
    }

    /// Files are refused while those before them are being read, across drops, and have room again after.
    #[test]
    fn the_files_being_read_share_the_limit() {
        let budget = DropBudget::default();
        let mut reading: Vec<Room> = (0..4).map(|_| budget.room_for(50.0 * MB).ok().unwrap()).collect();
        assert_eq!(budget.room_for(1.0).err(), Some("too many files were dropped at once"));
        reading.pop();
        assert!(budget.room_for(50.0 * MB).is_ok(), "one was read");
        assert!(!budget.is_idle());
        drop(reading);
        assert!(budget.is_idle());
        assert_eq!(budget.0.get(), (0, 0.0));

        let small: Vec<_> = (0..1000).filter_map(|_| budget.room_for(1.0).ok()).collect();
        assert_eq!(small.len(), 200, "of a thousand small files");
    }

    /// The files refused in one drop are told in one message, however many there are.
    #[test]
    fn one_message_names_the_refused_files() {
        let (large, many) = ("the file is larger than 200 MB", "too many files were dropped at once");
        let refused = |names: &[&str], why| names.iter().map(|name| ((*name).to_string(), why)).collect::<Vec<_>>();
        assert_eq!(refusal(&[]), None);
        assert_eq!(refusal(&refused(&["a.mp4"], large)), Some(("a.mp4".into(), large)));
        assert_eq!(refusal(&refused(&["a", "b", "c"], many)), Some(("a, b, c".into(), many)));
        assert_eq!(refusal(&refused(&["a", "b", "c", "d", "e"], many)).map(|r| r.0), Some("a, b, c (+2)".into()));
        let mixed = [refused(&["a"], large), refused(&["b"], many)].concat();
        assert!(refusal(&mixed).is_some_and(|(names, why)| names == "a, b" && why.contains("200 MB") && why.contains("too many")));
    }
}
