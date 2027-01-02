use super::*;

const FAMILY: &str = "Userfont Sans";

/// A bundled Source Sans 3 file renamed `family` (as long as the original name).
pub(crate) fn renamed(file: &str, family: &str) -> Vec<u8> {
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

fn db() -> FontDb {
    FontDb::with_font_dirs(vec![])
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("wc-userfonts-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// The tables of a TrueType/OpenType font: (tag, data), in directory order.
fn tables(font: &[u8]) -> Vec<([u8; 4], Vec<u8>)> {
    let n = u16::from_be_bytes([font[4], font[5]]) as usize;
    (0..n)
        .map(|i| {
            let r = &font[12 + i * 16..28 + i * 16];
            let off = u32::from_be_bytes(r[8..12].try_into().unwrap()) as usize;
            let len = u32::from_be_bytes(r[12..16].try_into().unwrap()) as usize;
            (r[..4].try_into().unwrap(), font[off..off + len].to_vec())
        })
        .collect()
}

/// `font` as a WOFF 1.0 file with every table stored uncompressed (the format allows it).
fn woff1(font: &[u8]) -> Vec<u8> {
    let mut t = tables(font);
    t.sort_by_key(|x| x.0);
    let mut out = Vec::new();
    let dir_end = 44 + 20 * t.len();
    let mut body = Vec::new();
    let mut dir = Vec::new();
    let mut sfnt_size = 12 + 16 * t.len();
    for (tag, data) in &t {
        let off = dir_end + body.len();
        dir.extend_from_slice(tag);
        dir.extend_from_slice(&(off as u32).to_be_bytes());
        dir.extend_from_slice(&(data.len() as u32).to_be_bytes());
        dir.extend_from_slice(&(data.len() as u32).to_be_bytes());
        dir.extend_from_slice(&0u32.to_be_bytes());
        body.extend_from_slice(data);
        body.resize(body.len().next_multiple_of(4), 0);
        sfnt_size += data.len().next_multiple_of(4);
    }
    out.extend_from_slice(b"wOFF");
    out.extend_from_slice(&font[..4]);
    out.extend_from_slice(&((dir_end + body.len()) as u32).to_be_bytes());
    out.extend_from_slice(&(t.len() as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(sfnt_size as u32).to_be_bytes());
    out.extend_from_slice(&[0, 1, 0, 0]); // version 1.0
    out.extend_from_slice(&[0; 20]); // no metadata, no private data
    out.extend(dir);
    out.extend(body);
    out
}

/// `data` as a brotli stream of uncompressed meta-blocks (RFC 7932 §9.2).
fn brotli_stored(data: &[u8]) -> Vec<u8> {
    struct Bits {
        out: Vec<u8>,
        acc: u64,
        n: u32,
    }
    impl Bits {
        fn put(&mut self, v: u64, bits: u32) {
            self.acc |= v << self.n;
            self.n += bits;
            while self.n >= 8 {
                self.out.push(self.acc as u8);
                self.acc >>= 8;
                self.n -= 8;
            }
        }
        fn align(&mut self) {
            if self.n > 0 {
                self.put(0, 8 - self.n);
            }
        }
    }
    let mut b = Bits { out: Vec::new(), acc: 0, n: 0 };
    b.put(0, 1); // WBITS = 16
    for chunk in data.chunks(1 << 16) {
        b.put(0, 1); // ISLAST = 0
        b.put(0, 2); // MNIBBLES = 4
        b.put(chunk.len() as u64 - 1, 16);
        b.put(1, 1); // ISUNCOMPRESSED
        b.align();
        b.out.extend_from_slice(chunk);
    }
    b.put(1, 1); // ISLAST
    b.put(1, 1); // ISLASTEMPTY
    b.align();
    b.out
}

/// WOFF2's UIntBase128.
fn base128(mut v: u32, out: &mut Vec<u8>) {
    let mut bytes = vec![(v & 0x7f) as u8];
    v >>= 7;
    while v > 0 {
        bytes.push((v & 0x7f) as u8 | 0x80);
        v >>= 7;
    }
    out.extend(bytes.into_iter().rev());
}

/// `font` (TrueType) as a WOFF2 file with no table transformed (glyf/loca use the null
/// transform, version 3) and the table data in stored brotli blocks.
fn woff2(font: &[u8]) -> Vec<u8> {
    let t = tables(font);
    let mut dir = Vec::new();
    let mut stream = Vec::new();
    for (tag, data) in &t {
        let null = if tag == b"glyf" || tag == b"loca" { 3 << 6 } else { 0 };
        dir.push(63 | null);
        dir.extend_from_slice(tag);
        base128(data.len() as u32, &mut dir);
        stream.extend_from_slice(data);
    }
    let sfnt: usize = 12 + 16 * t.len() + t.iter().map(|(_, d)| d.len().next_multiple_of(4)).sum::<usize>();
    woff2_file(&font[..4], t.len(), &dir, &stream, sfnt)
}

/// A WOFF2 file: header, the table directory `dir` of `n` tables, `stream` in stored brotli blocks.
fn woff2_file(flavor: &[u8], n: usize, dir: &[u8], stream: &[u8], sfnt: usize) -> Vec<u8> {
    let compressed = brotli_stored(stream);
    let mut out = Vec::new();
    out.extend_from_slice(b"wOF2");
    out.extend_from_slice(flavor);
    let total = (48 + dir.len() + compressed.len()).next_multiple_of(4);
    out.extend_from_slice(&(total as u32).to_be_bytes());
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&(sfnt as u32).to_be_bytes());
    out.extend_from_slice(&(compressed.len() as u32).to_be_bytes());
    out.extend_from_slice(&[0, 1, 0, 0]);
    out.extend_from_slice(&[0; 20]);
    out.extend_from_slice(dir);
    out.extend(compressed);
    out.resize(total, 0);
    out
}

/// A WOFF2 file holding a transformed `glyf` (and `loca`) whose one glyph has two contours of
/// `points` points each (and no coordinates: the decoder finds it damaged in the end).
fn woff2_glyph_with(points: u16) -> Vec<u8> {
    let [hi, lo] = points.to_be_bytes();
    woff2_glyph_with_contours(2, &[253, hi, lo].repeat(2), 2 * points as usize)
}

/// As [`woff2_glyph_with`], for a glyph whose contour count is `n` and whose point-count stream
/// is `counts`, with `total` flags.
fn woff2_glyph_with_contours(n: u16, counts: &[u8], total: usize) -> Vec<u8> {
    let mut glyf = vec![0, 0, 0, 0, 0, 1, 0, 0]; // reserved, optionFlags, numGlyphs 1, indexFormat
    // nContour, nPoints, flag, glyph, composite, bbox and instruction stream sizes.
    for size in [2, counts.len(), total, 0, 0, 4, 0] {
        glyf.extend_from_slice(&(size as u32).to_be_bytes());
    }
    glyf.extend_from_slice(&n.to_be_bytes());
    glyf.extend_from_slice(counts); // 255UInt16 point counts
    glyf.resize(glyf.len() + total, 1); // on-curve flags
    glyf.extend_from_slice(&[0; 4]); // no explicit bounding boxes
    let mut dir = vec![10]; // glyf, transform version 0
    base128(4096, &mut dir);
    base128(glyf.len() as u32, &mut dir);
    dir.push(11); // loca, transformed away
    base128(8, &mut dir);
    base128(0, &mut dir);
    woff2_file(&[0, 1, 0, 0], 2, &dir, &glyf, 12 + 32 + 4096 + 8)
}

/// A WOFF 1.0 file whose one table is a zlib stream of nothing that claims to inflate to `orig`
/// bytes.
fn woff1_claiming(orig: u32) -> Vec<u8> {
    let mut out = b"wOFF\0\x01\0\0".to_vec();
    out.extend_from_slice(&72u32.to_be_bytes()); // length
    out.extend_from_slice(&1u16.to_be_bytes()); // numTables
    out.extend_from_slice(&0u16.to_be_bytes());
    out.extend_from_slice(&orig.saturating_add(28).to_be_bytes()); // totalSfntSize
    out.extend_from_slice(&[0, 1, 0, 0]);
    out.extend_from_slice(&[0; 20]);
    out.extend_from_slice(b"glyf");
    for v in [64, 8, orig, 0] {
        out.extend_from_slice(&u32::to_be_bytes(v)); // offset, compLength, origLength, checksum
    }
    out.extend_from_slice(&[0x78, 0x9c, 0x03, 0x00, 0x00, 0x00, 0x00, 0x01]);
    out
}

#[test]
fn a_woff_claiming_a_huge_table_is_refused_before_inflating() {
    // #3703: the decoder sizes a table's buffer from the directory before inflating it.
    for orig in [200 << 20, u32::MAX] {
        let error = decode_font_file(&woff1_claiming(orig)).unwrap_err();
        assert!(matches!(&error, UserFontError::TooLarge { .. }), "{orig}");
        assert!(error.to_string().contains("unpacked limit 128 MB"), "{error}");
    }
    // A small claim reaches the decoder, which finds the data doesn't inflate to it.
    assert!(matches!(decode_font_file(&woff1_claiming(64)), Err(UserFontError::BadWebFont(_))));
}

#[test]
fn a_woff2_glyph_with_too_many_points_is_refused_before_unpacking() {
    // #3703: the decoder allocates a glyph's points from these counts before checking them.
    assert_eq!(decode_font_file(&woff2_glyph_with(40_000)), Err(UserFontError::BadWebFont(TOO_MANY_POINTS.into())));
    // Within the limit the scan passes the file on, to the decoder.
    assert!(matches!(decode_font_file(&woff2_glyph_with(3)), Err(UserFontError::BadWebFont(e)) if e != TOO_MANY_POINTS));
}

#[test]
fn a_woff2_glyph_with_a_contour_count_past_i16_max_is_counted() {
    // #3703: the decoder reads the contour count as unsigned (only 0xFFFF is a composite), so
    // 0x8000..=0xFFFE are that many contours; read as negative they counted no points and the
    // decoder then allocated about 1 GB for a 1.3 MB font.
    for n in [0x7FFFu16, 0x8000, 0xFFFE] {
        let file = woff2_glyph_with_contours(n, &vec![3; usize::from(n)], 3 * usize::from(n));
        assert_eq!(decode_font_file(&file), Err(UserFontError::BadWebFont(TOO_MANY_POINTS.into())), "{n:#x}");
    }
}

#[test]
fn a_woff2_composite_glyph_is_not_counted_as_having_points() {
    // 0xFFFF marks a composite glyph: the point check skips it (the decoder reads its own
    // streams), so it is not refused for its points.
    let file = woff2_glyph_with_contours(0xFFFF, &[], 0);
    assert!(matches!(decode_font_file(&file), Err(UserFontError::BadWebFont(e)) if e != TOO_MANY_POINTS));
}

#[test]
fn an_added_font_is_listed_resolved_and_measured() {
    let db = db();
    let gen0 = db.generation();
    assert!(!db.has_family(FAMILY));
    let r = db.install_font("Userfont-Regular.ttf", &renamed("SourceSans3-Regular.ttf", FAMILY)).unwrap();
    assert_eq!(r.font.families(), vec![FAMILY.to_string()]);
    assert_eq!(r.font.file, "Userfont-Regular.ttf");
    assert!(r.font.path.is_none() && r.warning.is_none(), "no folder: kept for the session only");
    assert!(db.generation() > gen0);
    assert!(db.families().iter().any(|f| f == FAMILY));
    let face = db.face(FAMILY, "Regular");
    assert_eq!(face.family, FAMILY);
    // Measured with its own glyphs: the copy has Source Sans 3's metrics.
    let src = db.face("Source Sans 3", "Regular");
    let g = face.glyph_for('W');
    assert!(g != 0);
    assert_eq!(face.advance(g), src.advance(src.glyph_for('W')));
    assert_eq!(db.user_fonts().len(), 1);
}

#[test]
fn the_bundled_baseline_is_never_replaced() {
    let db = db();
    let before = db.face("Source Sans 3", "Regular").id();
    let bytes = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts/SourceSans3-Regular.ttf")).unwrap();
    assert!(matches!(db.install_font("x.ttf", &bytes), Err(UserFontError::AlreadyAvailable(_))));
    assert_eq!(db.face("Source Sans 3", "Regular").id(), before);
    assert!(db.user_fonts().is_empty());
    assert!(matches!(db.remove_user_font("Source Sans 3"), Err(UserFontError::NotUserFont(_))));
    assert!(db.has_family("Source Sans 3"));
}

#[test]
fn junk_is_rejected_without_adding_anything() {
    let db = db();
    let n = db.families().len();
    let regular = renamed("SourceSans3-Regular.ttf", FAMILY);
    let mut cases: Vec<Vec<u8>> = vec![
        vec![],
        b"not a font at all".to_vec(),
        b"\0\x01\0\0".to_vec(),
        b"\0\x01\0\0\xff\xff\0\0\0\0\0\0".to_vec(),
        b"ttcf\0\x01\0\0\xff\xff\xff\xff".to_vec(),
        b"OTTO\0\x01".to_vec(),
        b"wOFF\0\x01\0\0\0\0\0\x08".to_vec(),
        b"wOF2\0\x01\0\0\xff\xff\xff\xff\0\x05".to_vec(),
        regular[..regular.len() / 3].to_vec(),
    ];
    // Damaged web fonts: every prefix, and flipped bytes through the headers and directory.
    for packed in [woff1(&regular), woff2(&regular)] {
        for cut in [8, 20, 44, 47, 48, 60, 100, 300, packed.len() / 2, packed.len() - 1] {
            cases.push(packed[..cut.min(packed.len())].to_vec());
        }
        for at in 4..200 {
            let mut b = packed.clone();
            b[at] ^= 0xA5;
            cases.push(b);
        }
    }
    for (i, c) in cases.iter().enumerate() {
        let r = db.install_font("junk.ttf", c);
        // A flipped byte inside a table can leave a usable font; the cut-off files can't.
        assert!(i >= 9 || r.is_err(), "case {i}");
    }
    assert_eq!(db.families().len(), n + db.user_fonts().iter().map(|u| u.families().len()).sum::<usize>());
    let mut big = regular.clone();
    big.resize(MAX_FONT_FILE_BYTES + 1, 0);
    let error = db.install_font("big.ttf", &big).unwrap_err();
    assert!(matches!(&error, UserFontError::TooLarge { .. }));
    assert!(error.to_string().contains("file limit 50 MB"), "{error}");
}

#[test]
fn woff_and_woff2_are_unwrapped() {
    let regular = renamed("SourceSans3-Regular.ttf", FAMILY);
    for (name, packed) in [("a.woff", woff1(&regular)), ("a.woff2", woff2(&regular))] {
        assert!(is_font_file_name(name));
        let db = db();
        let r = db.install_font(name, &packed).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(r.font.file, "a.ttf", "stored unwrapped");
        let face = db.face(FAMILY, "Regular");
        assert_eq!(face.family, FAMILY);
        assert!(face.glyph_for('g') != 0);
    }
}

#[test]
fn user_fonts_are_stored_loaded_and_removed() {
    let dir = temp_dir("store");
    let db = db();
    let (loaded, skipped) = db.load_user_fonts(&dir);
    assert!(loaded.is_empty() && skipped.is_empty(), "a missing folder is empty");
    let r = db.install_font("../../evil/Userfont Bold?.woff2", &woff2(&renamed("SourceSans3-Bold.ttf", FAMILY))).unwrap();
    assert!(r.warning.is_none());
    let path = r.font.path.clone().unwrap();
    assert_eq!(path.parent(), Some(dir.as_path()), "a file name can't leave the folder");
    assert_eq!(r.font.file, "Userfont Bold_.ttf");
    assert!(path.exists());
    db.install_font("Userfont-Regular.ttf", &renamed("SourceSans3-Regular.ttf", FAMILY)).unwrap();
    // A damaged file in the folder is skipped, never fatal.
    std::fs::write(dir.join("damaged.ttf"), b"ttcf\0\x01\0\0\xff\xff\xff\xff").unwrap();
    std::fs::write(dir.join("notes.txt"), b"hello").unwrap();

    // The next start loads both from the folder.
    let next = super::super::FontDb::with_font_dirs(vec![]);
    let (loaded, skipped) = next.load_user_fonts(&dir);
    assert_eq!(loaded.len(), 2, "{skipped:?}");
    assert_eq!(skipped.len(), 1);
    assert_eq!(next.styles(FAMILY), vec!["Regular".to_string(), "Bold".to_string()]);
    assert_eq!(next.face(FAMILY, "Bold").style, "Bold");

    // Removing the family deletes both files; text in it falls back.
    let gone = next.remove_user_font(FAMILY).unwrap();
    assert_eq!(gone.len(), 2);
    assert!(!next.has_family(FAMILY));
    assert_eq!(next.face(FAMILY, "Regular").family, super::super::FALLBACK_FAMILY);
    assert!(!path.exists());
    assert!(next.user_fonts().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn failed_user_font_deletions_leave_the_remaining_faces_retryable() {
    let dir = temp_dir("remove-retry");
    let db = db();
    db.load_user_fonts(&dir);
    let regular_bytes = renamed("SourceSans3-Regular.ttf", FAMILY);
    let regular = db.install_font("Userfont-Regular.ttf", &regular_bytes).unwrap().font;
    let bold = db.install_font("Userfont-Bold.ttf", &renamed("SourceSans3-Bold.ttf", FAMILY)).unwrap().font;
    let regular_path = regular.path.as_deref().unwrap();
    let bold_path = bold.path.as_deref().unwrap();
    let bold_id = db.face(FAMILY, "Bold").id();
    let denied = || std::io::Error::new(std::io::ErrorKind::PermissionDenied, "injected removal failure");

    let revision = db.generation();
    let error = db.remove_user_font_with(FAMILY, |_| Err(denied())).unwrap_err();
    let UserFontError::RemoveFailed { removed, warning } = error else { panic!("expected removal failure") };
    assert!(removed.is_empty());
    assert!(warning.contains(&regular.file) && warning.contains(&bold.file));
    assert_eq!(db.generation(), revision);
    assert_eq!(db.user_fonts(), [regular.clone(), bold.clone()]);
    assert_eq!(db.styles(FAMILY), ["Regular", "Bold"]);
    assert!(regular_path.is_file() && bold_path.is_file());

    let error = db.remove_user_font_with(FAMILY, |path| if path == bold_path { Err(denied()) } else { std::fs::remove_file(path) }).unwrap_err();
    let UserFontError::RemoveFailed { removed, warning } = error else { panic!("expected partial removal") };
    assert_eq!(removed.as_slice(), std::slice::from_ref(&regular));
    assert!(warning.contains(&bold.file) && !warning.contains(&regular.file));
    assert_eq!(db.generation(), revision + 1);
    assert_eq!(db.user_fonts().as_slice(), std::slice::from_ref(&bold));
    assert_eq!(db.styles(FAMILY), ["Bold"]);
    assert_eq!(db.face(FAMILY, "Bold").id(), bold_id);
    assert!(!regular_path.exists() && bold_path.is_file());

    let already_missing = db.install_font("Userfont-Regular.ttf", &regular_bytes).unwrap().font;
    std::fs::remove_file(already_missing.path.as_deref().unwrap()).unwrap();
    let removed = db.remove_user_font(FAMILY).unwrap();
    assert_eq!(removed, [bold.clone(), already_missing]);
    assert!(!bold_path.exists());
    assert!(db.user_fonts().is_empty() && !db.has_family(FAMILY));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn removing_a_memory_only_font_does_not_touch_the_file_store() {
    let db = db();
    let font = db.install_font("Userfont-Regular.ttf", &renamed("SourceSans3-Regular.ttf", FAMILY)).unwrap().font;
    assert!(font.path.is_none());
    let gone = db.remove_user_font_with(FAMILY, |_| panic!("memory-only font removal must not touch disk")).unwrap();
    assert_eq!(gone, [font]);
    assert!(db.user_fonts().is_empty());
}

/// The messages logged while this test binary runs.
fn logged() -> &'static std::sync::Mutex<Vec<String>> {
    static LOG: std::sync::OnceLock<std::sync::Mutex<Vec<String>>> = std::sync::OnceLock::new();
    struct Capture;
    impl log::Log for Capture {
        fn enabled(&self, _: &log::Metadata) -> bool {
            true
        }
        fn log(&self, r: &log::Record) {
            if let Some(l) = LOG.get() {
                l.lock().unwrap().push(r.args().to_string());
            }
        }
        fn flush(&self) {}
    }
    LOG.get_or_init(|| {
        let _ = log::set_logger(&Capture);
        log::set_max_level(log::LevelFilter::Warn);
        std::sync::Mutex::new(Vec::new())
    })
}

#[test]
fn a_supplied_name_is_logged_escaped() {
    // #3692: a line break in the name must not start a forged record in the log file.
    let log = logged();
    let not_a_folder = temp_dir("not-a-folder");
    std::fs::write(&not_a_folder, b"x").unwrap();
    let db = db();
    db.load_user_fonts(&not_a_folder);
    let r = db.install_font("a\nERROR forged record.ttf", &renamed("SourceSans3-Regular.ttf", FAMILY)).unwrap();
    assert!(r.warning.is_some(), "the font can't be stored");
    let lines = log.lock().unwrap();
    let line = lines.iter().find(|l| l.contains("forged record")).unwrap();
    assert!(!line.contains('\n'), "{line}");
    let _ = std::fs::remove_file(&not_a_folder);
}

#[test]
fn stored_names_are_safe_and_unique() {
    let ttf = renamed("SourceSans3-Regular.ttf", FAMILY);
    assert_eq!(stored_name("C:\\x\\..\\a.b.TTF", &ttf), "a_b.ttf");
    assert_eq!(stored_name("", &ttf), "font.ttf");
    assert_eq!(stored_name("-rf.otf", b"OTTO"), "font-rf.otf");
    assert_eq!(unique_name("a.ttf", |n| n == "a.ttf" || n == "a-2.ttf"), "a-3.ttf");
}

#[cfg(unix)]
#[test]
fn a_link_planted_at_the_temporary_name_is_not_written_through() {
    // #3703 review: the temporary file is created afresh, so a planted link can't carry the
    // font bytes to a file outside the folder.
    let root = std::env::temp_dir().join(format!("wordcraft-font-part-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    let dir = root.join("fonts");
    std::fs::create_dir_all(&dir).unwrap();
    let outside = root.join("outside.txt");
    std::fs::write(&outside, b"keep me").unwrap();
    std::os::unix::fs::symlink(&outside, dir.join(".a.ttf.part")).unwrap();
    let path = write_unique(&dir, "a.ttf", b"font bytes").unwrap();
    assert_eq!(std::fs::read(&outside).unwrap(), b"keep me");
    assert_eq!(path, dir.join("a.ttf"));
    assert_eq!(std::fs::read(&path).unwrap(), b"font bytes");
    assert!(!std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
    assert!(std::fs::symlink_metadata(dir.join(".a.ttf.part")).is_err(), "the temporary name is gone");
    // A leftover from a crash doesn't block the next add either.
    std::fs::write(dir.join(".b.ttf.part"), b"half a font").unwrap();
    assert_eq!(std::fs::read(write_unique(&dir, "b.ttf", b"whole").unwrap()).unwrap(), b"whole");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn fonts_stored_at_once_under_one_name_each_get_their_own_file() {
    // #3703 review: concurrent adds of one name never share a temporary or a destination.
    let dir = std::env::temp_dir().join(format!("wordcraft-font-race-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let paths: Vec<_> = (0..8u8)
        .map(|i| {
            let dir = dir.clone();
            std::thread::spawn(move || (i, write_unique(&dir, "a.ttf", &[i; 64]).unwrap()))
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect();
    let distinct: std::collections::HashSet<_> = paths.iter().map(|(_, p)| p.clone()).collect();
    assert_eq!(distinct.len(), 8);
    for (i, p) in &paths {
        assert_eq!(std::fs::read(p).unwrap(), vec![*i; 64], "{}", p.display());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// A WOFF2 collection of `tables` untransformed tables whose fonts list the tables in `fonts`.
fn woff2_collection(tables: usize, fonts: &[Vec<u16>]) -> Vec<u8> {
    fn u255(v: u16, out: &mut Vec<u8>) {
        match v {
            0..=252 => out.push(v as u8),
            _ => {
                out.push(253);
                out.extend_from_slice(&v.to_be_bytes());
            }
        }
    }
    let mut dir = Vec::new();
    for i in 0..tables {
        dir.push(63);
        dir.extend_from_slice(&(i as u32).to_be_bytes()); // a made-up tag per table
        base128(4, &mut dir);
    }
    dir.extend_from_slice(&0x0001_0000u32.to_be_bytes());
    u255(fonts.len() as u16, &mut dir);
    for font in fonts {
        u255(font.len() as u16, &mut dir);
        dir.extend_from_slice(&[0, 1, 0, 0]);
        for &i in font {
            u255(i, &mut dir);
        }
    }
    woff2_file(b"ttcf", tables, &dir, &vec![0; 4 * tables], 4 * tables + 1024)
}

#[test]
fn a_woff2_collection_rebuilding_huge_directories_is_refused_before_decoding() {
    // Each font's rebuilt directory takes 16 bytes per table it lists, the file about two: 600
    // fonts listing 2,000 tables each come to 19 MB of directories from a 2.4 MB file.
    let all: Vec<u16> = (0..2_000).collect();
    let file = woff2_collection(2_000, &vec![all; 600]);
    assert_eq!(decode_font_file(&file), Err(UserFontError::BadWebFont(BAD_COLLECTION.into())));
}

#[test]
fn a_woff2_collection_font_listing_a_table_twice_is_refused() {
    let file = woff2_collection(3, &[vec![0, 1, 2], vec![0, 1, 1]]);
    assert_eq!(decode_font_file(&file), Err(UserFontError::BadWebFont(BAD_COLLECTION.into())));
    // Fonts sharing tables are what collections are for: passed on to the decoder.
    let file = woff2_collection(3, &[vec![0, 1, 2], vec![0, 1, 2]]);
    assert_ne!(decode_font_file(&file), Err(UserFontError::BadWebFont(BAD_COLLECTION.into())));
}

/// A bundled font file with its family `from` renamed `to` (as long as `from`).
fn renamed_from(file: &str, from: &str, to: &str) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let mut data = std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/fonts").join(file)).unwrap();
    let utf16 = |s: &str| s.encode_utf16().flat_map(u16::to_be_bytes).collect::<Vec<u8>>();
    for (from, to) in [(utf16(from), utf16(to)), (from.as_bytes().to_vec(), to.as_bytes().to_vec())] {
        let mut i = 0;
        while let Some(at) = data[i..].windows(from.len()).position(|w| w == from) {
            data[i + at..i + at + to.len()].copy_from_slice(&to);
            i += at + to.len();
        }
    }
    data
}

/// A small added font of its own family, `Userfont NNNNN` (Source Serif 4 Italic renamed).
fn numbered(n: usize) -> Vec<u8> {
    renamed_from("SourceSerif4-It.ttf", "Source Serif 4", &format!("Userfont {n:05}"))
}

/// Font files `db` read, whole or in part, so far.
fn reads(db: &FontDb) -> usize {
    db.files.reads.load(std::sync::atomic::Ordering::Relaxed)
}

/// A database started afresh over the font folder `dir`, as the next start of the app makes one.
fn restart(dir: &Path) -> (FontDb, Vec<UserFont>, Vec<(String, String)>) {
    restart_with_room(dir, MAX_USER_FONTS)
}

/// [`restart`] when only `places` more fonts can be added, without making a thousand.
fn restart_with_room(dir: &Path, places: usize) -> (FontDb, Vec<UserFont>, Vec<(String, String)>) {
    let db = db();
    let other = || UserFont { file: String::new(), faces: vec![], path: None, face_ids: vec![] };
    db.write_user().fonts.resize_with(MAX_USER_FONTS - places, other);
    let (loaded, skipped) = db.load_user_fonts(dir);
    (db, loaded, skipped)
}

/// The stored fonts' files as `db` lists them, and their faces as fallback goes through them.
fn order(db: &FontDb) -> (Vec<String>, Vec<(String, String)>) {
    let fonts: Vec<UserFont> = db.user_fonts().into_iter().filter(|u| u.path.is_some()).collect();
    let stored = |f: &super::super::FontFace| fonts.iter().any(|u| u.face_ids.contains(&f.id));
    let faces = db.read_faces().iter().filter(|f| stored(f)).map(|f| (f.family.clone(), f.style.clone())).collect();
    (fonts.iter().map(|u| u.file.clone()).collect(), faces)
}

#[test]
fn a_start_reads_none_of_the_fonts_its_catalogue_describes() {
    // What a start costs doesn't grow with the added fonts it doesn't use: with 1 font or 8, the
    // catalogue lists them all and no font file is read, nor any byte of one kept.
    for n in [1, 8] {
        let dir = temp_dir(&format!("unused-{n}"));
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..n {
            std::fs::write(dir.join(format!("u{i}.ttf")), numbered(i)).unwrap();
        }
        let (first, _, _) = restart(&dir);
        assert_eq!(reads(&first), n, "the first start reads each font once, to catalogue it");
        let (db, loaded, skipped) = restart(&dir);
        assert_eq!(reads(&db), 0, "{n} fonts");
        assert_eq!((loaded.len(), skipped.len()), (n, 0));
        assert!((0..n).all(|i| db.has_family(&format!("Userfont {i:05}"))));
        assert_eq!(db.loaded_font_bytes(), 0, "no added font is held until it is used");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn an_added_font_is_read_when_a_document_first_uses_it() {
    let dir = temp_dir("first-use");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    std::fs::write(dir.join("b.ttf"), numbered(2)).unwrap();
    restart(&dir);
    let (db, _, _) = restart(&dir);
    assert_eq!(reads(&db), 0);
    // Resolving the family reads that one file, once: its faces are checked against it before
    // anything uses their metrics.
    let face = db.face("Userfont 00001", "Italic");
    assert_eq!(face.family, "Userfont 00001");
    assert!(face.ascent > 0.0);
    assert_eq!(reads(&db), 1);
    // Shaping text in it, or resolving it again, reads nothing more.
    assert!(crate::shape(&face, "office", &[], |c| c).iter().all(|g| g.gid != 0 && g.x_advance > 0));
    crate::shape(&face, "affine", &[], |c| c);
    db.face("Userfont 00001", "Italic");
    assert_eq!(reads(&db), 1);
    assert_eq!(db.loaded_font_bytes(), std::fs::metadata(dir.join("a.ttf")).unwrap().len() as usize);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_catalogue_follows_files_replaced_or_removed_since() {
    let dir = temp_dir("refresh");
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..3 {
        std::fs::write(dir.join(format!("u{i}.ttf")), numbered(i)).unwrap();
    }
    restart(&dir);
    // Replaced by another font (another size, so the change shows on any file system's clock).
    std::fs::write(dir.join("u1.ttf"), renamed("SourceSans3-Bold.ttf", "Replaced Sans")).unwrap();
    std::fs::remove_file(dir.join("u2.ttf")).unwrap();
    let (db, loaded, _) = restart(&dir);
    assert_eq!(reads(&db), 1, "only the replaced file is read again");
    assert_eq!(loaded.len(), 2);
    assert!(db.has_family("Replaced Sans") && db.has_family("Userfont 00000"));
    assert!(!db.has_family("Userfont 00001") && !db.has_family("Userfont 00002"));
    // The catalogue no longer describes them: the next start reads nothing.
    let (db, loaded, _) = restart(&dir);
    assert_eq!((reads(&db), loaded.len()), (0, 2));
    assert!(db.has_family("Replaced Sans"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_damaged_file_is_skipped_with_its_reason_at_every_start() {
    let dir = temp_dir("damaged");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("good.ttf"), numbered(1)).unwrap();
    std::fs::write(dir.join("cut.ttf"), &numbered(2)[..100]).unwrap();
    std::fs::write(dir.join("empty.ttf"), b"").unwrap();
    let (_, loaded, first) = restart(&dir);
    assert_eq!(loaded.len(), 1);
    assert_eq!(first.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>(), ["cut.ttf", "empty.ttf"]);
    let (db, loaded, again) = restart(&dir);
    assert_eq!(again, first, "skipped for the same reasons");
    // Read again (a file repaired since would be used), the catalogued one isn't.
    assert_eq!((reads(&db), loaded.len()), (2, 1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// `font` (TrueType) with `name` replaced by a table naming family `family` with `instances`
/// (style, weight) named instances on a `wght` axis from 100 to 900: a variable font whose
/// instances share its outlines.
fn with_named_instances(font: &[u8], family: &str, instances: &[(&str, u16)]) -> Vec<u8> {
    let mut names: Vec<(u16, String)> = vec![(1, family.into()), (2, "Regular".into())];
    names.extend(instances.iter().enumerate().map(|(i, (style, _))| (256 + i as u16, style.to_string())));
    let mut name = vec![0, 0];
    name.extend_from_slice(&(names.len() as u16).to_be_bytes());
    name.extend_from_slice(&(6 + 12 * names.len() as u16).to_be_bytes());
    let mut strings = Vec::new();
    for (id, text) in &names {
        let utf16: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        for v in [3, 1, 0x409, *id, utf16.len() as u16, strings.len() as u16] {
            name.extend_from_slice(&v.to_be_bytes());
        }
        strings.extend(utf16);
    }
    name.extend(strings);
    let mut fvar = Vec::new();
    for v in [1u16, 0, 16, 2, 1, 20, instances.len() as u16, 8] {
        fvar.extend_from_slice(&v.to_be_bytes());
    }
    fvar.extend_from_slice(b"wght");
    for v in [100u32 << 16, 400 << 16, 900 << 16] {
        fvar.extend_from_slice(&v.to_be_bytes());
    }
    fvar.extend_from_slice(&[0, 0, 0, 2]);
    for (i, (_, weight)) in instances.iter().enumerate() {
        fvar.extend_from_slice(&(256 + i as u16).to_be_bytes());
        fvar.extend_from_slice(&[0, 0]);
        fvar.extend_from_slice(&(u32::from(*weight) << 16).to_be_bytes());
    }
    let mut t: Vec<([u8; 4], Vec<u8>)> = tables(font).into_iter().filter(|(tag, _)| tag != b"name").collect();
    t.push((*b"name", name));
    t.push((*b"fvar", fvar));
    t.sort_by_key(|(tag, _)| *tag);
    super::super::mini_font(&t)
}

/// What layout, fallback and the font lists read of a face, and what drawing it gives.
fn described(face: &super::super::FontFace) -> String {
    let sample = "aAgé€ß–—…ΩЖ中😀\u{0E01}";
    let covers: String = sample.chars().map(|c| if face.covers(c) { '1' } else { '0' }).collect();
    let shaped: Vec<(u32, i32)> = crate::shape(face, "office Wave", &[], |c| c).iter().map(|g| (g.gid, g.x_advance)).collect();
    let location: Vec<f32> = face.location().coords().iter().map(|c| c.to_f32()).collect();
    format!(
        "{} | {} | {} | {:?} {:?} {:?} | w{} i{} | {} {} {} {} {} {} | ea{} se{} lt{} | {:?} {:?} | {covers} | {shaped:?} | {:?}",
        face.family,
        face.style,
        face.legacy_family,
        face.full_name,
        face.postscript,
        face.local_names,
        face.weight,
        face.italic,
        face.upem,
        face.ascent,
        face.descent,
        face.cap_height,
        face.x_height,
        face.avg_char_width,
        face.is_east_asian(),
        face.is_serif(),
        face.has_layout_tables(),
        face.coords,
        location,
        face.hb().map(|hb| hb.normalized_coords().to_vec()),
    )
}

#[test]
fn catalogued_faces_answer_and_draw_as_loaded_faces_do() {
    // Each face listed from the catalogue (and read when used) gives what the same face made from
    // the whole file gives: names, weight, metrics, the answers fallback asks, and its glyphs.
    let regular = renamed("SourceSans3-Regular.ttf", "Userfont Coll");
    let bold = renamed("SourceSans3-Bold.ttf", "Userfont Coll");
    let fonts: Vec<(&str, Vec<u8>)> = vec![
        ("it.ttf", renamed("SourceSans3-It.ttf", FAMILY)),
        ("serif.ttf", renamed_from("SourceSerif4-BoldIt.ttf", "Source Serif 4", "Userfont Serif")),
        ("mono.ttf", renamed_from("JetBrainsMono-Regular.ttf", "JetBrains Mono", "Userfont Monos")),
        ("medium.ttf", renamed_from("Inter-Medium.ttf", "Inter", "Ufont")),
        ("coll.ttc", super::super::tests::sysfonts::collection(&[regular, bold])),
        ("vars.ttf", with_named_instances(&renamed("SourceSans3-Regular.ttf", "Userfont Vars"), "Userfont Vars", &[("Light", 300), ("Black", 900)])),
    ];
    let dir = temp_dir("described");
    std::fs::create_dir_all(&dir).unwrap();
    for (file, bytes) in &fonts {
        std::fs::write(dir.join(file), bytes).unwrap();
    }
    restart(&dir);
    let (db, loaded, skipped) = restart(&dir);
    assert!(skipped.is_empty(), "{skipped:?}");
    assert_eq!(reads(&db), 0);
    let mut faces = 0;
    for (file, bytes) in &fonts {
        let font = loaded.iter().find(|f| f.file == *file).unwrap();
        let whole = check_faces(FontBytes::Owned(Arc::new(bytes.clone()))).unwrap();
        assert_eq!(font.faces.len(), whole.len(), "{file}");
        for made in &whole {
            let listed = db.face(&made.family, &made.style);
            assert_eq!(described(&listed), described(made), "{file}");
            faces += 1;
        }
    }
    assert_eq!(faces, 8, "one face per file, two in the collection, two named instances");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_added_font_whose_file_is_gone_when_first_used_falls_back() {
    let dir = temp_dir("gone");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    // The first start reads the file itself (there is no catalogue yet); the others list it.
    let (read_it, _, _) = restart(&dir);
    let (db, _, _) = restart(&dir);
    let (previewing, _, _) = restart(&dir);
    std::fs::remove_file(dir.join("a.ttf")).unwrap();
    let generation = db.generation();
    // Checked against its file before it is handed out: there is nothing to draw it with, so its
    // text is drawn in the fallback, it is no longer listed, and lookups made with it are made again.
    assert_eq!(db.face("Userfont 00001", "Italic").family, super::super::FALLBACK_FAMILY);
    assert!(!db.is_loaded("Userfont 00001") && db.user_fonts().is_empty());
    assert!(db.generation() > generation);
    // A font list preview finds the same: no face to draw its name in, and it is no longer listed.
    assert!(previewing.preview_face("Userfont 00001").is_none());
    assert!(previewing.user_fonts().is_empty());
    // So does a start that read the file itself, rather than handing out what it read then.
    assert_eq!(read_it.face("Userfont 00001", "Italic").family, super::super::FALLBACK_FAMILY);
    assert!(read_it.user_fonts().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn previewing_an_added_font_it_does_not_use_keeps_none_of_it() {
    // As with installed fonts (#848): a font list draws each family's name in its own face.
    let dir = temp_dir("preview");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    restart(&dir);
    let (db, _, _) = restart(&dir);
    let preview = db.preview_face("Userfont 00001").unwrap();
    assert!(preview.glyph_for('W') != 0);
    assert_eq!(db.loaded_font_bytes(), 0);
    // Once a document uses the font, the preview shares its face.
    let used = db.face("Userfont 00001", "Italic");
    used.glyph_for('W');
    assert_eq!(db.preview_face("Userfont 00001").unwrap().id(), used.id());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_damaged_or_impossible_catalogue_is_made_again_from_the_fonts() {
    let dir = temp_dir("bad-catalogue");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    restart(&dir);
    let path = dir.join(catalog::CATALOG_FILE);
    let good = std::fs::read_to_string(&path).unwrap();
    let upem = number_after(&good, "\"upem\":");
    let zero_upem = good.replacen(&format!("\"upem\":{upem}"), "\"upem\":0.0", 1);
    assert_ne!(zero_upem, good);
    for bad in [good[..good.len() / 2].to_string(), zero_upem, "[1, 2".to_string()] {
        std::fs::write(&path, &bad).unwrap();
        let (db, loaded, skipped) = restart(&dir);
        assert_eq!((loaded.len(), skipped.len()), (1, 0));
        assert_eq!(reads(&db), 1, "the font is read again");
        assert_eq!(db.face("Userfont 00001", "Italic").upem, upem.parse::<f64>().unwrap());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The number written after the first `key` in `json`, as written.
fn number_after(json: &str, key: &str) -> String {
    let at = json.find(key).unwrap() + key.len();
    json[at..].chars().take_while(|c| c.is_ascii_digit() || matches!(c, '.' | '-' | 'e' | 'E' | '+')).collect()
}

#[test]
fn fonts_added_or_removed_in_a_session_are_catalogued_for_the_next_start() {
    let dir = temp_dir("session");
    let db = db();
    db.load_user_fonts(&dir);
    db.install_font("one.ttf", &numbered(1)).unwrap();
    db.install_font("two.ttf", &numbered(2)).unwrap();
    let (next, loaded, _) = restart(&dir);
    assert_eq!((reads(&next), loaded.len()), (0, 2), "listed without reading them");
    next.remove_user_font("Userfont 00001").unwrap();
    let (last, loaded, _) = restart(&dir);
    assert_eq!((reads(&last), loaded.len()), (0, 1));
    assert!(last.has_family("Userfont 00002") && !last.has_family("Userfont 00001"));
    let _ = std::fs::remove_dir_all(&dir);
}

// The catalogue's identity, staleness, integrity and writes: each test fails without the
// protection it guards.

/// Two files whose names aren't valid Unicode but read the same once made text
/// (`font-\u{FFFD}.ttf`), with equal sizes and times, as legacy-encoded names restored from an
/// archive can be. Each keeps its own fonts, and removing one removes its own file.
#[cfg(all(unix, not(target_vendor = "apple")))]
#[test]
fn files_whose_names_read_alike_keep_their_own_fonts() {
    use std::os::unix::ffi::OsStrExt;
    let dir = temp_dir("alike");
    std::fs::create_dir_all(&dir).unwrap();
    let named = |b: u8| dir.join(std::ffi::OsStr::from_bytes(&[b"font-".as_slice(), &[b], b".ttf"].concat()));
    let (one, two) = (named(0xFE), named(0xFF));
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    for (path, n) in [(&one, 1), (&two, 2)] {
        std::fs::write(path, numbered(n)).unwrap();
        std::fs::File::options().write(true).open(path).unwrap().set_modified(when).unwrap();
    }
    assert_eq!(restart(&dir).1.len(), 2);
    let (db, loaded, skipped) = restart(&dir);
    assert_eq!((loaded.len(), skipped.len()), (2, 0), "{skipped:?}");
    assert!(db.has_family("Userfont 00001") && db.has_family("Userfont 00002"));
    assert_eq!(reads(&db), 0, "each listed from its own entry");
    db.remove_user_font("Userfont 00002").unwrap();
    assert!(one.exists() && !two.exists(), "the removed font's own file is deleted");
    let (db, loaded, _) = restart(&dir);
    assert_eq!(loaded.len(), 1);
    assert!(db.has_family("Userfont 00001") && !db.has_family("Userfont 00002"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The catalogue's text with `edit` applied to its JSON (what comes before it kept as it was), as
/// a hand edit or a damaged disk could leave it: still a catalogue to read.
fn edit_catalogue(dir: &Path, edit: impl FnOnce(&str) -> String) {
    let path = dir.join(catalog::CATALOG_FILE);
    let text = std::fs::read_to_string(&path).unwrap();
    let at = text.find('{').unwrap();
    let edited = format!("{}{}", &text[..at], edit(&text[at..]));
    assert_ne!(edited, text);
    std::fs::write(&path, edited).unwrap();
}

/// Where the words of a line set in `face` at 12 pt begin and end, in points, as layout places
/// them: shaped advances over the face's em.
fn word_positions(face: &super::super::FontFace) -> Vec<f64> {
    let width = |text: &str| crate::shape(face, text, &[], |c| c).iter().map(|g| f64::from(g.x_advance)).sum::<f64>() * 12.0 / face.upem;
    let mut x = 0.0;
    let mut at = Vec::new();
    for word in "Quiet fields and silver leaves".split(' ') {
        at.push(x);
        x += width(word);
        at.push(x);
        x += width(" ");
    }
    at
}

#[test]
fn a_cached_metric_unlike_the_font_never_reaches_layout() {
    // A catalogue that still reads as one but gives the font a tenth of its em: words set in the
    // font stand where the font itself puts them, at the first start after and at the next.
    let dir = temp_dir("metric");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    let eager = db();
    eager.install_font("a.ttf", &numbered(1)).unwrap();
    let reference = eager.face("Userfont 00001", "Italic");
    restart(&dir);
    edit_catalogue(&dir, |json| {
        let upem = number_after(json, "\"upem\":");
        json.replacen(&format!("\"upem\":{upem}"), &format!("\"upem\":{:?}", upem.parse::<f64>().unwrap() / 10.0), 1)
    });
    for _ in 0..2 {
        let (db, loaded, _) = restart(&dir);
        assert_eq!(loaded.len(), 1);
        let face = db.face("Userfont 00001", "Italic");
        assert_eq!((face.upem, face.ascent, face.descent), (reference.upem, reference.ascent, reference.descent));
        assert_eq!(word_positions(&face), word_positions(&reference));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Wait until the file system's clock is past when `path` last changed (file times can be coarse,
/// a few milliseconds), so a rewrite now comes later than the catalogue, as any restore does.
#[cfg(unix)]
fn after_last_change(path: &Path) {
    use std::os::unix::fs::MetadataExt;
    let changed = |p: &Path| std::fs::metadata(p).map(|m| (m.ctime(), m.ctime_nsec())).unwrap();
    let before = changed(path);
    let probe = path.with_extension("clock");
    for _ in 0..2000 {
        std::fs::write(&probe, b"").unwrap();
        if changed(&probe) > before {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let _ = std::fs::remove_file(&probe);
}

/// Write `bytes` over the font file at `path` in place keeping its size and modification time, as
/// a restore can.
#[cfg(unix)]
fn rewrite_keeping_size_and_time(path: &Path, bytes: &[u8]) {
    let meta = std::fs::metadata(path).unwrap();
    assert_eq!(meta.len(), bytes.len() as u64);
    after_last_change(path);
    std::fs::write(path, bytes).unwrap();
    std::fs::File::options().write(true).open(path).unwrap().set_modified(meta.modified().unwrap()).unwrap();
}

#[cfg(unix)]
#[test]
fn a_font_replaced_keeping_size_and_time_is_read_again() {
    let dir = temp_dir("same-stamp");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    restart(&dir);
    rewrite_keeping_size_and_time(&dir.join("a.ttf"), &numbered(2));
    let (db, loaded, skipped) = restart(&dir);
    assert_eq!((loaded.len(), skipped.len()), (1, 0));
    assert!(db.has_family("Userfont 00002") && !db.has_family("Userfont 00001"));
    assert_eq!(db.face("Userfont 00002", "Italic").family, "Userfont 00002");
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_font_damaged_keeping_size_and_time_is_skipped() {
    let dir = temp_dir("same-stamp-damaged");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    restart(&dir);
    // The signature kept, nothing else.
    let mut damaged = numbered(1);
    damaged[4..].fill(0);
    rewrite_keeping_size_and_time(&dir.join("a.ttf"), &damaged);
    let (db, loaded, skipped) = restart(&dir);
    assert_eq!(loaded.len(), 0);
    assert_eq!(skipped.iter().map(|(f, _)| f.as_str()).collect::<Vec<_>>(), ["a.ttf"]);
    assert_eq!(db.face("Userfont 00001", "Italic").family, super::super::FALLBACK_FAMILY);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_damaged_font_repaired_keeping_size_and_time_is_used() {
    let dir = temp_dir("repaired");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.ttf");
    let mut damaged = numbered(1);
    damaged[4..].fill(0);
    let when = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    for bytes in [damaged, numbered(1)] {
        std::fs::write(&path, bytes).unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(when).unwrap();
        restart(&dir);
    }
    let (db, loaded, skipped) = restart(&dir);
    assert_eq!((loaded.len(), skipped.len()), (1, 0), "{skipped:?}");
    assert_eq!(db.face("Userfont 00001", "Italic").family, "Userfont 00001");
    let _ = std::fs::remove_dir_all(&dir);
}

/// `font` (TrueType) with its `head` table's units per em set to `upem`: the same size, other
/// metrics.
#[cfg(windows)]
fn with_upem(font: &[u8], upem: u16) -> Vec<u8> {
    let n = u16::from_be_bytes([font[4], font[5]]) as usize;
    let head = (0..n).map(|i| &font[12 + i * 16..28 + i * 16]).find(|r| &r[..4] == b"head").unwrap();
    let at = u32::from_be_bytes(head[8..12].try_into().unwrap()) as usize + 18;
    let mut out = font.to_vec();
    out[at..at + 2].copy_from_slice(&upem.to_be_bytes());
    out
}

/// Windows keeps no status-change time: a font this start read itself (new since the catalogue)
/// and then rewritten in place, keeping its size and times, is checked when first used, so its
/// metrics come from the file as it is now.
#[cfg(windows)]
#[test]
fn a_font_read_at_start_then_rewritten_keeping_its_stamp_is_checked_when_first_used() {
    let dir = temp_dir("rewritten-after-scan");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("a.ttf");
    std::fs::write(&path, numbered(1)).unwrap();
    let modified = std::fs::metadata(&path).unwrap().modified().unwrap();
    let (db, loaded, _) = restart(&dir);
    assert_eq!(loaded.len(), 1);
    let rewritten = with_upem(&numbered(1), 2000);
    assert_eq!(rewritten.len() as u64, std::fs::metadata(&path).unwrap().len());
    std::fs::write(&path, &rewritten).unwrap();
    std::fs::File::options().write(true).open(&path).unwrap().set_modified(modified).unwrap();
    assert_eq!(db.face("Userfont 00001", "Italic").upem, 2000.0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_catalogue_write_leaves_another_writers_unfinished_file_alone() {
    // Another instance of the app is part-way through writing the catalogue (a shell holding the
    // temporary file open, half written) when this one writes it: each publishes only its own
    // whole file, and a reader finds a whole catalogue, old or new, throughout.
    use std::io::{BufRead, Write};
    let dir = temp_dir("two-writers");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    restart(&dir);
    let catalogue = dir.join(catalog::CATALOG_FILE);
    // What the other writer publishes: a whole catalogue (describing a.ttf only).
    let whole = dir.with_extension("whole");
    std::fs::copy(&catalogue, &whole).unwrap();
    let half = std::fs::metadata(&whole).unwrap().len() / 2;
    let theirs = dir.join(format!("{}.part", catalog::CATALOG_FILE));
    let script = r#"exec 3>"$1" && head -c "$2" "$3" >&3 && echo ready && read go && tail -c +"$(($2 + 1))" "$3" >&3 && exec 3>&- && mv "$1" "$4" && echo done"#;
    let mut other = std::process::Command::new("sh")
        .args(["-c", script, "other-writer"])
        .arg(&theirs)
        .arg(half.to_string())
        .arg(&whole)
        .arg(&catalogue)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut said = std::io::BufReader::new(other.stdout.take().unwrap());
    let mut line = String::new();
    said.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "ready");
    // This instance writes the catalogue meanwhile: a font was added.
    std::fs::write(dir.join("b.ttf"), numbered(2)).unwrap();
    assert_eq!(restart(&dir).1.len(), 2);
    assert_eq!(std::fs::metadata(&theirs).map(|m| m.len()).ok(), Some(half), "the other writer's file is left alone");
    let (db, loaded, _) = restart(&dir);
    assert_eq!((reads(&db), loaded.len()), (0, 2), "the whole of what this instance wrote");
    writeln!(other.stdin.take().unwrap(), "go").unwrap();
    line.clear();
    said.read_line(&mut line).unwrap();
    assert_eq!(line.trim(), "done");
    assert!(other.wait().unwrap().success());
    let (db, loaded, _) = restart(&dir);
    assert_eq!((reads(&db), loaded.len()), (1, 2), "the whole of what it wrote: b.ttf, which it didn't describe, is read");
    let _ = std::fs::remove_file(&whole);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Give the first face the catalogue in `dir` describes twice its ascent, in a catalogue that is
/// still whole (its digest made again), as a build describing faces another way could leave it.
fn double_first_ascent(dir: &Path) {
    edit_catalogue(dir, |json| {
        let ascent = number_after(json, "\"ascent\":");
        json.replacen(&format!("\"ascent\":{ascent}"), &format!("\"ascent\":{:?}", ascent.parse::<f64>().unwrap() * 2.0), 1)
    });
    catalog::reseal(dir);
}

/// Give the first font the catalogue in `dir` describes, [`numbered`] 1, the names of the Regular of
/// [`FAMILY`], in a catalogue that is still whole.
fn misname_first(dir: &Path) {
    edit_catalogue(dir, |json| json.replace("Userfont 00001", FAMILY).replacen("\"Italic\"", "\"Regular\"", 1));
    catalog::reseal(dir);
}

#[test]
fn a_whole_catalogue_unlike_a_file_is_corrected_when_the_font_is_first_used() {
    // A catalogue whose digest matches but whose entry doesn't fit its file: believed at start,
    // then the face is checked against the file before it is handed out, made again from it, and
    // the catalogue corrected.
    let dir = temp_dir("unfit");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    let eager = db();
    eager.install_font("a.ttf", &numbered(1)).unwrap();
    let reference = eager.face("Userfont 00001", "Italic");
    restart(&dir);
    double_first_ascent(&dir);
    let (db, loaded, _) = restart(&dir);
    assert_eq!((reads(&db), loaded.len()), (0, 1), "a whole catalogue is believed at start");
    let generation = db.generation();
    let face = db.face("Userfont 00001", "Italic");
    assert_eq!(described(&face), described(&reference));
    assert_eq!(reads(&db), 1);
    assert!(db.generation() > generation, "lookups made with the faces it replaced are made again");
    assert_eq!(db.user_fonts()[0].faces, [("Userfont 00001".to_string(), "Italic".to_string())]);
    // Corrected for the next start: listed without reading the file, then found fitting when
    // first handed out.
    let (db, loaded, _) = restart(&dir);
    assert_eq!((reads(&db), loaded.len()), (0, 1));
    let generation = db.generation();
    assert_eq!(db.face("Userfont 00001", "Italic").ascent, reference.ascent);
    assert_eq!((reads(&db), db.generation()), (1, generation));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn every_fallback_search_checks_a_catalogued_face() {
    // With only the added font loaded, each fallback search has to choose it: from a whole
    // catalogue that doubles its ascent, each hands out the face as the file has it.
    let dir = temp_dir("fallbacks");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    let eager = db();
    eager.install_font("a.ttf", &numbered(1)).unwrap();
    let reference = eager.face("Userfont 00001", "Italic");
    restart(&dir);
    double_first_ascent(&dir);
    let unlike = std::fs::read(dir.join(catalog::CATALOG_FILE)).unwrap();
    type Search = fn(&FontDb) -> Option<Arc<super::super::FontFace>>;
    let searches: [(&str, Search); 3] = [
        ("fallback_for", |db| db.fallback_for('a', u32::MAX)),
        ("fallback_for_run", |db| db.fallback_for_run(&['a', 'b'], u32::MAX, false, false)),
        ("fallback_for_diagram", |db| db.fallback_for_diagram(&['a', 'b'], u32::MAX, true)),
    ];
    for (search, pick) in searches {
        // Each search from the same catalogue: the one before it corrected the catalogue.
        std::fs::write(dir.join(catalog::CATALOG_FILE), &unlike).unwrap();
        let (db, loaded, _) = restart(&dir);
        assert_eq!(loaded.len(), 1);
        db.faces.write().unwrap().retain(|f| matches!(f.bytes, FontBytes::File(_)));
        let face = pick(&db).unwrap();
        assert_eq!((face.family.as_str(), face.ascent), ("Userfont 00001", reference.ascent), "{search}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_axis_style_is_made_from_a_checked_face() {
    // A whole catalogue that gives a variable font's Black instance another weight: a style at
    // other axis values made from it (`Black {opsz:12}`) has the weight and location the file
    // gives that instance.
    let dir = temp_dir("axis-style");
    std::fs::create_dir_all(&dir).unwrap();
    let font = with_named_instances(&renamed("SourceSans3-Regular.ttf", "Userfont Vars"), "Userfont Vars", &[("Light", 300), ("Black", 900)]);
    std::fs::write(dir.join("vars.ttf"), &font).unwrap();
    let eager = db();
    eager.install_font("vars.ttf", &font).unwrap();
    let reference = eager.face("Userfont Vars", "Black {opsz:12}");
    restart(&dir);
    // The Black instance's `wght` coordinate, 900, made 100, and the digest made again.
    edit_catalogue(&dir, |json| json.replacen("[[119,103,104,116],900.0]", "[[119,103,104,116],100.0]", 1));
    catalog::reseal(&dir);
    let (db, loaded, _) = restart(&dir);
    assert_eq!(loaded.len(), 1);
    let face = db.face("Userfont Vars", "Black {opsz:12}");
    assert_eq!((face.weight, &face.coords), (reference.weight, &reference.coords));
    // Made after the check, so no later correction takes it out of the face list.
    db.face("Userfont Vars", "Black");
    assert!(db.read_faces().iter().any(|f| f.id == face.id));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_catalogue_write_that_never_finished_is_cleared_away_later() {
    let dir = temp_dir("abandoned");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    let old = dir.join(format!("{}.1-0.part", catalog::CATALOG_FILE));
    let young = dir.join(format!("{}.2-0.part", catalog::CATALOG_FILE));
    let others = ["-notes.part", ".part", ".1-b.part", ".a-0.part", ".+1-0.part", ".1-00.part", ".4294967296-0.part"]
        .map(|end| dir.join(format!("{}{end}", catalog::CATALOG_FILE)));
    for path in [&old, &young].into_iter().chain(&others) {
        std::fs::write(path, b"{\"format\"").unwrap();
    }
    let hours_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(2 * 60 * 60);
    for path in [&old].into_iter().chain(&others) {
        std::fs::File::options().write(true).open(path).unwrap().set_modified(hours_ago).unwrap();
    }
    assert_eq!(restart(&dir).1.len(), 1);
    assert!(!old.exists(), "left by a writer that stopped long ago");
    assert!(young.exists(), "another writer may still be writing it");
    for path in others {
        assert!(path.exists(), "{} isn't a name a catalogue write uses", path.display());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// `font` (TrueType) mapping `n` characters no other font maps, each apart from the next: every
/// second one from U+50000.
fn mapping_apart(font: &[u8], n: u32) -> Vec<u8> {
    let mut cmap = Vec::new();
    // One subtable (Windows, full Unicode) in format 12, with a group for each character.
    for v in [0u16, 1, 3, 10, 0, 12, 12, 0] {
        cmap.extend_from_slice(&v.to_be_bytes());
    }
    for v in [16 + 12 * n, 0, n] {
        cmap.extend_from_slice(&v.to_be_bytes());
    }
    for c in (0..n).map(|i| 0x5_0000 + 2 * i) {
        for v in [c, c, 1] {
            cmap.extend_from_slice(&v.to_be_bytes());
        }
    }
    let t: Vec<([u8; 4], Vec<u8>)> = tables(font).into_iter().map(|(tag, data)| (tag, if tag == *b"cmap" { cmap.clone() } else { data })).collect();
    super::super::mini_font(&t)
}

#[test]
fn a_font_mapping_more_separate_characters_than_are_indexed_is_a_fallback_for_them_all() {
    let dir = temp_dir("apart");
    std::fs::create_dir_all(&dir).unwrap();
    let n = u32::try_from(super::super::Coverage::MAX_RANGES).unwrap() + 2;
    std::fs::write(dir.join("a.ttf"), mapping_apart(&numbered(1), n)).unwrap();
    restart(&dir);
    let (db, loaded, _) = restart(&dir);
    assert_eq!(loaded.len(), 1);
    let fallback = |i: u32| db.fallback_for(char::from_u32(0x5_0000 + i).unwrap(), u32::MAX).map(|f| f.family.clone());
    for i in [0, 2 * (n - 1)] {
        assert_eq!(fallback(i).as_deref(), Some("Userfont 00001"), "the character {i} after the first");
        assert_eq!(fallback(i + 1), None);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_web_font_named_as_a_plain_one_is_a_fallback_before_it_is_first_used() {
    // A WOFF or WOFF2 file put in the folder by hand as `a.ttf`: a fallback search has to unpack
    // it to see what it maps, and keeps none of it until it is the font chosen.
    let regular = renamed("SourceSans3-Regular.ttf", FAMILY);
    // Read as a plain font's, the directory of this one would give a `cmap` that isn't there.
    let mut opentype = renamed_from("Inter-Regular.ttf", "Inter", "Ufont");
    opentype[..4].copy_from_slice(b"OTTO");
    for (kind, family, packed) in [("woff", FAMILY, woff1(&regular)), ("woff2", FAMILY, woff2(&regular)), ("otto", "Ufont", woff1(&opentype))] {
        let dir = temp_dir(&format!("web-{kind}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ttf"), packed).unwrap();
        restart(&dir);
        let (db, loaded, _) = restart(&dir);
        assert_eq!(loaded.len(), 1);
        db.faces.write().unwrap().retain(|f| matches!(f.bytes, FontBytes::File(_)));
        assert!(db.fallback_for('中', u32::MAX).is_none());
        assert_eq!(db.loaded_font_bytes(), 0, "{kind}");
        assert_eq!(db.fallback_for('a', u32::MAX).map(|f| f.family.clone()).as_deref(), Some(family), "{kind}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_preview_has_the_coordinates_its_file_gives() {
    // A whole catalogue that puts a variable font's Light instance elsewhere on its axis: the
    // preview is the instance as the file has it, and the catalogue is corrected.
    let dir = temp_dir("preview-unfit");
    std::fs::create_dir_all(&dir).unwrap();
    let font = with_named_instances(&renamed("SourceSans3-Regular.ttf", "Userfont Vars"), "Userfont Vars", &[("Black", 900), ("Light", 300)]);
    std::fs::write(dir.join("vars.ttf"), &font).unwrap();
    restart(&dir);
    edit_catalogue(&dir, |json| json.replacen("[[119,103,104,116],300.0]", "[[119,103,104,116],100.0]", 1));
    catalog::reseal(&dir);
    let light = [(*b"wght", 300.0_f32)];
    assert_eq!(restart(&dir).0.preview_face("Userfont Vars").unwrap().coords, light);
    assert_eq!(restart(&dir).0.find("Userfont Vars", "Light").unwrap().coords, light, "as the next start lists it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_font_removed_while_its_file_is_checked_stays_removed() {
    let dir = temp_dir("removed-meanwhile");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    restart(&dir);
    let (db, _, _) = restart(&dir);
    // A lookup has chosen the face and read its file. Before it has compared the two, the file is
    // deleted and the font removed (with the file there, the removal would wait for that).
    let face = db.find("Userfont 00001", "Italic").unwrap();
    assert!(!face.data().is_empty());
    std::fs::remove_file(dir.join("a.ttf")).unwrap();
    db.remove_user_font("Userfont 00001").unwrap();
    assert!(!db.checked(&face));
    assert!(!db.is_loaded("Userfont 00001"));
    assert!(catalog::read(&dir).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_catalogue_too_large_to_be_read_back_is_not_kept() {
    // A font with more faces than the catalogue has room for (its limit is lower in tests) joins
    // one it describes: that description stays, so later starts read only the font that joined.
    let dir = temp_dir("too-large");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    restart(&dir);
    let styles: Vec<String> = (0..200).map(|i| format!("Style {i}")).collect();
    let instances: Vec<(&str, u16)> = styles.iter().map(|s| (s.as_str(), 400)).collect();
    let vars = with_named_instances(&renamed("SourceSans3-Regular.ttf", "Userfont Vars"), "Userfont Vars", &instances);
    std::fs::write(dir.join("vars.ttf"), vars).unwrap();
    for start in 1..=2 {
        let (db, loaded, _) = restart(&dir);
        assert_eq!((reads(&db), loaded.len()), (1, 2), "start {start}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Have the font file at `path` rewritten with `bytes` as `db` next reads a font file.
fn rewrite_as_it_reads(db: &FontDb, path: &Path, bytes: Vec<u8>) {
    let path = path.to_path_buf();
    *db.files.read_hook.lock().unwrap() = Some(Box::new(move || std::fs::write(&path, &bytes).unwrap()));
}

#[test]
fn a_font_rewritten_before_or_as_it_is_first_read_waits_for_the_next_start() {
    // Another font is written over the file since the start, or just as the file, found to be the
    // one listed, is read: it isn't used for the font listed, nor listed itself until then.
    for as_read in [false, true] {
        let dir = temp_dir(&format!("rewritten-{as_read}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
        restart(&dir);
        let (db, _, _) = restart(&dir);
        let other = renamed("SourceSans3-Bold.ttf", "Replaced Sans");
        if as_read {
            rewrite_as_it_reads(&db, &dir.join("a.ttf"), other);
        } else {
            std::fs::write(dir.join("a.ttf"), other).unwrap();
        }
        assert_eq!(db.face("Userfont 00001", "Italic").family, super::super::FALLBACK_FAMILY);
        assert!(db.user_fonts().is_empty(), "as it is read: {as_read}");
        assert_eq!(restart(&dir).0.face("Replaced Sans", "Bold").family, "Replaced Sans");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_font_rewritten_before_a_start_reads_it_is_listed_as_it_was_read() {
    // The start has looked at both files' sizes and times when, as it reads the first, another font
    // is written over the second: the description it makes of that one goes with the file it read,
    // so the font can be used at once.
    let dir = temp_dir("rewritten-at-start");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    std::fs::write(dir.join("b.ttf"), numbered(2)).unwrap();
    let db = db();
    rewrite_as_it_reads(&db, &dir.join("b.ttf"), renamed("SourceSans3-Bold.ttf", "Replaced Sans"));
    assert_eq!(db.load_user_fonts(&dir).0.len(), 2);
    assert_eq!(db.face("Replaced Sans", "Bold").family, "Replaced Sans");
    assert_eq!(reads(&restart(&dir).0), 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn removing_a_family_deletes_no_file_that_holds_another() {
    // A whole catalogue that gives the fonts of two files the names of a third font, as files
    // rewritten in place can leave it on Windows: asked to remove that font, the database finds
    // what the files hold and deletes neither.
    let dir = temp_dir("removed-unfit");
    std::fs::create_dir_all(&dir).unwrap();
    let paths = [1, 2].map(|n| dir.join(format!("u{n}.ttf")));
    for (path, n) in paths.iter().zip([1, 2]) {
        std::fs::write(path, numbered(n)).unwrap();
    }
    restart(&dir);
    edit_catalogue(&dir, |json| json.replace("Userfont 00001", "Userfont 00003").replace("Userfont 00002", "Userfont 00003"));
    catalog::reseal(&dir);
    let (db, _, _) = restart(&dir);
    assert!(db.has_family("Userfont 00003"), "a whole catalogue is believed at start");
    let removed = db.remove_user_font("Userfont 00003");
    assert!(paths.iter().all(|p| p.exists()), "{removed:?}");
    assert_eq!(removed, Err(UserFontError::NotUserFont("Userfont 00003".into())));
    // A file goes with the font it holds.
    db.remove_user_font("Userfont 00001").unwrap();
    assert!(!paths[0].exists() && paths[1].exists());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Exchange the folders `a` and `b`. The files in them keep their stamps.
fn exchange(a: &Path, b: &Path) {
    let aside = a.with_extension("aside");
    for (from, to) in [(a, aside.as_path()), (b, a), (aside.as_path(), b)] {
        std::fs::rename(from, to).unwrap();
    }
}

/// The font folder `name` and another, each with a Regular and a Bold in one file: they differ in
/// that the other's Bold maps U+50002 too.
fn with_another_map(name: &str) -> (PathBuf, PathBuf) {
    let (dir, other) = (temp_dir(name), temp_dir(&format!("{name}-other")));
    for (folder, n) in [(&dir, 1), (&other, 2)] {
        std::fs::create_dir_all(folder).unwrap();
        let faces = [("SourceSans3-Regular.ttf", 1), ("SourceSans3-Bold.ttf", n)].map(|(f, n)| mapping_apart(&renamed(f, FAMILY), n));
        std::fs::write(folder.join("a.ttc"), super::super::tests::sysfonts::collection(&faces)).unwrap();
    }
    restart(&dir);
    (dir, other)
}

#[test]
fn a_font_read_whole_is_a_fallback_for_what_it_maps() {
    // A fallback search reads a face's character map before the font's file is read whole, and
    // finds other contents there under the same stamp, as before a rewrite in place that Windows
    // can't tell (here another folder is in the font folder's place meanwhile). Once a face of the
    // file is used, each is a fallback for the characters that it maps in the file as read.
    let (dir, before) = with_another_map("map");
    for changed in [false, true] {
        let (db, _, _) = restart(&dir);
        let bold = db.find(FAMILY, "Bold").unwrap();
        if changed {
            let (dir, before) = (dir.clone(), before.clone());
            *db.files.read_hook.lock().unwrap() = Some(Box::new(move || exchange(&dir, &before)));
        }
        assert_eq!(bold.covers('\u{50002}'), changed);
        if changed {
            exchange(&dir, &before);
        }
        db.face(FAMILY, "Regular");
        assert!(db.fallback_for('\u{50002}', u32::MAX).is_none(), "the file read maps no such character");
        assert_eq!(db.find(FAMILY, "Bold").unwrap().id() == bold.id(), !changed, "faces that fit stay");
    }
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&before);
}

#[test]
fn a_font_read_whole_during_a_search_is_a_fallback_for_what_it_maps() {
    // As above, but the font's file is read whole and checked while the search, which has found the
    // stamp to be the one listed, has yet to read the map. The search goes on 200 ms after the file
    // was read, or once the check has ended: one that waits for the search is still at it then.
    let (dir, before) = with_another_map("map-meanwhile");
    let (db, _, _) = restart(&dir);
    let bold = db.find(FAMILY, "Bold").unwrap();
    let (searching, begun) = std::sync::mpsc::channel();
    let (checked, ended) = std::sync::mpsc::channel();
    let (face, from, to) = (bold.clone(), dir.clone(), before.clone());
    *db.files.read_hook.lock().unwrap() = Some(Box::new(move || {
        searching.send(()).unwrap();
        let ended_in = |ms| ended.recv_timeout(std::time::Duration::from_millis(ms)).is_ok();
        while !matches!(&face.bytes, FontBytes::File(file) if file.loaded()) && !ended_in(1) {}
        ended_in(200);
        exchange(&from, &to);
    }));
    let search = std::thread::spawn(move || bold.covers('\u{50002}'));
    begun.recv().unwrap();
    db.face(FAMILY, "Regular");
    let _ = checked.send(());
    assert!(search.join().unwrap(), "it has read the other map");
    exchange(&dir, &before);
    let fallback = ['\u{50000}', '\u{50002}'].map(|c| db.fallback_for(c, u32::MAX).is_some());
    assert_eq!(fallback, [true, false], "as the file that was read maps them");
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_dir_all(&before);
}

#[test]
fn a_collection_face_is_a_fallback_for_its_own_characters_after_one_that_cannot_be_read() {
    // The collection puts its first face past the end of the file: the font added has the other
    // two, whose character maps differ.
    let dir = temp_dir("cut-collection");
    std::fs::create_dir_all(&dir).unwrap();
    let faces = [("SourceSans3-It.ttf", 1), ("SourceSans3-Regular.ttf", 2), ("SourceSans3-Bold.ttf", 1)];
    let mut collection = super::super::tests::sysfonts::collection(&faces.map(|(f, n)| mapping_apart(&renamed(f, FAMILY), n)));
    collection[12..16].copy_from_slice(&u32::MAX.to_be_bytes());
    std::fs::write(dir.join("a.ttc"), collection).unwrap();
    restart(&dir);
    let (db, _, _) = restart(&dir);
    assert_eq!(db.styles(FAMILY), ["Regular", "Bold"]);
    let fallback = db.fallback_for('\u{50002}', u32::MAX);
    assert_eq!(fallback.map(|f| f.style.clone()).as_deref(), Some("Regular"), "the one face that maps it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn faces_left_out_for_one_described_wrongly_are_listed_once_that_is_corrected() {
    // A whole catalogue gives a.ttf's font the names of a face in another file, alone there or
    // beside a Bold, which is left out as a duplicate. Once a.ttf is found to hold another font,
    // those names find the face left out, and its file is one font with all its faces, before one
    // that was added since the start.
    let [regular, bold] = ["SourceSans3-Regular.ttf", "SourceSans3-Bold.ttf"].map(|f| renamed(f, FAMILY));
    for (file, bytes, faces) in [("b.ttf", regular.clone(), 1), ("b.ttc", super::super::tests::sysfonts::collection(&[regular, bold]), 2)] {
        let dir = temp_dir(&format!("left-out-{faces}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
        std::fs::write(dir.join(file), bytes).unwrap();
        // Two files of one font: removing it takes the first, and the second stays left out.
        for twin in ["c.ttf", "d.ttf"] {
            std::fs::write(dir.join(twin), numbered(2)).unwrap();
        }
        restart(&dir);
        misname_first(&dir);
        let (db, _, _) = restart(&dir);
        db.remove_user_font("Userfont 00002").unwrap();
        db.install_font("added.ttf", &numbered(3)).unwrap();
        let face = db.face(FAMILY, "Regular");
        assert_eq!((face.family.as_str(), face.style.as_str()), (FAMILY, "Regular"), "{file}");
        let listed: Vec<(String, usize)> = db.user_fonts().into_iter().map(|u| (u.file, u.faces.len())).collect();
        assert_eq!(listed, [("a.ttf".to_string(), 1), (file.to_string(), faces), ("added.ttf".to_string(), 1)]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Only b and c cover U+50000, at the same rank. The catalogue gives a the names of b's Regular.
fn tied_fallbacks(file: &str, b: Vec<u8>) -> (PathBuf, FontDb) {
    let dir = temp_dir(&format!("tied-{file}"));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    std::fs::write(dir.join(file), b).unwrap();
    std::fs::write(dir.join("c.ttf"), mapping_apart(&renamed("SourceSans3-Regular.ttf", "Userfont Coll"), 1)).unwrap();
    restart(&dir);
    misname_first(&dir);
    let (db, _, _) = restart(&dir);
    assert_eq!(reads(&db), 0);
    (dir, db)
}

fn tied_family(db: &FontDb) -> String {
    db.fallback_for('\u{50000}', u32::MAX).unwrap().family.clone()
}

#[test]
fn a_recovered_file_keeps_its_place_in_fallback_order() {
    let (dir, db) = tied_fallbacks("b.ttf", mapping_apart(&renamed("SourceSans3-Regular.ttf", FAMILY), 1));
    // Cache the choice made while b was left out.
    assert_eq!(tied_family(&db), "Userfont Coll");
    assert_eq!(db.face(FAMILY, "Regular").family, FAMILY);
    let (clean, _, _) = restart(&dir);
    assert_eq!(tied_family(&clean), FAMILY);
    assert_eq!(tied_family(&db), tied_family(&clean));
    assert_eq!(order(&db), order(&clean));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_recovered_style_keeps_its_place_in_a_collection_in_use() {
    let regular = mapping_apart(&renamed("SourceSans3-Regular.ttf", FAMILY), 1);
    let bold = renamed("SourceSans3-Bold.ttf", FAMILY);
    let (dir, db) = tied_fallbacks("b.ttc", super::super::tests::sysfonts::collection(&[regular, bold]));
    let bold = db.face(FAMILY, "Bold");
    let regular = db.face(FAMILY, "Regular");
    assert_eq!(regular.style, "Regular");
    assert_eq!(tied_family(&db), tied_family(&restart(&dir).0));
    let collection = &db.user_fonts()[1];
    assert_eq!(collection.face_ids, [regular.id(), bold.id()]);
    assert_eq!(collection.faces, [(FAMILY.into(), "Regular".into()), (FAMILY.into(), "Bold".into())]);
    assert!(Arc::ptr_eq(&bold, &db.face(FAMILY, "Bold")));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_corrected_while_another_has_its_names_comes_back_in_its_place() {
    // The catalogue gives a another name, and a's own name to c. a is looked up first: as c still has
    // the name, a is left out, or in a collection listed without that face. Once c is found to hold
    // another font, a is listed before b again, with all its faces.
    let [own, beside, b, c] = [FAMILY, "Userfont Coll", "Userfont Bbbb", "Userfont Cccc"].map(|f| renamed("SourceSans3-Regular.ttf", f));
    let both = super::super::tests::sysfonts::collection(&[beside, own.clone()]);
    for (file, a) in [("a.ttf", own), ("a.ttc", both)] {
        let dir = temp_dir(&format!("back-{file}"));
        std::fs::create_dir_all(&dir).unwrap();
        for (file, font) in [(file, &a), ("b.ttf", &b), ("c.ttf", &c)] {
            std::fs::write(dir.join(file), font).unwrap();
        }
        restart(&dir);
        edit_catalogue(&dir, |json| json.replace(FAMILY, "Userfont Aaaa").replace("Userfont Cccc", FAMILY));
        catalog::reseal(&dir);
        let (db, _, _) = restart(&dir);
        db.face("Userfont Aaaa", "Regular");
        assert_eq!(db.face(FAMILY, "Regular").family, FAMILY);
        assert_eq!(order(&db), order(&restart(&dir).0));
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_provisional_duplicate_cannot_cost_an_earlier_font_its_place_at_the_limit() {
    let dir = temp_dir("disputed-place");
    std::fs::create_dir_all(&dir).unwrap();
    let regular = renamed("SourceSans3-Regular.ttf", FAMILY);
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    std::fs::write(dir.join("b.ttf"), &regular).unwrap();
    std::fs::write(dir.join("c.ttf"), numbered(3)).unwrap();
    std::fs::write(dir.join("d.ttf"), numbered(4)).unwrap();
    restart(&dir);
    let (clean, _, overflow) = restart_with_room(&dir, 3);
    assert_eq!(overflow, [("d.ttf".to_string(), UserFontError::TooMany.to_string())]);
    assert_eq!(reads(&clean), 0, "overflow alone needs no font bytes");
    // The catalogue gives a the names of b, and c the ones that a turns out to have.
    misname_first(&dir);
    edit_catalogue(&dir, |json| json.replace("Userfont 00003", "Userfont 00001"));
    catalog::reseal(&dir);
    let (db, _, skipped) = restart_with_room(&dir, 3);
    assert_eq!((order(&db), skipped), (order(&clean), overflow));
    assert_eq!(db.loaded_font_bytes(), 0, "checking a duplicate need not keep its bytes");
    assert_eq!(db.face(FAMILY, "Regular").family, FAMILY);
    assert_eq!(order(&db), order(&clean));
    // A genuine duplicate still leaves a place for d.
    std::fs::write(dir.join("a.ttf"), regular).unwrap();
    restart(&dir);
    let (db, _, skipped) = restart_with_room(&dir, 3);
    assert_eq!(order(&db).0, ["a.ttf", "c.ttf", "d.ttf"]);
    assert_eq!(skipped, [("b.ttf".to_string(), UserFontError::AlreadyAvailable(vec![FAMILY.into()]).to_string())]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_refused_for_the_limit_is_listed_whole_once_a_place_is_free() {
    // a has the last place, and b.ttc the same Regular and a Bold. a is gone when it is first used.
    let dir = temp_dir("freed-place");
    std::fs::create_dir_all(&dir).unwrap();
    let faces = ["SourceSans3-Regular.ttf", "SourceSans3-Bold.ttf"].map(|f| renamed(f, FAMILY));
    std::fs::write(dir.join("a.ttf"), &faces[0]).unwrap();
    std::fs::write(dir.join("b.ttc"), super::super::tests::sysfonts::collection(&faces)).unwrap();
    restart(&dir);
    let (db, _, _) = restart_with_room(&dir, 1);
    std::fs::remove_file(dir.join("a.ttf")).unwrap();
    assert_eq!(db.face(FAMILY, "Regular").family, FAMILY);
    assert_eq!(order(&db), order(&restart(&dir).0));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_font_in_use_keeps_what_was_read_when_a_face_left_out_joins_it() {
    // As above, but the Bold beside the face left out is in use, so that b.ttc has been read and
    // checked, and since then it was deleted: both are drawn from what was read. Also when b.ttc's
    // own entry was wrong, so that its faces were made again from the file.
    let faces = ["SourceSans3-Regular.ttf", "SourceSans3-Bold.ttf"].map(|f| renamed(f, FAMILY));
    let both = super::super::tests::sysfonts::collection(&faces);
    let whole = check_faces(FontBytes::Owned(Arc::new(both.clone()))).unwrap();
    for made_again in [false, true] {
        let dir = temp_dir(&format!("in-use-{made_again}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
        std::fs::write(dir.join("b.ttc"), &both).unwrap();
        restart(&dir);
        misname_first(&dir);
        if made_again {
            edit_catalogue(&dir, |json| json.replacen("\"weight\":700.0", "\"weight\":600.0", 1));
            catalog::reseal(&dir);
        }
        let (db, _, _) = restart(&dir);
        assert_eq!(db.face(FAMILY, "Bold").weight, 700.0);
        std::fs::remove_file(dir.join("b.ttc")).unwrap();
        for made in &whole {
            assert_eq!(described(&db.face(FAMILY, &made.style)), described(made), "made again: {made_again}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_font_is_refused_only_for_one_that_is_there() {
    // A whole catalogue gives a.ttf's font the names of one that the user adds, or that a document
    // embeds. It is added, as a.ttf is found to hold another font, and refused once it is there.
    let regular = renamed("SourceSans3-Regular.ttf", FAMILY);
    type Add = fn(&FontDb, &[u8]) -> bool;
    let ways: [(&str, Add); 2] = [
        ("added", |db, font| db.install_font("b.ttf", font).is_ok()),
        ("embedded", |db, font| db.add_document_fonts(vec![(font.to_vec(), FAMILY.to_string())]) == 1),
    ];
    for (way, add) in ways {
        let dir = temp_dir(&format!("refused-{way}"));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
        restart(&dir);
        misname_first(&dir);
        let (db, _, _) = restart(&dir);
        assert_eq!([add(&db, &regular), add(&db, &regular)], [true, false], "{way}");
        assert_eq!(db.face(FAMILY, "Regular").family, FAMILY);
        assert_eq!(db.user_fonts()[0].families(), ["Userfont 00001"]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_font_removed_while_another_is_corrected_is_not_listed_again() {
    // A whole catalogue gives a.ttf's font the names of one of the two in b.ttc, which is left out.
    // The other is removed, and b.ttc with it. As the file is deleted, a lookup on another thread
    // finds that a.ttf holds another font, so that the names it had are free.
    let dir = temp_dir("removed-corrected");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    let both = [FAMILY, "Userfont Coll"].map(|family| renamed("SourceSans3-Regular.ttf", family));
    std::fs::write(dir.join("b.ttc"), super::super::tests::sysfonts::collection(&both)).unwrap();
    restart(&dir);
    misname_first(&dir);
    let db = Arc::new(restart(&dir).0);
    let mut lookup = None;
    db.remove_user_font_with("Userfont Coll", |path| {
        let (meanwhile, before) = (db.clone(), reads(&db));
        let looking = std::thread::spawn(move || meanwhile.face(FAMILY, "Regular"));
        // It has a.ttf read, and then it needs the list that the removal holds.
        while reads(&db) == before && !looking.is_finished() {
            std::thread::yield_now();
        }
        lookup = Some(looking);
        std::fs::remove_file(path)
    })
    .unwrap();
    assert_eq!(lookup.unwrap().join().unwrap().family, super::super::FALLBACK_FAMILY);
    let listed: Vec<(String, Vec<String>)> = db.user_fonts().into_iter().map(|u| (u.file.clone(), u.families())).collect();
    assert_eq!(listed, [("a.ttf".to_string(), vec!["Userfont 00001".to_string()])]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn a_named_pipe_in_a_files_place_is_not_waited_on() {
    // Opening a named pipe waits until something opens it for writing. Here that comes after 10 s,
    // so that a fallback search, a font lookup or a start that waits for it fails the test and
    // doesn't hang it.
    let dir = temp_dir("pipe");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.ttf"), numbered(1)).unwrap();
    restart(&dir);
    let [(searching, ..), (db, ..)] = [restart(&dir), restart(&dir)];
    let written = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (at, writing) = (dir.clone(), written.clone());
    let pipe_at = move |file: &str| {
        let (path, written) = (at.join(file), writing.clone());
        std::fs::remove_file(&path).unwrap();
        let _ = std::process::Command::new("mkfifo").arg(&path).status();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(10));
            written.store(true, Ordering::Release);
            let _ = std::fs::OpenOptions::new().write(true).open(path);
        });
    };
    // It comes when a search has just found the file's stamp to be the one listed.
    let meanwhile = pipe_at.clone();
    *searching.files.read_hook.lock().unwrap() = Some(Box::new(move || meanwhile("a.ttf")));
    assert!(searching.fallback_for('\u{50000}', u32::MAX).is_none());
    if !dir.join("a.ttf").exists() {
        let _ = std::fs::remove_dir_all(&dir);
        eprintln!("mkfifo unavailable; skipping");
        return;
    }
    assert!(!written.load(Ordering::Acquire), "the search waited");
    assert_eq!(db.face("Userfont 00001", "Italic").family, super::super::FALLBACK_FAMILY);
    assert!(!written.load(Ordering::Acquire), "the lookup waited");
    pipe_at(catalog::CATALOG_FILE);
    restart(&dir);
    assert!(!written.load(Ordering::Acquire), "the start waited");
    let _ = std::fs::remove_dir_all(&dir);
}
