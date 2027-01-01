//! A phonetic guide is one object in a paragraph, however long its visible base text.
//! Keep only the changed spans so ordinary text can be borrowed and offsets stay byte offsets.

use std::{borrow::Cow, ops::Range};
use wordcraft_doc::{InlineObject, Paragraph, para::OBJ};

struct Guide {
    marker: usize,
    base: Range<usize>,
}

/// Searchable text and the mapping back to indivisible phonetic guides.
pub struct GuideText<'a> {
    pub(in crate::cmd) text: Cow<'a, str>,
    guides: Vec<Guide>,
}

pub(super) fn bases(p: &Paragraph) -> impl Iterator<Item = (usize, &str)> {
    p.objects_with_offsets().take(p.objects.len()).filter_map(|(off, obj)| match obj {
        InlineObject::Ruby { base, .. } if !base.is_empty() => Some((off, base.as_str())),
        _ => None,
    })
}

impl<'a> GuideText<'a> {
    /// The paragraph as searched, including the base text but not the reading above it.
    pub fn paragraph(p: &'a Paragraph) -> Self {
        Self::new(&p.text, bases(p))
    }

    pub(in crate::cmd) fn new(raw: &'a str, bases: impl IntoIterator<Item = (usize, &'a str)>) -> Self {
        let mut text = String::new();
        let mut guides = Vec::new();
        let mut from = 0;
        for (marker, base) in bases {
            let Some(prefix) = raw.get(from..marker) else { continue };
            text.push_str(prefix);
            let start = text.len();
            text.push_str(base);
            guides.push(Guide { marker, base: start..text.len() });
            from = marker + OBJ.len_utf8();
        }
        let text = if guides.is_empty() {
            Cow::Borrowed(raw)
        } else {
            text.push_str(raw.get(from..).unwrap_or(""));
            Cow::Owned(text)
        };
        Self { text, guides }
    }

    /// The visible base text for a range in the original paragraph.
    pub fn slice(&self, range: Range<usize>) -> &str {
        self.text.get(self.displayed(range.start)..self.displayed(range.end)).unwrap_or("")
    }

    /// Convert a paragraph byte boundary to a boundary in the search text.
    pub(super) fn displayed(&self, raw: usize) -> usize {
        let n = self.guides.partition_point(|g| g.marker < raw);
        self.guides[..n].last().map_or(raw, |g| g.base.end.saturating_add(raw.saturating_sub(g.marker + OBJ.len_utf8())))
    }

    /// Round a hit outwards to whole objects. The flag says whether it includes any guide,
    /// even when both ends of the match lie in ordinary text.
    pub(in crate::cmd) fn source(&self, range: Range<usize>) -> (Range<usize>, bool) {
        let first = self.guides.partition_point(|g| g.base.end <= range.start);
        let last = self.guides.partition_point(|g| g.base.start < range.end);
        let after = |n: usize, x: usize| self.guides[..n].last().map_or(x, |g| g.marker + OBJ.len_utf8() + x.saturating_sub(g.base.end));
        let start = match self.guides.get(first) {
            Some(g) if range.start >= g.base.start => g.marker,
            _ => after(first, range.start),
        };
        (start..after(last, range.end), first < last)
    }
}
