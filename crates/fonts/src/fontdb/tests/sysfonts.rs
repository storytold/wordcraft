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

/// A bundled Source Sans 3 file made a claimant of [`FAMILY`], as TH SarabunIT๙ is of TH
/// SarabunPSK: its typographic family (name ID 16) is [`FAMILY`] and its own family name (name
/// ID 1, also its full and PostScript names) is `legacy`. The `name` table is rewritten at the end of the file.
fn claimant_of_family(file: &str, legacy: &str) -> Vec<u8> {
    claimant_with(file, legacy, &[])
}

/// [`claimant_of_family`] with more names: (Windows language id, name ID, name).
fn claimant_with(file: &str, legacy: &str, extra: &[(u16, u16, &str)]) -> Vec<u8> {
    let mut data = renamed(file);
    let u16_at = |d: &[u8], at: usize| u16::from_be_bytes([d[at], d[at + 1]]);
    let u32_at = |d: &[u8], at: usize| u32::from_be_bytes(d[at..at + 4].try_into().unwrap());
    let tables = u16_at(&data, 4) as usize;
    let dir = (0..tables).map(|r| 12 + r * 16).find(|&at| &data[at..at + 4] == b"name").expect("a name table");
    let name = u32_at(&data, dir + 8) as usize;
    let (count, strings) = (u16_at(&data, name + 2) as usize, name + u16_at(&data, name + 4) as usize);
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    // (platform, encoding, language, name ID, string bytes), without typographic names.
    let mut records: Vec<(u16, u16, u16, u16, Vec<u8>)> = (0..count)
        .map(|i| {
            let at = name + 6 + i * 12;
            let field = |k: usize| u16_at(&data, at + 2 * k);
            let (len, off) = (field(4) as usize, field(5) as usize);
            (field(0), field(1), field(2), field(3), data[strings + off..strings + off + len].to_vec())
        })
        .filter(|r| r.3 != 16 && r.3 != 17)
        .collect();
    // Its own names throughout, as TH SarabunIT๙'s full name is "TH SarabunIT๙": only the
    // typographic family is FAMILY.
    for r in records.iter_mut().filter(|r| matches!(r.3, 1 | 4 | 6)) {
        let name = if r.3 == 6 { legacy.replace(' ', "") } else { legacy.to_string() };
        r.4 = if r.0 == 1 { name.into_bytes() } else { utf16(&name) };
    }
    records.push((3, 1, 0x409, 16, utf16(FAMILY)));
    records.extend(extra.iter().map(|(lang, id, name)| (3, 1, *lang, *id, utf16(name))));
    records.sort_by_key(|r| (r.0, r.1, r.2, r.3));
    let mut table = Vec::new();
    let mut store = Vec::new();
    table.extend_from_slice(&0u16.to_be_bytes());
    table.extend_from_slice(&(records.len() as u16).to_be_bytes());
    table.extend_from_slice(&((6 + 12 * records.len()) as u16).to_be_bytes());
    for (platform, encoding, language, id, bytes) in &records {
        for v in [*platform, *encoding, *language, *id, bytes.len() as u16, store.len() as u16] {
            table.extend_from_slice(&v.to_be_bytes());
        }
        store.extend_from_slice(bytes);
    }
    table.extend_from_slice(&store);
    while !data.len().is_multiple_of(4) {
        data.push(0);
    }
    let at = data.len() as u32;
    data.extend_from_slice(&table);
    data[dir + 8..dir + 12].copy_from_slice(&at.to_be_bytes());
    data[dir + 12..dir + 16].copy_from_slice(&(table.len() as u32).to_be_bytes());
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
fn an_installed_family_is_not_hidden_by_a_loaded_face_claiming_its_name() {
    // A user font whose typographic family (name ID 16) is the installed family's but whose own
    // name (name ID 1) is another's, as TH SarabunIT๙ is TH SarabunPSK's: loaded first, it
    // doesn't keep the installed family's own faces from loading and being chosen.
    let dir = font_dir("claimant");
    let db = FontDb::with_font_dirs(vec![dir]);
    let claimant =
        Arc::new(make_face(FontBytes::Static(BUNDLED[0]), 0, FAMILY.into(), "Regular".into(), "Sysfont Other".into(), Vec::new()).unwrap());
    db.faces.write().unwrap().push(claimant.clone());
    let f = db.face(FAMILY, "Regular");
    assert_ne!(f.id(), claimant.id());
    assert_eq!((f.family.as_str(), f.legacy_family.as_str()), (FAMILY, FAMILY));
    assert_eq!(db.face(FAMILY, "Bold").style, "Bold");
    // The claimant is still found by its own name.
    assert_eq!(db.face("Sysfont Other", "Regular").id(), claimant.id());
}

#[test]
fn the_preview_never_shows_a_face_claiming_the_family() {
    // The font list preview shows one of the family's own installed faces, never a face claiming
    // the family's name, which `face` doesn't draw the family in either.
    use crate::fontdb::names::CatalogEntry;
    let db = FontDb::with_font_dirs(vec![]);
    db.load_system_fonts();
    let entry = |style: &str, legacy: &str, path: &str| CatalogEntry {
        family: FAMILY.into(),
        style: style.into(),
        legacy: legacy.into(),
        full_name: None,
        postscript: None,
        local: Vec::new(),
        east_asian: false,
        path: path.into(),
    };
    let paths = |db: &FontDb| db.unshared_picks(FAMILY).into_iter().map(|p| p.0).collect::<Vec<PathBuf>>();
    db.catalog.write().unwrap().extend([
        entry("Regular", "Sysfont Other", "claimant.ttf"),
        entry("Bold", FAMILY, "own-bold.ttf"),
        entry("Regular", FAMILY, "own.ttf"),
    ]);
    assert_eq!(paths(&db), [PathBuf::from("own.ttf")]);
    // A family with no face of its own: nothing to preview.
    db.catalog.write().unwrap().retain(|c| c.legacy != FAMILY);
    assert!(paths(&db).is_empty());
    assert!(db.preview_face(FAMILY).is_none());
}

#[test]
fn with_only_a_face_claiming_it_installed_the_family_is_missing() {
    // Real files: the family's own faces and a claimant (typographic family FAMILY, own name
    // "Sysfont Othr3") are installed, as TH SarabunPSK and TH SarabunIT๙ are. Measured in Word
    // for Windows: a document naming the typographic family of a font installed alone gets a
    // substitute, as for any missing font; its own name finds it.
    let dir = font_dir("claimant-alone");
    std::fs::write(dir.join("Claimant.ttf"), claimant_of_family("SourceSans3-Regular.ttf", "Sysfont Othr3")).unwrap();
    assert_eq!(names(&dir.join("Claimant.ttf")), [(FAMILY.to_string(), "Regular".to_string(), "Sysfont Othr3".to_string())]);
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    assert_eq!(db.load_system_fonts(), 3);
    // The family's own files installed: they are used, listed and previewed.
    assert_eq!(db.preview_face(FAMILY).unwrap().legacy_family, FAMILY);
    assert!(has(&db.families(), FAMILY) && has(&db.families(), "Sysfont Othr3"));
    assert_eq!(db.face(FAMILY, "Regular").legacy_family, FAMILY);
    // Only the claimant installed: the family is missing, and the claimant is found by its name.
    for p in [dir.join("Sysfont-Regular.ttf"), dir.join("Sub/Sysfont-Bold.TTF")] {
        std::fs::remove_file(p).unwrap();
    }
    let db = FontDb::with_font_dirs(vec![dir]);
    assert_eq!(db.load_system_fonts(), 1);
    assert!(!db.has_family(FAMILY), "the family shows as missing");
    assert!(!has(&db.families(), FAMILY) && has(&db.families(), "Sysfont Othr3"), "{:?}", db.families());
    assert!(db.styles(FAMILY).is_empty());
    assert!(db.preview_face(FAMILY).is_none());
    assert_eq!(db.face(FAMILY, "Regular").family, FALLBACK_FAMILY);
    assert_eq!(db.face("Sysfont Othr3", "Regular").legacy_family, "Sysfont Othr3");
    // The claimant, loaded by its own name first, still isn't the family.
    assert_eq!(db.face(FAMILY, "Regular").family, FALLBACK_FAMILY);
}

#[test]
fn adding_the_familys_own_font_after_a_claimant_adds_it() {
    // As someone adding THSarabunIT9.ttf and then THSarabun.ttf (or the web build restoring them
    // in that order): the claimant's faces have the family's name and styles, but they are not the
    // family's own, so the second file is added and used.
    let db = FontDb::with_font_dirs(vec![]);
    db.install_font("Claimant.ttf", &claimant_of_family("SourceSans3-Regular.ttf", "Sysfont Othr3")).unwrap();
    assert_eq!(db.face(FAMILY, "Regular").family, FALLBACK_FAMILY);
    let r = db.install_font("Sysfont-Regular.ttf", &renamed("SourceSans3-Regular.ttf")).expect("the family's own file is added");
    assert_eq!(r.font.families(), vec![FAMILY.to_string()]);
    assert_eq!(db.face(FAMILY, "Regular").legacy_family, FAMILY);
    assert!(db.has_family(FAMILY));
    // The same file again is already there.
    assert!(matches!(db.install_font("Again.ttf", &renamed("SourceSans3-Regular.ttf")), Err(UserFontError::AlreadyAvailable(_))));
}

#[test]
fn a_family_tried_is_told_apart_from_one_differing_only_in_non_ascii_case() {
    // The catalog compares names by ASCII case only, so "Семья" and "семья" are two families:
    // trying to load one's installed files doesn't count as trying the other's.
    let db = FontDb::with_font_dirs(vec![]);
    db.load_system_fonts();
    db.load_cataloged("Семья");
    db.load_cataloged("семья");
    db.load_cataloged("СЕМЬЯ");
    assert_eq!(db.tried.lock().unwrap().1.len(), 3);
    db.load_cataloged("Sysfont SANS3");
    db.load_cataloged("sysfont sans3");
    assert_eq!(db.tried.lock().unwrap().1.len(), 4, "ASCII case is one family");
}

#[test]
fn an_unreadable_installed_family_is_tried_once_per_scan() {
    // The installed family's files can't be read when a lookup asks for it: the family is
    // missing, even with a face claiming its name loaded, and later lookups don't read the files
    // again until the font folders are scanned again.
    let dir = font_dir("unreadable");
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    assert_eq!(db.load_system_fonts(), 2);
    let (regular, bold) = (dir.join("Sysfont-Regular.ttf"), dir.join("Sub/Sysfont-Bold.TTF"));
    let away = |p: &Path| p.with_extension("away");
    for p in [&regular, &bold] {
        std::fs::rename(p, away(p)).unwrap();
    }
    let claimant =
        Arc::new(make_face(FontBytes::Static(BUNDLED[0]), 0, FAMILY.into(), "Regular".into(), "Sysfont Other".into(), Vec::new()).unwrap());
    db.faces.write().unwrap().push(claimant.clone());
    assert_eq!(db.face(FAMILY, "Regular").family, FALLBACK_FAMILY);
    for p in [&regular, &bold] {
        std::fs::rename(away(p), p).unwrap();
    }
    assert_eq!(db.face(FAMILY, "Regular").family, FALLBACK_FAMILY, "not read again in the same scan");
    assert_eq!(db.load_system_fonts(), 2);
    assert_eq!(db.face(FAMILY, "Regular").legacy_family, FAMILY, "tried again after a rescan");
}
#[test]
fn a_claimant_hides_the_installed_family_neither_by_localized_name_nor_in_the_preview() {
    let dir = font_dir("claimant-local");
    let claimant = || {
        let mut f = make_face(FontBytes::Static(BUNDLED[0]), 0, FAMILY.into(), "Regular".into(), "Sysfont Other".into(), Vec::new()).unwrap();
        f.local_names = vec![LocalName { lang: "th".into(), name: "ทดสอบ".into(), english: FAMILY.into() }];
        Arc::new(f)
    };
    // The family's localized name finds the installed family's own face, not the claimant.
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    let c = claimant();
    db.faces.write().unwrap().push(c.clone());
    let f = db.face("ทดสอบ", "Regular");
    assert_ne!(f.id(), c.id());
    assert_eq!(f.legacy_family, FAMILY);
    assert!(db.has_family("ทดสอบ"), "the family it names is installed");
    // The font list previews the face `face` would choose, without loading the family.
    let db = FontDb::with_font_dirs(vec![dir]);
    let c = claimant();
    db.faces.write().unwrap().push(c.clone());
    let p = db.preview_face(FAMILY).unwrap();
    assert_ne!(p.id(), c.id());
    assert_eq!(p.legacy_family, FAMILY);
    assert!(db.read_faces().iter().all(|f| f.id() == c.id() || f.family != FAMILY), "the preview loads nothing");
}

#[test]
fn a_localized_name_only_a_claimant_has_is_a_missing_family() {
    // The claimant's localized name stands for FAMILY, which no installed face owns: the name is
    // missing as FAMILY is, and gets the fallback.
    let mut f = make_face(FontBytes::Static(BUNDLED[0]), 0, FAMILY.into(), "Regular".into(), "Sysfont Other".into(), Vec::new()).unwrap();
    f.local_names = vec![LocalName { lang: "th".into(), name: "ทดสอบ".into(), english: FAMILY.into() }];
    let c = Arc::new(f);
    let db = FontDb::with_font_dirs(vec![]);
    db.set_system_fallback(false);
    db.faces.write().unwrap().push(c.clone());
    assert!(!db.has_family(FAMILY));
    assert!(!db.has_family("ทดสอบ"), "has_family agrees with face");
    assert_eq!(db.face("ทดสอบ", "Regular").family, FALLBACK_FAMILY);
    assert!(db.has_family("Sysfont Other"), "the claimant by its own name");
}

/// A cataloged face with these names.
fn cataloged(family: &str, legacy: &str, full_name: Option<&str>, local: &[(&str, &str)]) -> crate::fontdb::names::CatalogEntry {
    crate::fontdb::names::CatalogEntry {
        family: family.into(),
        style: "Regular".into(),
        legacy: legacy.into(),
        full_name: full_name.map(Into::into),
        postscript: full_name.map(|n| format!("{}-PS", n.replace(' ', ""))),
        local: local.iter().map(|(name, english)| LocalName { lang: "th".into(), name: (*name).into(), english: (*english).into() }).collect(),
        east_asian: false,
        path: "cataloged.ttf".into(),
    }
}

/// A loaded face with the names of `c`.
fn loaded(c: &crate::fontdb::names::CatalogEntry) -> Arc<FontFace> {
    let mut f = make_face(FontBytes::Static(BUNDLED[0]), 0, c.family.clone(), c.style.clone(), c.legacy.clone(), Vec::new()).unwrap();
    f.full_name = c.full_name.clone();
    f.postscript = c.postscript.clone();
    f.local_names = c.local.clone();
    Arc::new(f)
}

#[test]
fn the_family_set_holds_exactly_the_names_has_family_accepts() {
    // (what is installed, names available, names missing), each loaded and cataloged.
    let claimant = || cataloged(FAMILY, "Sysfont Other", Some("Sysfont Other Full"), &[("ทดสอบ", FAMILY), ("ของตัวเอง", "Sysfont Other")]);
    let cases = [
        // A claimant alone: neither FAMILY nor the localized name standing for it.
        (vec![claimant()], vec!["Sysfont Other", "Sysfont Other Full", "SysfontOtherFull-PS", "ของตัวเอง"], vec![FAMILY, "ทดสอบ"]),
        // With the family's own face, or a style named after it, both are there.
        (vec![claimant(), cataloged(FAMILY, FAMILY, None, &[])], vec![FAMILY, "ทดสอบ", "Sysfont Other"], vec![]),
        (vec![cataloged(FAMILY, "Sysfont Sans3 Light", None, &[("ทดสอบ", FAMILY)])], vec![FAMILY, "Sysfont Sans3 Light", "ทดสอบ"], vec![]),
        // One localized name for two families: it is the one that is there, in either order.
        (
            vec![claimant(), cataloged("Sysfont Third", "Sysfont Third", None, &[("ทดสอบ", "Sysfont Third")])],
            vec!["Sysfont Third", "ทดสอบ"],
            vec![FAMILY],
        ),
        (vec![cataloged("Sysfont Third", "Sysfont Third", None, &[("ทดสอบ", "Sysfont Third")]), claimant()], vec!["ทดสอบ"], vec![FAMILY]),
        // A localized name standing for a name that is itself only localized is missing.
        (vec![cataloged("Sysfont Third", "Sysfont Third", None, &[("ก", "Sysfont Third"), ("ข", "ก")])], vec!["ก"], vec!["ข"]),
        // A claimant whose full name is the family's is found by it, as any full name.
        (vec![cataloged(FAMILY, "Sysfont Other", Some(FAMILY), &[("ทดสอบ", FAMILY)])], vec![FAMILY, "ทดสอบ"], vec![]),
    ];
    for (i, (entries, available, missing)) in cases.iter().enumerate() {
        // How many of them are loaded, the rest being cataloged.
        for n in 0..=entries.len() {
            let db = FontDb::with_font_dirs(vec![]);
            db.set_system_fallback(false);
            db.load_system_fonts();
            let (load, catalog) = entries.split_at(n);
            db.faces.write().unwrap().extend(load.iter().map(loaded));
            db.catalog.write().unwrap().extend(catalog.iter().map(|c| {
                let local: Vec<(&str, &str)> = c.local.iter().map(|l| (l.name.as_str(), l.english.as_str())).collect();
                cataloged(&c.family, &c.legacy, c.full_name.as_deref(), &local)
            }));
            let set = db.family_set();
            for (names, there) in [(available, true), (missing, false), (&vec!["No Such Font"], false)] {
                for name in names {
                    assert_eq!(db.has_family(name), there, "has_family({name}), case {i}, {n} loaded");
                    assert_eq!(set.contains(&name.to_ascii_lowercase()), there, "family_set: {name}, case {i}, {n} loaded");
                    if n == entries.len() {
                        assert_eq!(db.face(name, "Regular").family != FALLBACK_FAMILY, there, "face({name}), case {i}");
                    }
                }
            }
            for name in set.iter() {
                assert!(db.has_family(name), "{name} is in the set only, case {i}, {n} loaded");
            }
            assert!(Arc::ptr_eq(&set, &db.family_set()), "built once");
        }
    }
}

#[test]
fn a_fallback_list_passes_over_a_family_only_a_claimant_names() {
    use crate::word::resolve_in;
    let claimant = cataloged(FAMILY, "Sysfont Other", None, &[("ทดสอบ", FAMILY)]);
    for load in [true, false] {
        let db = FontDb::with_font_dirs(vec![]);
        db.set_system_fallback(false);
        db.load_system_fonts();
        if load {
            db.faces.write().unwrap().push(loaded(&claimant));
        } else {
            db.catalog.write().unwrap().push(cataloged(FAMILY, "Sysfont Other", None, &[("ทดสอบ", FAMILY)]));
        }
        for missing in [FAMILY, "ทดสอบ"] {
            let r = resolve_in(&db, &format!("{missing};Source Serif 4"), false, false);
            assert_eq!((r.face.family.as_str(), r.substituted), ("Source Serif 4", false), "{missing}, loaded: {load}");
        }
        assert!(!db.is_loaded(FAMILY));
        if load {
            let r = resolve_in(&db, "Sysfont Other;Source Serif 4", false, false);
            assert_eq!((r.face.legacy_family.as_str(), r.substituted), ("Sysfont Other", false), "by its own name");
        }
    }
}

#[test]
fn a_localized_name_finds_the_family_that_is_there_whichever_face_comes_first() {
    // A claimant and an installed family share a localized name. The claimant's stands for FAMILY,
    // which isn't there, so the name is the other family's, in either order.
    let entries = || {
        [
            cataloged(FAMILY, "Sysfont Other", None, &[("ทดสอบ", FAMILY)]),
            cataloged("Sysfont Third", "Sysfont Third", None, &[("ทดสอบ", "Sysfont Third")]),
        ]
    };
    for reversed in [false, true] {
        for n in 0..=2 {
            let db = FontDb::with_font_dirs(vec![]);
            db.set_system_fallback(false);
            db.load_system_fonts();
            let mut entries = entries();
            if reversed {
                entries.reverse();
            }
            db.faces.write().unwrap().extend(entries.iter().take(n).map(loaded));
            db.catalog.write().unwrap().extend(entries.into_iter().skip(n));
            let case = format!("reversed: {reversed}, {n} loaded");
            assert_eq!(db.english_family("ทดสอบ").as_deref(), Some("Sysfont Third"), "{case}");
            assert!(db.has_family("ทดสอบ"), "{case}");
            assert!(db.family_set().contains("ทดสอบ"), "{case}");
            assert_eq!(db.styles("ทดสอบ"), ["Regular"], "{case}");
            if n == 2 {
                assert_eq!(db.face("ทดสอบ", "Regular").family, "Sysfont Third", "{case}");
            }
        }
    }
}

#[test]
fn a_fallback_takes_its_bold_from_its_own_family_not_one_sharing_the_typographic_name() {
    let (regular, bold) = ("SourceSans3-Regular.ttf", "SourceSans3-Bold.ttf");
    let c = '\u{F000A}';
    let own = |file: &str, maps: bool| if maps { mapping(file, FAMILY, 0xF_000A, 0xF_000A) } else { renamed(file) };
    let claimant = |file: &str, maps: bool| {
        let data = claimant_of_family(file, "Sysfont Othr3");
        if maps { mapping_in(data, 0xF_000A, 0xF_000A) } else { data }
    };
    // (files, the legacy family and style a bold character is drawn in)
    let cases = [
        // Drawn from the claimant: its own Bold, not the claimed family's.
        (vec![own(regular, false), own(bold, true), claimant(regular, true), claimant(bold, true)], ("Sysfont Othr3", "Bold")),
        // Its own Bold lacks the character: its Regular.
        (vec![own(regular, false), own(bold, true), claimant(regular, true), claimant(bold, false)], ("Sysfont Othr3", "Regular")),
        // The reverse: drawn from the family's own face, never a claimant's Bold.
        (vec![claimant(regular, false), claimant(bold, true), own(regular, true), own(bold, true)], (FAMILY, "Bold")),
        (vec![claimant(regular, false), claimant(bold, true), own(regular, true)], (FAMILY, "Regular")),
    ];
    for (i, (files, expected)) in cases.into_iter().enumerate() {
        let db = FontDb::with_font_dirs(vec![]);
        db.set_system_fallback(false);
        for data in files {
            assert_eq!(db.add_font(data), 1);
        }
        let latin = db.face(FALLBACK_FAMILY, "Regular");
        let single = db.fallback_styled(c, latin.id(), true, false).expect("a face maps it");
        assert_eq!((single.legacy_family.as_str(), single.style.as_str()), expected, "character, case {i}");
        let run = db.fallback_for_run(&[c], latin.id(), true, false).expect("a face maps it");
        assert_eq!((run.legacy_family.as_str(), run.style.as_str()), expected, "run, case {i}");
    }
}

#[test]
fn a_claimants_style_does_not_stand_in_for_the_familys_own() {
    let (own, other) = (cataloged(FAMILY, FAMILY, None, &[]), cataloged(FAMILY, "Sysfont Other", None, &[]));
    let light = cataloged(FAMILY, "Sysfont Sans3 Light", None, &[]);
    assert!(!loaded(&other).can_style_fallback(&loaded(&own), &['A']) && !loaded(&own).can_style_fallback(&loaded(&other), &['A']));
    assert!(loaded(&light).can_style_fallback(&loaded(&own), &['A']) && loaded(&other).can_style_fallback(&loaded(&other), &['A']));
}

#[test]
fn a_claimants_localized_name_shared_with_the_family_it_claims_is_its_own_too() {
    // One localized name for the typographic family (name ID 16) and the font's own (name ID 1).
    let file = claimant_with("SourceSans3-Regular.ttf", "Sysfont Othr3", &[(0x0804, 16, "测试宋体"), (0x0804, 1, "测试宋体")]);
    let dir = font_dir("claimant-shared-name");
    let own = [dir.join("Sysfont-Regular.ttf"), dir.join("Sub/Sysfont-Bold.TTF")];
    std::fs::write(dir.join("0-claimant.ttf"), &file).unwrap();
    // The family installed too: the name is the family's, and the claimant lists by its English one.
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    assert_eq!(db.localized_names("zh-hans"), [(FAMILY.to_string(), "测试宋体".to_string())]);
    let list = db.families_in("zh-hans");
    assert!(has(&list, "测试宋体") && has(&list, "Sysfont Othr3") && !has(&list, FAMILY), "{list:?}");
    assert_eq!(db.face("测试宋体", "Regular").legacy_family, FAMILY);
    // The claimant alone: the name is its own, in the list and in lookups.
    for p in own {
        std::fs::remove_file(p).unwrap();
    }
    let db = FontDb::with_font_dirs(vec![dir]);
    assert!(db.has_family("测试宋体") && db.family_set().contains("测试宋体"));
    assert_eq!(db.english_family("测试宋体").as_deref(), Some("Sysfont Othr3"));
    assert_eq!(db.localized_names("zh-hans"), [("Sysfont Othr3".to_string(), "测试宋体".to_string())]);
    let list = db.families_in("zh-hans");
    assert!(has(&list, "测试宋体") && !has(&list, "Sysfont Othr3") && !has(&list, FAMILY), "{list:?}");
    assert!(has(&db.families_in("en"), "Sysfont Othr3"));
    assert_eq!(db.face("测试宋体", "Regular").legacy_family, "Sysfont Othr3");
}

#[test]
fn a_fonts_localized_names_are_bounded_for_each_of_its_family_names() {
    let names: Vec<String> = (0..100).map(|i| format!("测试{i}")).collect();
    let extra: Vec<(u16, u16, &str)> = [16, 1].into_iter().flat_map(|id| names.iter().map(move |n| (0x0804, id, n.as_str()))).collect();
    let data = claimant_with("SourceSans3-Regular.ttf", "Sysfont Othr3", &extra);
    let local = font_faces(&skrifa::FontRef::new(&data).unwrap(), 0).remove(0).local;
    for english in [FAMILY, "Sysfont Othr3"] {
        assert_eq!(local.iter().filter(|n| n.english == english).count(), 64, "{english}");
    }
    // The same name twice for one family is one name.
    let data = claimant_with("SourceSans3-Regular.ttf", "Sysfont Othr3", &[(0x0804, 1, "测试"), (0x0804, 1, "测试")]);
    assert_eq!(font_faces(&skrifa::FontRef::new(&data).unwrap(), 0).remove(0).local.len(), 1);
}

#[test]
fn a_character_falls_back_to_the_familys_own_regular_file_not_a_claimants() {
    // The search reaches the family's Bold file first and takes its most regular sibling: the
    // family's own Regular, though a claimant's Regular comes before it in path order.
    let dir = font_dir("char-claimant");
    let claimant = claimant_of_family("SourceSans3-Regular.ttf", "Sysfont Othr3");
    std::fs::write(dir.join("1-own-bold.ttf"), mapping("SourceSans3-Bold.ttf", FAMILY, 0xF_0009, 0xF_0009)).unwrap();
    std::fs::write(dir.join("2-claimant.ttf"), mapping_in(claimant, 0xF_0009, 0xF_0009)).unwrap();
    std::fs::write(dir.join("3-own.ttf"), mapping("SourceSans3-Regular.ttf", FAMILY, 0xF_0009, 0xF_0009)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    let f = db.fallback_for('\u{F0009}', latin.id()).expect("the family maps it");
    assert_eq!((f.legacy_family.as_str(), f.style.as_str()), (FAMILY, "Regular"));
}

#[test]
fn the_asian_font_list_names_a_claimant_by_its_own_name() {
    // An East Asian face claiming FAMILY lists as itself, as in the main font list, since
    // `face` and `has_family` treat FAMILY as missing; the family's own faces list as FAMILY.
    use crate::fontdb::names::CatalogEntry;
    let db = FontDb::with_font_dirs(vec![]);
    db.load_system_fonts();
    let entry = |family: &str, legacy: &str| CatalogEntry {
        family: family.into(),
        style: "Regular".into(),
        legacy: legacy.into(),
        full_name: None,
        postscript: None,
        local: Vec::new(),
        east_asian: true,
        path: "cjk.ttf".into(),
    };
    db.catalog.write().unwrap().extend([
        entry(FAMILY, "Sysfont Other"),
        entry("Sysfont CJK", "Sysfont CJK"),
        entry("Sysfont CJK", "Sysfont CJK Light"),
    ]);
    let list = db.east_asian_families();
    assert!(!has(&list, FAMILY), "{list:?}");
    for name in ["Sysfont Other", "Sysfont CJK", "Sysfont CJK Light"] {
        assert!(has(&list, name), "{name}: {list:?}");
    }
    assert_eq!(list.iter().filter(|n| n.eq_ignore_ascii_case("Sysfont CJK")).count(), 1, "{list:?}");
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
    mapping_in(renamed_to(file, family), first, last)
}

/// [`mapping`] in the font file `data`, a Source Sans 3 file.
fn mapping_in(mut data: Vec<u8>, first: u32, last: u32) -> Vec<u8> {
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
    // A character's fallback loads one file of a family (its Italic, the only one that maps the
    // character); a run that the family maps must still get the Regular, not the Bold file the
    // search reaches first.
    let dir = font_dir("run-partly-loaded");
    std::fs::write(dir.join("1-fam-it.ttf"), mapping("SourceSans3-It.ttf", "Sysfont Famly", 0xF_0004, 0xF_0005)).unwrap();
    std::fs::write(dir.join("1b-other.ttf"), mapping("SourceSans3-Regular.ttf", "Sysfont Other", 0xF_0006, 0xF_0006)).unwrap();
    std::fs::write(dir.join("2-fam-bold.ttf"), mapping("SourceSans3-Bold.ttf", "Sysfont Famly", 0xF_0005, 0xF_0006)).unwrap();
    std::fs::write(dir.join("3-fam.ttf"), mapping("SourceSans3-Regular.ttf", "Sysfont Famly", 0xF_0005, 0xF_0006)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    // The character fallback loads the family's Italic file only.
    let it = db.fallback_for('\u{F0004}', latin.id()).expect("the Italic file maps it");
    assert_eq!((it.family.as_str(), it.style.as_str()), ("Sysfont Famly", "Italic"));
    let f = db.fallback_for_run(&['\u{F0005}', '\u{F0006}'], latin.id(), false, false).expect("the family maps the run");
    assert_eq!((f.family.as_str(), f.style.as_str()), ("Sysfont Famly", "Regular"));
    // Each of its files loaded once.
    assert_eq!(db.read_faces().iter().filter(|f| f.family == "Sysfont Famly").count(), 3);
}

#[test]
fn a_character_falls_back_to_the_regular_file_of_a_family_whose_heavier_files_sort_first() {
    // #7065: Noto Sans Sinhala's Black file sorts before its Regular, and a character no listed
    // family maps took the first file that mapped it, so Sinhala was drawn in Black.
    let dir = font_dir("char-regular");
    std::fs::write(dir.join("1-heavy-bold.ttf"), mapping("SourceSans3-Bold.ttf", "Sysfont Heavy", 0xF_0008, 0xF_0008)).unwrap();
    std::fs::write(dir.join("2-heavy-it.ttf"), mapping("SourceSans3-It.ttf", "Sysfont Heavy", 0xF_0008, 0xF_0008)).unwrap();
    std::fs::write(dir.join("3-heavy-semibold.ttf"), mapping("SourceSans3-Semibold.ttf", "Sysfont Heavy", 0xF_0008, 0xF_0008)).unwrap();
    std::fs::write(dir.join("4-heavy.ttf"), mapping("SourceSans3-Regular.ttf", "Sysfont Heavy", 0xF_0008, 0xF_0008)).unwrap();
    let db = FontDb::with_font_dirs(vec![dir]);
    let latin = db.face(FALLBACK_FAMILY, "Regular");
    let f = db.fallback_for('\u{F0008}', latin.id()).expect("the family maps it");
    assert_eq!((f.family.as_str(), f.style.as_str()), ("Sysfont Heavy", "Regular"));
    // One file of the family is loaded for the character, not all four.
    assert_eq!(db.read_faces().iter().filter(|f| f.family == "Sysfont Heavy").count(), 1);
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
    let mixed = db.fallback_for_diagram(&['☐', 'A'], primary.id(), false).unwrap();
    // A listed symbol face with ☐ and ☑ only, then a later one with all three.
    db.add_document_fonts(vec![
        (named_face("SourceSerif4-Regular.ttf", "Apple Symbols"), "Apple Symbols".to_string()),
        (with_every_ballot_box("DejaVu Sans"), "DejaVu Sans".to_string()),
    ]);
    let faces: Vec<u32> = ['☐', '☑', '☒'].iter().map(|c| db.fallback_for(*c, primary.id()).expect("a face has it").id()).collect();
    assert!(faces.iter().all(|f| *f == faces[0]), "one face for every state: {faces:?}");
    let run = db.fallback_for_run(&['☐', '☑'], primary.id(), false, false).expect("a face has them");
    assert_eq!(run.id(), faces[0], "a run of them takes the same face");
    for missing in [&['☐'][..], &['☑'], &['☒'], &['☐', '☑', '☐']] {
        for prefer_serif in [false, true] {
            let diagram = db.fallback_for_diagram(missing, primary.id(), prefer_serif).unwrap();
            assert_eq!(diagram.id(), run.id(), "diagram labels and body text agree for {missing:?}");
        }
    }
    assert_eq!(db.fallback_for_diagram(&['☐', 'A'], primary.id(), false).unwrap().id(), mixed.id(), "mixed labels keep normal ranking");
    assert_ne!(db.fallback_for_diagram(&['☐'], run.id(), false).unwrap().id(), run.id(), "the excluded face stays excluded");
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
    let diagram = db.fallback_for_diagram(&['☐'], primary.id(), false).unwrap();
    let bold = db.face(&diagram.family, "Bold");
    assert!(bold.covers('☐') && !bold.covers('☒'));
    assert!(!bold.can_style_fallback(&diagram, &['☐']), "ticking a bold label must not change faces");
    assert!(bold.can_style_fallback(&diagram, &['A']), "ordinary labels can still use bold");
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

/// A search that has exhausted the old catalog can finish after a rescan (#8934).
/// Neither the system miss nor the character fallback may poison the new catalog.
#[test]
fn rescan_between_system_search_and_cache_publication_retries_the_missing_glyph() {
    let dir = font_dir("rescan-before-miss");
    let db = FontDb::with_font_dirs(vec![dir.clone()]);
    db.load_system_fonts();
    let primary = db.face(FALLBACK_FAMILY, "Regular");
    let missing = '\u{F0070}';
    let file = dir.join("new.ttf");
    let count = db.read_faces().len();
    *db.system_miss_hook.lock().unwrap() = Some(Box::new(move |db| {
        std::fs::write(file, mapping("SourceSans3-Regular.ttf", "New Sysfont 1", missing as u32, missing as u32)).unwrap();
        db.load_system_fonts();
        assert_eq!(db.read_faces().len(), count, "cataloging a file hasn't loaded its face");
    }));
    assert!(db.fallback_for(missing, primary.id()).is_none());
    assert!(!db.sys.lock().unwrap().misses.contains(&missing));
    let face = db.fallback_for(missing, primary.id()).expect("the next lookup loads the newly cataloged file");
    assert_eq!(face.family, "New Sysfont 1");
    std::fs::remove_dir_all(dir).unwrap();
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
