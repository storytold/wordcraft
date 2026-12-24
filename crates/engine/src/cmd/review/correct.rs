//! Automatic correction (`review.correctAll`): the text itself is corrected, and the screen shows
//! what went in (green) and what came out (red, struck through) until the marks are cleared.
//! The marks are revisions flagged [`Revision::screen_only`]: [`without_marks`] gives the document
//! as it is saved, exported, printed and copied, with the corrections and no trace of them.

use wordcraft_doc::props::CharProps;
use wordcraft_doc::{Path, Revision, RevisionKind};
use wordcraft_proof::{Issue, IssueKind};

use super::{CmdError, CmdResult, Document, InlineObject, Paragraph, Pos, Session, StoryRef, Value, json, now_iso, p};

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
    Some(out)
}

/// Takes the marks out of `doc`: the text taken out goes, the text put in stays as ordinary text.
/// `positions` move with the text.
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
    // The entries stay, so the numbers of the other revisions hold; none is a mark any more.
    for r in &mut doc.revisions {
        r.screen_only = false;
    }
    super::changes::drop_unused_revisions(doc);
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

/// The languages told apart.
#[derive(Clone, Copy, PartialEq)]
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
fn retag(doc: &Document, para: &mut Paragraph, language: Tongue) -> bool {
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
        changed |= para.format(r.start, r.end, &|c| c.lang = Some(language.tag().to_string())).is_ok();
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

/// Where the text of a paragraph can't be edited: inside content controls whose content is locked.
fn locked_ranges(doc: &Document, story: StoryRef, path: &Path, para: &Paragraph) -> Vec<(usize, usize)> {
    if !para.objects.iter().any(|o| matches!(o, InlineObject::ControlStart { .. } | InlineObject::ControlEnd)) {
        return match doc.control_at(&Pos { story, path: path.clone(), off: 0 }) {
            Some(r) if !r.control.lock.can_edit() => vec![(0, para.len())],
            _ => Vec::new(),
        };
    }
    para.run_ranges()
        .filter(|(r, _)| doc.control_at(&Pos { story, path: path.clone(), off: r.start }).is_some_and(|c| !c.control.lock.can_edit()))
        .map(|(r, _)| (r.start, r.end))
        .collect()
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
    locked: Vec<(usize, usize)>,
}

/// What a [`Job`] found.
struct Found {
    document: u64,
    paragraphs: Vec<FoundEdits>,
    suggest: bool,
}

struct FoundEdits {
    story: StoryRef,
    path: Path,
    /// The text the edits are for.
    text: String,
    edits: Vec<Edit>,
    left: usize,
}

/// A correction that waits for the person (`review.suggestCorrections`).
#[derive(Clone, Debug, PartialEq)]
pub struct Suggestion {
    document: u64,
    story: StoryRef,
    path: Path,
    /// The paragraph's text when the correction was found, and where in it.
    text: String,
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
    /// Set by a front end that calls [`poll`]: Enter then doesn't wait for the correction.
    pub in_background: bool,
}

impl Corrections {
    /// Whether some are still being looked for.
    pub fn under_way(&self) -> bool {
        self.under_way > 0
    }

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
        if self.worker.as_ref().is_some_and(|(jobs, _)| jobs.send(job).is_ok()) {
            self.under_way += 1;
        }
    }

    fn collect(&mut self) {
        let Some((_, found)) = &self.worker else { return };
        loop {
            match found.lock().unwrap_or_else(std::sync::PoisonError::into_inner).try_recv() {
                Ok(f) => {
                    self.under_way = self.under_way.saturating_sub(1);
                    self.ready.push(f);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => return,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => break,
            }
        }
        // The thread is gone: the next job starts another.
        self.worker = None;
        self.under_way = 0;
    }
}

/// Puts in the corrections found on the other thread since the last call.
pub fn poll(s: &mut Session) {
    s.corrections.collect();
    let document = s.document_id();
    if s.corrections.ready.iter().any(|f| f.document == document) {
        // Refused in a document that can't be edited now: what was found for it is let go.
        if s.run("review.finishCorrections", &json!({})).is_err() {
            s.corrections.ready.retain(|f| f.document != document);
        }
    }
}

/// The corrections that wait for the person in the active document.
pub fn suggestions_waiting(s: &Session) -> impl Iterator<Item = (usize, &Suggestion)> {
    let document = s.document_id();
    s.corrections.suggestions.iter().enumerate().filter(move |(_, x)| x.document == document)
}

/// The job of correcting the paragraphs at `places`; text marked as the wrong one of the two
/// languages is marked right on the way.
fn prepare(s: &mut Session, places: &[(StoryRef, Path)], out: &mut Outcome) -> Result<Job, CmdError> {
    let leads: Vec<i32> = places.iter().map(|(st, path)| s.doc.para(*st, path).map_or(0, |p| french_lead(&p.text))).collect();
    // A heading of two words is in the language of the text around it.
    let main = tongue(leads.iter().sum(), 3);
    let mut targets = Vec::new();
    for ((story, path), lead) in places.iter().zip(leads) {
        let Some(mut para) = s.doc.para(*story, path).filter(|p| !p.text.trim().is_empty()).cloned() else { continue };
        let language = tongue(lead, 2).or(main);
        if let Some(l) = language {
            if !wordcraft_proof::has_dictionary(Some(l.tag())) {
                out.missing.insert(l.code());
            }
            if retag(&s.doc, &mut para, l) {
                *s.doc.para_mut(*story, path)? = para.clone();
            }
        }
        let locked = locked_ranges(&s.doc, *story, path, &para);
        targets.push(Target { story: *story, path: path.clone(), para, locked });
    }
    let (document, options) = (s.document_id(), s.prefs.spelling());
    Ok(Job { document, doc: s.doc.clone(), options, targets, suggest: false })
}

impl Job {
    fn run(self) -> Found {
        let Job { document, doc, options, targets, suggest } = self;
        let cx = Reading { doc: &doc, options: &options };
        let paragraphs = targets
            .into_iter()
            .map(|Target { story, path, para, locked }| {
                let text = para.text.clone();
                let mut work = Work::new(para, locked);
                let left = work.rules(&cx);
                let edits = work.edits.iter().filter_map(|e| trim(&text, e)).collect();
                FoundEdits { story, path, text, edits, left }
            })
            .collect();
        Found { document, paragraphs, suggest }
    }
}

/// Where the paragraph that was `text` at `path` is now, when it hasn't changed.
fn find_again(doc: &Document, story: StoryRef, path: &Path, text: &str) -> Option<Path> {
    let same = |p: &Path| doc.para(story, p).is_some_and(|x| x.text == text);
    if same(path) {
        return Some(path.clone());
    }
    // Paragraphs came or went above it. Two alike can't be told apart.
    let mut found = doc.para_paths(story).into_iter().filter(same);
    found.next().filter(|_| found.next().is_none())
}

/// Puts the corrections found in the document. With Track Changes on, they are the author's
/// tracked changes, as any edit is; otherwise they are plain text, marked on screen only.
fn put_in(s: &mut Session, found: Found, out: &mut Outcome) -> Result<(), CmdError> {
    let screen_only = !s.doc.settings.track_changes;
    let mut ids: Option<(u32, u32)> = None;
    for FoundEdits { story, path, text, edits, left } in found.paragraphs {
        out.left += left;
        if edits.is_empty() {
            continue;
        }
        let Some(path) = find_again(&s.doc, story, &path, &text) else { continue };
        let Some(para) = s.doc.para(story, &path).cloned() else { continue };
        for e in edits.iter().rev() {
            out.count += 1;
            if out.corrected.len() < LISTED {
                out.corrected.push(json!({"from": para.text.get(e.start..e.end).unwrap_or(""), "to": e.text}));
            }
            let (ins, del) = match ids {
                Some(x) => x,
                None => *ids.insert((revision(s, RevisionKind::Insert, screen_only), revision(s, RevisionKind::Delete, screen_only))),
            };
            let props = para.props_of_char(e.start).clone();
            let tracked = para.run_ranges().any(|(r, c)| r.start < e.end && e.start < r.end && c.ins.is_some());
            let target = s.doc.para_mut(story, &path)?;
            // Text that is itself a tracked insertion is corrected in place: it stays the one
            // insertion it is.
            if tracked {
                target.delete(e.start, e.end)?;
                target.insert_text(e.start, &e.text, &props)?;
            } else {
                target.insert_text(e.end, &e.text, &CharProps { ins: Some(ins), del: None, ..props })?;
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
    super::changes::drop_unused_revisions(&mut s.doc);
    out.corrected.reverse();
    s.clamp_selection();
    Ok(())
}

/// Corrects the paragraphs at `places` before it returns.
fn correct(s: &mut Session, places: &[(StoryRef, Path)]) -> Result<Outcome, CmdError> {
    let mut out = Outcome::default();
    let found = prepare(s, places, &mut out)?.run();
    put_in(s, found, &mut out)?;
    Ok(out)
}

/// Adds what was found to the list that waits for the person, in place of what waited for the same
/// paragraphs.
fn suggest(s: &mut Session, found: Found) -> usize {
    let document = found.document;
    let list = &mut s.corrections.suggestions;
    list.retain(|x| x.document != document || !found.paragraphs.iter().any(|p| p.story == x.story && p.text == x.text));
    let before = list.len();
    for p in found.paragraphs {
        for e in p.edits {
            if list.len() < WAITING {
                let (story, path, text) = (p.story, p.path.clone(), p.text.clone());
                list.push(Suggestion { document, story, path, text, start: e.start, end: e.end, to: e.text });
            }
        }
    }
    list.len() - before
}

/// The paragraphs a command's `scope` names.
fn scope(s: &Session, v: &Value) -> Result<Vec<(StoryRef, Path)>, CmdError> {
    match p::str(v, "scope") {
        None | Some("document") => {
            Ok(stories(&s.doc).into_iter().flat_map(|st| s.doc.para_paths(st).into_iter().map(move |path| (st, path))).collect())
        }
        Some("selection") => {
            let (a, b) = s.sel.ordered();
            Ok(s.doc.para_paths(a.story).into_iter().filter(|path| *path >= a.path && *path <= b.path).map(|path| (a.story, path)).collect())
        }
        Some(_) => Err(CmdError::Params("`scope`: document|selection".into())),
    }
}

/// `review.correctAll`.
pub(super) fn correct_all(s: &mut Session, v: &Value) -> CmdResult {
    scope(s, v)?;
    clear_all(s);
    let places = scope(s, v)?;
    if p::bool(v, "background").unwrap_or(false) && s.corrections.in_background {
        let job = prepare(s, &places, &mut Outcome::default())?;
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
    let document = s.document_id();
    let (mine, others): (Vec<Found>, Vec<Found>) = std::mem::take(&mut s.corrections.ready).into_iter().partition(|f| f.document == document);
    s.corrections.ready = others;
    let mut out = Outcome::default();
    for found in mine {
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
    let mut job = prepare(s, &places, &mut out)?;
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
    suggestions_waiting(s).take(LISTED).map(|(i, x)| json!({"index": i, "from": x.from(), "to": x.to, "text": x.text})).collect()
}

/// `review.takeCorrection`: makes one of the corrections that wait, or all of them.
pub(super) fn take_correction(s: &mut Session, v: &Value) -> CmdResult {
    let wanted = chosen(s, v)?;
    let mut out = Outcome::default();
    // The last of a paragraph first: the places of the others hold.
    for i in wanted.into_iter().rev() {
        let x = s.corrections.suggestions.remove(i);
        let Some(path) = find_again(&s.doc, x.story, &x.path, &x.text) else { continue };
        let edit = Edit { start: x.start, end: x.end, text: x.to.clone() };
        let paragraphs = vec![FoundEdits { story: x.story, path: path.clone(), text: x.text.clone(), edits: vec![edit], left: 0 }];
        put_in(s, Found { document: x.document, paragraphs, suggest: false }, &mut out)?;
        // The other corrections of the paragraph are for the text it has now.
        let now = s.doc.para(x.story, &path).map_or(String::new(), |p| p.text.clone());
        let grown = now.len() as isize - x.text.len() as isize;
        for other in
            s.corrections.suggestions.iter_mut().filter(|o| o.document == x.document && o.story == x.story && o.text == x.text && o.path == x.path)
        {
            if other.start >= x.end {
                other.start = other.start.saturating_add_signed(grown);
                other.end = other.end.saturating_add_signed(grown);
            }
            other.text.clone_from(&now);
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

fn chosen(s: &Session, v: &Value) -> Result<Vec<usize>, CmdError> {
    let mine = suggestions_waiting(s).map(|(i, _)| i);
    match v.get("index") {
        None => Ok(mine.collect()),
        Some(i) => {
            let i = i.as_u64().and_then(|i| usize::try_from(i).ok());
            let found: Vec<usize> = mine.filter(|m| Some(*m) == i).collect();
            if found.is_empty() { Err(CmdError::Params("`index`: no such correction waits".into())) } else { Ok(found) }
        }
    }
}

fn clear_all(s: &mut Session) {
    let mut sel = s.sel.clone();
    clear_marks(&mut s.doc, &mut [&mut sel.anchor, &mut sel.focus]);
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
    let (doc, sel) = (s.doc.clone(), s.sel.clone());
    let places = [(ended.story, ended.path.clone())];
    let done = if s.corrections.in_background || mode == CorrectionMode::Suggest {
        prepare(s, &places, &mut Outcome::default()).map(|mut job| {
            job.suggest = mode == CorrectionMode::Suggest;
            if s.corrections.in_background {
                s.corrections.start(job);
            } else {
                let found = job.run();
                suggest(s, found);
            }
        })
    } else {
        correct(s, &places).map(|_| ())
    };
    if done.is_err() {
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
        s.run("review.correctAsYouType", &json!({"value": true})).unwrap();
        enter(&mut s, "You ate a apple.");
        enter(&mut s, "This is is a letter.");
        assert!(s.corrections.under_way() && !has_marks(&s.doc));
        // While they are looked for, a line comes in above and the second paragraph changes.
        s.run("caret.docStart", &json!({})).unwrap();
        s.run("review.correctAsYouType", &json!({"value": false})).unwrap();
        enter(&mut s, "First");
        s.run("select.range", &json!({"anchor": Pos::body(2, 0), "focus": Pos::body(2, 7)})).unwrap();
        s.run("text.insert", &json!({"text": "Here", "raw": true})).unwrap();
        wait(&mut s);
        let doc = without_marks(&s.doc).unwrap();
        assert_eq!(text(&doc), "First\nYou ate an apple.\nHere is a letter.\n");
        s.run("edit.undo", &json!({})).unwrap();
        assert_eq!(text(&s.doc), "First\nYou ate a apple.\nHere is a letter.\n");
    }

    #[test]
    fn suggested_corrections_change_nothing_until_taken() {
        let mut s = session("");
        s.run("review.correctAsYouType", &json!({"value": true})).unwrap();
        s.run("review.correctionMode", &json!({"mode": "suggest"})).unwrap();
        enter(&mut s, WRONG);
        assert_eq!(text(&s.doc), format!("{WRONG}\n"));
        let waiting: Vec<String> = suggestions_waiting(&s).map(|(_, x)| format!("{}>{}", x.from(), x.to)).collect();
        assert_eq!(waiting, ["a>an", "is is>is", "recieved>received"]);
        // The first moves the places of the two others.
        s.run("review.takeCorrection", &json!({"index": 0})).unwrap();
        s.run("review.leaveCorrection", &json!({"index": 0})).unwrap();
        s.run("review.takeCorrection", &json!({})).unwrap();
        assert_eq!(suggestions_waiting(&s).count(), 0);
        assert_eq!(text(&without_marks(&s.doc).unwrap()), "You ate an apple. This is is a letter you received.\n");
        for bad in [json!({"index": 0}), json!({"index": -1}), json!({"index": "x"})] {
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
