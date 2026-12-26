//! Font database: bundled OFL fonts, user fonts, the installed system fonts (cataloged the first
//! time a lookup needs them, native only), outline cache.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use kurbo::BezPath;
use skrifa::instance::{Location, LocationRef, Size};
use skrifa::outline::{
    DrawSettings, Engine, GlyphStyles, Hinting, HintingInstance, HintingOptions, OutlineGlyphFormat, OutlinePen, SmoothMode, Target,
};
use skrifa::raw::FileRef;
use skrifa::string::StringId;
use skrifa::{GlyphId, MetadataProvider};

pub(crate) mod user;
pub use user::{FONT_FILE_EXTS, FontFormat, Installed, MAX_FONT_FILE_BYTES, UserFont, UserFontError, decode_font_file, is_font_file_name, sniff};

mod catalog;
mod face;
mod fallback;
mod fallback_data;
mod lookup;
mod names;

use face::{BUNDLED, FontBytes};
pub use face::{FALLBACK_FAMILY, FaceRef, FontFace, UnscaledMetrics, bundled, bundled_inter};
#[cfg(test)]
use fallback_data::{Coverage, RUN_FALLBACK_CACHE_CHARS, SYS_FALLBACK_MAX_FILE, file_coverage, ranges_hold};
#[cfg(not(target_arch = "wasm32"))]
use fallback_data::{CoverageIndex, SysFallback};
use fallback_data::{DiagramFallbackCache, FallbackCache, RunFallbackCache};
#[cfg(not(target_arch = "wasm32"))]
use names::CatalogEntry;
#[cfg(test)]
pub(crate) use names::last_resort_face;
pub use names::{LocalName, base_style, legacy_family, name_language_matches, system_font_dirs};
use names::{MAX_FILE_FACES, enumerate_faces, make_face};
#[cfg(test)]
use names::{MAX_NAME_CHARS, file_face_names, font_faces, mini_font, name};

static GLOBAL: std::sync::OnceLock<FontDb> = std::sync::OnceLock::new();

/// Fixed-capacity FIFO cache shared by outline and hinting tables so old zoom/script entries evict
/// incrementally instead of wiping the whole table at once.
pub(super) struct BoundedCache<K, V> {
    map: HashMap<K, V>,
    order: std::collections::VecDeque<K>,
    cap: usize,
}

impl<K: Eq + std::hash::Hash + Clone, V> BoundedCache<K, V> {
    pub(super) fn new(cap: usize) -> Self {
        Self { map: HashMap::new(), order: std::collections::VecDeque::new(), cap: cap.max(1) }
    }

    pub(super) fn get(&self, key: &K) -> Option<&V> {
        self.map.get(key)
    }

    pub(super) fn insert(&mut self, key: K, val: V) {
        if let Some(existing) = self.map.get_mut(&key) {
            *existing = val;
            return;
        }
        while self.map.len() >= self.cap {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.map.remove(&oldest);
        }
        self.order.push_back(key.clone());
        self.map.insert(key, val);
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.map.len()
    }
}

/// Process-wide font database.
pub struct FontDb {
    faces: RwLock<Vec<Arc<FontFace>>>,
    outlines: Mutex<BoundedCache<(u32, u32), Arc<BezPath>>>,
    /// Screen-hinted outlines per (face, glyph, ppem bits); `None` where the face can't be hinted.
    hinted: Mutex<BoundedCache<(u32, u32, u32), Option<Arc<BezPath>>>>,
    /// Light hinting instances per (face, ppem bits); `None` where the face can't be hinted.
    hinters: Mutex<BoundedCache<(u32, u32), Option<Arc<HintingInstance>>>>,
    /// Fallback faces found per (character, excluded face), valid while the face count is the
    /// one stored (faces are only ever added). Layout asks once per uncovered character, and the
    /// search sorts every loaded face, so without this text in a script the requested font lacks
    /// (Thai, #59) got slower with every font loaded.
    fallbacks: RwLock<FallbackCache>,
    run_fallbacks: RwLock<RunFallbackCache>,
    diagram_fallbacks: RwLock<DiagramFallbackCache>,
    /// The lowercased names [`FontDb::has_family`] accepts ([`FontDb::family_set`]), with the state it was built from.
    family_set: Mutex<Option<catalog::FamilySetMemo>>,
    #[cfg(test)]
    diagram_searches: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    diagram_search_hook: Mutex<Option<Box<dyn FnOnce(&FontDb) + Send>>>,
    #[cfg(test)]
    diagram_publish_hook: Mutex<Option<Box<dyn FnOnce(&FontDb) + Send>>>,
    #[cfg(test)]
    run_style_hook: Mutex<Option<Box<dyn FnOnce(&FontDb) + Send>>>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    system_miss_hook: Mutex<Option<Box<dyn FnOnce(&FontDb) + Send>>>,
    #[cfg(not(target_arch = "wasm32"))]
    catalog: RwLock<Vec<CatalogEntry>>,
    /// Fonts the user added at run time, and the folder they are stored in (#582).
    user: RwLock<user::UserFonts>,
    /// Bumped when font availability or fallback settings change ([`FontDb::generation`]).
    generation: AtomicU64,
    /// The folders the system font scan reads (the platform's font folders for [`FontDb::global`]).
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    font_dirs: Vec<std::path::PathBuf>,
    /// Set once the font folders have been scanned. Lookups by family name wait for the first
    /// scan, so what they find doesn't depend on what ran before them.
    #[cfg(not(target_arch = "wasm32"))]
    cataloged: std::sync::OnceLock<()>,
    /// Held while an installed family's files load, so two lookups don't load it twice.
    #[cfg(not(target_arch = "wasm32"))]
    loading: Mutex<()>,
    /// System fallback state: enabled, and characters no system font covers.
    #[cfg(not(target_arch = "wasm32"))]
    sys: Mutex<SysFallback>,
    /// Held through a system fallback search, so searches run one at a time. Without it a search
    /// racing another that was still loading a preferred family ("Padauk" for Myanmar) skipped
    /// that family as already tried and loaded whatever the coverage index found first (only
    /// Padauk Bold), so which face a character fell back to depended on thread timing.
    #[cfg(not(target_arch = "wasm32"))]
    searching: Mutex<()>,
    /// The characters each installed font file maps, read the first time a fallback search
    /// needs that file. Held through a search, so two searches never read a file twice.
    #[cfg(not(target_arch = "wasm32"))]
    coverage: Mutex<CoverageIndex>,
    /// Counts the font folder scans, so the coverage index notices a rescan.
    #[cfg(not(target_arch = "wasm32"))]
    catalog_gen: AtomicU32,
    /// Fontconfig family aliases (Linux/BSD user and system `.conf` files), loaded lazily once
    /// for databases with system font directories, or injected in tests.
    #[cfg(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos")))))]
    fontconfig: RwLock<Option<Arc<crate::fontconfig::FontconfigAliases>>>,
    /// Bumped whenever `fontconfig` is invalidated or replaced so an in-flight alias load that
    /// started before a rescan is discarded without prematurely advancing `generation`.
    #[cfg(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos")))))]
    fontconfig_epoch: AtomicU64,
}

impl FontDb {
    /// A database holding the bundled fonts, then the craft-fonts Japanese faces (Mincho first,
    /// so they are the fallback for Japanese text after the requested and bundled fonts), then the
    /// other craft-fonts faces: Simplified Chinese, for the ideographs the Japanese fonts lack, and
    /// Arabic, so Arabic and Persian text draws without system fonts (#1652) (all empty without
    /// `CRAFT_FONTS_DIR`), whose system font scan reads `font_dirs`.
    pub fn with_font_dirs(font_dirs: Vec<std::path::PathBuf>) -> Self {
        let others = crate::CRAFT_FONTS.iter().filter(|f| !f.scripts.contains(&"Jpan"));
        let craft = crate::japanese_document_fonts().into_iter().chain(others).map(|f| f.bytes);
        Self::with_static_fonts(font_dirs, BUNDLED.iter().copied().chain(craft))
    }

    fn with_static_fonts(font_dirs: Vec<std::path::PathBuf>, fonts: impl Iterator<Item = &'static [u8]>) -> Self {
        let mut faces = Vec::new();
        for data in fonts {
            for f in enumerate_faces(data, MAX_FILE_FACES) {
                if let Some(mut face) = make_face(FontBytes::Static(data), f.index, f.family, f.style, f.legacy, f.coords) {
                    face.local_names = f.local;
                    faces.push(Arc::new(face));
                }
            }
        }
        Self {
            faces: RwLock::new(faces),
            outlines: Mutex::new(BoundedCache::new(face::OUTLINE_CACHE_MAX)),
            hinted: Mutex::new(BoundedCache::new(face::HINTED_CACHE_MAX)),
            hinters: Mutex::new(BoundedCache::new(face::HINTER_CACHE_MAX)),
            fallbacks: RwLock::new(FallbackCache::default()),
            run_fallbacks: RwLock::new(RunFallbackCache::default()),
            diagram_fallbacks: RwLock::new(DiagramFallbackCache::default()),
            family_set: Mutex::new(None),
            #[cfg(test)]
            diagram_searches: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            diagram_search_hook: Mutex::new(None),
            #[cfg(test)]
            diagram_publish_hook: Mutex::new(None),
            #[cfg(test)]
            run_style_hook: Mutex::new(None),
            #[cfg(all(test, not(target_arch = "wasm32")))]
            system_miss_hook: Mutex::new(None),
            #[cfg(not(target_arch = "wasm32"))]
            catalog: RwLock::new(Vec::new()),
            user: RwLock::new(user::UserFonts::default()),
            generation: AtomicU64::new(0),
            font_dirs,
            #[cfg(not(target_arch = "wasm32"))]
            cataloged: std::sync::OnceLock::new(),
            #[cfg(not(target_arch = "wasm32"))]
            loading: Mutex::new(()),
            #[cfg(not(target_arch = "wasm32"))]
            sys: Mutex::new(SysFallback { enabled: true, ..Default::default() }),
            #[cfg(not(target_arch = "wasm32"))]
            searching: Mutex::new(()),
            #[cfg(not(target_arch = "wasm32"))]
            coverage: Mutex::new(CoverageIndex::default()),
            #[cfg(not(target_arch = "wasm32"))]
            catalog_gen: AtomicU32::new(0),
            #[cfg(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos")))))]
            fontconfig: RwLock::new(None),
            #[cfg(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos")))))]
            fontconfig_epoch: AtomicU64::new(0),
        }
    }

    /// Enable or disable the lazy system-font fallback for characters the loaded fonts lack
    /// (native only; on by default).
    pub fn set_system_fallback(&self, on: bool) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.sys.lock().unwrap_or_else(std::sync::PoisonError::into_inner).enabled = on;
        }
        // Misses remembered while it was off may be found now.
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.clear_fallback_caches();
        #[cfg(target_arch = "wasm32")]
        let _ = on;
    }

    fn clear_fallback_caches(&self) {
        *self.fallbacks.write().unwrap_or_else(std::sync::PoisonError::into_inner) = FallbackCache::default();
        *self.run_fallbacks.write().unwrap_or_else(std::sync::PoisonError::into_inner) = RunFallbackCache::default();
        *self.diagram_fallbacks.write().unwrap_or_else(std::sync::PoisonError::into_inner) = DiagramFallbackCache::default();
    }

    /// Process-wide database: the bundled fonts, then the installed system fonts, cataloged the
    /// first time a lookup by family name needs them (or ahead of time by
    /// [`FontDb::scan_in_background`]).
    pub fn global() -> &'static FontDb {
        GLOBAL.get_or_init(|| FontDb::with_font_dirs(system_font_dirs()))
    }

    /// Global database if already initialized, without initializing it.
    pub(crate) fn global_if_init() -> Option<&'static FontDb> {
        GLOBAL.get()
    }

    /// True if `self` is the initialized global database, without initializing it.
    pub(crate) fn is_global(&self) -> bool {
        Self::global_if_init().is_some_and(|global| std::ptr::eq(self, global))
    }

    /// A fresh, isolated database holding only the repository's pinned bundled fonts, with
    /// system fallback disabled.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_fonts() -> Self {
        let db = Self::with_static_fonts(Vec::new(), BUNDLED.iter().copied());
        db.set_system_fallback(false);
        db
    }

    /// Initialize a test process with only the repository's pinned bundled fonts: no optional
    /// craft-fonts, user fonts or system font directories. Call before any global font lookup.
    /// Returns false if a normal global database was already initialized; never replaces it.
    /// Repeated/concurrent calls are safe. Merely enabling `test-support` changes nothing.
    #[cfg(feature = "test-support")]
    pub fn init_test_fonts() -> bool {
        static INIT: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *INIT.get_or_init(|| {
            let mut installed = false;
            GLOBAL.get_or_init(|| {
                installed = true;
                Self::test_fonts()
            });
            installed
        })
    }

    fn read_faces(&self) -> std::sync::RwLockReadGuard<'_, Vec<Arc<FontFace>>> {
        self.faces.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The system font catalog, scanned first if it hasn't been yet.
    #[cfg(not(target_arch = "wasm32"))]
    fn read_catalog(&self) -> std::sync::RwLockReadGuard<'_, Vec<CatalogEntry>> {
        self.ensure_catalog();
        self.catalog.read().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Lazily loaded fontconfig aliases for this database (empty for isolated test databases and
    /// non-Unix/macOS platforms unless injected in tests). Never held across `has_family` lookups,
    /// and retries if a concurrent rescan bumps `generation` while loading.
    #[cfg(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos")))))]
    fn fontconfig_aliases(&self) -> Arc<crate::fontconfig::FontconfigAliases> {
        self.get_or_load_fontconfig(|| {
            if self.font_dirs.is_empty() {
                crate::fontconfig::FontconfigAliases::default()
            } else {
                #[cfg(all(unix, not(target_os = "macos")))]
                {
                    crate::fontconfig::FontconfigAliases::load_from_env()
                }
                #[cfg(not(all(unix, not(target_os = "macos"))))]
                {
                    crate::fontconfig::FontconfigAliases::default()
                }
            }
        })
    }

    /// Return the cached fontconfig aliases, or compute them via `loader` and cache only if no
    /// concurrent rescan invalidated `fontconfig_epoch` during the load.
    #[cfg(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos")))))]
    pub(crate) fn get_or_load_fontconfig(
        &self,
        loader: impl Fn() -> crate::fontconfig::FontconfigAliases,
    ) -> Arc<crate::fontconfig::FontconfigAliases> {
        const MAX_LOAD_RETRIES: usize = 4;
        for _ in 0..MAX_LOAD_RETRIES {
            if let Some(aliases) = self.fontconfig.read().unwrap_or_else(std::sync::PoisonError::into_inner).clone() {
                return aliases;
            }
            let epoch = self.fontconfig_epoch.load(Ordering::Acquire);
            let loaded = Arc::new(loader());
            let mut slot = self.fontconfig.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.fontconfig_epoch.load(Ordering::Acquire) != epoch {
                continue;
            }
            return slot.get_or_insert(loaded).clone();
        }
        // Concurrent rescans outpaced retries: return a fresh snapshot without caching a stale one.
        Arc::new(loader())
    }

    /// Resolve a user-configured fontconfig alias for `family` to an installed family.
    pub(crate) fn fontconfig_user_alias(&self, family: &str) -> Option<String> {
        #[cfg(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos")))))]
        {
            let aliases = self.fontconfig_aliases();
            aliases.resolve_user(family, |cand| self.has_family(cand))
        }
        #[cfg(not(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos"))))))]
        {
            let _ = family;
            None
        }
    }

    /// Resolve a system-configured fontconfig alias for `family` to an installed family.
    pub(crate) fn fontconfig_system_alias(&self, family: &str) -> Option<String> {
        #[cfg(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos")))))]
        {
            let aliases = self.fontconfig_aliases();
            aliases.resolve_system(family, |cand| self.has_family(cand))
        }
        #[cfg(not(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos"))))))]
        {
            let _ = family;
            None
        }
    }

    /// Concrete fontconfig alias targets reachable from `family`, in priority order.
    pub(crate) fn fontconfig_targets(&self, family: &str, user_only: bool) -> Vec<String> {
        #[cfg(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos")))))]
        {
            self.fontconfig_aliases().reachable_targets(family, user_only)
        }
        #[cfg(not(all(not(target_arch = "wasm32"), any(test, all(unix, not(target_os = "macos"))))))]
        {
            let _ = (family, user_only);
            Vec::new()
        }
    }

    /// Inject parsed fontconfig aliases into an isolated test database.
    #[cfg(all(test, not(target_arch = "wasm32")))]
    pub(crate) fn set_fontconfig_aliases(&self, aliases: crate::fontconfig::FontconfigAliases) {
        let mut slot = self.fontconfig.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        *slot = Some(Arc::new(aliases));
        self.fontconfig_epoch.fetch_add(1, Ordering::AcqRel);
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

#[cfg(test)]
pub(crate) mod tests;
