//! Order the bounded browser font candidate list before the app reads any font bytes.

use std::collections::BTreeSet;

use wordcraft_engine::cmd::font::font_key;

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
}
