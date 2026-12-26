//! The Bullet Library (Home › Paragraph › Bullets, #11245): the bullets the drop-down offers as tiles,
//! each a Define New Bullet definition. It is saved in the preferences as `bulletLibrary`; one that was
//! never changed isn't saved and shows [`BUILTIN`].

use serde::Deserialize;
use serde_json::{Value, json};

use crate::dialogs_bullet::{ALIGNMENTS, DefineBulletForm};

/// The bullets of a library nobody changed, in tile order.
/// The fifth is ➢, written as an escape because the interface fonts, which lack it, must have every symbol
/// written as text.
pub(crate) const BUILTIN: [&str; 7] = ["•", "○", "▪", "◆", "\u{27A2}", "✓", "–"];

/// How many bullets the library keeps; adding to a full library drops the last one.
pub(crate) const MAX_ENTRIES: usize = 64;

/// The saved library: `None` is the built-in one.
pub(crate) type Saved = Option<Vec<DefineBulletForm>>;

/// The bullets the library shows.
pub(crate) fn shown(saved: &Saved) -> Vec<DefineBulletForm> {
    match saved {
        Some(list) => list.clone(),
        None => BUILTIN.iter().map(|c| DefineBulletForm::plain(c)).collect(),
    }
}

/// `def` as the library keeps it, so that one bullet is written one way. `None` when it has no
/// character `para.defineBullet` takes.
fn clean(def: &DefineBulletForm) -> Option<DefineBulletForm> {
    let mut chars = def.ch.chars();
    let ch = chars.next().filter(|c| !c.is_control() && chars.next().is_none())?;
    let font = def.font.trim();
    // 14, 14.0 and " 14 " are one size.
    let size = def.size.trim().parse::<f64>().ok().filter(|pt| (1.0..=1638.0).contains(pt));
    Some(DefineBulletForm {
        ch: ch.to_string(),
        font: if font.len() <= crate::MAX_FONT_NAME_BYTES { font.to_string() } else { String::new() },
        size: size.map(|pt| pt.to_string()).unwrap_or_default(),
        bold: def.bold,
        italic: def.italic,
        color: wordcraft_doc::Rgb::parse(&def.color).map(|c| c.hex()).unwrap_or_default(),
        align: ALIGNMENTS.iter().find(|(key, _)| *key == def.align).map_or("left", |(key, _)| key).to_string(),
    })
}

/// The saved `bulletLibrary`, read leniently: entries that are no bullet and repeats are dropped, and
/// the list is cut at [`MAX_ENTRIES`]. A value with no bullet in it reads as no saved library.
pub(crate) fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Saved, D::Error> {
    let v = Value::deserialize(d)?;
    let Some(list) = v.as_array() else { return Ok(None) };
    let mut out: Vec<DefineBulletForm> = Vec::new();
    for entry in list {
        let Some(def) = DefineBulletForm::deserialize(entry).ok().and_then(|d| clean(&d)) else { continue };
        if out.len() < MAX_ENTRIES && !out.contains(&def) {
            out.push(def);
        }
    }
    Ok((!out.is_empty()).then_some(out))
}

/// Puts `def` first in the library, taking an identical entry from where it was.
pub(crate) fn add(saved: &mut Saved, def: &DefineBulletForm) {
    let Some(def) = clean(def) else { return };
    let mut list = shown(saved);
    list.retain(|d| *d != def);
    list.insert(0, def);
    list.truncate(MAX_ENTRIES);
    *saved = Some(list);
}

/// Whether `def` is a built-in bullet in the text's own formatting.
pub(crate) fn is_builtin(def: &DefineBulletForm) -> bool {
    BUILTIN.contains(&def.ch.as_str()) && *def == DefineBulletForm::plain(&def.ch)
}

/// What a tile runs. Only the built-in bullets use `para.bullets`, which reuses a list and keeps its
/// levels as they are; any other bullet is defined at the paragraph's own level.
pub(crate) fn apply_command(def: &DefineBulletForm) -> (&'static str, Value) {
    if is_builtin(def) { ("para.bullets", json!({"kind": def.ch})) } else { ("para.defineBullet", def.params()) }
}

/// `head` followed by what sets `def` apart from another bullet with the same character. A tile's name
/// starts with the character, its tip with what the character is.
pub(crate) fn describe(def: &DefineBulletForm, head: String) -> String {
    let mut parts = vec![head];
    if !def.font.is_empty() {
        parts.push(def.font.clone());
    }
    if def.bold {
        parts.push(tl!("Bold").to_string());
    }
    if def.italic {
        parts.push(tl!("Italic").to_string());
    }
    if !def.color.is_empty() {
        parts.push(format!("{} {}", tl!("Color"), def.color));
    }
    if !def.size.is_empty() {
        parts.push(format!("{} {}", tl!("Size"), def.size));
    }
    if let Some((_, name)) = ALIGNMENTS.iter().find(|(key, _)| *key == def.align && *key != "left") {
        parts.push(tl!(name).to_string());
    }
    parts.join(", ")
}

/// The tile of a bullet that is not built in, laid out like document text, as the interface fonts may lack
/// its character.
pub(crate) fn paint(cx: &craft::ui::primitives::ContentPainterCx<'_>, r: egui::Rect, def: &DefineBulletForm, dark: bool) {
    let ppp = cx.pixels_per_point();
    // The tile's glyph is as large as the others: the bullet's own size is for the page.
    let chr = wordcraft_doc::props::CharProps { size: None, ..def.chr() };
    // Fonts that arrive later change what the character looks like.
    let fonts = wordcraft_fonts::FontDb::global().generation();
    let key = format!("bullet-library:{}:{dark}:{}:{ppp}:{fonts}", def.params(), r.height());
    let texture = craft::ui::primitives::TextureCache::texture(cx.painter.ctx(), key, || {
        crate::previews::glyph_image(&def.ch, &chr, (r.width(), r.height(), ppp), dark)
            .unwrap_or_else(|| egui::ColorImage::new([1, 1], vec![egui::Color32::TRANSPARENT]))
    });
    cx.picture(texture, r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), 0.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A tile gives the paragraph the bullet's whole definition; only a built-in one reuses `para.bullets`.
    #[test]
    fn tiles_run_the_command_that_gives_the_bullets_look() {
        assert_eq!(apply_command(&DefineBulletForm::plain("•")).0, "para.bullets");
        let bold = DefineBulletForm { bold: true, ..DefineBulletForm::plain("•") };
        for def in [DefineBulletForm::plain("†"), bold] {
            assert_eq!(apply_command(&def), ("para.defineBullet", def.params()));
        }
    }
}
