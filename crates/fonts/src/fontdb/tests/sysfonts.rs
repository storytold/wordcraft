//! Installed system fonts: found by family name by every lookup, whatever ran before it (#22).
#[allow(unused_imports)]
use std::path::{Path, PathBuf};

use crate::fontdb::face::FlipPen;
use crate::fontdb::*;

const FAMILY: &str = "Sysfont Sans3";

/// A bundled Source Sans 3 file renamed [`FAMILY`] (as long as the original name).
fn renamed(file: &str) -> Vec<u8> {
    renamed_to(file, FAMILY)
}

/// A bundled Source Sans 3 file renamed `family` (13 characters, as long as the original name).
pub(crate) fn renamed_to(file: &str, family: &str) -> Vec<u8> {
    assert_eq!(family.len(), "Source Sans 3".len());
    let mut data = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts").join(file)).unwrap();
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(utf16("Source Sans 3"), utf16(family)), (b"Source Sans 3".to_vec(), family.as_bytes().to_vec())] {
        let mut i = 0;
        while let Some(at) = data[i..].windows(from.len()).position(|w| w == from) {
            data[i + at..i + at + to.len()].copy_from_slice(&to);
            i += at + to.len();
        }
    }
    data
}

/// The fonts in `faces` as one collection (TTC) file.
pub(crate) fn collection(faces: &[Vec<u8>]) -> Vec<u8> {
    let mut out = b"ttcf".to_vec();
    out.extend_from_slice(&0x0001_0000_u32.to_be_bytes());
    out.extend_from_slice(&(faces.len() as u32).to_be_bytes());
    let mut base = 12 + 4 * faces.len();
    for f in faces {
        out.extend_from_slice(&(base as u32).to_be_bytes());
        base += f.len();
    }
    for f in faces {
        // Table offsets count from the start of the collection.
        let start = out.len() as u32;
        let mut f = f.clone();
        let tables = u16::from_be_bytes([f[4], f[5]]) as usize;
        for r in 0..tables {
            let at = 12 + r * 16 + 8;
            let off = u32::from_be_bytes(f[at..at + 4].try_into().unwrap()) + start;
            f[at..at + 4].copy_from_slice(&off.to_be_bytes());
        }
        out.extend_from_slice(&f);
    }
    out
}

/// A font folder (with a subfolder, a damaged font and a file that isn't a font) holding
/// [`FAMILY`] Regular and Bold.
fn font_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("dc-sysfonts-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Sub")).unwrap();
    std::fs::write(dir.join("Sysfont-Regular.ttf"), renamed("SourceSans3-Regular.ttf")).unwrap();
    std::fs::write(dir.join("Sub/Sysfont-Bold.TTF"), renamed("SourceSans3-Bold.ttf")).unwrap();
    std::fs::write(dir.join("damaged.ttf"), b"ttcf\0\x01\0\0\xff\xff\xff\xff").unwrap();
    std::fs::write(dir.join("readme.txt"), FAMILY).unwrap();
    dir
}

/// (family, style, legacy family) of each face the scan finds in the file at `path`.
fn names(path: &Path) -> Vec<(String, String, String)> {
    file_face_names(path).into_iter().map(|f| (f.family, f.style, f.legacy)).collect()
}

fn has(list: &[String], family: &str) -> bool {
    list.iter().any(|f| f == family)
}

#[test]
fn every_lookup_by_name_finds_installed_fonts_in_a_fresh_database() {
    let dir = font_dir("fresh");
    // Each lookup is the first thing a new database is asked. A folder listed twice is read once.
    let db = || FontDb::with_font_dirs(vec![dir.clone(), dir.join("Sub/..")]);
    let f = db().face("sysfont sans3", "Bold");
    assert_eq!((f.family.as_str(), f.style.as_str()), (FAMILY, "Bold"));
    assert!(db().has_family(FAMILY));
    assert!(has(&db().families(), FAMILY));
    assert_eq!(db().styles(FAMILY), ["Regular", "Bold"]);
    assert_eq!(db().load_system_fonts(), 2);
    // Missing fonts stay missing.
    let db = db();
    assert!(!db.has_family("No Such Font"));
    assert_eq!(db.face("No Such Font", "Regular").family, FALLBACK_FAMILY);
}

#[test]
fn the_scan_reads_collections_and_loads_fonts_only_when_used() {
    let dir = font_dir("collection");
    std::fs::remove_file(dir.join("Sysfont-Regular.ttf")).unwrap();
    std::fs::remove_file(dir.join("Sub/Sysfont-Bold.TTF")).unwrap();
    std::fs::write(dir.join("Sysfont.ttc"), collection(&[renamed("SourceSans3-Regular.ttf"), renamed("SourceSans3-Bold.ttf")])).unwrap();
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    assert_eq!(db.styles(FAMILY), ["Regular", "Bold"]);
    // Cataloged, not loaded.
    assert!(!db.is_loaded(FAMILY));
    let bold = db.face(FAMILY, "Bold");
    assert_eq!((bold.style.as_str(), bold.index()), ("Bold", 1));
    assert_eq!(db.face(FAMILY, "Regular").index(), 0, "the collection's faces load together");
}

#[test]
fn concurrent_first_lookups_all_find_the_installed_font() {
    // Threads racing to load the same installed family used to lose: the one whose load added
    // nothing (another thread had just added it) fell back to the default font.
    let dir = font_dir("race");
    for _ in 0..20 {
        let db = FontDb::with_font_dirs(vec![dir.clone()]);
        assert!(db.has_family(FAMILY));
        std::thread::scope(|s| {
            let found: Vec<_> = (0..8).map(|_| s.spawn(|| db.face(FAMILY, "Regular").family.clone())).collect();
            for f in found {
                assert_eq!(f.join().unwrap(), FAMILY);
            }
        });
    }
}

#[test]
fn rescanning_finds_fonts_installed_since() {
    let dir = font_dir("rescan");
    let later = dir.join("Later");
    let db = FontDb::with_font_dirs(vec![later.clone()]);
    assert!(!db.has_family(FAMILY));
    std::fs::create_dir_all(&later).unwrap();
    std::fs::copy(dir.join("Sysfont-Regular.ttf"), later.join("Sysfont-Regular.ttf")).unwrap();
    assert!(!db.has_family(FAMILY), "the folders are scanned once, not on every miss");
    assert_eq!(db.load_system_fonts(), 1);
    assert!(db.has_family(FAMILY) && has(&db.families(), FAMILY));
}

#[test]
fn a_background_scan_serves_the_first_lookup() {
    let dir = font_dir("background");
    let db: &'static FontDb = Box::leak(Box::new(FontDb::with_font_dirs(vec![dir])));
    db.scan_in_background();
    // Waits for the scan when it is still running.
    assert!(has(&db.families(), FAMILY));
    assert_eq!(db.load_system_fonts(), 2, "a rescan catalogs the two faces again");
}

#[cfg(unix)]
#[test]
fn a_link_back_to_a_parent_folder_ends_the_scan() {
    let dir = font_dir("loop");
    std::os::unix::fs::symlink(&dir, dir.join("Sub/loop")).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    assert_eq!(db.load_system_fonts(), 2);
}

#[test]
fn fallback_lookups_are_remembered_until_fonts_load() {
    // Layout asks for a fallback once per character the font lacks; each search sorts every
    // loaded face, which froze Thai text once many fonts were loaded (#59, #121).
    let dir = font_dir("fallbacks");
    let db = FontDb::with_font_dirs(vec![dir]);
    db.set_system_fallback(false);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    // A cache-miss fixture must stay absent even when Thai Craft fonts are embedded.
    // The coverage-index regression below also uses this supplementary private-use range.
    let missing = '\u{F0001}';
    assert!(db.fallback_for(missing, latin.id()).is_none(), "no bundled font covers the cache-miss fixture");
    if crate::CRAFT_FONTS.iter().any(|font| font.scripts.contains(&"Thai")) {
        assert!(db.fallback_for('ก', latin.id()).is_some(), "the embedded Thai face supplies its glyph");
    }
    let a = db.fallback_for('A', latin.id()).unwrap();
    assert_eq!(db.fallback_for('A', latin.id()).unwrap().id(), a.id(), "the same answer from the cache");
    {
        let cache = db.fallbacks.read().unwrap();
        assert_eq!(cache.faces, db.read_faces().len());
        assert!(cache.map.contains_key(&(missing, latin.id())) && cache.map.contains_key(&('A', latin.id())));
    }
    // Loading fonts (here, the installed family) makes the remembered answers stale.
    assert_eq!(db.face(FAMILY, "Regular").family, FAMILY);
    assert_eq!(db.fallback_for('A', latin.id()).unwrap().id(), a.id());
    let cache = db.fallbacks.read().unwrap();
    assert_eq!(cache.faces, db.read_faces().len());
    assert!(!cache.map.contains_key(&(missing, latin.id())), "entries from before the fonts loaded are dropped");
}

#[test]
fn the_scan_reads_names_without_loading_the_font() {
    let dir = font_dir("names");
    assert_eq!(names(&dir.join("Sysfont-Regular.ttf")), [(FAMILY.to_string(), "Regular".to_string(), FAMILY.to_string())]);
    assert!(file_face_names(&dir.join("damaged.ttf")).is_empty());
    assert!(file_face_names(&dir.join("readme.txt")).is_empty());
    assert!(file_face_names(&dir.join("missing.ttf")).is_empty());
}

/// [`renamed`]`(file)` with its `glyf` table record tagged `tag`.
fn with_glyf_as(file: &str, tag: &[u8; 4]) -> Vec<u8> {
    let mut data = renamed(file);
    let tables = u16::from_be_bytes([data[4], data[5]]) as usize;
    let glyf = (0..tables).map(|r| 12 + r * 16).find(|&at| &data[at..at + 4] == b"glyf").unwrap();
    data[glyf..glyf + 4].copy_from_slice(tag);
    data
}

#[test]
fn faces_without_outlines_are_not_cataloged() {
    // The Bold's `glyf` table is tagged `hvgl` here, as in a face with outlines only in Apple's
    // `hvgl` table. Its cmap maps characters, and skrifa reads no outline from it.
    let hvgl = with_glyf_as("SourceSans3-Bold.ttf", b"hvgl");
    let font = skrifa::FontRef::new(&hvgl).unwrap();
    assert!(font.outline_glyphs().get(font.charmap().map('A').unwrap()).is_none());
    let dir = font_dir("outlines");
    std::fs::write(dir.join("Sub/Sysfont-Bold.TTF"), &hvgl).unwrap();
    assert!(file_face_names(&dir.join("Sub/Sysfont-Bold.TTF")).is_empty());
    // In a collection, the Semibold, which has outlines, is listed.
    std::fs::write(dir.join("Sysfont.ttc"), collection(&[hvgl, renamed("SourceSans3-Semibold.ttf")])).unwrap();
    let semibold = format!("{FAMILY} Semibold");
    assert_eq!(names(&dir.join("Sysfont.ttc")), [(FAMILY.to_string(), "Semibold".to_string(), semibold)]);
    let db = FontDb::with_font_dirs(vec![dir]);
    assert_eq!(db.styles(FAMILY), ["Regular", "Semibold"]);
    assert_eq!(db.load_system_fonts(), 2);
}

#[test]
fn faces_with_color_bitmaps_are_cataloged_without_outlines() {
    // A face with a `CBDT` or `sbix` table, the color bitmap tables the renderer draws, and no
    // outline table is listed.
    let dir = font_dir("color-bitmaps");
    std::fs::write(dir.join("Sysfont-Regular.ttf"), with_glyf_as("SourceSans3-Regular.ttf", b"CBDT")).unwrap();
    std::fs::write(dir.join("Sub/Sysfont-Bold.TTF"), with_glyf_as("SourceSans3-Bold.ttf", b"sbix")).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    assert_eq!(db.styles(FAMILY), ["Regular", "Bold"]);
}

#[test]
fn installed_weights_are_found_by_their_legacy_family_name() {
    // Semibold is not one of Regular, Bold and Italic: the font names it "Sysfont Sans3 Semibold"
    // (name ID 1), the way Word lists and stores it (#219).
    let dir = font_dir("legacy");
    std::fs::write(dir.join("Sysfont-Semibold.ttf"), renamed("SourceSans3-Semibold.ttf")).unwrap();
    let semibold = format!("{FAMILY} Semibold");
    assert_eq!(names(&dir.join("Sysfont-Semibold.ttf")), [(FAMILY.to_string(), "Semibold".to_string(), semibold.clone())]);
    let db = || FontDb::with_font_dirs(vec![dir.clone()]);
    assert!(has(&db().families(), FAMILY) && has(&db().families(), &semibold));
    assert!(db().has_family(&semibold.to_uppercase()));
    assert_eq!(db().styles(&semibold), ["Semibold"]);
    assert_eq!(db().styles(FAMILY), ["Regular", "Semibold", "Bold"]);
    // The first lookup, by the legacy name, finds the face and loads the whole family with it.
    let db = db();
    let f = db.face(&semibold, "Regular");
    assert_eq!((f.family.as_str(), f.style.as_str(), f.legacy_family.as_str()), (FAMILY, "Semibold", semibold.as_str()));
    assert_eq!(db.face(FAMILY, "Regular").style, "Regular");
    assert_eq!(db.face(FAMILY, "Bold").style, "Bold");
}

#[test]
fn the_scan_lists_a_variable_fonts_named_instances_as_loading_it_does() {
    // Uses an installed variable font when there is one.
    let Some(path) = [
        "/System/Library/Fonts/Supplemental/Skia.ttf",
        "/System/Library/Fonts/NewYork.ttf",
        "/usr/share/fonts/cantarell/Cantarell-VF.otf",
        "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
        "C:\\Windows\\Fonts\\bahnschrift.ttf",
    ]
    .iter()
    .map(Path::new)
    .find(|p| p.exists()) else {
        eprintln!("no variable font installed: nothing to check");
        return;
    };
    let data = std::fs::read(path).unwrap();
    let loaded: Vec<(String, String, String)> = enumerate_faces(&data, MAX_FILE_FACES).into_iter().map(|f| (f.family, f.style, f.legacy)).collect();
    assert_eq!(names(path), loaded);
    if loaded.len() > 1 {
        // Instances other than Regular, Bold and Italic have names of their own.
        assert!(loaded.iter().any(|(family, _, legacy)| family != legacy), "{loaded:?}");
    }
}

#[test]
fn fallback_cache_is_dropped_when_a_face_loads_by_its_legacy_family_name() {
    // #121 with #219: a lookup by a legacy family name ("Sysfont Sans3 Semibold") loads faces,
    // so fallbacks remembered before it are searched again.
    let dir = font_dir("fallback-legacy");
    std::fs::write(dir.join("Sysfont-Semibold.ttf"), renamed("SourceSans3-Semibold.ttf")).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    db.set_system_fallback(false);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    // Keep the negative cache entry independent of the optional Thai font input.
    let missing = '\u{F0001}';
    assert!(db.fallback_for(missing, latin.id()).is_none());
    if crate::CRAFT_FONTS.iter().any(|font| font.scripts.contains(&"Thai")) {
        assert!(db.fallback_for('ก', latin.id()).is_some(), "the embedded Thai face supplies its glyph");
    }
    let before = db.read_faces().len();
    let semibold = format!("{FAMILY} Semibold");
    let f = db.face(&semibold, "Regular");
    assert_eq!((f.style.as_str(), f.legacy_family.as_str()), ("Semibold", semibold.as_str()));
    assert!(db.read_faces().len() > before, "the installed family loaded");
    assert!(db.fallback_for('A', f.id()).is_some_and(|g| g.id() != f.id()));
    let cache = db.fallbacks.read().unwrap();
    assert_eq!(cache.faces, db.read_faces().len());
    assert!(!cache.map.contains_key(&(missing, latin.id())), "answers from before the load are dropped");
}

/// A bundled Source Sans 3 Regular renamed `family` (13 characters) that also maps U+30000 (no
/// bundled font does): its last cmap group, the single character U+1F916, moved there (still the
/// highest, so the groups stay sorted).
fn mapping_u30000(family: &str) -> Vec<u8> {
    let mut regular = renamed_to("SourceSans3-Regular.ttf", family);
    let (from, to) = ([0x0001_F916_u32.to_be_bytes(); 2].concat(), [0x0003_0000_u32.to_be_bytes(); 2].concat());
    let mut patched = 0;
    while let Some(at) = regular.windows(from.len()).position(|w| w == from) {
        regular[at..at + to.len()].copy_from_slice(&to);
        patched += 1;
    }
    assert!(patched > 0);
    regular
}

#[test]
fn fallback_reads_each_installed_font_file_once_however_many_characters_miss() {
    // #605: every distinct character no font covers read every installed font file again.
    let dir = font_dir("coverage");
    std::fs::write(dir.join("Sysfont-Regular.ttf"), mapping_u30000(FAMILY)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    let found = db.fallback_for('\u{30000}', latin.id()).expect("the installed font maps it");
    assert_eq!((found.family.as_str(), found.style.as_str()), (FAMILY, "Regular"));
    // 2,000 distinct characters nothing maps (Supplementary Private Use Area-A: no font here,
    // bundled or craft-fonts, maps it; CJK Extension G after U+30000 is partly in Noto Sans CJK
    // SC): the index answers, no file is read again.
    for cp in 0xF_0001..0xF_0001 + 2000 {
        let c = char::from_u32(cp).unwrap();
        assert!(db.fallback_for(c, latin.id()).is_none());
    }
    let index = db.coverage.lock().unwrap();
    assert_eq!(index.files.len(), 2, "Regular and Bold are cataloged");
    assert_eq!(index.reads, 2, "each file's character map read once");
}

/// A bundled Source Sans 3 `file` renamed `family` whose last cmap group (the single character
/// U+1F916) maps `first..=last` instead.
fn mapping(file: &str, family: &str, first: u32, last: u32) -> Vec<u8> {
    let mut data = renamed_to(file, family);
    let from = [0x0001_F916_u32.to_be_bytes(); 2].concat();
    let to = [first.to_be_bytes(), last.to_be_bytes()].concat();
    let mut patched = 0;
    while let Some(at) = data.windows(from.len()).position(|w| w == from) {
        data[at..at + to.len()].copy_from_slice(&to);
        patched += 1;
    }
    assert!(patched > 0);
    data
}

#[test]
fn a_run_no_preferred_face_covers_whole_loads_an_installed_font_that_does() {
    // A Thai run with Latin on Linux: the per-character fallback loads Noto Sans Thai (no Latin)
    // and stopped there, though another installed font maps the whole run.
    let dir = font_dir("run");
    let regular = "SourceSans3-Regular.ttf";
    std::fs::write(dir.join("1-first.ttf"), mapping(regular, "Sysfont Part1", 0xF_0001, 0xF_0001)).unwrap();
    std::fs::write(dir.join("2-second.ttf"), mapping(regular, "Sysfont Part2", 0xF_0002, 0xF_0002)).unwrap();
    // The family's Bold file comes first in path order.
    std::fs::write(dir.join("3-both-bold.ttf"), mapping("SourceSans3-Bold.ttf", "Sysfont Both3", 0xF_0001, 0xF_0002)).unwrap();
    std::fs::write(dir.join("3-both.ttf"), mapping(regular, "Sysfont Both3", 0xF_0001, 0xF_0002)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    let run = ['\u{F0001}', '\u{F0002}'];
    // Each character alone falls back to the first file (in path order) that maps it.
    assert_eq!(db.fallback_for(run[0], latin.id()).map(|f| f.family.clone()).as_deref(), Some("Sysfont Part1"));
    assert_eq!(db.fallback_for(run[1], latin.id()).map(|f| f.family.clone()).as_deref(), Some("Sysfont Part2"));
    let f = db.fallback_for_run(&run, latin.id(), false, false).expect("one installed font maps the run");
    assert_eq!((f.family.as_str(), f.style.as_str()), ("Sysfont Both3", "Regular"));
    let bold = db.fallback_for_run(&run, latin.id(), true, false).expect("its Bold too");
    assert_eq!((bold.family.as_str(), bold.style.as_str()), ("Sysfont Both3", "Bold"));
    // The family loaded once, whole: no file of it is loaded again.
    let both = || db.read_faces().iter().filter(|f| f.family == "Sysfont Both3").count();
    assert_eq!(both(), 2);
    // Nothing maps this run: the answer is none, and asking again reads no file.
    let none = ['\u{F0001}', '\u{F0003}'];
    assert!(db.fallback_for_run(&none, latin.id(), false, false).is_none());
    let reads = db.coverage.lock().unwrap().reads;
    assert!(db.fallback_for_run(&none, latin.id(), false, false).is_none());
    assert_eq!(db.coverage.lock().unwrap().reads, reads);
    assert_eq!(both(), 2);
}

#[test]
fn a_collection_whose_faces_only_together_map_a_run_does_not_end_the_search() {
    // The index keeps one coverage per file: a collection's faces together may map a run that
    // none of them covers alone. The search goes on to the font that does.
    let dir = font_dir("run-collection");
    let regular = "SourceSans3-Regular.ttf";
    std::fs::write(dir.join("1-first.ttf"), mapping(regular, "Sysfont Part1", 0xF_0001, 0xF_0001)).unwrap();
    std::fs::write(dir.join("2-second.ttf"), mapping(regular, "Sysfont Part2", 0xF_0002, 0xF_0002)).unwrap();
    let split = collection(&[mapping(regular, "Sysfont Coll1", 0xF_0001, 0xF_0001), mapping(regular, "Sysfont Coll2", 0xF_0002, 0xF_0002)]);
    std::fs::write(dir.join("3-split.ttc"), split).unwrap();
    std::fs::write(dir.join("4-both.ttf"), mapping(regular, "Sysfont Both4", 0xF_0001, 0xF_0002)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    let f = db.fallback_for_run(&['\u{F0001}', '\u{F0002}'], latin.id(), false, false).expect("the font after the collection maps the run");
    assert_eq!(f.family, "Sysfont Both4");
}

#[test]
fn a_family_partly_loaded_by_a_character_fallback_is_loaded_whole_for_a_run() {
    // A character's fallback loads one file of a family (its Italic); a run that the family maps
    // must still get the Regular, not the Bold file the search reaches first.
    let dir = font_dir("run-partly-loaded");
    std::fs::write(dir.join("1-fam-it.ttf"), mapping("SourceSans3-It.ttf", "Sysfont Famly", 0xF_0005, 0xF_0005)).unwrap();
    std::fs::write(dir.join("1b-other.ttf"), mapping("SourceSans3-Regular.ttf", "Sysfont Other", 0xF_0006, 0xF_0006)).unwrap();
    std::fs::write(dir.join("2-fam-bold.ttf"), mapping("SourceSans3-Bold.ttf", "Sysfont Famly", 0xF_0005, 0xF_0006)).unwrap();
    std::fs::write(dir.join("3-fam.ttf"), mapping("SourceSans3-Regular.ttf", "Sysfont Famly", 0xF_0005, 0xF_0006)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    // The character fallback loads the family's Italic file only.
    let it = db.fallback_for('\u{F0005}', latin.id()).expect("the Italic file maps it");
    assert_eq!((it.family.as_str(), it.style.as_str()), ("Sysfont Famly", "Italic"));
    let f = db.fallback_for_run(&['\u{F0005}', '\u{F0006}'], latin.id(), false, false).expect("the family maps the run");
    assert_eq!((f.family.as_str(), f.style.as_str()), ("Sysfont Famly", "Regular"));
    // Each of its files loaded once.
    assert_eq!(db.read_faces().iter().filter(|f| f.family == "Sysfont Famly").count(), 3);
}

#[test]
fn a_preferred_fallback_family_loads_only_when_it_maps_the_character() {
    // A character no loaded font covers loaded every installed family in the fallback list up
    // to one that covers it, and kept them all: an emoji loaded every CJK family a Mac has,
    // about 500 MB. Malgun Gothic comes before Apple Symbols in that list.
    let dir = font_dir("preferred");
    std::fs::write(dir.join("Malgun.ttf"), renamed_to("SourceSans3-Regular.ttf", "Malgun Gothic")).unwrap();
    std::fs::write(dir.join("Symbols.ttf"), mapping_u30000("Apple Symbols")).unwrap();
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    let found = db.fallback_for('\u{30000}', latin.id()).expect("Apple Symbols maps it");
    assert_eq!(found.family, "Apple Symbols");
    assert!(!db.is_loaded("Malgun Gothic"), "a family that lacks the character isn't loaded for it");
    assert_eq!(db.coverage.lock().unwrap().reads, 2, "only the two families' character maps were read");
    // The fallback order is unchanged: when both map it, the first in the list is chosen.
    std::fs::write(dir.join("Malgun.ttf"), mapping_u30000("Malgun Gothic")).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let found = db.fallback_for('\u{30000}', latin.id()).expect("both map it");
    assert_eq!(found.family, "Malgun Gothic");
    assert!(!db.is_loaded("Apple Symbols"));
}

#[test]
fn a_preferred_fallback_family_in_a_very_large_file_is_still_found() {
    // The coverage index reads character maps, not whole files, so a preferred family is found
    // whatever its size (PingFang is 75 MB, Apple Color Emoji 180 MB): here a font padded past
    // the limit on files the index loads by itself.
    let dir = font_dir("large");
    let mut data = mapping_u30000("Apple Symbols");
    data.resize(data.len() + SYS_FALLBACK_MAX_FILE as usize, 0);
    std::fs::write(dir.join("Symbols.ttf"), &data).unwrap();
    drop(data);
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    let found = db.fallback_for('\u{30000}', latin.id()).map(|f| f.family.clone());
    std::fs::remove_file(dir.join("Symbols.ttf")).unwrap();
    assert_eq!(found.as_deref(), Some("Apple Symbols"));
}

#[test]
fn screen_hinting_runs_a_tricky_fonts_instructions_with_the_monochrome_target() {
    // FreeType's "tricky" fonts (old CJK fonts listed by name, such as DynaLab's "cpop") assemble
    // their glyphs with their instructions; skrifa requires the interpreter with `Target::Mono`
    // for them. A bundled font renamed into the list stands in for one.
    let dir = font_dir("tricky");
    std::fs::write(dir.join("Tricky.ttf"), renamed_to("SourceSans3-Regular.ttf", "Sysfont cpop1")).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let face = db.face("Sysfont cpop1", "Regular");
    assert_eq!(face.family, "Sysfont cpop1");
    let font = face.skrifa().unwrap();
    let outlines = font.outline_glyphs();
    assert!(outlines.require_interpreter(), "the name makes it tricky");
    let ppem = 11.0 * 96.0 / 72.0 * 1.45;
    let drawn = |target: Target, gid: u32| {
        let h = HintingInstance::new(&outlines, Size::new(ppem), face.location(), HintingOptions { engine: Engine::Interpreter, target }).unwrap();
        let mut pen = FlipPen { path: BezPath::new(), room: usize::MAX, over: false, hinted: true };
        outlines.get(GlyphId::new(gid)).unwrap().draw(DrawSettings::hinted(&h, false), &mut pen).unwrap();
        pen.path
    };
    // The target decides whether the instructions may move points sideways (the light target's
    // backward compatibility forbids it): this font's instructions only move points vertically,
    // so the target itself is checked, and the outlines drawn with it.
    assert!(matches!(face.screen_hinter(ppem).unwrap().target(), Target::Mono));
    for c in "Every Thursday".chars().filter(|c| !c.is_whitespace()) {
        let gid = face.glyph_for(c);
        assert_eq!(*db.hinted_outline(&face, gid, ppem).unwrap(), drawn(Target::Mono, gid), "{c}: the monochrome target");
    }
    // Any other font keeps the light target.
    let plain = db.face(FALLBACK_FAMILY, "Regular");
    assert!(matches!(plain.screen_hinter(ppem).unwrap().target(), Target::Smooth { mode: SmoothMode::Light, preserve_linear_metrics: true, .. }));
}

#[test]
fn coverage_holds_exactly_the_mapped_characters() {
    let dir = font_dir("coverage-ranges");
    let data = renamed("SourceSans3-Regular.ttf");
    let ranges = file_coverage(&dir.join("Sysfont-Regular.ttf"));
    assert!(ranges.windows(2).all(|w| w[0].1 + 1 < w[1].0), "sorted, disjoint and merged");
    let font = skrifa::FontRef::new(&data).unwrap();
    let mapped: Vec<u32> = font.charmap().mappings().map(|(cp, _)| cp).collect();
    assert!(ranges.len() < mapped.len() / 4, "ranges, not a set of characters");
    assert!(mapped.iter().all(|cp| ranges_hold(&ranges, *cp)));
    for cp in [0x0, 0x9, 0x0E01, 0x17000, 0x3_0000, 0x10_FFFF] {
        assert_eq!(ranges_hold(&ranges, cp), font.charmap().map(cp).is_some(), "U+{cp:04X}");
    }
    // A collection: what its faces map together.
    std::fs::write(dir.join("both.ttc"), collection(&[data.clone(), mapping_u30000(FAMILY)])).unwrap();
    let both = file_coverage(&dir.join("both.ttc"));
    assert!(ranges_hold(&both, 0x3_0000) && mapped.iter().all(|cp| ranges_hold(&both, *cp)));
    // Damaged, cut short, not a font or missing: nothing.
    std::fs::write(dir.join("short.ttf"), &data[..100]).unwrap();
    for name in ["damaged.ttf", "short.ttf", "readme.txt", "missing.ttf"] {
        assert!(file_coverage(&dir.join(name)).is_empty(), "{name}");
    }
}

#[test]
fn coverage_stops_when_a_compaction_frees_too_little() {
    // A crafted file whose faces interleave their code points made every mapping past the cap
    // sort all the ranges again, freeing one: a compaction must free a quarter of the cap.
    let cap = u32::try_from(Coverage::MAX_RANGES).unwrap();
    let mut c = Coverage::default();
    // One face maps every third code point, one range short of the cap; the next face maps the
    // code points after them: the first fills the cap, the second compacts it and frees one.
    assert!((0..cap - 1).all(|i| c.push(3 * i)));
    assert!(c.push(1));
    assert!(!c.push(4), "a compaction that frees one range ends the file's coverage");
    // A compaction that frees enough goes on.
    let mut c = Coverage::default();
    assert!((0..cap / 2).all(|i| c.push(2 * i)) && (0..cap / 2).all(|i| c.push(2 * i + 1)));
    assert!(c.push(cap + 1), "the compaction merges every range");
    assert_eq!(&*c.finish(), &[(0, cap - 1), (cap + 1, cap + 1)]);
}

#[test]
fn a_rescan_reads_a_replaced_font_files_character_maps_again() {
    // A font updated in place since its character maps were read: what the update maps counts.
    let dir = font_dir("replaced");
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    assert!(!db.family_maps(FAMILY, '\u{30000}'));
    // The update is a few bytes longer, so it differs however coarse the file times are.
    let mut data = mapping_u30000(FAMILY);
    data.extend_from_slice(&[0; 4]);
    std::fs::write(dir.join("Sysfont-Regular.ttf"), data).unwrap();
    assert!(!db.family_maps(FAMILY, '\u{30000}'), "the index answers until the folders are scanned again");
    db.load_system_fonts();
    assert!(db.family_maps(FAMILY, '\u{30000}'));
    assert_eq!(db.coverage.lock().unwrap().reads, 3, "the unchanged Bold file isn't read again");
}

#[test]
fn a_rescan_keeps_the_character_maps_a_fallback_search_read() {
    // Files indexed by a fallback search, not only by a family lookup, keep their character maps
    // through a rescan: #605's hundreds of files aren't read again after each font folder change.
    let dir = font_dir("rescan-fallback");
    std::fs::write(dir.join("Sysfont-Regular.ttf"), mapping_u30000(FAMILY)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    assert!(db.fallback_for('\u{30000}', latin.id()).is_some(), "the installed font maps it");
    assert_eq!(db.coverage.lock().unwrap().reads, 2, "the Bold file and then the Regular");
    db.load_system_fonts();
    // Nothing maps it: the search reaches the Bold file, which isn't loaded, and asks its ranges.
    assert!(db.fallback_for('\u{F0001}', latin.id()).is_none());
    assert_eq!(db.coverage.lock().unwrap().reads, 2, "the rescan kept both files' character maps");
}

#[test]
fn coverage_of_installed_fonts_is_what_their_loaded_faces_map() {
    // Read from the character maps alone, as the whole file maps. Uses installed fonts when
    // there are some, collections among them.
    let paths: Vec<&Path> = [
        "/System/Library/Fonts/Helvetica.ttc",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "C:\\Windows\\Fonts\\arial.ttf",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
    ]
    .iter()
    .map(Path::new)
    .filter(|p| p.exists())
    .collect();
    if paths.is_empty() {
        eprintln!("no known font installed: nothing to check");
    }
    for path in paths {
        let data = std::fs::read(path).unwrap();
        let faces = match FileRef::new(&data).unwrap() {
            FileRef::Font(_) => 1,
            FileRef::Collection(c) => c.len(),
        };
        let mut whole = Coverage::default();
        for i in 0..faces {
            assert!(whole.add(&skrifa::FontRef::from_index(&data, i).unwrap()));
        }
        assert_eq!(file_coverage(path), whole.finish(), "{}", path.display());
    }
}

/// A bundled font renamed by a `name` table holding just its family names: (Windows language id,
/// name) pairs, English (0x0409) first, as SimSun's names 宋体 for Simplified Chinese.
fn with_family_names(file: &str, names: &[(u16, &str)]) -> Vec<u8> {
    let data = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts").join(file)).unwrap();
    let font = skrifa::FontRef::new(&data).unwrap();
    // Records sorted by language, then name ID: family (1) and subfamily (2, English only).
    let mut records: Vec<(u16, u16, Vec<u8>)> =
        names.iter().map(|(lang, n)| (*lang, 1, n.encode_utf16().flat_map(u16::to_be_bytes).collect())).collect();
    records.push((0x0409, 2, "Regular".encode_utf16().flat_map(u16::to_be_bytes).collect()));
    records.sort_by_key(|r| (r.0, r.1));
    let mut name = Vec::new();
    for v in [0u16, records.len() as u16, (6 + 12 * records.len()) as u16] {
        name.extend_from_slice(&v.to_be_bytes());
    }
    let mut offset = 0u16;
    for (lang, id, s) in &records {
        for v in [3u16, 1, *lang, *id, s.len() as u16, offset] {
            name.extend_from_slice(&v.to_be_bytes());
        }
        offset += s.len() as u16;
    }
    for (_, _, s) in &records {
        name.extend_from_slice(s);
    }
    let mut tables: Vec<([u8; 4], Vec<u8>)> = font
        .table_directory()
        .table_records()
        .iter()
        .filter(|r| r.tag() != skrifa::Tag::new(b"name"))
        .map(|r| (r.tag().to_be_bytes(), font.table_data(r.tag()).unwrap().as_bytes().to_vec()))
        .collect();
    tables.push((*b"name", name));
    tables.sort_by_key(|t| t.0);
    mini_font(&tables)
}

#[test]
fn chinese_fonts_are_listed_by_their_chinese_names_in_a_chinese_interface() {
    // #505: the font list showed fonts only by their English names (SimSun, never 宋体). Here a
    // Chinese font is the second face of a collection, as in simsun.ttc and msyh.ttc.
    let dir = font_dir("localized");
    let song = with_family_names("SourceSans3-Regular.ttf", &[(0x0409, "Songti Test"), (0x0804, "测试宋体"), (0x0404, "測試宋體")]);
    std::fs::write(dir.join("song.ttc"), collection(&[renamed("SourceSans3-Semibold.ttf"), song])).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    // English names in the English list; the Chinese names in place of them in a Chinese one.
    assert!(has(&db.families(), "Songti Test") && !has(&db.families(), "测试宋体"));
    assert!(has(&db.families_in("en"), "Songti Test"));
    let hans = db.families_in("zh-hans");
    assert!(has(&hans, "测试宋体") && !has(&hans, "Songti Test") && has(&hans, FAMILY), "{hans:?}");
    assert!(has(&db.families_in("zh-hant"), "測試宋體"));
    assert_eq!(db.localized_names("zh-hans"), [("Songti Test".to_string(), "测试宋体".to_string())]);
    // Either name finds the font, before and after it loads.
    assert!(db.has_family("测试宋体") && db.has_family("測試宋體"));
    assert_eq!(db.styles("测试宋体"), ["Regular"]);
    let f = db.face("测试宋体", "Regular");
    assert_eq!((f.family.as_str(), f.index()), ("Songti Test", 1));
    assert_eq!(db.face("測試宋體", "Bold").id(), f.id());
    assert_eq!(db.english_family("测试宋体").as_deref(), Some("Songti Test"));
    assert!(db.has_family("测试宋体"));
    // Name table languages against interface languages.
    for (ui, tag, ok) in [
        ("zh-hans", "zh-Hans", true),
        ("zh-hans", "zh-SG", true),
        ("zh-hans", "zh-TW", false),
        ("zh-hant", "zh-HK", true),
        ("zh-hant", "zh-Hans", false),
        ("ja", "ja-JP", true),
        ("ja", "ko-KR", false),
        ("en", "zh-Hans", false),
    ] {
        assert_eq!(name_language_matches(ui, tag), ok, "{ui} {tag}");
    }
}

/// `data` with its OS/2 code page bits (`ulCodePageRange1`) set to `pages`.
fn with_code_pages(data: &[u8], pages: u32) -> Vec<u8> {
    let font = skrifa::FontRef::new(data).unwrap();
    let tables: Vec<([u8; 4], Vec<u8>)> = font
        .table_directory()
        .table_records()
        .iter()
        .map(|r| {
            let mut t = font.table_data(r.tag()).unwrap().as_bytes().to_vec();
            if r.tag() == skrifa::Tag::new(b"OS/2") {
                t[78..82].copy_from_slice(&pages.to_be_bytes());
            }
            (r.tag().to_be_bytes(), t)
        })
        .collect();
    mini_font(&tables)
}

#[test]
fn east_asian_fonts_are_listed_for_the_asian_text_font_box() {
    // #505: the Font dialog's Asian text font box lists the Chinese, Japanese and Korean fonts,
    // found by their OS/2 code pages (here GB2312) during the scan, without loading them.
    let dir = font_dir("eastasian");
    let song = with_family_names("SourceSans3-Regular.ttf", &[(0x0409, "Songti Test"), (0x0804, "测试宋体")]);
    std::fs::write(dir.join("song.ttf"), with_code_pages(&song, 1 << 18)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let listed = |db: &FontDb| db.east_asian_families().iter().filter(|f| *f == "Songti Test").count();
    assert_eq!(listed(&db), 1);
    assert!(!has(&db.east_asian_families(), FAMILY), "Latin fonts are left out");
    // Loaded, it is still listed once.
    assert!(db.face("Songti Test", "Regular").is_east_asian());
    assert_eq!(listed(&db), 1);
}

#[test]
fn an_east_asian_faces_average_character_width_is_its_half_width_cell() {
    // #6583: Word's automatic space beside East Asian text is half the average character width
    // of the face before it, and a platform's text metrics report a double-byte font's average
    // as the width of its half-width cell, not the full-width figure its OS/2 table carries. The
    // two faces here share one OS/2 table and differ only in their code pages.
    let dir = font_dir("avgcharwidth");
    let song = with_family_names("SourceSans3-Regular.ttf", &[(0x0409, "Songti Width")]);
    std::fs::write(dir.join("song.ttf"), with_code_pages(&song, 1 << 18)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let latin = db.face(FAMILY, "Regular");
    let asian = db.face("Songti Width", "Regular");
    assert!(latin.upem > 0.0 && !latin.is_east_asian() && asian.is_east_asian());
    // The Latin face keeps the table's figure, which is not half the em.
    assert!(latin.avg_char_width > latin.upem / 2.0, "{} of {}", latin.avg_char_width, latin.upem);
    assert_eq!(asian.avg_char_width, asian.upem / 2.0);
}

/// #848: browsing the font list drew each family's name in its own face, loading every family
/// shown for good (tens of megabytes per trip through the Font box). Preview faces are read for
/// the preview alone: however many families are previewed, the database keeps no font data, and
/// each preview face is freed when dropped.
#[test]
fn font_list_previews_load_nothing_for_good() {
    let dir = std::env::temp_dir().join(format!("dc-sysfonts-{}-previews", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let families: Vec<String> = (0..40).map(|i| format!("Preview Fam{i:02}")).collect();
    for (i, f) in families.iter().enumerate() {
        std::fs::write(dir.join(format!("p{i}-Regular.ttf")), renamed_to("SourceSans3-Regular.ttf", f)).unwrap();
        std::fs::write(dir.join(format!("p{i}-Bold.ttf")), renamed_to("SourceSans3-Bold.ttf", f)).unwrap();
    }
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    let (faces, bytes) = (db.read_faces().len(), db.loaded_font_bytes());
    // Every family previewed many times over, as reopening the list does.
    for _ in 0..5 {
        for f in &families {
            let face = db.preview_face(f).expect("installed family previews");
            assert_eq!(face.family, *f);
            assert_eq!(face.style, "Regular", "the preview shows the Regular face");
            assert!(face.covers('P'));
            assert_eq!(Arc::strong_count(&face), 1, "nothing else keeps the preview face (or its data)");
        }
    }
    assert_eq!(db.read_faces().len(), faces, "previews load no faces");
    assert_eq!(db.loaded_font_bytes(), bytes, "previews keep no font data");
    assert!(db.preview_face("No Such Family").is_none());

    // Using a font loads it once; previewing it again shares the loaded face.
    assert_eq!(db.face(&families[0], "Regular").family, families[0]);
    let used = db.loaded_font_bytes();
    assert!(used > bytes, "a used family's data is counted");
    let shared = db.preview_face(&families[0]).unwrap();
    assert!(Arc::strong_count(&shared) > 1, "a loaded family's preview is the shared face");
    for _ in 0..3 {
        for f in &families[1..] {
            drop(db.preview_face(f));
        }
    }
    assert_eq!(db.loaded_font_bytes(), used, "memory stays bounded across previews");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn catalog_full_names() {
    let dir = font_dir("full-name");
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    assert!(!db.is_loaded("Sysfont Sans3 Bold"));
    assert!(db.has_family("Sysfont Sans3 Bold"));
    let face = db.face("Sysfont Sans3 Bold", "Regular");
    assert_eq!((face.family.as_str(), face.style.as_str()), (FAMILY, "Bold"));
    assert_eq!(db.face("sysfont sans3 bold", "Italic").id(), face.id());
    assert!(db.is_loaded("Sysfont Sans3 Bold"));
    assert!(!db.families().iter().any(|n| n == "Sysfont Sans3 Bold"));
    assert_eq!(db.face(FAMILY, "Regular").style, "Regular");
    let _ = std::fs::remove_dir_all(dir);
}

/// Give an OFL test face a complete synthetic name table without adding a font asset.
fn named_face(file: &str, family: &str) -> Vec<u8> {
    let mut data = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts").join(file)).unwrap();
    let style = if file.contains("Bold") { "Bold" } else { "Regular" };
    let names =
        [(1, family.to_string()), (2, style.to_string()), (4, format!("{family} {style}")), (6, format!("{}-{style}", family.replace(' ', "")))];
    let mut table = Vec::new();
    table.extend_from_slice(&0u16.to_be_bytes());
    table.extend_from_slice(&(names.len() as u16).to_be_bytes());
    table.extend_from_slice(&(6u16 + 12 * names.len() as u16).to_be_bytes());
    let mut strings = Vec::new();
    for (id, value) in names {
        let bytes: Vec<_> = value.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for n in [3, 1, 0x409, id, bytes.len() as u16, strings.len() as u16] {
            table.extend_from_slice(&n.to_be_bytes());
        }
        strings.extend_from_slice(&bytes);
    }
    table.extend_from_slice(&strings);
    data.resize(data.len().next_multiple_of(4), 0);
    let offset = data.len() as u32;
    let count = u16::from_be_bytes(data[4..6].try_into().unwrap()) as usize;
    let entry = (0..count).map(|i| 12 + i * 16).find(|i| &data[*i..*i + 4] == b"name").unwrap();
    data[entry + 8..entry + 12].copy_from_slice(&offset.to_be_bytes());
    data[entry + 12..entry + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
    data.extend_from_slice(&table);
    data
}

#[test]
fn circle_uses_installed_face() {
    let dir = font_dir("circle-fallback");
    std::fs::write(dir.join("Text-Regular.ttf"), named_face("SourceSans3-Regular.ttf", "Times New Roman")).unwrap();
    std::fs::write(dir.join("Text-Bold.ttf"), named_face("SourceSans3-Bold.ttf", "Times New Roman")).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let primary = db.face("Source Serif 4", "Regular");
    assert!(!primary.covers('●'), "the requested face lacks the marker");
    assert!(!db.is_loaded("Times New Roman"), "fallback must find a cataloged face");
    db.set_system_fallback(false);
    assert_eq!(db.fallback_for('●', primary.id()).unwrap().family, FALLBACK_FAMILY);
    assert!(!db.is_loaded("Times New Roman"));
    db.set_system_fallback(true);
    let found = db.fallback_for('●', primary.id()).unwrap();
    assert_eq!(found.family, "Times New Roman");
    assert!(found.covers('●'));
    assert_ne!(db.fallback_for('●', found.id()).unwrap().id(), found.id(), "the excluded face cannot be reused");
    assert_eq!(db.fallback_for('●', primary.id()).unwrap().id(), found.id());
    let bold = db.fallback_styled('●', primary.id(), true, false).unwrap();
    assert_eq!(bold.family, "Times New Roman");
    assert!(bold.weight >= 600.0 && bold.covers('●'));
    assert_eq!(db.fallback_for('A', primary.id()).unwrap().family, FALLBACK_FAMILY, "ordinary character fallback is unchanged");
}

#[test]
fn circle_without_text_face() {
    let db = FontDb::with_font_dirs(Vec::new());
    db.set_system_fallback(false);
    let primary = db.face("Source Serif 4", "Regular");
    let found = db.fallback_for('●', primary.id()).unwrap();
    assert_eq!(found.family, FALLBACK_FAMILY);
    assert!(found.covers('●'));
}

#[test]
fn circle_checks_face_coverage() {
    let db = FontDb::with_font_dirs(Vec::new());
    db.set_system_fallback(false);
    db.add_document_fonts(vec![(named_face("SourceSerif4-Regular.ttf", "Times New Roman"), "Times New Roman".to_string())]);
    let preferred = db.face("Times New Roman", "Regular");
    assert!(!preferred.covers('●'));
    let primary = db.face("Source Serif 4", "Regular");
    assert_eq!(db.fallback_for('●', primary.id()).unwrap().family, FALLBACK_FAMILY);
}

/// A bundled Source Sans 3 Regular named `family` that maps ☒ (U+2612) too: its ☐–☑ cmap group
/// runs on one character further (the next group starts at U+2615, so the groups stay sorted).
fn with_every_ballot_box(family: &str) -> Vec<u8> {
    let mut data = named_face("SourceSans3-Regular.ttf", family);
    let (from, to) = ([0x2610_u32, 0x2611].map(u32::to_be_bytes).concat(), [0x2610_u32, 0x2612].map(u32::to_be_bytes).concat());
    let mut patched = 0;
    while let Some(at) = data.windows(from.len()).position(|w| w == from) {
        data[at..at + to.len()].copy_from_slice(&to);
        patched += 1;
    }
    assert!(patched > 0);
    data
}

#[test]
fn a_check_box_draws_every_state_in_one_face() {
    // #7863: with the check box's font missing, ☐ and ☑ came from the UI fallback, which has no
    // ☒, and ☒ from another face, so ticking a box changed how it looked.
    let db = FontDb::with_font_dirs(Vec::new());
    db.set_system_fallback(false);
    let primary = db.face("Inter", "Regular");
    assert!(!primary.covers('☐'), "the requested face lacks the boxes");
    // A listed symbol face with ☐ and ☑ only, then a later one with all three.
    db.add_document_fonts(vec![
        (named_face("SourceSerif4-Regular.ttf", "Apple Symbols"), "Apple Symbols".to_string()),
        (with_every_ballot_box("DejaVu Sans"), "DejaVu Sans".to_string()),
    ]);
    let faces: Vec<u32> = ['☐', '☑', '☒'].iter().map(|c| db.fallback_for(*c, primary.id()).expect("a face has it").id()).collect();
    assert!(faces.iter().all(|f| *f == faces[0]), "one face for every state: {faces:?}");
    let run = db.fallback_for_run(&['☐', '☑'], primary.id(), false, false).expect("a face has them");
    assert_eq!(run.id(), faces[0], "a run of them takes the same face");
}

#[test]
fn a_bold_check_box_draws_every_state_in_one_face() {
    // The listed family's Regular face has all three boxes and its Bold face only ☐ and ☑: bold ☐
    // and ☑ took the Bold face, and ☒ the Regular one.
    let db = FontDb::with_font_dirs(Vec::new());
    db.set_system_fallback(false);
    let primary = db.face("Inter", "Regular");
    db.add_document_fonts(vec![
        (with_every_ballot_box("DejaVu Sans"), "DejaVu Sans".to_string()),
        (named_face("SourceSans3-Bold.ttf", "DejaVu Sans"), "DejaVu Sans".to_string()),
    ]);
    let faces: Vec<u32> = ['☐', '☑', '☒'].iter().map(|c| db.fallback_styled(*c, primary.id(), true, false).expect("a face has it").id()).collect();
    assert!(faces.iter().all(|f| *f == faces[0]), "one face for every state: {faces:?}");
    let run = db.fallback_for_run(&['☐', '☑'], primary.id(), true, false).expect("a face has them");
    assert_eq!(run.id(), faces[0], "a bold run of them takes the same face");
}

#[test]
fn ballot_boxes_load_an_installed_symbol_face() {
    let dir = font_dir("ballot-boxes");
    std::fs::write(dir.join("Symbols-Regular.ttf"), with_every_ballot_box("DejaVu Sans")).unwrap();
    // An earlier listed family with only two of the boxes: never loaded for them.
    std::fs::write(dir.join("TwoBoxes-Regular.ttf"), named_face("SourceSerif4-Regular.ttf", "Apple Symbols")).unwrap();
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    let primary = db.face("Inter", "Regular");
    db.set_system_fallback(false);
    assert!(db.fallback_for('☐', primary.id()).is_some());
    assert!(!db.is_loaded("DejaVu Sans"), "nothing is loaded with the system fallback off");
    db.set_system_fallback(true);
    let found = db.fallback_for('☐', primary.id()).unwrap();
    assert_eq!(found.family, "DejaVu Sans", "the installed face with all three");
    assert_eq!(db.fallback_for('☒', primary.id()).unwrap().id(), found.id());
    assert!(!db.is_loaded("Apple Symbols"), "a listed family without all three is not loaded");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_check_box_keeps_one_face_when_a_symbol_face_loads_during_its_search() {
    // A search for ☐ passed Apple Symbols, not loaded yet, and was loading the installed Segoe UI
    // Symbol when another thread loaded Apple Symbols. Its answer was remembered for the face count
    // after both loads, so ☐ kept Segoe UI Symbol while ☑ and ☒ took Apple Symbols, the first
    // listed face with all three.
    let dir = font_dir("ballot-box-race");
    std::fs::write(dir.join("Symbols-Regular.ttf"), with_every_ballot_box("Segoe UI Symbol")).unwrap();
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    let primary = db.face("Inter", "Regular");
    let reads = || db.coverage.lock().unwrap().reads;
    let unread = reads();
    let loading = db.loading.lock().unwrap();
    std::thread::scope(|s| {
        let search = s.spawn(|| db.fallback_for('☐', primary.id()));
        // Past Apple Symbols, the search reads the installed file's character map, then waits for
        // `loading` to load the file. (A search that finishes without reading it ends the wait too.)
        while reads() == unread && !search.is_finished() {
            std::thread::yield_now();
        }
        // Another thread loads Apple Symbols meanwhile, as a font load adds faces (`loading` is
        // held here).
        db.add_fonts(vec![(with_every_ballot_box("Apple Symbols"), None)]);
        drop(loading);
        assert!(search.join().unwrap().is_some());
    });
    let faces: Vec<String> = ['☐', '☑', '☒'].iter().map(|c| db.fallback_for(*c, primary.id()).expect("a face has it").family.clone()).collect();
    assert_eq!(faces, ["Apple Symbols"; 3], "the first listed face with all three, for every state");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_bold_run_of_check_boxes_keeps_one_face_when_a_symbol_face_loads_during_its_style_lookup() {
    // A bold run of boxes chose DejaVu Sans, the first listed face loaded with all three, and
    // looked up its bold face while another thread loaded Apple Symbols, listed earlier. The run's
    // answer was remembered for the face count after that load, so the run kept DejaVu Sans while
    // each box alone took Apple Symbols.
    let db = FontDb::with_font_dirs(Vec::new());
    db.set_system_fallback(false);
    let primary = db.face("Inter", "Regular");
    db.add_document_fonts(vec![(with_every_ballot_box("DejaVu Sans"), "DejaVu Sans".to_string())]);
    let apple = with_every_ballot_box("Apple Symbols");
    *db.run_style_hook.lock().unwrap() = Some(Box::new(move |db| {
        // A font load adds faces and leaves the generation as it is.
        db.add_fonts(vec![(apple, None)]);
    }));
    let run = ['☐', '☑', '☒'];
    assert!(db.fallback_for_run(&run, primary.id(), true, false).is_some());
    assert!(db.run_style_hook.lock().unwrap().is_none(), "Apple Symbols loaded during the run's style lookup");
    let boxes: Vec<String> = run.iter().map(|c| db.fallback_styled(*c, primary.id(), true, false).expect("a face has it").family.clone()).collect();
    assert_eq!(boxes, ["Apple Symbols"; 3], "the first listed face with all three, for every state");
    let again = db.fallback_for_run(&run, primary.id(), true, false).expect("a face has them");
    assert_eq!(again.family, "Apple Symbols", "the run takes the face each box takes");
}

#[test]
fn catalog_postscript_names() {
    let dir = font_dir("postscript");
    for path in [dir.join("Sysfont-Regular.ttf"), dir.join("Sub/Sysfont-Bold.TTF")] {
        let mut bytes = std::fs::read(&path).unwrap();
        for (from, to) in [
            (b"SourceSans3".to_vec(), b"SysfontSans".to_vec()),
            ("SourceSans3".encode_utf16().flat_map(u16::to_be_bytes).collect(), "SysfontSans".encode_utf16().flat_map(u16::to_be_bytes).collect()),
        ] {
            let mut offset = 0;
            while let Some(at) = bytes[offset..].windows(from.len()).position(|w| w == from) {
                bytes[offset + at..offset + at + to.len()].copy_from_slice(&to);
                offset += at + to.len();
            }
        }
        std::fs::write(path, bytes).unwrap();
    }
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    assert!(!db.is_loaded("SysfontSans-Bold"));
    assert!(db.has_family("SysfontSans-Bold"));
    let face = db.face("SysfontSans-Bold", "Regular");
    assert_eq!((face.family.as_str(), face.style.as_str()), (FAMILY, "Bold"));
    assert_eq!(db.face("sysfontsans-bold", "Italic").id(), face.id());
    assert_eq!(db.face(FAMILY, "Regular").style, "Regular");
    assert!(!has(&db.families(), "SysfontSans-Bold"));
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn cataloged_family_without_glyph_is_not_loaded_by_fallback_and_rescan_clears_misses() {
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!("wc-sysfonts-{}-cmap-skip-and-rescan", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let _cleanup = Cleanup(dir.clone());
    // SourceSerif4-Regular lacks '●' (\u{25CF}): cataloging it under Times New Roman and Arial
    // must not cause circle_fallback or system_fallback to load those families when searching for '●'.
    std::fs::write(dir.join("TNR.ttf"), named_face("SourceSerif4-Regular.ttf", "Times New Roman")).unwrap();
    std::fs::write(dir.join("Arial.ttf"), named_face("SourceSerif4-Regular.ttf", "Arial")).unwrap();
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    db.faces.write().unwrap().retain(|face| face.family == "Source Serif 4");
    let primary = db.face("Source Serif 4", "Regular");
    assert!(db.fallback_for('●', primary.id()).is_none(), "no loaded or cataloged face covers '●'");
    assert!(!db.is_loaded("Times New Roman"), "circle_fallback must skip Times New Roman when its cmap lacks '●'");
    assert!(!db.is_loaded("Arial"), "system_fallback must skip Arial when its cmap lacks '●'");

    // Populate sys.tried before rescanning; replacing Arial.ttf in place with a covering face and
    // rescanning clears sys.tried, cached misses, and stale file coverage ranges.
    db.sys.lock().unwrap().tried.insert("Arial");
    std::fs::write(dir.join("Arial.ttf"), named_face("SourceSans3-Regular.ttf", "Arial")).unwrap();
    db.load_system_fonts();
    assert!(db.sys.lock().unwrap().tried.is_empty(), "rescan clears sys.tried");
    let resolved = db.fallback_for('●', primary.id()).expect("rescan drops cached miss and reloads replaced Arial.ttf");
    assert_eq!(resolved.family, "Arial");
}

/// Diagram fallback matches the primary font's serif/sans classification while body-text
/// fallback preserves loaded order (#5672), and changing user fonts invalidates run fallbacks.
#[test]
fn fallback_order_matches_primary_font_serif_nature() {
    // #5672: When picking fallback faces for diagrams, sans-serif primary fonts prefer sans-serif
    // fallback fonts, and serif primary fonts prefer serif fallback fonts. Body text fallback
    // order remains unaffected.
    use crate::fontdb::fallback_data::fallback_order;
    let dir = font_dir("serif-sans-fallback");
    std::fs::write(dir.join("TestMincho.ttf"), mapping("SourceSans3-Regular.ttf", "Test Mincho 1", 0xF_0010, 0xF_0011)).unwrap();
    std::fs::write(dir.join("TestGothic.ttf"), mapping("SourceSans3-Regular.ttf", "Test Gothic 1", 0xF_0010, 0xF_0011)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    db.set_system_fallback(false);
    let mincho = db.face("Test Mincho 1", "Regular");
    let gothic = db.face("Test Gothic 1", "Regular");
    assert!(mincho.is_serif(), "Mincho is serif");
    assert!(!gothic.is_serif(), "Gothic is sans");

    let sans_primary = db.face("Source Sans 3", "Regular");
    let serif_primary = db.face("Source Serif 4", "Regular");

    // Diagram fallback: matches serif/sans nature of primary font.
    let diag_run = ['\u{F0010}', '\u{F0011}'];
    let diag_sans = db.fallback_for_diagram(&diag_run, sans_primary.id(), sans_primary.is_serif()).unwrap();
    assert_eq!(diag_sans.family, "Test Gothic 1", "sans-serif diagram prefers sans-serif fallback (Gothic)");
    let diag_serif = db.fallback_for_diagram(&diag_run, serif_primary.id(), serif_primary.is_serif()).unwrap();
    assert_eq!(diag_serif.family, "Test Mincho 1", "serif diagram prefers serif fallback (Mincho)");

    // Body text fallback: fallback_order is not altered by the primary font's serif/sans nature.
    let faces = db.read_faces();
    let for_sans = fallback_order(&faces, sans_primary.id(), false, None);
    let for_serif = fallback_order(&faces, serif_primary.id(), false, None);
    let mincho_sans = for_sans.iter().position(|f| f.family == "Test Mincho 1").unwrap();
    let gothic_sans = for_sans.iter().position(|f| f.family == "Test Gothic 1").unwrap();
    let mincho_serif = for_serif.iter().position(|f| f.family == "Test Mincho 1").unwrap();
    let gothic_serif = for_serif.iter().position(|f| f.family == "Test Gothic 1").unwrap();
    assert_eq!(mincho_sans < gothic_sans, mincho_serif < gothic_serif, "body text fallback order does not invert between sans and serif primaries");
    drop(faces);

    // Replacing a user font with another of the same face count invalidates both fallbacks and run_fallbacks.
    db.install_font("UserGothic.ttf", &mapping("SourceSans3-Regular.ttf", "User1 Gothic1", 0xF_0001, 0xF_0002)).unwrap();
    let run = ['\u{F0001}', '\u{F0002}'];
    let first_char = db.fallback_for('\u{F0001}', serif_primary.id()).unwrap();
    assert_eq!(first_char.family, "User1 Gothic1");
    assert_eq!(db.fallbacks.read().unwrap().generation, db.generation());
    let first = db.fallback_for_run(&run, serif_primary.id(), false, false).unwrap();
    assert_eq!(first.family, "User1 Gothic1");
    let face_count = db.read_faces().len();
    db.remove_user_font("User1 Gothic1").unwrap();
    db.install_font("UserMincho.ttf", &mapping("SourceSans3-Regular.ttf", "User2 Mincho2", 0xF_0001, 0xF_0002)).unwrap();
    assert_eq!(db.read_faces().len(), face_count);
    let updated_char = db.fallback_for('\u{F0001}', serif_primary.id()).unwrap();
    assert_eq!(updated_char.family, "User2 Mincho2");
    assert_eq!(db.fallbacks.read().unwrap().generation, db.generation());
    let updated = db.fallback_for_run(&run, serif_primary.id(), false, false).unwrap();
    assert_eq!(updated.family, "User2 Mincho2");

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn diagram_fallback_checks_system_fonts_when_loaded_face_mismatches_serif() {
    let dir = font_dir("diag-mismatch");
    let regular = "SourceSans3-Regular.ttf";
    // Put a preferred non-covering family ("Malgun Gothic") and an alphabetically earlier serif
    // font ("AA Sys Mincho") in the directory alongside the matching sans CJK candidate
    // ("Sys Gothic 11"). Neither the non-covering preferred family nor the earlier serif font may
    // short-circuit the search just because a mismatched loaded face already covers the chars.
    std::fs::write(dir.join("00_MalgunGothic.ttf"), mapping(regular, "Malgun Gothic", 0x0041, 0x005A)).unwrap();
    std::fs::write(dir.join("AA_SysMincho.ttf"), mapping(regular, "AA Sys Mincho", 0xF_0020, 0xF_0021)).unwrap();
    std::fs::write(dir.join("SysGothic.ttf"), mapping(regular, "Sys Gothic 11", 0xF_0020, 0xF_0021)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    // Pre-load a serif font covering the same characters into db as a document font.
    db.add_document_fonts(vec![(mapping(regular, "Load Mincho 1", 0xF_0020, 0xF_0021), "Load Mincho 1".to_string())]);
    let mincho = db.face("Load Mincho 1", "Regular");
    assert!(mincho.is_serif());

    // 1. Single-character sans-serif diagram: loaded face is serif (mismatched), so search_diagram
    // must check past Malgun Gothic (non-covering preferred family) and AA Sys Mincho (earlier
    // serif cataloged file) to find & load "Sys Gothic 11" (sans-serif).
    let single = ['\u{F0020}'];
    let sans = db.fallback_for_diagram(&single, 0, false).unwrap();
    assert_eq!(sans.family, "Sys Gothic 11", "sans diagram checks system fonts to find matching sans candidate");
    assert!(!sans.is_serif());

    // 2. Multi-character run also resolves to the matching sans candidate.
    let run = ['\u{F0020}', '\u{F0021}'];
    let sans_run = db.fallback_for_diagram(&run, 0, false).unwrap();
    assert_eq!(sans_run.family, "Sys Gothic 11");

    // 3. When no matching candidate covers the run, retain the mismatched loaded face.
    let uncataloged_run = ['\u{F0020}'];
    let retained = db.fallback_for_diagram(&uncataloged_run, sans.id(), false).unwrap();
    assert_eq!(retained.family, "Load Mincho 1", "retains loaded face when no matching candidate covers the run");

    db.remove_document_fonts(&["Load Mincho 1"]);
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn diagram_fallback_caches_a_mismatched_loaded_face_after_system_search() {
    let dir = font_dir("diag-fallback-cache");
    let regular = "SourceSans3-Regular.ttf";
    std::fs::write(dir.join("CacheGothic.ttf"), mapping(regular, "Cache Gothic1", 0xF_0030, 0xF_0031)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    db.add_document_fonts(vec![(mapping(regular, "Loaded Gothic", 0xF_0030, 0xF_0031), "Loaded Gothic".to_string())]);
    let primary = db.face("Source Serif 4", "Regular");
    let run = ['\u{F0030}', '\u{F0031}'];

    let first = db.fallback_for_diagram(&run, primary.id(), true).unwrap();
    assert_eq!(first.family, "Loaded Gothic", "retain the loaded mismatched face when no serif face covers the run");
    let reads = db.coverage.lock().unwrap().reads;
    assert!(reads > 0, "the initial search reaches the system-font coverage index");
    assert_eq!(db.diagram_searches.load(std::sync::atomic::Ordering::Relaxed), 1);

    assert_eq!(db.fallback_for_diagram(&run, primary.id(), true).unwrap().id(), first.id());
    assert_eq!(db.diagram_searches.load(std::sync::atomic::Ordering::Relaxed), 1, "the redraw reuses the diagram fallback");
    assert_eq!(db.coverage.lock().unwrap().reads, reads);

    db.install_font("UserMincho.ttf", &mapping(regular, "User Mincho 1", 0xF_0030, 0xF_0031)).unwrap();
    assert_eq!(db.fallback_for_diagram(&run, primary.id(), true).unwrap().family, "User Mincho 1");
    assert_eq!(db.diagram_searches.load(std::sync::atomic::Ordering::Relaxed), 2, "adding a user font invalidates the cached result");

    let face_count = db.read_faces().len();
    db.remove_user_font("User Mincho 1").unwrap();
    db.install_font("UserMincho.ttf", &mapping(regular, "User Mincho 2", 0xF_0030, 0xF_0031)).unwrap();
    assert_eq!(db.read_faces().len(), face_count);
    assert_eq!(db.fallback_for_diagram(&run, primary.id(), true).unwrap().family, "User Mincho 2");
    assert_eq!(db.diagram_searches.load(std::sync::atomic::Ordering::Relaxed), 3, "generation invalidates the cache when face count stays unchanged");

    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn diagram_fallback_skips_stale_cache_publish_when_add_font_arrives_between_selection_and_publication() {
    let dir = font_dir("diag-concurrent-add-font");
    let regular = "SourceSans3-Regular.ttf";
    let italic = "SourceSans3-It.ttf";
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    let primary = db.face("Source Sans 3", "Regular");
    assert!(!primary.is_serif());

    // 1. A matching sans face arrives via `add_font` (no generation bump) after `search_diagram`
    //    selects the loaded mismatched serif face and before `search_diagram` returns its count.
    assert!(db.add_font(mapping(regular, "Load Mincho A", 0xF_0040, 0xF_0041)) > 0);
    let arriving_a = mapping(regular, "New Gothic AA", 0xF_0040, 0xF_0041);
    *db.diagram_search_hook.lock().unwrap() = Some(Box::new(move |db| {
        assert!(db.add_font(arriving_a) > 0);
    }));
    let gen_before = db.generation();
    let run_a = ['\u{F0040}', '\u{F0041}'];
    let first_a = db.fallback_for_diagram(&run_a, primary.id(), false).unwrap();
    assert_eq!(first_a.family, "Load Mincho A");
    assert_eq!(db.generation(), gen_before, "add_font does not change generation");
    assert_ne!(
        db.diagram_fallbacks.read().unwrap().faces,
        db.read_faces().len(),
        "stale selection from before add_font must not be cached under the newer face count"
    );
    let second_a = db.fallback_for_diagram(&run_a, primary.id(), false).unwrap();
    assert_eq!(second_a.family, "New Gothic AA", "subsequent lookup sees the newly added matching face");
    assert_eq!(db.diagram_fallbacks.read().unwrap().faces, db.read_faces().len());
    let searches_after_a = db.diagram_searches.load(std::sync::atomic::Ordering::Relaxed);
    assert_eq!(db.fallback_for_diagram(&run_a, primary.id(), false).unwrap().id(), second_a.id());
    assert_eq!(db.diagram_searches.load(std::sync::atomic::Ordering::Relaxed), searches_after_a);

    // 2. Fast-path match (no system search): an upright sans face arrives via `add_font` after
    //    `loaded_diagram_covering` picks an italic sans face and before `search_diagram` returns.
    assert!(db.add_font(mapping(italic, "Load Gothic C", 0xF_0060, 0xF_0061)) > 0);
    let arriving_c = mapping(regular, "New Gothic CC", 0xF_0060, 0xF_0061);
    *db.diagram_search_hook.lock().unwrap() = Some(Box::new(move |db| {
        assert!(db.add_font(arriving_c) > 0);
    }));
    let run_c = ['\u{F0060}', '\u{F0061}'];
    let first_c = db.fallback_for_diagram(&run_c, primary.id(), false).unwrap();
    assert_eq!(first_c.family, "Load Gothic C");
    assert_eq!(db.generation(), gen_before);
    assert_ne!(db.diagram_fallbacks.read().unwrap().faces, db.read_faces().len());
    let second_c = db.fallback_for_diagram(&run_c, primary.id(), false).unwrap();
    assert_eq!(second_c.family, "New Gothic CC", "fast-path selection also avoids caching under a newer face count");

    // 3. A matching sans face arrives via `add_font` after `search_diagram` returns and before
    //    `diagram_fallbacks.write()` publishes the entry.
    assert!(db.add_font(mapping(regular, "Load Mincho B", 0xF_0050, 0xF_0051)) > 0);
    let arriving_b = mapping(regular, "New Gothic BB", 0xF_0050, 0xF_0051);
    *db.diagram_publish_hook.lock().unwrap() = Some(Box::new(move |db| {
        assert!(db.add_font(arriving_b) > 0);
    }));
    let run_b = ['\u{F0050}', '\u{F0051}'];
    let first_b = db.fallback_for_diagram(&run_b, primary.id(), false).unwrap();
    assert_eq!(first_b.family, "Load Mincho B");
    assert_eq!(db.generation(), gen_before);
    assert_ne!(db.diagram_fallbacks.read().unwrap().faces, db.read_faces().len());
    let second_b = db.fallback_for_diagram(&run_b, primary.id(), false).unwrap();
    assert_eq!(second_b.family, "New Gothic BB");

    let _ = std::fs::remove_dir_all(dir);
}

/// A bundled font with a synthetic format-0 `name` table holding `(platform, encoding, language,
/// name_id, value)` records. Platform 1 encodes ASCII/MacRoman bytes; platform 3 encodes UTF-16BE.
fn with_name_records(file: &str, records: &[(u16, u16, u16, u16, &str)]) -> Vec<u8> {
    let data = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts").join(file)).unwrap();
    let font = skrifa::FontRef::new(&data).unwrap();
    let mut encoded: Vec<(u16, u16, u16, u16, Vec<u8>)> = records
        .iter()
        .map(|&(pid, eid, lid, id, text)| {
            let bytes = if pid == 1 { text.as_bytes().to_vec() } else { text.encode_utf16().flat_map(u16::to_be_bytes).collect() };
            (pid, eid, lid, id, bytes)
        })
        .collect();
    encoded.sort_by_key(|&(pid, eid, lid, id, _)| (pid, eid, lid, id));
    let mut name = Vec::new();
    for v in [0u16, encoded.len() as u16, (6 + 12 * encoded.len()) as u16] {
        name.extend_from_slice(&v.to_be_bytes());
    }
    let mut offset = 0u16;
    for &(pid, eid, lid, id, ref bytes) in &encoded {
        for v in [pid, eid, lid, id, bytes.len() as u16, offset] {
            name.extend_from_slice(&v.to_be_bytes());
        }
        offset += bytes.len() as u16;
    }
    for (_, _, _, _, bytes) in &encoded {
        name.extend_from_slice(bytes);
    }
    let mut tables: Vec<([u8; 4], Vec<u8>)> = font
        .table_directory()
        .table_records()
        .iter()
        .filter(|r| r.tag() != skrifa::Tag::new(b"name"))
        .map(|r| (r.tag().to_be_bytes(), font.table_data(r.tag()).unwrap().as_bytes().to_vec()))
        .collect();
    tables.push((*b"name", name));
    tables.sort_by_key(|t| t.0);
    mini_font(&tables)
}

fn synthetic_thai_fork_face(file: &str, style: &str) -> Vec<u8> {
    let mac_full = format!("TH TestPSK {style}");
    let win_full = if style == "Regular" { "THTestIT๙".to_string() } else { format!("THTestIT๙ {style}") };
    with_name_records(
        file,
        &[
            (1, 0, 0, 1, "TH TestPSK"),
            (1, 0, 0, 2, style),
            (1, 0, 0, 4, &mac_full),
            (1, 0, 0, 16, "TH TestPSK"),
            (1, 0, 0, 17, style),
            (3, 1, 0x0409, 1, "TH TestIT๙"),
            (3, 1, 0x0409, 2, style),
            (3, 1, 0x0409, 4, &win_full),
            (3, 1, 0x0409, 16, "TH TestPSK"),
            (3, 1, 0x0409, 17, style),
            (3, 1, 0x0804, 16, "测试PSK"),
        ],
    )
}

fn synthetic_thai_parent_face(file: &str, style: &str) -> Vec<u8> {
    let mac_full = format!("TH TestPSK {style}");
    let win_full = if style == "Regular" { "THTestPSK".to_string() } else { format!("THTestPSK {style}") };
    with_name_records(
        file,
        &[
            (1, 0, 0, 1, "TH TestPSK"),
            (1, 0, 0, 2, style),
            (1, 0, 0, 4, &mac_full),
            (1, 0, 0, 16, "TH TestPSK"),
            (1, 0, 0, 17, style),
            (3, 1, 0x0409, 1, "TH TestPSK"),
            (3, 1, 0x0409, 2, style),
            (3, 1, 0x0409, 4, &win_full),
            (3, 1, 0x0409, 16, "TH TestPSK"),
            (3, 1, 0x0409, 17, style),
        ],
    )
}

fn write_thai_family_pair(dir: &Path, psk_prefix: &str, it9_prefix: &str) {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let styles = [
        ("SourceSerif4-Regular.ttf", "Regular", "Reg"),
        ("SourceSerif4-Bold.ttf", "Bold", "Bold"),
        ("SourceSerif4-It.ttf", "Italic", "It"),
        ("SourceSerif4-BoldIt.ttf", "Bold Italic", "BoldIt"),
    ];
    for (file, style, tag) in styles {
        std::fs::write(dir.join(format!("{psk_prefix}-{tag}.ttf")), synthetic_thai_parent_face(file, style)).unwrap();
        std::fs::write(dir.join(format!("{it9_prefix}-{tag}.ttf")), synthetic_thai_fork_face(file, style)).unwrap();
    }
    let niramit = with_name_records(
        "SourceSerif4-Regular.ttf",
        &[
            (1, 0, 0, 1, "TH Niramit AS"),
            (1, 0, 0, 2, "Regular"),
            (1, 0, 0, 16, "TH Niramit AS"),
            (1, 0, 0, 17, "Regular"),
            (3, 1, 0x0409, 1, "TH NiramitIT๙ "),
            (3, 1, 0x0409, 2, "Regular"),
            (3, 1, 0x0409, 4, "TH NiramitIT๙"),
            (3, 1, 0x0409, 16, "TH Niramit AS"),
            (3, 1, 0x0409, 17, "Regular"),
        ],
    );
    std::fs::write(dir.join("03-Niramit.ttf"), niramit).unwrap();
}

#[test]
fn forked_thai_it9_family_coexists_with_parent_in_both_orders() {
    let expected_styles = ["Regular", "Bold", "Italic", "Bold Italic"];
    let cases = [("thai-psk-first", "01-PSK", "02-IT9"), ("thai-it9-first", "02-PSK", "01-IT9")];
    for (name, psk_prefix, it9_prefix) in cases {
        let dir = std::env::temp_dir().join(format!("dc-sysfonts-{}-{name}", std::process::id()));
        write_thai_family_pair(&dir, psk_prefix, it9_prefix);
        let db = FontDb::with_font_dirs(vec![dir.clone()]);
        let fams = db.families();
        assert!(has(&fams, "TH TestIT๙"), "{name}: IT๙ listed");
        assert!(has(&fams, "TH TestPSK"), "{name}: PSK listed");
        assert!(has(&fams, "TH NiramitIT๙"), "{name}: trimmed NiramitIT๙ listed");
        assert!(!has(&fams, "TH NiramitIT๙ "), "{name}: trailing space trimmed");
        assert!(db.has_family("TH TestIT๙") && db.has_family("TH TestPSK") && db.has_family("TH NiramitIT๙"));
        assert_eq!(db.styles("TH TestIT๙"), expected_styles);
        assert_eq!(db.styles("TH TestPSK"), expected_styles);
        assert_eq!(db.preview_face("TH TestIT๙").unwrap().family, "TH TestIT๙");
        assert_eq!(db.preview_face("TH TestPSK").unwrap().family, "TH TestPSK");
        assert_eq!(db.preview_face("TH NiramitIT๙").unwrap().family, "TH NiramitIT๙");
        let mut ids = std::collections::HashSet::new();
        for style in expected_styles {
            let it9 = db.face("TH TestIT๙", style);
            let psk = db.face("TH TestPSK", style);
            assert_eq!((it9.family.as_str(), it9.style.as_str()), ("TH TestIT๙", style), "{name}");
            assert_eq!((psk.family.as_str(), psk.style.as_str()), ("TH TestPSK", style), "{name}");
            assert!(ids.insert(it9.id()) && ids.insert(psk.id()), "{name}: distinct faces for {style}");
        }
        assert_eq!(db.face("TH NiramitIT๙", "Regular").family, "TH NiramitIT๙");
        let _ = std::fs::remove_dir_all(dir);
    }

    // When only TH TestIT๙ is installed, it must never stand in for TH TestPSK or inherit stale
    // id16 localized names.
    let only_dir = std::env::temp_dir().join(format!("dc-sysfonts-{}-thai-it9-only", std::process::id()));
    let _ = std::fs::remove_dir_all(&only_dir);
    std::fs::create_dir_all(&only_dir).unwrap();
    std::fs::write(only_dir.join("IT9-Reg.ttf"), synthetic_thai_fork_face("SourceSerif4-Regular.ttf", "Regular")).unwrap();
    let db = FontDb::with_font_dirs(vec![only_dir.clone()]);
    assert!(db.has_family("TH TestIT๙"));
    assert!(!db.has_family("TH TestPSK"), "IT๙ must never stand in for PSK");
    assert!(db.english_family("测试PSK").is_none(), "stale id16 localized name must not attach");
    assert!(db.localized_names("zh-hans").is_empty());
    let face = db.face("TH TestIT๙", "Regular");
    assert_eq!(face.family, "TH TestIT๙");
    assert!(face.local_names.is_empty());
    assert!(!db.has_family("TH TestPSK"));
    let _ = std::fs::remove_dir_all(only_dir);
}

#[test]
fn typographic_families_keep_legitimate_subfamilies_and_reject_stale_ribbi_forks() {
    let parse_one = |records: &[(u16, u16, u16, u16, &str)]| -> (String, String, String) {
        let bytes = with_name_records("SourceSans3-Regular.ttf", records);
        let found = font_faces(&skrifa::FontRef::new(&bytes).unwrap(), 0);
        assert_eq!(found.len(), 1);
        (found[0].family.clone(), found[0].style.clone(), found[0].legacy.clone())
    };

    // 1. Source Sans 3 Semibold (Win UTF-16 beats stale Mac record).
    assert_eq!(
        parse_one(&[
            (1, 0, 0, 1, "Source Sans 3 Mac"),
            (1, 0, 0, 2, "Regular"),
            (1, 0, 0, 16, "Source Sans 3 Mac"),
            (1, 0, 0, 17, "Semibold"),
            (3, 1, 0x0409, 1, "Source Sans 3 Semibold"),
            (3, 1, 0x0409, 2, "Regular"),
            (3, 1, 0x0409, 4, "Source Sans 3 Semibold"),
            (3, 1, 0x0409, 16, "Source Sans 3"),
            (3, 1, 0x0409, 17, "Semibold"),
        ]),
        ("Source Sans 3".into(), "Semibold".into(), "Source Sans 3 Semibold".into())
    );

    // 2. DejaVu Sans ExtraLight (id2 == id17 == "ExtraLight", non-RIBBI).
    assert_eq!(
        parse_one(&[
            (3, 1, 0x0409, 1, "DejaVu Sans Light"),
            (3, 1, 0x0409, 2, "ExtraLight"),
            (3, 1, 0x0409, 4, "DejaVu Sans ExtraLight"),
            (3, 1, 0x0409, 16, "DejaVu Sans"),
            (3, 1, 0x0409, 17, "ExtraLight"),
        ]),
        ("DejaVu Sans".into(), "ExtraLight".into(), "DejaVu Sans Light".into())
    );

    // 3. Noto Sans Georgian Bold (id2 == "Regular", id17 == "Bold").
    assert_eq!(
        parse_one(&[
            (3, 1, 0x0409, 1, "Noto Sans Georgian Bold"),
            (3, 1, 0x0409, 2, "Regular"),
            (3, 1, 0x0409, 4, "Noto Sans Georgian Bold"),
            (3, 1, 0x0409, 16, "Noto Sans Georgian"),
            (3, 1, 0x0409, 17, "Bold"),
        ]),
        ("Noto Sans Georgian".into(), "Bold".into(), "Noto Sans Georgian Bold".into())
    );

    // 4. Adobe Garamond Pro (abbreviated id1 confirmed by id4).
    assert_eq!(
        parse_one(&[
            (3, 1, 0x0409, 1, "AGaramondPro"),
            (3, 1, 0x0409, 2, "Regular"),
            (3, 1, 0x0409, 4, "Adobe Garamond Pro Regular"),
            (3, 1, 0x0409, 16, "Adobe Garamond Pro"),
            (3, 1, 0x0409, 17, "Regular"),
        ]),
        ("Adobe Garamond Pro".into(), "Regular".into(), "AGaramondPro".into())
    );

    // 5. 31-character truncated legacy family name.
    assert_eq!(
        parse_one(&[
            (3, 1, 0x0409, 1, "Very Long Typographic Family Na"),
            (3, 1, 0x0409, 2, "Regular"),
            (3, 1, 0x0409, 16, "Very Long Typographic Family Name Extended"),
            (3, 1, 0x0409, 17, "Regular"),
        ]),
        ("Very Long Typographic Family Name Extended".into(), "Regular".into(), "Very Long Typographic Family Na".into())
    );

    // 6. Stale RIBBI fork where id1 starts with id16 ("TH SarabunIT๙" with id16 = "TH Sarabun").
    assert_eq!(
        parse_one(&[
            (3, 1, 0x0409, 1, "TH SarabunIT๙"),
            (3, 1, 0x0409, 2, "Regular"),
            (3, 1, 0x0409, 4, "TH SarabunIT๙"),
            (3, 1, 0x0409, 16, "TH Sarabun"),
            (3, 1, 0x0409, 17, "Regular"),
        ]),
        ("TH SarabunIT๙".into(), "Regular".into(), "TH SarabunIT๙".into())
    );

    // 7. Windows English priority: UCS-4 en-US > BMP en-US > other Win English > Mac, ignoring blank records.
    assert_eq!(
        parse_one(&[
            (1, 0, 0, 1, "Mac Name"),
            (3, 1, 0x0809, 1, "Win UK"),
            (3, 1, 0x0409, 1, "  Win BMP US  "),
            (3, 10, 0x0409, 1, "   "),
            (3, 1, 0x0409, 2, "Regular"),
        ]),
        ("Win BMP US".into(), "Regular".into(), "Win BMP US".into())
    );

    // 8. OpenType format-1 language-tag IDs (>= 0x8000, e.g. 0x8009) must not be treated as Windows English.
    assert_eq!(
        parse_one(&[(1, 0, 0, 1, "EnglishMac"), (1, 0, 0, 2, "Regular"), (3, 1, 0x8009, 1, "NonEnglishTag"), (3, 1, 0x8009, 2, "Regular"),]),
        ("EnglishMac".into(), "Regular".into(), "EnglishMac".into())
    );

    // 9. Shorter-named fork ("TH Sarabun" forked from stale "TH SarabunPSK") must not collapse back.
    assert_eq!(
        parse_one(&[
            (3, 1, 0x0409, 1, "TH Sarabun"),
            (3, 1, 0x0409, 2, "Regular"),
            (3, 1, 0x0409, 4, "TH Sarabun"),
            (3, 1, 0x0409, 16, "TH SarabunPSK"),
            (3, 1, 0x0409, 17, "Regular"),
        ]),
        ("TH Sarabun".into(), "Regular".into(), "TH Sarabun".into())
    );

    // 10. Space-stripped id17 ("BoldItalic" vs "Bold Italic") on a prefix-overlapping RIBBI fork.
    assert_eq!(
        parse_one(&[
            (3, 1, 0x0409, 1, "TH SarabunIT๙"),
            (3, 1, 0x0409, 2, "Bold Italic"),
            (3, 1, 0x0409, 4, "THSarabunIT๙-BoldItalic"),
            (3, 1, 0x0409, 16, "TH Sarabun"),
            (3, 1, 0x0409, 17, "BoldItalic"),
        ]),
        ("TH SarabunIT๙".into(), "Bold Italic".into(), "TH SarabunIT๙".into())
    );

    // 11. Multi-char Unicode case folding ('İ' -> "i\u{0307}") in prefix matching stays safe.
    assert_eq!(
        parse_one(&[(3, 1, 0x0409, 1, "İ Bold"), (3, 1, 0x0409, 2, "Regular"), (3, 1, 0x0409, 16, "İ"), (3, 1, 0x0409, 17, "Regular"),]),
        ("İ".into(), "Regular".into(), "İ Bold".into())
    );

    // 12. Variable font with a non-RIBBI default instance and omitted id17 keeps id16 across all instances.
    let var_non_ribbi = {
        let mut records: Vec<(u16, u16, &str)> = vec![
            (0x0409, 1, "MyVar Light"),
            (0x0409, 2, "Regular"),
            (0x0409, 4, "MyVar Light"),
            (0x0409, 16, "MyVar"),
            (0x0409, 256, "Light"),
            (0x0409, 257, "Regular"),
            (0x0409, 258, "Bold"),
        ];
        records.sort_by_key(|&(l, id, _)| (l, id));
        let mut name = vec![0, 0];
        name.extend_from_slice(&(records.len() as u16).to_be_bytes());
        name.extend_from_slice(&(6 + 12 * records.len() as u16).to_be_bytes());
        let mut strings = Vec::new();
        for &(lang, id, text) in &records {
            let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
            for v in [3u16, 1, lang, id, utf16.len() as u16, strings.len() as u16] {
                name.extend_from_slice(&v.to_be_bytes());
            }
            strings.extend(utf16);
        }
        name.extend(strings);
        let mut fvar = Vec::new();
        for v in [1u16, 0, 16, 2, 1, 20, 3, 8] {
            fvar.extend_from_slice(&v.to_be_bytes());
        }
        fvar.extend_from_slice(b"wght");
        for v in [100u32 << 16, 300 << 16, 900 << 16] {
            fvar.extend_from_slice(&v.to_be_bytes());
        }
        fvar.extend_from_slice(&[0, 0, 0, 2]);
        for (i, w) in [(0u16, 300u32), (1, 400), (2, 700)] {
            fvar.extend_from_slice(&(256 + i).to_be_bytes());
            fvar.extend_from_slice(&[0, 0]);
            fvar.extend_from_slice(&(w << 16).to_be_bytes());
        }
        mini_font(&[(*b"fvar", fvar), (*b"name", name)])
    };
    let var_faces = font_faces(&skrifa::FontRef::new(&var_non_ribbi).unwrap(), 0);
    assert_eq!(var_faces.len(), 3);
    assert!(var_faces.iter().all(|f| f.family == "MyVar"), "{:?}", var_faces.iter().map(|f| (&f.family, &f.style)).collect::<Vec<_>>());

    // 14. Abbreviated legacy name without id4 where id17 differs from id2 keeps id16/id17.
    assert_eq!(
        parse_one(&[
            (3, 1, 0x0409, 1, "NHaasGroteskTXPro-55Rg"),
            (3, 1, 0x0409, 2, "Regular"),
            (3, 1, 0x0409, 16, "Neue Haas Grotesk Text Pro"),
            (3, 1, 0x0409, 17, "55 Roman"),
        ]),
        ("Neue Haas Grotesk Text Pro".into(), "55 Roman".into(), "NHaasGroteskTXPro-55Rg".into())
    );

    // 15. Forked Light weight where id4 confirms id1 rejects stale ancestor id16.
    assert_eq!(
        parse_one(&[
            (3, 1, 0x0409, 1, "TH SarabunIT๙ Light"),
            (3, 1, 0x0409, 2, "Regular"),
            (3, 1, 0x0409, 4, "TH SarabunIT๙ Light"),
            (3, 1, 0x0409, 16, "TH SarabunPSK"),
            (3, 1, 0x0409, 17, "Light"),
        ]),
        ("TH SarabunIT๙ Light".into(), "Regular".into(), "TH SarabunIT๙ Light".into())
    );

    // 16. Space-free RIBBI suffix ("Foo BoldItalic") keeps typographic family "Foo".
    assert_eq!(
        parse_one(&[
            (3, 1, 0x0409, 1, "Foo BoldItalic"),
            (3, 1, 0x0409, 2, "Bold Italic"),
            (3, 1, 0x0409, 4, "Foo Bold Italic"),
            (3, 1, 0x0409, 16, "Foo"),
            (3, 1, 0x0409, 17, "Bold Italic"),
        ]),
        ("Foo".into(), "Bold Italic".into(), "Foo BoldItalic".into())
    );
}

#[test]
fn stale_postscript_and_mac_local_names_do_not_hijack_parent() {
    // A forked font carrying a stale PostScript name (`id6 == id16`) must not hijack lookups for
    // the parent family either before or after loading.
    let stale_ps_dir = std::env::temp_dir().join(format!("dc-sysfonts-{}-stale-ps", std::process::id()));
    let _ = std::fs::remove_dir_all(&stale_ps_dir);
    std::fs::create_dir_all(&stale_ps_dir).unwrap();
    std::fs::write(
        stale_ps_dir.join("GarudaIT9.ttf"),
        with_name_records(
            "SourceSans3-Regular.ttf",
            &[
                (3, 1, 0x0409, 1, "GarudaIT๙"),
                (3, 1, 0x0409, 2, "Regular"),
                (3, 1, 0x0409, 4, "GarudaIT๙"),
                (3, 1, 0x0409, 6, "Garuda"),
                (3, 1, 0x0409, 16, "Garuda"),
                (3, 1, 0x0409, 17, "Regular"),
            ],
        ),
    )
    .unwrap();
    let db = FontDb::with_font_dirs(vec![stale_ps_dir.clone()]);
    assert!(db.has_family("GarudaIT๙"));
    assert!(!db.has_family("Garuda"), "stale id6 must not match parent before load");
    assert_eq!(db.face("GarudaIT๙", "Regular").family, "GarudaIT๙");
    assert!(!db.is_loaded("Garuda"), "stale id6 must not match parent after load");
    assert!(!db.has_family("Garuda"));
    let _ = std::fs::remove_dir_all(stale_ps_dir);

    // An ASCII-transliterated PostScript name on a prefix-overlapping Thai fork is preserved,
    // while stale non-English Mac Platform-1 id1 records do not leak into local_names when Windows
    // Unicode id1 records exist.
    let ps_local_dir = std::env::temp_dir().join(format!("dc-sysfonts-{}-ps-local", std::process::id()));
    let _ = std::fs::remove_dir_all(&ps_local_dir);
    std::fs::create_dir_all(&ps_local_dir).unwrap();
    std::fs::write(
        ps_local_dir.join("GarudaIT9.ttf"),
        with_name_records(
            "SourceSans3-Regular.ttf",
            &[
                (1, 0, 22, 1, "Garuda"),
                (3, 1, 0x0409, 1, "GarudaIT๙"),
                (3, 1, 0x0409, 2, "Regular"),
                (3, 1, 0x0409, 4, "GarudaIT๙"),
                (3, 1, 0x0409, 6, "GarudaIT9-Regular"),
                (3, 1, 0x0409, 16, "Garuda"),
                (3, 1, 0x0409, 17, "Regular"),
            ],
        ),
    )
    .unwrap();
    let db = FontDb::with_font_dirs(vec![ps_local_dir.clone()]);
    assert!(db.has_family("GarudaIT๙"));
    assert!(!db.has_family("Garuda"), "stale non-English Mac id1 must not alias parent when Windows id1 exists");
    let loaded = db.face("GarudaIT๙", "Regular");
    assert_eq!(loaded.family, "GarudaIT๙");
    assert_eq!(loaded.postscript.as_deref(), Some("GarudaIT9-Regular"));
    let _ = std::fs::remove_dir_all(ps_local_dir);
}

fn file_match_win_id1s(path: &Path, targets: &[&str], found: &mut [bool]) {
    use crate::fontdb::names::COLOR_BITMAP_TABLES;
    use crate::ui_fallback::OUTLINE_TABLES;
    use skrifa::raw::TableProvider;
    let is_font = path.extension().and_then(|e| e.to_str()).is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "ttf" | "otf" | "ttc" | "otc"));
    if !is_font {
        return;
    }
    let Some(mut reader) = crate::fontdb::names::TableReader::open(path) else { return };
    for face in 0..reader.faces.len() {
        if !OUTLINE_TABLES.iter().chain(&COLOR_BITMAP_TABLES).any(|t| reader.locate(face, t).is_some()) {
            continue;
        }
        let Some(at) = reader.locate(face, b"name") else { continue };
        let Some(name_bytes) = reader.read(at, 1 << 20) else { continue };
        let font_bytes = mini_font(&[(*b"name", name_bytes)]);
        let Ok(font) = skrifa::FontRef::new(&font_bytes) else { continue };
        let Ok(table) = font.name() else { continue };
        let data = table.string_data();
        for rec in table.name_record().iter().filter(|r| r.platform_id() == 3 && r.name_id() == StringId::FAMILY_NAME && r.language_id() == 0x0409) {
            let Ok(decoded) = rec.string(data) else { continue };
            let text: String = decoded.chars().collect();
            let trimmed = text.trim();
            for (slot, target) in found.iter_mut().zip(targets) {
                if !*slot && trimmed == *target {
                    *slot = true;
                }
            }
            if found.iter().all(|&ok| ok) {
                return;
            }
        }
    }
}

fn host_has_font_id1s<const N: usize>(targets: [&str; N]) -> [bool; N] {
    let mut found = [false; N];
    let mut visited: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();
    let mut stack: Vec<(PathBuf, usize)> = system_font_dirs().into_iter().map(|d| (d, 0)).collect();
    while let Some((dir, depth)) = stack.pop() {
        let canon = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
        if !visited.insert(canon) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < 8 {
                    stack.push((path, depth + 1));
                }
            } else {
                file_match_win_id1s(&path, &targets, &mut found);
                if found.iter().all(|&ok| ok) {
                    return found;
                }
            }
        }
    }
    found
}

#[test]
fn installed_th_sarabun_it9_resolves_and_shapes_thai_digits() {
    let [has_it9, has_psk] = host_has_font_id1s(["TH SarabunIT๙", "TH SarabunPSK"]);
    if !has_it9 {
        eprintln!("skipped: TH SarabunIT๙ is not installed on this host");
        return;
    }
    let db = FontDb::global();
    assert!(db.has_family("TH SarabunIT๙"), "TH SarabunIT๙ is installed on host but Wordcraft discovery missed it");
    let it9 = crate::word::resolve("TH SarabunIT๙", false, false);
    assert!(!it9.substituted, "TH SarabunIT๙ must resolve without substitution");
    assert_eq!(it9.face.family, "TH SarabunIT๙");

    let text = "ฟหกฟหกฟห23465456";
    let digit2_cluster = text.find('2').unwrap();
    let shaped = crate::shape(&it9.face, text, &[], |c| c);
    let shaped_2 = shaped.iter().find(|g| g.cluster == digit2_cluster).expect("shaped glyph for ASCII '2'");
    let thai_2_gid = it9.face.glyph_for('๒');
    assert_ne!(shaped_2.gid, 0);
    assert_ne!(thai_2_gid, 0);
    let outline_ascii_2 = db.outline(&it9.face, shaped_2.gid);
    let outline_thai_2 = db.outline(&it9.face, thai_2_gid);
    assert!(!outline_ascii_2.elements().is_empty());
    assert_eq!(outline_ascii_2.elements(), outline_thai_2.elements(), "TH SarabunIT๙ must draw ASCII '2' with Thai '๒' outline");

    if has_psk {
        assert!(db.has_family("TH SarabunPSK"), "TH SarabunPSK is installed on host but Wordcraft discovery missed it");
        let psk = crate::word::resolve("TH SarabunPSK", false, false);
        assert!(!psk.substituted, "TH SarabunPSK must resolve without substitution");
        assert_eq!(psk.face.family, "TH SarabunPSK");
        assert_ne!(psk.face.id(), it9.face.id());
        let psk_shaped = crate::shape(&psk.face, text, &[], |c| c);
        let psk_2 = psk_shaped.iter().find(|g| g.cluster == digit2_cluster).expect("shaped glyph for ASCII '2'");
        let psk_thai_2_gid = psk.face.glyph_for('๒');
        assert_ne!(psk_2.gid, 0);
        assert_ne!(psk_thai_2_gid, 0);
        let psk_outline_ascii_2 = db.outline(&psk.face, psk_2.gid);
        let psk_outline_thai_2 = db.outline(&psk.face, psk_thai_2_gid);
        assert!(!psk_outline_ascii_2.elements().is_empty());
        assert!(!psk_outline_thai_2.elements().is_empty());
        assert_ne!(psk_outline_ascii_2.elements(), psk_outline_thai_2.elements(), "TH SarabunPSK must keep distinct ASCII '2' and Thai '๒' outlines");
    }
}

fn synthetic_var_font_no_id17_with_id2(id1: &str, id2: &str, id16: &str, instances: (&str, &str)) -> Vec<u8> {
    let mut records: Vec<(u16, u16, &str)> =
        vec![(0x0409, 1, id1), (0x0409, 2, id2), (0x0409, 4, id1), (0x0409, 16, id16), (0x0409, 256, instances.0), (0x0409, 257, instances.1)];
    records.sort_by_key(|&(l, id, _)| (l, id));
    let mut name = vec![0, 0];
    name.extend_from_slice(&(records.len() as u16).to_be_bytes());
    name.extend_from_slice(&(6 + 12 * records.len() as u16).to_be_bytes());
    let mut strings = Vec::new();
    for &(lang, id, text) in &records {
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for v in [3u16, 1, lang, id, utf16.len() as u16, strings.len() as u16] {
            name.extend_from_slice(&v.to_be_bytes());
        }
        strings.extend(utf16);
    }
    name.extend(strings);
    let mut fvar = Vec::new();
    for v in [1u16, 0, 16, 2, 1, 20, 2, 8] {
        fvar.extend_from_slice(&v.to_be_bytes());
    }
    fvar.extend_from_slice(b"wght");
    for v in [100u32 << 16, 300 << 16, 900 << 16] {
        fvar.extend_from_slice(&v.to_be_bytes());
    }
    fvar.extend_from_slice(&[0, 0, 0, 2]);
    for (i, w) in [(0u16, 300u32), (1, 400)] {
        fvar.extend_from_slice(&(256 + i).to_be_bytes());
        fvar.extend_from_slice(&[0, 0]);
        fvar.extend_from_slice(&(w << 16).to_be_bytes());
    }
    mini_font(&[(*b"fvar", fvar), (*b"name", name)])
}

fn synthetic_var_font_no_id17(id1: &str, id16: &str) -> Vec<u8> {
    synthetic_var_font_no_id17_with_id2(id1, "Regular", id16, ("Light", "Regular"))
}

#[test]
fn typographic_family_edge_cases_and_mac_localization() {
    let parse_one = |records: &[(u16, u16, u16, u16, &str)]| {
        let bytes = with_name_records("SourceSans3-Regular.ttf", records);
        let mut found = font_faces(&skrifa::FontRef::new(&bytes).unwrap(), 0);
        assert_eq!(found.len(), 1);
        found.remove(0)
    };

    // 1. Thai tone marks distinguish family names ("ก่า" != "กา").
    let thai_tone = parse_one(&[(3, 1, 0x0409, 1, "ก่า"), (3, 1, 0x0409, 2, "Regular"), (3, 1, 0x0409, 16, "กา"), (3, 1, 0x0409, 17, "Regular")]);
    assert_eq!((thai_tone.family.as_str(), thai_tone.style.as_str()), ("ก่า", "Regular"));

    // 2. Non-RIBBI prefix-overlapping fork keeps its own family ("TH SarabunIT๙ Light" vs stale "TH Sarabun").
    let non_ribbi_fork = parse_one(&[
        (3, 1, 0x0409, 1, "TH SarabunIT๙ Light"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 16, "TH Sarabun"),
        (3, 1, 0x0409, 17, "Light"),
    ]);
    assert_eq!((non_ribbi_fork.family.as_str(), non_ribbi_fork.style.as_str()), ("TH SarabunIT๙ Light", "Regular"));

    // 3. Variable font fork with omitted id17 and non-style suffix rejects stale id16.
    let var_fork = synthetic_var_font_no_id17("MyVarIT9 Light", "MyVar");
    let var_faces = font_faces(&skrifa::FontRef::new(&var_fork).unwrap(), 0);
    assert_eq!(var_faces.len(), 2);
    assert!(var_faces.iter().all(|f| f.family == "MyVarIT9 Light"));

    // 4. Reverse-prefix id1 outside the 30..=31 GDI truncation window (33 chars, no id4) is rejected.
    let long_fork = parse_one(&[
        (3, 1, 0x0409, 1, "Acme Studio Professional Family X"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 16, "Acme Studio Professional Family XY"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(long_fork.family, "Acme Studio Professional Family X");

    // 5. Abbreviated legacy id1 with matching legacy id4 still keeps typographic id16/id17.
    let abbrev = parse_one(&[
        (3, 1, 0x0409, 1, "NHaasGroteskTXPro-55Rg"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "NHaasGroteskTXPro-55Rg Regular"),
        (3, 1, 0x0409, 16, "Neue Haas Grotesk Text Pro"),
        (3, 1, 0x0409, 17, "55 Roman"),
    ]);
    assert_eq!((abbrev.family.as_str(), abbrev.style.as_str()), ("Neue Haas Grotesk Text Pro", "55 Roman"));

    // 6. Missing id16 still preserves id17 subfamily ("Book").
    let no_id16 = parse_one(&[(3, 1, 0x0409, 1, "Example Sans"), (3, 1, 0x0409, 2, "Regular"), (3, 1, 0x0409, 17, "Book")]);
    assert_eq!((no_id16.family.as_str(), no_id16.style.as_str()), ("Example Sans", "Book"));

    // 7. Compact concatenated style suffix on stale PostScript alias is stripped; fork alias stays.
    let stale_compact_ps = parse_one(&[
        (3, 1, 0x0409, 1, "GarudaIT๙"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 6, "Garuda-DemiBoldOblique"),
        (3, 1, 0x0409, 16, "Garuda"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(stale_compact_ps.postscript, None);
    let kept_fork_ps = parse_one(&[
        (3, 1, 0x0409, 1, "GarudaIT๙"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 6, "GarudaIT9-Regular"),
        (3, 1, 0x0409, 16, "Garuda"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(kept_fork_ps.postscript.as_deref(), Some("GarudaIT9-Regular"));

    // 8. Mac-only French localization is preserved when Mac English agrees with Windows English,
    //    and rejected when Mac English disagrees.
    let dir = std::env::temp_dir().join(format!("dc-sysfonts-{}-mac-local-fr", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("Example.ttf"),
        with_name_records(
            "SourceSans3-Regular.ttf",
            &[(1, 0, 0, 1, "Example"), (1, 0, 1, 1, "Exemple"), (3, 1, 0x0409, 1, "Example"), (3, 1, 0x0409, 2, "Regular")],
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("GarudaIT9.ttf"),
        with_name_records(
            "SourceSans3-Regular.ttf",
            &[
                (1, 0, 0, 1, "Garuda"),
                (1, 0, 1, 1, "GarudaFR"),
                (1, 0, 22, 1, "Garuda"),
                (3, 1, 0x0409, 1, "GarudaIT๙"),
                (3, 1, 0x0409, 2, "Regular"),
                (3, 1, 0x0409, 16, "Garuda"),
                (3, 1, 0x0409, 17, "Regular"),
            ],
        ),
    )
    .unwrap();
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    assert!(db.has_family("Exemple"), "Mac-only French localization must be preserved when Mac English agrees");
    assert_eq!(db.english_family("Exemple").as_deref(), Some("Example"));
    assert!(!db.has_family("Garuda"), "stale Mac Thai/English must not alias parent");
    assert!(!db.has_family("GarudaFR"), "stale Mac French must be skipped when Mac English disagrees");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn abbreviation_guards_reject_shorter_or_hyphenated_forks_and_keep_omitted_id17_subfamily() {
    let parse_one = |records: &[(u16, u16, u16, u16, &str)]| {
        let bytes = with_name_records("SourceSans3-Regular.ttf", records);
        let font = skrifa::FontRef::from_index(&bytes, 0).unwrap();
        let faces = crate::fontdb::names::font_faces(&font, 0);
        assert_eq!(faces.len(), 1);
        faces.into_iter().next().unwrap()
    };

    // Shorter-named non-RIBBI fork ("TH Sarabun Light" from "TH SarabunPSK") stays separate.
    let short_light = parse_one(&[
        (3, 1, 0x0409, 1, "TH Sarabun Light"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "TH Sarabun Light"),
        (3, 1, 0x0409, 16, "TH SarabunPSK"),
        (3, 1, 0x0409, 17, "Light"),
    ]);
    assert_eq!(short_light.family, "TH Sarabun Light");

    // Hyphenated fork tag ("TH Sarabun-IT๙") must not bypass abbreviation checks.
    let hyphen_fork = parse_one(&[
        (3, 1, 0x0409, 1, "TH Sarabun-IT๙"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "TH Sarabun-IT๙ Light"),
        (3, 1, 0x0409, 16, "TH SarabunPSK"),
        (3, 1, 0x0409, 17, "Light"),
    ]);
    assert_eq!(hyphen_fork.family, "TH Sarabun-IT๙");

    // Omitted id17 when id2 carries the non-RIBBI subfamily keeps typographic family.
    let omitted_id17 = parse_one(&[
        (3, 1, 0x0409, 1, "Test Gothic W3"),
        (3, 1, 0x0409, 2, "W3"),
        (3, 1, 0x0409, 4, "Test Gothic W3"),
        (3, 1, 0x0409, 16, "Test Gothic"),
    ]);
    assert_eq!((omitted_id17.family.as_str(), omitted_id17.style.as_str()), ("Test Gothic", "W3"));

    // `SemiLight` is recognized as a style atom for stale PostScript aliases.
    let stale_semilight = parse_one(&[
        (3, 1, 0x0409, 1, "GarudaIT๙"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 6, "Garuda-SemiLight"),
        (3, 1, 0x0409, 16, "Garuda"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(stale_semilight.postscript, None);
}

#[test]
fn canonical_nfc_family_matching_and_mac_local_targets() {
    let parse_one = |records: &[(u16, u16, u16, u16, &str)]| {
        let bytes = with_name_records("SourceSans3-Regular.ttf", records);
        let font = skrifa::FontRef::from_index(&bytes, 0).unwrap();
        let faces = crate::fontdb::names::font_faces(&font, 0);
        assert_eq!(faces.len(), 1);
        faces.into_iter().next().unwrap()
    };

    // Canonical NFC equivalence: NFD id1 matches NFC id16, and NFD prefix matches NFC id16.
    let nfc_exact = parse_one(&[
        (3, 1, 0x0409, 1, "Cafe\u{0301} Sans"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 16, "Café Sans"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!((nfc_exact.family.as_str(), nfc_exact.style.as_str()), ("Café Sans", "Regular"));

    let nfc_prefix = parse_one(&[
        (3, 1, 0x0409, 1, "Cafe\u{0301} Sans Light"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 16, "Café Sans"),
        (3, 1, 0x0409, 17, "Light"),
    ]);
    assert_eq!((nfc_prefix.family.as_str(), nfc_prefix.style.as_str()), ("Café Sans", "Light"));

    // Distinct Thai tone marks still stay separate under NFC.
    let thai_tone = parse_one(&[(3, 1, 0x0409, 1, "ก่า"), (3, 1, 0x0409, 2, "Regular"), (3, 1, 0x0409, 16, "กา"), (3, 1, 0x0409, 17, "Regular")]);
    assert_eq!(thai_tone.family, "ก่า");

    // Mac localizations on distinct id16 and id1 targets both survive.
    let mac_both = parse_one(&[
        (1, 0, 0, 1, "Example Sans Light"),
        (1, 0, 1, 1, "Exemple Sans Leger"),
        (1, 0, 0, 16, "Example Sans"),
        (1, 0, 1, 16, "Exemple Sans"),
        (3, 1, 0x0409, 1, "Example Sans Light"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 16, "Example Sans"),
        (3, 1, 0x0409, 17, "Light"),
    ]);
    assert_eq!(mac_both.family, "Example Sans");
    assert!(mac_both.local.iter().any(|n| n.lang == "fr" && n.name == "Exemple Sans" && n.english == "Example Sans"));
    assert!(mac_both.local.iter().any(|n| n.lang == "fr" && n.name == "Exemple Sans Leger" && n.english == "Example Sans Light"));

    // Unicode French on id16 overrides Mac French on id16, while Mac French on id1 still survives.
    let unicode_beats_mac = parse_one(&[
        (1, 0, 0, 1, "Example Sans Light"),
        (1, 0, 1, 1, "Exemple Sans Leger"),
        (1, 0, 0, 16, "Example Sans"),
        (1, 0, 1, 16, "Exemple Sans Mac"),
        (3, 1, 0x0409, 1, "Example Sans Light"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 16, "Example Sans"),
        (3, 1, 0x0409, 17, "Light"),
        (3, 1, 0x040C, 16, "Exemple Sans Win"),
    ]);
    assert!(unicode_beats_mac.local.iter().any(|n| n.name == "Exemple Sans Win" && n.english == "Example Sans"));
    assert!(!unicode_beats_mac.local.iter().any(|n| n.name == "Exemple Sans Mac"));
    assert!(unicode_beats_mac.local.iter().any(|n| n.lang == "fr" && n.name == "Exemple Sans Leger" && n.english == "Example Sans Light"));
}

#[test]
fn round2_typographic_guards_and_fork_postscript_aliases() {
    let parse_with_loaded = |records: &[(u16, u16, u16, u16, &str)]| {
        let bytes = with_name_records("SourceSans3-Regular.ttf", records);
        let font = skrifa::FontRef::from_index(&bytes, 0).unwrap();
        let faces = crate::fontdb::names::font_faces(&font, 0);
        assert_eq!(faces.len(), 1);
        let found = faces.into_iter().next().unwrap();
        let loaded = crate::fontdb::names::make_face(
            crate::fontdb::face::FontBytes::Owned(Arc::new(bytes)),
            0,
            found.family.clone(),
            found.style.clone(),
            found.legacy.clone(),
            Vec::new(),
        )
        .unwrap();
        (found, loaded)
    };

    // Numeric hyphen tail with arbitrary trailing letters ("55Fork") is rejected, while "55Rg" stays accepted.
    let (digit_fork, _) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "NHaasGroteskTXPro-55Fork"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "NHaasGroteskTXPro-55Fork Regular"),
        (3, 1, 0x0409, 16, "Neue Haas Grotesk Text Pro"),
        (3, 1, 0x0409, 17, "55 Roman"),
    ]);
    assert_eq!((digit_fork.family.as_str(), digit_fork.style.as_str()), ("NHaasGroteskTXPro-55Fork", "Regular"));

    let (digit_valid, _) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "NHaasGroteskTXPro-55Rg"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "NHaasGroteskTXPro-55Rg Regular"),
        (3, 1, 0x0409, 16, "Neue Haas Grotesk Text Pro"),
        (3, 1, 0x0409, 17, "55 Roman"),
    ]);
    assert_eq!((digit_valid.family.as_str(), digit_valid.style.as_str()), ("Neue Haas Grotesk Text Pro", "55 Roman"));

    // Variable font omitting id17 accepts exact id2 match ("W3"), while fork suffix still rejects stale id16.
    let var_w3 = synthetic_var_font_no_id17_with_id2("Test Gothic W3", "W3", "Test Gothic", ("W3", "W6"));
    let var_w3_faces = font_faces(&skrifa::FontRef::new(&var_w3).unwrap(), 0);
    assert_eq!(var_w3_faces.len(), 2);
    assert!(var_w3_faces.iter().all(|f| f.family == "Test Gothic"));

    let var_fork = synthetic_var_font_no_id17("MyVarIT9 Light", "MyVar");
    let var_fork_faces = font_faces(&skrifa::FontRef::new(&var_fork).unwrap(), 0);
    assert_eq!(var_fork_faces.len(), 2);
    assert!(var_fork_faces.iter().all(|f| f.family == "MyVarIT9 Light"));

    // 31-unit GDI truncation respects contradicting id4, accepts supporting id4 and absent id4.
    let (gdi_contradicted, _) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "Acme Studio Professional Family"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "Acme Studio Professional Family Regular"),
        (3, 1, 0x0409, 16, "Acme Studio Professional Family Pro"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(gdi_contradicted.family, "Acme Studio Professional Family");

    let (gdi_supported, _) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "Acme Studio Professional Family"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "Acme Studio Professional Family Pro Regular"),
        (3, 1, 0x0409, 16, "Acme Studio Professional Family Pro"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(gdi_supported.family, "Acme Studio Professional Family Pro");

    let (gdi_no_id4, _) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "Acme Studio Professional Family"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 16, "Acme Studio Professional Family Pro"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(gdi_no_id4.family, "Acme Studio Professional Family Pro");

    // Missing id4 must not unconditionally accept mismatched id16/id17 ("TH Sarabun Light" vs "TH SarabunPSK").
    let (missing_id4_fork, _) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "TH Sarabun Light"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 16, "TH SarabunPSK"),
        (3, 1, 0x0409, 17, "Light"),
    ]);
    assert_eq!((missing_id4_fork.family.as_str(), missing_id4_fork.style.as_str()), ("TH Sarabun Light", "Regular"));

    // Resolved fork PostScript names survive in both `font_faces` and `make_face`, while stale parent ones drop.
    let (acme_kept, acme_kept_loaded) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "Acme-Light"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "Acme-Light"),
        (3, 1, 0x0409, 6, "Acme-Light"),
        (3, 1, 0x0409, 16, "Acme"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(acme_kept.family, "Acme-Light");
    assert_eq!(acme_kept.postscript.as_deref(), Some("Acme-Light"));
    assert_eq!(acme_kept_loaded.postscript.as_deref(), Some("Acme-Light"));

    let (acme_dropped, acme_dropped_loaded) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "Acme-Light"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "Acme-Light"),
        (3, 1, 0x0409, 6, "Acme-Regular"),
        (3, 1, 0x0409, 16, "Acme"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(acme_dropped.family, "Acme-Light");
    assert_eq!(acme_dropped.postscript, None);
    assert_eq!(acme_dropped_loaded.postscript, None);

    let (garuda_book, garuda_book_loaded) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "Garuda Book"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "Garuda Book Regular"),
        (3, 1, 0x0409, 6, "GarudaBook-Regular"),
        (3, 1, 0x0409, 16, "Garuda"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(garuda_book.family, "Garuda Book");
    assert_eq!(garuda_book.postscript.as_deref(), Some("GarudaBook-Regular"));
    assert_eq!(garuda_book_loaded.postscript.as_deref(), Some("GarudaBook-Regular"));
}

#[test]
fn stale_alias_synonyms_multirecord_fallback_and_thai_combining_vowels() {
    let parse_with_loaded = |records: &[(u16, u16, u16, u16, &str)]| {
        let bytes = with_name_records("SourceSans3-Regular.ttf", records);
        let font = skrifa::FontRef::from_index(&bytes, 0).unwrap();
        let faces = crate::fontdb::names::font_faces(&font, 0);
        assert_eq!(faces.len(), 1);
        let found = faces.into_iter().next().unwrap();
        let loaded = crate::fontdb::names::make_face(
            crate::fontdb::face::FontBytes::Owned(Arc::new(bytes)),
            0,
            found.family.clone(),
            found.style.clone(),
            found.legacy.clone(),
            Vec::new(),
        )
        .unwrap();
        (found, loaded)
    };

    // Canonical style synonyms: resolved fork keeps Oblique for Italic (and BoldOblique/Roman),
    // while stale parent Oblique is still dropped.
    let (book_oblique, book_oblique_loaded) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "Garuda Book"),
        (3, 1, 0x0409, 2, "Italic"),
        (3, 1, 0x0409, 4, "Garuda Book Oblique"),
        (3, 1, 0x0409, 6, "GarudaBook-Oblique"),
        (3, 1, 0x0409, 16, "Garuda"),
        (3, 1, 0x0409, 17, "Italic"),
    ]);
    assert_eq!(book_oblique.family, "Garuda Book");
    assert_eq!(book_oblique.postscript.as_deref(), Some("GarudaBook-Oblique"));
    assert_eq!(book_oblique_loaded.postscript.as_deref(), Some("GarudaBook-Oblique"));

    let (stale_oblique, stale_oblique_loaded) = parse_with_loaded(&[
        (3, 1, 0x0409, 1, "Garuda Book"),
        (3, 1, 0x0409, 2, "Italic"),
        (3, 1, 0x0409, 4, "Garuda Book Italic"),
        (3, 1, 0x0409, 6, "Garuda-Oblique"),
        (3, 1, 0x0409, 16, "Garuda"),
        (3, 1, 0x0409, 17, "Italic"),
    ]);
    assert_eq!(stale_oblique.family, "Garuda Book");
    assert_eq!(stale_oblique.postscript, None);
    assert_eq!(stale_oblique_loaded.postscript, None);

    // Multi-record stale fallback: stale Windows ID 6 falls back to non-stale Mac ID 6 in both paths.
    let (multirec, multirec_loaded) = parse_with_loaded(&[
        (1, 0, 0, 6, "GarudaIT9-Regular"),
        (3, 1, 0x0409, 1, "GarudaIT๙"),
        (3, 1, 0x0409, 2, "Regular"),
        (3, 1, 0x0409, 4, "GarudaIT๙"),
        (3, 1, 0x0409, 6, "Garuda-Regular"),
        (3, 1, 0x0409, 16, "Garuda"),
        (3, 1, 0x0409, 17, "Regular"),
    ]);
    assert_eq!(multirec.family, "GarudaIT๙");
    assert_eq!(multirec.postscript.as_deref(), Some("GarudaIT9-Regular"));
    assert_eq!(multirec_loaded.postscript.as_deref(), Some("GarudaIT9-Regular"));

    // Thai combining vowels distinguish distinct family names ("กิ" != "กี" != "ก").
    let (vowel_vs_base, _) =
        parse_with_loaded(&[(3, 1, 0x0409, 1, "กิ"), (3, 1, 0x0409, 2, "Regular"), (3, 1, 0x0409, 16, "ก"), (3, 1, 0x0409, 17, "Regular")]);
    assert_eq!(vowel_vs_base.family, "กิ");

    let (vowel_vs_vowel, _) =
        parse_with_loaded(&[(3, 1, 0x0409, 1, "กิ"), (3, 1, 0x0409, 2, "Regular"), (3, 1, 0x0409, 16, "กี"), (3, 1, 0x0409, 17, "Regular")]);
    assert_eq!(vowel_vs_vowel.family, "กิ");
}
