//! Lists: abstract numbering definitions (9 levels each), numbering instances, and the counter
//! state used to compute list labels.

use std::collections::{BTreeMap, HashMap};

use serde::{Deserialize, Serialize};

use crate::props::{Align, CharProps, NumRef};
use crate::section::NumFormat;
use crate::{DocError, free_id};

/// Longest `w:numberingChange` `w:original` cache this app writes or keeps (bytes on write,
/// characters on read). A longer previous definition gets no cache rather than a truncated one.
pub const MAX_CHANGE_ORIGINAL: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum LevelSuffix {
    #[default]
    Tab,
    Space,
    Nothing,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Level {
    pub start: u32,
    pub format: NumFormat,
    /// Label template: `%1.`, `%1.%2.`, or the bullet character.
    pub text: String,
    pub align: Align,
    /// Left indent of the text, points.
    pub indent: f32,
    /// Hanging indent (label sits this far left of `indent`), points.
    pub hanging: f32,
    pub suffix: LevelSuffix,
    /// Label formatting (bullet font etc.).
    pub chr: CharProps,
    /// Restart after a higher level (true = after any higher level, the default).
    pub restart: bool,
    /// Restart only after this level (1-based, Word's `w:lvlRestart`): a level 3 that restarts
    /// after level 1 keeps counting across level 2 items. `None` restarts after the level just
    /// above. Ignored when `restart` is false.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub restart_after: Option<u8>,
    /// The tab stop that follows the number (Word's "Add tab stop at"), points from the
    /// paragraph's left edge.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tab: Option<f32>,
    /// Show all levels as decimal (legal numbering).
    pub legal: bool,
    /// Paragraph style linked to this level (e.g. Heading 1 for outline numbering).
    pub style: Option<String>,
}

impl Default for Level {
    fn default() -> Self {
        Level {
            start: 1,
            format: NumFormat::Decimal,
            text: "%1.".into(),
            align: Align::Left,
            indent: 36.0,
            hanging: 18.0,
            suffix: LevelSuffix::Tab,
            chr: CharProps::default(),
            restart: true,
            restart_after: None,
            tab: None,
            legal: false,
            style: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AbstractNum {
    pub id: u32,
    pub name: Option<String>,
    pub levels: Vec<Level>,
    /// Word's list identity (`w:nsid`, 8 hex digits), which it uses to match lists across
    /// documents (paste, compare); kept from the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub nsid: Option<String>,
    /// The list template the definition came from (`w:tmpl`); kept from the file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tmpl: Option<String>,
    /// `w:multiLevelType` from the file (`singleLevel`, `multilevel`, `hybridMultilevel`);
    /// `None`: derived from the levels.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub multi_level_type: Option<String>,
    /// The list starts over after each section break, continuous or not (Word 2013's
    /// `w15:restartNumberingAfterBreak`; measured in Word for Windows, #7382).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restart_after_section_break: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub struct Num {
    pub id: u32,
    pub abstract_id: u32,
    /// Per-level start overrides (level, start).
    pub start_overrides: Vec<(u8, u32)>,
    /// Levels this list defines itself instead of taking them from its abstract list (level,
    /// definition): Word's `w:lvlOverride/w:lvl`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub level_overrides: Vec<(u8, Level)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Numbering {
    pub abstracts: Vec<AbstractNum>,
    pub nums: Vec<Num>,
}

/// Borrowed definition lookups for a walk over immutable numbering. The first occurrence of
/// each id wins, as in the linear methods; the public vectors and saved data are unchanged.
pub struct NumberingIndex<'a> {
    nums: HashMap<u32, &'a Num>,
    abstracts: HashMap<u32, &'a AbstractNum>,
}

impl<'a> NumberingIndex<'a> {
    pub fn new(numbering: &'a Numbering) -> Self {
        let mut nums = HashMap::new();
        let mut abstracts = HashMap::new();
        for n in &numbering.nums {
            nums.entry(n.id).or_insert(n);
        }
        for a in &numbering.abstracts {
            abstracts.entry(a.id).or_insert(a);
        }
        Self { nums, abstracts }
    }

    pub fn num(&self, id: u32) -> Option<&'a Num> {
        self.nums.get(&id).copied()
    }

    pub fn abstract_of(&self, num: u32) -> Option<&'a AbstractNum> {
        self.abstract_for(self.num(num)?)
    }

    fn abstract_for(&self, num: &Num) -> Option<&'a AbstractNum> {
        self.abstracts.get(&num.abstract_id).copied()
    }

    pub fn level(&self, num: u32, level: u8) -> Option<&'a Level> {
        let n = self.num(num)?;
        n.level(self.abstract_for(n), level)
    }

    /// Whether a paragraph has a defined label, without advancing the counters.
    pub fn shows_label(&self, num: u32, level: u8) -> bool {
        self.num(num).is_some_and(|n| self.abstract_for(n).is_some_and(|a| n.level(Some(a), level.min(8)).is_some()))
    }
}

impl Num {
    fn level<'a>(&'a self, abstract_num: Option<&'a AbstractNum>, level: u8) -> Option<&'a Level> {
        self.level_overrides.iter().find(|(i, _)| *i == level).map(|(_, l)| l).or_else(|| abstract_num?.levels.get(level as usize))
    }
}

/// Built-in list kinds for the Bullets / Numbering / Multilevel galleries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ListKind {
    /// • ○ ▪ repeating.
    Bullet,
    /// A specific bullet character.
    BulletChar(char),
    /// 1. a. i.
    Numbered,
    /// 1) a) i)
    NumberedParen,
    /// I. A. 1.
    Outline,
    /// A. B. C.
    UpperLetter,
    /// a) b) c)
    LowerLetter,
    /// a. b. c.
    LowerLetterDot,
    /// i. ii. iii.
    LowerRoman,
    /// 1. 1.1. 1.1.1.
    Legal,
}

impl ListKind {
    pub fn parse(s: &str) -> Option<ListKind> {
        Some(match s {
            "bullet" => ListKind::Bullet,
            "numbered" | "number" => ListKind::Numbered,
            "numberedParen" => ListKind::NumberedParen,
            "outline" => ListKind::Outline,
            "upperLetter" => ListKind::UpperLetter,
            "lowerLetter" => ListKind::LowerLetter,
            "lowerLetterDot" => ListKind::LowerLetterDot,
            "lowerRoman" => ListKind::LowerRoman,
            "legal" | "multilevel" => ListKind::Legal,
            s if s.chars().count() == 1 => ListKind::BulletChar(s.chars().next()?),
            _ => return None,
        })
    }
    pub fn is_bullet(self) -> bool {
        matches!(self, ListKind::Bullet | ListKind::BulletChar(_))
    }
}

/// The bullet a level of a plain bulleted list shows: • ○ ▪ repeating (`level` is zero-based).
pub fn default_bullet(level: usize) -> char {
    ['•', '○', '▪'][level % 3]
}

fn bullet_level(i: usize, c: char) -> Level {
    Level {
        format: NumFormat::Bullet,
        text: c.to_string(),
        indent: 36.0 * (i as f32 + 1.0),
        hanging: 18.0,
        chr: CharProps {
            font: match c {
                '•' | '▪' | '○' => Some("Arial".into()),
                // Plain text characters (a dash bullet) use the paragraph's font.
                c if c.is_ascii() || c == '–' => None,
                _ => Some("Segoe UI Symbol".into()),
            },
            ..CharProps::default()
        },
        ..Level::default()
    }
}

/// Nine levels for a list kind.
pub fn levels_for(kind: ListKind) -> Vec<Level> {
    (0..9)
        .map(|i| {
            let ind = 36.0 * (i as f32 + 1.0);
            let cyc = |a: NumFormat, b: NumFormat, c: NumFormat| match i % 3 {
                0 => a,
                1 => b,
                _ => c,
            };
            let lvl = |format: NumFormat, text: String| Level { format, text, indent: ind, hanging: 18.0, ..Level::default() };
            let n = i + 1;
            match kind {
                ListKind::Bullet => bullet_level(i, default_bullet(i)),
                ListKind::BulletChar(c) => bullet_level(i, if i == 0 { c } else { default_bullet(i) }),
                ListKind::Numbered => lvl(cyc(NumFormat::Decimal, NumFormat::LowerLetter, NumFormat::LowerRoman), format!("%{n}.")),
                ListKind::NumberedParen => lvl(cyc(NumFormat::Decimal, NumFormat::LowerLetter, NumFormat::LowerRoman), format!("%{n})")),
                ListKind::UpperLetter => lvl(cyc(NumFormat::UpperLetter, NumFormat::LowerLetter, NumFormat::LowerRoman), format!("%{n}.")),
                ListKind::LowerLetter => lvl(cyc(NumFormat::LowerLetter, NumFormat::LowerRoman, NumFormat::Decimal), format!("%{n})")),
                ListKind::LowerLetterDot => lvl(cyc(NumFormat::LowerLetter, NumFormat::LowerRoman, NumFormat::Decimal), format!("%{n}.")),
                ListKind::LowerRoman => lvl(cyc(NumFormat::LowerRoman, NumFormat::LowerLetter, NumFormat::Decimal), format!("%{n}.")),
                ListKind::Outline => {
                    let f = [NumFormat::UpperRoman, NumFormat::UpperLetter, NumFormat::Decimal, NumFormat::LowerLetter, NumFormat::LowerRoman]
                        .get(i)
                        .copied()
                        .unwrap_or(NumFormat::Decimal);
                    lvl(f, format!("%{n}."))
                }
                ListKind::Legal => {
                    let text: String = (1..=n).map(|k| format!("%{k}.")).collect();
                    Level { format: NumFormat::Decimal, text, indent: 18.0 + 25.0 * i as f32, hanging: 18.0 + 7.0 * i as f32, ..Level::default() }
                }
            }
        })
        .collect()
}

/// The starting index for `level` from a list instance and its abstract definition,
/// honoring any start overrides on `num`.
fn start_for(num: &Num, abs: &AbstractNum, level: u8) -> u32 {
    let level = level.min(8);
    if let Some((_, start)) = num.start_overrides.iter().find(|(l, _)| (*l).min(8) == level) {
        return *start;
    }
    num.level(Some(abs), level).map_or(1, |l| l.start)
}

/// Compute the previous numbering cache (`w:original`) for `level` of `num` and `abs`
/// in ECMA-376 Part 1 §17.3.1.19 / Part 4 §14.7.1.2 format.
fn change_original_def(num: &Num, abs: &AbstractNum, level: u8) -> Option<String> {
    let level = level.min(8);
    let lvl = num.level(Some(abs), level)?;
    if lvl.text.len() > MAX_CHANGE_ORIGINAL {
        return None;
    }
    let chars: Vec<char> = lvl.text.chars().collect();
    let is_token = |i: usize| chars.get(i) == Some(&'%') && chars.get(i + 1).is_some_and(|c| ('1'..='9').contains(c));
    let mut out = String::new();
    let mut complete = true;
    let mut i = 0;
    while i + 1 < chars.len() {
        if !is_token(i) {
            i += 1;
            continue;
        }
        let Some(k) = chars.get(i + 1).and_then(|c| c.to_digit(10)) else {
            complete = false;
            break;
        };
        // A template naming a level the list doesn't define has no faithful cache.
        let Some(l) = num.level(Some(abs), (k - 1) as u8) else {
            complete = false;
            break;
        };
        let mut j = i + 2;
        while j < chars.len() && !is_token(j) {
            j += 1;
        }
        let suffix: String = chars.get(i + 2..j).map_or_else(String::new, |slice| slice.iter().collect());
        let segment = format!("%{k}:{}:{}:{suffix}", start_for(num, abs, (k - 1) as u8), l.format.nfc());
        if out.len() + segment.len() > MAX_CHANGE_ORIGINAL {
            return None;
        }
        out.push_str(&segment);
        i = j;
    }
    if !complete || out.is_empty() {
        out = format!("%{}:{}:{}:{}", level + 1, start_for(num, abs, level), lvl.format.nfc(), lvl.text);
    }
    (out.len() <= MAX_CHANGE_ORIGINAL).then_some(out)
}

/// Indexed lookup for [`Numbering::change_original`], avoiding repeated linear scans across
/// `nums` and `abstracts` when exporting many numbering changes while preserving first-match
/// lookup semantics.
pub struct ChangeOriginalIndex<'a> {
    nums: HashMap<u32, &'a Num>,
    abstracts: HashMap<u32, &'a AbstractNum>,
}

impl<'a> ChangeOriginalIndex<'a> {
    /// Build a first-match index over `numbering.nums` and `numbering.abstracts`.
    pub fn new(numbering: &'a Numbering) -> Self {
        let mut nums = HashMap::with_capacity(numbering.nums.len());
        for n in &numbering.nums {
            nums.entry(n.id).or_insert(n);
        }
        let mut abstracts = HashMap::with_capacity(numbering.abstracts.len());
        for a in &numbering.abstracts {
            abstracts.entry(a.id).or_insert(a);
        }
        Self { nums, abstracts }
    }

    /// Compute the previous numbering cache (`w:original`) for `num` and `level`.
    pub fn get(&self, num: u32, level: u8) -> Option<String> {
        let n = self.nums.get(&num).copied()?;
        let abs = self.abstracts.get(&n.abstract_id).copied()?;
        change_original_def(n, abs, level)
    }
}

impl Numbering {
    pub fn num(&self, id: u32) -> Option<&Num> {
        self.nums.iter().find(|n| n.id == id)
    }
    pub fn abstract_of(&self, num: u32) -> Option<&AbstractNum> {
        let n = self.num(num)?;
        self.abstracts.iter().find(|a| a.id == n.abstract_id)
    }
    /// Whether a paragraph in list `num` at `level` gets a label ([`Counters::next_label`] gives
    /// one), without counting it.
    pub fn shows_label(&self, num: u32, level: u8) -> bool {
        self.abstract_of(num).is_some() && self.level(num, level.min(8)).is_some()
    }
    /// The definition of list `num`'s `level`, taking any level override on the list instance first.
    pub fn level(&self, num: u32, level: u8) -> Option<&Level> {
        let n = self.num(num)?;
        n.level(self.abstract_of(num), level)
    }
    /// The previous numbering definition cached in `w:numberingChange`'s `w:original`
    /// (ECMA-376 Part 1 §17.3.1.19 / Part 4 §14.7.1.2): one `%level:value:format:text` segment per level the label shows.
    /// The value is the level's start; Word caches the item's current number there, which the
    /// model does not keep.
    pub fn change_original(&self, num: u32, level: u8) -> Option<String> {
        let n = self.num(num)?;
        let abs = self.abstract_of(num)?;
        change_original_def(n, abs, level)
    }
    /// The list level whose [`Numbering::change_original`] cache is `original`, for reopening a
    /// document this app wrote. Ambiguous definitions (shared across multiple lists or levels) are
    /// treated as unresolved (`None`), avoiding attaching a paragraph to an unrelated list and
    /// disrupting counter continuity. Work is bounded by [`MAX_ORIGINAL_CANDIDATES`]; if the candidate
    /// budget is exhausted before all definitions can be inspected, the scan fails closed to avoid
    /// returning incomplete collision results.
    pub fn change_originals(&self) -> BTreeMap<String, NumRef> {
        let mut abstracts: HashMap<u32, &AbstractNum> = HashMap::with_capacity(self.abstracts.len());
        for a in &self.abstracts {
            abstracts.entry(a.id).or_insert(a);
        }
        let mut seen_nums = std::collections::HashSet::with_capacity(self.nums.len());
        let mut map: BTreeMap<String, Option<NumRef>> = BTreeMap::new();
        let mut candidates = 0;
        let mut truncated = false;
        for n in &self.nums {
            if !seen_nums.insert(n.id) {
                continue;
            }
            if candidates >= MAX_ORIGINAL_CANDIDATES || map.len() >= MAX_ORIGINAL_CACHES {
                truncated = true;
                break;
            }
            let Some(abs) = abstracts.get(&n.abstract_id).copied() else {
                continue;
            };
            for level in 0..=8u8 {
                candidates += 1;
                if candidates > MAX_ORIGINAL_CANDIDATES {
                    truncated = true;
                    break;
                }
                if let Some(s) = change_original_def(n, abs, level) {
                    let s = s.trim().to_string();
                    if s.is_empty() {
                        continue;
                    }
                    let nr = NumRef { num: n.id, level };
                    if !map.contains_key(&s) && map.len() >= MAX_ORIGINAL_CACHES {
                        truncated = true;
                        break;
                    }
                    match map.entry(s) {
                        std::collections::btree_map::Entry::Vacant(e) => {
                            e.insert(Some(nr));
                        }
                        std::collections::btree_map::Entry::Occupied(mut e) => {
                            if e.get().as_ref() != Some(&nr) {
                                e.insert(None);
                            }
                        }
                    }
                }
            }
            if truncated {
                break;
            }
        }
        if truncated {
            return BTreeMap::new();
        }
        map.into_iter().filter_map(|(k, v)| v.map(|nr| (k, nr))).collect()
    }
    /// Create a new list of `kind`; returns the `num` id. List ids run out only past `u32::MAX`
    /// lists, more than memory holds; then nothing is added and the id is 0, "no list".
    pub fn add_list(&mut self, kind: ListKind) -> u32 {
        self.try_add_list(kind).unwrap_or_else(|e| {
            log::error!("add_list: {e}");
            0
        })
    }
    /// [`Numbering::add_list`], or an error, adding nothing, when list ids are all taken.
    pub fn try_add_list(&mut self, kind: ListKind) -> crate::Result<u32> {
        self.try_add_levels(None, levels_for(kind))
    }
    /// A new list definition (`name`, `levels`) and a `num` for it; returns the `num` id. Both ids
    /// are [`free_id`]s, so the largest ids a file can hold don't make them collide with its lists;
    /// an error, adding nothing, when they are all taken.
    pub fn try_add_levels(&mut self, name: Option<String>, levels: Vec<Level>) -> crate::Result<u32> {
        let aid = free_id(self.abstracts.iter().map(|a| a.id).max(), self.abstracts.iter().map(|a| a.id), 0);
        let (Some(aid), Some(nid)) = (aid, self.free_num_id()) else { return Err(DocError::Invalid("no free list id".into())) };
        self.abstracts.push(AbstractNum { id: aid, name, levels, ..Default::default() });
        self.nums.push(Num { id: nid, abstract_id: aid, ..Default::default() });
        Ok(nid)
    }
    /// A `num` id no list has (`num` 0 means "no list"), `None` when they are all taken.
    fn free_num_id(&self) -> Option<u32> {
        free_id(self.nums.iter().map(|n| n.id).max(), self.nums.iter().map(|n| n.id), 1)
    }
    /// A new `num` that restarts numbering of an existing list (`None`: no such list, or list ids
    /// are all taken).
    pub fn restart(&mut self, num: u32) -> Option<u32> {
        let source = self.num(num)?;
        let a = source.abstract_id;
        let level_overrides = source.level_overrides.clone();
        let nid = self.free_num_id()?;
        // Every level starts again at its own effective start, so a level this list defines itself keeps its start.
        let levels = self.abstracts.iter().find(|x| x.id == a).map_or(0, |x| x.levels.len());
        let start_overrides = (0..levels).filter_map(|i| self.level(num, i as u8).map(|l| (i as u8, l.start))).collect();
        self.nums.push(Num { id: nid, abstract_id: a, start_overrides, level_overrides });
        Some(nid)
    }
    /// Find an existing list whose first level matches `kind`, so consecutive bullet clicks reuse it.
    pub fn find_kind(&self, kind: ListKind) -> Option<u32> {
        let want = levels_for(kind);
        let first = want.first()?;
        self.nums
            .iter()
            .find(|n| self.abstract_of(n.id).and_then(|a| a.levels.first()).is_some_and(|l| l.format == first.format && l.text == first.text))
            .map(|n| n.id)
    }
}

/// Running list counters while walking a document in order.
#[derive(Default, Debug, Clone)]
pub struct Counters {
    /// Per abstract list: current value per level.
    state: HashMap<u32, [u32; 9]>,
    /// Which levels of which nums have started: a num's start override for a level applies on
    /// first use and again at each restart by that list (ECMA-376 Part 1, 17.9.27 startOverride).
    seen: HashMap<(u32, u8), bool>,
    /// Per abstract list: whether each level has counted yet (a value of 0 can be a real count when a
    /// level starts at 0).
    flags: HashMap<u32, [LevelFlags; 9]>,
    /// The last explicitly rendered label and template at each abstract-list level.
    labels: HashMap<(u32, u8), CountedLabel>,
}

#[derive(Debug, Clone)]
struct CountedLabel {
    label: Option<String>,
    levels: Vec<usize>,
}

/// Whether a level has counted yet, and the value its next item takes if a start override says so.
#[derive(Default, Debug, Clone, Copy)]
struct LevelFlags {
    started: bool,
    first: Option<u32>,
}

impl Counters {
    /// The current value of each level of `num`'s list (0 for a level not counted yet).
    pub fn values(&self, numbering: &Numbering, num: u32) -> Option<[u32; 9]> {
        let abs = numbering.abstract_of(num)?;
        Some(self.state.get(&abs.id).copied().unwrap_or([0; 9]))
    }

    /// Advance the counter for `num`/`level` and return the label (`"1."`, `"a)"`, `"•"`).
    pub fn next_label(&mut self, numbering: &Numbering, num: u32, level: u8) -> Option<(String, Level)> {
        let n = numbering.num(num)?;
        let abs = numbering.abstracts.iter().find(|a| a.id == n.abstract_id)?;
        self.next_label_from(n, abs, level)
    }

    /// Like [`Self::next_label`], using one walk's borrowed definition index.
    pub fn next_label_indexed(&mut self, numbering: &NumberingIndex<'_>, num: u32, level: u8) -> Option<(String, Level)> {
        let n = numbering.num(num)?;
        let abs = numbering.abstract_for(n)?;
        self.next_label_from(n, abs, level)
    }

    /// A section ends: the lists that start over after a section break
    /// ([`AbstractNum::restart_after_section_break`]) do, every level, as if not used yet. A
    /// list's start overrides aren't applied again: after the break it counts from its levels'
    /// starts (measured in Word for Windows, #7382). Walks that count labels in document order
    /// call it after each paragraph that ends a section.
    pub fn section_break(&mut self, numbering: &Numbering) {
        for a in numbering.abstracts.iter().filter(|a| a.restart_after_section_break) {
            self.state.remove(&a.id);
            self.flags.remove(&a.id);
            self.labels.retain(|(id, _), _| *id != a.id);
        }
    }

    /// Like [`Self::values`], using one walk's borrowed definition index.
    pub fn values_indexed(&self, numbering: &NumberingIndex<'_>, num: u32) -> Option<[u32; 9]> {
        let abs = numbering.abstract_of(num)?;
        Some(self.state.get(&abs.id).copied().unwrap_or([0; 9]))
    }

    /// The values counted so far for `num`, including implicitly counted ancestors and zero starts.
    /// An unstarted level has no value even when its definition has a default start.
    pub fn counted_values_indexed(&self, numbering: &NumberingIndex<'_>, num: u32) -> [Option<u32>; 9] {
        let Some(abs) = numbering.abstract_of(num) else { return [None; 9] };
        let (Some(values), Some(flags)) = (self.state.get(&abs.id), self.flags.get(&abs.id)) else { return [None; 9] };
        std::array::from_fn(|level| flags[level].started.then_some(values[level]))
    }

    fn next_label_from(&mut self, n: &Num, abs: &AbstractNum, level: u8) -> Option<(String, Level)> {
        let num = n.id;
        let lv = (level as usize).min(8);
        // This list's own definition of a level wins over its abstract list's.
        let level_def = |k: usize| n.level(Some(abs), k as u8);
        // A "none" level (Word's numFmt none) still counts and restarts the levels below it; only
        // its number reads as nothing, so its literal text ("RESPONSE:") shows (#4985).
        let def = level_def(lv)?.clone();
        // A level not restarted yet counts from its abstract list's start: one this list defines
        // itself counts on with the abstract list. A level a paragraph of this list restarts, by
        // counting above it, starts again at this list's start override for it, every time, or
        // else at the start of this list's definition of it (measured in Word for Windows, #7381).
        let start_of = |k: usize| abs.levels.get(k).or_else(|| level_def(k)).map_or(1, |l| l.start);
        let restart_at =
            |k: usize| n.start_overrides.iter().find(|(l, _)| *l as usize == k).map(|(_, s)| *s).or_else(|| level_def(k).map(|l| l.start));
        let st = self.state.entry(abs.id).or_insert([0; 9]);
        let fl = self.flags.entry(abs.id).or_default();
        // Only this level's override, not the num's others: the counters are shared by every
        // num of the abstract list, so restarting its other levels here would renumber
        // paragraphs of the other nums. A heading style can use one num for levels 1-4 and
        // another, with start overrides on every level, for 5-9; its first level-5 heading
        // must not restart the chapter count.
        if let std::collections::hash_map::Entry::Vacant(e) = self.seen.entry((num, lv as u8)) {
            e.insert(true);
            if let Some((_, start)) = n.start_overrides.iter().find(|(l, _)| *l as usize == lv)
                && let (Some(s), Some(f)) = (st.get_mut(lv), fl.get_mut(lv))
            {
                *s = 0;
                *f = LevelFlags { started: false, first: Some(*start) };
            }
        }
        // A level above that hasn't counted yet counts its first number here, as in Word: after
        // 1.1 and 1.2 with no level-1 item before them, the next level-1 item is 2, whether or not
        // the deeper level's text shows it.
        for (k, (v, f)) in st.iter_mut().zip(fl.iter_mut()).enumerate().take(lv) {
            if f.started {
                continue;
            }
            let start = match self.seen.entry((num, k as u8)) {
                std::collections::hash_map::Entry::Vacant(e) => {
                    e.insert(true);
                    n.start_overrides.iter().find(|(l, _)| *l as usize == k).map(|(_, s)| *s)
                }
                std::collections::hash_map::Entry::Occupied(_) => None,
            };
            *v = start.or(f.first).unwrap_or_else(|| start_of(k));
            *f = LevelFlags { started: true, first: None };
        }
        if let (Some(v), Some(f)) = (st.get_mut(lv), fl.get_mut(lv)) {
            *v = if f.started { v.saturating_add(1) } else { f.first.unwrap_or_else(|| start_of(lv)) };
            *f = LevelFlags { started: true, first: None };
        }
        // Deeper levels restart, unless they never restart or only restart after a level above
        // this one (Word's lvlRestart).
        for (d, (deeper, f)) in st.iter_mut().zip(fl.iter_mut()).enumerate().skip(lv + 1) {
            let restarts = level_def(d).is_none_or(|l| l.restart && l.restart_after.is_none_or(|k| lv < k as usize));
            if restarts {
                *deeper = 0;
                *f = LevelFlags { started: false, first: restart_at(d) };
                self.labels.remove(&(abs.id, d as u8));
            }
        }
        let vals = *st;
        let started = *fl;
        let numeric = def.format != NumFormat::Bullet;
        let label = if numeric { render_label(level_def, &def, &vals, &started) } else { def.text.clone() };
        // A "none" level shows its literal text, but has no number of its own for a reference to
        // show (#4985): it is kept as one that shows none.
        let counted = if def.format == NumFormat::None {
            CountedLabel { label: None, levels: Vec::new() }
        } else {
            CountedLabel { label: numeric.then(|| label.clone()), levels: template_levels(&def.text) }
        };
        self.labels.insert((abs.id, lv as u8), counted);
        Some((label, def))
    }
    /// Which levels of `num`'s list have counted a paragraph yet (a level never used has no
    /// number of its own to show in a reference).
    pub fn started(&self, numbering: &Numbering, num: u32) -> Option<[bool; 9]> {
        let abs = numbering.abstract_of(num)?;
        Some(std::array::from_fn(|k| self.labels.get(&(abs.id, k as u8)).is_some_and(|last| last.label.is_some())))
    }

    /// The label `level` of `num`'s list shows at this point of the walk, without counting: what
    /// the last paragraph at that level showed (`"14."` while walking clause 14's sub-clauses).
    /// `None` for a bullet or "none" level, or a level the list doesn't define.
    pub fn current_label(&self, numbering: &Numbering, num: u32, level: u8) -> Option<String> {
        let n = numbering.num(num)?;
        let abs = numbering.abstracts.iter().find(|a| a.id == n.abstract_id)?;
        if let Some(last) = self.labels.get(&(abs.id, level.min(8))) {
            return last.label.clone();
        }
        // A deeper item can count a level implicitly without rendering a paragraph there.
        let def = n.level(Some(abs), level.min(8))?;
        if matches!(def.format, NumFormat::None | NumFormat::Bullet) {
            return None;
        }
        let vals = self.state.get(&abs.id).copied().unwrap_or([0; 9]);
        let started = self.flags.get(&abs.id).copied().unwrap_or_default();
        Some(render_label(|k| n.level(Some(abs), k as u8), def, &vals, &started))
    }

    /// Levels shown by the last rendered label, or the current definition for an implicit level.
    pub fn current_template_levels(&self, numbering: &Numbering, num: u32, level: u8) -> Vec<usize> {
        if let Some(abs) = numbering.abstract_of(num)
            && let Some(last) = self.labels.get(&(abs.id, level.min(8)))
        {
            return last.levels.clone();
        }
        numbering.level(num, level.min(8)).map(|def| template_levels(&def.text)).unwrap_or_default()
    }
}

fn placeholder_level(digit: char) -> Option<usize> {
    digit.to_digit(10).filter(|d| (1..=9).contains(d)).map(|d| (d - 1) as usize)
}

/// The zero-based levels a label template shows (`"%1.%2"` → `[0, 1]`, `"(%3)"` → `[2]`).
pub fn template_levels(text: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let mut chars = text.chars().take(MAX_LEVEL_TEXT).peekable();
    while let Some(c) = chars.next() {
        if c == '%'
            && let Some(k) = chars.peek().copied().and_then(placeholder_level)
        {
            chars.next();
            if !out.contains(&k) {
                out.push(k);
            }
        }
    }
    out
}

/// Render a list label without advancing counters, retaining the existing hostile-input caps.
fn render_label<'a>(level_def: impl Fn(usize) -> Option<&'a Level>, def: &Level, vals: &[u32; 9], started: &[LevelFlags; 9]) -> String {
    let mut label = String::new();
    // Word's level text is short; .docx and the lists command already cap it at 64.
    let mut chars = def.text.chars().take(MAX_LEVEL_TEXT).peekable();
    while let Some(c) = chars.next() {
        if c == '%'
            && let Some(k) = chars.peek().copied().and_then(placeholder_level)
        {
            chars.next();
            let val = vals.get(k).copied().unwrap_or(0);
            let counted = started.get(k).is_some_and(|f| f.started);
            let level = level_def(k);
            let val = if counted { val } else { level.map_or(1, |l| l.start) };
            // Legal numbering (w:isLgl) shows every level in Arabic digits, whatever its own
            // format (二 of a Chinese outline becomes 2 in "2.1"); a "none" level stays empty.
            let fmt = match level.map_or(NumFormat::Decimal, |l| l.format) {
                f @ (NumFormat::DecimalZero | NumFormat::None) => f,
                _ if def.legal => NumFormat::Decimal,
                f => f,
            };
            // Word's list formats omit the number above 999,999 for these two formats
            // (MS-OI29500 §2.1.548(j)). Keep the counter and the rest of the label template.
            if val <= 999_999 || !matches!(fmt, NumFormat::CardinalText | NumFormat::OrdinalText) {
                label.push_str(&fmt.format(val));
            }
            if label.len() > MAX_LABEL_BYTES {
                break;
            }
        } else {
            label.push(c);
        }
    }
    label
}

/// Longest level text (in characters) expanded into a list label.
const MAX_LEVEL_TEXT: usize = 64;
/// Labels stop growing once they pass this many bytes.
const MAX_LABEL_BYTES: usize = 256;
/// Most list levels indexed for reopening `w:numberingChange` caches (hostile files).
const MAX_ORIGINAL_CACHES: usize = 10_000;
/// Upper bound on candidate (num, level) definitions evaluated when indexing previous numbering caches.
const MAX_ORIGINAL_CANDIDATES: usize = 10_000;

#[cfg(test)]
mod tests {
    use super::*;

    /// `w:original` caches the previous level definitions in ECMA-376 Part 1 §17.3.1.19 / Part 4 §14.7.1.2's format, and
    /// those caches name their list back when a file is reopened.
    #[test]
    fn change_original_caches_the_previous_definitions() {
        let mut n = Numbering::default();
        let numbered = n.add_list(ListKind::Numbered);
        assert_eq!(n.change_original(numbered, 0).as_deref(), Some("%1:1:0:."));
        assert_eq!(n.change_original(numbered, 1).as_deref(), Some("%2:1:4:."));
        let bullet = n.add_list(ListKind::Bullet);
        assert_eq!(n.change_original(bullet, 0).as_deref(), Some("%1:1:23:•"));
        let legal = n.add_list(ListKind::Legal);
        assert_eq!(n.change_original(legal, 2).as_deref(), Some("%1:1:0:.%2:1:0:.%3:1:0:."));
        assert_eq!(n.change_original(u32::MAX, 0), None, "no such list");

        let caches = n.change_originals();
        assert_eq!(caches.get("%1:1:0:."), None, "colliding definitions are treated as unresolved instead of selecting an arbitrary list");
        assert_eq!(caches.get("%2:1:4:."), Some(&NumRef { num: numbered, level: 1 }));
        assert_eq!(caches.get("%1:1:23:•"), Some(&NumRef { num: bullet, level: 0 }));
        assert_eq!(caches.get("%1:1:0:.%2:1:0:.%3:1:0:."), Some(&NumRef { num: legal, level: 2 }));
        assert_eq!(caches.get("%3:1:0:."), None, "a mid-level segment is not a whole cache");
    }

    /// When many list IDs share identical definitions, work is bounded by candidate budget and
    /// colliding definitions are treated as unresolved rather than selecting the first list.
    #[test]
    fn change_originals_bounds_work_with_many_identical_definitions() {
        let mut n = Numbering::default();
        let aid = 1;
        n.abstracts.push(AbstractNum { id: aid, levels: levels_for(ListKind::Numbered), ..Default::default() });
        for id in 1..=10_000 {
            n.nums.push(Num { id, abstract_id: aid, ..Default::default() });
        }
        let caches = n.change_originals();
        assert!(caches.is_empty(), "identical definitions collide and are treated as unresolved");
    }

    /// Unique list definitions are preserved even when surrounded by many identical lists.
    #[test]
    fn change_originals_preserves_unique_cache_among_many_identical_definitions() {
        let mut n = Numbering::default();
        let bullet = n.add_list(ListKind::Bullet);
        let aid = 2;
        n.abstracts.push(AbstractNum { id: aid, levels: levels_for(ListKind::Numbered), ..Default::default() });
        for id in 10..=1010 {
            n.nums.push(Num { id, abstract_id: aid, ..Default::default() });
        }
        let caches = n.change_originals();
        assert_eq!(caches.get("%1:1:23:•"), Some(&NumRef { num: bullet, level: 0 }));
        assert_eq!(caches.get("%1:1:0:."), None, "colliding numbered caches are unresolved");
    }

    /// When the candidate budget is exhausted, the scan fails closed so incomplete collision
    /// checks do not return false-positive unique mappings.
    #[test]
    fn change_originals_fails_closed_when_candidate_budget_exhausted() {
        let mut n = Numbering::default();
        let bullet1 = n.add_list(ListKind::Bullet);
        let aid = 2;
        n.abstracts.push(AbstractNum { id: aid, levels: levels_for(ListKind::Numbered), ..Default::default() });
        // Add 1,200 numbered lists (1,200 * 9 = 10,800 candidates > MAX_ORIGINAL_CANDIDATES).
        for id in 10..=1210 {
            n.nums.push(Num { id, abstract_id: aid, ..Default::default() });
        }
        // Place a second bullet list at the end (beyond the 10,000 candidate budget).
        let bullet2 = n.add_list(ListKind::Bullet);
        let caches = n.change_originals();
        assert!(caches.is_empty(), "incomplete candidate scan fails closed");
        assert_ne!(bullet1, bullet2);
    }

    /// Definitions differing only by whitespace normalize to the same cache key and collide.
    #[test]
    fn change_originals_normalizes_whitespace_to_detect_collisions() {
        let mut n = Numbering::default();
        let aid1 = 1;
        let aid2 = 2;
        n.abstracts.push(AbstractNum { id: aid1, levels: vec![Level { text: "%1.".into(), start: 1, ..Default::default() }], ..Default::default() });
        n.abstracts.push(AbstractNum {
            id: aid2,
            levels: vec![Level { text: "%1.  ".into(), start: 1, ..Default::default() }],
            ..Default::default()
        });
        n.nums.push(Num { id: 1, abstract_id: aid1, ..Default::default() });
        n.nums.push(Num { id: 2, abstract_id: aid2, ..Default::default() });
        let caches = n.change_originals();
        assert_eq!(caches.get("%1:1:0:."), None, "whitespace difference normalizes and collides");
    }

    /// A cache longer than the DOCX reader used to keep is still written in one piece; one longer
    /// than the shared limit is dropped instead of truncated.
    #[test]
    fn change_original_keeps_the_writer_and_reader_limits_aligned() {
        let mut n = Numbering::default();
        let list = n.add_list(ListKind::Numbered);
        if let Some(num) = n.nums.iter_mut().find(|x| x.id == list) {
            num.level_overrides = vec![(0, Level { text: "%1".repeat(32), start: 100, ..Level::default() })];
        }
        let cache = n.change_original(list, 0).expect("cache within the limit");
        assert!(cache.len() > 256, "the old reader cap would truncate this cache: {}", cache.len());
        assert!(cache.len() <= MAX_CHANGE_ORIGINAL);

        if let Some(num) = n.nums.iter_mut().find(|x| x.id == list) {
            num.level_overrides = vec![(0, Level { text: "x".repeat(MAX_CHANGE_ORIGINAL + 1), ..Level::default() })];
        }
        assert_eq!(n.change_original(list, 0), None, "an oversized cache is dropped, not truncated");
    }

    /// Duplicate `abstractNumId` and `numId` entries follow first-match semantics across
    /// `change_original`, `ChangeOriginalIndex`, and `change_originals`.
    #[test]
    fn change_originals_uses_first_match_for_duplicate_ids() {
        let mut n = Numbering::default();
        // First abstract 10 is Decimal "%1."; shadowed duplicate 10 is Bullet "•".
        n.abstracts.push(AbstractNum { id: 10, levels: vec![Level { text: "%1.".into(), ..Level::default() }], ..Default::default() });
        n.abstracts.push(AbstractNum {
            id: 10,
            levels: vec![Level { format: NumFormat::Bullet, text: "•".into(), ..Level::default() }],
            ..Default::default()
        });
        n.abstracts.push(AbstractNum {
            id: 20,
            levels: vec![Level { format: NumFormat::UpperRoman, text: "%1)".into(), ..Level::default() }],
            ..Default::default()
        });
        // First num 1 points to abstract 10; shadowed duplicate num 1 points to abstract 20.
        n.nums.push(Num { id: 1, abstract_id: 10, ..Default::default() });
        n.nums.push(Num { id: 1, abstract_id: 20, ..Default::default() });

        let idx = ChangeOriginalIndex::new(&n);
        assert_eq!(n.change_original(1, 0).as_deref(), Some("%1:1:0:."));
        assert_eq!(idx.get(1, 0).as_deref(), Some("%1:1:0:."));

        let caches = n.change_originals();
        assert_eq!(caches.get("%1:1:0:."), Some(&NumRef { num: 1, level: 0 }));
        assert_eq!(caches.get("%1:1:23:•"), None, "shadowed duplicate abstract must not override first match");
        assert_eq!(caches.get("%1:1:1:)"), None, "shadowed duplicate num must not enter cache");
    }

    #[test]
    fn spelled_out_list_numbers_stop_after_999999() {
        for (format, legal, text, below, above) in [
            (NumFormat::CardinalText, false, "%1", "Nine Hundred Ninety-Nine Thousand Nine Hundred Ninety-Nine", ""),
            (NumFormat::OrdinalText, false, "%1", "Nine Hundred Ninety-Nine Thousand Nine Hundred Ninety-Ninth", ""),
            (NumFormat::Decimal, false, "%1", "999999", "1000000"),
            (NumFormat::CardinalText, true, "%1", "999999", "1000000"),
            (NumFormat::OrdinalText, false, "[%1]", "[Nine Hundred Ninety-Nine Thousand Nine Hundred Ninety-Ninth]", "[]"),
        ] {
            let mut numbering = Numbering::default();
            let list = numbering.add_list(ListKind::Numbered);
            let level = &mut numbering.abstracts[0].levels[0];
            *level = Level { format, legal, text: text.into(), start: 999_999, ..Level::default() };
            let mut counters = Counters::default();

            assert_eq!(counters.next_label(&numbering, list, 0).unwrap().0, below, "{format:?}");
            assert_eq!(counters.next_label(&numbering, list, 0).unwrap().0, above, "{format:?}");
            assert_eq!(counters.current_label(&numbering, list, 0).as_deref(), Some(above));
            assert_eq!(counters.values(&numbering, list).unwrap()[0], 1_000_000);
        }
    }

    /// Read-only counter APIs retain the renderer's bounds and never advance a list.
    #[test]
    fn reference_labels_are_bounded_and_do_not_advance_counters() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        if let Some(num) = n.nums.iter_mut().find(|x| x.id == id) {
            num.level_overrides = vec![(0, Level { text: "%1".repeat(30_000), ..Level::default() })];
        }
        let mut c = Counters::default();
        let label = c.next_label(&n, id, 0).unwrap().0;
        let before = c.values(&n, id);
        assert_eq!(c.current_label(&n, id, 0).as_deref(), Some(label.as_str()));
        assert_eq!(c.values(&n, id), before);
        assert!(label.len() <= 512);
        assert_eq!(template_levels(&"%1%9".repeat(30_000)), [0, 8]);
        assert!(c.started(&n, id).unwrap()[0]);
    }

    #[test]
    fn last_ancestor_label_keeps_the_instance_that_rendered_it() {
        let mut numbering = Numbering::default();
        let first = numbering.add_list(ListKind::Numbered);
        numbering.abstracts[0].levels[0].text = "Clause %1.".into();
        let mut second = numbering.num(first).unwrap().clone();
        second.id = first + 1;
        second.level_overrides = vec![
            (0, Level { text: "Part %1.%2.".into(), ..Level::default() }),
            (1, Level { format: NumFormat::LowerLetter, text: "(%2)".into(), ..Level::default() }),
        ];
        let second_id = second.id;
        numbering.nums.push(second);
        let mut counters = Counters::default();
        assert_eq!(counters.next_label(&numbering, first, 0).unwrap().0, "Clause 1.");
        assert_eq!(counters.next_label(&numbering, second_id, 1).unwrap().0, "(a)");
        assert_eq!(counters.current_label(&numbering, second_id, 0).as_deref(), Some("Clause 1."));
        assert_eq!(counters.current_template_levels(&numbering, second_id, 0), vec![0]);
        assert_eq!(counters.started(&numbering, second_id).unwrap()[..2], [true, true]);
    }

    /// #7381: a level a list defines itself (Word's lvlOverride/lvl) counts on with its abstract
    /// list, from the abstract list's start; its own start counts with a start override, which
    /// restarts the level there (measured in Word for Windows: 5. F. G. 8. I. and 5. C. D. 5. F.).
    #[test]
    fn a_level_a_list_defines_itself_counts_on_with_its_abstract_list() {
        for (overrides, want) in [(vec![], ["5.", "F.", "G.", "8.", "I."]), (vec![(0, 3)], ["5.", "C.", "D.", "5.", "F."])] {
            let mut n = Numbering::default();
            let first = n.add_list(ListKind::Numbered);
            let abs = n.num(first).unwrap().abstract_id;
            n.abstracts.iter_mut().find(|a| a.id == abs).unwrap().levels[0].start = 5;
            let letters = Level { format: NumFormat::UpperLetter, text: "%1.".into(), start: 3, ..Level::default() };
            let second = n.free_num_id().unwrap();
            n.nums.push(Num { id: second, abstract_id: abs, start_overrides: overrides.clone(), level_overrides: vec![(0, letters)] });
            let labels = |order: &[u32]| {
                let mut c = Counters::default();
                order.iter().map(|id| c.next_label(&n, *id, 0).unwrap().0).collect::<Vec<String>>()
            };
            assert_eq!(labels(&[first, second, second, first, second]), want, "{overrides:?}");
            if overrides.is_empty() {
                // Used first, it starts at the abstract list's 5, not its own 3: E. F. 7. H.
                assert_eq!(labels(&[second, second, first, second]), ["E.", "F.", "7.", "H."]);
            }
        }
    }

    /// A level 2 that list 2 defines itself (upper letters from 3, the abstract list's from 5)
    /// starts at the abstract list's start until a level 1 restarts it, and then at the start the
    /// restarting paragraph's list gives it: its start override, every time, or its own
    /// definition's start (measured in Word for Windows, #7381).
    #[test]
    fn a_restarted_level_starts_where_the_restarting_list_says() {
        let lvl = |format, text: &str, start| Level { format, text: text.into(), start, ..Level::default() };
        let case = |overrides: Vec<(u8, u32)>, own: Option<Level>, items: &[(u32, u8)]| {
            let mut n = Numbering::default();
            let plain = n.try_add_levels(None, vec![lvl(NumFormat::Decimal, "%1.", 1), lvl(NumFormat::UpperLetter, "%2)", 5)]).unwrap();
            let abs = n.num(plain).unwrap().abstract_id;
            let id = n.free_num_id().unwrap();
            n.nums.push(Num { id, abstract_id: abs, start_overrides: overrides, level_overrides: own.into_iter().map(|l| (1, l)).collect() });
            let mut c = Counters::default();
            items.iter().map(|&(list, level)| c.next_label(&n, if list == 1 { plain } else { id }, level).unwrap().0).collect::<Vec<String>>()
        };
        let own = || Some(lvl(NumFormat::UpperLetter, "%2)", 3));
        let nested = [(2, 0), (2, 1), (2, 1), (2, 0), (2, 1)];
        assert_eq!(case(vec![], own(), &nested), ["1.", "C)", "D)", "2.", "C)"]);
        assert_eq!(case(vec![(1, 3)], own(), &nested), ["1.", "C)", "D)", "2.", "C)"]);
        assert_eq!(case(vec![(1, 7)], None, &nested), ["1.", "G)", "H)", "2.", "G)"], "the override again at each restart");
        assert_eq!(case(vec![], own(), &[(2, 1), (2, 1), (2, 0), (2, 1)]), ["E)", "F)", "2.", "C)"], "not restarted yet");
        assert_eq!(case(vec![], own(), &[(1, 0), (2, 1), (2, 1), (1, 0), (2, 1)]), ["1.", "E)", "F)", "2.", "E)"], "restarted by the plain list");
        assert_eq!(case(vec![], own(), &[(2, 0), (1, 1), (2, 1), (2, 0), (1, 1)]), ["1.", "C)", "D)", "2.", "C)"], "restarted by list 2");
    }

    #[test]
    fn a_huge_level_text_gives_a_bounded_label() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        let huge = Level { format: NumFormat::UpperRoman, text: "%1".repeat(30_000), start: u32::MAX, ..Level::default() };
        if let Some(num) = n.nums.iter_mut().find(|x| x.id == id) {
            // The level's own start counts with a start override (as Word's lvlOverride reads).
            num.level_overrides = vec![(0, huge)];
            num.start_overrides = vec![(0, u32::MAX)];
        }
        let mut c = Counters::default();
        let label = c.next_label(&n, id, 0).unwrap().0;
        assert!(label.len() <= 512, "label is {} bytes", label.len());
        assert!(label.starts_with("MMMM"));
    }

    #[test]
    fn a_list_s_own_level_definitions_win() {
        // A specification's article numbers: level 1 counts parts with no label of its own, level 2
        // shows "part.article" with a zero-padded article (Word's lvlOverride/lvl).
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        let lvl = |format, text: &str| Level { format, text: text.into(), ..Level::default() };
        if let Some(num) = n.nums.iter_mut().find(|x| x.id == id) {
            num.level_overrides = vec![(1, lvl(NumFormat::Decimal, "")), (2, lvl(NumFormat::DecimalZero, "%2.%3"))];
        }
        let mut c = Counters::default();
        assert_eq!(c.next_label(&n, id, 1).unwrap().0, "");
        assert_eq!(c.next_label(&n, id, 2).unwrap().0, "1.01");
        assert_eq!(c.next_label(&n, id, 2).unwrap().0, "1.02");
        assert_eq!(c.next_label(&n, id, 1).unwrap().0, "");
        assert_eq!(c.next_label(&n, id, 2).unwrap().0, "2.01");
        // Levels it doesn't define still come from the abstract list; level 0 took its first number
        // with the first level-1 item, so this is its second.
        assert_eq!(c.next_label(&n, id, 0).unwrap().0, "2.");
        assert_eq!(n.level(id, 2).map(|l| l.format), Some(NumFormat::DecimalZero));
    }

    #[test]
    fn a_none_level_shows_its_text_and_still_counts() {
        // As Word shows them (#4985): a "none" level's literal text is its label, its own number
        // reads as nothing (also in legal numbering), and it restarts the levels below it.
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        let lvl = |format, text: &str| Level { format, text: text.into(), ..Level::default() };
        let legal = Level { legal: true, ..lvl(NumFormat::Decimal, "%2.%3") };
        if let Some(num) = n.nums.iter_mut().find(|x| x.id == id) {
            num.level_overrides = vec![(0, lvl(NumFormat::None, "RESPONSE:")), (1, lvl(NumFormat::None, "[%2]")), (2, legal)];
        }
        assert!(n.shows_label(id, 0));
        let mut c = Counters::default();
        assert_eq!(c.next_label(&n, id, 0).unwrap().0, "RESPONSE:");
        assert_eq!(c.next_label(&n, id, 1).unwrap().0, "[]");
        assert_eq!(c.next_label(&n, id, 2).unwrap().0, ".1");
        assert_eq!(c.next_label(&n, id, 2).unwrap().0, ".2");
        assert_eq!(c.next_label(&n, id, 1).unwrap().0, "[]");
        assert_eq!(c.next_label(&n, id, 2).unwrap().0, ".1");
    }

    #[test]
    fn a_start_override_restarts_only_its_own_level_of_a_shared_list() {
        // One abstract list numbers the headings through two nums: one for levels 1-4, and one
        // restarting every level (startOverride 1 on 0..8) for levels 5-9, first used deep in
        // chapter 2. Chapter 3 is still chapter 3, and the deep heading counts from 1.
        let mut n = Numbering::default();
        let chapters = n.add_list(ListKind::Legal);
        let abs = n.abstract_of(chapters).map(|a| a.id).unwrap();
        let deep = chapters + 1;
        n.nums.push(Num { id: deep, abstract_id: abs, start_overrides: (0..9).map(|l| (l, 1)).collect(), ..Num::default() });
        let mut c = Counters::default();
        let mut l = |num, lv| c.next_label(&n, num, lv).unwrap().0;
        assert_eq!(l(chapters, 0), "1.");
        assert_eq!(l(chapters, 0), "2.");
        assert_eq!(l(chapters, 1), "2.1.");
        assert_eq!(l(chapters, 2), "2.1.1.");
        assert_eq!(l(chapters, 3), "2.1.1.1.");
        assert_eq!(l(deep, 4), "2.1.1.1.1.", "the deep num restarts only level 5");
        assert_eq!(l(deep, 4), "2.1.1.1.2.");
        assert_eq!(l(chapters, 0), "3.", "and not the chapter count");
        assert_eq!(l(chapters, 1), "3.1.");
    }

    #[test]
    fn levels_restart_only_after_their_restart_level() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Legal);
        if let Some(a) = n.abstracts.first_mut() {
            // Level 3 restarts only after level 1; level 2 never restarts.
            a.levels[2].restart_after = Some(1);
            a.levels[2].text = "(%3)".into();
            a.levels[1].restart = false;
        }
        let mut c = Counters::default();
        let mut l = |lv| c.next_label(&n, id, lv).unwrap().0;
        assert_eq!(l(0), "1.");
        assert_eq!(l(1), "1.1.");
        assert_eq!(l(2), "(1)");
        assert_eq!(l(1), "1.2.");
        assert_eq!(l(2), "(2)", "level 2 doesn't restart level 3");
        assert_eq!(l(0), "2.");
        assert_eq!(l(1), "2.3.", "level 2 never restarts");
        assert_eq!(l(2), "(1)", "level 1 restarts level 3");
    }

    #[test]
    fn a_deeper_item_first_counts_the_levels_above_it() {
        // Measured in Word: a level above that hasn't counted yet takes its first number at the
        // first deeper item, whether or not that item's text shows it.
        let labels_with = |starts: [u32; 3], texts: [&str; 3], overrides: &[(u8, u32)], seq: &[u8]| {
            let mut n = Numbering::default();
            let id = n.add_list(ListKind::Legal);
            if let Some(a) = n.abstracts.first_mut() {
                for (l, (s, t)) in a.levels.iter_mut().zip(starts.into_iter().zip(texts)) {
                    l.start = s;
                    l.text = t.into();
                }
            }
            if let Some(num) = n.nums.iter_mut().find(|x| x.id == id) {
                num.start_overrides = overrides.to_vec();
            }
            let mut c = Counters::default();
            seq.iter().map(|lv| c.next_label(&n, id, *lv).unwrap().0).collect::<Vec<_>>()
        };
        let labels = |starts: [u32; 3], texts: [&str; 3], seq: &[u8]| labels_with(starts, texts, &[], seq);
        let std = ["%1.", "%1.%2.", "%1.%2.%3."];
        assert_eq!(labels([1, 1, 1], std, &[1, 1, 0, 0]), ["1.1.", "1.2.", "2.", "3."]);
        assert_eq!(labels([10, 1, 1], std, &[1, 1, 1, 1, 0, 0]), ["10.1.", "10.2.", "10.3.", "10.4.", "11.", "12."]);
        assert_eq!(labels([1, 1, 1], ["%1.", "(%2)", "%1.%2.%3."], &[1, 1, 0, 0]), ["(1)", "(2)", "2.", "3."]);
        assert_eq!(labels([1, 1, 1], std, &[2, 1, 0, 1]), ["1.1.1.", "1.2.", "2.", "2.1."]);
        assert_eq!(labels([1, 1, 1], ["%1.", "%1.%2.", "(%3)"], &[2, 1, 0]), ["(1)", "1.2.", "2."]);
        assert_eq!(labels([1, 1, 1], std, &[0, 2, 1, 0]), ["1.", "1.1.1.", "1.2.", "2."]);
        // The num's own start for the level above counts in its place, as the level's start does.
        assert_eq!(labels_with([1, 1, 1], std, &[(0, 10)], &[1, 1, 0]), ["10.1.", "10.2.", "11."]);
        assert_eq!(labels_with([1, 1, 1], std, &[(0, 5)], &[1, 0, 1]), ["5.1.", "6.", "6.1."]);
        // A level-1 item after the first deeper ones restarts level 2 below it, as usual.
        assert_eq!(labels([1, 1, 1], std, &[1, 1, 0, 1, 1, 0, 2]), ["1.1.", "1.2.", "2.", "2.1.", "2.2.", "3.", "3.1.1."]);
    }

    #[test]
    fn a_level_starting_at_zero_counts_up() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        if let Some(a) = n.abstracts.first_mut() {
            a.levels[0].start = 0;
        }
        let mut c = Counters::default();
        let labels: Vec<String> = (0..4).map(|_| c.next_label(&n, id, 0).unwrap().0).collect();
        assert_eq!(labels, ["0.", "1.", "2.", "3."]);
    }

    #[test]
    fn a_start_override_of_one_or_zero_is_honoured() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        if let Some(a) = n.abstracts.first_mut() {
            a.levels[0].start = 5;
        }
        if let Some(num) = n.nums.iter_mut().find(|x| x.id == id) {
            num.start_overrides = vec![(0, 1)];
        }
        let mut c = Counters::default();
        let labels: Vec<String> = (0..2).map(|_| c.next_label(&n, id, 0).unwrap().0).collect();
        assert_eq!(labels, ["1.", "2."]);

        if let Some(num) = n.nums.iter_mut().find(|x| x.id == id) {
            num.start_overrides = vec![(0, 0)];
        }
        let mut c = Counters::default();
        let labels: Vec<String> = (0..3).map(|_| c.next_label(&n, id, 0).unwrap().0).collect();
        assert_eq!(labels, ["0.", "1.", "2."]);
    }

    #[test]
    fn numbered_labels() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        let mut c = Counters::default();
        assert_eq!(c.next_label(&n, id, 0).unwrap().0, "1.");
        assert_eq!(c.next_label(&n, id, 0).unwrap().0, "2.");
        assert_eq!(c.next_label(&n, id, 1).unwrap().0, "a.");
        assert_eq!(c.next_label(&n, id, 1).unwrap().0, "b.");
        assert_eq!(c.next_label(&n, id, 0).unwrap().0, "3.");
        assert_eq!(c.next_label(&n, id, 1).unwrap().0, "a.");
        assert!(c.next_label(&n, 999, 0).is_none());
    }

    #[test]
    fn east_asian_labels_and_legal_numbering() {
        // A Chinese outline: 第一章, then "一、" items, and a legal level showing 1.1.
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        if let Some(a) = n.abstracts.first_mut() {
            a.levels[0] = Level { format: NumFormat::ChineseCounting, text: "第%1章".into(), ..Level::default() };
            a.levels[1] = Level { format: NumFormat::ChineseCounting, text: "%2、".into(), ..Level::default() };
            a.levels[2] = Level { format: NumFormat::ChineseCounting, text: "%1.%2.%3".into(), legal: true, ..Level::default() };
            a.levels[3] = Level { format: NumFormat::ChineseCounting, text: "（%4）".into(), ..Level::default() };
        }
        let mut c = Counters::default();
        let mut l = |lv| c.next_label(&n, id, lv).unwrap().0;
        assert_eq!(l(0), "第一章");
        assert_eq!(l(1), "一、");
        assert_eq!(l(1), "二、");
        assert_eq!(l(1), "三、");
        assert_eq!(l(2), "1.3.1", "legal numbering is decimal on every level");
        assert_eq!(l(3), "（一）");
        for _ in 0..9 {
            l(3);
        }
        assert_eq!(l(3), "（十一）");
        assert_eq!(l(0), "第二章");
    }

    #[test]
    fn legal_labels() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Legal);
        let mut c = Counters::default();
        assert_eq!(c.next_label(&n, id, 0).unwrap().0, "1.");
        assert_eq!(c.next_label(&n, id, 1).unwrap().0, "1.1.");
        assert_eq!(c.next_label(&n, id, 2).unwrap().0, "1.1.1.");
        assert_eq!(c.next_label(&n, id, 1).unwrap().0, "1.2.");
    }

    #[test]
    fn restart_and_bullets() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        let mut c = Counters::default();
        c.next_label(&n, id, 0);
        c.next_label(&n, id, 0);
        let r = n.restart(id).unwrap();
        assert_eq!(c.next_label(&n, r, 0).unwrap().0, "1.");
        let b = n.add_list(ListKind::Bullet);
        assert_eq!(c.next_label(&n, b, 0).unwrap().0, "•");
        assert_eq!(n.find_kind(ListKind::Bullet), Some(b));
    }

    #[test]
    fn a_list_flagged_to_restart_after_a_section_break_starts_over_there() {
        let mut n = Numbering::default();
        let flagged = n.add_list(ListKind::Numbered);
        let abs = n.num(flagged).unwrap().abstract_id;
        n.abstracts.iter_mut().find(|a| a.id == abs).unwrap().restart_after_section_break = true;
        let mut other_levels = n.abstract_of(flagged).unwrap().levels.clone();
        other_levels[0].text = "(%1)".into();
        let other = n.try_add_levels(None, other_levels).unwrap();
        // The same list's other instance, with a start override it applies once.
        let overridden = n.free_num_id().unwrap();
        n.nums.push(Num { id: overridden, abstract_id: abs, start_overrides: vec![(0, 5)], ..Default::default() });
        let mut c = Counters::default();
        let next = |c: &mut Counters, num, level| c.next_label(&n, num, level).unwrap().0;
        assert_eq!([next(&mut c, flagged, 0), next(&mut c, flagged, 0), next(&mut c, other, 0)], ["1.", "2.", "(1)"]);
        next(&mut c, flagged, 1);
        c.section_break(&n);
        // Every level of the flagged list starts over; the other list goes on.
        assert_eq!(c.values(&n, flagged), Some([0; 9]));
        assert_eq!(next(&mut c, other, 0), "(2)");
        next(&mut c, flagged, 1);
        assert_eq!(c.values(&n, flagged).unwrap()[..2], [1, 1], "the level above counts its first number");
        assert_eq!(next(&mut c, flagged, 0), "2.");
        // An override already used isn't applied again after a break.
        assert_eq!(next(&mut c, overridden, 0), "5.");
        c.section_break(&n);
        assert_eq!(next(&mut c, overridden, 0), "1.");
    }

    #[test]
    fn restart_keeps_the_list_s_own_level_definitions() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        let own = Level { format: NumFormat::UpperRoman, text: "Part %1".into(), indent: 90.0, hanging: 40.0, start: 5, ..Level::default() };
        if let Some(num) = n.nums.iter_mut().find(|x| x.id == id) {
            num.level_overrides.push((0, own.clone()));
        }
        let r = n.restart(id).unwrap();
        assert_eq!(n.num(r).unwrap().level_overrides, vec![(0, own.clone())]);
        assert_eq!(n.level(r, 0), Some(&own));
        let mut c = Counters::default();
        assert_eq!(c.next_label(&n, r, 0).unwrap().0, "Part V");
    }

    #[test]
    fn start_zero_counters_increment_properly() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        if let Some(a) = n.abstracts.first_mut() {
            a.levels[0].start = 0;
            a.levels[0].text = "Item %1.".into();
        }
        let mut c = Counters::default();
        assert_eq!(c.next_label(&n, id, 0).unwrap().0, "Item 0.");
        assert_eq!(c.next_label(&n, id, 0).unwrap().0, "Item 1.");
        assert_eq!(c.next_label(&n, id, 0).unwrap().0, "Item 2.");
    }

    #[test]
    fn start_override_of_zero_starts_at_zero() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        if let Some(num) = n.nums.iter_mut().find(|x| x.id == id) {
            num.start_overrides = vec![(0, 0)];
        }
        let mut c = Counters::default();
        let labels: Vec<String> = (0..3).map(|_| c.next_label(&n, id, 0).unwrap().0).collect();
        assert_eq!(labels, ["0.", "1.", "2."]);
    }

    #[test]
    fn a_counted_zero_ancestor_replaces_the_unstarted_fallback() {
        let mut numbering = Numbering::default();
        let num = numbering.add_list(ListKind::Numbered);
        numbering.abstracts[0].levels[0].start = 7;
        numbering.abstracts[0].levels[1] = Level { text: "%1.%2.".into(), ..Default::default() };
        numbering.nums[0].start_overrides = vec![(0, 0)];
        let index = NumberingIndex::new(&numbering);
        let mut counters = Counters::default();

        assert_eq!(counters.counted_values_indexed(&index, num)[0], None);
        assert_eq!(counters.current_label(&numbering, num, 1).as_deref(), Some("7.1."));
        let (label, _) = counters.next_label_indexed(&index, num, 1).unwrap();
        assert_eq!(label, "0.1.");
        assert_eq!(counters.counted_values_indexed(&index, num)[0], Some(0));
    }

    #[test]
    fn placeholder_percent_zero_is_preserved_as_literal() {
        let mut n = Numbering::default();
        let id = n.add_list(ListKind::Numbered);
        if let Some(a) = n.abstracts.first_mut() {
            a.levels[0].text = "%0 %1.".into();
        }
        let mut c = Counters::default();
        assert_eq!(c.next_label(&n, id, 0).unwrap().0, "%0 1.");
        assert_eq!(template_levels("%0 %2. %9 %2"), [1, 8]);
    }

    #[test]
    fn definition_index_keeps_first_ids_overrides_and_missing_definitions() {
        let override_level = Level { start: 0, text: "own %1".into(), ..Default::default() };
        let n = Numbering {
            abstracts: vec![
                AbstractNum { id: 7, levels: levels_for(ListKind::Numbered), ..Default::default() },
                AbstractNum { id: 7, levels: levels_for(ListKind::Bullet), ..Default::default() },
                AbstractNum { id: 8, levels: Vec::new(), ..Default::default() },
            ],
            nums: vec![
                Num { id: 0, abstract_id: 7, ..Default::default() },
                Num { id: 1, abstract_id: 7, ..Default::default() },
                Num { id: 1, abstract_id: 8, ..Default::default() },
                Num { id: 2, abstract_id: 99, level_overrides: vec![(0, override_level.clone())], ..Default::default() },
                Num { id: 3, abstract_id: 8, level_overrides: vec![(0, override_level), (0, Level::default())], ..Default::default() },
            ],
        };
        let index = NumberingIndex::new(&n);
        for id in [0, 1, 2, 3, 7, 99, u32::MAX] {
            assert_eq!(index.num(id), n.num(id));
            assert_eq!(index.abstract_of(id), n.abstract_of(id));
            for level in [0, 1, 2, 8, 9, u8::MAX] {
                assert_eq!(index.level(id, level), n.level(id, level));
                assert_eq!(index.shows_label(id, level), n.shows_label(id, level));
            }
        }
        assert_eq!(index.level(3, 0).unwrap().start, 0);
        assert!(index.level(2, 0).is_some(), "a local override exists even without its abstract");
        assert!(!index.shows_label(2, 0), "counting still requires the abstract list");
    }

    #[test]
    fn indexed_counters_preserve_shared_state_starts_and_restarts() {
        let mut n = Numbering::default();
        let a = n.add_list(ListKind::Legal);
        let b = n.restart(a).unwrap();
        let bullet = n.add_list(ListKind::Bullet);
        let none = n.add_list(ListKind::Numbered);
        n.abstracts[0].levels[0].start = 0;
        n.abstracts[0].levels[1].restart_after = Some(1);
        n.abstracts[0].levels[2].restart = false;
        n.abstracts[0].levels[3].format = NumFormat::DecimalZero;
        n.nums[0].start_overrides = vec![(1, 5), (1, 99)];
        n.nums[1].start_overrides = vec![(0, 9), (2, 0)];
        n.nums[1].level_overrides = vec![
            (2, Level { format: NumFormat::UpperRoman, text: "%1.%2.%3.".into(), legal: true, ..Default::default() }),
            (2, Level { format: NumFormat::None, ..Default::default() }),
        ];
        let literal = &mut n.abstracts.last_mut().unwrap().levels[0];
        literal.format = NumFormat::None;
        literal.text = "RESPONSE: %1".into();
        literal.legal = true;
        let index = NumberingIndex::new(&n);
        let (mut linear, mut indexed) = (Counters::default(), Counters::default());
        let sequence = [(a, 2), (a, 0), (a, 1), (a, 2), (a, 1), (b, 2), (b, 0), (a, 2), (a, 3), (bullet, 0), (none, 0), (a, 255), (999, 0)];
        for (num, level) in sequence.into_iter().cycle().take(120) {
            assert_eq!(indexed.next_label_indexed(&index, num, level), linear.next_label(&n, num, level), "{num}/{level}");
            for id in [a, b, bullet, none, 999] {
                assert_eq!(indexed.values_indexed(&index, id), linear.values(&n, id));
            }
        }
        assert!(index.shows_label(none, 0));
        assert_eq!(indexed.next_label_indexed(&index, none, 0).unwrap().0, "RESPONSE: ");
        assert_eq!(indexed.next_label_indexed(&index, none, 0), linear.next_label(&n, none, 0));
        assert_eq!(indexed.current_label(&n, none, 0), None);
        assert_eq!(indexed.current_label(&n, a, 0), linear.current_label(&n, a, 0));
    }
}
