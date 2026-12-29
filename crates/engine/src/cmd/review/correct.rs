//! Automatic correction (`review.correctAll`): the text itself is corrected, and the screen shows
//! what went in (green) and what came out (red, struck through) until the marks are cleared.
//! The marks are revisions flagged [`Revision::screen_only`]: [`without_marks`] gives the document
//! as it is saved, exported, printed and copied, with the corrections and no trace of them.

use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Path, Revision, RevisionKind};
use wordcraft_proof::{Issue, IssueKind};

use super::{CmdError, CmdResult, Document, Paragraph, Pos, Session, StoryRef, Value, json, now_iso, p};

mod locks;

use locks::Controls;

/// Rounds over one paragraph: a correction can bring out another (`les enfant mange`).
const MAX_ROUNDS: usize = 5;
/// Spelling suggestions looked at for each word.
const SUGGESTIONS: usize = 6;

/// A stretch of the original paragraph and the text that replaces it.
#[derive(Clone, Debug, PartialEq)]
struct Edit {
    start: usize,
    end: usize,
    text: String,
}

/// Whether the document shows marks of an automatic correction.
pub fn has_marks(doc: &Document) -> bool {
    doc.revisions.iter().any(|r| r.screen_only)
}

fn stories(doc: &Document) -> Vec<StoryRef> {
    std::iter::once(StoryRef::Body).chain(doc.parts.keys().map(|k| StoryRef::Part(*k))).collect()
}

/// The document without the marks of an automatic correction, for everything that leaves the
/// screen; `None` when it shows none.
pub fn without_marks(doc: &Document) -> Option<Document> {
    if !has_marks(doc) {
        return None;
    }
    let mut out = doc.clone();
    clear_marks(&mut out, &mut []);
    super::changes::drop_unused_revisions(&mut out);
    Some(out)
}

/// Takes the marks out of `doc`: the text taken out goes, the text put in stays as ordinary text.
/// `positions` move with the text. The entries of [`Document::revisions`] stay, so the numbers of
/// the others hold: a copy made from the result can go back where `doc` came from.
fn clear_marks(doc: &mut Document, positions: &mut [&mut Pos]) {
    let marks: Vec<bool> = doc.revisions.iter().map(|r| r.screen_only).collect();
    let mark = |r: Option<u32>| r.is_some_and(|r| marks.get(r as usize).copied().unwrap_or(false));
    for story in stories(doc) {
        for path in doc.para_paths(story) {
            let Some(para) = doc.para(story, &path) else { continue };
            let marked: Vec<(usize, usize, bool)> =
                para.run_ranges().filter(|(_, c)| mark(c.ins) || mark(c.del)).map(|(r, c)| (r.start, r.end, mark(c.del))).collect();
            let split = mark(para.mark.ins) || mark(para.mark.del);
            if marked.is_empty() && !split {
                continue;
            }
            let Ok(para) = doc.para_mut(story, &path) else { continue };
            if split {
                // Enter in marked text copies the mark to the paragraph's end.
                para.mark.ins = para.mark.ins.filter(|r| !mark(Some(*r)));
                para.mark.del = para.mark.del.filter(|r| !mark(Some(*r)));
                para.touch();
            }
            for (a, b, removed) in marked.into_iter().rev() {
                // A range that can't be taken out (it isn't on character boundaries) can't come
                // from the runs of this same paragraph.
                if removed && para.delete(a, b).is_ok() {
                    for at in positions.iter_mut().filter(|at| at.story == story && at.path == path) {
                        at.off -= at.off.min(b).saturating_sub(a);
                    }
                } else {
                    let _ = para.format(a, b, &|c| {
                        c.ins = c.ins.filter(|r| !mark(Some(*r)));
                        c.del = c.del.filter(|r| !mark(Some(*r)));
                    });
                }
            }
        }
    }
    for r in &mut doc.revisions {
        r.screen_only = false;
    }
}

/// [`without_marks`] and the selection's ends in it: what Copy reads.
pub(crate) fn copy_source(s: &Session, a: &Pos, b: &Pos) -> Option<(Document, Pos, Pos)> {
    if !has_marks(&s.doc) {
        return None;
    }
    let (mut doc, mut a, mut b) = (s.doc.clone(), a.clone(), b.clone());
    clear_marks(&mut doc, &mut [&mut a, &mut b]);
    Some((doc, a, b))
}

/// [`copy_source`] for the pieces of a column block.
pub(crate) fn copy_source_of(s: &Session, pieces: &[(Pos, Pos)]) -> Option<(Document, Vec<(Pos, Pos)>)> {
    if !has_marks(&s.doc) {
        return None;
    }
    let (mut doc, mut pieces) = (s.doc.clone(), pieces.to_vec());
    let mut ends: Vec<&mut Pos> = pieces.iter_mut().flat_map(|(a, b)| [a, b]).collect();
    clear_marks(&mut doc, &mut ends);
    drop(ends);
    Some((doc, pieces))
}

/// The languages told apart.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Tongue {
    French,
    English,
}

impl Tongue {
    fn code(self) -> &'static str {
        match self {
            Self::French => "fr",
            Self::English => "en",
        }
    }

    fn tag(self) -> &'static str {
        match self {
            Self::French => "fr-FR",
            Self::English => "en-US",
        }
    }
}

/// Small words that only one of the two languages has, whatever the spelling around them.
const FRENCH_WORDS: &[&str] = &[
    "le", "la", "les", "un", "une", "des", "du", "de", "et", "est", "sont", "était", "je", "tu", "il", "elle", "nous", "vous", "ils", "elles", "que",
    "qui", "dans", "pour", "pas", "avec", "sur", "mais", "ou", "où", "ce", "cette", "ces", "ses", "mon", "ma", "mes", "son", "sa", "leur", "leurs",
    "au", "aux", "très", "plus", "être", "avoir", "avait", "fait", "c", "j", "d", "l", "qu", "n",
];
const ENGLISH_WORDS: &[&str] = &[
    "the", "of", "and", "to", "is", "are", "was", "were", "that", "this", "these", "those", "with", "for", "you", "he", "she", "they", "we", "it",
    "his", "her", "their", "your", "my", "not", "have", "has", "had", "be", "been", "from", "by", "at", "but", "which", "will", "would", "there",
    "do", "does", "did", "an", "in", "as", "so",
];

/// How many more French than English small words `text` has.
fn french_lead(text: &str) -> i32 {
    text.split(|c: char| !c.is_alphabetic()).filter(|w| !w.is_empty()).fold(0, |n, w| {
        let w = w.to_lowercase();
        n + i32::from(FRENCH_WORDS.contains(&w.as_str())) - i32::from(ENGLISH_WORDS.contains(&w.as_str()))
    })
}

fn tongue(lead: i32, least: i32) -> Option<Tongue> {
    if lead >= least {
        Some(Tongue::French)
    } else if lead <= -least {
        Some(Tongue::English)
    } else {
        None
    }
}

/// Where the text of `para` is marked as the other of the two languages than it is written in: a
/// French text typed in a document whose language is English would be "corrected" into English.
/// The `locked` places keep their mark.
fn retag(doc: &Document, para: &mut Paragraph, language: Tongue, locked: &[(usize, usize)]) -> bool {
    let other = match language {
        Tongue::French => "en",
        Tongue::English => "fr",
    };
    let wrong: Vec<_> = wordcraft_layout::para::proof_runs(doc, para, None)
        .into_iter()
        .filter(|r| !r.skip && !r.range.is_empty() && r.lang.tag().split('-').next() == Some(other))
        .map(|r| r.range)
        .collect();
    let mut changed = false;
    for r in wrong {
        let mut from = r.start;
        for (a, b) in locked.iter().copied().chain([(r.end, r.end)]).filter(|(a, b)| *b >= r.start && *a <= r.end) {
            if from < a {
                changed |= para.format(from, a, &|c| c.lang = Some(language.tag().to_string())).is_ok();
            }
            from = from.max(b);
        }
    }
    changed
}

/// Whether the word at `start` opens a sentence, so its capital says nothing of what it is.
fn opens_sentence(text: &str, start: usize) -> bool {
    let before =
        text.get(..start).unwrap_or("").trim_end_matches(|c: char| c.is_whitespace() || matches!(c, '«' | '“' | '"' | '(' | '—' | '–' | '-'));
    before.is_empty() || before.ends_with(['.', '!', '?', '…', ':', '\u{1}'])
}

/// Letters without case or accent, to measure how far a suggestion is from what was written.
fn plain_letters(word: &str) -> Vec<char> {
    let word = word.to_lowercase().replace('œ', "oe").replace('æ', "ae").replace('’', "'");
    word.chars()
        .map(|c| match c {
            'à' | 'â' | 'ä' => 'a',
            'ç' => 'c',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'î' | 'ï' => 'i',
            'ô' | 'ö' => 'o',
            'ù' | 'û' | 'ü' => 'u',
            c => c,
        })
        .collect()
}

/// Whether two letters are written for one another because they sound alike.
fn sound_alike(x: char, y: char) -> bool {
    [('c', 's'), ('s', 'z'), ('c', 'k'), ('c', 'q'), ('k', 'q'), ('g', 'j'), ('i', 'y'), ('m', 'n'), ('a', 'e')]
        .iter()
        .any(|p| *p == (x, y) || *p == (y, x))
}

/// Twice the letters to change, add, drop or swap with their neighbour to get from `a` to `b`; a
/// letter that sounds like the right one counts for half (`réponce` is nearer `réponse` than
/// `réponde`).
fn distance(a: &[char], b: &[char]) -> usize {
    let mut rows = vec![(0..=b.len()).map(|n| n * 2).collect::<Vec<usize>>()];
    for (i, x) in a.iter().enumerate() {
        let mut row = vec![(i + 1) * 2];
        for (j, y) in b.iter().enumerate() {
            let get = |r: usize, c: usize| rows.get(r).and_then(|r| r.get(c)).copied().unwrap_or(usize::MAX / 2);
            // The last letter of a French word is often silent (`faudrais`, `toujour`).
            let last = |c: char| matches!(c, 's' | 't' | 'd' | 'x' | 'e');
            let silent = i + 1 == a.len() && j + 1 == b.len() && i > 2 && last(*x) && last(*y);
            let change = if x == y {
                0
            } else if silent || sound_alike(*x, *y) {
                1
            } else {
                2
            };
            let add = if i == a.len() - 1 && j + 1 == b.len() && i > 2 && last(*y) { 1 } else { 2 };
            let mut best = (get(i, j) + change).min(get(i, j + 1) + 2).min(row.last().copied().unwrap_or(0) + add);
            if i > 0 && j > 0 && a.get(i - 1) == Some(y) && b.get(j - 1) == Some(x) {
                best = best.min(get(i - 1, j - 1) + 2);
            }
            row.push(best);
        }
        rows.push(row);
    }
    rows.last().and_then(|r| r.last()).copied().unwrap_or(0)
}

/// Words written as one that are several. Other splits (`néo platonique`) are seldom right.
const SPLITS: &[&str] = &[
    "à côté",
    "à part",
    "à peine",
    "a lot",
    "au revoir",
    "bien sûr",
    "bon marché",
    "d'accord",
    "d’accord",
    "en effet",
    "en fait",
    "en tout cas",
    "en train",
    "par contre",
    "par exemple",
    "parce que",
    "quand même",
    "s'il",
    "s’il",
    "tout à coup",
    "tout à fait",
    "tout de suite",
    "tout le monde",
];

/// The correction of a misspelled word, when one is likely enough to be made unasked. Names,
/// initials and codes stay as they are.
fn spelling(text: &str, issue: &Issue) -> Option<String> {
    let word = text.get(issue.start..issue.end)?;
    let letters = word.chars().filter(|c| c.is_alphabetic()).count();
    let capital = word.starts_with(char::is_uppercase);
    if letters < 2
        || word.chars().any(|c| c.is_numeric() || matches!(c, '_' | '@' | '/' | '\\'))
        || word.chars().skip(1).any(char::is_uppercase)
        || (capital && !opens_sentence(text, issue.start))
    {
        return None;
    }
    let from = plain_letters(word);
    // Twice the letters that may differ. A capital that opens the sentence can still be a name's.
    let most = match letters {
        ..7 if capital => 0,
        _ if capital => 2,
        ..5 => 2,
        5..9 => 4,
        _ => 6,
    };
    wordcraft_proof::suggest_in(word, SUGGESTIONS, issue.lang)
        .into_iter()
        .filter(|s| s != word && (!s.contains(' ') || SPLITS.contains(&s.to_lowercase().as_str())))
        .map(|s| (distance(&from, &plain_letters(&s)), s))
        .filter(|(d, _)| *d <= most)
        // The first of the closest: the list goes by sound too (`réponce`, `raiponce`).
        .min_by_key(|(d, _)| *d)
        .map(|(_, s)| s)
}

/// The corrections of one round, in order and apart from each other. Spelling goes first: the
/// grammar around a misspelled word is read again once the word is right.
fn choose(text: &str, issues: &[Issue]) -> Vec<Edit> {
    let mut out: Vec<Edit> = Vec::new();
    for kind in [IssueKind::Spelling, IssueKind::Grammar] {
        for i in issues.iter().filter(|i| i.kind == kind && i.start < i.end) {
            let Some(was) = text.get(i.start..i.end) else { continue };
            // `j'était`: the dictionary misses the whole, grammar knows which half is wrong.
            let half = |g: &Issue| g.kind == IssueKind::Grammar && i.start < g.start && g.end == i.end && !g.suggestions.is_empty();
            if kind == IssueKind::Spelling && was.contains(['\'', '’']) && issues.iter().any(half) {
                continue;
            }
            // An object or a tracked deletion in the way (see `proof_text`).
            if was.contains('\u{1}') || was.contains(wordcraft_doc::para::OBJ) || out.iter().any(|e| i.start < e.end && e.start < i.end) {
                continue;
            }
            let new = if kind == IssueKind::Spelling { spelling(text, i) } else { i.suggestions.first().cloned() };
            if let Some(new) = new.filter(|n| n != was && !n.contains(['\n', '\r', wordcraft_doc::para::OBJ])) {
                out.push(Edit { start: i.start, end: i.end, text: new });
            }
        }
    }
    out.sort_by_key(|e| e.start);
    out
}

/// Records in `edits` (places in the original text) that `a..b` of the text corrected so far became
/// what `now`, the text after it, holds there. Edits that meet become one.
fn record(edits: &mut Vec<Edit>, a: usize, b: usize, new_len: usize, now: &str) {
    let mut shift = 0isize;
    let (mut first, mut last) = (None, None);
    let (mut from, mut to) = (a, b);
    let (mut before, mut after) = (0isize, 0isize);
    for (i, e) in edits.iter().enumerate() {
        let start = e.start.saturating_add_signed(shift);
        let end = start + e.text.len();
        let next = shift + e.text.len() as isize - (e.end - e.start) as isize;
        if end < a {
            before = next;
            after = next;
        } else if start <= b {
            if first.is_none() {
                first = Some(i);
                before = shift;
            }
            last = Some(i);
            from = from.min(start);
            to = to.max(end);
            after = next;
        }
        shift = next;
    }
    let text = now.get(from..(to + new_len).saturating_sub(b - a)).unwrap_or("").to_string();
    let edit = Edit { start: from.saturating_add_signed(-before), end: to.saturating_add_signed(-after), text };
    match (first, last) {
        (Some(i), Some(j)) => {
            edits.splice(i..=j, [edit]);
        }
        _ => {
            let at = edits.partition_point(|e| e.start < edit.start);
            edits.insert(at, edit);
        }
    }
}

/// Leaves the words an edit doesn't change out of it (`a manger` to `à manger` is about `a`).
fn trim(original: &str, e: &Edit) -> Option<Edit> {
    let was = original.get(e.start..e.end)?;
    let space = |c: char| c.is_whitespace();
    let same = was.char_indices().zip(e.text.chars()).take_while(|((_, x), y)| x == y).map(|((i, c), _)| i + c.len_utf8()).last().unwrap_or(0);
    // Up to the last space both have, or everything when one ends where the other goes on.
    let head = was.get(..same)?.rfind(space).and_then(|i| Some(i + was.get(i..)?.chars().next()?.len_utf8())).unwrap_or(0);
    let (was, new) = (was.get(head..)?, e.text.get(head..)?);
    let same = was.chars().rev().zip(new.chars().rev()).take_while(|(x, y)| x == y).map(|(c, _)| c.len_utf8()).sum::<usize>();
    let tail = was.get(was.len() - same..)?;
    let tail = tail.find(space).map_or(0, |i| tail.len() - i);
    let edit = Edit { start: e.start + head, end: e.end - tail, text: new.get(..new.len() - tail)?.to_string() };
    (original.get(edit.start..edit.end) != Some(edit.text.as_str())).then_some(edit)
}

/// What correcting a paragraph needs to know of the document.
struct Reading<'a> {
    doc: &'a Document,
    options: &'a wordcraft_proof::Options,
}

impl Reading<'_> {
    fn issues(&self, para: &Paragraph) -> Vec<Issue> {
        super::proofing::paragraph_issues(self.doc, para, self.options)
    }
}

/// A paragraph being corrected.
struct Work {
    para: Paragraph,
    /// What changed so far, as edits of the text it had at first.
    edits: Vec<Edit>,
    /// The texts it went through: two rules that undo each other would go round for ever.
    seen: Vec<String>,
    /// Places of the first text that can't be edited.
    locked: Vec<(usize, usize)>,
}

impl Work {
    fn new(para: Paragraph, locked: Vec<(usize, usize)>) -> Self {
        Self { seen: vec![para.text.clone()], para, edits: Vec::new(), locked }
    }

    /// Whether an edit of the text as it is now touches a locked place.
    fn is_locked(&self, e: &Edit) -> bool {
        let (mut a, mut b) = (0, 0);
        for d in &self.edits {
            let grown = d.text.len() as isize - (d.end - d.start) as isize;
            if (d.start.saturating_add_signed(a) + d.text.len()) <= e.start {
                a += grown;
            }
            if (d.start.saturating_add_signed(b) + d.text.len()) <= e.end {
                b += grown;
            }
        }
        let (from, to) = (e.start.saturating_add_signed(-a), e.end.saturating_add_signed(-b));
        self.locked.iter().any(|(x, y)| from < *y && *x < to.max(from + 1))
    }

    /// Makes `chosen` (in order, apart from each other); false when nothing changed or the text is
    /// one it already was.
    fn make(&mut self, mut chosen: Vec<Edit>) -> bool {
        chosen.retain(|e| !self.is_locked(e));
        if chosen.is_empty() {
            return false;
        }
        for e in chosen.iter().rev() {
            let props = self.para.props_of_char(e.start).clone();
            if self.para.delete(e.start, e.end).is_err() || self.para.insert_text(e.start, &e.text, &props).is_err() {
                return false;
            }
            record(&mut self.edits, e.start, e.end, e.text.len(), &self.para.text);
        }
        let new = !self.seen.contains(&self.para.text);
        self.seen.push(self.para.text.clone());
        new
    }

    /// Corrects by the dictionaries and the grammar rules. Gives the number of issues left.
    fn rules(&mut self, cx: &Reading) -> usize {
        for _ in 0..MAX_ROUNDS {
            let issues = cx.issues(&self.para);
            if !self.make(choose(&wordcraft_layout::para::proof_text(&self.para), &issues)) {
                break;
            }
        }
        cx.issues(&self.para).len()
    }
}

fn revision(s: &mut Session, kind: RevisionKind, screen_only: bool) -> u32 {
    if !screen_only {
        return crate::cmd::new_revision(s, kind);
    }
    let mut r: Revision = crate::cmd::made_revision(kind, s.author.clone(), now_iso());
    r.screen_only = true;
    s.doc.revisions.push(r);
    (s.doc.revisions.len() - 1) as u32
}

/// What [`correct`] did.
#[derive(Default)]
struct Outcome {
    corrected: Vec<Value>,
    count: usize,
    left: usize,
    missing: std::collections::BTreeSet<&'static str>,
}

/// Most corrections listed in a command's answer; the count covers them all.
const LISTED: usize = 200;

/// How corrections are made (`review.correctionMode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CorrectionMode {
    /// Enter corrects the paragraph it ends.
    #[default]
    Automatic,
    /// Corrections wait in a list for the person to take or leave each one.
    Suggest,
    /// Nothing is corrected until asked.
    OnDemand,
}

/// Paragraphs to correct, apart from the session: another thread can do it.
struct Job {
    document: u64,
    doc: Document,
    options: wordcraft_proof::Options,
    targets: Vec<Target>,
    suggest: bool,
}

struct Target {
    story: StoryRef,
    path: Path,
    para: Paragraph,
    /// [`Paragraph::rev`] then: no other paragraph has it, and any change gives a new one.
    rev: u64,
    language: Option<Tongue>,
    locked: Vec<(usize, usize)>,
}

/// What a [`Job`] found.
#[derive(Clone)]
struct Found {
    document: u64,
    paragraphs: Vec<FoundEdits>,
    suggest: bool,
}

#[derive(Clone)]
struct FoundEdits {
    story: StoryRef,
    path: Path,
    /// The text the edits are for.
    text: String,
    /// [`Paragraph::rev`] then: no other paragraph has it, and any change gives a new one.
    rev: u64,
    /// The language it is written in, to mark it so.
    language: Option<Tongue>,
    edits: Vec<Edit>,
    left: usize,
}

/// A correction that waits for the person (`review.suggestCorrections`).
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    /// Names it for as long as it waits, whatever comes or goes in the list.
    pub id: u64,
    document: u64,
    story: StoryRef,
    path: Path,
    /// The paragraph's text when the correction was found, and where in it.
    text: String,
    /// [`Paragraph::rev`] then: no other paragraph has it, and any change gives a new one.
    rev: u64,
    language: Option<Tongue>,
    start: usize,
    end: usize,
    pub to: String,
}

impl Suggestion {
    /// The text it replaces.
    pub fn from(&self) -> &str {
        self.text.get(self.start..self.end).unwrap_or("")
    }

    /// A few words before and after it.
    pub fn around(&self) -> (String, String) {
        const WORDS: usize = 4;
        let before: Vec<&str> = self.text.get(..self.start).unwrap_or("").split_inclusive(' ').collect();
        let after = self.text.get(self.end..).unwrap_or("").split_inclusive(' ').take(WORDS).collect();
        (before.get(before.len().saturating_sub(WORDS)..).unwrap_or_default().concat(), after)
    }
}

/// Most corrections that wait at once.
const WAITING: usize = 500;

/// Corrections under way on another thread, and those that wait for the person.
#[derive(Default)]
pub struct Corrections {
    worker: Option<(std::sync::mpsc::Sender<Job>, std::sync::Mutex<std::sync::mpsc::Receiver<Found>>)>,
    under_way: usize,
    ready: Vec<Found>,
    suggestions: Vec<Suggestion>,
    last_id: u64,
    /// The first [`Paragraph::rev`] of a paragraph that got new ones only because its revisions
    /// were renumbered, by those it got: nothing was edited, so what was found for it still holds.
    renumbered: std::collections::HashMap<u64, u64>,
    /// [`poll`] holds jobs to hand in again: [`Self::renumbered`] is still needed.
    held: bool,
    /// Stories that went while jobs were under way, with how many of those are still to come: what
    /// they found there is not for the story that has the number since.
    gone: Vec<(u64, StoryRef, usize)>,
    /// Set by a front end that calls [`poll`]: Enter then doesn't wait for the correction.
    pub in_background: bool,
}

impl Corrections {
    /// Whether some are still being looked for.
    pub fn under_way(&self) -> bool {
        self.under_way > 0
    }

    /// Those that wait for the person, to [`Self::put_back`] when taking one is refused.
    pub(crate) fn waiting(&self) -> Vec<Suggestion> {
        self.suggestions.clone()
    }

    pub(crate) fn put_back(&mut self, waiting: Vec<Suggestion>) {
        self.suggestions = waiting;
    }

    /// Whether anything waits, or is looked for, that [`Self::let_go`] could take out.
    pub(crate) fn any(&self) -> bool {
        !self.suggestions.is_empty() || !self.ready.is_empty() || self.under_way > 0
    }

    /// Drops what was found in `stories` of `document`, which are no longer there (a text box that
    /// was cut): the next text box can take their number.
    pub(crate) fn let_go(&mut self, document: u64, stories: impl Iterator<Item = StoryRef>) {
        for story in stories {
            self.suggestions.retain(|x| x.document != document || x.story != story);
            for f in self.ready.iter_mut().filter(|f| f.document == document) {
                f.paragraphs.retain(|p| p.story != story);
            }
            if self.under_way > 0 {
                self.gone.push((document, story, self.under_way));
            }
        }
    }

    /// `rev`, or the one it had before its paragraph's revisions were renumbered.
    fn first_rev(&self, rev: u64) -> u64 {
        self.renumbered.get(&rev).copied().unwrap_or(rev)
    }

    /// Hands `job` to the other thread. Without one (none can be made), it is done here, and
    /// what it found waits for [`poll`] all the same.
    fn start(&mut self, job: Job) {
        if self.worker.is_none() {
            let (jobs, todo) = std::sync::mpsc::channel::<Job>();
            let (done, found) = std::sync::mpsc::channel();
            let work = move || {
                for job in todo {
                    if done.send(job.run()).is_err() {
                        break;
                    }
                }
            };
            if std::thread::Builder::new().name("correction".into()).spawn(work).is_ok() {
                self.worker = Some((jobs, std::sync::Mutex::new(found)));
            }
        }
        let refused = match &self.worker {
            Some((jobs, _)) => jobs.send(job).err().map(|e| e.0),
            None => Some(job),
        };
        match refused {
            None => self.under_way += 1,
            Some(job) => {
                let found = job.run();
                // What the thread that ended had found is taken in first.
                self.collect();
                self.ready.push(found);
            }
        }
    }

    fn collect(&mut self) {
        let Some((_, found)) = &self.worker else { return };
        loop {
            match found.lock().unwrap_or_else(std::sync::PoisonError::into_inner).try_recv() {
                Ok(mut f) => {
                    self.under_way = self.under_way.saturating_sub(1);
                    // The jobs come back in the order they were handed in.
                    f.paragraphs.retain(|p| !self.gone.iter().any(|(document, story, _)| *document == f.document && *story == p.story));
                    self.gone.retain_mut(|(_, _, left)| {
                        *left -= 1;
                        *left > 0
                    });
                    self.ready.push(f);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }
        // The thread is gone: the next job starts another.
        self.worker = None;
        self.under_way = 0;
        self.gone.clear();
    }
}

/// Lets go of what was found for documents closed since.
fn forget_closed(s: &mut Session) {
    let mut corrections = std::mem::take(&mut s.corrections);
    corrections.ready.retain(|f| s.is_open(f.document));
    corrections.suggestions.retain(|x| s.is_open(x.document));
    s.corrections = corrections;
}

/// Puts in the corrections found on the other thread since the last call.
pub fn poll(s: &mut Session) {
    s.corrections.collect();
    forget_closed(s);
    let document = s.document_id();
    // What waits for the person changes no text: a document that can't be edited takes it too.
    let (lists, edits): (Vec<Found>, Vec<Found>) =
        std::mem::take(&mut s.corrections.ready).into_iter().partition(|f| f.suggest && f.document == document);
    s.corrections.ready = edits;
    for found in lists {
        suggest(s, found);
    }
    if s.corrections.ready.iter().any(|f| f.document == document) {
        let ready = s.corrections.ready.iter().filter(|f| f.document == document);
        let jobs: Vec<Found> = if ready.clone().count() > 1 { ready.cloned().collect() } else { Vec::new() };
        s.corrections.held = !jobs.is_empty();
        // Refused in a document that can't be edited now: what was found for it is let go.
        if s.run("review.finishCorrections", &json!({})).is_err() {
            s.corrections.ready.retain(|f| f.document != document);
            // Part of it may be editable: one job that isn't doesn't take the others with it.
            for job in jobs {
                s.corrections.ready.push(job);
                if s.run("review.finishCorrections", &json!({})).is_err() {
                    s.corrections.ready.retain(|f| f.document != document);
                }
            }
        }
        s.corrections.held = false;
    }
}

/// The corrections that wait for the person in the active document.
pub fn suggestions_waiting(s: &Session) -> impl Iterator<Item = &Suggestion> {
    let document = s.document_id();
    s.corrections.suggestions.iter().filter(move |x| x.document == document)
}

/// The job of correcting the paragraphs at `places`. Text marked as the wrong one of the two
/// languages is read as the right one; the document itself is marked by [`put_in`].
fn prepare(s: &Session, places: &[(StoryRef, Path)], out: &mut Outcome) -> Job {
    let leads: Vec<i32> = places.iter().map(|(st, path)| s.doc.para(*st, path).map_or(0, |p| french_lead(&p.text))).collect();
    // A heading of two words is in the language of the text around it.
    let main = tongue(leads.iter().sum(), 3);
    let mut targets = Vec::new();
    let mut controls = Controls::default();
    for ((story, path), lead) in places.iter().zip(leads) {
        let Some(mut para) = s.doc.para(*story, path).filter(|p| !p.text.trim().is_empty()).cloned() else { continue };
        let rev = para.rev;
        let language = tongue(lead, 2).or(main);
        let locked = controls.locked(&s.doc, *story, path, para.len());
        if let Some(l) = language {
            if !wordcraft_proof::has_dictionary(Some(l.tag())) {
                out.missing.insert(l.code());
            }
            retag(&s.doc, &mut para, l, &locked);
        }
        targets.push(Target { story: *story, path: path.clone(), para, rev, language, locked });
    }
    let (document, options) = (s.document_id(), s.prefs.spelling());
    Job { document, doc: s.doc.clone(), options, targets, suggest: false }
}

impl Job {
    fn run(self) -> Found {
        let Job { document, doc, options, targets, suggest } = self;
        let cx = Reading { doc: &doc, options: &options };
        let paragraphs = targets
            .into_iter()
            .map(|Target { story, path, para, rev, language, locked }| {
                let text = para.text.clone();
                let mut work = Work::new(para, locked);
                let left = work.rules(&cx);
                let edits = work.edits.iter().filter_map(|e| trim(&text, e)).collect();
                FoundEdits { story, path, text, rev, language, edits, left }
            })
            .collect();
        Found { document, paragraphs, suggest }
    }
}

/// Where the paragraph that was at `path` with this `rev` is now, when it hasn't changed. Another
/// one with the same text is not it: nobody asked to correct that one.
fn find_again(s: &Session, story: StoryRef, path: &Path, rev: u64) -> Option<Path> {
    let (doc, rev) = (&s.doc, s.corrections.first_rev(rev));
    let same = |p: &Path| doc.para(story, p).is_some_and(|x| s.corrections.first_rev(x.rev) == rev);
    if same(path) {
        return Some(path.clone());
    }
    // Paragraphs came or went above it. Two can't be told apart.
    let mut found = doc.para_paths(story).into_iter().filter(same);
    found.next().filter(|_| found.next().is_none())
}

/// [`super::changes::drop_unused_revisions`], which gives a paragraph a new [`Paragraph::rev`] when
/// the revisions it names get other numbers. What was found for it goes on waiting.
fn drop_unused_revisions(s: &mut Session) {
    let c = &mut s.corrections;
    if c.suggestions.is_empty() && c.ready.is_empty() && c.under_way == 0 && !c.held {
        c.renumbered.clear();
        return super::changes::drop_unused_revisions(&mut s.doc);
    }
    let revs = |doc: &Document| -> Vec<u64> {
        let paths = stories(doc).into_iter().flat_map(|story| doc.para_paths(story).into_iter().map(move |path| (story, path)));
        paths.filter_map(|(story, path)| doc.para(story, &path).map(|p| p.rev)).collect()
    };
    let before = revs(&s.doc);
    super::changes::drop_unused_revisions(&mut s.doc);
    // The same paragraphs, in the same order.
    for (old, new) in before.into_iter().zip(revs(&s.doc)).filter(|(old, new)| old != new) {
        let first = s.corrections.first_rev(old);
        s.corrections.renumbered.insert(new, first);
    }
}

/// `new`, which replaces `start..end` of `para`, in pieces with the formatting each letter had: the
/// letters both have at either end keep theirs, those between take that of the letters they replace.
fn formatted(para: &Paragraph, start: usize, end: usize, new: &str) -> Vec<(String, CharProps)> {
    let old: Vec<(usize, char)> = para.text.get(start..end).unwrap_or("").char_indices().collect();
    let count = new.chars().count();
    let head = old.iter().zip(new.chars()).take_while(|((_, x), y)| x == y).count();
    let tail = old.iter().rev().zip(new.chars().rev()).take_while(|((_, x), y)| x == y).count().min(old.len().min(count) - head);
    let mut out: Vec<(String, CharProps)> = Vec::new();
    for (i, c) in new.chars().enumerate() {
        let from = if i + tail >= count { i + old.len() - count } else { i.min((old.len() - tail).saturating_sub(1)) };
        let props = para.props_of_char(start + old.get(from).map_or(0, |(at, _)| *at));
        match out.last_mut() {
            Some((text, last)) if last == props => text.push(c),
            _ => out.push((c.to_string(), props.clone())),
        }
    }
    out
}

/// Puts the corrections found in the document. With Track Changes on, they are the author's
/// tracked changes, as any edit is; otherwise they are plain text, marked on screen only.
fn put_in(s: &mut Session, found: Found, out: &mut Outcome) -> Result<(), CmdError> {
    let screen_only = !s.doc.settings.track_changes;
    let mut ids: Option<(u32, u32)> = None;
    // Marking the language is formatting, which a protected document may not take.
    let formats = !(crate::cmd::protect::enforced(&s.doc) && s.doc.settings.protect_formatting);
    // A control may have been locked since the corrections were found.
    let mut controls = Controls::default();
    for FoundEdits { story, path, rev, language, edits, left, .. } in found.paragraphs {
        out.left += left;
        let Some(path) = find_again(s, story, &path, rev) else { continue };
        let Some(mut para) = s.doc.para(story, &path).cloned() else { continue };
        let locked = controls.locked(&s.doc, story, &path, para.len());
        if let Some(l) = language.filter(|_| formats)
            && retag(&s.doc, &mut para, l, &locked)
        {
            *s.doc.para_mut(story, &path)? = para.clone();
        }
        for e in edits.iter().rev() {
            // Text that is itself a tracked insertion is corrected in place: it stays the one
            // insertion it is. With Track Changes on, only the author's own is.
            let mut inserted = para.run_ranges().filter(|(r, _)| r.start < e.end && e.start < r.end).map(|(_, c)| c.ins);
            let first = inserted.next().flatten();
            let one = inserted.all(|i| i == first);
            let tracked = one && first.is_some_and(|i| screen_only || s.doc.revisions.get(i as usize).is_some_and(|r| r.author == s.author));
            // One that is so in part has no place for the correction off the record: it is left.
            let mixed = !one && screen_only;
            if mixed || locked.iter().any(|(a, b)| e.start < *b && *a < e.end.max(e.start + 1)) {
                out.left += 1;
                continue;
            }
            out.count += 1;
            if out.corrected.len() < LISTED {
                out.corrected.push(json!({"from": para.text.get(e.start..e.end).unwrap_or(""), "to": e.text}));
            }
            let (ins, del) = match ids {
                Some(x) => x,
                None => *ids.insert((revision(s, RevisionKind::Insert, screen_only), revision(s, RevisionKind::Delete, screen_only))),
            };
            let pieces = formatted(&para, e.start, e.end, &e.text);
            let target = s.doc.para_mut(story, &path)?;
            let mut at = if tracked { e.start } else { e.end };
            if tracked {
                target.delete(e.start, e.end)?;
            }
            for (text, props) in pieces {
                let props = if tracked { props } else { CharProps { ins: Some(ins), del: None, ..props } };
                target.insert_text(at, &text, &props)?;
                at += text.len();
            }
            if !tracked {
                target.format(e.start, e.end, &|c| c.del = Some(del))?;
            }
            let grown = e.text.len();
            for at in [&mut s.sel.anchor, &mut s.sel.focus] {
                if at.story == story && at.path == path {
                    if at.off >= e.end {
                        at.off += if tracked { 0 } else { grown };
                        if tracked {
                            at.off = at.off - (e.end - e.start) + grown;
                        }
                    } else if tracked && at.off > e.start {
                        at.off = e.start + grown;
                    }
                }
            }
        }
    }
    drop_unused_revisions(s);
    out.corrected.reverse();
    s.clamp_selection();
    Ok(())
}

/// Corrects the paragraphs at `places` before it returns.
fn correct(s: &mut Session, places: &[(StoryRef, Path)]) -> Result<Outcome, CmdError> {
    let mut out = Outcome::default();
    let found = prepare(s, places, &mut out).run();
    put_in(s, found, &mut out)?;
    Ok(out)
}

/// Adds what was found to the list that waits for the person, in place of what waited for the same
/// paragraphs. What is for a paragraph that changed since can't be taken any more, and goes.
fn suggest(s: &mut Session, found: Found) {
    let Session { doc, corrections: Corrections { suggestions: list, last_id, renumbered, .. }, .. } = s;
    let document = found.document;
    let first = |rev: u64| renumbered.get(&rev).copied().unwrap_or(rev);
    let there: std::collections::HashSet<(StoryRef, u64)> = stories(doc)
        .into_iter()
        .flat_map(|story| doc.para_paths(story).into_iter().filter_map(|path| Some((story, first(doc.para(story, &path)?.rev)))).collect::<Vec<_>>())
        .collect();
    let again: std::collections::HashSet<(StoryRef, u64)> = found.paragraphs.iter().map(|p| (p.story, first(p.rev))).collect();
    list.retain(|x| x.document != document || (there.contains(&(x.story, first(x.rev))) && !again.contains(&(x.story, first(x.rev)))));
    for p in found.paragraphs.into_iter().filter(|p| there.contains(&(p.story, first(p.rev)))) {
        for e in p.edits {
            if list.len() < WAITING {
                *last_id += 1;
                let (id, story, path, text) = (*last_id, p.story, p.path.clone(), p.text.clone());
                list.push(Suggestion { id, document, story, path, text, rev: p.rev, language: p.language, start: e.start, end: e.end, to: e.text });
            }
        }
    }
}

/// The paragraphs a command's `scope` names.
fn scope(s: &Session, v: &Value) -> Result<Vec<(StoryRef, Path)>, CmdError> {
    match p::str(v, "scope") {
        None | Some("document") => {
            Ok(stories(&s.doc).into_iter().flat_map(|st| s.doc.para_paths(st).into_iter().map(move |path| (st, path))).collect())
        }
        Some("selection") => {
            if s.sel.anchor.story != s.sel.focus.story {
                return Err(CmdError::Params("`scope`: the selection goes from one story to another".into()));
            }
            let whole = [s.sel.ordered()].map(|(a, b)| (a.clone(), b.clone()));
            // Some cells of the rows, or a block: not all that is between its corners.
            let parts = s.column_segments().unwrap_or(&whole);
            let story = s.sel.focus.story;
            let selected = |path: &Path| parts.iter().any(|(a, b)| a.path <= *path && *path <= b.path);
            Ok(s.doc.para_paths(story).into_iter().filter(selected).map(|path| (story, path)).collect())
        }
        Some(_) => Err(CmdError::Params("`scope`: document|selection".into())),
    }
}

/// `review.correctAll`.
pub(super) fn correct_all(s: &mut Session, v: &Value) -> CmdResult {
    // Before the marks go: that moves the ends of the selection, and a block is no longer one.
    let places = scope(s, v)?;
    clear_all(s);
    if p::bool(v, "background").unwrap_or(false) && s.corrections.in_background {
        let job = prepare(s, &places, &mut Outcome::default());
        s.corrections.start(job);
        return Ok(json!({"started": true}));
    }
    let out = correct(s, &places)?;
    Ok(report(s, out))
}

fn report(s: &mut Session, out: Outcome) -> Value {
    s.view.show_markup |= out.count > 0;
    s.relayout();
    s.status = match (out.count, out.missing.first()) {
        (0, Some(l)) => format!("No dictionary for this language ({l}) is installed"),
        (n, _) => format!("Corrections: {n}"),
    };
    json!({"corrected": out.count, "corrections": out.corrected, "remaining": out.left, "missingDictionaries": out.missing})
}

/// `review.finishCorrections`: puts in what the other thread found for this document.
pub(super) fn finish_corrections(s: &mut Session, _: &Value) -> CmdResult {
    s.corrections.collect();
    forget_closed(s);
    let document = s.document_id();
    let mut out = Outcome::default();
    // One by one: those left are still known to wait while one goes in.
    while let Some(at) = s.corrections.ready.iter().position(|f| f.document == document) {
        let found = s.corrections.ready.remove(at);
        if found.suggest {
            suggest(s, found);
        } else {
            put_in(s, found, &mut out)?;
        }
    }
    Ok(report(s, out))
}

/// `review.suggestCorrections`: finds the corrections and lists them, without making any.
pub(super) fn suggest_corrections(s: &mut Session, v: &Value) -> CmdResult {
    let places = scope(s, v)?;
    let mut out = Outcome::default();
    let mut job = prepare(s, &places, &mut out);
    job.suggest = true;
    if p::bool(v, "background").unwrap_or(false) && s.corrections.in_background {
        s.corrections.start(job);
        return Ok(json!({"started": true}));
    }
    let found = job.run();
    suggest(s, found);
    Ok(json!({"suggestions": suggestions_json(s), "missingDictionaries": out.missing}))
}

fn suggestions_json(s: &Session) -> Vec<Value> {
    suggestions_waiting(s).take(LISTED).map(|x| json!({"id": x.id, "from": x.from(), "to": x.to, "text": x.text})).collect()
}

/// `review.takeCorrection`: makes one of the corrections that wait, or all of them.
pub(super) fn take_correction(s: &mut Session, v: &Value) -> CmdResult {
    let wanted = chosen(s, v)?;
    let mut out = Outcome::default();
    // The last of a paragraph first: the places of the others hold.
    for i in wanted.into_iter().rev() {
        let x = s.corrections.suggestions.remove(i);
        let Some(path) = find_again(s, x.story, &x.path, x.rev) else { continue };
        let edit = Edit { start: x.start, end: x.end, text: x.to.clone() };
        let (story, text, rev, language) = (x.story, x.text.clone(), x.rev, x.language);
        let paragraphs = vec![FoundEdits { story, path: path.clone(), text, rev, language, edits: vec![edit], left: 0 }];
        put_in(s, Found { document: x.document, paragraphs, suggest: false }, &mut out)?;
        // The other corrections of the paragraph are for the text it has now.
        let (now, rev) = s.doc.para(x.story, &path).map_or((String::new(), 0), |p| (p.text.clone(), p.rev));
        let grown = now.len() as isize - x.text.len() as isize;
        let Corrections { suggestions, renumbered, .. } = &mut s.corrections;
        let first = |rev: u64| renumbered.get(&rev).copied().unwrap_or(rev);
        for other in suggestions.iter_mut().filter(|o| o.document == x.document && o.story == x.story && first(o.rev) == first(x.rev)) {
            if other.start >= x.end {
                other.start = other.start.saturating_add_signed(grown);
                other.end = other.end.saturating_add_signed(grown);
            }
            other.text.clone_from(&now);
            other.rev = rev;
            other.path.clone_from(&path);
        }
    }
    Ok(report(s, out))
}

/// `review.leaveCorrection`: takes one of the corrections that wait, or all, off the list.
pub(super) fn leave_correction(s: &mut Session, v: &Value) -> CmdResult {
    let wanted = chosen(s, v)?;
    let left = wanted.len();
    for i in wanted.into_iter().rev() {
        s.corrections.suggestions.remove(i);
    }
    Ok(json!({"left": left}))
}

/// The places in the list of the correction `id` names, or of all that wait for this document.
fn chosen(s: &Session, v: &Value) -> Result<Vec<usize>, CmdError> {
    let document = s.document_id();
    let id = v.get("id").map(Value::as_u64);
    let list = s.corrections.suggestions.iter().enumerate();
    let found: Vec<usize> = list.filter(|(_, x)| x.document == document && id.is_none_or(|id| id == Some(x.id))).map(|(at, _)| at).collect();
    if id.is_some() && found.is_empty() { Err(CmdError::Params("`id`: no such correction waits".into())) } else { Ok(found) }
}

fn clear_all(s: &mut Session) {
    let mut sel = s.sel.clone();
    clear_marks(&mut s.doc, &mut [&mut sel.anchor, &mut sel.focus]);
    drop_unused_revisions(s);
    s.sel = sel;
    s.clamp_selection();
}

/// `review.clearCorrectionMarks`: the corrections stay, their colours go.
pub(super) fn clear_correction_marks(s: &mut Session, _: &Value) -> CmdResult {
    let had = has_marks(&s.doc);
    if had {
        clear_all(s);
        s.relayout();
    }
    Ok(json!({"cleared": had}))
}

/// `review.correctionMode`.
pub(super) fn correction_mode(s: &mut Session, v: &Value) -> CmdResult {
    if let Some(mode) = v.get("mode") {
        s.prefs.correction_mode = serde_json::from_value(mode.clone()).map_err(|_| CmdError::Params("`mode`: automatic|suggest|onDemand".into()))?;
    }
    Ok(json!({"mode": s.prefs.correction_mode}))
}

/// Correct as You Type: the paragraph Enter just ended. What it can't correct stays underlined,
/// and a failure leaves the typed text alone.
pub(crate) fn after_enter(s: &mut Session, ended: &Pos) {
    let mode = s.prefs.correction_mode;
    if !s.prefs.correct_as_you_type || mode == CorrectionMode::OnDemand {
        return;
    }
    let places = [(ended.story, ended.path.clone())];
    if s.corrections.in_background || mode == CorrectionMode::Suggest {
        let mut job = prepare(s, &places, &mut Outcome::default());
        job.suggest = mode == CorrectionMode::Suggest;
        if s.corrections.in_background {
            s.corrections.start(job);
        } else {
            let found = job.run();
            suggest(s, found);
        }
        return;
    }
    let (doc, sel) = (s.doc.clone(), s.sel.clone());
    if correct(s, &places).is_err() {
        (s.doc, s.sel) = (doc, sel);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    const WRONG: &str = "You ate a apple. This is is a letter you recieved.";
    const RIGHT: &str = "You ate an apple. This is a letter you received.";

    fn session(text: &str) -> Session {
        let mut s = Session::new(Document::new());
        s.run("document.setText", &json!({"text": text})).unwrap();
        s
    }

    fn text(doc: &Document) -> String {
        doc.plain_text(StoryRef::Body)
    }

    #[test]
    fn corrections_show_on_screen_and_leave_no_trace_outside() {
        let mut s = session(WRONG);
        let r = s.run("review.correctAll", &json!({})).unwrap();
        assert_eq!(r["corrected"], 3, "{r}");
        // On screen: both texts, the one taken out marked as removed.
        let p = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        let of = |del: bool| {
            p.run_ranges()
                .filter(|(_, c)| if del { c.del.is_some() } else { c.ins.is_some() })
                .map(|(r, _)| p.text[r].to_string())
                .collect::<Vec<_>>()
        };
        assert_eq!((of(true), of(false)), (vec!["a".into(), "is is".into(), "recieved".into()], vec!["an".into(), "is".into(), "received".into()]));
        // Saved in every kind of format, and read back: the corrected text, nothing tracked.
        for name in ["a.docx", "a.odt", "a.rtf", "a.html", "a.txt", "a.md", "a.json"] {
            let bytes = crate::io::save_bytes(name, &s.doc).unwrap();
            let back = crate::io::open_bytes(name, &bytes).unwrap();
            assert_eq!(text(&back).trim(), RIGHT, "{name}");
            assert!(back.revisions.is_empty(), "{name}: {:?}", back.revisions);
        }
        // Copied and printed too.
        s.run("select.all", &json!({})).unwrap();
        assert_eq!(s.selected_text(), RIGHT);
        let copied = s.run("edit.copy", &json!({})).unwrap();
        assert_eq!(copied["text"], RIGHT);
        assert!(!copied["html"].as_str().unwrap().contains("recieved") && !copied["rtf"].as_str().unwrap().contains("recieved"));
        let printed = crate::cmd::references::output_fields(&s.doc).unwrap();
        assert_eq!(text(&printed), RIGHT);
        // Saving changed nothing on screen; clearing the marks keeps the corrections.
        assert!(has_marks(&s.doc));
        assert_eq!(s.run("review.clearCorrectionMarks", &json!({})).unwrap()["cleared"], true);
        assert_eq!((text(&s.doc).as_str(), s.doc.revisions.len()), (RIGHT, 0));
    }

    #[test]
    fn one_undo_takes_every_correction_back() {
        let mut s = session(WRONG);
        s.run("review.correctAll", &json!({})).unwrap();
        assert!(s.undo());
        assert_eq!((text(&s.doc).as_str(), has_marks(&s.doc)), (WRONG, false));
    }

    #[test]
    fn a_second_run_starts_from_the_corrected_text() {
        let mut s = session(WRONG);
        s.run("review.correctAll", &json!({})).unwrap();
        assert_eq!(s.run("review.correctAll", &json!({})).unwrap()["corrected"], 0);
        assert_eq!(text(&s.doc), RIGHT);
    }

    #[test]
    fn with_track_changes_on_corrections_are_the_authors_changes() {
        let mut s = session(WRONG);
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("review.correctAll", &json!({})).unwrap();
        assert!(!has_marks(&s.doc) && s.doc.revisions.len() == 2);
        s.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(text(&s.doc), WRONG);
    }

    #[test]
    fn changes_the_author_tracked_before_stay_tracked() {
        let mut s = session("Keep this. ");
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("text.insert", &json!({"text": "He recieved it.", "raw": true})).unwrap();
        s.run("review.trackChanges", &json!({"value": false})).unwrap();
        s.run("review.correctAll", &json!({})).unwrap();
        let clean = without_marks(&s.doc).unwrap_or_else(|| s.doc.clone());
        assert_eq!(text(&clean), "Keep this. He received it.");
        assert_eq!(clean.revisions.len(), 1, "the insertion is still a tracked change");
        s.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(text(&s.doc).trim(), "Keep this.");
    }

    #[test]
    fn names_codes_and_links_are_left_alone() {
        let text_in = "We met Mr Zbrznky at ACMEXX with part x9qk and qwxzjv.";
        let mut s = session(text_in);
        s.run("review.correctAll", &json!({})).unwrap();
        assert_eq!(text(&without_marks(&s.doc).unwrap_or_else(|| s.doc.clone())), text_in);
    }

    #[test]
    fn enter_corrects_the_paragraph_it_ends_only_when_asked() {
        for on in [false, true] {
            let mut s = session("");
            s.run("review.correctAsYouType", &json!({"value": on})).unwrap();
            s.run("text.insert", &json!({"text": "You ate a apple.", "raw": true})).unwrap();
            s.run("text.newParagraph", &json!({})).unwrap();
            s.run("text.insert", &json!({"text": "Next", "raw": true})).unwrap();
            let doc = without_marks(&s.doc).unwrap_or_else(|| s.doc.clone());
            assert_eq!(text(&doc), format!("You ate {} apple.\nNext", if on { "an" } else { "a" }));
        }
    }

    fn enter(s: &mut Session, line: &str) {
        s.run("text.insert", &json!({"text": line, "raw": true})).unwrap();
        s.run("text.newParagraph", &json!({})).unwrap();
    }

    fn wait(s: &mut Session) {
        for _ in 0..600 {
            poll(s);
            if !s.corrections.under_way() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("the correction never came");
    }

    #[test]
    fn corrections_found_in_the_background_follow_the_paragraph_and_spare_a_changed_one() {
        let mut s = session("");
        s.corrections.in_background = true;
        enter(&mut s, "Title");
        s.run("review.correctAsYouType", &json!({"value": true})).unwrap();
        enter(&mut s, "You ate a apple.");
        enter(&mut s, "This is is a letter.");
        assert!(s.corrections.under_way() && !has_marks(&s.doc));
        // While they are looked for, a line comes in above and the third paragraph changes.
        s.run("review.correctAsYouType", &json!({"value": false})).unwrap();
        s.sel = crate::Selection::caret(Pos::body(0, 5));
        s.run("text.newParagraph", &json!({})).unwrap();
        s.run("text.insert", &json!({"text": "More", "raw": true})).unwrap();
        s.run("select.range", &json!({"anchor": Pos::body(3, 0), "focus": Pos::body(3, 7)})).unwrap();
        s.run("text.insert", &json!({"text": "Here", "raw": true})).unwrap();
        wait(&mut s);
        let doc = without_marks(&s.doc).unwrap();
        assert_eq!(text(&doc), "Title\nMore\nYou ate an apple.\nHere is a letter.\n");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(text(&s.doc), "Title\nMore\nYou ate a apple.\nHere is a letter.\n");
    }

    #[test]
    fn a_correction_never_goes_to_another_paragraph_with_the_same_text() {
        let mut s = session("You ate a apple.\nOther");
        s.run("review.suggestCorrections", &json!({})).unwrap();
        // The paragraph changes, and its old text is typed somewhere else.
        s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)})).unwrap();
        s.run("text.insert", &json!({"text": "We", "raw": true})).unwrap();
        s.run("select.range", &json!({"anchor": Pos::body(1, 0), "focus": Pos::body(1, 5)})).unwrap();
        s.run("text.insert", &json!({"text": "You ate a apple.", "raw": true})).unwrap();
        assert_eq!(s.run("review.takeCorrection", &json!({})).unwrap()["corrected"], 0);
        // Nor to a new body that has the same text at the same place.
        let mut s = session("You ate a apple.");
        s.run("review.suggestCorrections", &json!({})).unwrap();
        s.run("document.setText", &json!({"text": "You ate a apple."})).unwrap();
        assert_eq!(s.run("review.takeCorrection", &json!({})).unwrap()["corrected"], 0);
        assert_eq!(text(&s.doc), "You ate a apple.");
    }

    #[test]
    fn looking_again_at_one_paragraph_keeps_what_waits_for_one_that_moved() {
        let mut s = session("Title\nYou ate a apple.\nWe recieved it.");
        s.run("review.suggestCorrections", &json!({})).unwrap();
        let ids: Vec<u64> = suggestions_waiting(&s).map(|x| x.id).collect();
        assert_eq!(ids.len(), 2);
        // Both go down by one: the first is now where the second was.
        s.sel = crate::Selection::caret(Pos::body(0, 5));
        s.run("text.newParagraph", &json!({})).unwrap();
        s.sel = crate::Selection::caret(Pos::body(2, 0));
        s.run("review.suggestCorrections", &json!({"scope": "selection"})).unwrap();
        let now: Vec<(u64, &str)> = suggestions_waiting(&s).map(|x| (x.id, x.to.as_str())).collect();
        assert_eq!(now, [(ids[1], "received"), (ids[1] + 1, "an")]);
        assert_eq!(s.run("review.takeCorrection", &json!({})).unwrap()["corrected"], 2);
    }

    #[test]
    fn suggestions_come_to_a_read_only_document_too() {
        let mut s = session("You ate a apple.");
        s.corrections.in_background = true;
        s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
        s.run("review.suggestCorrections", &json!({"background": true})).unwrap();
        wait(&mut s);
        assert_eq!(suggestions_waiting(&s).count(), 1);
        assert_eq!(text(&s.doc), "You ate a apple.");
    }

    #[test]
    fn a_correction_that_is_refused_goes_on_waiting() {
        let mut s = session("We may edit this.\nYou ate a apple. We recieved it.");
        s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 6)})).unwrap();
        s.run("review.restrict", &json!({"exception": "add"})).unwrap();
        s.run("review.suggestCorrections", &json!({})).unwrap();
        s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
        let waiting: Vec<Suggestion> = suggestions_waiting(&s).cloned().collect();
        assert_eq!(waiting.len(), 2);
        assert!(s.run("review.takeCorrection", &json!({"id": waiting[0].id})).is_err());
        assert!(suggestions_waiting(&s).eq(&waiting));
        s.run("review.restrict", &json!({"stop": true})).unwrap();
        assert_eq!(s.run("review.takeCorrection", &json!({})).unwrap()["corrected"], 2);
    }

    #[test]
    fn suggested_corrections_change_nothing_until_taken() {
        let mut s = session("");
        s.run("review.correctAsYouType", &json!({"value": true})).unwrap();
        s.run("review.correctionMode", &json!({"mode": "suggest"})).unwrap();
        enter(&mut s, WRONG);
        assert_eq!(text(&s.doc), format!("{WRONG}\n"));
        let waiting: Vec<String> = suggestions_waiting(&s).map(|x| format!("{}>{}", x.from(), x.to)).collect();
        let ids: Vec<u64> = suggestions_waiting(&s).map(|x| x.id).collect();
        assert_eq!(waiting, ["a>an", "is is>is", "recieved>received"]);
        // The first moves the places of the two others.
        s.run("review.takeCorrection", &json!({"id": ids[0]})).unwrap();
        // One that is gone names nothing else.
        assert!(s.run("review.takeCorrection", &json!({"id": ids[0]})).is_err());
        s.run("review.leaveCorrection", &json!({"id": ids[1]})).unwrap();
        s.run("review.takeCorrection", &json!({})).unwrap();
        assert_eq!(suggestions_waiting(&s).count(), 0);
        assert_eq!(text(&without_marks(&s.doc).unwrap()), "You ate an apple. This is is a letter you received.\n");
        for bad in [json!({"id": ids[2]}), json!({"id": -1}), json!({"id": "x"}), json!({"id": null})] {
            assert!(s.run("review.takeCorrection", &bad).is_err());
        }
    }

    #[test]
    fn a_suggestion_for_a_text_that_changed_is_dropped() {
        let mut s = session("You ate a apple.");
        s.run("review.suggestCorrections", &json!({})).unwrap();
        s.run("document.setText", &json!({"text": "Something else entirely."})).unwrap();
        assert_eq!(s.run("review.takeCorrection", &json!({})).unwrap()["corrected"], 0);
        assert_eq!((text(&s.doc).as_str(), suggestions_waiting(&s).count()), ("Something else entirely.", 0));
    }

    #[test]
    fn a_suggestion_stays_with_its_own_paragraph() {
        let mut s = session("You ate a apple.\nYou ate a apple.");
        s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 3)})).unwrap();
        s.run("review.suggestCorrections", &json!({"scope": "selection"})).unwrap();
        assert_eq!(suggestions_waiting(&s).count(), 1);
        s.run("text.insert", &json!({"text": "We", "raw": true})).unwrap();
        assert_eq!(s.run("review.takeCorrection", &json!({})).unwrap()["corrected"], 0);
        assert_eq!(text(&s.doc), "We ate a apple.\nYou ate a apple.");
    }

    #[test]
    fn suggestions_go_with_their_document() {
        let mut s = session("You ate a apple.");
        s.run("review.suggestCorrections", &json!({})).unwrap();
        assert_eq!(s.corrections.suggestions.len(), 1);
        s.close_document(s.document_id()).unwrap();
        poll(&mut s);
        assert_eq!(s.corrections.suggestions.len(), 0);
    }

    #[test]
    fn looking_for_corrections_leaves_the_document_as_it_is() {
        let french = "Les enfants sont dans la rue et il fait froid.";
        let mut s = session(french);
        let before = s.doc.clone();
        s.run("review.suggestCorrections", &json!({})).unwrap();
        assert!(s.doc == before);
        // Correcting marks the text as French, unless the document takes no formatting.
        for (protected, tag) in [(true, None), (false, Some("fr-FR"))] {
            let mut s = session(french);
            if protected {
                s.run("review.restrict", &json!({"mode": "none", "formatting": true})).unwrap();
            }
            s.run("review.correctAll", &json!({})).unwrap();
            assert_eq!(s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().props_of_char(0).lang.as_deref(), tag);
        }
    }

    /// "We recieved it." with the misspelled word in a content control.
    fn with_control() -> Session {
        let mut s = session("We recieved it.");
        s.run("select.range", &json!({"anchor": Pos::body(0, 3), "focus": Pos::body(0, 11)})).unwrap();
        s.run("developer.plainText", &json!({"tag": "word"})).unwrap();
        s
    }

    #[test]
    fn a_locked_control_keeps_its_text() {
        let lock = |s: &mut Session| s.run("developer.properties", &json!({"control": "word", "lockEdit": true})).unwrap();
        let mut s = with_control();
        s.run("review.correctAll", &json!({})).unwrap();
        assert!(without_marks(&s.doc).is_some_and(|d| text(&d).contains("received")), "an open one is corrected");
        let mut s = with_control();
        lock(&mut s);
        s.run("review.correctAll", &json!({})).unwrap();
        assert!(text(&s.doc).contains("recieved") && !has_marks(&s.doc));
        // Locked between finding the correction and taking it.
        let mut s = with_control();
        s.run("review.suggestCorrections", &json!({})).unwrap();
        assert_eq!(suggestions_waiting(&s).count(), 1);
        lock(&mut s);
        s.run("review.takeCorrection", &json!({})).unwrap();
        assert!(text(&s.doc).contains("recieved") && !has_marks(&s.doc));
    }

    #[test]
    fn a_locked_control_around_a_table_a_row_or_a_cell_keeps_its_text() {
        use wordcraft_doc::control::{ContentControl, ControlKind, ControlLock, ControlWrap};
        let control = |lock| ControlWrap { open: vec![ContentControl { lock, ..ContentControl::new(ControlKind::RichText) }], close: 1 };
        let corrected = |change: &dyn Fn(&mut wordcraft_doc::Table)| {
            let mut s = session("");
            s.run("insert.table", &json!({"rows": 2, "cols": 2})).unwrap();
            let table = s.doc.para_paths(StoryRef::Body).into_iter().find(|p| p.0.len() > 1).unwrap().0[0];
            for path in s.doc.para_paths(StoryRef::Body).into_iter().filter(|p| p.0.len() > 1) {
                s.doc.para_mut(StoryRef::Body, &path).unwrap().insert_text(0, "We recieved it.", &CharProps::default()).unwrap();
            }
            change(s.doc.table_mut(StoryRef::Body, &Path::top(table as usize)).unwrap());
            s.run("review.correctAll", &json!({})).unwrap();
            let clean = without_marks(&s.doc).unwrap_or_else(|| s.doc.clone());
            let cells = clean.para_paths(StoryRef::Body).into_iter().filter(|p| p.0.len() > 1);
            cells.map(|p| clean.para(StoryRef::Body, &p).unwrap().text.contains("received")).collect::<Vec<_>>()
        };
        let lock = ControlLock::ContentLocked;
        assert_eq!(corrected(&|_| {}), [true; 4]);
        assert_eq!(corrected(&|t| t.controls = control(lock)), [false; 4]);
        assert_eq!(corrected(&|t| t.rows[0].controls = control(lock)), [false, false, true, true]);
        assert_eq!(corrected(&|t| t.rows[1].cells[0].controls = control(lock)), [true, true, false, true]);
        // An open control inside a locked one decides for what it holds.
        let open = |t: &mut wordcraft_doc::Table| {
            t.rows[0].controls = control(lock);
            t.rows[0].cells[1].controls = control(ControlLock::Unlocked);
        };
        assert_eq!(corrected(&open), [false, true, true, true]);
    }

    #[test]
    fn a_corrected_word_keeps_the_formatting_of_each_letter() {
        let mut s = session("We recieved it.");
        // `rec` bold, `d` italic.
        for (command, a, b) in [("format.bold", 3, 6), ("format.italic", 10, 11)] {
            s.run("select.range", &json!({"anchor": Pos::body(0, a), "focus": Pos::body(0, b)})).unwrap();
            s.run(command, &json!({"value": true})).unwrap();
        }
        s.run("review.correctAll", &json!({})).unwrap();
        let doc = without_marks(&s.doc).unwrap();
        let p = doc.para(StoryRef::Body, &Path::top(0)).unwrap();
        let of = |on: &dyn Fn(&CharProps) -> bool| p.run_ranges().filter(|(_, c)| on(c)).map(|(r, _)| &p.text[r]).collect::<String>();
        assert_eq!(p.text, "We received it.");
        assert_eq!((of(&|c| c.bold == Some(true)), of(&|c| c.italic == Some(true))), ("rec".into(), "d".into()));
    }

    #[test]
    fn what_is_copied_keeps_its_own_tracked_change() {
        for column in [false, true] {
            let mut s = session("We recieved it.\nGone here");
            s.run("review.correctAll", &json!({})).unwrap();
            s.run("review.trackChanges", &json!({"value": true})).unwrap();
            let (a, b) = (Pos::body(1, 0), Pos::body(1, 4));
            s.run("select.range", &json!({"anchor": a, "focus": b})).unwrap();
            s.run("text.delete", &json!({})).unwrap();
            s.run("review.trackChanges", &json!({"value": false})).unwrap();
            let command = if column { "select.column" } else { "select.range" };
            s.run(command, &json!({"anchor": a, "focus": b})).unwrap();
            assert_eq!(s.column_segments().is_some(), column);
            s.run("edit.copy", &json!({})).unwrap();
            s.run("caret.docEnd", &json!({})).unwrap();
            s.run("edit.paste", &json!({})).unwrap();
            // Taking the marks out must not take out the text that was pasted.
            assert_eq!(text(&without_marks(&s.doc).unwrap()).matches("Gone").count(), 2, "column: {column}");
        }
    }

    #[test]
    fn a_column_block_is_corrected_in_every_paragraph_it_goes_through() {
        let mut s = session("We recieved it.\nWe recieved it.\nWe recieved it.");
        s.run("select.column", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, 5)})).unwrap();
        assert!(s.column_segments().is_some());
        assert_eq!(s.run("review.correctAll", &json!({"scope": "selection"})).unwrap()["corrected"], 2);
        assert!(s.column_segments().is_none());
        assert_eq!(text(&without_marks(&s.doc).unwrap()), "We received it.\nWe received it.\nWe recieved it.");
    }

    /// A table of `rows` by 2 with "We recieved it." in each cell, and the paths of its cells.
    fn table(rows: usize) -> (Session, Vec<Path>) {
        let mut s = session("");
        s.run("insert.table", &json!({"rows": rows, "cols": 2})).unwrap();
        let cells: Vec<Path> = s.doc.para_paths(StoryRef::Body).into_iter().filter(|p| p.0.len() > 1).collect();
        for path in &cells {
            s.doc.para_mut(StoryRef::Body, path).unwrap().insert_text(0, "We recieved it.", &CharProps::default()).unwrap();
        }
        s.touch();
        (s, cells)
    }

    #[test]
    fn only_the_selected_cells_are_corrected() {
        let at = |path: &Path| Pos { story: StoryRef::Body, path: path.clone(), off: 0 };
        for twice in [false, true] {
            let (mut s, cells) = table(3);
            // Marks left by an earlier run go first, which moves the ends of the selection.
            if twice {
                s.run("select.range", &json!({"anchor": at(&cells[0]), "focus": at(&cells[0])})).unwrap();
                s.run("review.correctAll", &json!({"scope": "selection"})).unwrap();
            }
            s.sel = crate::Selection::caret(at(&cells[0]));
            s.run("table.selectColumn", &json!({})).unwrap();
            assert!(s.column_segments().is_some());
            s.run("review.suggestCorrections", &json!({"scope": "selection"})).unwrap();
            assert_eq!(suggestions_waiting(&s).count(), if twice { 2 } else { 3 });
            s.run("review.correctAll", &json!({"scope": "selection"})).unwrap();
            let clean = without_marks(&s.doc).unwrap();
            let corrected: Vec<bool> = cells.iter().map(|p| clean.para(StoryRef::Body, p).unwrap().text.contains("received")).collect();
            assert_eq!(corrected, [true, false, true, false, true, false], "twice: {twice}");
        }
    }

    #[test]
    fn a_pasted_copy_does_not_take_the_suggestion_of_its_source() {
        let (mut s, cells) = table(1);
        s.run("review.suggestCorrections", &json!({})).unwrap();
        assert_eq!(suggestions_waiting(&s).count(), 2);
        s.run("select.all", &json!({})).unwrap();
        s.run("edit.copy", &json!({})).unwrap();
        s.run("caret.docEnd", &json!({})).unwrap();
        s.run("edit.paste", &json!({})).unwrap();
        assert_eq!(text(&s.doc).matches("recieved").count(), 4);
        // Both sources change: what was found is for neither of the copies.
        for path in &cells {
            s.sel = crate::Selection::caret(Pos { story: StoryRef::Body, path: path.clone(), off: 0 });
            s.run("text.insert", &json!({"text": "Now ", "raw": true})).unwrap();
        }
        assert_eq!(s.run("review.takeCorrection", &json!({})).unwrap()["corrected"], 0);
        assert_eq!(text(&s.doc).matches("recieved").count(), 4);
    }

    #[test]
    fn renumbered_revisions_do_not_lose_what_waits() {
        for background in [false, true] {
            let mut s = session("You ate a apple.\nWe recieved it.");
            s.sel = crate::Selection::caret(Pos::body(0, 0));
            s.run("review.correctAll", &json!({"scope": "selection"})).unwrap();
            s.run("review.trackChanges", &json!({"value": true})).unwrap();
            s.sel = crate::Selection::caret(Pos::body(1, 15));
            s.run("text.insert", &json!({"text": " Good", "raw": true})).unwrap();
            s.corrections.in_background = background;
            s.run("review.suggestCorrections", &json!({"scope": "selection", "background": background})).unwrap();
            let rev = |s: &Session| s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().rev;
            let before = rev(&s);
            s.run("review.clearCorrectionMarks", &json!({})).unwrap();
            assert_ne!(rev(&s), before);
            wait(&mut s);
            assert_eq!(suggestions_waiting(&s).count(), 1, "background: {background}");
            assert_eq!(s.run("review.takeCorrection", &json!({})).unwrap()["corrected"], 1);
        }
    }

    /// One background job for each of the paragraphs `places`, all done when this returns.
    fn look_for(s: &mut Session, places: &[usize]) {
        s.corrections.in_background = true;
        for i in places {
            let job = prepare(s, &[(StoryRef::Body, Path::top(*i))], &mut Outcome::default());
            s.corrections.start(job);
        }
        while s.corrections.under_way() {
            s.corrections.collect();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    #[test]
    fn a_refused_job_does_not_lose_one_whose_revisions_were_renumbered() {
        let mut s = session("You ate a apple.\nWe recieved it.\nYou ate a apple.");
        s.sel = crate::Selection::caret(Pos::body(0, 0));
        s.run("review.correctAll", &json!({"scope": "selection"})).unwrap();
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.sel = crate::Selection::caret(Pos::body(1, 15));
        s.run("text.insert", &json!({"text": " Good", "raw": true})).unwrap();
        s.run("review.trackChanges", &json!({"value": false})).unwrap();
        s.run("select.range", &json!({"anchor": Pos::body(1, 0), "focus": Pos::body(1, 20)})).unwrap();
        s.run("review.restrict", &json!({"exception": "add"})).unwrap();
        look_for(&mut s, &[1, 2]);
        s.run("review.clearCorrectionMarks", &json!({})).unwrap();
        s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
        poll(&mut s);
        let clean = without_marks(&s.doc).unwrap();
        assert!(text(&clean).contains("We received it."), "{}", text(&clean));
        assert_eq!(clean.para(StoryRef::Body, &Path::top(2)).unwrap().text, "You ate a apple.");
    }

    #[test]
    fn a_pasted_text_box_does_not_take_the_correction_of_the_one_cut() {
        for background in [false, true] {
            let mut s = session("Body");
            let id = s.run("insert.textBox", &json!({"text": "We recieved it."})).unwrap()["story"].as_u64().unwrap() as u32;
            s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: s.doc.end_of(StoryRef::Body) };
            s.corrections.in_background = background;
            s.run("review.suggestCorrections", &json!({"background": background})).unwrap();
            s.run("edit.cut", &json!({})).unwrap();
            assert!(!s.doc.parts.contains_key(&id));
            s.run("edit.paste", &json!({})).unwrap();
            // The copy took the number of the box that went. A job for it is not one for that box.
            assert!(s.doc.plain_text(StoryRef::Part(id)).contains("recieved"));
            wait(&mut s);
            assert_eq!(suggestions_waiting(&s).count(), 0, "background: {background}");
            s.run("review.suggestCorrections", &json!({"background": background})).unwrap();
            wait(&mut s);
            assert_eq!(suggestions_waiting(&s).count(), 1);
            assert_eq!(s.run("review.takeCorrection", &json!({})).unwrap()["corrected"], 1);
        }
    }

    #[test]
    fn a_selection_across_stories_is_refused() {
        let mut s = session("We recieved it.");
        let id = s.run("insert.textBox", &json!({"text": "We recieved it."})).unwrap()["story"].as_u64().unwrap() as u32;
        let inside = Pos { story: StoryRef::Part(id), ..Pos::body(0, 3) };
        s.sel = crate::Selection { anchor: Pos::body(0, 0), focus: inside };
        for command in ["review.correctAll", "review.suggestCorrections"] {
            assert!(s.run(command, &json!({"scope": "selection"})).is_err());
        }
        assert!(!has_marks(&s.doc) && suggestions_waiting(&s).count() == 0);
    }

    #[test]
    fn one_refused_job_does_not_lose_the_others() {
        let mut s = session("We recieved it.\nYou ate a apple.\nWe recieved it.");
        s.run("select.range", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(0, 15)})).unwrap();
        s.run("review.restrict", &json!({"exception": "add"})).unwrap();
        s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
        look_for(&mut s, &[1, 0, 2]);
        poll(&mut s);
        assert_eq!(text(&without_marks(&s.doc).unwrap()), "We received it.\nYou ate a apple.\nWe recieved it.");
        assert!(s.corrections.ready.is_empty());
    }

    #[test]
    fn a_word_that_is_a_tracked_insertion_in_part_is_left() {
        let mut s = session("He reed it.");
        s.run("review.trackChanges", &json!({"value": true})).unwrap();
        s.run("select.range", &json!({"anchor": Pos::body(0, 5), "focus": Pos::body(0, 5)})).unwrap();
        s.run("text.insert", &json!({"text": "ciev", "raw": true})).unwrap();
        assert_eq!(text(&s.doc), "He recieved it.");
        let before = s.doc.clone();
        s.run("review.trackChanges", &json!({"value": false})).unwrap();
        s.run("review.correctAll", &json!({})).unwrap();
        s.run("review.clearCorrectionMarks", &json!({})).unwrap();
        s.run("review.rejectAll", &json!({})).unwrap();
        let mut rejected = session("");
        rejected.doc = before;
        rejected.run("review.rejectAll", &json!({})).unwrap();
        assert_eq!(text(&s.doc), text(&rejected.doc));
    }

    #[test]
    fn a_column_is_copied_without_what_was_taken_out() {
        let mut s = session("We recieved it.\nWe recieved it.");
        s.run("review.correctAll", &json!({})).unwrap();
        let end = s.doc.para(StoryRef::Body, &Path::top(1)).unwrap().len();
        s.run("select.column", &json!({"anchor": Pos::body(0, 0), "focus": Pos::body(1, end)})).unwrap();
        assert!(s.column_segments().is_some());
        let clean = "We received it.\nWe received it.";
        assert_eq!((s.selected_text().as_str(), s.selected_clipboard_text().as_str()), (clean, clean));
        assert_eq!(s.run("edit.copy", &json!({})).unwrap()["text"], clean);
        assert_eq!(s.run("edit.cut", &json!({})).unwrap()["text"], clean);
    }

    #[test]
    fn deleting_a_word_joins_paragraphs_past_struck_out_text() {
        let corrected = |text: &str| {
            let mut s = session(text);
            s.run("review.correctAll", &json!({})).unwrap();
            s
        };
        // Only the struck-out word comes between the caret and the start of its paragraph.
        let mut s = corrected("One\nrecieved");
        s.sel = crate::Selection::caret(Pos::body(1, 8));
        s.run("text.deleteWordBack", &json!({})).unwrap();
        assert_eq!(text(&without_marks(&s.doc).unwrap()), "OneReceived");
        // Or between the caret and its end, once the correction was deleted.
        let mut s = corrected("He recieved\nTwo");
        s.doc.delete_range(&Pos::body(0, 11), &Pos::body(0, 19)).unwrap();
        s.sel = crate::Selection::caret(Pos::body(0, 3));
        s.run("text.deleteWordForward", &json!({})).unwrap();
        assert_eq!(text(&without_marks(&s.doc).unwrap()), "He Two");
    }

    #[test]
    fn arrows_never_stick_in_struck_out_text_among_right_to_left_words() {
        for (command, from) in [("caret.left", 1), ("caret.right", 0)] {
            let mut s = session("recieved שלום");
            s.run("review.correctAll", &json!({})).unwrap();
            let len = s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().len();
            assert_eq!(&s.doc.para(StoryRef::Body, &Path::top(0)).unwrap().text[..16], "recievedReceived");
            s.sel = crate::Selection::caret(Pos::body(0, if from == 1 { 16 } else { 0 }));
            let mut seen = vec![s.sel.focus.off];
            for _ in 0..len {
                s.run(command, &json!({})).unwrap();
                let at = s.sel.focus.off;
                assert!(at == 0 || at >= 8, "{command}: {at} is inside the struck-out word");
                if seen.contains(&at) {
                    break;
                }
                seen.push(at);
            }
            assert!(seen.len() > 8, "{command}: stuck at {seen:?}");
        }
    }

    #[test]
    fn nothing_is_corrected_on_enter_in_the_on_demand_mode() {
        let mut s = session("");
        s.run("review.correctAsYouType", &json!({"value": true})).unwrap();
        s.run("review.correctionMode", &json!({"mode": "onDemand"})).unwrap();
        enter(&mut s, "You ate a apple.");
        assert_eq!((text(&s.doc).as_str(), suggestions_waiting(&s).count()), ("You ate a apple.\n", 0));
        assert!(s.run("review.correctionMode", &json!({"mode": "never"})).is_err());
    }

    #[test]
    fn hostile_params_are_errors_and_protected_text_stays() {
        let mut s = session(WRONG);
        assert!(s.run("review.correctAll", &json!({"scope": "everything"})).is_err());
        s.run("review.restrict", &json!({"mode": "readOnly"})).unwrap();
        assert!(s.run("review.correctAll", &json!({})).is_err());
        assert_eq!(text(&s.doc), WRONG);
    }

    #[test]
    fn meeting_edits_become_one_and_unchanged_words_stay_out() {
        // "ab cd" -> "xb cd" -> "xb yy": apart; then "b y" -> "Q": one edit over both.
        let mut edits = Vec::new();
        record(&mut edits, 0, 1, 1, "xb cd");
        record(&mut edits, 3, 5, 2, "xb yy");
        assert_eq!(edits.len(), 2);
        record(&mut edits, 1, 4, 1, "xQy");
        assert_eq!(edits, [Edit { start: 0, end: 5, text: "xQy".into() }]);
        let e = trim("on commence a manger là", &Edit { start: 12, end: 20, text: "à manger".into() }).unwrap();
        assert_eq!(e, Edit { start: 12, end: 13, text: "à".into() });
        assert_eq!(trim("même", &Edit { start: 0, end: 5, text: "même".into() }), None);
        assert_eq!(trim("aimee", &Edit { start: 0, end: 5, text: "aimée".into() }).unwrap().text, "aimée");
    }

    #[test]
    fn french_and_english_are_told_apart_by_their_small_words() {
        assert!(french_lead("Les enfant son dans la rue et il fait froid") >= 2);
        assert!(french_lead("The childrens are in the street and it is cold") <= -2);
        assert_eq!(french_lead("12 % 42"), 0);
    }
}
