#[cfg(not(target_arch = "wasm32"))]
use super::Ordering;
use super::face::{FontBytes, FontFace};
use super::lookup::owns_name;
#[cfg(not(target_arch = "wasm32"))]
use super::names::{CatalogEntry, file_face_names, style_italic, style_weight};
use super::names::{LocalName, MAX_FAMILY_NAME, MAX_FILE_FACES, enumerate_faces, make_face, name_language_matches};
use super::{Arc, FontDb, HashMap};

/// What makes two faces the same face: family, style and legacy family name, ignoring ASCII case.
pub(super) fn face_key(f: &FontFace) -> (String, String, String) {
    (f.family.to_ascii_lowercase(), f.style.to_ascii_lowercase(), f.legacy_family.to_ascii_lowercase())
}

/// Adds the faces of `new` that `faces` doesn't have yet, returning how many. A face is already
/// there when one with its family, style and legacy family name (name ID 1) is: the same font
/// in two folders loads once, but TH SarabunIT๙, whose typographic family (name ID 16) is "TH
/// SarabunPSK", doesn't keep TH SarabunPSK's own file out of the family.
pub(super) fn push_new_faces(faces: &mut Vec<Arc<FontFace>>, new: Vec<Arc<FontFace>>) -> usize {
    // Indexed: a document's fonts may add hundreds of faces to thousands (#3716).
    let key = face_key;
    let mut present: std::collections::HashSet<_> = faces.iter().map(|g| key(g)).collect();
    let mut added = 0;
    for f in new {
        if present.insert(key(&f)) {
            faces.push(f);
            added += 1;
        }
    }
    added
}

/// [`FontDb::family_set`]'s answer and the (generation, face count, font folder scans) it was built at.
pub(super) struct FamilySetMemo {
    key: (u64, usize, u32),
    set: Arc<std::collections::HashSet<String>>,
}

impl FontDb {
    /// Family names available (loaded plus cataloged system fonts), sorted and deduplicated. Like
    /// Word's font list, this holds each face's legacy family name too ("Roboto Light", "Inter
    /// SemiBold"), which [`FontDb::face`] resolves to that face; a typographic family only when
    /// the face is one of its own (TH SarabunIT๙ lists as itself, not as TH SarabunPSK).
    pub fn families(&self) -> Vec<String> {
        let names = |family: &str, legacy: &str| {
            let typographic = owns_name(legacy, family).then(|| family.to_string());
            typographic.into_iter().chain(std::iter::once(legacy.to_string()))
        };
        let mut v: Vec<String> = self.read_faces().iter().flat_map(|f| names(&f.family, &f.legacy_family)).collect();
        #[cfg(not(target_arch = "wasm32"))]
        v.extend(self.read_catalog().iter().flat_map(|c| names(&c.family, &c.legacy)));
        v.retain(|n| !n.is_empty());
        v.sort_by_key(|a| a.to_lowercase());
        v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        v
    }

    /// Every name [`FontDb::has_family`] accepts, lowercased: [`FontDb::families`] plus the
    /// full and PostScript face names of loaded and cataloged faces, and the localized names of
    /// the families among those (not of one only a claimant names, see `keep_own_faces`).
    /// Kept until the generation, the loaded face count or the font folder scan changes, so a
    /// fallback-list lookup doesn't rebuild it or scan the catalog per candidate (#11435).
    pub(crate) fn family_set(&self) -> Arc<std::collections::HashSet<String>> {
        #[cfg(not(target_arch = "wasm32"))]
        let scans = self.catalog_gen.load(Ordering::Acquire);
        #[cfg(target_arch = "wasm32")]
        let scans = 0;
        // Read before the families, so a change in between only costs one more rebuild.
        let key = (self.generation(), self.read_faces().len(), scans);
        let mut memo = self.family_set.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(m) = memo.as_ref().filter(|m| m.key == key) {
            return Arc::clone(&m.set);
        }
        let mut set: std::collections::HashSet<String> = self.families().into_iter().map(|f| f.to_ascii_lowercase()).collect();
        // Each localized name with an English family it stands for.
        let mut english: std::collections::HashSet<(String, String)> = std::collections::HashSet::new();
        let mut add_aliases = |full: &Option<String>, postscript: &Option<String>, local: &[LocalName]| {
            set.extend(full.iter().chain(postscript).map(|n| n.to_ascii_lowercase()));
            english.extend(local.iter().map(|n| (n.name.to_ascii_lowercase(), n.english.to_ascii_lowercase())));
        };
        for f in self.read_faces().iter() {
            add_aliases(&f.full_name, &f.postscript, &f.local_names);
        }
        #[cfg(not(target_arch = "wasm32"))]
        for c in self.read_catalog().iter() {
            add_aliases(&c.full_name, &c.postscript, &c.local);
        }
        // Only the names of families that are there by an English name: a localized name of a face
        // claiming another family (TH SarabunIT๙) doesn't make that family available.
        let localized: Vec<String> = english.into_iter().filter(|(_, en)| set.contains(en)).map(|(name, _)| name).collect();
        set.extend(localized);
        let set = Arc::new(set);
        *memo = Some(FamilySetMemo { key, set: Arc::clone(&set) });
        set
    }

    /// The installed Chinese, Japanese and Korean families (English names), for the Font dialog's
    /// Asian text font list: as in [`FontDb::families`], each face's legacy family name, and its
    /// typographic family only when the face is one of its own.
    pub fn east_asian_families(&self) -> Vec<String> {
        let names = |family: &str, legacy: &str| {
            let typographic = owns_name(legacy, family).then(|| family.to_string());
            typographic.into_iter().chain(std::iter::once(legacy.to_string()))
        };
        let mut v: Vec<String> = self.read_faces().iter().filter(|f| f.is_east_asian()).flat_map(|f| names(&f.family, &f.legacy_family)).collect();
        #[cfg(not(target_arch = "wasm32"))]
        v.extend(self.read_catalog().iter().filter(|c| c.east_asian).flat_map(|c| names(&c.family, &c.legacy)));
        v.retain(|n| !n.is_empty());
        v.sort_by_key(|a| a.to_lowercase());
        v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        v
    }

    /// Every family's name in the interface language `lang` (`zh-hans`, `zh-hant`, `ja`…), as
    /// (English name, localized name) pairs: SimSun is 宋体 in Simplified Chinese. Families without
    /// a name in that language are left out, as are those only a claimant names (see
    /// `keep_own_faces`); a name of several families is the first one's, so it stands for one.
    pub fn localized_names(&self, lang: &str) -> Vec<(String, String)> {
        let there = self.family_set();
        let mut v: Vec<(String, String)> = Vec::new();
        let mut add = |names: &[LocalName]| {
            for n in names.iter().filter(|n| name_language_matches(lang, &n.lang)) {
                if there.contains(&n.english.to_ascii_lowercase())
                    && !v.iter().any(|(e, l)| e.eq_ignore_ascii_case(&n.english) || l.eq_ignore_ascii_case(&n.name))
                {
                    v.push((n.english.clone(), n.name.clone()));
                }
            }
        };
        for f in self.read_faces().iter() {
            add(&f.local_names);
        }
        #[cfg(not(target_arch = "wasm32"))]
        for c in self.read_catalog().iter() {
            add(&c.local);
        }
        v
    }

    /// [`FontDb::families`] as the font list shows them in the interface language `lang`: each
    /// family that has a name in that language by that name (宋体, 微软雅黑 in Simplified Chinese),
    /// the others by their English names. Lookups accept either name.
    pub fn families_in(&self, lang: &str) -> Vec<String> {
        let local: HashMap<String, String> = self.localized_names(lang).into_iter().map(|(e, l)| (e.to_lowercase(), l)).collect();
        let mut v: Vec<String> = self.families().into_iter().map(|f| local.get(&f.to_lowercase()).cloned().unwrap_or(f)).collect();
        v.sort_by_key(|a| a.to_lowercase());
        v.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        v
    }

    /// The English family a localized family name stands for (宋体 → SimSun), when no face has
    /// `family` as its English name. `None` for names no font has. When it stands for several, the
    /// first that is there ([`FontDb::has_family`]): a claimant's (see `keep_own_faces`) may stand
    /// for a missing family.
    pub fn english_family(&self, family: &str) -> Option<String> {
        let mut found: Vec<String> = Vec::new();
        let mut add = |names: &[LocalName]| {
            for n in names.iter().filter(|n| n.name.eq_ignore_ascii_case(family)) {
                if !found.iter().any(|e| e.eq_ignore_ascii_case(&n.english)) {
                    found.push(n.english.clone());
                }
            }
        };
        for f in self.read_faces().iter() {
            add(&f.local_names);
        }
        #[cfg(not(target_arch = "wasm32"))]
        for c in self.read_catalog().iter() {
            add(&c.local);
        }
        // Checked with the locks released: `has_own_family` takes them again.
        let there = if found.len() > 1 { found.iter().position(|en| self.has_own_family(en)) } else { None };
        (!found.is_empty()).then(|| found.swap_remove(there.unwrap_or(0)))
    }

    /// Style names available for `family` (Regular first, then by weight). For a legacy family
    /// name ("Roboto Light"), the styles of the faces it names ("Light", "Light Italic"); for a
    /// localized name (宋体), those of the family it names.
    pub fn styles(&self, family: &str) -> Vec<String> {
        let v = self.styles_named(family);
        match self.english_family(family) {
            Some(en) if v.is_empty() => self.styles_named(&en),
            _ => v,
        }
    }

    /// The styles of the faces named `family`, loaded or cataloged: by typographic family (the
    /// family's own faces only, as [`FontDb::face`] chooses), else by legacy family name. Each
    /// style once, Regular first, then by weight.
    fn styles_named(&self, family: &str) -> Vec<String> {
        let mut v: Vec<(bool, f32, String)> = Vec::new();
        for legacy in [false, true] {
            let named = |typographic: &str, legacy_name: &str| (if legacy { legacy_name } else { typographic }).eq_ignore_ascii_case(family);
            // (italic, weight, style, legacy family name) of the loaded faces, then the cataloged.
            let mut found: Vec<(bool, f32, String, String)> = self
                .read_faces()
                .iter()
                .filter(|f| named(&f.family, &f.legacy_family) && !f.style.contains('{'))
                .map(|f| (f.italic, f.weight, f.style.clone(), f.legacy_family.clone()))
                .collect();
            #[cfg(not(target_arch = "wasm32"))]
            for c in self.read_catalog().iter() {
                if named(&c.family, &c.legacy)
                    && !found.iter().any(|(_, _, s, l)| s.eq_ignore_ascii_case(&c.style) && l.eq_ignore_ascii_case(&c.legacy))
                {
                    found.push((style_italic(&c.style), style_weight(&c.style), c.style.clone(), c.legacy.clone()));
                }
            }
            // The styles `face` chooses among: a face claiming the family by its typographic name
            // only (TH SarabunIT๙ for TH SarabunPSK) offers none.
            if !legacy {
                found.retain(|t| owns_name(&t.3, family));
            }
            // Each style once, though two families' faces can share one.
            let mut seen = std::collections::HashSet::new();
            v.extend(found.into_iter().filter(|t| seen.insert(t.2.to_ascii_lowercase())).map(|(i, w, s, _)| (i, w, s)));
            if !v.is_empty() {
                break;
            }
        }
        v.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2)));
        v.dedup_by(|a, b| a.2 == b.2);
        v.into_iter().map(|t| t.2).collect()
    }

    /// Add a user font (TTF/OTF/TTC bytes). Returns the number of faces added (0 if unparseable or
    /// every face was already present).
    pub fn add_font(&self, bytes: Vec<u8>) -> usize {
        self.add_fonts(vec![(bytes, None)])
    }

    /// Add the faces of several font files at once: lookups see all of them or none, never a
    /// family with only some of its styles (which would resolve, and be cached as, the wrong
    /// face). A file given a `name` its faces don't go by (a document's font table's, see
    /// [`FontDb::add_document_fonts`]) has them go by that name instead. Faces already present
    /// (same family and style) are skipped. Returns how many were added.
    pub(super) fn add_fonts(&self, files: Vec<(Vec<u8>, Option<String>)>) -> usize {
        let mut new = Vec::new();
        for (bytes, name) in files {
            let data = Arc::new(bytes);
            let name: Option<String> = name.map(|n| n.trim().chars().take(MAX_FAMILY_NAME).collect()).filter(|n: &String| !n.is_empty());
            for f in enumerate_faces(&data, MAX_FILE_FACES) {
                if let Some(mut face) = make_face(FontBytes::Owned(data.clone()), f.index, f.family, f.style, f.legacy, f.coords) {
                    face.local_names = f.local;
                    if let Some(n) = name.as_deref().filter(|n| !face.named(n) && !face.local_names.iter().any(|l| l.name.eq_ignore_ascii_case(n))) {
                        face.family = n.to_string();
                        face.legacy_family = n.to_string();
                    }
                    new.push(Arc::new(face));
                }
            }
        }
        let mut faces = self.faces.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        push_new_faces(&mut faces, new)
    }

    /// Catalog the installed fonts unless that has been done: the first caller scans the font
    /// folders, any other waits for that scan to finish.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn ensure_catalog(&self) {
        self.cataloged.get_or_init(|| {
            self.scan_font_dirs();
        });
    }

    /// Catalog the installed fonts on a background thread, so the first lookup by family name
    /// (opening a file, the font menus) doesn't wait for the scan. A no-op once they are
    /// cataloged, and on wasm.
    pub fn scan_in_background(&'static self) {
        #[cfg(not(target_arch = "wasm32"))]
        if self.cataloged.get().is_none() {
            // A failed spawn leaves the scan to the first lookup that needs it.
            let _ = std::thread::Builder::new().name("font-scan".into()).spawn(move || self.ensure_catalog());
        }
    }

    /// Scan the font folders again (fonts installed or removed since), cataloging the faces
    /// found (native only). Font data is loaded when a cataloged family is first resolved.
    /// Returns the number of faces cataloged.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_system_fonts(&self) -> usize {
        // The first scan, or a rescan once it is done (never both at once).
        let mut first = None;
        self.cataloged.get_or_init(|| first = Some(self.scan_font_dirs()));
        first.unwrap_or_else(|| self.scan_font_dirs())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn scan_font_dirs(&self) -> usize {
        let mut found = Vec::new();
        let mut stack = self.font_dirs.clone();
        // Each folder once, however links lead back to it.
        let mut visited = std::collections::HashSet::new();
        while let Some(d) = stack.pop() {
            if !visited.insert(std::fs::canonicalize(&d).unwrap_or_else(|_| d.clone())) {
                continue;
            }
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                    continue;
                }
                let ext = p.extension().and_then(std::ffi::OsStr::to_str).map(str::to_ascii_lowercase);
                if !matches!(ext.as_deref(), Some("ttf" | "otf" | "ttc" | "otc")) {
                    continue;
                }
                for f in file_face_names(&p) {
                    found.push(CatalogEntry {
                        family: f.family,
                        style: f.style,
                        legacy: f.legacy,
                        full_name: f.full_name,
                        postscript: f.postscript,
                        local: f.local,
                        east_asian: f.east_asian,
                        path: p.clone(),
                    });
                }
            }
        }
        let n = found.len();
        log::debug!("cataloged {n} system font faces");
        {
            let mut catalog = self.catalog.write().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut sys = self.sys.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *catalog = found;
            sys.tried.clear();
            sys.misses.clear();
            self.catalog_gen.fetch_add(1, Ordering::AcqRel);
            // A lookup can finish after the caches are cleared. Its publication check
            // must distinguish the old catalog even if no face has loaded since.
            if self.cataloged.get().is_some() {
                self.generation.fetch_add(1, Ordering::AcqRel);
            }
        }
        self.clear_fallback_caches();
        n
    }

    /// Load the files of the installed `family`: the whole typographic family, also when asked for
    /// by a legacy name ("Roboto Light" loads Roboto), so a family never loads with only some of
    /// its styles. Returns whether any face was added.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn load_cataloged(&self, family: &str) -> bool {
        let _loading = self.loading.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // Another lookup may have loaded it while this one waited. A face claiming the family
        // only by its typographic name (see `keep_own_faces`) doesn't count: it isn't the family.
        if self.find(family, "Regular").is_some() {
            return true;
        }
        // The scan the paths come from, read first: a scan that ends after this counts as another,
        // so its files are tried.
        let generation = self.catalog_gen.load(Ordering::Acquire);
        let paths = self.family_paths(family);
        // Once per family and scan: files that can't be read, or hold only faces claiming the
        // family's name, aren't read again on every lookup. The set is held only to look and add.
        {
            let mut tried = self.tried.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if tried.0 < generation {
                *tried = (generation, std::collections::HashSet::new());
            }
            // ASCII case only, as the catalog compares names: "Семья" and "семья" are two families.
            // Paths from a scan older than the set's are tried without being recorded.
            if tried.0 == generation && !tried.1.insert(family.to_ascii_lowercase()) {
                return false;
            }
        }
        self.load_paths(paths)
    }
    /// Load the font files at `paths` (see [`FontDb::add_fonts`]). Returns whether any face was added.
    #[cfg(not(target_arch = "wasm32"))]
    fn load_paths(&self, paths: Vec<std::path::PathBuf>) -> bool {
        let files = paths.iter().filter_map(|p| std::fs::read(p).ok()).map(|b| (b, None)).collect();
        let added = self.add_fonts(files) > 0;
        // The fallback searches' index: these files are loaded fonts now.
        let mut index = self.coverage.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        for file in index.files.iter_mut().filter(|f| paths.contains(&f.path)) {
            file.used = true;
        }
        index.loaded.extend(paths);
        added
    }

    /// The cataloged files holding `family`'s faces (by typographic, legacy or full name), sorted.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn family_paths(&self, family: &str) -> Vec<std::path::PathBuf> {
        let cat = self.read_catalog();
        let families: Vec<&str> = cat
            .iter()
            .filter(|c| {
                c.family.eq_ignore_ascii_case(family)
                    || c.legacy.eq_ignore_ascii_case(family)
                    || c.full_name.as_ref().is_some_and(|n| n.eq_ignore_ascii_case(family))
                    || c.postscript.as_ref().is_some_and(|n| n.eq_ignore_ascii_case(family))
            })
            .map(|c| c.family.as_str())
            .collect();
        let mut p: Vec<_> = cat.iter().filter(|c| families.iter().any(|f| c.family.eq_ignore_ascii_case(f))).map(|c| c.path.clone()).collect();
        p.sort();
        p.dedup();
        p
    }
}
