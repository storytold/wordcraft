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
}

impl Drop for Room {
    fn drop(&mut self) {
        let (files, bytes) = self.budget.0.get();
        self.budget.0.set((files.saturating_sub(1), (bytes - self.size).max(0.0)));
    }
}

/// Most refused files a message names.
const MAX_NAMED: usize = 3;

/// The reason given when the refused files have different ones.
const MIXED: &str = "the files are larger than 200 MB, or too many were dropped at once";

/// The files of one drop that were not read, kept as what the message needs: the first few names, how many there are,
/// and whether one reason holds for all. However many files are refused, this stays small.
#[derive(Default)]
pub(crate) struct Refused {
    names: Vec<String>,
    count: usize,
    why: Option<&'static str>,
    mixed: bool,
}

impl Refused {
    /// Notes a refused file and why.
    pub fn push(&mut self, name: String, why: &'static str) {
        if self.names.len() < MAX_NAMED {
            self.names.push(name);
        }
        self.count += 1;
        match self.why {
            None => self.why = Some(why),
            Some(first) => self.mixed |= first != why,
        }
    }

    /// Whether no file was refused.
    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Adds the files `other` refused, the names after those already here.
    pub fn merge(&mut self, other: Refused) {
        let room = MAX_NAMED - self.names.len();
        self.names.extend(other.names.into_iter().take(room));
        self.count += other.count;
        self.mixed |= other.mixed;
        match (self.why, other.why) {
            (None, why) => self.why = why,
            (Some(first), Some(why)) => self.mixed |= first != why,
            (Some(_), None) => {}
        }
    }

    /// What the user is told: the names, the first few of many, and a reason that holds for all. There is one line for
    /// it, so the files share it.
    pub fn message(&self) -> Option<(String, &'static str)> {
        let first = self.why?;
        let mut names = self.names.join(", ");
        if let Some(more) = self.count.checked_sub(MAX_NAMED).filter(|more| *more > 0) {
            names.push_str(&format!(" (+{more})"));
        }
        Some((names, if self.mixed { MIXED } else { first }))
    }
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
        assert_eq!(budget.0.get().0, 3, "three are being read");
        drop(reading);
        assert_eq!(budget.0.get(), (0, 0.0));

        let small: Vec<_> = (0..1000).filter_map(|_| budget.room_for(1.0).ok()).collect();
        assert_eq!(small.len(), 200, "of a thousand small files");
    }

    /// The files refused in one drop are told in one message, however many there are.
    #[test]
    fn one_message_names_the_refused_files() {
        let (large, many) = ("the file is larger than 200 MB", "too many files were dropped at once");
        let refused = |names: &[&str], why| {
            let mut refused = Refused::default();
            for name in names {
                refused.push((*name).to_string(), why);
            }
            refused
        };
        assert!(Refused::default().is_empty());
        assert_eq!(Refused::default().message(), None);
        assert_eq!(refused(&["a.mp4"], large).message(), Some(("a.mp4".into(), large)));
        assert_eq!(refused(&["a", "b", "c"], many).message(), Some(("a, b, c".into(), many)));
        assert_eq!(refused(&["a", "b", "c", "d", "e"], many).message().map(|r| r.0), Some("a, b, c (+2)".into()));
        let mut mixed = refused(&["a"], large);
        mixed.merge(refused(&["b"], many));
        assert!(mixed.message().is_some_and(|(names, why)| names == "a, b" && why.contains("200 MB") && why.contains("too many")));
    }

    /// A drop of a great many files keeps only the names its message shows.
    #[test]
    fn the_refused_list_stays_small() {
        let mut refused = Refused::default();
        for i in 0..10_000 {
            refused.push(format!("f{i}"), "too many files were dropped at once");
        }
        let mut other = Refused::default();
        other.push("g".into(), "too many files were dropped at once");
        refused.merge(other);
        assert_eq!(refused.names.len(), MAX_NAMED);
        assert_eq!(refused.message().map(|r| r.0), Some("f0, f1, f2 (+9998)".into()));
    }
}
