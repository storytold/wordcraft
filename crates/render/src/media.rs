use wordcraft_geom::picture::Refusal;

use super::{Affine, Arc, Document, FontDb, HashMap, Item, Mutex, Page, Picture, Pixmap, PlacedItem, RenderContext, Seg, Shape, Weak, kurbo, peniko};
use craft_metafile::{ClipPath, PlacedClip, Tile};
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
        self.insert_shedding(key, src, val, size, |_| None);
    }

    /// [`MediaCache::insert`] that, when the byte budget needs room, first asks the other entries to
    /// give up what they only keep for speed: `shed` clears such a part of a value and returns the
    /// entry's new, smaller size, or None when it has nothing to give. The oldest entries are asked
    /// first, and only until the new entry fits; entries are evicted only if that is not enough.
    pub(crate) fn insert_shedding(&mut self, key: &str, src: &Arc<Vec<u8>>, val: T, size: usize, shed: impl Fn(&T) -> Option<usize>) {
        if size > CACHE_BYTES {
            return;
        }
        if let Some(old) = self.map.remove(key) {
            self.bytes = self.bytes.saturating_sub(old.size);
        }
        if self.map.len() >= CACHE_ENTRIES || self.bytes.saturating_add(size) > CACHE_BYTES {
            self.prune_dead();
        }
        if self.bytes.saturating_add(size) > CACHE_BYTES {
            let mut order: Vec<(u64, String)> = self.map.iter().map(|(k, e)| (e.stamp, k.clone())).collect();
            order.sort_unstable();
            for (_, k) in order {
                if self.bytes.saturating_add(size) <= CACHE_BYTES {
                    break;
                }
                if let Some(e) = self.map.get_mut(&k)
                    && let Some(smaller) = shed(&e.val).filter(|s| *s < e.size)
                {
                    self.bytes = self.bytes.saturating_sub(e.size - smaller);
                    e.size = smaller;
                }
            }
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

pub(crate) type VectorCache = Mutex<MediaCache<Option<Arc<Vector>>>>;

pub(crate) fn vectors() -> &'static VectorCache {
    static C: std::sync::OnceLock<VectorCache> = std::sync::OnceLock::new();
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
    decode_pixmap_within(bytes, fx, wordcraft_geom::MAX_DECODED_BYTES).ok_or_else(|| Refusal::Broken("it could not be decoded".into()))
}

/// [`decode_pixmap_fx`] with an explicit RGBA byte budget (a small one in tests).
pub(crate) fn decode_pixmap_within(bytes: &[u8], fx: wordcraft_doc::picfx::PicFx, budget: u64) -> Option<Pixmap> {
    // The decision to draw or not is the shared one (`wordcraft_geom::picture`), the one strict
    // export checks with.
    let decoded = wordcraft_geom::picture::decode_for_drawing(bytes, budget, MAX_DECODE_SIDE);
    if let Err(wordcraft_geom::picture::Refusal::TooLarge { width, height }) = &decoded {
        // Logged once a picture: its refusal is cached with it (`pixmap_for`).
        log::warn!("a {width}×{height} picture needs more than {budget} bytes to decode: it is not drawn (in the text, a grey box takes its place)");
    }
    let mut img = decoded.ok()?.into_rgba8();
    let (w, h) = img.dimensions();
    fx.apply_rgba(&mut img);
    premul_pixmap(w, h, img.as_raw())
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
/// fill's tile average color (transparent for other items), computed once a tile. `placed` keeps the
/// items as last placed (see [`Vector::placed`]).
pub(crate) struct Vector {
    pic: Picture,
    pixmaps: Vec<Option<Arc<Pixmap>>>,
    averages: Vec<[u8; 4]>,
    placed: Mutex<Option<(PlacedKey, Arc<Vec<PlacedItem>>)>>,
    bytes: usize,
}

/// The frame (page points) and crop a picture was placed for, by their bits.
type PlacedKey = ([u64; 4], [u32; 4]);

impl Vector {
    /// Approximate memory of the parsed vector and its decoded pixels, without its placement.
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// Forgets the kept placement and returns the entry size without it, or None when there is none
    /// to forget. Called with the cache locked while `placed` holds the placement lock when it
    /// charges a placement, so the lock is only tried: a placement being stored is left alone.
    fn drop_placement(&self) -> Option<usize> {
        let mut kept = match self.placed.try_lock() {
            Ok(kept) => kept,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        kept.take().map(|_| self.bytes)
    }

    /// The items placed into `r` (page points) with `crop`. A picture keeps its last placement, so a
    /// page drawn again with the picture in the same frame (an edit elsewhere on the page, another
    /// zoom, the next tile of a zoomed-in page) reuses it instead of rebuilding every path.
    fn placed(&self, r: &kurbo::Rect, crop: &[f32; 4], reserve: impl FnOnce(usize) -> bool) -> Arc<Vec<PlacedItem>> {
        let key = ([r.x0.to_bits(), r.y0.to_bits(), r.x1.to_bits(), r.y1.to_bits()], crop.map(f32::to_bits));
        let reused = |kept: &Option<(PlacedKey, Arc<Vec<PlacedItem>>)>| kept.as_ref().filter(|(k, _)| *k == key).map(|(_, items)| Arc::clone(items));
        if let Some(items) = reused(&lock(&self.placed)) {
            return items;
        }
        // Placed without the lock, so another frame or crop of this picture is not kept waiting.
        let mut items = self.pic.place(*r, wordcraft_layout::crop_sides(*crop));
        items.shrink_to_fit();
        let bytes = placed_bytes(&items);
        let items = Arc::new(items);
        let mut kept = lock(&self.placed);
        if let Some(other) = reused(&kept) {
            // Another thread placed the same frame meanwhile; its placement is the one charged.
            return other;
        }
        *kept = reserve(bytes).then(|| (key, Arc::clone(&items)));
        items
    }
}

/// Approximate memory of the items the placer actually returned, charging shared paths once.
/// A borrowed BezPath exposes its elements but not its backing capacity.
fn placed_bytes(items: &[PlacedItem]) -> usize {
    use std::mem::{size_of, size_of_val};

    let arc_header = 2 * size_of::<usize>();
    let mut regions = HashSet::new();
    let mut clip_paths = HashSet::new();
    let mut total = size_of_val(items) + size_of::<Vec<PlacedItem>>() + arc_header;
    for it in items {
        let (own, region, clips) = match it {
            PlacedItem::Path { path, line, region, clips, .. } => {
                (size_of_val(path.elements()) + line.dash.capacity() * size_of::<f32>(), region, clips)
            }
            PlacedItem::Pattern { path, region, clips, .. } => (size_of_val(path.elements()), region, clips),
            PlacedItem::Bitmap { region, clips, .. } | PlacedItem::Text { region, clips, .. } => (0, region, clips),
        };
        total += own + clips.capacity() * size_of::<Arc<PlacedClip>>();
        if let Some(region) = region
            && regions.insert(Arc::as_ptr(region))
        {
            total += size_of::<kurbo::BezPath>() + arc_header + size_of_val(region.elements());
        }
        for clip in clips.iter().filter(|c| clip_paths.insert(Arc::as_ptr(c))) {
            total += size_of::<PlacedClip>() + arc_header + size_of_val(clip.path.elements());
        }
    }
    total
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
pub(crate) fn vector_for(cache: &VectorCache, doc: &Document, key: &str) -> Option<Arc<Vector>> {
    let bytes = doc.media.get(key)?;
    if !craft_metafile::is_metafile(bytes) {
        return None;
    }
    if let Some(v) = lock(cache).get(key, bytes) {
        return v;
    }
    let v = build_vector(bytes).map(Arc::new);
    if v.is_none() {
        log::warn!("picture `{key}` is a metafile that could not be read");
    }
    let size = v.as_ref().map_or(0, |v| v.bytes());
    // Room for this parse comes first from the placements other drawings keep, then from their
    // parsed geometry, so drawings that are redrawn in turn stay parsed.
    lock(cache).insert_shedding(key, bytes, v.clone(), size, |other| other.as_ref().and_then(|other| other.drop_placement()));
    v
}

/// Place a cached vector and charge the retained placement to the same entry. If the combined
/// result does not fit alongside the other parsed vectors, the items live only for this draw.
pub(crate) fn placed_for(
    cache: &VectorCache,
    doc: &Document,
    key: &str,
    vector: &Arc<Vector>,
    r: &kurbo::Rect,
    crop: &[f32; 4],
) -> Arc<Vec<PlacedItem>> {
    vector.placed(r, crop, |bytes| {
        let Some(src) = doc.media.get(key) else { return false };
        let cache = &mut *lock(cache);
        if !cache.get(key, src).flatten().is_some_and(|cached| Arc::ptr_eq(&cached, vector)) {
            return false;
        }
        let parsed = vector.bytes();
        let total = parsed.saturating_add(bytes);
        let Some(previous) = cache.map.get(key).map(|entry| entry.size) else { return false };
        if (cache.bytes - previous).saturating_add(total) > CACHE_BYTES {
            cache.prune_dead();
        }
        let Some(entry) = cache.map.get_mut(key) else { return false };
        let other_bytes = cache.bytes - entry.size;
        let fits = other_bytes.saturating_add(total) <= CACHE_BYTES;
        entry.size = if fits { total } else { parsed };
        cache.bytes = other_bytes + entry.size;
        fits
    })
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
    let fixed = geometry_bytes(&pic).saturating_add(tile_bytes).saturating_add(averages.capacity() * 4);
    let bitmaps = fit_cache(bitmaps, fixed);
    let bytes = bitmaps.iter().flatten().map(bitmap_bytes).fold(fixed, usize::saturating_add);
    let pixmaps = bitmaps.into_iter().zip(patterns).map(|(b, t)| b.map(Arc::new).or(t)).collect();
    Some(Vector { pic, pixmaps, averages, placed: Mutex::new(None), bytes })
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
pub(crate) fn draw_vector(ctx: &mut RenderContext, v: &Vector, r: &kurbo::Rect, items: &[PlacedItem], alpha: f32, view: Affine) {
    ctx.set_transform(view);
    let alpha = if alpha.is_finite() { alpha.clamp(0.0, 1.0) } else { 1.0 };
    let faded = alpha < 1.0;
    if faded {
        ctx.push_opacity_layer(alpha);
    }
    ctx.push_clip_layer(&r.to_path(0.1));
    let pixel = device_pixel(view);
    for it in items {
        match it {
            PlacedItem::Path { path, fill, stroke, line, even_odd, region, clips } => clipped(ctx, region.as_deref(), clips, |ctx| {
                if let Some(f) = fill {
                    ctx.set_paint(rgba_color(*f));
                    ctx.set_fill_rule(if *even_odd { peniko::Fill::EvenOdd } else { peniko::Fill::NonZero });
                    ctx.fill_path(path);
                }
                if let Some((s, w)) = stroke {
                    ctx.set_paint(rgba_color(*s));
                    ctx.set_stroke(pen(*w, pixel, line, path));
                    ctx.stroke_path(path);
                }
            }),
            PlacedItem::Bitmap { index, rect, transform, region, clips } => clipped(ctx, region.as_deref(), clips, |ctx| {
                let Some(Some(pm)) = v.pixmaps.get(*index) else { return };
                let (pw, ph) = (pm.width().max(1) as f64, pm.height().max(1) as f64);
                ctx.set_paint(vello_cpu::Image {
                    image: vello_cpu::ImageSource::Pixmap(pm.clone()),
                    sampler: peniko::ImageSampler::default().with_quality(peniko::ImageQuality::Medium),
                });
                let c = transform.as_coeffs();
                // Upright and not mirrored: the bitmap fills `rect`.
                if c[1] == 0.0 && c[2] == 0.0 && c[0] > 0.0 && c[3] > 0.0 {
                    ctx.set_paint_transform(Affine::translate((rect.x0, rect.y0)) * Affine::scale_non_uniform(rect.width() / pw, rect.height() / ph));
                    ctx.fill_rect(rect);
                } else {
                    // A turned, skewed or mirrored bitmap: `transform` maps the unit square onto its place.
                    ctx.set_paint_transform(*transform * Affine::scale_non_uniform(1.0 / pw, 1.0 / ph));
                    ctx.fill_path(&(*transform * kurbo::Rect::new(0.0, 0.0, 1.0, 1.0).to_path(0.1)));
                }
                ctx.reset_paint_transform();
            }),
            PlacedItem::Pattern { index, path, even_odd, tile, region, clips } => clipped(ctx, region.as_deref(), clips, |ctx| {
                let Some(Item::Pattern { tile: t, .. }) = v.pic.items.get(*index) else { return };
                ctx.set_fill_rule(if *even_odd { peniko::Fill::EvenOdd } else { peniko::Fill::NonZero });
                // `tile` maps one tile pixel to page points: the tile's sides are its columns and
                // its rows under that, in device pixels. The tile is drawn when either side is at
                // least `MIN_TILE_PX`.
                let c = (view * *tile).as_coeffs();
                let across = c[0].hypot(c[1]) * f64::from(t.width);
                let down = c[2].hypot(c[3]) * f64::from(t.height);
                match v.pixmaps.get(*index) {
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
                        ctx.set_paint_transform(*tile);
                        ctx.fill_path(path);
                        ctx.reset_paint_transform();
                    }
                    _ => {
                        ctx.set_paint(rgba_color(v.averages.get(*index).copied().unwrap_or([0; 4])));
                        ctx.fill_path(path);
                    }
                }
            }),
            PlacedItem::Text { index, transform, clip, region, clips } => {
                clipped(ctx, region.as_deref(), clips, |ctx| {
                    let Some(Item::Text(t)) = v.pic.items.get(*index) else { return };
                    if let Some(c) = clip {
                        ctx.push_clip_layer(&c.to_path(0.1));
                    }
                    draw_vector_text(ctx, t, view * *transform);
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
    let Ok(pm) = pixmap_for(doc, &pic.media, wordcraft_doc::picfx::PicFx::default()) else { return };
    let (pw, ph) = (pm.width().max(1) as f64, pm.height().max(1) as f64);
    let (w, h) = (page.w as f64, (page.h as f64).min(1e6));
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return;
    }
    let tile = pic.fill_type.eq_ignore_ascii_case("tile");
    // Centred once at its natural size (an ODT page background that doesn't repeat).
    if pic.fill_type.eq_ignore_ascii_case("center") {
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

pub(crate) fn pixmap_for(doc: &Document, key: &str, fx: wordcraft_doc::picfx::PicFx) -> Decoded {
    let Some(bytes) = doc.media.get(key) else { return Err(Refusal::NotAPicture) };
    // Corrected pixels are cached apart from the picture's own (the same picture can be shown
    // both ways).
    let fx = fx.clamped();
    let cache_key =
        if fx.changes_pixels() { std::borrow::Cow::Owned(format!("{key}#fx{},{}", fx.bright, fx.contrast)) } else { std::borrow::Cow::Borrowed(key) };
    if let Some(v) = lock(images()).get(&cache_key, bytes) {
        return v;
    }
    let pm = decode_pixmap_checked(bytes, fx).map(|p| Arc::new(cacheable(p)));
    let size = pm.as_ref().map_or(0, |p| p.width() as usize * p.height() as usize * 4);
    lock(images()).insert(&cache_key, bytes, pm.clone(), size);
    pm
}

/// A decoded picture at a size the media cache keeps. One too large for the whole cache is
/// box-averaged down to half of it, so it is decoded once instead of on every render (#3665); pages
/// draw it scaled to its frame either way.
pub(crate) fn cacheable(pm: Pixmap) -> Pixmap {
    let bytes = pm.width() as usize * pm.height() as usize * 4;
    if bytes <= CACHE_BYTES {
        return pm;
    }
    shrink(&pm, (CACHE_BYTES / 2 / 4) as u64).unwrap_or(pm)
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
    let (nw, nh) = (w.div_ceil(k), h.div_ceil(k));
    let mut out = Vec::with_capacity(nw * nh);
    let mut sums = vec![[0u64; 4]; nw];
    for (oy, band) in pm.data().chunks(w * k).enumerate() {
        sums.fill([0; 4]);
        for row in band.chunks(w) {
            for (sum, block) in sums.iter_mut().zip(row.chunks(k)) {
                for p in block {
                    sum[0] += u64::from(p.r);
                    sum[1] += u64::from(p.g);
                    sum[2] += u64::from(p.b);
                    sum[3] += u64::from(p.a);
                }
            }
        }
        let rows = (h - oy * k).min(k);
        for (ox, sum) in sums.iter().enumerate() {
            let n = (((w - ox * k).min(k)) * rows).max(1) as u64;
            let [r, g, b, a] = sum.map(|s| (s / n) as u8);
            out.push(vello_cpu::color::PremulRgba8 { r, g, b, a });
        }
    }
    Some(Pixmap::from_parts(out, nw as u16, nh as u16))
}
