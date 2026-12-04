use wordcraft_geom::picture::Refusal;

use super::{
    Affine, Arc, Document, Draw, FontDb, HashMap, Item, Mutex, Page, Picture, Pixmap, PlacedItem, RenderContext, Seg, Shape, Weak, kurbo, peniko,
};
use craft_metafile::{ClipPath, Tile};
use std::collections::HashSet;

/// Upper bound on the bytes the two decoded-media caches keep together (about 256 MB), half each;
/// past its half a cache starts over.
pub(crate) const CACHE_BYTES: usize = 256 * 1024 * 1024 / 2;

/// Upper bound on cached entries per cache.
const CACHE_ENTRIES: usize = 256;

/// Decoded media by media key, shared across renders, with an approximate byte budget. An entry knows
/// its source allocation weakly: a hit needs the same allocation, whose address can't be reused while
/// the entry lives, and the source bytes are still freed with the document.
pub(crate) struct MediaCache<T> {
    pub(crate) map: HashMap<String, Entry<T>>,
    pub(crate) bytes: usize,
    clock: u64,
}

impl<T> Default for MediaCache<T> {
    fn default() -> Self {
        Self { map: HashMap::new(), bytes: 0, clock: 0 }
    }
}

pub(crate) struct Entry<T> {
    src: Weak<Vec<u8>>,
    val: T,
    size: usize,
    stamp: u64,
}

impl<T: Clone> MediaCache<T> {
    pub(crate) fn get(&mut self, key: &str, src: &Arc<Vec<u8>>) -> Option<T> {
        let hit = self.map.get(key).is_some_and(|e| std::ptr::eq(e.src.as_ptr(), Arc::as_ptr(src)));
        if hit {
            self.clock = self.clock.wrapping_add(1);
            let stamp = self.clock;
            if let Some(e) = self.map.get_mut(key) {
                e.stamp = stamp;
                return Some(e.val.clone());
            }
        }
        // Reclaim dead entry immediately if its source document/allocation is gone.
        if self.map.get(key).is_some_and(|e| e.src.strong_count() == 0)
            && let Some(dead) = self.map.remove(key)
        {
            self.bytes = self.bytes.saturating_sub(dead.size);
        }
        None
    }

    /// Reclaims decoded media whose source allocations have already been dropped.
    fn prune_dead(&mut self) {
        let bytes = &mut self.bytes;
        self.map.retain(|_, e| {
            let alive = e.src.strong_count() > 0;
            if !alive {
                *bytes = bytes.saturating_sub(e.size);
            }
            alive
        });
    }

    /// Stores `val` (about `size` bytes) for `src`, reclaiming dropped sources and evicting
    /// least-recently-used entries incrementally within the entry and byte caps.
    pub(crate) fn insert(&mut self, key: &str, src: &Arc<Vec<u8>>, val: T, size: usize) {
        if size > CACHE_BYTES {
            return;
        }
        if let Some(old) = self.map.remove(key) {
            self.bytes = self.bytes.saturating_sub(old.size);
        }
        if self.map.len() >= CACHE_ENTRIES || self.bytes.saturating_add(size) > CACHE_BYTES {
            self.prune_dead();
        }
        while self.map.len() >= CACHE_ENTRIES || self.bytes.saturating_add(size) > CACHE_BYTES {
            let Some(oldest) = self.map.iter().min_by_key(|(_, e)| e.stamp).map(|(k, _)| k.clone()) else {
                break;
            };
            if let Some(removed) = self.map.remove(&oldest) {
                self.bytes = self.bytes.saturating_sub(removed.size);
            }
        }
        if self.map.capacity() > self.map.len().saturating_mul(4).max(32) {
            self.map.shrink_to(self.map.len().saturating_mul(2).max(16));
        }
        self.clock = self.clock.wrapping_add(1);
        let stamp = self.clock;
        self.map.insert(key.to_string(), Entry { src: Arc::downgrade(src), val, size, stamp });
        self.bytes = self.bytes.saturating_add(size);
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A decoded picture, or why it isn't drawn.
pub(crate) type Decoded = Result<Arc<Pixmap>, Refusal>;

fn images() -> &'static Mutex<MediaCache<Decoded>> {
    static C: std::sync::OnceLock<Mutex<MediaCache<Decoded>>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(MediaCache::default()))
}

fn vectors() -> &'static Mutex<MediaCache<Option<Arc<Vector>>>> {
    static C: std::sync::OnceLock<Mutex<MediaCache<Option<Arc<Vector>>>>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(MediaCache::default()))
}

/// Largest side (pixels) a document picture may decode to: what a `Pixmap` can hold (`u16`
/// sides, which [`premul_pixmap`] enforces after decoding). Applying it as a decode limit rejects
/// a small file that declares a bigger image at header time, before anything is allocated.
const MAX_DECODE_SIDE: u32 = u16::MAX as u32;

/// Decode an encoded image to a premultiplied pixmap. The dimension limit above and the default
/// allocation cap (512 MB, what `load_from_memory` applied) bound the decode during paint.
pub fn decode_pixmap(bytes: &[u8]) -> Option<Pixmap> {
    decode_pixmap_fx(bytes, wordcraft_doc::picfx::PicFx::default())
}

/// [`decode_pixmap`] with a picture's brightness and contrast applied (#1711, #1766), under the
/// same decode limits.
pub fn decode_pixmap_fx(bytes: &[u8], fx: wordcraft_doc::picfx::PicFx) -> Option<Pixmap> {
    decode_pixmap_checked(bytes, fx).ok()
}

/// [`decode_pixmap_fx`], with why a picture isn't decoded (#5637).
fn decode_pixmap_checked(bytes: &[u8], fx: wordcraft_doc::picfx::PicFx) -> Result<Pixmap, Refusal> {
    // The shared probe also charges what the decoder holds beside its output (#3644).
    let probe = wordcraft_geom::picture::probe(bytes)?;
    if !probe.fits(wordcraft_geom::MAX_DECODED_BYTES) {
        return Err(Refusal::TooLarge { width: probe.width, height: probe.height });
    }
    decode_pixmap_within(bytes, fx, wordcraft_geom::MAX_DECODED_BYTES)
}

/// [`decode_pixmap_fx`] with an explicit RGBA byte budget (a small one in tests), and why a
/// picture isn't decoded: a decoder that runs past the budget keeps its "too large" refusal.
pub(crate) fn decode_pixmap_within(bytes: &[u8], fx: wordcraft_doc::picfx::PicFx, budget: u64) -> Result<Pixmap, Refusal> {
    // The decision to draw or not is the shared one (`wordcraft_geom::picture`), the one strict
    // export checks with.
    let decoded = wordcraft_geom::picture::decode_for_drawing(bytes, budget, MAX_DECODE_SIDE);
    if let Err(wordcraft_geom::picture::Refusal::TooLarge { width, height }) = &decoded {
        // Logged once a picture: its refusal is cached with it (`pixmap_for`).
        log::warn!("a {width}×{height} picture needs more than {budget} bytes to decode: it is not drawn (in the text, a grey box takes its place)");
    }
    premul_image(decoded?, fx).ok_or_else(|| Refusal::Broken("it could not be decoded".into()))
}

/// A decoded picture as a premultiplied pixmap with `fx` applied, in one pass from the decoder's
/// own 8-bit layout (gray, gray and alpha, RGB, RGBA), so an opaque photo isn't first widened
/// to RGBA. Other layouts go through RGBA8. The same pixels as [`premul_pixmap`] of the RGBA8
/// picture with `fx` applied; None as there.
pub(crate) fn premul_image(img: image::DynamicImage, fx: wordcraft_doc::picfx::PicFx) -> Option<Pixmap> {
    use image::DynamicImage as D;
    use vello_cpu::color::PremulRgba8;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 || w > u16::MAX as u32 || h > u16::MAX as u32 {
        return None;
    }
    let n = w as usize * h as usize;
    let t: [u8; 256] = if fx.changes_pixels() { fx.table() } else { std::array::from_fn(|i| i as u8) };
    let t = |c: u8| t[usize::from(c)];
    let opaque = |r: u8, g: u8, b: u8| PremulRgba8 { r: t(r), g: t(g), b: t(b), a: 255 };
    let premul = |r: u8, g: u8, b: u8, a: u8| {
        let m = |c: u8| ((u16::from(t(c)) * u16::from(a) + 127) / 255) as u8;
        PremulRgba8 { r: m(r), g: m(g), b: m(b), a }
    };
    let data: Vec<PremulRgba8> = match img {
        D::ImageRgb8(b) => b.as_raw().as_chunks::<3>().0.iter().take(n).map(|p| opaque(p[0], p[1], p[2])).collect(),
        D::ImageLuma8(b) => b.as_raw().iter().take(n).map(|&l| opaque(l, l, l)).collect(),
        D::ImageLumaA8(b) => b.as_raw().as_chunks::<2>().0.iter().take(n).map(|p| premul(p[0], p[0], p[0], p[1])).collect(),
        D::ImageRgba8(b) => b.as_raw().as_chunks::<4>().0.iter().take(n).map(|p| premul(p[0], p[1], p[2], p[3])).collect(),
        other => other.into_rgba8().as_raw().as_chunks::<4>().0.iter().take(n).map(|p| premul(p[0], p[1], p[2], p[3])).collect(),
    };
    (data.len() == n).then(|| Pixmap::from_parts(data, w as u16, h as u16))
}

/// A premultiplied pixmap from straight RGBA8 rows. None for empty, oversized or mis-sized input
/// (the pixmap constructor asserts the length).
pub(crate) fn premul_pixmap(w: u32, h: u32, rgba: &[u8]) -> Option<Pixmap> {
    if w == 0 || h == 0 || w > u16::MAX as u32 || h > u16::MAX as u32 {
        return None;
    }
    if rgba.len() != (w as usize * h as usize).saturating_mul(4) {
        return None;
    }
    let data: Vec<vello_cpu::color::PremulRgba8> = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            let a = p[3] as u16;
            let m = |c: u8| ((c as u16 * a + 127) / 255) as u8;
            vello_cpu::color::PremulRgba8 { r: m(p[0]), g: m(p[1]), b: m(p[2]), a: p[3] }
        })
        .collect();
    Some(Pixmap::from_parts(data, w as u16, h as u16))
}

/// Pixel size of an encoded image.
pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
    wordcraft_geom::picture::dimensions(bytes)
}

/// The natural size in points of a Windows Metafile or Enhanced Metafile picture, and the file
/// extension it is stored under (`"wmf"` or `"emf"`), or None for anything else (#802). Very large
/// frames are scaled down to 22 inches on the longer side, keeping the shape.
pub fn metafile_size(bytes: &[u8]) -> Option<(f32, f32, &'static str)> {
    if !craft_metafile::is_metafile(bytes) {
        return None;
    }
    // The frame comes from the header where the file has one, so no bitmap is decoded for it.
    let (w, h) = craft_metafile::size(bytes).ok()?;
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return None;
    }
    let k = (1584.0 / w.max(h)).min(1.0);
    // An EMF starts with its header record, type 1.
    let ext = if bytes.get(..4) == Some(&[1, 0, 0, 0]) { "emf" } else { "wmf" };
    Some((w * k, h * k, ext))
}

/// A metafile (WMF/EMF/EMF+) picture, parsed once. The geometry comes placed by the metafile crate;
/// the bitmaps and pattern tiles are pixmaps, one per picture item (None for paths, text and
/// undecodable bitmaps). Fills that share a tile share its pixmap. `averages` holds each pattern
/// fill's tile average color (transparent for other items), computed once a tile.
pub(crate) struct Vector {
    pic: Picture,
    pixmaps: Vec<Option<Arc<Pixmap>>>,
    averages: Vec<[u8; 4]>,
}

impl Vector {
    /// Approximate memory held: pixels (a tile shared by several fills once), path segments and the
    /// per-item bookkeeping.
    pub(crate) fn bytes(&self) -> usize {
        let mut seen: HashSet<*const Pixmap> = HashSet::new();
        let px: usize = self.pixmaps.iter().flatten().filter(|p| seen.insert(Arc::as_ptr(p))).map(|p| bitmap_bytes(p)).sum();
        px.saturating_add(self.averages.capacity() * 4).saturating_add(geometry_bytes(&self.pic))
    }
}

/// Memory held by one decoded bitmap: its pixels plus the pixmap and its `Arc` header.
fn bitmap_bytes(p: &Pixmap) -> usize {
    usize::from(p.width()) * usize::from(p.height()) * 4 + std::mem::size_of::<Pixmap>() + 2 * std::mem::size_of::<usize>()
}

/// Approximate memory held by a picture's items: path segments and text (charged by capacity, as a
/// parsed vector keeps its growth slack), the item itself (a bitmap
/// item stays in the list after its pixels move out), a path's dash array, a text's boxed record and
/// font name, the pixmap slot kept for it, a pattern's path
/// and tile, and every item's clip rectangles and clip paths. Tiles and clip paths are shared between
/// the items that use them, so each is charged once.
pub(crate) fn geometry_bytes(pic: &Picture) -> usize {
    let slot = std::mem::size_of::<Option<Arc<Pixmap>>>();
    let seg = std::mem::size_of::<Seg>();
    let mut tiles: HashSet<*const Tile> = HashSet::new();
    let mut clip_paths: HashSet<*const ClipPath> = HashSet::new();
    let mut total = 0usize;
    for it in &pic.items {
        let (region, clips): (&Option<Vec<[f32; 4]>>, &[Arc<ClipPath>]) = match it {
            Item::Path { region, clips, .. } | Item::Bitmap { region, clips, .. } | Item::Pattern { region, clips, .. } => (region, clips),
            Item::Text(t) => (&t.region, &t.clips),
        };
        let own = match it {
            Item::Path { segs, line, .. } => (segs.capacity() * seg).saturating_add(line.dash.capacity() * std::mem::size_of::<f32>()),
            Item::Bitmap { .. } => 0,
            Item::Pattern { segs, tile, .. } => {
                let tile_bytes = if tiles.insert(Arc::as_ptr(tile)) { tile.rgba.len().saturating_add(std::mem::size_of::<Tile>()) } else { 0 };
                (segs.capacity() * seg).saturating_add(tile_bytes)
            }
            Item::Text(t) => {
                std::mem::size_of::<craft_metafile::Text>() + t.text.len() + t.dx.len() * std::mem::size_of::<f32>() + t.font.family.len()
            }
        };
        let region_bytes = region.as_ref().map_or(0, |r| r.len() * std::mem::size_of::<[f32; 4]>());
        let clip_bytes: usize = clips
            .iter()
            .map(|c| {
                let arc = std::mem::size_of::<usize>() * 2 + std::mem::size_of::<Arc<ClipPath>>();
                if clip_paths.insert(Arc::as_ptr(c)) { arc + std::mem::size_of::<ClipPath>() + c.segs.capacity() * seg } else { arc }
            })
            .sum();
        total = total.saturating_add(slot + std::mem::size_of::<Item>()).saturating_add(own).saturating_add(region_bytes).saturating_add(clip_bytes);
    }
    total
}

/// The metafile picture for a media key. None when the bytes are not a metafile or do not parse, so
/// the caller falls back to the raster path (and the grey box).
pub(crate) fn vector_for(doc: &Document, key: &str) -> Option<Arc<Vector>> {
    let bytes = doc.media.get(key)?;
    if !craft_metafile::is_metafile(bytes) {
        return None;
    }
    if let Some(v) = lock(vectors()).get(key, bytes) {
        return v;
    }
    let v = build_vector(bytes).map(Arc::new);
    if v.is_none() {
        log::warn!("picture `{key}` is a metafile that could not be read");
    }
    let size = v.as_ref().map_or(0, |v| v.bytes());
    lock(vectors()).insert(key, bytes, v.clone(), size);
    v
}

/// Parses a metafile and decodes its bitmaps and pattern tiles. None when the picture has no
/// usable size.
pub(crate) fn build_vector(bytes: &[u8]) -> Option<Vector> {
    let mut pic = craft_metafile::parse(bytes).ok()?;
    if !pic.has_size() {
        return None;
    }
    // The pixels move into the pixmaps; the picture keeps only the geometry. A tile shared by
    // several fills is converted and averaged once. Only the bitmaps are fitted to the cache: a
    // tile is small and stays as it is, but counts against the budget.
    let mut tiles: HashMap<usize, (Option<Arc<Pixmap>>, [u8; 4])> = HashMap::new();
    let mut tile_bytes = 0usize;
    let mut bitmaps: Vec<Option<Pixmap>> = Vec::with_capacity(pic.items.len());
    let mut averages: Vec<[u8; 4]> = Vec::with_capacity(pic.items.len());
    let mut patterns: Vec<Option<Arc<Pixmap>>> = Vec::with_capacity(pic.items.len());
    for it in pic.items.iter_mut() {
        if let Item::Pattern { tile, .. } = it {
            let key = Arc::as_ptr(tile) as usize;
            let fresh = !tiles.contains_key(&key);
            let (pm, avg) = tiles
                .entry(key)
                .or_insert_with(|| {
                    (premul_pixmap(tile.width, tile.height, &tile.rgba).map(Arc::new), wordcraft_layout::metafile_average_color(&tile.rgba))
                })
                .clone();
            if fresh {
                tile_bytes = tile_bytes.saturating_add(pm.as_ref().map_or(0, |p| bitmap_bytes(p)));
            }
            bitmaps.push(None);
            patterns.push(pm);
            averages.push(avg);
        } else {
            bitmaps.push(it.take_pixels().and_then(|(w, h, px)| premul_pixmap(w, h, &px)));
            patterns.push(None);
            averages.push([0; 4]);
        }
    }
    let bitmaps = fit_cache(bitmaps, geometry_bytes(&pic).saturating_add(tile_bytes));
    let pixmaps = bitmaps.into_iter().zip(patterns).map(|(b, t)| b.map(Arc::new).or(t)).collect();
    Some(Vector { pic, pixmaps, averages })
}

/// The bitmaps of a metafile at a size its whole picture is kept in the cache. When geometry and
/// bitmaps together are past the cache budget (a metafile with a 6000 x 6000 bitmap is 144 MB), the
/// cache would refuse the picture and every repaint would parse and decode the file again, so the
/// bitmaps are box-averaged down to an eighth of the budget between them, in proportion to their
/// size, as large raster pictures are (#3665, which uses half). An eighth because the cache starts
/// over when full: several huge pictures on screen together must fit side by side, and not clear
/// the small ones with them. Geometry that is itself an eighth or more still leaves the bitmaps a
/// sixteenth, as long as the whole budget has room for it. A picture that still cannot fit after shrinking stays uncached,
/// as before. Pictures within the budget keep their full resolution. Printing (`render_page`) draws
/// the shrunk bitmaps too, as it does large raster pictures; PDF export parses the metafile itself
/// and is unaffected.
pub(crate) fn fit_cache(mut pixmaps: Vec<Option<Pixmap>>, geometry: usize) -> Vec<Option<Pixmap>> {
    let pixels = |p: &Pixmap| usize::from(p.width()) * usize::from(p.height()) * 4;
    let total: usize = pixmaps.iter().flatten().map(pixels).sum();
    let fixed: usize = pixmaps.iter().flatten().map(|p| bitmap_bytes(p) - pixels(p)).sum();
    if total.saturating_add(fixed).saturating_add(geometry) <= CACHE_BYTES {
        return pixmaps;
    }
    // The bitmaps get what is left of an eighth, but never less than a sixteenth (so the allowance does
    // not drop to nothing as geometry reaches the eighth) and never more than the whole budget leaves.
    let target = CACHE_BYTES / 8;
    let allowance = target.saturating_sub(geometry).max(target / 2).min(CACHE_BYTES.saturating_sub(geometry));
    let room = allowance.saturating_sub(fixed) / 4;
    for pm in pixmaps.iter_mut().flatten() {
        // This bitmap's share of the pixels that fit.
        let share = (room as u128 * pixels(pm) as u128 / total.max(1) as u128) as u64;
        if let Some(small) = shrink(pm, share) {
            *pm = small;
        }
    }
    pixmaps
}

fn rgba_color(c: [u8; 4]) -> peniko::Color {
    peniko::Color::from_rgba8(c[0], c[1], c[2], c[3])
}

/// Pattern tiles smaller than this (device pixels on both sides) are drawn as the tile's average
/// color: a sub-pixel pattern would only alias.
const MIN_TILE_PX: f64 = 1.5;

/// Draws a metafile picture into `r` (page points): fills and strokes in page space (so strokes keep
/// their width under non-uniform scaling), bitmaps stretched (or turned by their transform),
/// pattern fills tiled, each item inside its clip region and clip paths, all clipped to `r` and
/// faded by `alpha`. Strokes take the pen's caps, joins and dashes and are at least one device
/// pixel wide, so cosmetic (width 0) pens show as hairlines at any zoom.
pub(crate) fn draw_vector(ctx: &mut RenderContext, v: &Vector, r: &kurbo::Rect, crop: &[f32; 4], alpha: f32, view: Affine) {
    ctx.set_transform(view);
    let alpha = if alpha.is_finite() { alpha.clamp(0.0, 1.0) } else { 1.0 };
    let faded = alpha < 1.0;
    if faded {
        ctx.push_opacity_layer(alpha);
    }
    ctx.push_clip_layer(&r.to_path(0.1));
    let pixel = device_pixel(view);
    for it in v.pic.place(*r, wordcraft_layout::crop_sides(*crop)) {
        match it {
            PlacedItem::Path { path, fill, stroke, line, even_odd, region, clips } => clipped(ctx, region.as_deref(), &clips, |ctx| {
                if let Some(f) = fill {
                    ctx.set_paint(rgba_color(f));
                    ctx.set_fill_rule(if even_odd { peniko::Fill::EvenOdd } else { peniko::Fill::NonZero });
                    ctx.fill_path(&path);
                }
                if let Some((s, w)) = stroke {
                    ctx.set_paint(rgba_color(s));
                    ctx.set_stroke(pen(w, pixel, &line, &path));
                    ctx.stroke_path(&path);
                }
            }),
            PlacedItem::Bitmap { index, rect, transform, region, clips } => clipped(ctx, region.as_deref(), &clips, |ctx| {
                let Some(Some(pm)) = v.pixmaps.get(index) else { return };
                let (pw, ph) = (pm.width().max(1) as f64, pm.height().max(1) as f64);
                ctx.set_paint(vello_cpu::Image {
                    image: vello_cpu::ImageSource::Pixmap(pm.clone()),
                    sampler: peniko::ImageSampler::default().with_quality(peniko::ImageQuality::Medium),
                });
                let c = transform.as_coeffs();
                // Upright and not mirrored: the bitmap fills `rect`.
                if c[1] == 0.0 && c[2] == 0.0 && c[0] > 0.0 && c[3] > 0.0 {
                    ctx.set_paint_transform(Affine::translate((rect.x0, rect.y0)) * Affine::scale_non_uniform(rect.width() / pw, rect.height() / ph));
                    ctx.fill_rect(&rect);
                } else {
                    // A turned, skewed or mirrored bitmap: `transform` maps the unit square onto its place.
                    ctx.set_paint_transform(transform * Affine::scale_non_uniform(1.0 / pw, 1.0 / ph));
                    ctx.fill_path(&(transform * kurbo::Rect::new(0.0, 0.0, 1.0, 1.0).to_path(0.1)));
                }
                ctx.reset_paint_transform();
            }),
            PlacedItem::Pattern { index, path, even_odd, tile, region, clips } => clipped(ctx, region.as_deref(), &clips, |ctx| {
                let Some(Item::Pattern { tile: t, .. }) = v.pic.items.get(index) else { return };
                ctx.set_fill_rule(if even_odd { peniko::Fill::EvenOdd } else { peniko::Fill::NonZero });
                // `tile` maps one tile pixel to page points: the tile's sides are its columns and
                // its rows under that, in device pixels. The tile is drawn when either side is at
                // least `MIN_TILE_PX`.
                let c = (view * tile).as_coeffs();
                let across = c[0].hypot(c[1]) * f64::from(t.width);
                let down = c[2].hypot(c[3]) * f64::from(t.height);
                match v.pixmaps.get(index) {
                    Some(Some(pm)) if across.max(down) >= MIN_TILE_PX => {
                        ctx.set_paint(vello_cpu::Image {
                            image: vello_cpu::ImageSource::Pixmap(pm.clone()),
                            sampler: peniko::ImageSampler {
                                x_extend: peniko::Extend::Repeat,
                                y_extend: peniko::Extend::Repeat,
                                quality: peniko::ImageQuality::Low,
                                alpha: 1.0,
                            },
                        });
                        ctx.set_paint_transform(tile);
                        ctx.fill_path(&path);
                        ctx.reset_paint_transform();
                    }
                    _ => {
                        ctx.set_paint(rgba_color(v.averages.get(index).copied().unwrap_or([0; 4])));
                        ctx.fill_path(&path);
                    }
                }
            }),
            PlacedItem::Text { index, transform, clip, region, clips } => {
                clipped(ctx, region.as_deref(), &clips, |ctx| {
                    let Some(Item::Text(t)) = v.pic.items.get(index) else { return };
                    if let Some(c) = clip {
                        ctx.push_clip_layer(&c.to_path(0.1));
                    }
                    draw_vector_text(ctx, t, view * transform);
                    ctx.set_transform(view);
                    if clip.is_some() {
                        ctx.pop_layer();
                    }
                });
                ctx.set_transform(view);
            }
        }
    }
    ctx.set_fill_rule(peniko::Fill::NonZero);
    ctx.pop_layer();
    if faded {
        ctx.pop_layer();
    }
}

/// Draws `draw` inside a metafile item's clip region and every one of its clip paths (page
/// points, under the current transform). No region is the default clip.
fn clipped(
    ctx: &mut RenderContext,
    region: Option<&kurbo::BezPath>,
    clips: &[Arc<craft_metafile::PlacedClip>],
    draw: impl FnOnce(&mut RenderContext),
) {
    if let Some(region) = region {
        ctx.set_fill_rule(peniko::Fill::NonZero);
        ctx.push_clip_layer(region);
    }
    for c in clips {
        ctx.set_fill_rule(if c.even_odd { peniko::Fill::EvenOdd } else { peniko::Fill::NonZero });
        ctx.push_clip_layer(&c.path);
    }
    ctx.set_fill_rule(peniko::Fill::NonZero);
    draw(ctx);
    for _ in 0..clips.len() + usize::from(region.is_some()) {
        ctx.pop_layer();
    }
}

/// A metafile pen for `path` as a stroke `width` wide (page points, at least one device `pixel`):
/// its caps, joins, miter limit and dashes (`wordcraft_layout::metafile_dashes`).
fn pen(width: f64, pixel: f64, line: &craft_metafile::LineStyle, path: &kurbo::BezPath) -> kurbo::Stroke {
    let cap = match line.cap {
        craft_metafile::Cap::Round => kurbo::Cap::Round,
        craft_metafile::Cap::Square => kurbo::Cap::Square,
        craft_metafile::Cap::Flat => kurbo::Cap::Butt,
    };
    let join = match line.join {
        craft_metafile::Join::Round => kurbo::Join::Round,
        craft_metafile::Join::Bevel => kurbo::Join::Bevel,
        craft_metafile::Join::Miter => kurbo::Join::Miter,
    };
    let stroke = kurbo::Stroke::new(width.max(pixel))
        .with_caps(cap)
        .with_join(join)
        .with_miter_limit(f64::from(wordcraft_layout::metafile_miter_limit(line.miter_limit)));
    if line.dash.is_empty() {
        return stroke;
    }
    match wordcraft_layout::metafile_dashes(&line.dash, width == 0.0, pixel, path.perimeter(1.0)) {
        Some(dash) => stroke.with_dashes(0.0, dash),
        None => stroke,
    }
}

/// Draws a metafile text run: `tf` maps its text space (`craft_metafile::Text::transform`) to the
/// device.
fn draw_vector_text(ctx: &mut RenderContext, t: &craft_metafile::Text, tf: Affine) {
    let (face, shaped) = wordcraft_layout::metafile_text_run(t);
    let glyphs: Vec<_> = shaped.iter().map(|g| (g.cluster, f64::from(g.x_advance), f64::from(g.x_offset), f64::from(g.y_offset))).collect();
    let Some(lay) = wordcraft_layout::layout_metafile_text(t, face.upem, face.ascent, face.descent, &glyphs) else { return };
    let k = lay.em / face.upem.max(1.0);
    let canvas = kurbo::Rect::new(0.0, 0.0, f64::from(ctx.width()), f64::from(ctx.height()));
    // An opaque background mode fills the character cells first.
    if let Some(bg) = t.background {
        let [x0, y0, x1, y1] = lay.cell;
        let cell = tf * kurbo::Rect::new(x0, y0, x1, y1).to_path(0.1);
        let b = cell.bounding_box();
        if x1 > x0 && [b.x0, b.y0, b.x1, b.y1].iter().all(|v| v.is_finite() && v.abs() <= MAX_GLYPH_PIXELS * 16.0) && b.overlaps(canvas) {
            ctx.set_transform(Affine::IDENTITY);
            ctx.set_paint(rgba_color(bg));
            ctx.fill_path(&cell);
        }
    }
    ctx.set_paint(rgba_color(t.color));
    let db = FontDb::global();
    let mut oversized = 0usize;
    for (g, (x, y)) in shaped.iter().zip(&lay.glyphs) {
        let o = db.outline(&face, g.gid);
        let m = tf * Affine::translate((*x, *y)) * Affine::scale(k);
        // A record's font size is file data: a glyph many canvases tall (or off the canvas) would
        // have its outline flattened into millions of segments for nothing, so it is left out.
        let b = m.transform_rect_bbox(o.bounding_box());
        let sane = [b.x0, b.y0, b.x1, b.y1].iter().all(|v| v.is_finite()) && b.width() <= MAX_GLYPH_PIXELS && b.height() <= MAX_GLYPH_PIXELS;
        if !sane {
            oversized = oversized.saturating_add(1);
            continue;
        }
        if !b.overlaps(canvas) {
            continue;
        }
        ctx.set_transform(m);
        ctx.fill_path(&o);
    }
    note_oversized_glyphs(&OVERSIZED_GLYPHS_NOTED, oversized);
}

/// Largest metafile glyph drawn, in device pixels per side (four times the widest canvas).
const MAX_GLYPH_PIXELS: f64 = 65_536.0;

/// Whether metafile glyphs left out for their size have been logged ([`note_oversized_glyphs`]).
pub(crate) static OVERSIZED_GLYPHS_NOTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Logs that `n` glyphs of a metafile text run were left out for being larger than
/// [`MAX_GLYPH_PIXELS`] (or of no finite size), the first time any are this run (`noted`): a
/// page is drawn again on every repaint, so a warning each time would flood the log. True when
/// this call logged it.
pub(crate) fn note_oversized_glyphs(noted: &std::sync::atomic::AtomicBool, n: usize) -> bool {
    if n == 0 || noted.swap(true, std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    log::warn!(
        "a picture's text has {n} letter(s) larger than {MAX_GLYPH_PIXELS} pixels drawn, left out (logged once a run; later ones are left out too)"
    );
    true
}

/// One device pixel in page points under `view` (its mean axis scale); 1 for a degenerate transform.
fn device_pixel(view: Affine) -> f64 {
    let c = view.as_coeffs();
    let scale = (c[0].hypot(c[1]) + c[2].hypot(c[3])) / 2.0;
    if scale.is_finite() && scale > 1e-9 { 1.0 / scale } else { 1.0 }
}

/// Draw the page's picture or texture fill (Design › Page Color › Fill Effects) behind the content:
/// tiled at its natural size (96 dpi) for a `tile` fill, stretched over the page otherwise.
pub(crate) fn draw_page_picture(ctx: &mut RenderContext, doc: &Document, page: &Page, view: Affine) {
    let Some(pic) = &doc.settings.page_picture else { return };
    let Some(bytes) = doc.media.get(&pic.media) else { return };
    let Some((nw, nh)) = wordcraft_geom::picture::background_size(bytes).map(|(w, h)| (f64::from(w), f64::from(h))) else { return };
    let (w, h) = (page.w as f64, (page.h as f64).min(1e6));
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return;
    }
    let tile = pic.fill_type.eq_ignore_ascii_case("tile");
    let center = pic.fill_type.eq_ignore_ascii_case("center");
    // Kept at the size it is drawn at: its natural size (tiled or centred) or the page's, scaled.
    let c = view.as_coeffs();
    let (ax, ay) = (c[0].hypot(c[1]), c[2].hypot(c[3]));
    let need = if tile || center { (0.75 * nw * ax, 0.75 * nh * ay) } else { (w * ax, h * ay) };
    let Ok(pm) = pixmap_for(doc, &pic.media, wordcraft_doc::picfx::PicFx::default(), need) else { return };
    let (pw, ph) = (pm.width().max(1) as f64, pm.height().max(1) as f64);
    // Centred once at its natural size (an ODT page background that doesn't repeat).
    if center {
        let (iw, ih) = (0.75 * nw, 0.75 * nh);
        let (x0, y0) = ((w - iw) / 2.0, (h - ih) / 2.0);
        ctx.set_transform(view);
        ctx.set_paint(vello_cpu::Image {
            image: vello_cpu::ImageSource::Pixmap(pm),
            sampler: peniko::ImageSampler::default().with_quality(peniko::ImageQuality::Medium).with_extend(peniko::Extend::Pad),
        });
        ctx.set_paint_transform(Affine::translate((x0, y0)) * Affine::scale_non_uniform(iw / pw, ih / ph));
        ctx.fill_rect(&kurbo::Rect::new(x0.max(0.0), y0.max(0.0), (x0 + iw).min(w), (y0 + ih).min(h)));
        ctx.reset_paint_transform();
        return;
    }
    // Tiles at the picture's natural size, whatever size its cached pixmap is kept at.
    let (sx, sy) = if tile { (0.75 * nw / pw, 0.75 * nh / ph) } else { (w / pw, h / ph) };
    let extend = if tile { peniko::Extend::Repeat } else { peniko::Extend::Pad };
    ctx.set_transform(view);
    ctx.set_paint(vello_cpu::Image {
        image: vello_cpu::ImageSource::Pixmap(pm),
        sampler: peniko::ImageSampler::default().with_quality(peniko::ImageQuality::Medium).with_extend(extend),
    });
    ctx.set_paint_transform(Affine::scale_non_uniform(sx, sy));
    ctx.fill_rect(&kurbo::Rect::new(0.0, 0.0, w, h));
    ctx.reset_paint_transform();
}

/// The decoded picture for a media key, kept at the size it is drawn at: `need` is the device
/// pixels its whole picture covers ([`picture_need`]). The cache holds it at a power-of-two step
/// of its full size ([`level_for`]), the step in the key, so a page of phone photos fits and
/// redraws without decoding again. A picture drawn at its full size or larger is kept whole.
pub(crate) fn pixmap_for(doc: &Document, key: &str, fx: wordcraft_doc::picfx::PicFx, need: (f64, f64)) -> Decoded {
    let Some(bytes) = doc.media.get(key) else { return Err(Refusal::NotAPicture) };
    let fx = fx.clamped();
    let base = base_key(key, fx);
    let want = Want::new(bytes, need);
    if let Some(v) = PREFETCHED.with_borrow(|m| if m.is_empty() { None } else { m.get(&(level_key(&base, want.level), src_id(bytes))).cloned() }) {
        return v;
    }
    pixmap_at(bytes, &base, fx, want)
}

/// The cache key of a picture's pixels with `fx`: corrected pixels are cached apart from the
/// picture's own (the same picture can be shown both ways).
fn base_key(key: &str, fx: wordcraft_doc::picfx::PicFx) -> String {
    if fx.changes_pixels() { format!("{key}#fx{},{}", fx.bright, fx.contrast) } else { key.to_string() }
}

/// The cache key of step `level`; step 0 (full size) and refusals are under the base key.
fn level_key(base: &str, level: u32) -> String {
    if level == 0 { base.to_string() } else { format!("{base}@{level}") }
}

/// The source allocation a decode belongs to (media keys are only names within one document).
fn src_id(src: &Arc<Vec<u8>>) -> usize {
    Arc::as_ptr(src) as usize
}

/// Smallest step a picture is kept at: a side of a `Pixmap` is a `u16`.
const MAX_LEVEL: u32 = 15;

/// The step a picture `natural` pixels large is kept at to be drawn `need` device pixels large:
/// the largest power-of-two reduction whose box-averaged size still covers `need` on both
/// sides. 0 (full size) when it is drawn at its size or larger, or its size is unknown.
pub(crate) fn level_for(natural: Option<(u32, u32)>, need: (f64, f64)) -> u32 {
    let Some((w, h)) = natural else { return 0 };
    if !(need.0.is_finite() && need.1.is_finite()) {
        return 0;
    }
    let mut level = 0;
    while level < MAX_LEVEL && f64::from(w.div_ceil(2 << level)) >= need.0 && f64::from(h.div_ceil(2 << level)) >= need.1 {
        level += 1;
    }
    level
}

/// Device pixels the whole of a picture drawn into `r` (page points) under `view` covers, its
/// crop window included: the frame's sides under the view's axis scales (turns included), over
/// the share of the picture the crop shows.
pub(crate) fn picture_need(r: &kurbo::Rect, crop: [f32; 4], view: Affine) -> (f64, f64) {
    let c = view.as_coeffs();
    let [_, _, vis_w, vis_h] = wordcraft_layout::crop_window(crop);
    (r.width() * c[0].hypot(c[1]) / vis_w, r.height() * c[2].hypot(c[3]) / vis_h)
}

/// The step and pixel size a picture is wanted at.
#[derive(Clone, Copy)]
struct Want {
    level: u32,
    size: (u32, u32),
}

impl Want {
    fn new(src: &[u8], need: (f64, f64)) -> Want {
        let natural = if need.0.is_finite() && need.1.is_finite() { wordcraft_geom::picture::dimensions(src) } else { None };
        let level = level_for(natural, need);
        let (w, h) = natural.unwrap_or((0, 0));
        Want { level, size: (w.div_ceil(1 << level), h.div_ceil(1 << level)) }
    }
}

/// What the cache has for `base` at step `want.level`: the refusal, the step itself, or a finer
/// step it is reduced from (box-averaged again: within one level of rounding of reducing the full
/// picture), so zooming out decodes nothing.
fn cached(src: &Arc<Vec<u8>>, base: &str, want: Want) -> Option<Decoded> {
    let (level, finer) = {
        let mut c = lock(images());
        let mut found = None;
        for level in (0..=want.level).rev() {
            if let Some(v) = c.get(&level_key(base, level), src) {
                found = Some((level, v));
                break;
            }
        }
        found?
    };
    let Ok(pm) = finer else { return Some(finer) };
    if level == want.level {
        return Some(Ok(pm));
    }
    Some(Ok(store(src, base, want, &pm)))
}

/// `full` (or a finer step) reduced to `want`, kept in the cache.
fn store(src: &Arc<Vec<u8>>, base: &str, want: Want, full: &Arc<Pixmap>) -> Arc<Pixmap> {
    let pm = if want.level == 0 { full.clone() } else { reduce(full, want.size).map(Arc::new).unwrap_or_else(|| full.clone()) };
    let pm = cacheable(pm);
    if want.level == 0 || !Arc::ptr_eq(&pm, full) {
        lock(images()).insert(&level_key(base, want.level), src, Ok(pm.clone()), bitmap_bytes(&pm));
    }
    pm
}

/// Decodes in progress, by base key and source: a render that needs a picture another render is
/// decoding waits for it and takes its pixels (at its own step), instead of decoding it again. The
/// slot keeps the whole decode only while someone waits on it.
type Slot = Arc<Mutex<Option<Result<Arc<Pixmap>, Refusal>>>>;

fn decoding() -> &'static Mutex<HashMap<(String, usize), Slot>> {
    static C: std::sync::OnceLock<Mutex<HashMap<(String, usize), Slot>>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The picture `src` with `fx` at `want`: from the cache, from a decode another render has in
/// progress, or decoded here, once.
fn pixmap_at(src: &Arc<Vec<u8>>, base: &str, fx: wordcraft_doc::picfx::PicFx, want: Want) -> Decoded {
    if let Some(v) = cached(src, base, want) {
        return v;
    }
    let id = (base.to_string(), src_id(src));
    let slot = lock(decoding()).entry(id.clone()).or_default().clone();
    let out = {
        let mut full = lock(&slot);
        match cached(src, base, want) {
            Some(v) => v,
            None => {
                let decoded = full.get_or_insert_with(|| decode_full(src, fx)).clone();
                match decoded {
                    Ok(pm) => Ok(store(src, base, want, &pm)),
                    Err(refusal) => {
                        lock(images()).insert(base, src, Err(refusal.clone()), 0);
                        Err(refusal)
                    }
                }
            }
        }
    };
    // Each one lets go of the slot before looking, so the last one out always sees only the map's.
    let mine = Arc::downgrade(&slot);
    drop(slot);
    let mut map = lock(decoding());
    if map.get(&id).is_some_and(|s| std::ptr::eq(Arc::as_ptr(s), mine.as_ptr()) && Arc::strong_count(s) == 1) {
        map.remove(&id);
    }
    out
}

/// Decodes a picture at its full size.
fn decode_full(src: &Arc<Vec<u8>>, fx: wordcraft_doc::picfx::PicFx) -> Result<Arc<Pixmap>, Refusal> {
    #[cfg(test)]
    lock(&DECODED).push((src_id(src), std::thread::current().id()));
    decode_pixmap_checked(src, fx).map(Arc::new)
}

/// Every full decode in tests, by source allocation and the thread it ran on ([`decodes`]).
#[cfg(test)]
pub(crate) static DECODED: Mutex<Vec<(usize, std::thread::ThreadId)>> = Mutex::new(Vec::new());

/// How often `src` has been decoded in tests.
#[cfg(test)]
pub(crate) fn decodes(src: &Arc<Vec<u8>>) -> usize {
    lock(&DECODED).iter().filter(|(p, _)| *p == src_id(src)).count()
}

/// How often `src` has been decoded in tests on the calling thread.
#[cfg(test)]
pub(crate) fn decodes_here(src: &Arc<Vec<u8>>) -> usize {
    let here = std::thread::current().id();
    lock(&DECODED).iter().filter(|(p, t)| *p == src_id(src) && *t == here).count()
}

thread_local! {
    /// Pictures decoded ahead for the page this thread is drawing ([`prefetch`]), by step key and
    /// source, so the draw loop finds them even when the cache has had to let some go.
    static PREFETCHED: std::cell::RefCell<HashMap<(String, usize), Decoded>> = std::cell::RefCell::new(HashMap::new());
}

/// Drops the pictures [`prefetch`] decoded for a page once the page is drawn.
pub(crate) struct Prefetched;

impl Drop for Prefetched {
    fn drop(&mut self) {
        PREFETCHED.with_borrow_mut(HashMap::clear);
    }
}

/// One picture a page needs and the cache doesn't have.
struct Job {
    src: Arc<Vec<u8>>,
    base: String,
    fx: wordcraft_doc::picfx::PicFx,
    want: Want,
}

/// Decodes the pictures `layers` draw under `view` within `visible` that the cache doesn't have,
/// in parallel, before the page is drawn: drawing would decode them one after another while the
/// raster workers wait. Nothing to do on the web (no threads), on one core or for fewer than two
/// pictures.
pub(crate) fn prefetch(doc: &Document, layers: &[(f32, Vec<Draw>)], view: Affine, visible: &kurbo::Rect) -> Prefetched {
    // One decoding thread a core; with one core there is nothing to win.
    static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let cores = *CORES.get_or_init(|| std::thread::available_parallelism().map_or(1, std::num::NonZero::get));
    let threads = if super::default_threads() == 0 { 1 } else { cores.min(usize::from(super::default_threads()) + 1) };
    if threads < 2 {
        return Prefetched;
    }
    let mut jobs = Vec::new();
    let mut seen = HashSet::new();
    for (_, items) in layers {
        for it in items {
            wanted(doc, it, view, visible, &mut jobs, &mut seen);
        }
    }
    if jobs.len() < 2 {
        return Prefetched;
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(jobs.len()));
    std::thread::scope(|s| {
        for _ in 0..jobs.len().min(threads) {
            s.spawn(|| {
                while let Some(j) = jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
                    let v = pixmap_at(&j.src, &j.base, j.fx, j.want);
                    lock(&done).push(((level_key(&j.base, j.want.level), src_id(&j.src)), v));
                }
            });
        }
    });
    let done = done.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    PREFETCHED.with_borrow_mut(|m| m.extend(done));
    Prefetched
}

/// Collects the uncached raster pictures `it` draws, walking it as `draw` does: the same view
/// through turns and rotations, the same culling by `visible` and clips, metafiles left out.
fn wanted(doc: &Document, it: &Draw, view: Affine, visible: &kurbo::Rect, jobs: &mut Vec<Job>, seen: &mut HashSet<(String, usize)>) {
    match it {
        Draw::Figure { draws, .. } => {
            for d in draws {
                wanted(doc, d, view, visible, jobs, seen);
            }
        }
        Draw::Image { rect, media, crop, fx, .. } => {
            let r = super::kurbo_rect(rect);
            let Some(src) = doc.media.get(media) else { return };
            if !r.overlaps(*visible) || craft_metafile::is_metafile(src) {
                return;
            }
            let fx = fx.clamped();
            let base = base_key(media, fx);
            let want = Want::new(src, picture_need(&r, *crop, view));
            if !seen.insert((level_key(&base, want.level), src_id(src))) || is_cached(src, &base, want) {
                return;
            }
            jobs.push(Job { src: src.clone(), base, fx, want });
        }
        Draw::Clip { rect, items } => {
            let r = super::kurbo_rect(rect);
            if !r.is_finite() || !r.overlaps(*visible) {
                return;
            }
            let local = r.intersect(*visible);
            for it in items {
                wanted(doc, it, view, &local, jobs, seen);
            }
        }
        Draw::Turned { x, y, turn, items } => {
            let m = Affine::new(Draw::turn_matrix(*turn, *x, *y).map(f64::from));
            let local = m.inverse().transform_rect_bbox(*visible);
            for it in items {
                wanted(doc, it, view * m, &local, jobs, seen);
            }
        }
        Draw::Rotated { cx, cy, spin, items } => {
            let m = Affine::new(spin.matrix(*cx, *cy).map(f64::from));
            let local = m.inverse().transform_rect_bbox(*visible);
            for it in items {
                wanted(doc, it, view * m, &local, jobs, seen);
            }
        }
        _ => {}
    }
}

/// Whether the cache has `base` at `want` or finer, or its refusal.
fn is_cached(src: &Arc<Vec<u8>>, base: &str, want: Want) -> bool {
    let mut c = lock(images());
    (0..=want.level).any(|level| c.get(&level_key(base, level), src).is_some())
}

/// A decoded picture at a size the media cache keeps. One too large for the whole cache is
/// box-averaged down to half of it, so it is decoded once instead of on every render (#3665); pages
/// draw it scaled to its frame either way.
pub(crate) fn cacheable(pm: Arc<Pixmap>) -> Arc<Pixmap> {
    let bytes = pm.width() as usize * pm.height() as usize * 4;
    if bytes <= CACHE_BYTES {
        return pm;
    }
    shrink(&pm, (CACHE_BYTES / 2 / 4) as u64).map(Arc::new).unwrap_or(pm)
}

/// `pm` box-averaged by the largest whole factor that keeps it at least `size`; None when no
/// factor above 1 does.
pub(crate) fn reduce(pm: &Pixmap, size: (u32, u32)) -> Option<Pixmap> {
    let (w, h) = (u32::from(pm.width()), u32::from(pm.height()));
    let (tw, th) = (size.0.max(1), size.1.max(1));
    let fits = |k: u32| w.div_ceil(k) >= tw && h.div_ceil(k) >= th;
    let mut k = (w / tw).min(h / th).max(1);
    while k > 1 && !fits(k) {
        k -= 1;
    }
    while fits(k + 1) && k < w.max(h) {
        k += 1;
    }
    (k > 1).then(|| shrink_by(pm, k as usize))
}

/// `pm` averaged over square blocks, the smallest whole number of pixels a side that brings it to
/// at most `max_pixels`; None when it already fits or none are allowed. Premultiplied pixels
/// average without colour fringes.
pub(crate) fn shrink(pm: &Pixmap, max_pixels: u64) -> Option<Pixmap> {
    let (w, h) = (usize::from(pm.width()), usize::from(pm.height()));
    if (w * h) as u64 <= max_pixels || max_pixels == 0 {
        return None;
    }
    let mut k = (((w * h) as f64 / max_pixels as f64).sqrt().ceil() as usize).max(2);
    while (w.div_ceil(k) * h.div_ceil(k)) as u64 > max_pixels {
        k += 1;
    }
    Some(shrink_by(pm, k))
}

/// `pm` averaged over `k` × `k` blocks (the last row and column of blocks hold what is left).
/// Each band of `k` rows is first summed down its columns, channel by channel (a loop the
/// compiler vectorises), then across each block.
pub(crate) fn shrink_by(pm: &Pixmap, k: usize) -> Pixmap {
    let (w, h) = (usize::from(pm.width()), usize::from(pm.height()));
    let (nw, nh) = (w.div_ceil(k), h.div_ceil(k));
    let mut out = Vec::with_capacity(nw * nh);
    let mut cols = vec![0u32; w * 4];
    for (oy, band) in pm.data_as_u8_slice().chunks(w * 4 * k).enumerate() {
        cols.fill(0);
        for row in band.chunks_exact(w * 4) {
            for (c, &v) in cols.iter_mut().zip(row) {
                *c += u32::from(v);
            }
        }
        let rows = (h - oy * k).min(k);
        for (ox, block) in cols.chunks(4 * k).enumerate() {
            let mut sum = [0u64; 4];
            for px in block.as_chunks::<4>().0 {
                for (s, v) in sum.iter_mut().zip(px) {
                    *s += u64::from(*v);
                }
            }
            let n = (((w - ox * k).min(k)) * rows).max(1) as u64;
            let [r, g, b, a] = sum.map(|s| (s / n) as u8);
            out.push(vello_cpu::color::PremulRgba8 { r, g, b, a });
        }
    }
    Pixmap::from_parts(out, nw as u16, nh as u16)
}
