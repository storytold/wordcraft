use super::names::{LocalName, east_asian_font};
use super::{
    Arc, AtomicU32, BezPath, DrawSettings, Engine, GlyphId, GlyphStyles, Hinting, HintingInstance, HintingOptions, Location, LocationRef,
    MetadataProvider, Ordering, OutlineGlyphFormat, OutlinePen, RwLock, Size, SmoothMode, Target,
};

/// The family used when a requested family is unknown (the UI sans).
pub const FALLBACK_FAMILY: &str = "Source Sans 3";

/// The bundled fonts (OFL), as font file bytes. Japanese fonts are not bundled: they come from
/// the optional craft-fonts build input ([`crate::japanese_document_fonts`]).
pub fn bundled() -> &'static [&'static [u8]] {
    BUNDLED
}

/// The bundled Inter Regular and SemiBold, each with its style name: the same bytes as in [`bundled`], so a caller
/// adds no second copy to the binary. The interface draws with them behind the suite's Inter, which is cut to Latin,
/// Greek and Cyrillic.
pub fn bundled_inter() -> [(&'static str, &'static [u8]); 2] {
    [("Regular", INTER_REGULAR), ("SemiBold", INTER_SEMIBOLD)]
}

static INTER_REGULAR: &[u8] = include_bytes!("../../../../assets/fonts/Inter-Regular.ttf");
static INTER_SEMIBOLD: &[u8] = include_bytes!("../../../../assets/fonts/Inter-SemiBold.ttf");

pub(super) static BUNDLED: &[&[u8]] = &[
    include_bytes!("../../../../assets/fonts/SourceSans3-Regular.ttf"),
    include_bytes!("../../../../assets/fonts/SourceSans3-Semibold.ttf"),
    include_bytes!("../../../../assets/fonts/SourceSans3-Bold.ttf"),
    include_bytes!("../../../../assets/fonts/SourceSans3-It.ttf"),
    include_bytes!("../../../../assets/fonts/SourceSerif4-Regular.ttf"),
    include_bytes!("../../../../assets/fonts/SourceSerif4-It.ttf"),
    include_bytes!("../../../../assets/fonts/SourceSerif4-Semibold.ttf"),
    include_bytes!("../../../../assets/fonts/SourceSerif4-Bold.ttf"),
    include_bytes!("../../../../assets/fonts/SourceSerif4-BoldIt.ttf"),
    INTER_REGULAR,
    include_bytes!("../../../../assets/fonts/Inter-Medium.ttf"),
    INTER_SEMIBOLD,
    include_bytes!("../../../../assets/fonts/Inter-Bold.ttf"),
    include_bytes!("../../../../assets/fonts/Inter-Italic.ttf"),
    include_bytes!("../../../../assets/fonts/Inter-BoldItalic.ttf"),
    include_bytes!("../../../../assets/fonts/JetBrainsMono-Regular.ttf"),
];

#[derive(Clone)]
pub(super) enum FontBytes {
    Static(&'static [u8]),
    Owned(Arc<Vec<u8>>),
    /// An added font's file, read the first time one of its faces is used.
    #[cfg(not(target_arch = "wasm32"))]
    File(Arc<super::user::catalog::FontFile>),
}

impl FontBytes {
    /// The font file's bytes (an added font's file is read the first time this is asked).
    pub(super) fn data(&self) -> &[u8] {
        match self {
            FontBytes::Static(b) => b,
            FontBytes::Owned(v) => v.as_slice(),
            #[cfg(not(target_arch = "wasm32"))]
            FontBytes::File(f) => f.data(),
        }
    }

    /// The shaper's view of the file's face `index`, at the location `coords` for variable fonts.
    pub(super) fn hb(&self, index: u32, coords: &[([u8; 4], f32)]) -> Option<harfrust::Font> {
        let source: harfrust::font::Source = match self {
            FontBytes::Static(b) => (*b).into(),
            FontBytes::Owned(v) => (v.clone() as Arc<dyn AsRef<[u8]> + Send + Sync>).into(),
            #[cfg(not(target_arch = "wasm32"))]
            FontBytes::File(f) => (f.clone() as Arc<dyn AsRef<[u8]> + Send + Sync>).into(),
        };
        let hb = harfrust::Font::new(source, index)?;
        Some(if coords.is_empty() { hb } else { hb.instance_builder().variations(coords.iter().map(|(t, v)| (harfrust::Tag::new(t), *v))).build() })
    }
}

/// One loaded font face.
pub struct FontFace {
    pub(super) id: u32,
    /// Typographic family name (e.g. "Source Sans 3").
    pub family: String,
    /// Typographic style name (e.g. "Semibold", "Italic").
    pub style: String,
    /// The family name Word lists and stores for the face (name ID 1 style, e.g. "Source Sans 3
    /// Semibold"): the typographic family for Regular, Bold and Italic faces, the family plus the
    /// other style words for the rest. See [`legacy_family`].
    pub legacy_family: String,
    /// The family's names in other languages (宋体 for SimSun), from the `name` table. Lookups by
    /// family name accept them; the font list shows them in a matching interface language.
    pub local_names: Vec<LocalName>,
    /// Exact OpenType full name (name ID 4), distinct from family and style names.
    pub(super) full_name: Option<String>,
    /// Exact OpenType PostScript name (name ID 6).
    pub(super) postscript: Option<String>,
    /// usWeightClass-style weight (400 = regular).
    pub weight: f32,
    pub italic: bool,
    pub(super) bytes: FontBytes,
    pub(super) index: u32,
    pub upem: f64,
    /// Ascender in font units (positive = up).
    pub ascent: f64,
    /// Descender in font units (positive = down).
    pub descent: f64,
    /// Cap height and x height in font units (estimated from the ascent when the font has no OS/2
    /// values).
    pub cap_height: f64,
    pub x_height: f64,
    /// Average character width in font units (`OS/2.xAvgCharWidth`), half the em for an East
    /// Asian font, whose average a platform's text metrics report as its half-width cell rather
    /// than the full-width figure in the table. Word's automatic spacing between East Asian and
    /// Latin text is half of it (see `wordcraft_layout::para::grid::auto_space`).
    pub avg_char_width: f64,
    /// The shaper's view of the face, at the named instance's location for variable fonts: made with
    /// the face, or when it is first shaped for an added font's face ([`FontFace::hb`]).
    pub(super) hb: std::sync::OnceLock<Option<harfrust::Font>>,
    /// Variable fonts: the named instance's axis settings (user units; empty = default instance)
    /// and the normalised location (read from the font when it is first used, for an added font's
    /// face).
    pub coords: Vec<([u8; 4], f32)>,
    pub(super) location: std::sync::OnceLock<Location>,
    /// An added font's face whose file is read on first use: what fallback searches and font lists
    /// ask of it, from the added fonts' catalogue, so asking never reads the file.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) described: Option<super::user::catalog::Described>,
    /// Basic Multilingual Plane coverage bitset, built on first use.
    pub(super) bmp: std::sync::OnceLock<Box<[u64]>>,
    /// The code points an added font's face maps (sorted, disjoint, inclusive ranges), read from
    /// its character map alone the first time a fallback search asks (`None` when they are too
    /// many to keep: the font is asked).
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) ranges: std::sync::OnceLock<Option<Box<[(u32, u32)]>>>,
    // Some legacy CJK fonts assemble their contours with TrueType instructions.
    pub(super) outline_hinter: std::sync::OnceLock<Option<HintingInstance>>,
    /// The autohinter's analysis of the font for screen hinting, made once for every size.
    pub(super) glyph_styles: std::sync::OnceLock<GlyphStyles>,
    /// Hinted draws so far, those that ran too long, and whether that turned hinting off
    /// ([`FontFace::count_hinted`]).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) hint_draws: std::sync::atomic::AtomicU32,
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub(super) hint_slow: std::sync::atomic::AtomicU32,
    pub(super) hinting_off: std::sync::atomic::AtomicBool,
    /// A hinted draw slower than this is a strike ([`HINT_STRIKE`]; tests shorten it).
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) hint_strike: std::time::Duration,
}

/// Limits on what a face's TrueType instructions may run over (#3692). skrifa's interpreter budget
/// counts instructions, not the points each one moves (SHZ, IUP… walk a whole zone), so a font with
/// huge zones turns a short program into billions of point moves. Real fonts stay far below: a
/// twilight zone of tens to hundreds of points, a stack of up to ~2,000 values, a few thousand
/// points a glyph. Past them, glyphs are drawn unhinted.
const MAX_HINT_TWILIGHT: u16 = 1024;

const MAX_HINT_STACK: u16 = 4096;

/// skrifa's buffer for one hinted glyph (points, stack, twilight zone, CVT and storage).
const MAX_HINT_GLYPH_BYTES: usize = 256 * 1024;

/// A hinted glyph slower than this is a strike against its face. A face under the limits above can
/// still take seconds for one glyph, so [`MIN_HINT_STRIKES`] strikes that are also at least one
/// in [`HINT_SLOW_RATIO`] of its hinted draws turn hinting off: a face that is slow throughout
/// stops after a few glyphs, while the odd draw slowed by a busy machine leaves a face hinted.
///
/// Wall-clock, not interpreter work: skrifa's own budget (a million instructions a program, not
/// settable) counts instructions, not the points each one moves, and it exposes no count of the
/// work done, so time is the only measure there is (#3827). Whether such a face stays hinted can
/// therefore depend on the machine, by design: only faces that need the interpreter to assemble
/// their contours (legacy CJK fonts such as DFKai-SB) are hinted at all, and those typically hint
/// a glyph in microseconds, so 50 ms is far above an honest face on a loaded machine; a face
/// that trips it is drawn unhinted (its outlines possibly misassembled) rather than freezing the
/// app. Native only (no clock on wasm).
#[cfg(not(target_arch = "wasm32"))]
pub(super) const HINT_STRIKE: std::time::Duration = std::time::Duration::from_millis(50);

#[cfg(not(target_arch = "wasm32"))]
const MIN_HINT_STRIKES: u32 = 3;

#[cfg(not(target_arch = "wasm32"))]
const HINT_SLOW_RATIO: u32 = 16;

/// A cheap `Copy` handle to a face. Faces are never unloaded, so the handle lives for the rest of
/// the process; unlike cloning an `Arc`, copying it touches no shared reference count (which made
/// parallel composition scale negatively).
#[derive(Clone, Copy)]
pub struct FaceRef(pub(crate) &'static FontFace);

impl FaceRef {
    /// The handle for a loaded face (memoised per face).
    pub fn of(face: &Arc<FontFace>) -> FaceRef {
        static LEAKED: RwLock<Vec<Option<&FontFace>>> = RwLock::new(Vec::new());
        let id = face.id as usize;
        if let Some(Some(f)) = LEAKED.read().unwrap_or_else(std::sync::PoisonError::into_inner).get(id) {
            return FaceRef(f);
        }
        let mut w = LEAKED.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        if w.len() <= id {
            w.resize(id + 1, None);
        }
        let f: &'static FontFace = w[id].unwrap_or_else(|| {
            let keep: &'static Arc<FontFace> = Box::leak(Box::new(face.clone()));
            keep
        });
        w[id] = Some(f);
        FaceRef(f)
    }
    pub fn get(self) -> &'static FontFace {
        self.0
    }
}

impl std::ops::Deref for FaceRef {
    type Target = FontFace;
    fn deref(&self) -> &FontFace {
        self.0
    }
}

impl std::fmt::Debug for FaceRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl PartialEq for FaceRef {
    fn eq(&self, o: &FaceRef) -> bool {
        self.0.id == o.0.id
    }
}

impl std::fmt::Debug for FontFace {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "FontFace({} {})", self.family, self.style)
    }
}

impl FontFace {
    /// The font file's bytes. An added font's file is read the first time this is asked (empty
    /// when it can't be read any more, see [`FontFace::usable`]).
    pub fn data(&self) -> &[u8] {
        self.bytes.data()
    }
    pub fn skrifa(&self) -> Option<skrifa::FontRef<'_>> {
        skrifa::FontRef::from_index(self.data(), self.index).ok()
    }
    /// The shaper's view of the face, at the named instance's location for variable fonts (`None` for
    /// an added font's face whose file can't be read any more).
    pub fn hb(&self) -> Option<&harfrust::Font> {
        self.hb.get_or_init(|| self.bytes.hb(self.index, &self.coords)).as_ref()
    }
    /// False for an added font's face whose file couldn't be read when it was first used: lookups
    /// pass over it, so its text falls back as for a font that isn't installed.
    pub fn usable(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if let FontBytes::File(f) = &self.bytes {
            return !f.failed();
        }
        true
    }
    /// Where in the design space glyphs, metrics and outlines come from.
    pub fn location(&self) -> LocationRef<'_> {
        self.location
            .get_or_init(|| match self.skrifa() {
                Some(f) if !self.coords.is_empty() => f.axes().location(self.coords.iter().map(|(t, v)| (skrifa::Tag::new(t), *v))),
                _ => Location::default(),
            })
            .into()
    }
    /// Is this a named instance of a variable font?
    pub fn is_variable(&self) -> bool {
        !self.coords.is_empty()
    }
    /// Face index within the font file (collections); 0 for plain fonts.
    pub fn index(&self) -> u32 {
        self.index
    }
    /// Unique id of this face within the process.
    pub fn id(&self) -> u32 {
        self.id
    }
    /// Counts a hinted draw, `slow` when it ran past [`HINT_STRIKE`]; true when it is the one that
    /// turns hinting off.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn count_hinted(&self, slow: bool) -> bool {
        let draws = self.hint_draws.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        if !slow {
            return false;
        }
        let slow = self.hint_slow.fetch_add(1, Ordering::Relaxed).saturating_add(1);
        slow >= MIN_HINT_STRIKES && slow.saturating_mul(HINT_SLOW_RATIO) >= draws && !self.hinting_off.swap(true, Ordering::Relaxed)
    }
    /// Glyph `gid`'s outline in font units, y-down (flipped), uncached: for faces the database
    /// doesn't keep (font list previews); others go through [`FontDb::outline`]'s cache.
    pub fn glyph_outline(&self, gid: u32) -> BezPath {
        self.draw_outline(gid, usize::MAX).path
    }
    /// [`FontFace::glyph_outline`], or None when the outline has more than `max_elements` path
    /// elements: drawing stops copying them at the limit, so a huge glyph is never built whole.
    pub fn glyph_outline_capped(&self, gid: u32, max_elements: usize) -> Option<BezPath> {
        let pen = self.draw_outline(gid, max_elements);
        (!pen.over).then_some(pen.path)
    }
    pub(super) fn draw_outline(&self, gid: u32, max_elements: usize) -> FlipPen {
        let mut pen = FlipPen { path: BezPath::new(), room: max_elements, over: false, hinted: false };
        if let Some(f) = self.skrifa()
            && let Some(g) = f.outline_glyphs().get(GlyphId::new(gid))
        {
            let hinter =
                self.hinter().filter(|_| !self.hinting_off.load(Ordering::Relaxed) && g.draw_memory_size(Hinting::Embedded) <= MAX_HINT_GLYPH_BYTES);
            #[cfg(not(target_arch = "wasm32"))]
            let started = std::time::Instant::now();
            let settings = hinter.map_or_else(|| DrawSettings::unhinted(Size::unscaled(), self.location()), |h| DrawSettings::hinted(h, false));
            pen.hinted = hinter.is_some();
            let mut drawn = g.draw(settings, &mut pen);
            #[cfg(not(target_arch = "wasm32"))]
            if hinter.is_some() && self.count_hinted(started.elapsed() > self.hint_strike) {
                log::warn!("Hinting glyph {gid} in {:?} took {:?}: drawing the face unhinted", self.family, started.elapsed());
            }
            // A draw that was hinted when hinting went off (by itself, or by another thread's draw
            // meanwhile) is the kind that was slow or misassembled: draw it again unhinted, so
            // the outline cache never keeps it (#3692).
            if pen.hinted && self.hinting_off.load(Ordering::Relaxed) {
                pen = FlipPen { path: BezPath::new(), room: max_elements, over: false, hinted: false };
                drawn = g.draw(DrawSettings::unhinted(Size::unscaled(), self.location()), &mut pen);
            }
            if let Err(e) = drawn {
                log::warn!("Cannot draw glyph {gid} in {:?}: {e}", self.family);
                pen.path = BezPath::new();
            }
        }
        pen
    }
    /// The face's TrueType interpreter, for the fonts that need one to assemble their contours and
    /// whose zones are within the limits ([`MAX_HINT_TWILIGHT`]).
    pub(super) fn hinter(&self) -> Option<&HintingInstance> {
        self.outline_hinter
            .get_or_init(|| {
                use skrifa::raw::TableProvider;
                let f = self.skrifa()?;
                let outlines = f.outline_glyphs();
                if !outlines.require_interpreter() {
                    return None;
                }
                let zones = f.maxp().ok().map(|m| (m.max_twilight_points().unwrap_or(0), m.max_stack_elements().unwrap_or(0)));
                if !zones.is_some_and(|(twilight, stack)| twilight <= MAX_HINT_TWILIGHT && stack <= MAX_HINT_STACK) {
                    log::warn!("{:?} asks for hinting zones of {zones:?}: drawing it unhinted", self.family);
                    return None;
                }
                // At UPEM pixels, hinted coordinates remain in font units. This
                // executes contour assembly without tying the cache to view zoom.
                HintingInstance::new(
                    &outlines,
                    Size::new(self.upem as f32),
                    self.location(),
                    HintingOptions { engine: Engine::Interpreter, target: Target::Mono },
                )
                .map_err(|e| log::warn!("Cannot initialize outline interpreter for {:?}: {e}", self.family))
                .ok()
            })
            .as_ref()
    }
    /// Glyph `gid`'s outline hinted for screen text at `ppem` device pixels per em, in device
    /// pixels, y-down (flipped), or `None` when the face can't be hinted. The hinting is light,
    /// as FreeType's `hintslight`: horizontal edges (baseline, x-height, cap height) move onto
    /// whole pixels, nothing moves sideways, so advances and layout stay as they are.
    pub(super) fn hinted_glyph_outline(&self, gid: u32, hinter: &HintingInstance) -> Option<BezPath> {
        let f = self.skrifa()?;
        let g = f.outline_glyphs().get(GlyphId::new(gid))?;
        let mut pen = FlipPen { path: BezPath::new(), room: usize::MAX, over: false, hinted: true };
        g.draw(DrawSettings::hinted(hinter, false), &mut pen).map_err(|e| log::warn!("Cannot hint glyph {gid} in {:?}: {e}", self.family)).ok()?;
        Some(pen.path)
    }

    /// A light hinting instance for `ppem` device pixels per em, with the engine FreeType's light
    /// hinting picks: the autohinter for TrueType outlines (their own instructions are ignored;
    /// measured against Firefox on Linux, the autohinter matches its rows of pixels and the
    /// TrueType instructions don't), the font's own hints for PostScript (CFF) outlines, and for
    /// fonts whose glyphs need their instructions to be assembled at all their instructions with
    /// the monochrome target, as skrifa requires for them.
    pub(super) fn screen_hinter(&self, ppem: f32) -> Option<HintingInstance> {
        let f = self.skrifa()?;
        let outlines = f.outline_glyphs();
        let light = Target::Smooth { mode: SmoothMode::Light, symmetric_rendering: true, preserve_linear_metrics: true };
        let (engine, target) = if outlines.require_interpreter() {
            // FreeType's "tricky" fonts (old CJK fonts that assemble glyphs with their
            // instructions): skrifa asks for the interpreter with the monochrome target, under
            // which the instructions may move points sideways, or glyphs come apart.
            (Engine::Interpreter, Target::Mono)
        } else if outlines.format() == Some(OutlineGlyphFormat::Glyf) {
            (Engine::Auto(Some(self.glyph_styles.get_or_init(|| GlyphStyles::new(&outlines)).clone())), light)
        } else {
            (Engine::Interpreter, light)
        };
        HintingInstance::new(&outlines, Size::new(ppem), self.location(), HintingOptions { engine, target })
            .map_err(|e| log::warn!("Cannot hint {:?} at {ppem} px: {e}", self.family))
            .ok()
    }
    /// Is `family` this face's typographic, legacy, full or PostScript name?
    pub fn named(&self, family: &str) -> bool {
        self.family.eq_ignore_ascii_case(family)
            || self.legacy_family.eq_ignore_ascii_case(family)
            || self.full_name.as_ref().is_some_and(|n| n.eq_ignore_ascii_case(family))
            || self.postscript.as_ref().is_some_and(|n| n.eq_ignore_ascii_case(family))
    }
    /// Does the face map `c` to a glyph?
    pub fn covers(&self, c: char) -> bool {
        let cp = c as u32;
        #[cfg(not(target_arch = "wasm32"))]
        if let FontBytes::File(file) = &self.bytes
            && let Some(ranges) = self.ranges.get_or_init(|| file.coverage(self.index))
        {
            // An added font's face: its character map alone, so fallback searches over hundreds of
            // added fonts don't read them whole.
            return !file.failed() && super::fallback_data::ranges_hold(ranges, cp);
        }
        if cp < 0x1_0000 {
            let bits = self.bmp.get_or_init(|| {
                let mut b = vec![0u64; 1024].into_boxed_slice();
                if let Some(f) = self.skrifa() {
                    for (cp, _) in f.charmap().mappings() {
                        if cp < 0x1_0000 {
                            b[(cp / 64) as usize] |= 1 << (cp % 64);
                        }
                    }
                }
                b
            });
            return bits[(cp / 64) as usize] & (1 << (cp % 64)) != 0;
        }
        self.skrifa().is_some_and(|f| f.charmap().map(c).is_some())
    }
    /// Does the face carry OpenType glyph substitution (GSUB)? Complex scripts (Myanmar, Khmer,
    /// Indic…) need it to reorder and stack; fonts with only Apple's AAT tables draw them unshaped.
    pub fn has_layout_tables(&self) -> bool {
        use skrifa::raw::TableProvider;
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(d) = &self.described {
            return d.layout_tables;
        }
        self.skrifa().is_some_and(|f| f.gsub().is_ok())
    }
    /// Units per em.
    pub fn units_per_em(&self) -> f64 {
        self.upem
    }
    /// (ascent, descent) in font units, both positive.
    pub fn vertical_metrics(&self) -> (f64, f64) {
        (self.ascent, self.descent)
    }
    /// Every mapped character and its glyph id, sorted by code point (the Glyphs panel).
    pub fn chars(&self) -> Vec<(char, u32)> {
        let Some(f) = self.skrifa() else { return vec![] };
        let mut v: Vec<(char, u32)> = f.charmap().mappings().filter_map(|(cp, g)| char::from_u32(cp).map(|c| (c, g.to_u32()))).collect();
        v.sort_unstable_by_key(|x| x.0);
        v.dedup_by_key(|x| x.0);
        v
    }
    /// Unscaled glyph metrics for repeated advance lookups on this face.
    pub fn unscaled_metrics(&self) -> UnscaledMetrics<'_> {
        UnscaledMetrics { metrics: self.skrifa().map(|f| f.glyph_metrics(Size::unscaled(), self.location())), fallback: self.upem * 0.5 }
    }
    /// Advance width of glyph `gid` in font units.
    pub fn advance(&self, gid: u32) -> f64 {
        self.unscaled_metrics().advance(gid)
    }
    /// Glyph id for `c` (0 = .notdef).
    pub fn glyph_for(&self, c: char) -> u32 {
        self.skrifa().and_then(|f| f.charmap().map(c)).map(|g| g.to_u32()).unwrap_or(0)
    }
    /// Is this an East Asian (Chinese, Japanese or Korean) font? Its OS/2 code pages say so
    /// (Shift-JIS, GB2312, Wansung, Big5, Johab), or, without them, it maps common ideographs.
    /// Word applies such a font to East Asian text too (`w:eastAsia`).
    pub fn is_east_asian(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(d) = &self.described {
            return d.east_asian;
        }
        self.skrifa().is_some_and(|f| east_asian_font(&f))
    }
    /// Is this a serif face? Checks family name conventions (e.g. Mincho, Song, Times vs Sans, Gothic, Arial),
    /// falling back to the OS/2 family class and Panose serif style.
    pub fn is_serif(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(d) = &self.described {
            return d.serif;
        }
        if is_explicit_sans(&self.family) {
            return false;
        }
        if is_explicit_serif(&self.family) {
            return true;
        }
        use skrifa::raw::TableProvider;
        if let Some(sk) = self.skrifa()
            && let Ok(os2) = sk.os2()
        {
            let class_id = (os2.s_family_class() >> 8) as u8;
            if (1..=5).contains(&class_id) || class_id == 7 {
                return true;
            }
            if class_id == 8 {
                return false;
            }
            let panose = os2.panose_10();
            if panose[0] == 2 {
                let serif_style = panose[1];
                if (2..=10).contains(&serif_style) {
                    return true;
                }
                if (11..=15).contains(&serif_style) {
                    return false;
                }
            }
        }
        false
    }
}

/// Unscaled glyph metrics for a [`FontFace`], built once and reused across glyph lookups.
pub struct UnscaledMetrics<'a> {
    metrics: Option<skrifa::metrics::GlyphMetrics<'a>>,
    fallback: f64,
}

impl UnscaledMetrics<'_> {
    /// Advance width of glyph `gid` in font units.
    pub fn advance(&self, gid: u32) -> f64 {
        self.metrics.as_ref().and_then(|gm| gm.advance_width(GlyphId::new(gid))).map(|a| a as f64).unwrap_or(self.fallback)
    }
}

/// Tokens identifying known sans-serif font families by naming convention (#5672).
const SANS_TOKENS: &[&str] = &[
    "sans",
    "gothic",
    "hei",
    "yahei",
    "simhei",
    "zenhei",
    "heiti",
    "meiryo",
    "pingfang",
    "dotum",
    "gulim",
    "malgun",
    "arial",
    "calibri",
    "aptos",
    "carlito",
    "inter",
    "helvetica",
    "segoe",
    "tahoma",
    "verdana",
];

/// Tokens identifying known serif font families by naming convention (#5672).
const SERIF_TOKENS: &[&str] = &[
    "serif",
    "mincho",
    "song",
    "songti",
    "simsun",
    "nsimsun",
    "fangsong",
    "ming",
    "mingti",
    "batang",
    "sun",
    "times",
    "cambria",
    "georgia",
    "garamond",
    "palatino",
    "century",
    "bookman",
    "baskerville",
    "caladea",
    "tinos",
];

/// Split a font family name into lowercased tokens along non-alphanumeric boundaries,
/// camelCase / acronym transitions, and letter-to-digit/digit-to-letter boundaries (#5672).
fn font_name_tokens(name: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut prev_char: Option<char> = None;
    let mut chars = name.chars().peekable();

    while let Some(c) = chars.next() {
        if !c.is_alphanumeric() {
            if !current.is_empty() {
                tokens.push(std::mem::take(&mut current).to_ascii_lowercase());
            }
            prev_char = None;
            continue;
        }
        let next_lower = chars.peek().is_some_and(|n| n.is_lowercase());
        let is_split = if let Some(prev) = prev_char {
            (prev.is_lowercase() && c.is_uppercase())
                || (prev.is_uppercase() && c.is_uppercase() && next_lower)
                || (prev.is_alphabetic() && c.is_numeric())
                || (prev.is_numeric() && c.is_alphabetic())
        } else {
            false
        };

        if is_split && !current.is_empty() {
            tokens.push(std::mem::take(&mut current).to_ascii_lowercase());
        }

        current.push(c);
        prev_char = Some(c);
    }

    if !current.is_empty() {
        tokens.push(current.to_ascii_lowercase());
    }

    let flattened: String = name.chars().filter(|c| c.is_alphanumeric()).collect::<String>().to_ascii_lowercase();
    if !flattened.is_empty() && !tokens.iter().any(|t| t == &flattened) {
        tokens.push(flattened);
    }

    tokens
}

/// Does a family name explicitly identify a sans-serif font by whole tokens?
fn is_explicit_sans(name: &str) -> bool {
    let tokens = font_name_tokens(name);
    tokens.iter().any(|t| SANS_TOKENS.contains(&t.as_str()))
}

/// Does a family name explicitly identify a serif font by whole tokens?
fn is_explicit_serif(name: &str) -> bool {
    let tokens = font_name_tokens(name);
    tokens.iter().any(|t| SERIF_TOKENS.contains(&t.as_str()))
}

pub(super) static NEXT_ID: AtomicU32 = AtomicU32::new(1);

/// Unhinted glyph outlines kept per (face, glyph).
pub(super) const OUTLINE_CACHE_MAX: usize = 16_384;
/// Screen-hinted outlines kept per (face, glyph, ppem bits); narrower than [`OUTLINE_CACHE_MAX`]
/// because zoom changes create entries per size.
pub(super) const HINTED_CACHE_MAX: usize = 8_192;
/// Hinting instances kept (one per face and text size on screen).
pub(super) const HINTER_CACHE_MAX: usize = 128;
/// Sizes hinted, in device pixels per em: below, text is too small to read anyway; above, the
/// half-pixel hinting moves is invisible (and each size would cost a cache entry).
pub(super) const HINT_PPEM: std::ops::RangeInclusive<f32> = 4.0..=96.0;

/// Collects an outline flipped to y-down, keeping at most `room` path elements (`over` once it
/// had to drop one).
pub(super) struct FlipPen {
    pub(super) path: BezPath,
    pub(super) room: usize,
    pub(super) over: bool,
    /// Drawn with the face's TrueType interpreter.
    pub(super) hinted: bool,
}

impl FlipPen {
    /// Take one element's room; false (and `over`) when there is none left.
    fn take(&mut self) -> bool {
        match self.room.checked_sub(1) {
            Some(room) if !self.over => {
                self.room = room;
                true
            }
            _ => {
                self.over = true;
                false
            }
        }
    }
}

impl OutlinePen for FlipPen {
    fn move_to(&mut self, x: f32, y: f32) {
        if self.take() {
            self.path.move_to((x as f64, -y as f64));
        }
    }
    fn line_to(&mut self, x: f32, y: f32) {
        if self.take() {
            self.path.line_to((x as f64, -y as f64));
        }
    }
    fn quad_to(&mut self, cx0: f32, cy0: f32, x: f32, y: f32) {
        if self.take() {
            self.path.quad_to((cx0 as f64, -cy0 as f64), (x as f64, -y as f64));
        }
    }
    fn curve_to(&mut self, cx0: f32, cy0: f32, cx1: f32, cy1: f32, x: f32, y: f32) {
        if self.take() {
            self.path.curve_to((cx0 as f64, -cy0 as f64), (cx1 as f64, -cy1 as f64), (x as f64, -y as f64));
        }
    }
    fn close(&mut self) {
        if self.take() {
            self.path.close_path();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whole_token_serif_sans_matching() {
        // #5672: Whole tokens match rather than bare substrings ("hei", "sun").
        assert!(!is_explicit_sans("Heisei Mincho"), "Heisei Mincho must not match sans 'hei'");
        assert!(is_explicit_serif("Heisei Mincho"), "Heisei Mincho is serif");

        assert!(!is_explicit_serif("Sunflower"), "Sunflower must not match serif 'sun'");
        assert!(!is_explicit_sans("Sunflower"));

        assert!(is_explicit_sans("SimHei"));
        assert!(is_explicit_sans("STHeiti"));
        assert!(is_explicit_sans("BIZ UDPGothic"));
        assert!(is_explicit_sans("MS PGothic"));
        assert!(is_explicit_sans("Microsoft YaHei"));
        assert!(is_explicit_sans("WenQuanYi Zen Hei"));
        assert!(is_explicit_sans("Source Sans 3"));

        assert!(is_explicit_serif("SimSun"));
        assert!(is_explicit_serif("NSimSun"));
        assert!(is_explicit_serif("BIZ UDPMincho"));
        assert!(is_explicit_serif("MS PMincho"));
        assert!(is_explicit_serif("Shippori Mincho"));
        assert!(is_explicit_serif("Source Serif 4"));
    }
}
