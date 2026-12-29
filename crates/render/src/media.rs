use wordcraft_geom::picture::Refusal;

use super::{
    Affine, Arc, Document, Draw, FontDb, HashMap, Item, Mutex, Page, Picture, Pixmap, PlacedItem, RenderContext, Seg, Shape, Weak, kurbo, peniko,
};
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
pub(crate) type Decoded = Result<RasterLevel, Refusal>;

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
    let run = wordcraft_layout::metafile_text_run(t);
    let Some(lay) = run.layout(t) else { return };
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
    for ((face, g), (x, y)) in run.glyphs().zip(&lay.glyphs) {
        let k = lay.em / face.upem.max(1.0);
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
    // The picture covers the document page, not the Print Markup comment column beside it.
    let Some(fill) = page_fill_rect(page) else { return };
    let (w, h) = (fill.width(), fill.height().min(1e6));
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
    let (pw, ph) = pm.extent();
    // Centred once at its natural size (an ODT page background that doesn't repeat).
    if center {
        let (iw, ih) = (0.75 * nw, 0.75 * nh);
        let (x0, y0) = ((w - iw) / 2.0, (h - ih) / 2.0);
        ctx.set_transform(view);
        ctx.set_paint(vello_cpu::Image {
            image: vello_cpu::ImageSource::Pixmap(Arc::clone(&pm.pixmap)),
            sampler: peniko::ImageSampler::default().with_quality(peniko::ImageQuality::Medium).with_extend(peniko::Extend::Pad),
        });
        ctx.set_paint_transform(Affine::translate((x0, y0)) * Affine::scale_non_uniform(iw / pw, ih / ph));
        ctx.fill_rect(&kurbo::Rect::new(x0.max(0.0), y0.max(0.0), (x0 + iw).min(w), (y0 + ih).min(h)));
        ctx.reset_paint_transform();
        return;
    }
    // Tiles at the picture's natural size, whatever size its cached pixmap is kept at. A repeat
    // steps by the pixmap's whole size (a partial last sample included), so a tile is scaled by
    // that and not by the fractional extent, which would make each tile too wide.
    let (sx, sy) = if tile { (0.75 * nw / f64::from(pm.width().max(1)), 0.75 * nh / f64::from(pm.height().max(1))) } else { (w / pw, h / ph) };
    let extend = if tile { peniko::Extend::Repeat } else { peniko::Extend::Pad };
    ctx.set_transform(view);
    ctx.set_paint(vello_cpu::Image {
        image: vello_cpu::ImageSource::Pixmap(Arc::clone(&pm.pixmap)),
        sampler: peniko::ImageSampler::default().with_quality(peniko::ImageQuality::Medium).with_extend(extend),
    });
    ctx.set_paint_transform(Affine::scale_non_uniform(sx, sy));
    ctx.fill_rect(&kurbo::Rect::new(0.0, 0.0, w, h));
    ctx.reset_paint_transform();
}

/// The decoded picture for a media key, kept at the size it is drawn at: `need` is the device
/// pixels its whole picture covers ([`picture_need`]). The cache holds it at a power-of-two step
/// of its full size ([`level_for`]), the step in the key, so a page of phone photos fits and
/// redraws without decoding again. A picture drawn at its full size or larger is kept whole,
/// unless it is too large for the cache, when it is reduced by whatever whole factor fits it
/// ([`RasterLevel::cacheable`]). The result also says how much of the picture each sample covers.
pub(crate) fn pixmap_for(doc: &Document, key: &str, fx: wordcraft_doc::picfx::PicFx, need: (f64, f64)) -> Decoded {
    let Some(bytes) = doc.media.get(key) else { return Err(Refusal::NotAPicture) };
    let fx = fx.clamped();
    let base = base_key(key, fx);
    let level = wanted_level(bytes, need);
    if let Some(v) = PREFETCHED.with_borrow(|m| if m.is_empty() { None } else { m.get(&(level_key(&base, level), src_id(bytes))).cloned() }) {
        return v;
    }
    pixmap_at(bytes, &base, fx, level)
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

/// Largest exponent of the step a picture is kept at (a step of `1 << level` source pixels): past
/// 2^15 a side of a `Pixmap`, a `u16`, cannot shrink further.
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

fn wanted_level(src: &[u8], need: (f64, f64)) -> u32 {
    let natural = if need.0.is_finite() && need.1.is_finite() { wordcraft_geom::picture::dimensions(src) } else { None };
    level_for(natural, need)
}

/// A pixmap whose samples represent `step` by `step` source blocks, with partial edge blocks.
#[derive(Clone)]
pub(crate) struct RasterLevel {
    pub(crate) pixmap: Arc<Pixmap>,
    source: (usize, usize),
    step: usize,
}

impl std::ops::Deref for RasterLevel {
    type Target = Pixmap;

    fn deref(&self) -> &Pixmap {
        &self.pixmap
    }
}

impl RasterLevel {
    fn full(pixmap: Arc<Pixmap>) -> Self {
        let source = (usize::from(pixmap.width()), usize::from(pixmap.height()));
        Self { pixmap, source, step: 1 }
    }

    /// The picture's sides in samples of this level: the source's sides over the step. The last
    /// sample of a side that is not a multiple of the step covers only part of one, so this is
    /// not the pixmap's size then; paint scales use it so every source pixel keeps its place.
    pub(crate) fn extent(&self) -> (f64, f64) {
        let step = self.step.max(1) as f64;
        ((self.source.0 as f64 / step).max(1.0), (self.source.1 as f64 / step).max(1.0))
    }

    fn reduce(self, factor: usize) -> Self {
        if factor == 1 {
            return self;
        }
        let pixmap = Arc::new(average_blocks(&self.pixmap, factor, self.source, self.step));
        Self { pixmap, source: self.source, step: self.step * factor }
    }

    fn at_level(self, level: u32) -> Self {
        let target = 1usize << level;
        let factor = if target.is_multiple_of(self.step) {
            target / self.step
        } else {
            // A picture larger than the whole cache may already be reduced by a different factor.
            // Keep at least the requested pixel size whenever the budget-sized copy allows it.
            let size = (self.source.0.div_ceil(target), self.source.1.div_ceil(target));
            reduction_factor(&self.pixmap, size)
        };
        self.reduce(factor)
    }

    fn cacheable(self) -> Self {
        let factor = if bitmap_bytes(&self.pixmap) <= CACHE_BYTES { 1 } else { shrink_factor(&self.pixmap, (CACHE_BYTES / 2 / 4) as u64) };
        self.reduce(factor)
    }
}

/// Decodes in progress, by base key and source: a render that needs a picture another render is
/// decoding waits for it and takes its pixels (at its own step), instead of decoding it again. The
/// slot keeps the whole decode only while someone waits on it.
type Slot = Arc<Mutex<Option<Decoded>>>;
type CachedRaster = Result<RasterLevel, Refusal>;

#[derive(Default)]
struct RasterCache {
    levels: MediaCache<CachedRaster>,
    decoding: HashMap<(String, usize), Slot>,
}

impl RasterCache {
    /// The refusal or nearest finer level. The caller reduces it after releasing the cache lock.
    fn get(&mut self, src: &Arc<Vec<u8>>, base: &str, level: u32) -> Option<(u32, CachedRaster)> {
        (0..=level).rev().find_map(|i| self.levels.get(&level_key(base, i), src).map(|v| (i, v)))
    }
}

fn images() -> &'static Mutex<RasterCache> {
    static C: std::sync::OnceLock<Mutex<RasterCache>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(RasterCache::default()))
}

/// Resolves a hit to the requested level; zooming out can use a finer cached pixmap.
fn resolve_hit(src: &Arc<Vec<u8>>, base: &str, level: u32, hit: (u32, CachedRaster)) -> Decoded {
    let (cached_level, result) = hit;
    let raster = result?;
    if cached_level == level {
        return Ok(raster);
    }
    let finer_step = raster.step;
    let raster = raster.at_level(level);
    Ok(if raster.step == finer_step { raster } else { store(src, base, level, raster) })
}

fn store(src: &Arc<Vec<u8>>, base: &str, level: u32, raster: RasterLevel) -> RasterLevel {
    let raster = raster.cacheable();
    lock(images()).levels.insert(&level_key(base, level), src, Ok(raster.clone()), bitmap_bytes(&raster.pixmap));
    raster
}

/// The picture `src` with `fx` at `level`: from the cache, from a decode another render has in
/// progress, or decoded here, once.
fn pixmap_at(src: &Arc<Vec<u8>>, base: &str, fx: wordcraft_doc::picfx::PicFx, level: u32) -> Decoded {
    let (id, slot) = {
        // Check for a cached level and register a miss under the same lock used to retire slots.
        let mut cache = lock(images());
        if let Some(hit) = cache.get(src, base, level) {
            drop(cache);
            return resolve_hit(src, base, level, hit);
        }
        #[cfg(test)]
        ON_RASTER_MISS.with_borrow_mut(|hook| {
            if let Some(hook) = hook.take() {
                hook();
            }
        });
        let id = (base.to_string(), src_id(src));
        let slot = cache.decoding.entry(id.clone()).or_default().clone();
        (id, slot)
    };
    let out = {
        let mut full = lock(&slot);
        let hit = lock(images()).get(src, base, level);
        match hit {
            Some(hit) => resolve_hit(src, base, level, hit),
            None => {
                let decoded = full.get_or_insert_with(|| decode_full(src, fx)).clone();
                match decoded {
                    Ok(full) => Ok(store(src, base, level, full.at_level(level))),
                    Err(refusal) => {
                        lock(images()).levels.insert(base, src, Err(refusal.clone()), 0);
                        Err(refusal)
                    }
                }
            }
        }
    };
    // Each one lets go of the slot before looking, so the last one out always sees only the map's.
    let mine = Arc::downgrade(&slot);
    drop(slot);
    let mut cache = lock(images());
    if cache.decoding.get(&id).is_some_and(|s| std::ptr::eq(Arc::as_ptr(s), mine.as_ptr()) && Arc::strong_count(s) == 1) {
        cache.decoding.remove(&id);
    }
    out
}

/// Decodes a picture at its full size.
fn decode_full(src: &Arc<Vec<u8>>, fx: wordcraft_doc::picfx::PicFx) -> Decoded {
    #[cfg(test)]
    lock(&DECODED).push((src_id(src), std::thread::current().id()));
    decode_pixmap_checked(src, fx).map(|pm| RasterLevel::full(Arc::new(pm)))
}

/// Every full decode in tests, by source allocation and the thread it ran on ([`decodes`]).
/// Draw the page's background fill (Design › Page Color › Fill Effects) behind the content:
/// gradient, then pattern, then a picture or texture (Word keeps one fill; a file that states
/// more draws them in that order). A dark page inks the gradient and pattern colours; a picture
/// keeps its own, as [`RenderOptions::dark`] says.
pub(crate) fn draw_page_background(ctx: &mut RenderContext, doc: &Document, page: &Page, view: Affine, opts: &crate::RenderOptions) {
    draw_page_gradient(ctx, doc, page, view, opts);
    draw_page_pattern(ctx, doc, page, view, opts);
    let alpha = doc.settings.page_picture.as_ref().map_or(1.0, |p| 1.0 - p.transparency.clamp(0.0, 100.0) / 100.0);
    if alpha <= 0.0 {
        return;
    }
    if alpha < 1.0 {
        ctx.push_opacity_layer(alpha);
    }
    draw_page_picture(ctx, doc, page, view);
    if alpha < 1.0 {
        ctx.pop_layer();
    }
}

/// The page's fill area in page points: the document page, without the Print Markup area beside
/// it that holds comment balloons (`page.markup`), so a fill doesn't paint the comment column or
/// stretch past the page; at least 1 pt wide, as `draw_watermark` keeps the page it draws on.
/// `None` for a page of no finite size.
pub(crate) fn page_fill_rect(page: &Page) -> Option<kurbo::Rect> {
    if !(page.w.is_finite() && page.h.is_finite()) {
        return None;
    }
    let w = f64::from((page.w - page.markup.max(0.0)).max(1.0));
    let h = f64::from(page.h);
    (h > 0.0).then(|| kurbo::Rect::new(0.0, 0.0, w, h))
}

/// Where a page gradient's line runs, in page points: through the centre of the page's fill area
/// (and so its document page), long enough to cover both its corners. 0° runs left to right and
/// 90° top to bottom; `scaled` takes the angle of the page squashed to a square, as a shape fill's
/// gradient does; a non-linear kind, or none, runs top to bottom.
pub(crate) fn page_gradient_line(page: &Page, g: &wordcraft_doc::fill::Gradient) -> Option<((f32, f32), (f32, f32))> {
    let rect = page_fill_rect(page)?;
    let (w, h) = (rect.width(), rect.height());
    // A `scaled` line takes the angle of the page squashed to a square, as a shape fill's gradient
    // does; a path gradient or no angle runs top to bottom, as it did.
    let (dx, dy) = g.kind.linear_direction(w as f32, h as f32).map(|(x, y)| (x as f64, y as f64)).unwrap_or((0.0, 1.0));
    let len = w * dx.abs() + h * dy.abs();
    let (cx, cy) = (w / 2.0, h / 2.0);
    let end = |k: f64| ((cx + dx * len / 2.0 * k) as f32, (cy + dy * len / 2.0 * k) as f32);
    Some((end(-1.0), end(1.0)))
}

/// The page gradient as a [`wordcraft_layout::display::Paint`], its stops passed through `ink`
/// and at their transparencies, over the page's fill area: `background_at` samples it where the
/// caret sits, so the caret contrasts with the gradient there. `None` for a page without gradient
/// geometry or with fewer than two stops (the raster draws none either).
pub(crate) fn page_gradient_paint(
    page: &Page,
    g: &wordcraft_doc::fill::Gradient,
    ink: impl Fn(wordcraft_doc::props::Rgb) -> wordcraft_doc::props::Rgb,
) -> Option<wordcraft_layout::display::Paint> {
    use wordcraft_layout::display::Paint;
    let (p0, p1) = page_gradient_line(page, g)?;
    let mut stops: Vec<(f32, wordcraft_doc::props::Rgb, f32)> = g
        .stops
        .iter()
        .filter(|s| s.pos.is_finite())
        .map(|s| ((s.pos / 100.0).clamp(0.0, 1.0), ink(s.color), 1.0 - s.transparency.clamp(0.0, 100.0) / 100.0))
        .collect();
    // A document file can keep its stops out of order; the raster and the caret sample the
    // same line, so both read them in position order.
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    (stops.len() >= 2).then_some(Paint::Linear { p0, p1, stops })
}

/// A linear gradient page background, at its angle (0° = left to right, 90° = top to bottom) and
/// each stop's transparency.
fn draw_page_gradient(ctx: &mut RenderContext, doc: &Document, page: &Page, view: Affine, opts: &crate::RenderOptions) {
    let Some(g) = &doc.settings.page_gradient else { return };
    let (Some(rect), Some((p0, p1))) = (page_fill_rect(page), page_gradient_line(page, g)) else { return };
    let mut ordered: Vec<(f32, peniko::ColorStop)> = g
        .stops
        .iter()
        .filter(|s| s.pos.is_finite())
        .map(|s| {
            let pos = (f64::from(s.pos) / 100.0).clamp(0.0, 1.0) as f32;
            (pos, peniko::ColorStop::from((pos, crate::color(opts.ink(s.color), 1.0 - s.transparency.clamp(0.0, 100.0) / 100.0))))
        })
        .collect();
    ordered.sort_by(|a, b| a.0.total_cmp(&b.0));
    let stops: Vec<peniko::ColorStop> = ordered.into_iter().map(|(_, s)| s).collect();
    if stops.len() < 2 {
        return;
    }
    ctx.set_transform(view);
    ctx.set_paint(peniko::Gradient::new_linear(p0, p1).with_stops(stops.as_slice()));
    ctx.fill_rect(&rect);
}

/// A pattern page background: the preset's tile, repeated over the page at 8 points.
fn draw_page_pattern(ctx: &mut RenderContext, doc: &Document, page: &Page, view: Affine, opts: &crate::RenderOptions) {
    let Some(p) = &doc.settings.page_pattern else { return };
    let Some(rect) = page_fill_rect(page) else { return };
    let p = wordcraft_doc::PagePattern { fore: opts.ink(p.fore), back: opts.ink(p.back), ..p.sanitized() };
    let Some(pm) = pattern_pixmap(&p) else { return };
    const TILE: f32 = 8.0;
    let alpha = 1.0 - p.transparency / 100.0;
    if alpha <= 0.0 {
        return;
    }
    ctx.set_transform(view);
    ctx.set_paint(vello_cpu::Image {
        image: vello_cpu::ImageSource::Pixmap(pm.clone()),
        sampler: peniko::ImageSampler::default().with_quality(peniko::ImageQuality::Medium).with_extend(peniko::Extend::Repeat),
    });
    let side = f64::from(pm.width().max(1));
    ctx.set_paint_transform(Affine::scale(f64::from(TILE) / side));
    if alpha < 1.0 {
        ctx.push_opacity_layer(alpha);
    }
    ctx.fill_rect(&rect);
    if alpha < 1.0 {
        ctx.pop_layer();
    }
    ctx.reset_paint_transform();
}

/// Pixels on a side of a pattern's tile: 4 per point at the 8-point tile, so ink edges are soft.
const PATTERN_TILE_PX: u32 = 32;

/// The tile of `p` as a small premultiplied pixmap, its ink over its paper colour, for the
/// renderer to repeat (the PDF draws the same geometry as vector marks).
fn pattern_pixmap(p: &wordcraft_doc::PagePattern) -> Option<Arc<Pixmap>> {
    let tile = p.tile();
    let (fore, back) = (p.fore, p.back);
    let side = PATTERN_TILE_PX as usize;
    let mut data = Vec::with_capacity(side * side * 4);
    const SUB: usize = 3;
    for y in 0..side {
        for x in 0..side {
            let mut hits = 0u32;
            for sy in 0..SUB {
                for sx in 0..SUB {
                    let fx = (x as f32 + (sx as f32 + 0.5) / SUB as f32) / side as f32;
                    let fy = (y as f32 + (sy as f32 + 0.5) / SUB as f32) / side as f32;
                    if in_wrapped_tile(&tile, fx, fy) {
                        hits += 1;
                    }
                }
            }
            let k = hits as f32 / (SUB * SUB) as f32;
            let mix = |a: u8, b: u8| (f32::from(a) * k + f32::from(b) * (1.0 - k)) as u8;
            data.push(vello_cpu::color::PremulRgba8 { r: mix(fore.0, back.0), g: mix(fore.1, back.1), b: mix(fore.2, back.2), a: 255 });
        }
    }
    Some(Arc::new(Pixmap::from_parts(data, PATTERN_TILE_PX as u16, PATTERN_TILE_PX as u16)))
}

/// A pattern page background, at page point (`x`, `y`): the tile repeated there (an 8-point
/// pitch, sampled over one pixel as the raster does), its foreground over the gaps' back colour,
/// and the pattern's transparency as the alpha to composite that with over the paper. The
/// colours pass through `ink`. `None` for a page of no finite size.
pub(crate) fn page_pattern_at(
    p: &wordcraft_doc::PagePattern,
    page: &Page,
    x: f32,
    y: f32,
    ink: impl Fn(wordcraft_doc::props::Rgb) -> wordcraft_doc::props::Rgb,
) -> Option<(wordcraft_doc::props::Rgb, f32)> {
    use wordcraft_doc::props::Rgb;
    let rect = page_fill_rect(page)?;
    let p = p.sanitized();
    let alpha = (1.0 - p.transparency.clamp(0.0, 100.0) / 100.0).clamp(0.0, 1.0);
    let tile = p.tile();
    let k = pattern_coverage(&tile, &rect, x, y);
    let (fore, back) = (ink(p.fore), ink(p.back));
    let mix = |a: u8, b: u8| (f32::from(a) * k + f32::from(b) * (1.0 - k)).round().clamp(0.0, 255.0) as u8;
    Some((Rgb(mix(fore.0, back.0), mix(fore.1, back.1), mix(fore.2, back.2)), alpha))
}

/// How much of the pattern's tile covers the point (`0` in a gap, `1` in ink): one pixel's box
/// around it, sampled the way `pattern_pixmap` samples each of its pixels (soft ink edges, no
/// binary guess).
fn pattern_coverage(tile: &wordcraft_doc::PatternTile, rect: &kurbo::Rect, x: f32, y: f32) -> f32 {
    const TILE: f32 = 8.0;
    const SUB: usize = 3;
    let (mut hits, mut n) = (0u32, 0u32);
    for sy in 0..SUB {
        for sx in 0..SUB {
            let dx = ((sx as f32 + 0.5) / SUB as f32 - 0.5) * 0.25;
            let dy = ((sy as f32 + 0.5) / SUB as f32 - 0.5) * 0.25;
            let fx = (x - rect.x0 as f32 + dx).rem_euclid(TILE) / TILE;
            let fy = (y - rect.y0 as f32 + dy).rem_euclid(TILE) / TILE;
            n += 1;
            if in_wrapped_tile(tile, fx, fy) {
                hits += 1;
            }
        }
    }
    hits as f32 / n as f32
}

/// Bounded candidate positions inside `rect` (page points) where the pattern paints ink and where
/// it leaves the paper: the most-covered and least-covered points of an integer-indexed scan. The
/// caller evaluates the completed fill at these positions (picture opacity can hide an ink mark),
/// so a colour read there is one that actually occurs.
pub(crate) fn page_pattern_candidates(p: &wordcraft_doc::PagePattern, page: &Page, rect: (f32, f32, f32, f32)) -> Vec<(f32, f32)> {
    let Some(fill) = page_fill_rect(page) else { return Vec::new() };
    let (x0, y0, x1, y1) = rect;
    if !(x1 > x0 && y1 > y0) {
        return Vec::new();
    }
    let p = p.sanitized();
    let tile = p.tile();
    // The pattern repeats every 8 points: scan one tile on a fixed integer grid, then place those
    // offsets at the tile periods that fall inside the rectangle. The loops are bounded at any
    // page coordinate (a float step can vanish around 134217728 points).
    const TILE: f32 = 8.0;
    const SUB: usize = 16;
    let mut scored: Vec<(f32, f32, f32)> = Vec::with_capacity((SUB + 1) * (SUB + 1));
    for iy in 0..=SUB {
        let v = TILE * iy as f32 / SUB as f32;
        for ix in 0..=SUB {
            let u = TILE * ix as f32 / SUB as f32;
            let k = pattern_coverage(&tile, &fill, fill.x0 as f32 + u, fill.y0 as f32 + v);
            scored.push((k, u, v));
        }
    }
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));
    let mut offsets: Vec<(f32, f32)> = Vec::new();
    let mut push_offset = |offsets: &mut Vec<(f32, f32)>, u: f32, v: f32| {
        if !offsets.iter().any(|(ou, ov)| (ou - u).abs() < 1e-4 && (ov - v).abs() < 1e-4) {
            offsets.push((u, v));
        }
    };
    // Several ink offsets (so one hidden by an opaque picture does not hide the rest) and two gap
    // offsets for the light end.
    for &(k, u, v) in scored.iter().take(12) {
        if k > 0.0 && offsets.len() < 4 {
            push_offset(&mut offsets, u, v);
        }
    }
    for &(_, u, v) in scored.iter().rev().take(4) {
        if offsets.len() < 6 {
            push_offset(&mut offsets, u, v);
        }
    }
    let mut out: Vec<(f32, f32)> = Vec::new();
    let fx = f64::from(fill.x0);
    let fy = f64::from(fill.y0);
    'offsets: for (u, v) in offsets {
        let periods = |lo: f64, hi: f64, base: f64, offset: f32| -> Vec<f64> {
            let start = ((lo - base - f64::from(offset)) / f64::from(TILE)).ceil();
            let end = ((hi - base - f64::from(offset)) / f64::from(TILE)).floor();
            if !(start.is_finite() && end.is_finite()) || start > end {
                return Vec::new();
            }
            let mid = ((start + end) / 2.0).floor();
            let mut v = vec![start];
            if mid != start && mid != end {
                v.push(mid);
            }
            if end != start {
                v.push(end);
            }
            v
        };
        let xs = periods(f64::from(x0), f64::from(x1), fx, u);
        let ys = periods(f64::from(y0), f64::from(y1), fy, v);
        for m in &xs {
            for n in &ys {
                let x = (fx + m * f64::from(TILE) + f64::from(u)) as f32;
                let y = (fy + n * f64::from(TILE) + f64::from(v)) as f32;
                if x >= x0 && x <= x1 && y >= y0 && y <= y1 && !out.iter().any(|(ox, oy)| (ox - x).abs() < 1e-4 && (oy - y).abs() < 1e-4) {
                    out.push((x, y));
                }
                if out.len() >= 12 {
                    break 'offsets;
                }
            }
        }
    }
    out
}

/// A page picture at page point (`x`, `y`): its own colour and alpha (the picture's transparency
/// times the pixel's alpha), for the caller to composite over the gradient and pattern under it.
/// `None` outside a centred picture or when it can't be read. A picture keeps its own colours on
/// a dark page, as the raster draws it.
pub(crate) fn page_picture_at(
    doc: &Document,
    pic: &wordcraft_doc::PagePicture,
    page: &Page,
    x: f32,
    y: f32,
) -> Option<(wordcraft_doc::props::Rgb, f32)> {
    let bytes = doc.media.get(&pic.media)?;
    let (nw, nh) = wordcraft_geom::picture::background_size(bytes)?;
    let (nw, nh) = (f64::from(nw), f64::from(nh));
    let rect = page_fill_rect(page)?;
    let (w, h) = (rect.width().min(1e6), rect.height().min(1e6));
    if !(w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0) {
        return None;
    }
    let (fx, fy) = (f64::from(x) - rect.x0, f64::from(y) - rect.y0);
    if !(0.0 <= fx && fx <= w && 0.0 <= fy && fy <= h) {
        return None;
    }
    let transparency = (1.0 - pic.transparency.clamp(0.0, 100.0) / 100.0).clamp(0.0, 1.0);
    if transparency <= 0.0 {
        return None;
    }
    let tile = pic.fill_type.eq_ignore_ascii_case("tile");
    let center = pic.fill_type.eq_ignore_ascii_case("center");
    let (natural_w, natural_h) = (0.75 * nw, 0.75 * nh);
    if natural_w <= 0.0 || natural_h <= 0.0 {
        return None;
    }
    let (u, v) = if center {
        let (x0, y0) = ((w - natural_w) / 2.0, (h - natural_h) / 2.0);
        if fx < x0 || fx > x0 + natural_w || fy < y0 || fy > y0 + natural_h {
            return None;
        }
        ((fx - x0) / natural_w, (fy - y0) / natural_h)
    } else if tile {
        ((fx % natural_w) / natural_w, (fy % natural_h) / natural_h)
    } else {
        (fx / w, fy / h)
    };
    if !(u.is_finite() && v.is_finite()) {
        return None;
    }
    // At the resolution it is drawn at: the page's points for a stretched picture, natural points
    // for a tiled or centred one, bounded so a huge picture isn't decoded whole just to sample
    // one colour.
    let need = if center || tile { (natural_w.min(2048.0), natural_h.min(2048.0)) } else { (w, h) };
    let pm = pixmap_for(doc, &pic.media, wordcraft_doc::picfx::PicFx::default(), need).ok()?;
    let (pw, ph) = (usize::from(pm.width()), usize::from(pm.height()));
    if pw == 0 || ph == 0 {
        return None;
    }
    let px = ((u.clamp(0.0, 1.0) * pw as f64) as usize).min(pw - 1);
    let py = ((v.clamp(0.0, 1.0) * ph as f64) as usize).min(ph - 1);
    let pixel = *pm.data().get(py * pw + px)?;
    let pa = f32::from(pixel.a);
    if pa <= 0.0 {
        return None;
    }
    // The pixmap is premultiplied: un-premultiply the colour and keep the effective alpha for the
    // caller's compositing.
    let k = 255.0 / pa;
    let colour = wordcraft_doc::props::Rgb(
        (f32::from(pixel.r) * k).round().clamp(0.0, 255.0) as u8,
        (f32::from(pixel.g) * k).round().clamp(0.0, 255.0) as u8,
        (f32::from(pixel.b) * k).round().clamp(0.0, 255.0) as u8,
    );
    Some((colour, transparency * (pa / 255.0)))
}

/// Whether the repeated pattern marks the unit point (`x`, `y`), counting the tile's wraps: a
/// stroke that runs past the tile's edge continues in the neighbouring tile, as the PDF's
/// repeated marks do, and sampling the tile's own copy alone left gaps at the seams.
fn in_wrapped_tile(t: &wordcraft_doc::PatternTile, x: f32, y: f32) -> bool {
    for oy in -1..=1 {
        for ox in -1..=1 {
            if in_pattern_tile(t, x + ox as f32, y + oy as f32) {
                return true;
            }
        }
    }
    false
}

/// Whether one copy of the tile marks the point (`x`, `y`).
fn in_pattern_tile(t: &wordcraft_doc::PatternTile, x: f32, y: f32) -> bool {
    for [rx, ry, rw, rh] in &t.rects {
        if x >= *rx && x <= rx + rw && y >= *ry && y <= ry + rh {
            return true;
        }
    }
    for [x0, y0, x1, y1, width] in &t.strokes {
        let (dx, dy) = (x1 - x0, y1 - y0);
        let len2 = dx * dx + dy * dy;
        // Butt caps, as the PDF strokes: a point past either end is outside the stroke.
        let k = if len2 > 0.0 { ((x - x0) * dx + (y - y0) * dy) / len2 } else { 0.0 };
        if !(0.0..=1.0).contains(&k) {
            continue;
        }
        let (px, py) = (x0 + dx * k, y0 + dy * k);
        if (x - px).hypot(y - py) <= width / 2.0 {
            return true;
        }
    }
    t.dots.iter().any(|[cx, cy, r]| (x - cx).hypot(y - cy) <= *r)
}
#[cfg(test)]
pub(crate) static DECODED: Mutex<Vec<(usize, std::thread::ThreadId)>> = Mutex::new(Vec::new());

#[cfg(test)]
thread_local! {
    static ON_RASTER_MISS: std::cell::RefCell<Option<Box<dyn FnOnce()>>> = const { std::cell::RefCell::new(None) };
    static FAIL_PREFETCH_SPAWN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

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
    /// Pictures prepared ahead for the page this thread is drawing ([`prefetch`]), by step key and
    /// source, so the draw loop finds them even when the cache has had to let some go.
    static PREFETCHED: std::cell::RefCell<HashMap<(String, usize), Decoded>> = std::cell::RefCell::new(HashMap::new());
}

/// Drops the pictures [`prefetch`] prepared for a page once the page is drawn.
pub(crate) struct Prefetched;

impl Drop for Prefetched {
    fn drop(&mut self) {
        PREFETCHED.with_borrow_mut(HashMap::clear);
    }
}

/// One picture a page needs.
struct Job {
    src: Arc<Vec<u8>>,
    base: String,
    fx: wordcraft_doc::picfx::PicFx,
    level: u32,
}

impl Job {
    fn key(&self) -> (String, usize) {
        (level_key(&self.base, self.level), src_id(&self.src))
    }
}

/// Holds cached pictures until the page is drawn and decodes two or more uncached pictures in
/// parallel. Nothing to do on the web (no threads) or on one core.
pub(crate) fn prefetch(doc: &Document, layers: &[(f32, Vec<Draw>)], view: Affine, visible: &kurbo::Rect) -> Prefetched {
    // One decoding thread a core; with one core there is nothing to win.
    static CORES: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let cores = *CORES.get_or_init(|| std::thread::available_parallelism().map_or(1, std::num::NonZero::get));
    let threads = if super::default_threads() == 0 { 1 } else { cores.min(usize::from(super::default_threads()) + 1) };
    prefetch_with_threads(doc, layers, view, visible, threads, wordcraft_geom::MAX_DECODED_BYTES)
}

fn prefetch_with_threads(
    doc: &Document,
    layers: &[(f32, Vec<Draw>)],
    view: Affine,
    visible: &kurbo::Rect,
    threads: usize,
    mut decode_budget: u64,
) -> Prefetched {
    let guard = Prefetched;
    if threads < 2 {
        return guard;
    }
    let mut pictures = Vec::new();
    let mut seen = HashSet::new();
    for (_, items) in layers {
        for it in items {
            wanted(doc, it, view, visible, &mut pictures, &mut seen);
        }
    }
    let mut hits = Vec::new();
    let mut jobs = Vec::new();
    for j in pictures {
        if let Some(hit) = lock(images()).get(&j.src, &j.base, j.level) {
            hits.push((j, hit));
        } else {
            jobs.push(j);
        }
    }
    // Keep references to all discovery hits before any derived level or decoded picture can
    // evict them. In particular, dropping a finer level here must not cause another full decode.
    PREFETCHED.with_borrow_mut(|m| m.extend(hits.into_iter().map(|(j, hit)| (j.key(), resolve_hit(&j.src, &j.base, j.level, hit)))));
    if jobs.len() < 2 {
        return guard;
    }
    // Reserve the shared decoder's peak for each cold picture, including the pixels kept for
    // drawing. Pictures beyond this combined budget are still available to the serial draw loop.
    jobs.retain(|job| {
        let Ok(probe) = wordcraft_geom::picture::probe(&job.src) else { return false };
        let Some(remaining) = decode_budget.checked_sub(probe.peak_bytes()) else { return false };
        decode_budget = remaining;
        true
    });
    if jobs.len() < 2 {
        return guard;
    }

    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = Mutex::new(Vec::with_capacity(jobs.len()));
    let worker = || {
        while let Some(j) = jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed)) {
            let v = pixmap_at(&j.src, &j.base, j.fx, j.level);
            lock(&done).push((j.key(), v));
        }
    };
    std::thread::scope(|s| {
        for _ in 0..jobs.len().min(threads) {
            if spawn_prefetch_worker(s, worker).is_err() {
                worker();
                break;
            }
        }
    });
    let done = done.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    PREFETCHED.with_borrow_mut(|m| m.extend(done));
    guard
}

fn spawn_prefetch_worker<'scope, 'env>(
    scope: &'scope std::thread::Scope<'scope, 'env>,
    worker: impl FnOnce() + Send + 'scope,
) -> std::io::Result<()> {
    #[cfg(test)]
    if FAIL_PREFETCH_SPAWN.with(|fail| fail.replace(false)) {
        return Err(std::io::ErrorKind::WouldBlock.into());
    }
    std::thread::Builder::new().spawn_scoped(scope, worker).map(|_| ())
}

/// Collects the raster pictures `it` draws, walking it as `draw` does: the same view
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
            let level = wanted_level(src, picture_need(&r, *crop, view));
            let job = Job { src: src.clone(), base, fx, level };
            if seen.insert(job.key()) {
                jobs.push(job);
            }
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

/// A decoded picture at a size the media cache keeps. One too large for the whole cache is
/// box-averaged down to half of it, so it is decoded once instead of on every render (#3665); pages
/// draw it scaled to its frame either way.
#[cfg(test)]
pub(crate) fn cacheable(pm: Arc<Pixmap>) -> Arc<Pixmap> {
    RasterLevel::full(pm).cacheable().pixmap
}

/// The largest whole reduction factor that keeps `pm` at least `size`.
fn reduction_factor(pm: &Pixmap, size: (usize, usize)) -> usize {
    let (w, h) = (usize::from(pm.width()), usize::from(pm.height()));
    let (tw, th) = (size.0.max(1), size.1.max(1));
    let fits = |k: usize| w.div_ceil(k) >= tw && h.div_ceil(k) >= th;
    let mut k = (w / tw).min(h / th).max(1);
    while k > 1 && !fits(k) {
        k -= 1;
    }
    while fits(k + 1) && k < w.max(h) {
        k += 1;
    }
    k
}

/// `pm` averaged over square blocks, the smallest whole number of pixels a side that brings it to
/// at most `max_pixels`; None when it already fits or none are allowed. Premultiplied pixels
/// average without colour fringes.
pub(crate) fn shrink(pm: &Pixmap, max_pixels: u64) -> Option<Pixmap> {
    let k = shrink_factor(pm, max_pixels);
    (k > 1).then(|| average_blocks(pm, k, (usize::from(pm.width()), usize::from(pm.height())), 1))
}

fn shrink_factor(pm: &Pixmap, max_pixels: u64) -> usize {
    let (w, h) = (usize::from(pm.width()), usize::from(pm.height()));
    if (w * h) as u64 <= max_pixels || max_pixels == 0 {
        return 1;
    }
    let mut k = (((w * h) as f64 / max_pixels as f64).sqrt().ceil() as usize).max(2);
    while (w.div_ceil(k) * h.div_ceil(k)) as u64 > max_pixels {
        k += 1;
    }
    k
}

fn row_band_bytes(row_bytes: usize, height: usize, factor: usize) -> usize {
    row_bytes * height.min(factor)
}

/// Average `k` × `k` blocks of premultiplied samples. Full samples have equal weight, and a
/// partial sample on the bottom or right represents only the source pixels it covers.
fn average_blocks(pm: &Pixmap, k: usize, source: (usize, usize), step: usize) -> Pixmap {
    let (w, h) = (usize::from(pm.width()), usize::from(pm.height()));
    let (nw, nh) = (w.div_ceil(k), h.div_ceil(k));
    let tail_w = source.0 - (w - 1) * step;
    let tail_h = source.1 - (h - 1) * step;
    let row_bytes = w * 4;
    let mut out = Vec::with_capacity(nw * nh);
    let mut cols = vec![0u32; row_bytes];
    for (oy, band) in pm.data_as_u8_slice().chunks(row_band_bytes(row_bytes, h, k)).enumerate() {
        cols.fill(0);
        for row in band.chunks_exact(row_bytes) {
            for (c, &v) in cols.iter_mut().zip(row) {
                *c += u32::from(v);
            }
        }
        let rows = (h - oy * k).min(k);
        let weight_y = if oy + 1 == nh && tail_h != step {
            let last_row = &band[band.len() - row_bytes..];
            for (sum, &last) in cols.iter_mut().zip(last_row) {
                let last = u32::from(last);
                *sum = (*sum - last) * step as u32 + last * tail_h as u32;
            }
            (rows - 1) * step + tail_h
        } else {
            rows
        };
        for (ox, block) in cols.chunks(4 * k).enumerate() {
            let mut sum = [0u64; 4];
            for px in block.as_chunks::<4>().0 {
                for (s, v) in sum.iter_mut().zip(px) {
                    *s += u64::from(*v);
                }
            }
            let columns = (w - ox * k).min(k);
            let weight_x = if ox + 1 == nw && tail_w != step {
                let last_column = &block[block.len() - 4..];
                for (sum, &last) in sum.iter_mut().zip(last_column) {
                    let last = u64::from(last);
                    *sum = (*sum - last) * step as u64 + last * tail_w as u64;
                }
                (columns - 1) * step + tail_w
            } else {
                columns
            };
            let n = weight_x as u64 * weight_y as u64;
            let [r, g, b, a] = sum.map(|s| ((s + n / 2) / n) as u8);
            out.push(vello_cpu::color::PremulRgba8 { r, g, b, a });
        }
    }
    Pixmap::from_parts(out, nw as u16, nh as u16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kurbo_rect;

    fn add_raster(doc: &mut Document, key: &str, img: image::RgbImage) {
        let png = wordcraft_geom::picture::encode_format(&image::DynamicImage::from(img), image::ImageFormat::Png).unwrap();
        doc.media.insert(key.to_string(), Arc::new(png));
    }

    fn prefetch_fixture(keys: &[&str]) -> (Document, Vec<Draw>, kurbo::Rect) {
        let mut doc = Document::new();
        let rect = wordcraft_geom::Rect::new(0.0, 0.0, 8.0, 8.0);
        let draws = keys
            .iter()
            .map(|&key| {
                add_raster(&mut doc, key, image::RgbImage::new(8, 8));
                Draw::Image {
                    rect,
                    media: key.to_string(),
                    link: None,
                    crop: [0.0; 4],
                    alpha: 1.0,
                    alt: String::new(),
                    fx: Default::default(),
                    decorative: false,
                }
            })
            .collect();
        (doc, draws, kurbo_rect(&rect))
    }

    #[test]
    fn prefetch_limits_the_combined_decode_peak_of_cold_pictures() {
        let keys = ["budget-first.png", "budget-second.png", "budget-third.png"];
        let (doc, draws, visible) = prefetch_fixture(&keys);
        let per_picture = wordcraft_geom::picture::probe(&doc.media[keys[0]]).unwrap().peak_bytes();
        let _held = prefetch_with_threads(&doc, &[(1.0, draws)], Affine::IDENTITY, &visible, 3, 2 * per_picture);
        PREFETCHED.with_borrow(|pictures| {
            assert_eq!(pictures.len(), 2);
            for key in &keys[..2] {
                assert!(pictures[&(key.to_string(), src_id(&doc.media[*key]))].is_ok());
            }
        });
        assert!(pixmap_for(&doc, keys[2], Default::default(), (8.0, 8.0)).is_ok(), "the remaining picture is decoded by the draw loop");
    }

    #[test]
    fn prefetch_falls_back_to_the_caller_when_a_worker_cannot_start() {
        let keys = ["fallback-first.png", "fallback-second.png"];
        let (doc, draws, visible) = prefetch_fixture(&keys);
        let before = keys.map(|key| decodes_here(&doc.media[key]));
        FAIL_PREFETCH_SPAWN.with(|fail| fail.set(true));
        let held = prefetch_with_threads(&doc, &[(1.0, draws)], Affine::IDENTITY, &visible, 2, wordcraft_geom::MAX_DECODED_BYTES);
        for (key, before) in keys.into_iter().zip(before) {
            assert_eq!(decodes_here(&doc.media[key]) - before, 1);
        }
        assert_eq!(PREFETCHED.with_borrow(HashMap::len), 2);
        drop(held);
        assert!(PREFETCHED.with_borrow(HashMap::is_empty));
    }

    #[test]
    fn prefetch_clears_discovery_hits_when_a_decode_panics() {
        let keys = ["unwind-warm.png", "unwind-first.png", "unwind-second.png"];
        let (doc, draws, visible) = prefetch_fixture(&keys);
        pixmap_for(&doc, keys[0], Default::default(), (8.0, 8.0)).unwrap();
        FAIL_PREFETCH_SPAWN.with(|fail| fail.set(true));
        ON_RASTER_MISS.with_borrow_mut(|hook| {
            *hook = Some(Box::new(|| {
                assert_eq!(PREFETCHED.with_borrow(HashMap::len), 1);
                panic!("injected decode failure");
            }));
        });
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            prefetch_with_threads(&doc, &[(1.0, draws)], Affine::IDENTITY, &visible, 2, wordcraft_geom::MAX_DECODED_BYTES)
        }));
        let failure = result.err().expect("the decode unwound");
        assert_eq!(failure.downcast_ref::<&str>(), Some(&"injected decode failure"));
        assert!(PREFETCHED.with_borrow(HashMap::is_empty));
    }

    #[test]
    fn a_cold_picture_uses_the_selected_power_of_two_blocks() {
        let key = "cold-power-of-two.png";
        let mut doc = Document::new();
        let img = image::RgbImage::from_fn(255, 255, |x, _| image::Rgb([if x >= 128 { 255 } else { 0 }; 3]));
        add_raster(&mut doc, key, img);
        let pm = pixmap_for(&doc, key, Default::default(), (2.0, 2.0)).unwrap();
        assert_eq!((pm.width(), pm.height()), (2, 2));
        assert!(pm.data()[0].r < 2 && pm.data()[1].r > 253, "the white half stays in the second block");
    }

    #[test]
    fn zooming_out_weights_the_partial_edge_samples() {
        let mut doc = Document::new();
        let (warm, cold) = ("weighted-warm.png", "weighted-cold.png");
        let img = image::RgbImage::from_fn(7, 7, |x, y| image::Rgb([if x == 6 || y == 6 { 255 } else { 0 }; 3]));
        add_raster(&mut doc, warm, img.clone());
        add_raster(&mut doc, cold, img);
        let finer = pixmap_for(&doc, warm, Default::default(), (4.0, 4.0)).unwrap();
        assert_eq!((finer.width(), finer.height()), (4, 4));
        let direct = pixmap_for(&doc, cold, Default::default(), (2.0, 2.0)).unwrap();
        let from_cache = pixmap_for(&doc, warm, Default::default(), (2.0, 2.0)).unwrap();
        assert_eq!((from_cache.width(), from_cache.height()), (2, 2));
        assert!(direct.data().iter().zip(from_cache.data()).all(|(direct, cached)| direct.r.abs_diff(cached.r) <= 1));
    }

    #[test]
    fn a_wide_single_row_picture_averages_a_band_that_fits_on_wasm() {
        let key = "wide-row-tiny-frame.png";
        let mut doc = Document::new();
        let img = image::RgbImage::from_fn(32768, 1, |x, _| image::Rgb([if x % 2 == 0 { 0 } else { 255 }; 3]));
        add_raster(&mut doc, key, img);
        // On 64-bit hosts the old multiplication did not overflow, but included rows that did not exist.
        assert_eq!(row_band_bytes(32768 * 4, 1, 32768), 32768 * 4);
        let pm = pixmap_for(&doc, key, Default::default(), (1.0, 1.0)).unwrap();
        assert_eq!((pm.width(), pm.height()), (1, 1));
        assert!(pm.data()[0].r.abs_diff(128) <= 1, "the single pixel averages the full width");
    }

    #[test]
    fn prefetch_holds_a_discovery_hit_after_its_cache_entries_are_evicted() {
        let key = "held-through-eviction.png";
        let mut doc = Document::new();
        add_raster(&mut doc, key, image::RgbImage::new(32, 32));
        let src = &doc.media[key];
        let before = decodes(src);
        pixmap_for(&doc, key, Default::default(), (16.0, 16.0)).unwrap();
        let rect = wordcraft_geom::Rect::new(0.0, 0.0, 8.0, 8.0);
        let draw = Draw::Image {
            rect,
            media: key.to_string(),
            link: None,
            crop: [0.0; 4],
            alpha: 1.0,
            alt: String::new(),
            fx: Default::default(),
            decorative: false,
        };
        let _held = prefetch_with_threads(&doc, &[(1.0, vec![draw])], Affine::IDENTITY, &kurbo_rect(&rect), 2, wordcraft_geom::MAX_DECODED_BYTES);
        {
            // Evict only this picture's entries to avoid disturbing independent render tests.
            let mut cache = lock(images());
            for level in 0..=2 {
                if let Some(entry) = cache.levels.map.remove(&level_key(key, level)) {
                    cache.levels.bytes -= entry.size;
                }
            }
        }
        let on_draw = pixmap_for(&doc, key, Default::default(), (8.0, 8.0)).unwrap();
        assert_eq!((on_draw.width(), on_draw.height()), (8, 8));
        assert_eq!(decodes(src) - before, 1, "the page keeps the derived level for drawing");
    }

    #[test]
    fn a_finer_request_can_register_before_an_overlapping_decode_retires() {
        let key = "overlapping-different-levels.png";
        let mut doc = Document::new();
        add_raster(&mut doc, key, image::RgbImage::new(32, 32));
        let src = &doc.media[key];
        let before = decodes(src);
        let id = (key.to_string(), src_id(src));
        // Keep the coarse caller's slot alive after it stores the coarse level, just before retirement.
        let coarse = lock(images()).decoding.entry(id.clone()).or_default().clone();
        pixmap_for(&doc, key, Default::default(), (8.0, 8.0)).unwrap();
        std::thread::scope(|scope| {
            let (missed, ready) = std::sync::mpsc::channel();
            let (resume, wait) = std::sync::mpsc::channel();
            let doc = &doc;
            let finer = scope.spawn(move || {
                ON_RASTER_MISS.with_borrow_mut(|hook| {
                    *hook = Some(Box::new(move || {
                        missed.send(()).unwrap();
                        wait.recv().unwrap();
                    }));
                });
                pixmap_for(doc, key, Default::default(), (32.0, 32.0)).unwrap()
            });
            ready.recv().unwrap();
            drop(coarse);
            // In a split lookup and registration, the coarse caller could retire the slot now.
            if let Ok(mut cache) = images().try_lock() {
                cache.decoding.remove(&id);
            }
            resume.send(()).unwrap();
            assert_eq!(finer.join().unwrap().width(), 32);
        });
        assert_eq!(decodes(src) - before, 1, "the finer request shares the original full decode");
    }
}
