//! Reduce Picture Size (`picture.reduce`): a picture's pixels brought down by a ratio, to a
//! resolution, or to the size that shows within the picture memory limit (File › Options ›
//! Advanced); and the pictures too large to show (`picture.tooLarge`).
//!
//! A picture too large to decode is read a band at a time ([`wordcraft_geom::picture::decode_shrunk`]),
//! so it can be brought down without ever being held whole. The original stays for Reset Picture
//! until the document is saved, as for every Picture Format edit.

use super::select::{all_objects, edit_obj, target_objects};
use super::{CmdError, CmdResult, InlineObject, Pos, Session, Value, json, p};
use wordcraft_geom::picture::{self, Refusal};

/// Pixels an inch a picture keeps on the page when reduced for print: what the starting ratio
/// aims at for a picture that shows.
pub const PRINT_PPI: f32 = 220.0;

/// What a picture's header says about reducing it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReduceFit {
    /// Its pixels.
    pub pixels: (u32, u32),
    /// Whether it shows within the picture memory limit.
    pub shows: bool,
    /// Whether it would show at the highest limit the setting allows.
    pub raisable: bool,
    /// The largest size that shows (its own size when it does): within the limit and the PDF
    /// export's widest side.
    pub fit: (u32, u32),
    /// The ratio for [`PRINT_PPI`] at its size on the page, its crop counted (1 when it has
    /// fewer pixels an inch already).
    pub print_ratio: f64,
}

impl ReduceFit {
    /// The per-side ratio of [`ReduceFit::fit`].
    pub fn fit_ratio(&self) -> f64 {
        f64::from(self.fit.0) / f64::from(self.pixels.0.max(1))
    }

    /// The ratio a reduction starts at: the fit for a picture that doesn't show, print
    /// resolution for one that does.
    pub fn start_ratio(&self) -> f64 {
        if self.shows { self.print_ratio } else { self.fit_ratio() }
    }
}

/// [`ReduceFit`] of a picture, from its header; None for anything but a raster picture whose
/// header can be read (a metafile, a damaged file).
pub fn reduce_fit(s: &Session, o: &InlineObject) -> Option<ReduceFit> {
    let InlineObject::Image { media, w, h, crop, .. } = o else { return None };
    let probe = picture::probe(s.doc.media.get(media)?).ok()?;
    let budget = wordcraft_geom::decode_budget();
    let pixels = (probe.width, probe.height);
    Some(ReduceFit {
        pixels,
        shows: probe.fits(budget),
        raisable: probe.fits(wordcraft_geom::MAX_DECODE_BUDGET),
        fit: wordcraft_geom::fit_within(pixels.0, pixels.1, budget, wordcraft_layout::MAX_PDF_PICTURE_SIDE),
        print_ratio: wordcraft_geom::ratio_for_ppi(pixels, (*w, *h), *crop, PRINT_PPI),
    })
}

fn is_picture(o: &InlineObject) -> bool {
    matches!(o, InlineObject::Image { .. })
}

/// The pictures in the body that don't show within the limit, with their index among the
/// document's drawings (as `objects.list` numbers them).
pub fn too_large_pictures(s: &Session) -> Vec<(usize, Pos, ReduceFit)> {
    all_objects(s).into_iter().enumerate().filter_map(|(i, (pos, o))| reduce_fit(s, &o).filter(|f| !f.shows).map(|f| (i, pos, f))).collect()
}

/// `picture.tooLarge`.
pub(super) fn too_large(s: &mut Session, _: &Value) -> CmdResult {
    let pictures: Vec<Value> = too_large_pictures(s)
        .into_iter()
        .map(|(i, pos, f)| {
            json!({
                "index": i,
                "pos": crate::cmd::pos_json(&pos),
                "pixels": [f.pixels.0, f.pixels.1],
                "fit": [f.fit.0, f.fit.1],
                "fitRatio": f.fit_ratio(),
                "raisable": f.raisable,
            })
        })
        .collect();
    Ok(json!({
        "count": pictures.len(),
        "pictures": pictures,
        "limitMiB": crate::picture_memory_mib(wordcraft_geom::decode_budget()),
        "scope": "body",
    }))
}

/// How `picture.reduce` sizes each picture.
#[derive(Clone, Copy)]
enum Aim {
    /// Each picture's own [`ReduceFit::start_ratio`].
    Start,
    /// The size that shows.
    Fit,
    Ratio(f64),
    Ppi(f32),
}

impl Aim {
    fn from_params(v: &Value) -> Result<Aim, CmdError> {
        let number = |k: &str| match v.get(k) {
            None | Some(Value::Null) => Ok(None),
            Some(x) => x.as_f64().filter(|x| x.is_finite()).map(Some).ok_or_else(|| CmdError::Params(format!("`{k}` must be a number"))),
        };
        if p::bool(v, "fit") == Some(true) {
            return Ok(Aim::Fit);
        }
        if let Some(r) = number("ratio")? {
            return Ok(Aim::Ratio(r.clamp(0.01, 1.0)));
        }
        #[expect(clippy::cast_possible_truncation, reason = "A resolution clamped to 1..=10000 ppi.")]
        Ok(number("ppi")?.map_or(Aim::Start, |n| Aim::Ppi(n.clamp(1.0, 10_000.0) as f32)))
    }

    fn size(self, o: &InlineObject, f: &ReduceFit) -> (u32, u32) {
        let (w, h) = f.pixels;
        match self {
            Aim::Fit => f.fit,
            Aim::Start => capped(wordcraft_geom::reduced_size(w, h, f.start_ratio()), f),
            Aim::Ratio(r) => wordcraft_geom::reduced_size(w, h, r),
            Aim::Ppi(ppi) => {
                let InlineObject::Image { w: pw, h: ph, crop, .. } = o else { return f.pixels };
                wordcraft_geom::reduced_size(w, h, wordcraft_geom::ratio_for_ppi(f.pixels, (*pw, *ph), *crop, ppi))
            }
        }
    }
}

/// `size`, or the fit when it is larger: a starting ratio always gives a picture that shows.
fn capped(size: (u32, u32), f: &ReduceFit) -> (u32, u32) {
    if size.0 > f.fit.0 || size.1 > f.fit.1 { f.fit } else { size }
}

/// The error for a picture that can't be reduced within the limit.
fn refused(f: &ReduceFit, to: (u32, u32), why: &Refusal) -> CmdError {
    match why {
        Refusal::TooLarge { .. } if to.0 > f.fit.0 || to.1 > f.fit.1 => CmdError::Failed(format!(
            "{} × {} pixels is too large to show within the picture memory limit: reduce it to at most {:.0}% ({} × {} pixels)",
            to.0,
            to.1,
            (f.fit_ratio() * 100.0).floor(),
            f.fit.0,
            f.fit.1
        )),
        Refusal::TooLarge { .. } if f.raisable => CmdError::Failed(
            "this kind of picture can only be reduced once it fits the picture memory limit: raise the limit in File › Options › Advanced first"
                .into(),
        ),
        Refusal::TooLarge { .. } => CmdError::Failed("this kind of picture is too large to reduce".into()),
        e => CmdError::Failed(format!("can't reduce the picture: {e}")),
    }
}

/// Replaces the picture at `pos` by a copy of `to` pixels; its old and new byte sizes and how it
/// was read.
fn reduce_one(s: &mut Session, pos: &Pos, o: &InlineObject, f: &ReduceFit, to: (u32, u32)) -> Result<Value, CmdError> {
    let InlineObject::Image { media, .. } = o else { return Err(CmdError::Disabled("not a picture".into())) };
    let bytes = s.doc.media.get(media).ok_or_else(|| CmdError::Failed("picture data missing".into()))?;
    let budget = wordcraft_geom::decode_budget();
    let (img, route) = picture::decode_shrunk(bytes, to.0, to.1, budget).map_err(|e| refused(f, to, &e))?;
    // A JPEG stays a JPEG, at the quality it was saved at; other pictures become PNG, which
    // keeps their transparency and sharp edges.
    let jpeg = picture::guess_format(bytes) == Some(image::ImageFormat::Jpeg) && !img.color().has_alpha();
    let (out, ext) = if jpeg {
        let quality = picture::jpeg_quality(bytes).unwrap_or(90);
        (picture::encode_jpeg(img.to_rgb8().as_raw(), img.width(), img.height(), quality).map_err(CmdError::Failed)?, "jpeg")
    } else {
        (picture::encode_png(&img).map_err(CmdError::Failed)?, "png")
    };
    let before = bytes.len();
    let after = out.len();
    let (old, key) = (media.clone(), s.doc.add_media(out, ext));
    // Chained onto the picture's first original, so Reset Picture brings that back.
    let first = s.originals.get(&old).cloned().unwrap_or(old);
    s.originals.entry(key.clone()).or_insert(first);
    edit_obj(s, pos, |o| {
        if let InlineObject::Image { media, .. } = o {
            media.clone_from(&key);
        }
    })?;
    Ok(json!({
        "pos": crate::cmd::pos_json(pos),
        "from": [f.pixels.0, f.pixels.1],
        "to": [img.width(), img.height()],
        "route": route.name(),
        "bytes": [before, after],
    }))
}

/// `picture.reduce`.
pub(super) fn reduce(s: &mut Session, v: &Value) -> CmdResult {
    let aim = Aim::from_params(v)?;
    let target = p::str(v, "target").unwrap_or("selected");
    let picks: Vec<(Pos, InlineObject)> = match target {
        "selected" => target_objects(s, is_picture),
        "all" => all_objects(s).into_iter().filter(|(_, o)| is_picture(o)).collect(),
        "tooLarge" => all_objects(s).into_iter().filter(|(_, o)| reduce_fit(s, o).is_some_and(|f| !f.shows)).collect(),
        other => return Err(CmdError::Params(format!("`target` must be selected, all or tooLarge, not {other}"))),
    };
    if picks.is_empty() {
        return Err(CmdError::Disabled(if target == "tooLarge" { "no picture is too large to show" } else { "no picture" }.into()));
    }
    let originals = s.originals.clone();
    let (mut reduced, mut unchanged, mut skipped) = (Vec::new(), 0, Vec::new());
    let mut first_error = None;
    for (pos, o) in &picks {
        let Some(f) = reduce_fit(s, o) else {
            skipped.push(json!({"pos": crate::cmd::pos_json(pos), "reason": "not a picture that can be reduced"}));
            first_error.get_or_insert_with(|| CmdError::Failed("this picture can't be reduced".into()));
            continue;
        };
        let to = aim.size(o, &f);
        if to == f.pixels {
            unchanged += 1;
            continue;
        }
        match reduce_one(s, pos, o, &f, to) {
            Ok(r) => reduced.push(r),
            Err(e) => {
                skipped.push(json!({"pos": crate::cmd::pos_json(pos), "reason": e.to_string()}));
                first_error.get_or_insert(e);
            }
        }
    }
    // Nothing done and something refused: the error, with the document as it was.
    if reduced.is_empty()
        && let Some(e) = first_error
    {
        s.originals = originals;
        return Err(e);
    }
    Ok(json!({"reduced": reduced, "unchanged": unchanged, "skipped": skipped}))
}
