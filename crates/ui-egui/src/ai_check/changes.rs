//! What a suggestion changes, word by word, so a card marks only the words that differ.

/// Whether a stretch of a suggestion stays, goes or comes in.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Change {
    Same,
    Old,
    New,
}

/// The most comparisons made for one suggestion; past it, the whole stretch counts as changed.
const MAX_WORK: usize = 1_000_000;

/// `old` turned into `new`, in reading order: what stays, and at each change what goes and then what comes in.
pub(crate) fn changes(old: &str, new: &str) -> Vec<(Change, String)> {
    let (a, b) = (tokens(old), tokens(new));
    let start = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    let (a, b) = (a.split_at(start), b.split_at(start));
    let end = a.1.iter().rev().zip(b.1.iter().rev()).take_while(|(x, y)| x == y).count();
    let (a_mid, tail) = a.1.split_at(a.1.len() - end);
    let (b_mid, _) = b.1.split_at(b.1.len() - end);

    let mut all: Vec<Stretch> = vec![Stretch::same(a.0.concat())];
    all.extend(middle(a_mid, b_mid));
    all.push(Stretch::same(tail.concat()));
    let mut shown: Vec<(Change, String)> = Vec::new();
    for stretch in joined(all) {
        for (change, text) in [(Change::Same, stretch.same), (Change::Old, stretch.old), (Change::New, stretch.new)] {
            if !text.is_empty() {
                shown.push((change, text));
            }
        }
    }
    shown
}

/// Text that stays, or text that goes with what comes in for it.
#[derive(Default)]
struct Stretch {
    same: String,
    old: String,
    new: String,
}

impl Stretch {
    fn same(text: String) -> Self {
        Self { same: text, ..Self::default() }
    }
}

/// Words, stretches of spaces, and single marks: a comma that becomes a period leaves the word before it alone.
fn tokens(text: &str) -> Vec<&str> {
    let kind = |c: char| match c {
        c if c.is_alphanumeric() || matches!(c, '\'' | '’') => 0,
        c if c.is_whitespace() => 1,
        _ => 2,
    };
    let mut all = Vec::new();
    let mut from = 0;
    let mut last = None;
    for (at, c) in text.char_indices() {
        let now = kind(c);
        if last.is_some_and(|last| last != now || now == 2) {
            all.extend(text.get(from..at));
            from = at;
        }
        last = Some(now);
    }
    all.extend(text.get(from..).filter(|rest| !rest.is_empty()));
    all
}

/// The longest common sequence of `a` and `b`, and the changes between.
fn middle(a: &[&str], b: &[&str]) -> Vec<Stretch> {
    if a.len().saturating_mul(b.len()) > MAX_WORK {
        return vec![Stretch { old: a.concat(), new: b.concat(), ..Default::default() }];
    }
    // `common[i][j]`: how many tokens `a[i..]` and `b[j..]` can share.
    let mut common: Vec<Vec<u32>> = vec![vec![0; b.len() + 1]];
    let at = |row: &[u32], j: usize| row.get(j).copied().unwrap_or(0);
    for x in a.iter().rev() {
        let below = common.last().map(Vec::as_slice).unwrap_or_default();
        let mut row = vec![0; b.len() + 1];
        let mut right = 0;
        for (j, y) in b.iter().enumerate().rev() {
            right = if x == y { at(below, j + 1) + 1 } else { at(below, j).max(right) };
            if let Some(cell) = row.get_mut(j) {
                *cell = right;
            }
        }
        common.push(row);
    }
    common.reverse();
    let count = |i: usize, j: usize| common.get(i).map_or(0, |row| at(row, j));

    let mut all: Vec<Stretch> = Vec::new();
    let (mut i, mut j) = (0, 0);
    let mut open = Stretch::default();
    while i < a.len() || j < b.len() {
        match (a.get(i), b.get(j)) {
            (Some(x), Some(y)) if x == y => {
                if !open.old.is_empty() || !open.new.is_empty() {
                    all.push(std::mem::take(&mut open));
                }
                open.same.push_str(x);
                all.push(std::mem::take(&mut open));
                (i, j) = (i + 1, j + 1);
            }
            (Some(x), y) if y.is_none() || count(i + 1, j) >= count(i, j + 1) => {
                open.old.push_str(x);
                i += 1;
            }
            (_, Some(y)) => {
                open.new.push_str(y);
                j += 1;
            }
            _ => break,
        }
    }
    all.push(open);
    all
}

/// Joins neighbors, and takes a lone word left between two changes into them: scattered matches read worse than one
/// change.
fn joined(all: Vec<Stretch>) -> Vec<Stretch> {
    let mut merged: Vec<Stretch> = Vec::new();
    for next in all {
        match merged.last_mut() {
            _ if next.same.is_empty() && next.old.is_empty() && next.new.is_empty() => {}
            Some(last) if !last.same.is_empty() && !next.same.is_empty() => last.same.push_str(&next.same),
            _ => merged.push(next),
        }
    }
    let count = merged.len();
    let mut done: Vec<Stretch> = Vec::new();
    for (n, next) in merged.into_iter().enumerate() {
        let lone = n > 0 && n + 1 < count && next.same.split_whitespace().count() <= 1;
        match done.last_mut() {
            Some(last) if last.same.is_empty() && next.same.is_empty() => {
                last.old.push_str(&next.old);
                last.new.push_str(&next.new);
            }
            Some(last) if last.same.is_empty() && lone => {
                last.old.push_str(&next.same);
                last.new.push_str(&next.same);
            }
            _ => done.push(next),
        }
    }
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn marked(old: &str, new: &str) -> String {
        let show = |(change, text): (Change, String)| match change {
            Change::Same => text,
            Change::Old => format!("[-{text}-]"),
            Change::New => format!("[+{text}+]"),
        };
        changes(old, new).into_iter().map(show).collect()
    }

    /// Only the words that differ are marked, and the marks add up to both texts.
    #[test]
    fn only_the_words_that_differ_are_marked() {
        let old = "Ann shut the book, the act of a woman who'd made her point and didn't care to repeat it.";
        let new = "Ann shut the book. She'd made her point and didn't care to repeat it.";
        assert_eq!(marked(old, new), "Ann shut the book[-, the act of a woman who'd-][+. She'd+] made her point and didn't care to repeat it.");
        assert_eq!(marked("recieved", "received"), "[-recieved-][+received+]");
        assert_eq!(marked("and opened.", "and opened it."), "and opened[+ it+].");
        assert_eq!(marked("gone", ""), "[-gone-]");

        let long = "one two, three ".repeat(900);
        let texts = [old, new, "", "a", "Zoë’s café — closed", " the  the ", long.as_str(), "b a b c a, b"];
        for old in texts {
            for new in texts {
                let all = changes(old, new);
                let side = |gone: Change| all.iter().filter(|(c, _)| *c != gone).map(|(_, t)| t.as_str()).collect::<String>();
                assert_eq!((side(Change::New).as_str(), side(Change::Old).as_str()), (old, new));
            }
        }
    }
}
