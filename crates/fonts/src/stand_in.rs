//! The room Word's fonts take, for the ones no installed font was made to measure like.
//!
//! A missing font is drawn in another ([`crate::word::resolve`]). Most of the usual ones have a
//! metric twin and keep their lines; for the others, the substitute is narrower or wider and its
//! line taller or shorter, so paragraphs wrap and pages break elsewhere. Here is what each takes:
//! layout sets the substitute's characters closer or wider to fill the same room on average, and
//! gives the line the missing font's height.
//!
//! The figures are measurements, not font data. Widths: the median width each letter has in the
//! `/Widths` that public PDF files (the NapierOne collection) record for these fonts, weighted by how
//! often it comes in English text. Lines: the `/Ascent` and `/Descent` beside them; those of Tahoma,
//! Trebuchet MS, Verdana and Open Sans are as published in `@capsizecss/metrics` 4.5.0 (MIT).
//! Fonts found in few files are left out.
use crate::word::{Resolved, charset_base_family, metric_compatible, resolve_in};
use crate::{FontDb, FontFace};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock, PoisonError};

/// A font's average advances (regular, bold, italic, bold italic; 0 when not measured) and line
/// (ascent with its gap, descent), in thousandths of an em.
struct Room {
    family: &'static str,
    advance: [u16; 4],
    line: (u16, u16),
}

const fn room(family: &'static str, advance: [u16; 4], line: (u16, u16)) -> Room {
    Room { family, advance, line }
}

const ROOMS: &[Room] = &[
    room("arial narrow", [361, 390, 361, 390], (936, 212)),
    room("arial rounded mt bold", [489, 489, 489, 489], (946, 211)),
    room("cambria", [425, 456, 412, 446], (950, 222)),
    room("century gothic", [485, 484, 485, 484], (1006, 220)),
    room("garamond", [386, 420, 0, 0], (862, 263)),
    room("gill sans", [407, 466, 376, 0], (929, 230)),
    room("gill sans mt", [407, 466, 376, 0], (929, 230)),
    room("open sans", [466, 500, 439, 0], (1069, 293)),
    room("tahoma", [444, 504, 444, 504], (1000, 207)),
    room("trebuchet ms", [450, 471, 0, 0], (939, 222)),
    room("verdana", [508, 566, 508, 566], (1005, 210)),
];

/// How often each character comes in running English text, spaces included.
const TEXT: [(char, u16); 27] = [
    (' ', 230),
    ('e', 127),
    ('t', 91),
    ('a', 82),
    ('o', 75),
    ('i', 70),
    ('n', 67),
    ('s', 63),
    ('h', 61),
    ('r', 60),
    ('d', 43),
    ('l', 40),
    ('c', 28),
    ('u', 28),
    ('m', 24),
    ('w', 24),
    ('f', 22),
    ('g', 20),
    ('y', 20),
    ('p', 19),
    ('b', 15),
    ('v', 10),
    ('k', 8),
    ('j', 2),
    ('x', 2),
    ('q', 1),
    ('z', 1),
];

/// How a substitute is set to take the room of the missing font.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StandIn {
    /// Horizontal scale of the substitute's glyphs and advances.
    pub x_scale: f32,
    /// The missing font's (ascent, descent) in em.
    pub line: (f64, f64),
}

/// How `resolved`, standing in for the missing `family`, takes its room. `None` for an installed
/// font, for one whose measurements aren't known here, and when `resolved` was made to measure like
/// it. `looked_up` is the family `resolved` was found under: another installed font can be drawn for
/// a missing one.
pub fn stand_in(db: &FontDb, family: &str, looked_up: &str, resolved: &Resolved, (bold, italic): (bool, bool)) -> Option<StandIn> {
    let first = family.split(';').map(str::trim).find(|f| !f.is_empty())?;
    let base = charset_base_family(first);
    let known = ROOMS.iter().find(|r| r.family.eq_ignore_ascii_case(base))?;
    if db.has_family(first) || db.has_family(base) || metric_compatible(base, &resolved.face.family) {
        return None;
    }
    let wanted = known.advance.get(usize::from(bold) + 2 * usize::from(italic)).copied().unwrap_or(0);
    // A style that wasn't measured is taken to differ from the regular as the substitute's does.
    let (wanted, own) = if wanted > 0 {
        (wanted, average_advance(&resolved.face))
    } else {
        (known.advance.first().copied()?, average_advance(&resolve_in(db, looked_up, false, false).face))
    };
    let mut x_scale = (f64::from(wanted) / 1000.0 / own?) as f32;
    // Not so far that the letters look like another font, nor for a rounding.
    x_scale = x_scale.clamp(0.8, 1.2);
    if (x_scale - 1.0).abs() < 0.01 {
        x_scale = 1.0;
    }
    let (ascent, descent) = known.line;
    Some(StandIn { x_scale, line: (f64::from(ascent) / 1000.0, f64::from(descent) / 1000.0) })
}

/// The average advance of running text in `face`, in em. `None` when it lacks some letter.
fn average_advance(face: &FontFace) -> Option<f64> {
    static CACHE: OnceLock<Mutex<HashMap<u32, Option<f64>>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().unwrap_or_else(PoisonError::into_inner).get(&face.id()) {
        return *v;
    }
    let metrics = face.unscaled_metrics();
    let (mut sum, mut weights) = (0.0, 0.0);
    let complete = TEXT.iter().all(|&(c, weight)| {
        sum += f64::from(weight) * metrics.advance(face.glyph_for(c));
        weights += f64::from(weight);
        face.covers(c)
    });
    let average = (complete && sum > 0.0 && face.upem > 0.0).then_some(sum / weights / face.upem);
    cache.lock().unwrap_or_else(PoisonError::into_inner).insert(face.id(), average);
    average
}

#[cfg(test)]
mod tests {
    use super::*;

    const SANS: &[u8] = include_bytes!("../../../assets/fonts/SourceSans3-Regular.ttf");

    /// A database with only Source Sans 3, whose width no missing font shares.
    fn only_source_sans() -> FontDb {
        let db = FontDb::with_font_dirs(Vec::new());
        db.set_system_fallback(false);
        db
    }

    #[test]
    fn a_substitute_takes_the_room_of_the_missing_font() {
        let db = only_source_sans();
        for (family, advance, line) in
            [("Verdana", 0.508, (1.005, 0.21)), ("tahoma", 0.444, (1.0, 0.207)), ("Trebuchet MS;Arial", 0.45, (0.939, 0.222))]
        {
            let r = resolve_in(&db, family, false, false);
            let s = stand_in(&db, family, family, &r, (false, false)).unwrap();
            assert_eq!(s.line, line, "{family}");
            let filled = average_advance(&r.face).unwrap() * f64::from(s.x_scale);
            assert!((filled - advance).abs() < 0.006 || s.x_scale == 1.2 || s.x_scale == 0.8, "{family}: {filled}");
        }
    }

    #[test]
    fn an_installed_or_unknown_font_keeps_its_own_room() {
        let db = only_source_sans();
        assert_eq!(db.add_document_fonts(vec![(SANS.to_vec(), "Verdana".to_owned())]), 1);
        for family in ["Verdana", "Source Sans 3", "No Such Brand Font", "Arial", ""] {
            let r = resolve_in(&db, family, false, false);
            assert_eq!(stand_in(&db, family, family, &r, (false, false)), None, "{family}");
        }
    }

    #[test]
    fn a_style_that_was_not_measured_follows_the_regular() {
        let db = only_source_sans();
        let regular = resolve_in(&db, "Trebuchet MS", false, false);
        let italic = resolve_in(&db, "Trebuchet MS", false, true);
        let scale = |r: &Resolved, italic| stand_in(&db, "Trebuchet MS", "Trebuchet MS", r, (false, italic)).unwrap().x_scale;
        assert_eq!(scale(&regular, false), scale(&italic, true));
    }

    #[test]
    fn what_stands_in_is_judged_by_the_missing_font() {
        let db = only_source_sans();
        let of = |family: &str, looked_up: &str| stand_in(&db, family, looked_up, &resolve_in(&db, looked_up, false, false), (false, false));
        // A name for another character set is the same font.
        assert_eq!(of("Tahoma CE", "Tahoma CE"), of("Tahoma", "Tahoma"));
        // An installed font drawn for a missing one, whether listed or looked up, still takes its room.
        assert_eq!(db.add_document_fonts(vec![(SANS.to_vec(), "Arial".to_owned())]), 1);
        assert!(of("Trebuchet MS;Arial", "Trebuchet MS;Arial").is_some() && of("Gill Sans MT", "Arial").is_some());
        // One made to measure like the missing font is left alone.
        assert!(of("Cambria", "Cambria").is_some());
        assert_eq!(db.add_document_fonts(vec![(SANS.to_vec(), "Caladea".to_owned())]), 1);
        assert_eq!(of("Cambria", "Cambria"), None);
    }
}
