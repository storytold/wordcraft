//! The banded routes: each format's own banded decoder hands rows, in order, to a
//! [`BoxAccumulator`], which averages them into the smaller picture as they come.

use craft_image_codecs::{
    ChannelLayout, CodecError, DecodeOptions, Image, JpegBands, Limits, Metadata, PngDecodeRows, SampleType, TiffBands, convert_samples,
    exif_orientation, png_probe,
};

use super::{charge, source_limits, stored};

/// Bytes of source rows a PNG group aims at.
const PNG_GROUP_BYTES: u64 = 1 << 20;

/// Averages a `sw` × `sh` picture, fed a band of 8-bit RGBA rows at a time from the top, into a
/// `tw` × `th` one (each side at most the source's). Each source pixel counts once, toward the
/// target pixel its position falls in, so every target pixel averages a box of at least one.
/// Colour is averaged premultiplied by alpha.
pub(super) struct BoxAccumulator {
    source: (u32, u32),
    target: (u32, u32),
    alpha: bool,
    /// Whether the source is grey: the output is too.
    gray: bool,
    /// The target column of each source column.
    columns: Vec<u32>,
    /// Sums for the target row being filled: alpha, colour × alpha (three) and pixels.
    sums: Vec<[u64; 5]>,
    /// The target row `sums` holds.
    row: u32,
    /// The next source row expected.
    next: u32,
    out: Vec<u8>,
}

impl BoxAccumulator {
    /// Bytes [`BoxAccumulator::new`] holds for these sizes (the output among them); None on overflow.
    pub(super) fn bytes(source: (u32, u32), target: (u32, u32)) -> Option<u64> {
        let out = u64::from(target.0).checked_mul(u64::from(target.1))?.checked_mul(4)?;
        let sums = u64::from(target.0).checked_mul(40)?;
        let columns = u64::from(source.0).checked_mul(4)?;
        out.checked_add(sums)?.checked_add(columns)
    }

    /// The output keeps the alpha channel and the greyness of the source's `layout`: grey, grey
    /// and alpha, RGB or RGBA.
    pub(super) fn new(source: (u32, u32), target: (u32, u32), layout: ChannelLayout) -> Result<Self, CodecError> {
        let alpha = layout.has_alpha();
        let (sw, sh) = source;
        let (tw, th) = target;
        if tw == 0 || th == 0 || tw > sw || th > sh {
            return Err(CodecError::InvalidImage(format!("can't reduce {sw} × {sh} pixels to {tw} × {th}")));
        }
        let channels: u64 = if alpha { 4 } else { 3 };
        let len = usize::try_from(u64::from(tw) * u64::from(th) * channels)
            .map_err(|_| CodecError::LimitExceeded("the reduced picture doesn't fit in memory".into()))?;
        let columns = (0..sw).map(|x| scale(x, sw, tw)).collect();
        Ok(BoxAccumulator {
            source,
            target,
            alpha,
            gray: layout.is_gray(),
            columns,
            sums: vec![[0; 5]; tw as usize],
            row: 0,
            next: 0,
            out: vec![0; len],
        })
    }

    /// Adds rows `y0..` (whole source rows of 8-bit RGBA), which must follow the last rows added.
    pub(super) fn add(&mut self, y0: u32, rgba: &[u8]) -> Result<(), CodecError> {
        let row_bytes = self.source.0 as usize * 4;
        if y0 != self.next || !rgba.len().is_multiple_of(row_bytes) {
            return Err(CodecError::InvalidImage("rows arrived out of order".into()));
        }
        for row in rgba.chunks_exact(row_bytes) {
            if self.next >= self.source.1 {
                return Err(CodecError::InvalidImage("more rows than the picture has".into()));
            }
            let ty = scale(self.next, self.source.1, self.target.1);
            if ty != self.row {
                self.flush();
                self.row = ty;
            }
            for (px, &tx) in row.as_chunks::<4>().0.iter().zip(&self.columns) {
                let a = u64::from(px[3]);
                let s = &mut self.sums[tx as usize];
                s[0] += a;
                s[1] += u64::from(px[0]) * a;
                s[2] += u64::from(px[1]) * a;
                s[3] += u64::from(px[2]) * a;
                s[4] += 1;
            }
            self.next += 1;
        }
        Ok(())
    }

    /// Writes the sums into the output row they belong to and clears them.
    fn flush(&mut self) {
        let channels = if self.alpha { 4 } else { 3 };
        let start = self.row as usize * self.target.0 as usize * channels;
        let Some(out) = self.out.get_mut(start..start + self.target.0 as usize * channels) else { return };
        for (px, s) in out.chunks_exact_mut(channels).zip(&mut self.sums) {
            let [a, r, g, b, n] = std::mem::take(s);
            if n == 0 || a == 0 {
                continue;
            }
            px[0] = div_round(r, a);
            px[1] = div_round(g, a);
            px[2] = div_round(b, a);
            if let Some(alpha) = px.get_mut(3) {
                *alpha = div_round(a, n);
            }
        }
    }

    /// The reduced picture, once every source row was added (rows a damaged file never delivered
    /// stay transparent, or black without alpha).
    pub(super) fn finish(mut self) -> Result<Image, CodecError> {
        self.flush();
        let layout = if self.alpha { ChannelLayout::Rgba } else { ChannelLayout::Rgb };
        let (layout, data) = if self.gray {
            // A grey source's red, green and blue are equal: one of them, and the alpha, moved
            // to the front of the same buffer (each write lands at or before what it reads).
            let channels = layout.channels();
            let keep = if self.alpha { 2 } else { 1 };
            let mut data = self.out;
            let pixels = data.len() / channels;
            for i in 0..pixels {
                data[i * keep] = data[i * channels];
                if self.alpha {
                    data[i * keep + 1] = data[i * channels + 3];
                }
            }
            data.truncate(pixels * keep);
            (if self.alpha { ChannelLayout::GrayA } else { ChannelLayout::Gray }, data)
        } else {
            (layout, self.out)
        };
        Image::from_raw(self.target.0, self.target.1, layout, SampleType::U8, data)
    }
}

/// The target index source index `i` of `from` falls in, of `to` (`to` ≤ `from`).
fn scale(i: u32, from: u32, to: u32) -> u32 {
    let t = u64::from(i) * u64::from(to) / u64::from(from);
    u32::try_from(t).unwrap_or(u32::MAX)
}

/// `num / den` rounded, as a sample (`num / den` is at most 255 for every caller).
fn div_round(num: u64, den: u64) -> u8 {
    u8::try_from((num + den / 2) / den).unwrap_or(u8::MAX)
}

/// `rows` rows of `width` pixels in `from`, as 8-bit RGBA.
pub(super) fn to_rgba8(data: &[u8], width: u32, rows: u32, from: (ChannelLayout, SampleType)) -> Result<std::borrow::Cow<'_, [u8]>, CodecError> {
    if from == (ChannelLayout::Rgba, SampleType::U8) {
        return Ok(std::borrow::Cow::Borrowed(data));
    }
    convert_samples(data, width, rows, from, (ChannelLayout::Rgba, SampleType::U8)).map(std::borrow::Cow::Owned)
}

/// What converting a band of `pixels` in `layout` and `sample` to RGBA8 holds beside it: nothing
/// for RGBA8, which [`to_rgba8`] borrows; otherwise the result, and where [`convert_samples`] has
/// no integer path (CMYK, Lab, float samples) a float copy of the band and of the result.
pub(super) fn conversion_bytes(pixels: u64, layout: ChannelLayout, sample: SampleType) -> u64 {
    let direct = matches!(sample, SampleType::U8 | SampleType::U16) && (layout.is_gray() || layout.is_rgb());
    let per_pixel = match (layout, sample) {
        (ChannelLayout::Rgba, SampleType::U8) => 0,
        _ if direct => 4,
        _ => 4 + 4 * (layout.channels() as u64 + 4),
    };
    pixels.saturating_mul(per_pixel)
}

/// The copy [`Image::oriented`] makes beside a `target`-sized picture when orientation `o` turns it.
pub(super) fn turn_bytes(target: (u32, u32), o: u16) -> u64 {
    // Saturating: the target is the caller's, and a size past any real one is the charge's to refuse.
    if (2..=8).contains(&o) { u64::from(target.0).saturating_mul(u64::from(target.1)).saturating_mul(4) } else { 0 }
}

/// `icc` when the reduced picture keeps the colour model of `layout` (grey or RGB): a CMYK or Lab
/// profile doesn't describe the RGB the picture becomes.
pub(super) fn profile<T>(layout: ChannelLayout, icc: Option<T>) -> Option<T> {
    icc.filter(|_| layout.is_gray() || layout.is_rgb())
}

/// The picture turned upright for orientation `o` when the options ask for it.
pub(super) fn upright(img: Image, o: u16, opts: &DecodeOptions) -> Result<Image, CodecError> {
    if opts.keep_orientation { Ok(img) } else { img.oriented(o) }
}

/// A PNG that isn't interlaced, a group of rows at a time.
pub(super) fn png(bytes: &[u8], target: (u32, u32), opts: &DecodeOptions) -> Result<Option<Image>, CodecError> {
    let l = &opts.limits;
    // The orientation may sit in an `eXIf` after the pixels; the chunk walk finds it first, so
    // one pass decodes to the stored size that turns into `target`.
    let found = png_probe::header_with_max_pixels(bytes, l.max_pixels).map_or(1, |(_, _, o)| o);
    let o = if opts.keep_orientation { 1 } else { found };
    let stored_target = stored(target, o);
    // Without a banded route the reader would charge the whole image, and refuse one past the limit
    // before it can say so.
    if !png_streamable(bytes) {
        return Ok(None);
    }
    // The caller's limits, except that the whole image needn't fit: only a group of rows is held.
    // Half of `max_alloc`, as the reader counts its chunk buffer but not its copy of an EXIF block.
    let mut dec = PngDecodeRows::new_bounded_streaming(bytes, &Limits { max_alloc: l.max_alloc / 2, ..*l })?;
    if !dec.streamable() {
        return Ok(None);
    }
    let h = dec.header();
    let row = u64::from(h.width) * (h.layout.channels() * h.sample.bytes()) as u64;
    let group = group_rows(row);
    let held = BoxAccumulator::bytes((h.width, h.height), stored_target).unwrap_or(u64::MAX);
    let band = row.saturating_mul(u64::from(group));
    let converted = conversion_bytes(u64::from(h.width) * u64::from(group), h.layout, h.sample);
    // The expanded row bounds the stored one the reader works on.
    let reader = png_reader_bytes(row);
    let all = [band, converted, turn_bytes(stored_target, o), reader].into_iter().fold(held, u64::saturating_add);
    charge(all, l, "reducing the PNG")?;
    if png_chunks(bytes).any(|kind| matches!(&kind, b"iCCP" | b"eXIf" | b"tEXt" | b"zTXt" | b"iTXt")) {
        // Stand-in for craft-libs' `PngDecodeRows::new_pixel_streaming`, which leaves the text
        // unread, and for `icc_profile`, whose size it charges. Here the reader is opened again
        // with a share of what is left as its `max_alloc`, which bounds each of six things: its
        // chunk buffer with the profile, its EXIF block, the extras' copy of both, and the text,
        // which grows in a buffer that doubles (three). The first reader goes before the second.
        // A profile past that share is left out, not refused: WordCraft keeps none.
        drop(dec);
        dec = PngDecodeRows::new_bounded_streaming(bytes, &Limits { max_alloc: (l.max_alloc - all) / 6, ..*l })?;
    }
    let mut acc = BoxAccumulator::new((h.width, h.height), stored_target, h.layout)?;
    let row = usize::try_from(row).map_err(|_| CodecError::LimitExceeded("PNG row too wide".into()))?.max(1);
    let mut rows = |y0: u32, data: &[u8]| -> Result<(), CodecError> {
        let n = u32::try_from(data.len() / row).map_err(|_| CodecError::LimitExceeded("band too tall".into()))?;
        acc.add(y0, &to_rgba8(data, h.width, n, (h.layout, h.sample))?)
    };
    let Some(extras) = dec.step_stream(group, &mut || true, &mut rows)? else { return Ok(None) };
    if !opts.keep_orientation && extras.orientation != found {
        // The decoder read another orientation than the chunk walk: leave it to the whole decode.
        return Ok(None);
    }
    let mut img = acc.finish()?.with_icc(extras.icc);
    img.warnings = extras.warnings;
    // Turning keeps the profile and the warnings, not the colour description.
    let mut img = upright(img, o, opts)?;
    img.cicp = extras.cicp;
    Ok(Some(img))
}

/// Whether [`PngDecodeRows::streamable`] will hold for this PNG, read from its chunks before the
/// image data: not interlaced, not an APNG (`acTL`), and no `eXIf` there that turns it.
fn png_streamable(bytes: &[u8]) -> bool {
    // IHDR's interlace method.
    if bytes.get(28).is_some_and(|&m| m != 0) {
        return false;
    }
    let mut p = 8usize;
    while let Some(head) = bytes.get(p..p.saturating_add(8)) {
        let len = u32::from_be_bytes([head[0], head[1], head[2], head[3]]) as usize;
        let data = bytes.get(p + 8..p.saturating_add(8).saturating_add(len)).unwrap_or_default();
        match &head[4..] {
            b"IDAT" => return true,
            b"acTL" => return false,
            b"eXIf" if exif_orientation(data) != 1 => return false,
            _ => {}
        }
        p = p.saturating_add(12).saturating_add(len);
    }
    true
}

/// What the `png` crate's reader keeps beside the group it hands over, for rows of at most `row`
/// bytes: its buffer of inflated rows not yet unfiltered (shifted back once about four rows or
/// 128 KiB are done, so up to about twice that), the previous row, a row being grown into, and
/// the inflater's state.
fn png_reader_bytes(row: u64) -> u64 {
    let row = row.saturating_add(1);
    row.saturating_mul(8).max(256 << 10).saturating_add(row.saturating_mul(2)).saturating_add(40 << 10)
}

/// The type of each chunk of a PNG, as far as the file goes.
fn png_chunks(bytes: &[u8]) -> impl Iterator<Item = [u8; 4]> + '_ {
    let mut p = 8usize;
    std::iter::from_fn(move || {
        let (len, rest) = bytes.get(p..)?.split_first_chunk::<4>()?;
        p = p.saturating_add(12).saturating_add(u32::from_be_bytes(*len) as usize);
        rest.first_chunk::<4>().copied()
    })
}

/// Rows of `row_bytes` each that make a group of about [`PNG_GROUP_BYTES`].
fn group_rows(row_bytes: u64) -> u32 {
    u32::try_from(PNG_GROUP_BYTES / row_bytes.max(1)).unwrap_or(u32::MAX).max(1)
}

/// A sequential 8-bit JPEG that isn't turned by its EXIF orientation, a group of bands at a time.
pub(super) fn jpeg(bytes: &[u8], target: (u32, u32), opts: &DecodeOptions) -> Result<Option<Image>, CodecError> {
    let Some(mut bands) = JpegBands::open(bytes, &source_limits(&opts.limits))? else { return Ok(None) };
    let (w, h) = bands.dimensions();
    let layout = bands.layout();
    let held = BoxAccumulator::bytes((w, h), target).unwrap_or(u64::MAX);
    // A group is converted while the next decodes.
    let group_pixels = largest_group_bytes(&bands) / layout.channels().max(1) as u64;
    let converted = conversion_bytes(group_pixels, layout, SampleType::U8);
    // The picture keeps the profile; the rest of the metadata goes before anything else is held.
    bands.meta = Metadata::default();
    let icc = profile(layout, bands.icc.take());
    let all = [bands.working_bytes(), converted, icc.as_ref().map_or(0, Vec::len) as u64].into_iter().fold(held, u64::saturating_add);
    charge(all, &opts.limits, "reducing the JPEG")?;
    let mut acc = BoxAccumulator::new((w, h), target, layout)?;
    bands.decode(|y0, img: &Image| acc.add(y0, &to_rgba8(img.data(), img.width(), img.height(), (img.layout(), img.sample_type()))?))?;
    let mut img = acc.finish()?.with_icc(icc);
    img.warnings = std::mem::take(&mut bands.warnings);
    Ok(Some(img))
}

/// Stand-in for craft-libs' `JpegBands::largest_group_bytes`, which this rev lacks: the most bytes
/// of rows one group hands over. Here `working_bytes` counts two whole groups beside the readers,
/// so half of it covers one; and no group is larger than the image.
fn largest_group_bytes(bands: &JpegBands<'_>) -> u64 {
    let (w, h) = bands.dimensions();
    let image = u64::from(w).saturating_mul(u64::from(h)).saturating_mul(bands.layout().channels() as u64);
    (bands.working_bytes() / 2).min(image)
}

/// A TIFF page whose samples are all colour (or colour and one alpha the bands carry), a group of
/// bands at a time.
pub(super) fn tiff(bytes: &[u8], target: (u32, u32), opts: &DecodeOptions) -> Result<Option<Image>, CodecError> {
    let l = &opts.limits;
    let page = TiffBands::open(bytes, None, &source_limits(l))?;
    if page.extra_samples() > 0 {
        return Ok(None);
    }
    let o = if opts.keep_orientation { 1 } else { page.orientation() };
    let (w, h) = page.dimensions();
    let (layout, sample) = (page.layout(), page.sample_type());
    let stored_target = stored(target, o);
    let profile_bytes = profile(layout, page.icc.as_ref()).map_or(0, Vec::len) as u64;
    let held = BoxAccumulator::bytes((w, h), stored_target)
        .unwrap_or(u64::MAX)
        .saturating_add(profile_bytes)
        .saturating_add(page.decode_scratch_bytes())
        .saturating_add(turn_bytes(stored_target, o));
    // A group is what is left beside the output, shared between the group and its conversion.
    let native = (layout.channels() * sample.bytes()).max(1) as u64;
    let left = l.max_alloc.saturating_sub(held);
    let cap = left / (native + conversion_bytes(1, layout, sample)) * native;
    // The page opened again with that as its `max_alloc` bounds a group on 64-bit targets (in
    // craft-libs, `TiffBands::cap_group_bytes` does it on every target); on 32-bit ones a group
    // too large for what is left is refused by the charge below. The first opening goes before the
    // second, so only one holds the profile and the page's scratch.
    let mut bands = if cfg!(target_pointer_width = "64") {
        drop(page);
        TiffBands::open(bytes, None, &Limits { max_alloc: cap, ..source_limits(l) })?
    } else {
        page
    };
    // Opening copies the page's metadata, a layered file's layers among it (craft-libs'
    // `TiffBands::open_pixels` doesn't): all but the profile goes before the output is held.
    bands.meta = Metadata::default();
    let icc = profile(layout, bands.icc.take());
    let group = u64::try_from(bands.group_bytes()?).unwrap_or(u64::MAX);
    charge(held.saturating_add(group).saturating_add(conversion_bytes(group / native, layout, sample)), l, "reducing the TIFF")?;
    let mut acc = BoxAccumulator::new((w, h), stored_target, layout)?;
    bands.decode(|x, y0, img: &Image| {
        if x != 0 || img.width() != w {
            return Err(CodecError::InvalidImage("a TIFF band narrower than the page".into()));
        }
        acc.add(y0, &to_rgba8(img.data(), img.width(), img.height(), (img.layout(), img.sample_type()))?)
    })?;
    let mut img = acc.finish()?.with_icc(icc);
    img.warnings = std::mem::take(&mut bands.warnings);
    upright(img, o, opts).map(Some)
}
