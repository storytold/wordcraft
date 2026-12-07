//! The banded routes: each format's own banded decoder hands rows, in order, to a
//! [`BoxAccumulator`], which averages them into the smaller picture as they come.

use std::cell::RefCell;

use craft_image_codecs::{
    ChannelLayout, CodecError, DecodeOptions, Image, JpegBands, Limits, PngHeader, SampleType, TiffBands, convert_samples, decode_png_rows, png_probe,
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
            // A grey source's red, green and blue are equal: one of them, and the alpha.
            let channels = layout.channels();
            let grey = self.out.chunks_exact(channels).flat_map(|px| [px[0]].into_iter().chain(px.get(3).copied())).collect();
            (if self.alpha { ChannelLayout::GrayA } else { ChannelLayout::Gray }, grey)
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

/// What converting a band of `pixels` to RGBA8 holds beside it.
fn conversion_bytes(pixels: u64) -> u64 {
    pixels.saturating_mul(4)
}

/// The picture turned upright for orientation `o` when the options ask for it.
pub(super) fn upright(img: Image, o: u16, opts: &DecodeOptions) -> Result<Image, CodecError> {
    if opts.keep_orientation { Ok(img) } else { img.oriented(o) }
}

/// A PNG that isn't interlaced, a group of rows at a time.
pub(super) fn png(bytes: &[u8], target: (u32, u32), opts: &DecodeOptions) -> Result<Option<Image>, CodecError> {
    let Some((img, o)) = png_pass(bytes, target, opts)? else { return Ok(None) };
    if opts.keep_orientation || !(2..=8).contains(&o) {
        return Ok(Some(img));
    }
    // The orientation sits in an `eXIf` that may follow the pixels, so it is known only now; one
    // that swaps the sides needs the other stored size, and a second pass.
    let img = if (5..=8).contains(&o) { png_pass(bytes, stored(target, o), opts)?.map_or(img, |(img, _)| img) } else { img };
    img.oriented(o).map(Some)
}

/// One pass of [`png`] to a stored size of `target`: the picture and its EXIF orientation.
fn png_pass(bytes: &[u8], target: (u32, u32), opts: &DecodeOptions) -> Result<Option<(Image, u16)>, CodecError> {
    let model = png_probe::pixel_model(bytes)?;
    let group = group_rows(u64::from(model.width) * u64::from(model.bytes_per_pixel()));
    let source_opts = DecodeOptions { limits: source_limits(&opts.limits), keep_orientation: true };
    // Both closures reach the accumulator, which the header's arrival makes.
    let acc: RefCell<Option<(BoxAccumulator, PngHeader)>> = RefCell::new(None);
    let limits = &opts.limits;
    let mut begin = |h: &PngHeader| -> Result<bool, CodecError> {
        let row = u64::from(h.width) * (h.layout.channels() * h.sample.bytes()) as u64;
        let band = row.saturating_mul(u64::from(group));
        let held = BoxAccumulator::bytes((h.width, h.height), target).unwrap_or(u64::MAX);
        charge(held.saturating_add(band).saturating_add(conversion_bytes(u64::from(h.width) * u64::from(group))), limits, "reducing the PNG")?;
        *acc.borrow_mut() = Some((BoxAccumulator::new((h.width, h.height), target, h.layout)?, *h));
        Ok(true)
    };
    let mut rows = |y0: u32, data: &[u8]| -> Result<(), CodecError> {
        let mut acc = acc.borrow_mut();
        let Some((acc, h)) = acc.as_mut() else { return Err(CodecError::InvalidImage("rows before the header".into())) };
        let row = h.width as usize * h.layout.channels() * h.sample.bytes();
        let n = u32::try_from(data.len() / row.max(1)).map_err(|_| CodecError::LimitExceeded("band too tall".into()))?;
        acc.add(y0, &to_rgba8(data, h.width, n, (h.layout, h.sample))?)
    };
    let Some(extras) = decode_png_rows(bytes, &source_opts, group, &mut begin, &mut rows)? else { return Ok(None) };
    let Some((acc, _)) = acc.into_inner() else { return Ok(None) };
    let img = acc.finish()?.with_icc(extras.icc);
    Ok(Some((img, extras.orientation)))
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
    // `working_bytes` counts two groups; a group is converted while the next decodes.
    let group = bands.working_bytes() / 2;
    let group_pixels = group / layout.channels().max(1) as u64;
    charge(held.saturating_add(bands.working_bytes()).saturating_add(conversion_bytes(group_pixels)), &opts.limits, "reducing the JPEG")?;
    let mut acc = BoxAccumulator::new((w, h), target, layout)?;
    bands.decode(|y0, img: &Image| acc.add(y0, &to_rgba8(img.data(), img.width(), img.height(), (img.layout(), img.sample_type()))?))?;
    Ok(Some(acc.finish()?.with_icc(bands.icc.take())))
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
    let stored_target = stored(target, o);
    let held = BoxAccumulator::bytes((w, h), stored_target).unwrap_or(u64::MAX).saturating_add(page.decode_scratch_bytes());
    let native = (page.layout().channels() * page.sample_type().bytes()).max(1) as u64;
    // On 64-bit targets a group is bounded by the `max_alloc` the page opens with: what is left
    // beside the output, shared between the group and its conversion.
    let mut bands = if cfg!(target_pointer_width = "64") {
        let left = l.max_alloc.saturating_sub(held);
        let group = left / (native + 4) * native;
        TiffBands::open(bytes, None, &Limits { max_alloc: group, ..source_limits(l) })?
    } else {
        page
    };
    let group = u64::try_from(bands.group_bytes()?).unwrap_or(u64::MAX);
    charge(held.saturating_add(group).saturating_add(conversion_bytes(group / native)), l, "reducing the TIFF")?;
    let mut acc = BoxAccumulator::new((w, h), stored_target, bands.layout())?;
    bands.decode(|x, y0, img: &Image| {
        if x != 0 || img.width() != w {
            return Err(CodecError::InvalidImage("a TIFF band narrower than the page".into()));
        }
        acc.add(y0, &to_rgba8(img.data(), img.width(), img.height(), (img.layout(), img.sample_type()))?)
    })?;
    let img = acc.finish()?.with_icc(bands.icc.take());
    upright(img, o, opts).map(Some)
}
