use super::select::{edit_obj, has_picture, is_shape_or_canvas, obj_size, select_object, selected, target_objects, with_obj};
use super::{CmdError, CmdResult, InlineObject, Pos, Rgb, Session, Value, Wrap, json, p};
use wordcraft_doc::line_dash::LineDash;
use wordcraft_doc::para::Float;
use wordcraft_doc::picfx::PicFx;

/// `picture.crop`: the crop, and optionally the new display size, as one edit. With a size, a
/// floating picture positioned by offsets moves by what the crop on its left/top side on the page
/// trims (or restores) — for a flipped picture that's the source's right/bottom — so what stays
/// visible keeps its place on the page: a crop handle drop is one command.
pub(super) fn crop(s: &mut Session, v: &Value) -> CmdResult {
    let mut c = [p::f32(v, "left"), p::f32(v, "top"), p::f32(v, "right"), p::f32(v, "bottom")].map(|x| x.unwrap_or(0.0).clamp(0.0, 0.95));
    // The two sides of an axis keep at least 5% of the source between them, as the renderer
    // draws it: the second side stops where the first one already left less than that.
    c[2] = c[2].min(0.95 - c[0]);
    c[3] = c[3].min(0.95 - c[1]);
    let size = |k: &str| p::f32(v, k).map(|x| x.clamp(1.0, 4000.0));
    let (nw, nh) = (size("width"), size("height"));
    let out = with_obj(s, |o| {
        if let InlineObject::Image { crop, w, h, float, .. } = o {
            // The source's full size at the new display size (the visible part is 1-lo-hi of it).
            let full = |len: f32, lo: f32, hi: f32| len / (1.0 - lo - hi).max(0.05);
            // Flipped, the source's right (bottom) edge is the one on the page's left (top).
            let (left, top) = (if float.flip_h { 2 } else { 0 }, if float.flip_v { 3 } else { 1 });
            if let Some(nw) = nw {
                if float.wrap != Wrap::Inline && float.h_align.is_none() {
                    float.x += (c[left] - crop[left]) * full(nw, c[0], c[2]);
                }
                *w = nw;
            }
            if let Some(nh) = nh {
                if float.wrap != Wrap::Inline && float.v_align.is_none() {
                    float.y += (c[top] - crop[top]) * full(nh, c[1], c[3]);
                }
                *h = nh;
            }
            *crop = c;
        }
    })?;
    // A crop with a size changes the picture's size on the page, and the border is measured
    // against it (#9231).
    if nw.is_some() || nh.is_some() {
        resize_border(s)?;
        // The redraw gives the picture a bitmap of its own, so the object is read again; it is
        // returned in the same envelope the path without a size returns it in.
        if let Some((_, o)) = selected(s) {
            return Ok(json!({ "object": serde_json::to_value(o).unwrap_or(Value::Null) }));
        }
    }
    Ok(out)
}

/// A picture's original size: its image's pixels at 96 ppi (the size Insert › Pictures gives it)
/// or a metafile's own frame, before any crop.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OriginalSize {
    /// Points.
    pub w: f32,
    pub h: f32,
    /// A bitmap's pixels (None for a metafile).
    pub pixels: Option<(u32, u32)>,
}

/// The original size of the picture showing `media`, read from the image its Picture Format
/// adjustments started from (Compress Pictures may have resampled the current one); None when the
/// image can't be read.
pub fn original_size(s: &Session, media: &str) -> Option<OriginalSize> {
    let key = s.originals.get(media).map_or(media, String::as_str);
    let bytes = s.doc.media.get(key).or_else(|| s.doc.media.get(media))?;
    if let Some((pw, ph)) = wordcraft_render::image_size(bytes) {
        return Some(OriginalSize { w: pw as f32 * 0.75, h: ph as f32 * 0.75, pixels: Some((pw, ph)) });
    }
    let (w, h, _) = wordcraft_render::metafile_size(bytes)?;
    Some(OriginalSize { w, h, pixels: None })
}

/// What a picture's crop leaves of its original size: the size Reset gives back and what a scale
/// of the original counts from. None for anything but a picture whose image can be read.
pub fn cropped_original_size(s: &Session, o: &InlineObject) -> Option<(f32, f32)> {
    let InlineObject::Image { media, crop, .. } = o else { return None };
    let orig = original_size(s, media)?;
    let part = |lo: f32, hi: f32| (1.0 - lo - hi).max(0.05);
    Some((orig.w * part(crop[0], crop[2]), orig.h * part(crop[1], crop[3])))
}

/// A drawing's size on the hinted page when it has a page or margin share.
/// A fixed or unplaced drawing keeps its stored frame.
pub fn drawn_frame_size(s: &mut Session, pos: &Pos, (w, h, float): (f32, f32, &Float)) -> (f32, f32) {
    if float.rel_w.is_some() || float.rel_h.is_some() { s.layout().object(pos, s.page_hint).map_or((w, h), |r| (r.rect.w, r.rect.h)) } else { (w, h) }
}

fn planned_size(s: &mut Session, pos: &Pos, o: &InlineObject, v: &Value) -> Result<(f32, f32), CmdError> {
    let lock = p::bool(v, "lockAspect").unwrap_or(true);
    let (w0, h0) = o.frame().map_or_else(|| obj_size(o), |frame| drawn_frame_size(s, pos, frame));
    let (mut w, mut h) = (w0, h0);
    let scale = p::f32(v, "scale");
    let original = p::bool(v, "original").unwrap_or(false);
    if original {
        let (ow, oh) =
            cropped_original_size(s, o).ok_or_else(|| CmdError::Disabled("only a picture whose image can be read has an original size".into()))?;
        let k = scale.unwrap_or(100.0) / 100.0;
        (w, h) = (ow * k, oh * k);
    } else if let Some(sc) = scale {
        w *= sc / 100.0;
        h *= sc / 100.0;
    }
    let (nw, nh) = (p::f32(v, "width"), p::f32(v, "height"));
    match (nw, nh) {
        (Some(nw), Some(nh)) => {
            w = nw;
            h = nh;
        }
        (Some(nw), None) => {
            if lock && w > 0.0 {
                h *= nw / w;
            }
            w = nw;
        }
        (None, Some(nh)) => {
            if lock && h > 0.0 {
                w *= nh / h;
            }
            h = nh;
        }
        _ => {}
    }
    // A size that keeps the proportions shrinks on both sides to fit, rather than flattening.
    let keep = match (nw, nh) {
        (Some(_), Some(_)) => false,
        (None, None) => true,
        _ => lock,
    };
    // A side that keeps its page or margin share (one the call doesn't set, as `size_matching`
    // decides) keeps its own length too, not the length the share draws it at (#9932).
    let kept = |n: Option<f32>, other: Option<f32>| !original && scale.is_none() && n.is_none() && !(lock && other.is_some());
    let (own_w, own_h) = match o.frame() {
        Some((ow, oh, f)) => (f.rel_w.filter(|_| kept(nw, nh)).map(|_| ow), f.rel_h.filter(|_| kept(nh, nw)).map(|_| oh)),
        None => (None, None),
    };
    // Sides set in proportion (from the original, or from a size whose sides both have a length)
    // fit the limits together. Otherwise each side the call sets fits on its own, and a side it
    // leaves as it was keeps its size, a straight line's 0 too.
    if keep && (original || (w0 > 0.0 && h0 > 0.0 && (w, h) != (w0, h0))) {
        Ok(fit_size(w, h, true))
    } else {
        let (fw, fh) = fit_size(w, h, false);
        let left = |new: f32, old: f32| !original && new == old;
        Ok((own_w.unwrap_or(if left(w, w0) { w } else { fw }), own_h.unwrap_or(if left(h, h0) { h } else { fh })))
    }
}

fn size_matching(s: &mut Session, v: &Value, pred: impl Fn(&InlineObject) -> bool, empty_msg: &str) -> CmdResult {
    let targets = target_objects(s, pred);
    if targets.is_empty() {
        return Err(CmdError::Disabled(empty_msg.into()));
    }
    let mut planned = Vec::with_capacity(targets.len());
    for (pos, o) in targets {
        let (w, h) = planned_size(s, &pos, &o, v)?;
        planned.push((pos, w, h));
    }
    let lock = p::bool(v, "lockAspect").unwrap_or(true);
    let (has_w, has_h) = (p::f32(v, "width").is_some(), p::f32(v, "height").is_some());
    let both = p::bool(v, "original").unwrap_or(false) || p::f32(v, "scale").is_some() || (lock && (has_w || has_h));
    let (clear_w, clear_h) = (both || has_w, both || has_h);
    // Any drawing: a group's members scale with its frame (its child space is kept); a chart or
    // SmartArt graphic lays itself out again at the new size.
    let theme = s.doc.settings.theme_colors.clone();
    let mut last = Value::Null;
    let sel = s.sel.clone();
    for (pos, w, h) in &planned {
        let mut o = edit_obj(s, pos, |o| {
            let saved = o.frame().map(|(_, _, f)| (f.rel_w, f.rel_h));
            o.set_size(*w, *h);
            if let Some(f) = o.float_mut() {
                if clear_w {
                    f.rel_w = None;
                } else if let Some((rw, _)) = saved {
                    f.rel_w = rw;
                }
                if clear_h {
                    f.rel_h = None;
                } else if let Some((_, rh)) = saved {
                    f.rel_h = rh;
                }
            }
            crate::cmd::chart::redraw(o, &theme);
            crate::cmd::smart_art::redraw(o, &theme);
        })?;
        // A picture's border is measured against its size on the page, so it is drawn again
        // after a resize, and keeps its weight in points (#9231).
        if matches!(o, InlineObject::Image { .. }) {
            select_object(s, pos);
            resize_border(s)?;
            o = selected(s).map_or(o, |(_, o)| o);
        }
        last = serde_json::to_value(o).unwrap_or(Value::Null);
    }
    s.sel = sel;
    Ok(json!({"object": last, "count": planned.len()}))
}

/// Size: `scale` is a percentage of the current size, or with `original` of what the crop leaves
/// of the original size (`original` alone gives that back: the Size dialog's Reset); then `width`
/// and `height`, where one alone keeps the proportions unless `lockAspect` is false.
pub(super) fn size(s: &mut Session, v: &Value) -> CmdResult {
    size_matching(
        s,
        v,
        |o| match o {
            InlineObject::Graphic { graphic, .. } => graphic.chart.is_some() || graphic.smart_art.is_some(),
            _ => o.is_drawing(),
        },
        "no object",
    )
}

/// Shape Size: resizes only selected shapes, text boxes, and drawing canvases (or the active text box).
pub(super) fn shape_size(s: &mut Session, v: &Value) -> CmdResult {
    size_matching(s, v, is_shape_or_canvas, "no shape selected")
}

/// An object size within 1–4000 pt. With `keep`, both sides scale by one factor, the one nearest
/// 1 that brings them within the limits, so the proportions hold; a shape too long and thin for any
/// such factor is clamped side by side.
pub fn fit_size(w: f32, h: f32, keep: bool) -> (f32, f32) {
    let side = |x: f32| if x.is_nan() { 1.0 } else { x.clamp(1.0, 4000.0) };
    if keep && w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0 {
        let (lo, hi) = ((1.0 / w).max(1.0 / h), (4000.0 / w).min(4000.0 / h));
        if lo <= hi {
            let k = if lo > 1.0 {
                lo
            } else if hi < 1.0 {
                hi
            } else {
                1.0
            };
            return (side(w * k), side(h * k));
        }
    }
    (side(w), side(h))
}

/// Runs a one-picture command on each selected picture in turn (several selected with Shift or
/// Ctrl+click, #8832), one undo step. The selection is as it was afterwards.
pub(super) fn each_picture(s: &mut Session, run: impl Fn(&mut Session) -> CmdResult) -> CmdResult {
    let picks = target_objects(s, |o| matches!(o, InlineObject::Image { .. }));
    if picks.is_empty() || (picks.len() == 1 && has_picture(s).is_none()) {
        return run(s);
    }
    let (sel, also) = (s.sel.clone(), s.also_selected.clone());
    // The failed command's rollback restores the document but not these maps: put them back too.
    let (originals, looks) = (s.originals.clone(), s.picture_looks.clone());
    let mut out = Ok(Value::Null);
    for (pos, _) in &picks {
        select_object(s, pos);
        s.also_selected.clear();
        out = run(s);
        if out.is_err() {
            (s.originals, s.picture_looks) = (originals, looks);
            break;
        }
    }
    (s.sel, s.also_selected) = (sel, also);
    out
}

/// Apply an image operation to the selected picture's bitmap (stored as a new PNG).
pub(super) fn adjust(s: &mut Session, f: impl FnMut(image::DynamicImage) -> Result<image::DynamicImage, CmdError>) -> CmdResult {
    let (_, o) = selected(s).ok_or_else(|| CmdError::Disabled("no picture".into()))?;
    let InlineObject::Image { media, .. } = o else { return Err(CmdError::Disabled("not a picture".into())) };
    adjust_media(s, &media, false, true, |_| {}, f)
}

/// The selected picture's pre-edit media key (itself when never edited).
pub(super) fn original_media(s: &Session) -> Result<String, CmdError> {
    let (_, o) = selected(s).ok_or_else(|| CmdError::Disabled("no picture".into()))?;
    let InlineObject::Image { media, .. } = o else { return Err(CmdError::Disabled("not a picture".into())) };
    Ok(s.originals.get(&media).cloned().unwrap_or(media))
}

/// Drops brightness and contrast read from the file: an edit baked them from the original.
pub(super) fn clear_lum(fx: &mut PicFx) {
    fx.bright = 0;
    fx.contrast = 0;
}

/// Like [`adjust`], but decodes `base` (a media key, usually the pre-edit original) instead
/// of the picture's current bitmap. The result still chains onto the originals map, so Reset
/// Picture keeps working.
/// `fx` changes the picture's brightness, contrast and transparency from the file (see
/// [`PicFx`]) for an edit that bakes its own.
/// `own` gives the picture a bitmap of its own, even when another picture already holds the
/// same bytes: two pictures that draw the same border keep their own borders (#9231).
pub(super) fn adjust_media(
    s: &mut Session,
    base: &str,
    own: bool,
    redraw: bool,
    fx: impl Fn(&mut PicFx),
    mut f: impl FnMut(image::DynamicImage) -> Result<image::DynamicImage, CmdError>,
) -> CmdResult {
    // The bitmap the picture shows now.
    let cur = selected(s).and_then(|(_, o)| match o {
        InlineObject::Image { media, .. } => Some(media),
        _ => None,
    });
    // The style and the border are drawn into the picture's bitmap. An edit that starts from
    // the picture's current bitmap bakes them into its result, and the border could not be
    // taken away afterwards. Such an edit starts from the bitmap the look was drawn on, and
    // the look is drawn again on the result, so the border is still a border (#9231).
    // An edit that starts from the original (a recolour, a correction) finds the look
    // through the picture's own bitmap, so it does not lose the border either (#9231).
    let by_base = carried_look(s, base);
    let carried = match (&by_base, redraw) {
        (Some(l), _) => Some(l.clone()),
        (None, true) => cur.as_deref().and_then(|m| carried_look(s, m)),
        // The caller draws the look itself, so it is not drawn again here.
        (None, false) => None,
    };
    // The bitmap the edit starts from: the one the look was drawn on when the look was
    // found through it, so the look is not baked into the edit's result; the bitmap the
    // caller named otherwise, so an edit that is absolute from the original stays so.
    let start = match &by_base {
        Some(l) => l.base.clone(),
        None => base.to_string(),
    };
    let bytes = s.doc.media.get(&start).cloned().ok_or_else(|| CmdError::Failed("picture data missing".into()))?;
    // Within the budget pictures are drawn within, checked from the header first (#3644, #3647).
    let img = wordcraft_geom::picture::decode(&bytes, wordcraft_geom::MAX_DECODED_BYTES).map_err(|e| match e {
        wordcraft_geom::picture::Refusal::TooLarge { .. } => too_large(),
        e => CmdError::Failed(format!("can't decode the picture: {e}")),
    })?;
    let out = f(img)?;
    // The bitmap the look is drawn on, and the one the picture shows.
    let (raw_key, drawn, updated) = match &carried {
        Some(l) => {
            let raw = wordcraft_geom::picture::encode_png(&out).map_err(CmdError::Failed)?;
            let raw_key = s.doc.add_media(raw, "png");
            // The page's size of the picture, which the border's band is measured against.
            let (dw, dh) = selected(s)
                .and_then(|(_, o)| match o {
                    InlineObject::Image { w, h, .. } => Some((w, h)),
                    _ => None,
                })
                .unwrap_or((0.0, 0.0));
            let mut l = l.clone();
            let drawn = draw_look(out, &mut l, dw, dh)?;
            (raw_key, drawn, Some(l))
        }
        None => (start.clone(), out, None),
    };
    let png = wordcraft_geom::picture::encode_png(&drawn).map_err(CmdError::Failed)?;
    let key = match &carried {
        // A picture that draws a border keeps a bitmap of its own, so two pictures of the
        // same image keep their own borders (#9231).
        Some(_) => match &cur {
            // The picture already shows these bytes: it keeps its bitmap, so an unchanged
            // border does not fill the file with copies of the same picture (#9231).
            Some(m) if s.doc.media.get(m).is_some_and(|b| **b == png) => m.clone(),
            _ => s.doc.add_media_own(png, "png"),
        },
        None if own => match &cur {
            Some(m) if s.doc.media.get(m).is_some_and(|b| **b == png) => m.clone(),
            _ => s.doc.add_media_own(png, "png"),
        },
        None => s.doc.add_media(png, "png"),
    };
    // The look moves to the bitmap the picture shows now, over the bitmap it is drawn on.
    if let Some(l) = updated
        && let Some(drawn_bytes) = s.doc.media.get(&key).cloned()
    {
        s.picture_looks.insert(key.clone(), PictureLook { base: raw_key.clone(), drawn: drawn_bytes, ..l });
    }
    // Chain onto the ultimate original (the base's, or the current picture's when the base
    // is itself derived), so Reset Picture always finds it.
    let orig = s
        .originals
        .get(base)
        .cloned()
        .or_else(|| cur.as_ref().and_then(|m| s.originals.get(m).cloned()))
        .unwrap_or_else(|| cur.clone().unwrap_or_else(|| key.clone()));
    s.originals.entry(key.clone()).or_insert_with(|| orig.clone());
    // The bitmap the look is drawn on is what the picture shows once the last of the look is
    // taken away, so it chains onto the original too (#9231).
    if carried.is_some() {
        s.originals.entry(raw_key).or_insert(orig);
    }
    with_obj(s, |o| {
        if let InlineObject::Image { media, fx: pic_fx, .. } = o {
            *media = key.clone();
            fx(pic_fx);
        }
    })
}

/// The look an edit that starts from `media` draws again on its result: the one that drew the
/// bitmap the picture shows now, when it drew something (#9231).
fn carried_look(s: &Session, media: &str) -> Option<PictureLook> {
    s.picture_looks
        .get(media)
        .filter(|l| s.doc.media.get(media).is_some_and(|c| std::sync::Arc::ptr_eq(c, &l.drawn)))
        .filter(|l| l.effect.is_some() || l.style.is_some() || l.border.is_some())
        .cloned()
}

/// Compress Pictures: brings the largest side of what the picture shows down to `max` pixels,
/// its style and border included. The look is drawn again on the result, so the border stays a
/// border (#9231) and the limit holds for the bitmap the picture shows; a limit the border alone
/// does not fit in is refused rather than answered with a picture over the limit.
pub(super) fn compress(s: &mut Session, max: u32) -> CmdResult {
    let target = compress_target(s, max)?;
    adjust(s, move |img| {
        Ok(if img.width().max(img.height()) > target { img.resize(target, target, image::imageops::FilterType::Lanczos3) } else { img })
    })
}

/// The largest side, in pixels, the bitmap under the picture's look is resized to so that what
/// the picture shows fits within `max`: `max` itself when no look is drawn again on the result.
fn compress_target(s: &Session, max: u32) -> Result<u32, CmdError> {
    let Some((_, InlineObject::Image { media, w, h, .. })) = selected(s) else { return Ok(max) };
    let Some(look) = carried_look(s, &media) else { return Ok(max) };
    let bytes = s.doc.media.get(&look.base).cloned().ok_or_else(|| CmdError::Failed("picture data missing".into()))?;
    let img = wordcraft_geom::picture::decode(&bytes, wordcraft_geom::MAX_DECODED_BYTES).map_err(|e| match e {
        wordcraft_geom::picture::Refusal::TooLarge { .. } => too_large(),
        e => CmdError::Failed(format!("can't decode the picture: {e}")),
    })?;
    let side = img.width().max(img.height());
    let mut target = side.min(max);
    // The style and the border add pixels of their own, so the bitmap under them is shrunk
    // until what the picture shows fits; a band in the older pixels does not shrink with it.
    while target > 0 {
        let small = if side > target { img.resize(target, target, image::imageops::FilterType::Lanczos3) } else { img.clone() };
        let mut l = look.clone();
        let shown = draw_look(small, &mut l, w, h)?;
        let longest = shown.width().max(shown.height());
        if longest <= max {
            return Ok(target);
        }
        let next = (u64::from(target) * u64::from(max) / u64::from(longest)).saturating_sub(1) as u32;
        if next >= target {
            break;
        }
        target = next;
    }
    Err(CmdError::Failed("the picture's border and style do not fit in that many pixels".into()))
}

fn too_large() -> CmdError {
    CmdError::Failed("picture is too large to edit".into())
}

/// A `w` × `h` bitmap of `fill` for an edit to draw on, refused when the picture it makes would be
/// too large to draw (two RGBA buffers within the decode budget), before it is allocated (#3611).
fn canvas(w: u32, h: u32, fill: [u8; 4]) -> Result<image::RgbaImage, CmdError> {
    if !wordcraft_geom::decode_fits(w, h, wordcraft_geom::MAX_DECODED_BYTES) {
        return Err(too_large());
    }
    Ok(image::RgbaImage::from_pixel(w, h, image::Rgba(fill)))
}

/// `w` and `h` grown by `pad` on every side, None past `u32`.
pub(super) fn grown(w: u32, h: u32, pad: u32) -> Option<(u32, u32)> {
    let twice = pad.checked_mul(2)?;
    Some((w.checked_add(twice)?, h.checked_add(twice)?))
}

/// What a picture's look draws on its bitmap: the effect, then the style, then the border, in
/// that order (#9231). The border's band is measured against the bitmap it is drawn around, and
/// the ratio between the page's scale on the two axes is remembered, so a resize that changes
/// it draws a dashed band again.
fn draw_look(img: image::DynamicImage, l: &mut PictureLook, display_w: f32, display_h: f32) -> Result<image::DynamicImage, CmdError> {
    let mut ratio = None;
    let mut img = match &l.effect {
        Some(e) => artistic_effect(img, e),
        None => img,
    };
    // The colour of the border goes behind the style, so a style that cuts the picture
    // away leaves the colour of the border under it, as it did when the border was
    // blended under the whole picture (#6444).
    let behind = l.border.as_ref().map(|b| [b.color.0, b.color.1, b.color.2, 255]);
    if let Some(st) = &l.style.clone() {
        img = picture_style(img, st, behind)?;
    }
    if let Some(b) = &mut l.border {
        // A style can grow the bitmap (a frame around it), so the band is measured
        // against the bitmap it is drawn around (#9231).
        let m = Metrics { display_w, display_h, bitmap_w: img.width(), bitmap_h: img.height() };
        if let Some(px) = b.px {
            // A band in the older pixels keeps its own thickness; the weight it is
            // thick on the page follows the picture's size.
            b.weight = m.weight_of(px);
        }
        let band = band_of(b, &m);
        // The framed bitmap is scaled onto the page, so that is the scale a round
        // dot has to keep its shape against (#9231).
        let scale = Scale::of(
            img.width().saturating_add(band.0.saturating_mul(2)),
            img.height().saturating_add(band.1.saturating_mul(2)),
            display_w,
            display_h,
        );
        img = frame(img, band, [b.color.0, b.color.1, b.color.2, 255], &b.dash, scale)?;
        ratio = (scale.y > 0.0).then(|| scale.x / scale.y);
    }
    l.scale_ratio = ratio;
    Ok(img)
}

/// What Artistic Effects, Picture Styles and Picture Border drew on a picture's bitmap: the
/// bitmap they started from and the effect, style and border on it, so the next one draws again
/// from that bitmap instead of over the last result. Picking a second style replaces the first,
/// as in Word, instead of framing the frame (#2052). Kept in [`Session::picture_looks`] under the
/// media key of the drawn bitmap.
#[derive(Clone, Debug, Default)]
pub struct PictureLook {
    /// The media key of the bitmap before any of them.
    pub base: String,
    pub effect: Option<String>,
    pub style: Option<String>,
    pub border: Option<PictureBorder>,
    /// The drawn bitmap: a media key that names other bytes later (undo then a new picture
    /// reusing the key) is not this look's.
    pub drawn: std::sync::Arc<Vec<u8>>,
    /// The ratio between the page's horizontal and vertical scale of the drawn bitmap, when a
    /// border was drawn on it: a resize that changes it draws a dashed band again, so its dots
    /// stay round on the page (#9231).
    pub scale_ratio: Option<f32>,
}

/// A picture's border: its colour, its weight in points on the page and its dash pattern
/// (Word's Picture Border). The band is drawn into the picture's bitmap, so its thickness in
/// the bitmap's own pixels follows the picture's size (#9231).
#[derive(Clone, Debug, PartialEq)]
pub struct PictureBorder {
    /// The border's colour.
    pub color: Rgb,
    /// The border's weight in points on the page.
    pub weight: f32,
    /// The dash pattern; solid unless another was picked.
    pub dash: LineDash,
    /// The band in the bitmap's own pixels, when the border was set by the older width in
    /// pixels: the band is that thick, whatever the picture's size on the page.
    pub px: Option<u32>,
}

/// The weight a picture's border gets when it is given a colour and nothing else: three
/// quarters of a point, one of the weights Word's list offers.
pub(super) const DEFAULT_BORDER_WEIGHT: f32 = 0.75;

/// What a picture's border is measured against: the picture's size on the page (in points)
/// and the size of the bitmap the band is drawn around (in the bitmap's own pixels).
pub(super) struct Metrics {
    /// The picture's width on the page, in points.
    display_w: f32,
    /// The picture's height on the page, in points.
    display_h: f32,
    /// The bitmap's width, in its own pixels.
    bitmap_w: u32,
    /// The bitmap's height, in its own pixels.
    bitmap_h: u32,
}

impl Metrics {
    /// The metrics of the bitmap `base` holds, for a picture `w` × `h` points on the page.
    fn of(s: &Session, base: &str, w: f32, h: f32) -> Self {
        let (bitmap_w, bitmap_h) = s.doc.media.get(base).and_then(|b| wordcraft_render::image_size(b)).unwrap_or((0, 0));
        Metrics { display_w: w, display_h: h, bitmap_w, bitmap_h }
    }

    /// The weight in points that a band of `px` pixels is thick on the page: the band's own
    /// pixels are a little less there, as the framed bitmap is scaled to the picture's size.
    pub(super) fn weight_of(&self, px: u32) -> f32 {
        if self.bitmap_w == 0 || self.display_w <= 0.0 {
            return 1.0;
        }
        px as f32 * self.display_w / (self.bitmap_w as f32 + 2.0 * px as f32)
    }

    /// The thickness of a border `weight` points thick on the page, in the bitmap's own
    /// pixels: one band on each axis, so the border is as thick on the page on both sides.
    fn bands(&self, weight: f32) -> (u32, u32) {
        let axis = |display: f32, bitmap: u32| {
            if bitmap == 0 || display <= 0.0 {
                return 1;
            }
            // The band is `weight` points thick on the page, where the framed bitmap is
            // scaled to the picture's size: `px` pixels of the bitmap are
            // `px * w / (w + 2 px)` points.
            let room = display - 2.0 * weight;
            let px = if room > 0.0 {
                weight * bitmap as f32 / room
            } else {
                // The picture is too narrow for the border: the thinnest band that fits.
                1.0
            };
            px.round().max(1.0) as u32
        };
        (axis(self.display_w, self.bitmap_w), axis(self.display_h, self.bitmap_h))
    }
}

/// The band's thickness in the bitmap's own pixels: the older width in pixels when the border
/// was set by one, and the weight in points otherwise, measured against the picture's size on
/// the page.
fn band_of(b: &PictureBorder, m: &Metrics) -> (u32, u32) {
    match b.px {
        Some(px) => (px, px),
        None => m.bands(b.weight),
    }
}

/// The border of the picture whose bitmap is `media` and whose width on the page is
/// `display_w`: None when the look that drew it is not the one the picture shows now (an undo
/// replaced it), or when it drew no border. A band in the older pixels is measured against the
/// picture's size on the page, so the weight it is thick there follows the picture and not the
/// moment the band was drawn (#9231).
fn border_of(s: &Session, media: &str, display_w: f32) -> Option<PictureBorder> {
    let mut b = s
        .picture_looks
        .get(media)
        .filter(|l| s.doc.media.get(media).is_some_and(|cur| std::sync::Arc::ptr_eq(cur, &l.drawn)))
        .and_then(|l| l.border.clone())?;
    if let Some(px) = b.px {
        // The band is `px` pixels of the drawn bitmap and the picture is scaled to its size
        // on the page, so the band's thickness there is the band's share of that size.
        let drawn = s.doc.media.get(media).and_then(|b| wordcraft_render::image_size(b)).map(|(w, _)| w).unwrap_or(0);
        if drawn > 0 {
            b.weight = px as f32 * display_w / drawn as f32;
        }
    }
    Some(b)
}

/// The border of the selected pictures, when they all have the same one: `None` when they
/// have no border, or when they differ, so the menus show nothing to pick from (#9231).
pub fn selected_border(s: &Session) -> Option<PictureBorder> {
    let mut out: Option<PictureBorder> = None;
    for (_, o) in target_objects(s, |o| matches!(o, InlineObject::Image { .. })) {
        let InlineObject::Image { media, w, .. } = &o else { continue };
        let border = border_of(s, media, *w);
        match (&out, &border) {
            (None, Some(b)) => out = Some(b.clone()),
            (Some(a), Some(b)) if a == b => {}
            // One has a border and the other has not, or the borders differ.
            _ => return None,
        }
    }
    out
}

/// The border colour of the selected pictures, when they all have the same one: `None` when
/// they have no border, or when they differ, so a colour drop-down shows no colour to pick
/// from (#9231). The colours are compared on their own, so pictures whose borders differ in
/// weight still show the colour to pick from.
pub fn selected_border_color(s: &Session) -> Option<Rgb> {
    let mut out: Option<Rgb> = None;
    for (_, o) in target_objects(s, |o| matches!(o, InlineObject::Image { .. })) {
        let InlineObject::Image { media, w, .. } = &o else { continue };
        let color = border_of(s, media, *w).map(|b| b.color);
        match (&out, &color) {
            (None, Some(c)) => out = Some(*c),
            (Some(a), Some(c)) if a == c => {}
            // One has a border and the other has not, or the colours differ.
            _ => return None,
        }
    }
    out
}

/// Change the selected picture's effect, style or border and draw it again from the bitmap
/// under them (effect, then style, then border). The change is told what the border is measured
/// against, so a weight in points can be turned into the bitmap's own pixels.
pub(super) fn relook(s: &mut Session, change: impl FnOnce(&mut PictureLook, &Metrics)) -> CmdResult {
    let (_, o) = selected(s).ok_or_else(|| CmdError::Disabled("no picture".into()))?;
    let InlineObject::Image { media, w, h, .. } = o else { return Err(CmdError::Disabled("not a picture".into())) };
    let cur = s.doc.media.get(&media).cloned();
    let mut look = s
        .picture_looks
        .get(&media)
        .filter(|l| cur.as_ref().is_some_and(|c| std::sync::Arc::ptr_eq(c, &l.drawn)) && s.doc.media.contains_key(&l.base))
        .cloned()
        .unwrap_or_else(|| PictureLook { base: media.clone(), ..Default::default() });
    // The bitmap the band is drawn around, and the picture's size on the page: the band is
    // `weight` points thick there, however many pixels of the bitmap that is.
    let metrics = Metrics::of(s, &look.base, w, h);
    change(&mut look, &metrics);
    if look.effect.is_none() && look.style.is_none() && look.border.is_none() {
        // Nothing left on it: the bitmap as it was.
        let base = look.base.clone();
        return with_obj(s, |o| {
            if let InlineObject::Image { media, .. } = o {
                *media = base.clone();
            }
        });
    }
    let mut l = look.clone();
    let (display_w, display_h) = (w, h);
    // Styles, borders and effects leave the file's brightness, contrast and transparency alone.
    let out = adjust_media(s, &look.base, true, false, |_| {}, |img| draw_look(img, &mut l, display_w, display_h))?;
    if let Some((_, InlineObject::Image { media, .. })) = selected(s)
        && let Some(drawn) = s.doc.media.get(&media).cloned()
    {
        s.picture_looks.insert(media, PictureLook { drawn, ..l });
    }
    Ok(out)
}

/// The selected picture's border after its size on the page changed: a border in points is
/// drawn again, so it keeps its thickness on the page, and a border in the older pixels keeps
/// its own band but is measured again (#9231).
fn resize_border(s: &mut Session) -> CmdResult {
    let Some((_, o)) = selected(s) else { return Ok(Value::Null) };
    let InlineObject::Image { media, w, h, .. } = o else { return Ok(Value::Null) };
    let Some(look) = s.picture_looks.get(&media).cloned() else { return Ok(Value::Null) };
    let Some(border) = look.border.clone() else { return Ok(Value::Null) };
    if border.px.is_some() {
        // A band in the older pixels keeps its own thickness, and the weight it is thick on
        // the page is measured from the picture's size every time it is read (#9231).
        //
        // Its dashes were drawn for the scale the picture had, though: when the resize changes
        // the ratio between the two axes' scale, a dot drawn for the old one comes out an
        // ellipse on the page. The band is then drawn again from its base, which keeps it as
        // many pixels as it was and makes its dots round at the new scale (#9231).
        if !border.dash.is_solid()
            && let (Some((dw, dh)), Some(before)) = (s.doc.media.get(&media).and_then(|b| wordcraft_render::image_size(b)), look.scale_ratio)
        {
            let now = Scale::of(dw, dh, w, h);
            // The tolerance is relative to the ratio itself, so a change is found whatever
            // the ratio is: a picture shown 4 pt wide has a ratio far below one.
            if now.y > 0.0 && before > 0.0 && (now.x / now.y - before).abs() > 0.01 * before {
                return relook(s, |_, _| {});
            }
        }
        return Ok(Value::Null);
    }
    // A border in points is drawn again against the picture's new size, so it is as thick on
    // the page as it was.
    relook(s, |_, _| {})
}

fn artistic_effect(img: image::DynamicImage, effect: &str) -> image::DynamicImage {
    match effect {
        "blur" => img.blur(3.0),
        "sharpen" => img.unsharpen(2.0, 2),
        "invert" => {
            let mut i = img;
            i.invert();
            i
        }
        "posterize" => {
            let mut rgba = img.to_rgba8();
            for px in rgba.pixels_mut() {
                for c in px.0.iter_mut().take(3) {
                    *c = (*c / 64) * 85;
                }
            }
            image::DynamicImage::ImageRgba8(rgba)
        }
        "pixelate" => {
            let (w, h) = (img.width().max(1), img.height().max(1));
            img.resize_exact((w / 12).max(1), (h / 12).max(1), image::imageops::FilterType::Nearest).resize_exact(
                w,
                h,
                image::imageops::FilterType::Nearest,
            )
        }
        _ => img,
    }
}

pub(super) fn reset(s: &mut Session, _: &Value) -> CmdResult {
    let (_, o) = selected(s).ok_or_else(|| CmdError::Disabled("no picture".into()))?;
    let InlineObject::Image { media, .. } = o else { return Err(CmdError::Disabled("not a picture".into())) };
    let orig = s.originals.get(&media).cloned().unwrap_or(media);
    // Like Word, Reset Picture discards every correction, those read from the file (`fx`:
    // brightness, contrast, transparency, #1711, #1766) included.
    with_obj(s, |o| {
        if let InlineObject::Image { media, crop, fx, .. } = o {
            *media = orig.clone();
            *crop = [0.0; 4];
            *fx = PicFx::default();
        }
    })
}

pub(super) fn recolor(img: image::DynamicImage, mode: &str, sat: f32) -> image::DynamicImage {
    let mut rgba = img.to_rgba8();
    for px in rgba.pixels_mut() {
        let [r, g, b, a] = px.0;
        let (rf, gf, bf) = (r as f32, g as f32, b as f32);
        let l = 0.299 * rf + 0.587 * gf + 0.114 * bf;
        let out = match mode {
            "grayscale" => [l, l, l],
            "sepia" => [
                (0.393 * rf + 0.769 * gf + 0.189 * bf).min(255.0),
                (0.349 * rf + 0.686 * gf + 0.168 * bf).min(255.0),
                (0.272 * rf + 0.534 * gf + 0.131 * bf).min(255.0),
            ],
            "washout" => [rf * 0.35 + 255.0 * 0.65, gf * 0.35 + 255.0 * 0.65, bf * 0.35 + 255.0 * 0.65],
            "blackAndWhite" => {
                let v = if l > 127.0 { 255.0 } else { 0.0 };
                [v, v, v]
            }
            "tint" => [l * 0.6 + 0.4 * 0x3B as f32, l * 0.6 + 0.4 * 0x5B as f32, l * 0.6 + 0.4 * 0xDB as f32],
            _ => {
                let k = sat / 100.0;
                [l + (rf - l) * k, l + (gf - l) * k, l + (bf - l) * k]
            }
        };
        px.0 = [out[0].clamp(0.0, 255.0) as u8, out[1].clamp(0.0, 255.0) as u8, out[2].clamp(0.0, 255.0) as u8, a];
    }
    image::DynamicImage::ImageRgba8(rgba)
}

/// Flood the border-connected region close to the corner colour with transparency.
pub(super) fn remove_background(img: image::DynamicImage, tol: f32) -> image::DynamicImage {
    let mut rgba = img.to_rgba8();
    clear_background(&mut rgba, tol);
    image::DynamicImage::ImageRgba8(rgba)
}

/// [`remove_background`] on `rgba`, a row span at a time: besides the border's seeds, the stack
/// holds one for each run of matching pixels beside a filled span, instead of four for every
/// pixel filled (#3647). Returns the most seeds it held.
pub(super) fn clear_background(rgba: &mut image::RgbaImage, tol: f32) -> usize {
    let (w, h) = rgba.dimensions();
    let Some(bg) = rgba.get_pixel_checked(0, 0).map(|p| p.0) else { return 0 };
    let close = |p: [u8; 4]| (0..3).map(|i| (p[i] as f32 - bg[i] as f32).abs()).fold(0.0f32, f32::max) <= tol;
    let at = |x: u32, y: u32| y as usize * w as usize + x as usize;
    // Not cleared yet, and close to the corner colour.
    let open = |rgba: &image::RgbaImage, seen: &[bool], x: u32, y: u32| {
        !seen.get(at(x, y)).copied().unwrap_or(true) && rgba.get_pixel_checked(x, y).is_some_and(|p| close(p.0))
    };
    let mut seen = vec![false; (w as usize) * (h as usize)];
    let mut stack = border_pixels(w, h);
    let mut most = stack.len();
    while let Some((x, y)) = stack.pop() {
        if !open(rgba, &seen, x, y) {
            continue;
        }
        let (x0, x1) = run_span(x, y, w, |xi, yi| open(rgba, &seen, xi, yi));
        for xi in x0..=x1 {
            if let Some(s) = seen.get_mut(at(xi, y)) {
                *s = true;
            }
            if let Some(p) = rgba.get_pixel_mut_checked(xi, y) {
                p.0[3] = 0;
            }
        }
        for ny in [y.checked_sub(1), y.checked_add(1).filter(|&n| n < h)].into_iter().flatten() {
            push_open_runs(&mut stack, x0, x1, ny, |xi, yi| open(rgba, &seen, xi, yi));
        }
        most = most.max(stack.len());
    }
    most
}

/// Every pixel on the image's edge, the flood-fill seeds.
fn border_pixels(w: u32, h: u32) -> Vec<(u32, u32)> {
    let mut stack = Vec::new();
    for x in 0..w {
        stack.push((x, 0));
        stack.push((x, h - 1));
    }
    for y in 0..h {
        stack.push((0, y));
        stack.push((w - 1, y));
    }
    stack
}

/// The horizontal run of open pixels around `(x, y)`, both ends included.
fn run_span(x: u32, y: u32, w: u32, open: impl Fn(u32, u32) -> bool) -> (u32, u32) {
    let (mut x0, mut x1) = (x, x);
    while x0 > 0 && open(x0 - 1, y) {
        x0 -= 1;
    }
    while x1 + 1 < w && open(x1 + 1, y) {
        x1 += 1;
    }
    (x0, x1)
}

/// Queues the first pixel of each open run in row `ny` between `x0` and `x1`.
fn push_open_runs(stack: &mut Vec<(u32, u32)>, x0: u32, x1: u32, ny: u32, open: impl Fn(u32, u32) -> bool) {
    let mut xi = x0;
    while xi <= x1 {
        if open(xi, ny) {
            stack.push((xi, ny));
            while xi <= x1 && open(xi, ny) {
                xi += 1;
            }
        } else {
            xi += 1;
        }
    }
}

fn frame(img: image::DynamicImage, band: Band, color: [u8; 4], dash: &LineDash, scale: Scale) -> Result<image::DynamicImage, CmdError> {
    let (bx, by) = band;
    let w = img.width().checked_add(bx.checked_mul(2).ok_or_else(too_large)?).ok_or_else(too_large)?;
    let h = img.height().checked_add(by.checked_mul(2).ok_or_else(too_large)?).ok_or_else(too_large)?;
    // A dashed band leaves its gaps empty, so the page shows through them.
    let mut out = if dash.is_solid() { canvas(w, h, color)? } else { canvas(w, h, [0, 0, 0, 0])? };
    image::imageops::replace(&mut out, &img.to_rgba8(), bx as i64, by as i64);
    if !dash.is_solid() {
        // The dashes are as long as the band's own thickness times the pattern, as Word's are
        // times the line's width.
        let pattern = dash.pattern(band.0.max(band.1) as f32);
        if matches!(dash, LineDash::Dot) {
            // A round dot is a disc, not a square: its corners are not corners on the page.
            paint_round_dots(&mut out, band, color, &pattern, scale);
        } else {
            paint_dashes(&mut out, band, color, &pattern);
        }
    }
    Ok(image::DynamicImage::ImageRgba8(out))
}

/// The band a border is drawn with: its thickness on each axis, in the bitmap's own pixels.
type Band = (u32, u32);

/// How the drawn bitmap is scaled onto the page: the page's points per bitmap pixel, on each
/// axis. A picture squashed on the page scales its bitmap unevenly, so a round dot needs both
/// to stay round on the page (#9231).
#[derive(Clone, Copy, Debug)]
struct Scale {
    x: f32,
    y: f32,
}

impl Scale {
    /// The scale of a bitmap of `w` × `h` pixels shown `display_w` × `display_h` points on
    /// the page.
    fn of(bitmap_w: u32, bitmap_h: u32, display_w: f32, display_h: f32) -> Self {
        Scale { x: if bitmap_w > 0 { display_w / bitmap_w as f32 } else { 1.0 }, y: if bitmap_h > 0 { display_h / bitmap_h as f32 } else { 1.0 } }
    }
}

/// The dashes of a border, walked along its perimeter: the stretches that are painted and the
/// gaps between them, in the order they come.
struct Dashes {
    /// The lengths of the stretches and the gaps, in pixels: the first is painted.
    lengths: Vec<f32>,
    /// The stretch or gap now: the even ones are painted.
    at: usize,
    /// How much of it is left.
    left: f32,
}

impl Dashes {
    /// The dashes of `pattern`, or none when it is empty.
    fn new(pattern: &[f32]) -> Option<Self> {
        let lengths: Vec<f32> = pattern.iter().copied().filter(|v| *v > 0.0).collect();
        if lengths.is_empty() {
            return None;
        }
        Some(Dashes { at: 0, left: lengths[0], lengths })
    }

    /// Whether the next pixel of the perimeter is painted.
    fn painted(&mut self) -> bool {
        let painted = self.at.is_multiple_of(2);
        self.left -= 1.0;
        if self.left <= 0.0 {
            self.at = (self.at + 1) % self.lengths.len();
            self.left = self.lengths[self.at];
        }
        painted
    }
}

/// Paints the dashes of a border around a bitmap, along the perimeter: the top edge from
/// the left, the right edge down, the bottom edge back and the left edge up, so the dashes
/// carry on around the corners. The top and the bottom are as thick as the band's height and
/// the sides as thick as its width.
fn paint_dashes(out: &mut image::RgbaImage, band: Band, color: [u8; 4], pattern: &[f32]) {
    let Some(mut dashes) = Dashes::new(pattern) else { return };
    let (w, h) = out.dimensions();
    let (w, h) = (w as i64, h as i64);
    let (bx, by) = (band.0 as i64, band.1 as i64);
    let fill = |out: &mut image::RgbaImage, x: i64, y: i64, w: i64, h: i64| {
        for py in y..y + h {
            for px in x..x + w {
                let p = out.get_pixel_mut(px as u32, py as u32);
                *p = image::Rgba(color);
            }
        }
    };
    for x in 0..w {
        if dashes.painted() {
            fill(out, x, 0, 1, by);
        }
    }
    for y in by..h {
        if dashes.painted() {
            fill(out, w - bx, y, bx, 1);
        }
    }
    for x in (0..w).rev() {
        if dashes.painted() {
            fill(out, x, h - by, 1, by);
        }
    }
    for y in (by..h).rev() {
        if dashes.painted() {
            fill(out, 0, y, bx, 1);
        }
    }
}

/// Paints the round dots of a border around a bitmap: each dot is a disc as thick as the band
/// it sits in, so its edge is round and not a corner (#9231).
fn paint_round_dots(out: &mut image::RgbaImage, band: Band, color: [u8; 4], pattern: &[f32], scale: Scale) {
    let lengths: Vec<f32> = pattern.iter().copied().filter(|v| *v > 0.0).collect();
    if lengths.is_empty() {
        return;
    }
    let (w, h) = out.dimensions();
    let (w, h) = (w as f32, h as f32);
    let (bx, by) = (band.0 as f32, band.1 as f32);
    // The dot is as thick as the band on the page and as round there as the picture's own
    // scaling allows: the bitmap's dot is an ellipse when the picture is squashed (#9231).
    let diameter = (bx * scale.x).min(by * scale.y);
    let rx = if scale.x > 0.0 { diameter / (2.0 * scale.x) } else { bx / 2.0 };
    let ry = if scale.y > 0.0 { diameter / (2.0 * scale.y) } else { by / 2.0 };
    // The perimeter the dots are placed along, as the dashes walk it: the top edge from the
    // left, the right edge down, the bottom edge back and the left edge up.
    let side = h - by;
    let total = 2.0 * w + 2.0 * side;
    let place = |d: f32| {
        if d < w {
            (d + 0.5, by / 2.0)
        } else if d < w + side {
            (w - bx / 2.0, by + (d - w) + 0.5)
        } else if d < 2.0 * w + side {
            (w - (d - w - side) - 0.5, h - by / 2.0)
        } else {
            (bx / 2.0, h - 1.0 - (d - 2.0 * w - side) + 0.5)
        }
    };
    let mut at = 0.0f32;
    let mut i = 0usize;
    while at < total {
        let len = lengths[i % lengths.len()];
        if i.is_multiple_of(2) {
            // The dot sits in the middle of the stretch that is painted.
            let (cx, cy) = place(at + len / 2.0);
            dot(out, cx, cy, rx, ry, color);
        }
        at += len;
        i += 1;
    }
}

/// A disc at (`cx`, `cy`) with the radii `rx` and `ry` in the bitmap's own pixels: every pixel
/// inside it is painted in full, and only the pixels just outside it are softened, so the page
/// does not show through the dot (#9231).
fn dot(out: &mut image::RgbaImage, cx: f32, cy: f32, rx: f32, ry: f32, color: [u8; 4]) {
    if rx <= 0.0 || ry <= 0.0 {
        return;
    }
    // The soft edge is about a pixel of the tighter radius, and as wide on the other axis as
    // that radius is: the dot keeps its proportions, so it stays round on the page whatever
    // the picture's own scaling is.
    let soft = 1.0 / rx.min(ry);
    let (w, h) = out.dimensions();
    let x0 = (cx - rx * (1.0 + soft)).floor().max(0.0) as i64;
    let x1 = (cx + rx * (1.0 + soft)).ceil().min(w as f32) as i64;
    let y0 = (cy - ry * (1.0 + soft)).floor().max(0.0) as i64;
    let y1 = (cy + ry * (1.0 + soft)).ceil().min(h as f32) as i64;
    for py in y0..y1 {
        for px in x0..x1 {
            let (ex, ey) = (px as f32 + 0.5 - cx, py as f32 + 0.5 - cy);
            // How far the pixel's centre is from the dot's centre, in the dot's own radii: 1
            // on the ellipse itself.
            let f = ((ex / rx).powi(2) + (ey / ry).powi(2)).sqrt();
            let k = if f <= 1.0 { 1.0 } else { (1.0 - (f - 1.0) / soft).clamp(0.0, 1.0) };
            if k <= 0.0 {
                continue;
            }
            let p = out.get_pixel_mut(px as u32, py as u32);
            // The dot is laid over what is there: its soft edge must not paint over the
            // picture's own pixels (#9231).
            let sa = (color[3] as f32 * k).clamp(0.0, 255.0) / 255.0;
            let da = p.0[3] as f32 / 255.0;
            let out_a = sa + da * (1.0 - sa);
            let over = |c: u8, d: u8| {
                if out_a <= 0.0 { 0 } else { (c as f32 * sa + d as f32 * da * (1.0 - sa) / out_a).round() as u8 }
            };
            p.0 = [over(color[0], p.0[0]), over(color[1], p.0[1]), over(color[2], p.0[2]), (out_a * 255.0).round().clamp(0.0, 255.0) as u8];
        }
    }
}

/// under it: `color` fills what a style left clear and never shows through the picture.
fn beside(p: image::Rgba<u8>, a: f32, color: [u8; 4], b: f32) -> image::Rgba<u8> {
    if b <= 0.0 {
        return p;
    }
    let mix = |i: usize| ((p.0[i] as f32 * a + color[i] as f32 * b) / (a + b)).round() as u8;
    image::Rgba([mix(0), mix(1), mix(2), (a + b).round() as u8])
}

/// `img` in a picture style. `behind` is the colour of the border that goes around it next, if
/// one does: it fills what the style cuts away (Rounded, Soft Edge) or adds around the picture
/// (Shadow), as it did when the border was blended under the whole picture, so no gap opens
/// between the two. The picture's own clear pixels stay as the style alone draws them (#6444).
pub(super) fn picture_style(img: image::DynamicImage, style: &str, behind: Option<[u8; 4]>) -> Result<image::DynamicImage, CmdError> {
    let m = (img.width().max(img.height()) / 40).max(4);
    Ok(match style {
        "thickFrame" => frame(
            frame(img, (m * 2, m * 2), [255, 255, 255, 255], &LineDash::Solid, Scale { x: 1.0, y: 1.0 })?,
            (m / 2, m / 2),
            [40, 40, 40, 255],
            &LineDash::Solid,
            Scale { x: 1.0, y: 1.0 },
        )?,
        "rounded" | "softEdge" => {
            let mut rgba = img.to_rgba8();
            let (w, h) = rgba.dimensions();
            let r = (w.min(h) as f32) * if style == "rounded" { 0.12 } else { 0.0 };
            let feather = if style == "softEdge" { (w.min(h) as f32 * 0.08).max(2.0) } else { 1.5 };
            for y in 0..h {
                for x in 0..w {
                    let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                    let dx = (r - fx).max(fx - (w as f32 - r)).max(0.0);
                    let dy = (r - fy).max(fy - (h as f32 - r)).max(0.0);
                    let edge = (fx.min(w as f32 - fx)).min(fy.min(h as f32 - fy));
                    let inside = if r > 0.0 && dx > 0.0 && dy > 0.0 { r - (dx * dx + dy * dy).sqrt() } else { edge };
                    let k = (inside / feather).clamp(0.0, 1.0);
                    let p = rgba.get_pixel_mut(x, y);
                    let own = p.0[3] as f32;
                    let a = own * k;
                    p.0[3] = a as u8;
                    if let Some(c) = behind {
                        // Only what the style removed of the picture's own alpha: clear stays clear.
                        *p = beside(*p, a, c, own * (1.0 - k));
                    }
                }
            }
            image::DynamicImage::ImageRgba8(rgba)
        }
        "shadow" => {
            let (w, h) = (img.width(), img.height());
            let off = m;
            let (pw, ph) = grown(w, h, off).ok_or_else(too_large)?;
            let mut out = canvas(pw, ph, [0, 0, 0, 0])?;
            // A rectangle of alpha 90 the picture's size, one and a half margins in, blurred. Its
            // blur is the product of its sides' blurs along each axis, so it is drawn from two
            // profiles, not by blurring every pixel with a kernel that grows with the picture (#3647).
            let (sigma, start) = (off as f32 / 2.0, off + off / 2);
            let (xs, ys) = (blurred_span(pw, start, w, sigma), blurred_span(ph, start, h, sigma));
            for (x, y, p) in out.enumerate_pixels_mut() {
                let k = xs.get(x as usize).copied().unwrap_or(0.0) * ys.get(y as usize).copied().unwrap_or(0.0);
                p.0[3] = (90.0 * k).round() as u8;
            }
            image::imageops::overlay(&mut out, &img.to_rgba8(), 0, 0);
            if let Some(c) = behind {
                // The margin the shadow falls on, not the picture.
                for (_, _, p) in out.enumerate_pixels_mut().filter(|(x, y, _)| *x >= w || *y >= h) {
                    let a = p.0[3] as f32;
                    *p = beside(*p, a, c, 255.0 - a);
                }
            }
            image::DynamicImage::ImageRgba8(out)
        }
        _ => frame(img, (m, m), [255, 255, 255, 255], &LineDash::Solid, Scale { x: 1.0, y: 1.0 })?,
    })
}

/// How much of a span `len` long from `start` covers each of `n` positions once blurred with the
/// Gaussian `image::imageops::blur` uses for `sigma` (outside the `n` positions counts as clear):
/// 0 to 1. Each position is one difference of the kernel's running sums.
fn blurred_span(n: u32, start: u32, len: u32, sigma: f32) -> Vec<f32> {
    let kernel = gaussian_kernel(sigma);
    let mut sums = vec![0.0f32];
    for k in &kernel {
        sums.push(sums.last().copied().unwrap_or(0.0) + k);
    }
    let (size, r) = (kernel.len() as i64, (kernel.len() / 2) as i64);
    let sum_to = |k: i64| sums.get(k.clamp(0, size) as usize).copied().unwrap_or(0.0);
    let (start, end) = (i64::from(start), i64::from(start) + i64::from(len));
    // Position i takes weight k from i + k - r, inside the span for k in [start - i + r, end - i + r).
    (0..i64::from(n)).map(|i| sum_to(end - i + r) - sum_to(start - i + r)).collect()
}

/// The normalized kernel `image::imageops::blur` (0.25) uses for `sigma`: odd, about 6.7 σ wide.
fn gaussian_kernel(sigma: f32) -> Vec<f32> {
    let size = ((((sigma - 0.8) / 0.3 + 1.0) * 2.0 + 1.0).max(3.0) as usize) | 1;
    let mean = (size / 2) as f32;
    let weights: Vec<f32> = (0..size).map(|x| (-0.5 * ((x as f32 - mean) / sigma).powi(2)).exp()).collect();
    let total: f32 = weights.iter().sum();
    weights.into_iter().map(|v| v / total).collect()
}
