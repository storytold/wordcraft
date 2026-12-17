//! The Bullet Library (Home › Paragraph › Bullets, #11245): the bullets the drop-down offers as
//! tiles. Each entry is a Define New Bullet definition ([`DefineBulletForm`]: character, font,
//! size, bold, italic, colour, alignment). The library is saved in the preferences as `bulletLibrary`.
//!
//! A preference that was never written means the person never customised the library: it shows
//! [`BUILTIN`]. A saved list, even an empty one, is the person's own (removing every bullet leaves
//! the library empty until Reset Bullet Library).

use serde::Deserialize;
use serde_json::{Value, json};

use crate::dialogs_bullet::{ALIGNMENTS, DefineBulletForm};

/// The bullets of a library nobody changed, in tile order.
pub(crate) const BUILTIN: [&str; 7] = ["•", "○", "▪", "◆", ARROWHEAD, "✓", "–"];

/// The ➢ bullet, which the interface fonts lack: its tile draws the shape (written as an escape, as the
/// interface fonts must have every symbol written as text).
const ARROWHEAD: &str = "\u{27A2}";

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

/// `def` as the library keeps it: one printable character, a font name that is no longer than a
/// font name, a size in points or none, a colour as `RRGGBB` or none, and an alignment the command
/// knows. `None` when it has no character to show.
pub(crate) fn clean(def: &DefineBulletForm) -> Option<DefineBulletForm> {
    let mut chars = def.ch.chars();
    let ch = chars.next().filter(|c| !c.is_control() && !c.is_whitespace() && chars.next().is_none())?;
    let font = def.font.trim();
    let size = def.size.trim();
    // 14, 14.0 and " 14 " are one size.
    let size = size.parse::<f64>().ok().filter(|pt| pt.is_finite() && (1.0..=1638.0).contains(pt));
    Some(DefineBulletForm {
        ch: ch.to_string(),
        font: if font.len() <= crate::MAX_FONT_NAME_BYTES { font.to_string() } else { String::new() },
        size: size.map(|pt| if pt.fract() == 0.0 { format!("{pt:.0}") } else { pt.to_string() }).unwrap_or_default(),
        bold: def.bold,
        italic: def.italic,
        color: wordcraft_doc::Rgb::parse(&def.color).map(|c| c.hex()).unwrap_or_default(),
        align: ALIGNMENTS.iter().find(|(key, _)| *key == def.align).map_or("left", |(key, _)| key).to_string(),
    })
}

/// Whether `def` is a bullet in the text's own formatting, which the built-in tiles apply with
/// `para.bullets`.
pub(crate) fn is_plain(def: &DefineBulletForm) -> bool {
    *def == DefineBulletForm::plain(&def.ch)
}

/// What a tile runs: the command and its params.
pub(crate) fn apply_command(def: &DefineBulletForm) -> (&'static str, Value) {
    if is_plain(def) { ("para.bullets", json!({"kind": def.ch})) } else { ("para.defineBullet", def.params()) }
}

/// The saved `bulletLibrary`, read leniently: an entry that is no bullet is dropped (not the whole
/// list, nor the other settings), repeats are dropped, and the list is cut at [`MAX_ENTRIES`]. A value
/// that is no list reads as no saved library.
pub(crate) fn lenient<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Saved, D::Error> {
    let v = Value::deserialize(d)?;
    let Some(list) = v.as_array() else { return Ok(None) };
    let mut out: Vec<DefineBulletForm> = Vec::new();
    for entry in list {
        let Some(def) = serde_json::from_value::<DefineBulletForm>(entry.clone()).ok().and_then(|d| clean(&d)) else { continue };
        if !out.contains(&def) {
            out.push(def);
        }
        if out.len() == MAX_ENTRIES {
            break;
        }
    }
    Ok(Some(out))
}

/// Puts `def` first in the library, taking an identical entry from where it was.
pub(crate) fn add(saved: &mut Saved, def: &DefineBulletForm) -> Result<(), String> {
    let def = clean(def).ok_or("a bullet is one character")?;
    let mut list = shown(saved);
    list.retain(|d| *d != def);
    list.insert(0, def);
    list.truncate(MAX_ENTRIES);
    *saved = Some(list);
    Ok(())
}

/// Takes `def` out of the library; an error when it is not there.
pub(crate) fn remove(saved: &mut Saved, def: &DefineBulletForm) -> Result<(), String> {
    let def = clean(def).ok_or("a bullet is one character")?;
    let mut list = shown(saved);
    let before = list.len();
    list.retain(|d| *d != def);
    if list.len() == before {
        return Err(format!("`{}` is not in the Bullet Library", def.ch));
    }
    *saved = Some(list);
    Ok(())
}

/// A definition from `para.defineBullet`'s params (`char`, `font`, `size`, `bold`, `italic`, `color`,
/// `align`), as `ui.bulletLibrary` takes them.
pub(crate) fn from_params(p: &Value) -> Result<DefineBulletForm, String> {
    let text = |k: &str| p.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
    let flag = |k: &str| p.get(k).and_then(Value::as_bool).unwrap_or(false);
    let size = match p.get("size") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    };
    let color = text("color");
    let align = text("align");
    let form = DefineBulletForm {
        ch: text("char"),
        font: text("font"),
        size,
        bold: flag("bold"),
        italic: flag("italic"),
        color: if color.eq_ignore_ascii_case("auto") { String::new() } else { color },
        align: if align.is_empty() { "left".into() } else { align },
    };
    if !form.size.trim().is_empty() && clean(&form).is_some_and(|c| c.size.is_empty()) {
        return Err(format!("`size` must be 1 to 1638 points, not {:?}", form.size));
    }
    clean(&form).ok_or_else(|| "`char` must be one character".to_string())
}

/// The library as `para.defineBullet` params, for the command's result.
pub(crate) fn as_params(saved: &Saved) -> Value {
    Value::Array(shown(saved).iter().map(DefineBulletForm::params).collect())
}

/// The name a bullet's tile carries: what the character is, and its font when it has one.
pub(crate) fn name(def: &DefineBulletForm) -> String {
    crate::ribbon::insert::symbol_tip(&def.ch, &def.font)
}

/// One Bullet Library tile. The interface fonts have no ➢, so a plain one draws the arrowhead,
/// scaled from the tile; a bullet with a font, size, style or colour of its own is laid out like
/// document text, as the Define New Bullet preview does.
pub(crate) fn paint(cx: &craft::ui::primitives::ContentPainterCx<'_>, r: egui::Rect, def: &DefineBulletForm, dark: bool) {
    use craft::ui::primitives::{HAlign, TextRun};
    if is_plain(def) {
        if def.ch == ARROWHEAD {
            let ink = cx.ink();
            let m = r.center();
            let s = r.height() * 0.2;
            let pts = [(-0.8, -1.0), (1.0, 0.0), (-0.8, 1.0), (-0.3, 0.0)].map(|(x, y)| m + egui::vec2(x * s, y * s));
            cx.painter.add(egui::Shape::convex_polygon(vec![pts[0], pts[1], pts[3]], ink, egui::Stroke::NONE));
            cx.painter.add(egui::Shape::convex_polygon(vec![pts[3], pts[1], pts[2]], ink, egui::Stroke::NONE));
        } else {
            cx.with_draw(|d| {
                d.text(r, &TextRun::new(def.ch.as_str()).role(craft::theme::TypeRole::Body).align(HAlign::Center));
            });
        }
        return;
    }
    let ctx = cx.painter.ctx();
    let ppp = ctx.pixels_per_point();
    let chr = wordcraft_doc::props::CharProps {
        // The tile's glyph is as large as the plain ones: its own size is for the page, not the tile.
        size: None,
        ..def.chr()
    };
    let key = egui::Id::unique((
        "bullet-library-glyph",
        format!("{def:?}"),
        dark,
        r.width().round() as i32,
        r.height().round() as i32,
        (ppp * 100.0) as i32,
    ));
    let texture = match ctx.data(|d| d.get_temp::<egui::TextureHandle>(key)) {
        Some(texture) => texture,
        None => {
            let Some(image) = crate::previews::glyph_image(&def.ch, &chr, (r.width(), r.height(), ppp), dark) else { return };
            let texture = ctx.load_texture("bullet-library-glyph", image, egui::TextureOptions::LINEAR);
            ctx.data_mut(|d| d.insert_temp(key, texture.clone()));
            texture
        }
    };
    cx.picture(texture.id(), r, egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)), 0.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dagger() -> DefineBulletForm {
        DefineBulletForm { font: "Segoe UI Symbol".into(), bold: true, ..DefineBulletForm::plain("†") }
    }

    /// A bullet added goes first; adding one the library has moves it instead of repeating it.
    #[test]
    fn adding_puts_the_bullet_first_without_repeats() {
        let mut saved: Saved = None;
        add(&mut saved, &dagger()).unwrap();
        let after_one = shown(&saved);
        assert_eq!(after_one[0], dagger());
        assert_eq!(after_one.len(), BUILTIN.len() + 1);
        // A built-in, defined again, moves up from where it was.
        add(&mut saved, &DefineBulletForm::plain("✓")).unwrap();
        let list = shown(&saved);
        assert_eq!(list[0], DefineBulletForm::plain("✓"));
        assert_eq!(list[1], dagger());
        assert_eq!(list.len(), after_one.len(), "no repeat");
        assert_eq!(list.iter().filter(|d| **d == DefineBulletForm::plain("✓")).count(), 1);
        assert!(add(&mut saved, &DefineBulletForm::plain("ab")).is_err(), "a bullet is one character");
    }

    /// Removing takes the entry out, a built-in one included, and an entry the library lacks is an error.
    #[test]
    fn removing_takes_any_entry_out() {
        let mut saved: Saved = None;
        remove(&mut saved, &DefineBulletForm::plain("○")).unwrap();
        assert!(!shown(&saved).contains(&DefineBulletForm::plain("○")));
        assert!(remove(&mut saved, &DefineBulletForm::plain("○")).is_err());
        assert!(remove(&mut saved, &dagger()).is_err());
        for def in shown(&saved) {
            remove(&mut saved, &def).unwrap();
        }
        assert_eq!(saved, Some(Vec::new()), "an emptied library stays the person's own");
    }

    /// The params of `para.defineBullet` read back as the definition they came from, and a tile runs the
    /// command that gives the bullet its look.
    #[test]
    fn params_round_trip_and_tiles_pick_their_command() {
        let def = DefineBulletForm { size: "14".into(), color: "AA00FF".into(), align: "center".into(), ..dagger() };
        assert_eq!(from_params(&def.params()).unwrap(), def);
        assert_eq!(apply_command(&DefineBulletForm::plain("•")).0, "para.bullets");
        assert_eq!(apply_command(&def), ("para.defineBullet", def.params()));
        assert!(from_params(&json!({"char": "x", "size": "0"})).is_err());
    }
}
