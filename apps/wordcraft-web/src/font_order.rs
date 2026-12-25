//! Order the bounded browser font candidate list before the app reads any font bytes, and limit what it loads.

use std::collections::BTreeSet;

use wordcraft_engine::cmd::font::font_key;
use wordcraft_fonts::UserFontError;

/// Most local font candidates inspected, including entries we skip.
const MAX_SYSTEM_FONTS_TRIED: u32 = 4000;

/// Try families requested by the document first. Preserve the browser order within each group
/// and keep every face, including distinct styles and entries without a family name.
pub(crate) fn prioritized_indices(count: u32, preferred: &BTreeSet<String>, mut family_at: impl FnMut(u32) -> Option<String>) -> Vec<u32> {
    let indices = 0..count.min(MAX_SYSTEM_FONTS_TRIED);
    if preferred.is_empty() {
        return indices.collect();
    }
    let (mut requested, remaining): (Vec<_>, Vec<_>) =
        indices.partition(|&i| family_at(i).is_some_and(|family| preferred.contains(&font_key(&family))));
    requested.extend(remaining);
    requested
}

/// Most local fonts one Load System Installed Fonts installs (a designer's machine has thousands).
const MAX_SYSTEM_FONTS: usize = 500;
/// Most font bytes one Load System Installed Fonts takes in (wasm memory is small).
const MAX_SYSTEM_FONT_BYTES: usize = 256 << 20;

/// What one Load System Installed Fonts has taken in so far.
#[derive(Default)]
pub(crate) struct FontBudget {
    pub fonts: usize,
    pub bytes: usize,
}

impl FontBudget {
    pub fn is_spent(&self) -> bool {
        self.fonts >= MAX_SYSTEM_FONTS || self.bytes >= MAX_SYSTEM_FONT_BYTES
    }

    pub fn has_room_for(&self, bytes: usize) -> bool {
        self.bytes.saturating_add(bytes) <= MAX_SYSTEM_FONT_BYTES
    }

    /// A font that is there already is let go of again, so it leaves the room to the fonts after it. Otherwise
    /// each load would spend its room on the fonts of the load before (#10441). A refused font still counts.
    pub fn record<T>(&mut self, bytes: usize, result: &Result<T, UserFontError>) {
        if matches!(result, Err(UserFontError::AlreadyAvailable(_))) {
            return;
        }
        self.fonts += usize::from(result.is_ok());
        self.bytes = self.bytes.saturating_add(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requested_web_font_families_keep_all_styles_before_other_families() {
        let preferred = [font_key("Requested Sans"), font_key("Requested Serif")].into_iter().collect();
        let families = [Some("Ordinary"), Some(" requested sans "), None, Some("Requested Serif"), Some("REQUESTED SANS"), Some("Last")];
        let ordered = prioritized_indices(families.len() as u32, &preferred, |i| families[i as usize].map(str::to_owned));
        assert_eq!(ordered, [1, 3, 4, 0, 2, 5]);
    }

    #[test]
    fn unmatched_web_font_candidates_keep_the_bounded_browser_order() {
        let preferred = [font_key("Requested")].into_iter().collect();
        let mut inspected = 0;
        let ordered = prioritized_indices(MAX_SYSTEM_FONTS_TRIED + 2, &preferred, |i| {
            inspected += 1;
            (i == MAX_SYSTEM_FONTS_TRIED).then(|| "Requested".to_owned())
        });
        assert_eq!(inspected, MAX_SYSTEM_FONTS_TRIED);
        assert_eq!(ordered, (0..MAX_SYSTEM_FONTS_TRIED).collect::<Vec<_>>());

        let mut looked_up = false;
        let ordered = prioritized_indices(3, &BTreeSet::new(), |_| {
            looked_up = true;
            None
        });
        assert_eq!(ordered, [0, 1, 2]);
        assert!(!looked_up);
    }

    /// Eight fonts of 40 MiB: six fit in one load.
    #[test]
    fn a_second_load_goes_on_after_the_fonts_of_the_first() {
        const SIZE: usize = 40 << 20;
        let mut installed = BTreeSet::new();
        let mut load = || {
            let mut budget = FontBudget::default();
            for font in 1..=8 {
                if budget.is_spent() || !budget.has_room_for(SIZE) {
                    continue;
                }
                let result = if installed.insert(font) { Ok(()) } else { Err(UserFontError::AlreadyAvailable(Vec::new())) };
                budget.record(SIZE, &result);
            }
            (budget.fonts, installed.len())
        };
        assert_eq!(load(), (6, 6));
        assert_eq!(load(), (2, 8));
        assert_eq!(load(), (0, 8));

        // A file that is no font is read for nothing, so it counts.
        let mut budget = FontBudget::default();
        budget.record::<()>(MAX_SYSTEM_FONT_BYTES, &Err(UserFontError::NotAFont));
        assert!(budget.is_spent());
    }
}
