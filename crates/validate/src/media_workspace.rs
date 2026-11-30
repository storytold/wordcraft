//! Decode workspace beyond the raster, encoded-data copies and JPEG coefficients.
//! Estimates follow the pinned decoder implementations. They are debits against
//! the alternate-image budget, separate from the limits passed to the codecs.

use craft_image_codecs::{Format, TiffPage};

const KIB: u64 = 1024;
const JPEG_FIXED: u64 = 96 * KIB;
const JPEG_CHUNKS_LIMIT: usize = 1 << 16;

/// The workspace debit, or `None` when the inspection that sets it hit a limit of its own (more chunks than are
/// examined): the assessment is then not made, never graded from a guess.
pub(crate) fn decode(format: Format, bytes: &[u8], width: u32, height: u32, tiff: Option<&TiffPage>) -> Option<u64> {
    let row = u64::from(width);
    let encoded = bytes.len() as u64;
    Some(match format {
        // png/fdeflate: two live table pairs at an APNG frame reset, inflater
        // state, buffered input, and transformed/unfiltered scratch rows.
        Format::Png => 64 * KIB + 16 * row,
        // zune-jpeg and craft-jpeg: DHT/DQT and arithmetic contexts, MCU row
        // and upsampler memory, and copies of APP data. Coefficients are separate.
        Format::Jpeg => (JPEG_FIXED + 256 * row.div_ceil(32) * 32).saturating_add(encoded.saturating_mul(4)),
        // image/gif/weezl: the 4096-entry link and depth tables, decode buffer,
        // BufReader, palettes and extension staging. One first frame is decoded.
        Format::Gif => (48 * KIB + 4 * row).saturating_add(encoded),
        // image BMP: palette and bitfield state, aligned row and RLE scratch.
        Format::Bmp => 8 * KIB + 8 * row,
        Format::WebP => webp(bytes, width, height),
        Format::Tiff => match tiff {
            Some(page) => tiff_workspace(bytes, page)?,
            None => 0,
        },
        _ => 0,
    })
}

fn tiff_workspace(bytes: &[u8], page: &TiffPage) -> Option<u64> {
    let (chunk_width, chunk_height) = crate::tiff_admission::chunk_dimensions(bytes, page);
    let bands = u64::from(page.height).div_ceil(chunk_height.max(1)).max(1);
    #[cfg(not(target_arch = "wasm32"))]
    let workers = rayon::current_num_threads() as u64;
    #[cfg(target_arch = "wasm32")]
    let workers = 1;
    let samples = u64::from(page.samples_per_pixel).clamp(1, 64);
    let sample_bytes = u64::from(page.bits_per_sample).div_ceil(8).clamp(1, 8);
    // Converted or planar strips and padded edge tiles can have more stored
    // samples than their output. Charge each simultaneous reader's scratch.
    let chunk = chunk_width.saturating_mul(chunk_height).saturating_mul(samples).saturating_mul(sample_bytes);
    // tiff 0.11 builds the reader of each strip or tile (`create_reader`), so every worker holds the
    // nested decoder its compression kind creates:
    // - Deflate: flate2's 32 KiB input buffer, miniz_oxide's 32 KiB window and about 11 KiB of
    //   Huffman tables (`DecompressorOxide`): under 80 KiB.
    // - LZW: a BufReader of up to 32 KiB, and weezl's 4096-entry link table (16 KiB), depth table
    //   (8 KiB) and 4 KiB output buffer: under 64 KiB.
    // - Fax: a default 8 KiB BufReader, two transition vectors of one u16 a pixel and a line buffer
    //   of a byte a pixel (`fax` 0.2 `Group4Decoder`, `stream.rs` `Group4Reader`).
    // - PackBits and raw: streaming, no state worth modelling.
    // - JPEG: zune-jpeg's row, MCU and upsampler state (the fixed term and the per-32-pixel term),
    //   the compressed strip with its tables (once, moved into the decoder), the decoded output
    //   (`decode`: `vec![0; output_buffer_size]`, one byte a sample), and, for a progressive image
    //   or a baseline one with several scans, a 16-bit coefficient plane for every component padded
    //   to whole MCUs (`mcu_prog.rs` `block[i]`, `mcu.rs` `progressive_mcus`). The layout kind is
    //   in the strip's own markers, which the directory does not hold, so the coefficient planes
    //   (at most two bytes for each sample padded to 32 in both directions) are charged for every
    //   JPEG strip: a bound over all layout kinds.
    let compression = match page.compression {
        8 | 32946 => 128 * KIB,
        5 => 64 * KIB,
        7 => jpeg_strip_decoder(bytes, page, (chunk_width, chunk_height), samples, chunk)?,
        4 => (16 * KIB).saturating_add(8u64.saturating_mul(chunk_width)),
        _ => 8 * KIB,
    };
    // Each worker also opens its own `tiff` decoder, which rebuilds the page's directory and tables.
    let opened = crate::tiff_admission::worker_open_bytes(bytes, page);
    let per_worker = compression.saturating_add(chunk.saturating_mul(2)).saturating_add(opened);
    let palette = if page.photometric == Some(3) { 6u64 << page.bits_per_sample.min(16) } else { 0 };
    let extra_planes =
        u64::from(page.width).saturating_mul(u64::from(page.height)).saturating_mul(samples.saturating_sub(1)).saturating_mul(sample_bytes);
    Some((24 * KIB + palette).saturating_add(per_worker.saturating_mul(workers.min(bands))).saturating_add(extra_planes))
}

/// What one worker's nested zune-jpeg decoder holds for a strip or tile, from the JPEG's OWN header: its SOF
/// dimensions and component layout set the row and upsampling state and the decoded output (a byte a sample), and
/// its scan kind the 16-bit coefficient planes (a progressive frame, or a baseline one with several scans; none for
/// a single-scan baseline). The decoder allocates from that header, not from the strip or tile size the TIFF
/// directory declares, so charging the directory's geometry under- or over-charges whenever they differ. When the
/// directory carries `JPEGTables` (tag 347, TIFF Technical Note #2), `tiff` 0.11 strips its last two bytes and
/// prepends them to each chunk after stripping the chunk's first two bytes, so the marker walk runs over that
/// exact spliced stream (walking the shared prefix once so cost stays linear in the file). The output
/// is charged only beyond the chunk-sized scratch the caller charges beside this (a JPEG that fills its strip adds
/// nothing; one larger than its strip adds the difference). A worker
/// may meet any chunk, so the largest is charged. The marker walk runs from the stream's start to its SOF wherever
/// that lies, bounded by the tables and chunk. Only where a chunk's header is not there to be read (the chunk really is cut off)
/// does the directory's geometry stand in, as a bound over every layout kind; more chunks than are examined is a
/// limit of the inspection, so no charge is made (`None`: not assessed).
fn jpeg_strip_decoder(bytes: &[u8], page: &TiffPage, directory: (u64, u64), samples: u64, scratch: u64) -> Option<u64> {
    let state =
        |width: u64| JPEG_FIXED.saturating_add(width.div_ceil(32).saturating_mul(256 * 32)).saturating_add((bytes.len() as u64).saturating_mul(2));
    let (width, height) = directory;
    let padded = |side: u64| side.div_ceil(32).saturating_mul(32);
    let declared = state(width)
        .saturating_add(width.saturating_mul(height).saturating_mul(samples))
        .saturating_add(padded(width).saturating_mul(padded(height)).saturating_mul(samples).saturating_mul(2));
    let chunks = crate::tiff_admission::chunks(bytes, page, JPEG_CHUNKS_LIMIT);
    let mut most = 0u64;
    if chunks.len() >= JPEG_CHUNKS_LIMIT {
        return None;
    }
    let tables_prefix = crate::tiff_admission::jpeg_tables(bytes, page).and_then(|t| t.get(..t.len().checked_sub(2)?));
    let prefix_scan = tables_prefix.map(walk_jpeg_prefix);
    let mut unread = chunks.is_empty();
    for (start, length) in chunks {
        let whole = bytes.get(start..start.saturating_add(length).min(bytes.len()));
        let parsed = match (tables_prefix, &prefix_scan) {
            (Some(prefix), Some((resume_at, prefix_state))) => {
                whole.and_then(|chunk| chunk.get(2..)).and_then(|suffix| finish_spliced_jpeg(prefix, suffix, *resume_at, prefix_state))
            }
            _ => whole.and_then(|chunk| {
                let info = craft_image_codecs::jpeg_info(chunk)?;
                let coefficients = craft_image_codecs::jpeg_worst_case_coefficients(chunk);
                Some((u64::from(info.width), u64::from(info.height), info.layout.channels() as u64, coefficients))
            }),
        };
        let Some((frame_width, frame_height, channels, coefficients)) = parsed else {
            unread = true;
            continue;
        };
        let output = frame_width.saturating_mul(frame_height).saturating_mul(channels);
        // The output the worker's chunk-sized scratch (charged beside this) already covers is not charged twice.
        most = most.max(state(frame_width).saturating_add(output.saturating_sub(scratch)).saturating_add(coefficients));
    }
    Some(if unread { most.max(declared) } else { most })
}

/// Per TIFF Technical Note #2, when a `ModernJPEG` (compression 7) page carries `JPEGTables`
/// (tag 347), `JPEGTables` must be an abbreviated tables-only stream (ITU-T T.81 Annex B.5:
/// `SOI`, tables/misc markers only, `EOI` — no frame or scan header) and each strip or tile must
/// independently begin with `SOI` and carry its own frame header (`SOF`) before `SOS`.
///
/// `tiff` 0.11 splices `JPEGTables` onto each chunk before passing the concatenation to
/// `zune-jpeg`, which loses that per-stream distinction. Returns `Some(true)` when compression is
/// not 7, when tag 347 is absent, or when both `JPEGTables` and every chunk satisfy the split;
/// `Some(false)` when they do not; and `None` when the chunk count hits the inspection bound.
pub(crate) fn tiff_jpeg_tables_conforming(bytes: &[u8], page: &TiffPage) -> Option<bool> {
    if page.compression != 7 {
        return Some(true);
    }
    let Some(tables) = crate::tiff_admission::jpeg_tables(bytes, page) else {
        return Some(true);
    };
    if !is_tables_only_jpeg_stream(tables) {
        return Some(false);
    }
    let chunks = crate::tiff_admission::chunks(bytes, page, JPEG_CHUNKS_LIMIT);
    if chunks.len() >= JPEG_CHUNKS_LIMIT {
        return None;
    }
    if chunks.is_empty() {
        return Some(false);
    }
    for (start, length) in chunks {
        let Some(chunk) = bytes.get(start..start.saturating_add(length).min(bytes.len())) else {
            return Some(false);
        };
        if !strip_has_frame_header(chunk) {
            return Some(false);
        }
    }
    Some(true)
}

fn be16_slice(bytes: &[u8], at: usize) -> Option<usize> {
    let hi = *bytes.get(at)?;
    let lo = *bytes.get(at.checked_add(1)?)?;
    Some(usize::from(u16::from_be_bytes([hi, lo])))
}

/// ITU-T T.81 Annex B.5 abbreviated table-specification datastream (`SOI`, zero or more
/// tables/misc segments, `EOI` at the end of the slice, with no `SOF`, `SOS`, or straddling
/// segment).
fn is_tables_only_jpeg_stream(tables: &[u8]) -> bool {
    if tables.get(..2) != Some(b"\xff\xd8") {
        return false;
    }
    let mut at = 2usize;
    loop {
        if tables.get(at) != Some(&0xFF) {
            return false;
        }
        while tables.get(at) == Some(&0xFF) {
            at += 1;
        }
        let Some(&code) = tables.get(at) else {
            return false;
        };
        at += 1;
        match code {
            0xD9 => return at == tables.len(),
            // Tables/miscellaneous markers per ITU-T T.81 Table B.1 / Figure B.2:
            // DHT (0xC4), DAC (0xCC), DQT (0xDB), DRI (0xDD), APP0..APP15 (0xE0..=0xEF), COM (0xFE).
            0xC4 | 0xCC | 0xDB | 0xDD | 0xE0..=0xEF | 0xFE => {
                let Some(len) = be16_slice(tables, at) else {
                    return false;
                };
                if len < 2 {
                    return false;
                }
                let Some(end) = at.checked_add(len) else {
                    return false;
                };
                if end > tables.len() {
                    return false;
                }
                at = end;
            }
            _ => return false,
        }
    }
}

/// Whether a single JPEG strip or tile independently starts with `SOI` and carries a complete
/// frame header (`SOF`) before `SOS`.
fn strip_has_frame_header(chunk: &[u8]) -> bool {
    if chunk.get(..2) != Some(b"\xff\xd8") {
        return false;
    }
    let mut at = 2usize;
    let mut has_sof = false;
    loop {
        if chunk.get(at) != Some(&0xFF) {
            return false;
        }
        while chunk.get(at) == Some(&0xFF) {
            at += 1;
        }
        let Some(&code) = chunk.get(at) else {
            return false;
        };
        at += 1;
        match code {
            0x01 | 0xD0..=0xD8 => continue,
            0x00 | 0xD9 => return false,
            0xDA => {
                let Some(len) = be16_slice(chunk, at) else {
                    return false;
                };
                if len < 2 {
                    return false;
                }
                let Some(end) = at.checked_add(len) else {
                    return false;
                };
                return has_sof && end <= chunk.len();
            }
            0xC0..=0xCF if !matches!(code, 0xC4 | 0xC8 | 0xCC) => {
                let Some(len) = be16_slice(chunk, at) else {
                    return false;
                };
                let Some(end) = at.checked_add(len) else {
                    return false;
                };
                if len < 8 || end > chunk.len() {
                    return false;
                }
                let Some(&components) = chunk.get(at + 7) else {
                    return false;
                };
                let Some(needed) = usize::from(components).checked_mul(3).and_then(|n| n.checked_add(8)) else {
                    return false;
                };
                if components == 0 || len < needed {
                    return false;
                }
                has_sof = true;
                at = end;
            }
            _ => {
                let Some(len) = be16_slice(chunk, at) else {
                    return false;
                };
                if len < 2 {
                    return false;
                }
                let Some(end) = at.checked_add(len) else {
                    return false;
                };
                if end > chunk.len() {
                    return false;
                }
                at = end;
            }
        }
    }
}

/// First SOF header seen in a spliced `JPEGTables` + chunk stream.
/// Only 1-, 3-, and 4-component frames decode through `zune-jpeg`, so at most four component
/// sampling-factor pairs are stored inline.
#[derive(Clone, Copy)]
struct FirstSof {
    marker: u8,
    precision: u8,
    width: u64,
    height: u64,
    components: u8,
    factors: [(u8, u8); 4],
    factor_len: usize,
}

/// Where a prefix marker walk stopped at the `JPEGTables` / strip splice boundary so each strip
/// can resume without rescanning any consumed prefix bytes (including `0xFF` fill runs).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
enum PrefixResume {
    /// Expect a marker (leading `0xFF`) at `at` (possibly past `prefix.len()` after skipping a
    /// straddling non-SOF segment).
    #[default]
    AtMarker,
    /// Already consumed one or more `0xFF` fill bytes up to `at == prefix.len()`; skip any
    /// further `0xFF` bytes in the strip and read the marker code.
    InFill,
    /// Already read marker `code`; `at` points immediately after `code` (the segment length or
    /// `SOS` header).
    AfterCode(u8),
}

/// Incremental state of a JPEG marker walk up to `SOS` / `EOI`.
#[derive(Clone, Copy, Default)]
struct JpegHeaderScan {
    first_sof: Option<FirstSof>,
    most_prog_coeffs: u64,
    scan_components: Option<u8>,
    resume: PrefixResume,
    done: bool,
    broken: bool,
}

impl JpegHeaderScan {
    fn held_coefficients(&self) -> u64 {
        let Some(sof) = &self.first_sof else { return 0 };
        if sof.precision != 8 {
            return 0;
        }
        let held = match sof.marker {
            0xC2 => true,
            0xC0 | 0xC1 => self.scan_components.is_some_and(|s| s < sof.components),
            _ => false,
        };
        if !held {
            return 0;
        }
        let (mut hmax, mut vmax) = (1u64, 1u64);
        for &(fh, fv) in &sof.factors[..sof.factor_len] {
            hmax = hmax.max(u64::from(fh));
            vmax = vmax.max(u64::from(fv));
        }
        let mcus = sof.width.div_ceil(8 * hmax).saturating_mul(sof.height.div_ceil(8 * vmax));
        let mut total = 0u64;
        for &(fh, fv) in &sof.factors[..sof.factor_len] {
            total = total.saturating_add(mcus.saturating_mul(u64::from(fh)).saturating_mul(u64::from(fv)).saturating_mul(64 * 2));
        }
        total
    }

    fn finish(&self) -> Option<(u64, u64, u64, u64)> {
        let sof = self.first_sof.as_ref()?;
        let channels = match sof.components {
            1 | 3 | 4 => u64::from(sof.components),
            _ => return None,
        };
        let mut most = self.most_prog_coeffs;
        if self.broken {
            let mcus = sof.width.div_ceil(32).saturating_mul(sof.height.div_ceil(32));
            most = most.max(mcus.saturating_mul(2 * 64 * 16 * 4));
        }
        Some((sof.width, sof.height, channels, most.max(self.held_coefficients())))
    }
}

/// Two-slice view over `prefix ++ suffix` without copying `prefix` per strip.
struct Spliced<'a> {
    prefix: &'a [u8],
    suffix: &'a [u8],
}

impl Spliced<'_> {
    fn len(&self) -> usize {
        self.prefix.len().saturating_add(self.suffix.len())
    }

    fn get(&self, at: usize) -> Option<u8> {
        if let Some(&b) = self.prefix.get(at) { Some(b) } else { self.suffix.get(at - self.prefix.len()).copied() }
    }

    fn be16(&self, at: usize) -> Option<usize> {
        Some(usize::from(u16::from_be_bytes([self.get(at)?, self.get(at.checked_add(1)?)?])))
    }
}

fn read_first_sof(stream: &Spliced<'_>, marker: u8, seg_start: usize, seg_len: usize) -> Option<FirstSof> {
    if seg_len < 6 {
        return None;
    }
    let precision = stream.get(seg_start)?;
    let height = u64::from(u16::from_be_bytes([stream.get(seg_start + 1)?, stream.get(seg_start + 2)?]));
    let width = u64::from(u16::from_be_bytes([stream.get(seg_start + 3)?, stream.get(seg_start + 4)?]));
    let components = stream.get(seg_start + 5)?;
    let pairs = usize::from(components).min((seg_len - 6) / 3).min(4);
    let mut factors = [(0u8, 0u8); 4];
    for (idx, slot) in factors.iter_mut().enumerate().take(pairs) {
        let f = stream.get(seg_start + 6 + idx * 3 + 1)?;
        *slot = (f >> 4, f & 15);
    }
    Some(FirstSof { marker, precision, width, height, components, factors, factor_len: pairs })
}

fn read_progressive_coefficients(stream: &Spliced<'_>, seg_start: usize, seg_len: usize) -> Option<u64> {
    if seg_len < 6 {
        return None;
    }
    let height = u64::from(u16::from_be_bytes([stream.get(seg_start + 1)?, stream.get(seg_start + 2)?]));
    let width = u64::from(u16::from_be_bytes([stream.get(seg_start + 3)?, stream.get(seg_start + 4)?]));
    let n = usize::from(stream.get(seg_start + 5)?);
    let needed = 6usize.checked_add(n.checked_mul(3)?)?;
    if seg_len < needed {
        return None;
    }
    let (mut hmax, mut vmax) = (1u64, 1u64);
    for idx in 0..n {
        let f = stream.get(seg_start + 6 + idx * 3 + 1)?;
        let (h, v) = (u64::from(f >> 4).clamp(1, 4), u64::from(f & 15).clamp(1, 4));
        hmax = hmax.max(h);
        vmax = vmax.max(v);
    }
    let mcus = width.div_ceil(8 * hmax).saturating_mul(height.div_ceil(8 * vmax));
    let mut total = 0u64;
    for idx in 0..n {
        let f = stream.get(seg_start + 6 + idx * 3 + 1)?;
        let (h, v) = (u64::from(f >> 4).clamp(1, 4), u64::from(f & 15).clamp(1, 4));
        total = total.saturating_add(mcus.saturating_mul(2 * 64 * h * v));
    }
    Some(total)
}

/// Walk the shared `JPEGTables` prefix (without its trailing two bytes) once, stopping before any
/// marker or segment that extends past `prefix.len()` so each strip can resume from that point.
fn walk_jpeg_prefix(prefix: &[u8]) -> (usize, JpegHeaderScan) {
    let mut scan = JpegHeaderScan::default();
    if prefix.len() < 2 {
        return (2, scan);
    }
    if &prefix[..2] != b"\xff\xd8" {
        scan.done = true;
        scan.broken = true;
        return (2, scan);
    }
    let stream = Spliced { prefix, suffix: &[] };
    let at = walk_jpeg_markers(&stream, 2, &mut scan, true);
    (at, scan)
}

fn finish_spliced_jpeg(prefix: &[u8], suffix: &[u8], resume_at: usize, prefix_scan: &JpegHeaderScan) -> Option<(u64, u64, u64, u64)> {
    let stream = Spliced { prefix, suffix };
    if prefix.len() < 2 && (stream.get(0) != Some(0xff) || stream.get(1) != Some(0xd8)) {
        return None;
    }
    if prefix_scan.done {
        return prefix_scan.finish();
    }
    let mut scan = *prefix_scan;
    walk_jpeg_markers(&stream, resume_at, &mut scan, false);
    scan.finish()
}

/// Walk markers in `stream` from `at`. When `prefix_only` is true, any marker, fill run, or
/// segment that needs bytes past `stream.len()` records its resume state in `scan.resume` and
/// returns the offset to resume from once a strip is spliced on, without rewinding over already
/// consumed `0xFF` fill bytes.
fn walk_jpeg_markers(stream: &Spliced<'_>, mut at: usize, scan: &mut JpegHeaderScan, prefix_only: bool) -> usize {
    let total = stream.len();
    while !scan.done {
        let code = match scan.resume {
            PrefixResume::AfterCode(code) => {
                scan.resume = PrefixResume::AtMarker;
                code
            }
            PrefixResume::AtMarker => {
                let Some(first) = stream.get(at) else {
                    if !prefix_only {
                        scan.broken = true;
                        scan.done = true;
                    }
                    return at;
                };
                if first != 0xFF {
                    scan.broken = true;
                    scan.done = true;
                    return at;
                }
                while stream.get(at) == Some(0xFF) {
                    at += 1;
                }
                let Some(code) = stream.get(at) else {
                    if !prefix_only {
                        scan.broken = true;
                        scan.done = true;
                    } else {
                        scan.resume = PrefixResume::InFill;
                    }
                    return at;
                };
                at += 1;
                code
            }
            PrefixResume::InFill => {
                scan.resume = PrefixResume::AtMarker;
                while stream.get(at) == Some(0xFF) {
                    at += 1;
                }
                let Some(code) = stream.get(at) else {
                    if !prefix_only {
                        scan.broken = true;
                        scan.done = true;
                    } else {
                        scan.resume = PrefixResume::InFill;
                    }
                    return at;
                };
                at += 1;
                code
            }
        };
        match code {
            0xD8 | 0x01 | 0xD0..=0xD7 => continue,
            0xD9 => {
                scan.done = true;
                return at;
            }
            0xDA => {
                let ns_at = at.saturating_add(2);
                if prefix_only && ns_at >= total {
                    scan.resume = PrefixResume::AfterCode(code);
                    return at;
                }
                scan.scan_components = stream.get(ns_at);
                scan.done = true;
                return at;
            }
            _ => {}
        }
        let Some(len) = stream.be16(at) else {
            if !prefix_only {
                scan.broken = true;
                scan.done = true;
            } else {
                scan.resume = PrefixResume::AfterCode(code);
            }
            return at;
        };
        if len < 2 {
            scan.broken = true;
            scan.done = true;
            return at;
        }
        let Some(end) = at.checked_add(len) else {
            scan.broken = true;
            scan.done = true;
            return at;
        };
        let is_sof = matches!(code, 0xC0..=0xCF) && !matches!(code, 0xC4 | 0xC8 | 0xCC);
        if end > total {
            if prefix_only {
                // A non-SOF segment whose length is already known can be skipped straight into the
                // strip in O(1); a straddling SOF resumes right after its marker code once the
                // strip supplies its tail, without rescanning any preceding 0xFF fill bytes.
                if is_sof {
                    scan.resume = PrefixResume::AfterCode(code);
                    return at;
                }
                return end;
            }
            scan.broken = true;
            scan.done = true;
            return at;
        }
        let seg_start = at + 2;
        let seg_len = len - 2;
        if is_sof && scan.first_sof.is_none() {
            scan.first_sof = read_first_sof(stream, code, seg_start, seg_len);
        }
        if matches!(code, 0xC2 | 0xC6 | 0xCA | 0xCE) {
            match read_progressive_coefficients(stream, seg_start, seg_len) {
                Some(held) => scan.most_prog_coeffs = scan.most_prog_coeffs.max(held),
                None => {
                    scan.broken = true;
                    scan.done = true;
                    return at;
                }
            }
        }
        at = end;
    }
    at
}

fn webp(bytes: &[u8], width: u32, height: u32) -> u64 {
    // The shared allocation probe already covers the coded frames and canvas.
    let blocks = u64::from(width).div_ceil(16) * u64::from(height).div_ceil(16);
    // VP8's Y/U/V planes use 16×16 + 2×8×8 bytes per block, plus block state
    // and predictor borders. VP8L/ALPH have a color cache, live Huffman/tree
    // and code-length tables, transform and entropy images, plus coded data.
    (128 * KIB).saturating_add(blocks.saturating_mul(512)).saturating_add((bytes.len() as u64).saturating_mul(8))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn single_slice_scan(bytes: &[u8]) -> Option<(u64, u64, u64, u64)> {
        let (resume_at, prefix_scan) = walk_jpeg_prefix(bytes);
        finish_spliced_jpeg(bytes, &[], resume_at, &prefix_scan)
    }

    #[test]
    fn jpeg_prefix_resume_preserves_fill_position_and_marker_state() {
        let sof2_body: &[u8] = &[0, 11, 8, 0, 64, 0, 64, 1, 1, 0x11, 0];
        let sos: &[u8] = &[0xff, 0xda, 0, 8, 1, 1, 0, 0, 63, 0];
        let fill = vec![0xffu8; 32];

        // 1. A 0xFF fill run reaching the prefix boundary must save `resume_at == prefix.len()`
        //    rather than rewinding before the fill run, and resuming must handle both an
        //    immediate marker code in the strip and further 0xFF fill bytes in the strip.
        let prefix_fill = [&[0xff, 0xd8][..], &fill].concat();
        let (resume_at, prefix_scan) = walk_jpeg_prefix(&prefix_fill);
        assert_eq!(resume_at, prefix_fill.len(), "resume must not rewind across the prefix 0xFF fill run");

        let suffix_direct = [&[0xc2][..], sof2_body, sos].concat();
        let expected_direct = single_slice_scan(&[prefix_fill.as_slice(), &suffix_direct].concat());
        assert!(expected_direct.is_some());
        assert_eq!(finish_spliced_jpeg(&prefix_fill, &suffix_direct, resume_at, &prefix_scan), expected_direct);

        let suffix_more_fill = [&[0xff, 0xff, 0xc2][..], sof2_body, sos].concat();
        let expected_more_fill = single_slice_scan(&[prefix_fill.as_slice(), &suffix_more_fill].concat());
        assert_eq!(finish_spliced_jpeg(&prefix_fill, &suffix_more_fill, resume_at, &prefix_scan), expected_more_fill);
        assert_eq!(finish_spliced_jpeg(&prefix_fill, &[], resume_at, &prefix_scan), None);

        // 2. Marker code immediately after a long fill run, with 0 or 1 length bytes in prefix,
        //    must resume after the fill run and parse the straddling SOF2 accurately.
        let prefix_after_code = [&[0xff, 0xd8][..], &fill, &[0xc2]].concat();
        let (resume_code, scan_code) = walk_jpeg_prefix(&prefix_after_code);
        assert_eq!(resume_code, prefix_after_code.len());
        let suffix_after_code = [sof2_body, sos].concat();
        assert_eq!(
            finish_spliced_jpeg(&prefix_after_code, &suffix_after_code, resume_code, &scan_code),
            single_slice_scan(&[prefix_after_code.as_slice(), &suffix_after_code].concat())
        );

        let prefix_one_len_byte = [&[0xff, 0xd8][..], &fill, &[0xc2, 0x00]].concat();
        let (resume_len, scan_len) = walk_jpeg_prefix(&prefix_one_len_byte);
        assert_eq!(resume_len, prefix_one_len_byte.len() - 1);
        let suffix_one_len_byte = [&sof2_body[1..], sos].concat();
        assert_eq!(
            finish_spliced_jpeg(&prefix_one_len_byte, &suffix_one_len_byte, resume_len, &scan_len),
            single_slice_scan(&[prefix_one_len_byte.as_slice(), &suffix_one_len_byte].concat())
        );

        // 3. Straddling SOF2 body after a long fill run must resume at the SOF length, not before
        //    the fill run.
        let prefix_sof_straddle = [&[0xff, 0xd8][..], &fill, &[0xc2], &sof2_body[..5]].concat();
        let (resume_sof, scan_sof) = walk_jpeg_prefix(&prefix_sof_straddle);
        assert_eq!(resume_sof, 2 + fill.len() + 1);
        let suffix_sof_straddle = [&sof2_body[5..], sos].concat();
        assert_eq!(
            finish_spliced_jpeg(&prefix_sof_straddle, &suffix_sof_straddle, resume_sof, &scan_sof),
            single_slice_scan(&[prefix_sof_straddle.as_slice(), &suffix_sof_straddle].concat())
        );

        // 4. Straddling SOS after a long fill run must resume after the fill run and still read
        //    scan_components (`Ns = 1 < 3`) for a multi-scan baseline frame.
        let sof0_3comp: &[u8] = &[0xff, 0xc0, 0, 17, 8, 0, 64, 0, 64, 3, 1, 0x11, 0, 2, 0x11, 0, 3, 0x11, 0];
        let prefix_sos = [&[0xff, 0xd8][..], sof0_3comp, &fill, &[0xda, 0x00]].concat();
        let (resume_sos, scan_sos) = walk_jpeg_prefix(&prefix_sos);
        assert_eq!(resume_sos, 2 + sof0_3comp.len() + fill.len() + 1);
        let suffix_sos: &[u8] = &[8, 1, 1, 0, 0, 63, 0];
        let expected_sos = single_slice_scan(&[prefix_sos.as_slice(), suffix_sos].concat());
        assert!(expected_sos.is_some_and(|(_, _, c, coeffs)| c == 3 && coeffs > 0));
        assert_eq!(finish_spliced_jpeg(&prefix_sos, suffix_sos, resume_sos, &scan_sos), expected_sos);
    }
}
