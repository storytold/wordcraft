//! The fonts the laid-out text asks for that aren't installed, with the faces drawn instead
//! ([`DocLayout::substituted_fonts`]), read from what each paragraph recorded as it was shaped
//! ([`ParaLayout::substituted`](crate::ParaLayout::substituted)).

use std::collections::HashSet;

use wordcraft_fonts::{FaceRef, word::CORE_METRIC_FONTS};

use crate::{DocLayout, Page, Placed};

/// Most (font, face) pairs [`DocLayout::substituted_fonts`] returns: a hostile file naming a
/// new font in every paragraph can't make the list (and the status bar reading it) unbounded.
pub const MAX_SUBSTITUTED: usize = 1024;

/// At most one primary substitute per canonical core family in a drawing cluster.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MetricNotices([Option<FaceRef>; CORE_METRIC_FONTS.len()]);

impl MetricNotices {
    pub(crate) fn add(&mut self, notice: Option<(&'static str, FaceRef)>) {
        if let Some((family, face)) = notice
            && let Some(i) = CORE_METRIC_FONTS.iter().position(|&core| core == family)
            && self.0[i].is_none()
        {
            self.0[i] = Some(face);
        }
    }

    pub(crate) fn merge(&mut self, other: Self) {
        for (ours, theirs) in self.0.iter_mut().zip(other.0) {
            *ours = ours.or(theirs);
        }
    }

    fn entries(self) -> impl Iterator<Item = (&'static str, FaceRef)> {
        CORE_METRIC_FONTS.into_iter().zip(self.0).filter_map(|(core, face)| Some((core, face?)))
    }
}

/// Sparse per-paragraph table: ordinary clusters keep a zero index, and clusters that use the
/// same core substitutes share one set. Discovery is independent of both general report limits.
#[derive(Default)]
pub(crate) struct MetricNoticeIndex {
    pub(crate) sets: Vec<MetricNotices>,
    by_faces: std::collections::HashMap<[Option<u32>; CORE_METRIC_FONTS.len()], u32>,
}

impl MetricNoticeIndex {
    pub(crate) fn insert(&mut self, notices: MetricNotices) -> u32 {
        let key = notices.0.map(|face| face.map(|f| f.id()));
        if key.iter().all(Option::is_none) {
            return 0;
        }
        *self.by_faces.entry(key).or_insert_with(|| {
            self.sets.push(notices);
            u32::try_from(self.sets.len()).unwrap_or(0)
        })
    }
}

pub(crate) fn metric_notices_at(sets: &[MetricNotices], index: u32) -> MetricNotices {
    index.checked_sub(1).and_then(|i| sets.get(i as usize)).copied().unwrap_or_default()
}

impl DocLayout {
    /// Non-metric core substitutes actually used by the supplied page pieces.
    pub fn metric_font_notices_on(pages: &[Page]) -> Vec<(&'static str, FaceRef)> {
        let mut notices = MetricNotices::default();
        for page in pages {
            for items in [&page.items, &page.header, &page.footer] {
                walk_metric_notices(items, &mut notices);
            }
        }
        let mut pairs: Vec<_> = notices.entries().collect();
        pairs.sort_by_key(|&(core, _)| core);
        pairs
    }

    /// The fonts the laid-out text asks for that aren't installed, each with the faces it was
    /// drawn in instead (`ParaLayout::substituted`), over every page's body, header, footer,
    /// notes, text boxes and table cells: the text this view shows (Web, Draft and Read views lay
    /// out no headers or footers). Chart and SmartArt labels, drawn apart from paragraphs, aren't
    /// included. Each (font, face) pair once, in the order first met, at most [`MAX_SUBSTITUTED`].
    pub fn substituted_fonts(&self) -> Vec<(String, FaceRef)> {
        Self::substituted_fonts_on(&self.pages)
    }

    /// As [Self::substituted_fonts], for the selected output pages.
    pub fn substituted_fonts_on(pages: &[Page]) -> Vec<(String, FaceRef)> {
        let mut w = Walk { pairs: HashSet::new(), out: Vec::new() };
        for p in pages {
            for items in [&p.items, &p.header, &p.footer] {
                w.walk(items);
            }
        }
        w.out
    }
}

fn walk_metric_notices(items: &[Placed], notices: &mut MetricNotices) {
    for item in items {
        match item {
            Placed::Lines { para, l0, l1, .. } if !para.metric_notices.is_empty() => {
                for (offset, line) in para.lines.get(*l0..*l1).into_iter().flatten().enumerate() {
                    if *l0 + offset == para.label_line()
                        && let Some(label) = &para.label
                    {
                        notices.merge(metric_notices_at(&para.metric_notices, label.metric_notice));
                    }
                    for cluster in para.clusters.get(line.c0..line.c1).into_iter().flatten() {
                        notices.merge(metric_notices_at(&para.metric_notices, cluster.metric_notice));
                    }
                }
            }
            Placed::Clip { items, .. } => walk_metric_notices(items, notices),
            _ => {}
        }
    }
}

struct Walk<'a> {
    /// (font, face id) pairs already in `out`.
    pairs: HashSet<(&'a str, u32)>,
    out: Vec<(String, FaceRef)>,
}

impl<'a> Walk<'a> {
    fn walk(&mut self, items: &'a [Placed]) {
        for it in items {
            match it {
                Placed::Lines { para, l0, l1, .. } if !para.substituted.is_empty() => {
                    for (offset, line) in para.lines.get(*l0..*l1).into_iter().flatten().enumerate() {
                        let mut mask = 0u64;
                        if *l0 + offset == para.label_line()
                            && let Some(label) = &para.label
                        {
                            mask |= label.substituted_mask;
                        }
                        for cluster in para.clusters.get(line.c0..line.c1).into_iter().flatten() {
                            mask |= cluster.substituted_mask;
                        }
                        if mask == 0 {
                            continue;
                        }
                        for (i, (font, face)) in para.substituted.iter().enumerate() {
                            if i < 64
                                && (mask & (1u64 << i)) != 0
                                && self.out.len() < MAX_SUBSTITUTED
                                && self.pairs.insert((font.as_str(), face.id()))
                            {
                                self.out.push((font.clone(), *face));
                            }
                        }
                    }
                }
                Placed::Clip { items, .. } => self.walk(items),
                _ => {}
            }
        }
    }
}
