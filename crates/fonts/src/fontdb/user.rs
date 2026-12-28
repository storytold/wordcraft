//! Fonts an end user adds at run time, without rebuilding (#582).
//!
//! The bundled faces (and the system fonts) stay the baseline: a user font only adds faces, never
//! replaces one (a face whose family and style are already loaded is skipped), so documents that
//! don't name it keep their metrics. A file is checked before anything is added: its size is
//! capped, WOFF and WOFF2 are unwrapped, and every face must parse and map characters.
//!
//! Desktop: [`FontDb::load_user_fonts`] names a folder (the app's `fonts` folder); the fonts there
//! are listed at start-up from the folder's catalogue ([`catalog`]), each read when a document
//! first uses it, and each font added later is copied there (unwrapped from WOFF/WOFF2). Without
//! a folder (the web, tests, `WORDCRAFT_NO_PREFS`) added fonts last for the session; the web
//! shell keeps them in the browser itself.

#[cfg(not(target_arch = "wasm32"))]
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use skrifa::MetadataProvider;
use skrifa::raw::FileRef;

use super::{FontBytes, FontDb, enumerate_faces, make_face};

/// Largest font file accepted (as given: TTF, OTF, TTC, WOFF or WOFF2).
pub const MAX_FONT_FILE_BYTES: usize = 50 << 20;
/// Largest font a WOFF/WOFF2 file may unwrap to.
const MAX_DECODED_BYTES: usize = 128 << 20;
/// Most faces one file may add (collections, variable fonts' named instances).
const MAX_FACES_PER_FILE: usize = 256;
/// Most user fonts at once.
const MAX_USER_FONTS: usize = 1000;
/// File extensions [`FontDb::load_user_fonts`] reads (fonts are stored unwrapped).
#[cfg(not(target_arch = "wasm32"))]
const STORED_EXTS: &[&str] = &["ttf", "otf", "ttc", "otc"];
/// Extensions a font file the user picks or drops may have.
pub const FONT_FILE_EXTS: &[&str] = &["ttf", "otf", "ttc", "otc", "woff", "woff2"];

/// Is `name` (a file name or path) named like a font file?
pub fn is_font_file_name(name: &str) -> bool {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    ext.is_some_and(|e| FONT_FILE_EXTS.contains(&e.as_str()))
}

/// Why a font couldn't be added or removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UserFontError {
    Empty,
    TooLarge {
        bytes: usize,
    },
    /// Not a font file this reads (TrueType, OpenType, collections, WOFF, WOFF2).
    NotAFont,
    /// A WOFF/WOFF2 file that couldn't be unwrapped.
    BadWebFont(String),
    /// A font file that doesn't parse, or has no usable face.
    Unusable(String),
    /// Every face in the file is already available.
    AlreadyAvailable(Vec<String>),
    TooMany,
    /// The family isn't one the user added (bundled and system fonts can't be removed).
    NotUserFont(String),
    /// At least one file couldn't be deleted. `removed` contains only committed removals.
    RemoveFailed {
        removed: Vec<UserFont>,
        warning: String,
    },
}

impl std::fmt::Display for UserFontError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UserFontError::Empty => write!(f, "the font file is empty"),
            UserFontError::TooLarge { bytes } => {
                write!(
                    f,
                    "the font is too large ({} MB; file limit {} MB, unpacked limit {} MB)",
                    bytes.div_ceil(1 << 20),
                    MAX_FONT_FILE_BYTES >> 20,
                    MAX_DECODED_BYTES >> 20
                )
            }
            UserFontError::NotAFont => write!(f, "not a font file (TrueType, OpenType, TTC, WOFF or WOFF2)"),
            UserFontError::BadWebFont(e) => write!(f, "the web font couldn't be read: {e}"),
            UserFontError::Unusable(e) => write!(f, "the font couldn't be read: {e}"),
            UserFontError::AlreadyAvailable(families) => write!(f, "already available: {}", families.join(", ")),
            UserFontError::TooMany => write!(f, "too many added fonts (at most {MAX_USER_FONTS}); remove some first"),
            UserFontError::NotUserFont(family) => write!(f, "{family:?} isn't a font you added"),
            UserFontError::RemoveFailed { warning, .. } => f.write_str(warning),
        }
    }
}

impl std::error::Error for UserFontError {}

/// A font file the user added.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserFont {
    /// Its file name in the user font folder (unique among the user fonts), also the key the web
    /// shell stores it under.
    pub file: String,
    /// The faces it added: (typographic family, style).
    pub faces: Vec<(String, String)>,
    /// Where it is stored (desktop); `None` when it lasts for the session only.
    pub path: Option<PathBuf>,
    face_ids: Vec<u32>,
}

impl UserFont {
    /// The families it added (typographic names, in file order, each once).
    pub fn families(&self) -> Vec<String> {
        let mut v: Vec<String> = Vec::new();
        for (family, _) in &self.faces {
            if !v.iter().any(|f| f.eq_ignore_ascii_case(family)) {
                v.push(family.clone());
            }
        }
        v
    }
}

/// What [`FontDb::install_font`] did.
#[derive(Clone, Debug, PartialEq)]
pub struct Installed {
    pub font: UserFont,
    /// The font was added for this session but couldn't be stored for the next one.
    pub warning: Option<String>,
}

#[derive(Default)]
pub(super) struct UserFonts {
    fonts: Vec<UserFont>,
    dir: Option<PathBuf>,
    /// The folder's catalogue, as kept in it.
    #[cfg(not(target_arch = "wasm32"))]
    entries: Vec<catalog::Entry>,
}

/// The kind of font file `bytes` holds, from its signature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FontFormat {
    TrueType,
    OpenType,
    Collection,
    Woff,
    Woff2,
}

pub fn sniff(bytes: &[u8]) -> Option<FontFormat> {
    match bytes.get(..4)? {
        [0, 1, 0, 0] | b"true" | b"typ1" => Some(FontFormat::TrueType),
        b"OTTO" => Some(FontFormat::OpenType),
        b"ttcf" => Some(FontFormat::Collection),
        b"wOFF" => Some(FontFormat::Woff),
        b"wOF2" => Some(FontFormat::Woff2),
        _ => None,
    }
}

/// The font file in `bytes` as plain OpenType (TTF/OTF/TTC) bytes: WOFF and WOFF2 are unwrapped.
/// Checks the size and the signature only; [`FontDb::install_font`] checks the faces.
pub fn decode_font_file(bytes: &[u8]) -> Result<Vec<u8>, UserFontError> {
    if bytes.is_empty() {
        return Err(UserFontError::Empty);
    }
    if bytes.len() > MAX_FONT_FILE_BYTES {
        return Err(UserFontError::TooLarge { bytes: bytes.len() });
    }
    let decoded = match sniff(bytes).ok_or(UserFontError::NotAFont)? {
        FontFormat::TrueType | FontFormat::OpenType | FontFormat::Collection => return Ok(bytes.to_vec()),
        FontFormat::Woff => {
            check_woff1_size(bytes)?;
            unwrap_web_font(|| wuff::decompress_woff1(bytes))?
        }
        FontFormat::Woff2 => {
            check_woff2_collection(bytes)?;
            let mut too_many_points = false;
            let unwrapped = unwrap_web_font(|| {
                wuff::decompress_woff2_with_custom_brotli(bytes, &mut |data, size| {
                    let stream = unbrotli(data, size)?;
                    too_many_points = !woff2_points_fit(bytes, &stream);
                    if too_many_points { Err(TOO_MANY_POINTS.into()) } else { Ok(stream) }
                })
            });
            if too_many_points {
                return Err(UserFontError::BadWebFont(TOO_MANY_POINTS.into()));
            }
            unwrapped?
        }
    };
    if decoded.len() > MAX_DECODED_BYTES {
        return Err(UserFontError::TooLarge { bytes: decoded.len() });
    }
    match sniff(&decoded) {
        Some(FontFormat::TrueType | FontFormat::OpenType | FontFormat::Collection) => Ok(decoded),
        _ => Err(UserFontError::BadWebFont("it doesn't hold a TrueType or OpenType font".into())),
    }
}

/// [`decode_font_file`] for bytes the caller gives up: plain OpenType bytes come back as they
/// are, not copied.
#[cfg(not(target_arch = "wasm32"))]
fn decode_owned(bytes: Vec<u8>) -> Result<Vec<u8>, UserFontError> {
    match sniff(&bytes) {
        Some(FontFormat::TrueType | FontFormat::OpenType | FontFormat::Collection) if bytes.len() <= MAX_FONT_FILE_BYTES => Ok(bytes),
        _ => decode_font_file(&bytes),
    }
}

/// WOFF 1.0: the font its table directory describes must fit [`MAX_DECODED_BYTES`]. The decoder
/// sizes each table's buffer from the directory's `origLength` before inflating it (#3703).
/// A short header or directory is left to the decoder to report.
fn check_woff1_size(bytes: &[u8]) -> Result<(), UserFontError> {
    let u32_at = |at: usize| bytes.get(at..at.saturating_add(4)).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes);
    let tables = bytes.get(12..14).and_then(|n| n.try_into().ok()).map_or(0, |n| usize::from(u16::from_be_bytes(n)));
    let mut total = 12 + 16 * tables;
    for i in 0..tables {
        let entry = 44 + 20 * i;
        let (Some(compressed), Some(orig)) = (u32_at(entry + 8), u32_at(entry + 12)) else { break };
        total = total.saturating_add((compressed.max(orig) as usize).saturating_add(3) & !3);
    }
    if total > MAX_DECODED_BYTES {
        return Err(UserFontError::TooLarge { bytes: total });
    }
    Ok(())
}

/// Why a WOFF2 file whose glyph has more points than a glyph may is refused.
const TOO_MANY_POINTS: &str = "a glyph has more than 65536 points";

/// WOFF2's brotli stream, which must decompress to exactly `size` bytes (the decoder has checked
/// `size` against its own cap and the compression ratio).
fn unbrotli(data: &[u8], size: usize) -> Result<Vec<u8>, Box<dyn std::error::Error>> {
    use std::io::Read;
    let mut out = Vec::with_capacity(size);
    brotli_decompressor::Decompressor::new(data, 4096).take(size as u64 + 1).read_to_end(&mut out)?;
    if out.len() != size {
        return Err("the compressed data doesn't have the size the directory gives".into());
    }
    Ok(out)
}

/// Does every glyph in the WOFF2 file's transformed `glyf` tables have at most 65536 points, as
/// the decoder requires? It allocates a glyph's points from its counts before checking them, so a
/// small file could claim gigabytes (#3703). `stream` is the decompressed table data; anything
/// that doesn't parse is refused too (the decoder would refuse it).
fn woff2_points_fit(file: &[u8], stream: &[u8]) -> bool {
    woff2_transformed_glyf(file, stream).is_some_and(|tables| tables.iter().all(|t| glyf_points_fit(t).unwrap_or(false)))
}

/// The transformed `glyf` tables in `stream`, found from the WOFF2 table directory in `file`
/// (tables follow each other in directory order).
fn woff2_transformed_glyf<'a>(file: &[u8], stream: &'a [u8]) -> Option<Vec<&'a [u8]>> {
    let (tables, _) = woff2_directory(file)?;
    let (mut offset, mut glyf) = (0usize, Vec::new());
    for t in tables {
        let end = offset.checked_add(t.len)?;
        if t.transformed_glyf {
            glyf.push(stream.get(offset..end)?);
        }
        offset = end;
    }
    Some(glyf)
}

/// A WOFF2 table directory entry: whether it is a transformed `glyf` table, and its length in
/// the decompressed stream.
struct Woff2Table {
    transformed_glyf: bool,
    len: usize,
}

/// The WOFF2 table directory in `file`, and where it ends (the collection directory follows).
fn woff2_directory(file: &[u8]) -> Option<(Vec<Woff2Table>, usize)> {
    let tables = u16::from_be_bytes(file.get(12..14)?.try_into().ok()?);
    let (mut at, mut out) = (48usize, Vec::with_capacity(usize::from(tables)));
    for _ in 0..tables {
        let flags = *file.get(at)?;
        at += 1;
        let tag: Option<&[u8]> = if flags & 63 == 63 {
            at += 4;
            Some(file.get(at - 4..at)?)
        } else {
            None
        };
        let is = |index: u8, name: &[u8]| flags & 63 == index || tag == Some(name);
        let (is_glyf, is_loca) = (is(10, b"glyf"), is(11, b"loca"));
        let orig = base128(file, &mut at)?;
        // glyf and loca are transformed at version 0, other tables at any other version.
        let transformed = if is_glyf || is_loca { flags >> 6 == 0 } else { flags >> 6 != 0 };
        let len = if transformed { base128(file, &mut at)? } else { orig };
        out.push(Woff2Table { transformed_glyf: is_glyf && transformed, len });
    }
    Some((out, at))
}

/// Largest table directories a WOFF2 collection may rebuild, in bytes. Each font's directory is
/// 16 bytes per table it lists, while the file spends as little as one byte per listed table, so
/// a collection listing the same tables over and over rebuilt hundreds of megabytes of
/// directories (twice: built, then copied into the font) before the decoder's output cap was
/// checked. Real collections need kilobytes.
const MAX_WOFF2_COLLECTION_HEADER: usize = 16 << 20;

/// Why a WOFF2 collection whose directories are too large, or list a table twice, is refused.
const BAD_COLLECTION: &str = "the collection's font directories are too large or list a table twice";

/// WOFF2 collections: the table directories the decoder rebuilds for its fonts must fit
/// [`MAX_WOFF2_COLLECTION_HEADER`], and no font may list a table twice (OpenType allows one
/// table per tag in a font). Checked before decoding, since the decoder builds them before it
/// checks its output size. A directory that doesn't parse is left to the decoder to report.
fn check_woff2_collection(file: &[u8]) -> Result<(), UserFontError> {
    if file.get(4..8) != Some(b"ttcf".as_slice()) {
        return Ok(());
    }
    match woff2_collection_fits(file) {
        Some(false) => Err(UserFontError::BadWebFont(BAD_COLLECTION.into())),
        _ => Ok(()),
    }
}

/// Do the collection's rebuilt table directories fit, with no table listed twice in one font?
/// None when the directories don't parse.
fn woff2_collection_fits(file: &[u8]) -> Option<bool> {
    let (tables, mut at) = woff2_directory(file)?;
    let version = u32::from_be_bytes(file.get(at..at.checked_add(4)?)?.try_into().ok()?);
    at += 4;
    let fonts = read_255_u16(file, &mut at)?;
    // TTC header (with the DSIG fields of version 2) and one offset per font.
    let dsig = if version == 0x0002_0000 { 12 } else { 0 };
    let mut size = 12 + dsig + 4 * fonts;
    let mut indices: Vec<usize> = Vec::new();
    for _ in 0..fonts {
        let n = read_255_u16(file, &mut at)?;
        size = size.saturating_add(12 + 16 * n);
        if size > MAX_WOFF2_COLLECTION_HEADER {
            return Some(false);
        }
        at = at.checked_add(4)?; // flavor
        indices.clear();
        for _ in 0..n {
            let i = read_255_u16(file, &mut at)?;
            if i >= tables.len() {
                return None;
            }
            indices.push(i);
        }
        indices.sort_unstable();
        if indices.windows(2).any(|w| w[0] == w[1]) {
            return Some(false);
        }
    }
    Some(true)
}

/// WOFF2's 255UInt16.
fn read_255_u16(b: &[u8], at: &mut usize) -> Option<usize> {
    let mut byte = || {
        *at += 1;
        b.get(*at - 1).copied().map(usize::from)
    };
    Some(match byte()? {
        253 => byte()? << 8 | byte()?,
        254 => byte()? + 253 * 2,
        255 => byte()? + 253,
        v => v,
    })
}

/// WOFF2's UIntBase128.
fn base128(b: &[u8], at: &mut usize) -> Option<usize> {
    let mut v: u32 = 0;
    for i in 0..5 {
        let byte = *b.get(*at)?;
        *at += 1;
        if (i == 0 && byte == 0x80) || v >> 25 != 0 {
            return None;
        }
        v = v << 7 | u32::from(byte & 0x7f);
        if byte & 0x80 == 0 {
            return usize::try_from(v).ok();
        }
    }
    None
}

/// Does every glyph of the transformed `glyf` table `t` have at most 65536 points?
fn glyf_points_fit(t: &[u8]) -> Option<bool> {
    let u32_at = |at: usize| t.get(at..at + 4).and_then(|b| b.try_into().ok()).map(u32::from_be_bytes).map(|v| v as usize);
    let glyphs = usize::from(u16::from_be_bytes(t.get(4..6)?.try_into().ok()?));
    let contours_end = 36usize.checked_add(u32_at(8)?)?;
    let contours = t.get(36..contours_end)?;
    let points = t.get(contours_end..contours_end.checked_add(u32_at(12)?)?)?;
    let mut at = 0;
    for g in 0..glyphs {
        // The decoder reads the count as unsigned and only 0xFFFF is a composite glyph (no points
        // here): 0x8000..=0xFFFE are that many contours, so they are counted, not read as negative.
        let n = u16::from_be_bytes(contours.get(2 * g..2 * g + 2)?.try_into().ok()?);
        let mut total = 0usize;
        for _ in 0..if n == 0xFFFF { 0 } else { n } {
            total += read_255_u16(points, &mut at)?;
            if total > 1 << 16 {
                return Some(false);
            }
        }
    }
    Some(true)
}

/// Run a WOFF/WOFF2 decoder. The decoder checks its input, but it is third-party code reading
/// hostile bytes: a panic in it is caught (native) and reported as a damaged file.
fn unwrap_web_font(decode: impl FnOnce() -> Result<Vec<u8>, wuff::WuffErr>) -> Result<Vec<u8>, UserFontError> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(decode)) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(UserFontError::BadWebFont(format!("{e:?}"))),
        Err(_) => Err(UserFontError::BadWebFont("damaged file".into())),
    }
}

/// The faces of the font file `bytes` (plain OpenType bytes), each checked as an added font is: the
/// file parses, has at most [`MAX_FACES_PER_FILE`] faces, and each face parses and maps characters.
pub(super) fn check_faces(bytes: FontBytes) -> Result<Vec<super::FontFace>, UserFontError> {
    let sfnt = bytes.data();
    if FileRef::new(sfnt).is_err() {
        return Err(UserFontError::Unusable("not a valid OpenType file".into()));
    }
    let found = enumerate_faces(sfnt, MAX_FACES_PER_FILE + 1);
    if found.is_empty() {
        return Err(UserFontError::Unusable("no face with a family name".into()));
    }
    if found.len() > MAX_FACES_PER_FILE {
        return Err(UserFontError::Unusable(format!("more than {MAX_FACES_PER_FILE} faces")));
    }
    let mut faces = Vec::new();
    for f in found {
        let label = format!("{} {}", f.family, f.style);
        let face = make_face(bytes.clone(), f.index, f.family, f.style, f.legacy, f.coords)
            .ok_or_else(|| UserFontError::Unusable(format!("{label} doesn't parse")))?;
        if face.skrifa().is_none_or(|s| s.charmap().mappings().next().is_none()) {
            return Err(UserFontError::Unusable(format!("{label} maps no characters")));
        }
        faces.push(face);
    }
    Ok(faces)
}

/// A file name for a user font from the name it came with: letters, digits, spaces, `-` and `_`
/// of its stem (others become `_`, at most 64), and the extension of its unwrapped format.
fn stored_name(name: &str, sfnt: &[u8]) -> String {
    // The last component, whichever separator the name came with.
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = base.rsplit_once('.').map(|(s, _)| s).unwrap_or(base);
    let mut clean: String = stem.chars().take(64).map(|c| if c.is_alphanumeric() || matches!(c, ' ' | '-' | '_') { c } else { '_' }).collect();
    clean = clean.trim().to_string();
    if clean.is_empty() || clean.starts_with('-') {
        clean = format!("font{clean}");
    }
    let ext = match sniff(sfnt) {
        Some(FontFormat::OpenType) => "otf",
        Some(FontFormat::Collection) => "ttc",
        _ => "ttf",
    };
    format!("{clean}.{ext}")
}

impl FontDb {
    /// Changes when user fonts are added or removed, installed fonts are rescanned, or
    /// system fallback is toggled. Font lists and layouts can refresh when it moves.
    pub fn generation(&self) -> u64 {
        let generation = self.generation.load(Ordering::Acquire);
        // An added font whose file couldn't be read when first used is passed over from then on.
        #[cfg(not(target_arch = "wasm32"))]
        let generation = generation.wrapping_add(self.files.failures.load(Ordering::Acquire));
        generation
    }

    fn read_user(&self) -> std::sync::RwLockReadGuard<'_, UserFonts> {
        self.user.read().unwrap_or_else(|e| e.into_inner())
    }

    fn write_user(&self) -> std::sync::RwLockWriteGuard<'_, UserFonts> {
        self.user.write().unwrap_or_else(|e| e.into_inner())
    }

    /// The fonts the user added, in the order added.
    pub fn user_fonts(&self) -> Vec<UserFont> {
        self.read_user().fonts.clone()
    }

    /// The folder user fonts are stored in, if any ([`FontDb::load_user_fonts`]).
    pub fn user_font_dir(&self) -> Option<PathBuf> {
        self.read_user().dir.clone()
    }

    /// Add the font file `bytes` (TTF, OTF, TTC, WOFF or WOFF2) named `name` (its file name, for
    /// the stored copy). Every face is checked first; faces whose family and style are already
    /// available are skipped (the bundled baseline is never replaced). With a user font folder the
    /// font is stored there too, for the next start.
    pub fn install_font(&self, name: &str, bytes: &[u8]) -> Result<Installed, UserFontError> {
        let sfnt = decode_font_file(bytes)?;
        if self.read_user().fonts.len() >= MAX_USER_FONTS {
            return Err(UserFontError::TooMany);
        }
        let file = stored_name(name, &sfnt);
        let sfnt = Arc::new(sfnt);
        let checked = check_faces(FontBytes::Owned(sfnt.clone()))?;
        #[cfg(not(target_arch = "wasm32"))]
        let records: Vec<catalog::FaceRecord> = checked.iter().map(catalog::FaceRecord::of).collect();
        #[cfg(not(target_arch = "wasm32"))]
        self.check_duplicates(checked.iter());
        let mut font = self.add_user_faces(&file, checked)?;
        let warning = match self.user_font_dir() {
            Some(dir) => match write_unique(&dir, &font.file, &sfnt) {
                Ok(path) => {
                    font.file = path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or(font.file);
                    // Catalogued, so the next start lists it without reading it.
                    #[cfg(not(target_arch = "wasm32"))]
                    if let Some(stamp) = std::fs::metadata(&path).ok().as_ref().and_then(catalog::Stamp::of)
                        && let Some(entry) = path.file_name().and_then(|name| catalog::Entry::new(name, stamp, records))
                    {
                        self.write_user().entries.push(entry);
                        self.save_catalog();
                    }
                    font.path = Some(path);
                    None
                }
                Err(e) => {
                    // Debug-quoted: a line break in the supplied name must not start a forged log record.
                    log::warn!("couldn't store the font {name:?} in {}: {e}", dir.display());
                    Some(format!("added for this session only: couldn't store it in {}: {e}", dir.display()))
                }
            },
            None => None,
        };
        if let Some(f) = self.write_user().fonts.iter_mut().find(|f| f.face_ids == font.face_ids) {
            f.file.clone_from(&font.file);
            f.path.clone_from(&font.path);
        }
        Ok(Installed { font, warning })
    }

    /// Add the fonts a document embeds (#1171) for this run: not recorded as user fonts, never
    /// stored. Faces already available are kept. Lookups made while the family was missing are
    /// forgotten ([`FontDb::generation`]), so text set in it now resolves to it. Each file comes
    /// with the name the document's font table gives it, which its faces answer to as well: Word
    /// embeds a subset ("embed only the characters used") under a made-up family
    /// (`___WRD_EMBED_SUB_46`), and the text asks for it by the table's name (#2240). Returns how
    /// many faces were added.
    pub fn add_document_fonts(&self, files: Vec<(Vec<u8>, String)>) -> usize {
        let added = self.add_fonts(files.into_iter().map(|(data, name)| (data, Some(name))).collect());
        if added > 0 {
            self.fonts_changed();
        }
        added
    }

    /// Remove document fonts added for `families`: their faces leave the font list
    /// and cached fallback choices are forgotten ([`FontDb::generation`]).
    #[cfg(any(test, feature = "test-support"))]
    pub fn remove_document_fonts(&self, families: &[&str]) {
        let ids: Vec<u32> = {
            let faces = self.read_faces();
            faces.iter().filter(|f| families.iter().any(|name| f.named(name))).map(|f| f.id).collect()
        };
        if ids.is_empty() {
            return;
        }
        self.faces.write().unwrap_or_else(|e| e.into_inner()).retain(|f| !ids.contains(&f.id));
        self.fonts_changed();
    }

    /// Add the new ones of a font file's `checked` faces ([`check_faces`]), recording them as a
    /// user font stored as `file` (made unique among the user fonts).
    fn add_user_faces(&self, file: &str, checked: Vec<super::FontFace>) -> Result<UserFont, UserFontError> {
        let new: Vec<Arc<super::FontFace>> = checked.into_iter().map(Arc::new).collect();
        let families = |faces: &[Arc<super::FontFace>]| {
            let mut v: Vec<String> = faces.iter().map(|f| f.family.clone()).collect();
            v.dedup();
            v
        };
        let mut user = self.write_user();
        if user.fonts.len() >= MAX_USER_FONTS {
            return Err(UserFontError::TooMany);
        }
        // Unique among the user fonts (the folder is checked when writing).
        let file = unique_name(file, |n| user.fonts.iter().any(|f| f.file.eq_ignore_ascii_case(n)));
        let added: Vec<Arc<super::FontFace>> = {
            let mut faces = self.faces.write().unwrap_or_else(|e| e.into_inner());
            let fresh: Vec<_> = new
                .iter()
                .filter(|f| !faces.iter().any(|g| g.family.eq_ignore_ascii_case(&f.family) && g.style.eq_ignore_ascii_case(&f.style)))
                .cloned()
                .collect();
            faces.extend(fresh.iter().cloned());
            fresh
        };
        if added.is_empty() {
            return Err(UserFontError::AlreadyAvailable(families(&new)));
        }
        let font = UserFont {
            file,
            faces: added.iter().map(|f| (f.family.clone(), f.style.clone())).collect(),
            path: None,
            face_ids: added.iter().map(|f| f.id).collect(),
        };
        user.fonts.push(font.clone());
        drop(user);
        self.fonts_changed();
        Ok(font)
    }

    /// Forget cached fallback choices and tell watchers ([`FontDb::generation`]).
    fn fonts_changed(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        self.clear_fallback_caches();
    }

    /// Remove the user fonts that added `family` (a typographic or legacy family name), once their
    /// files are checked to hold them. A file that can't be deleted keeps all its faces and can be
    /// retried. An error can carry removals that already succeeded. Bundled and system fonts can't be
    /// removed.
    pub fn remove_user_font(&self, family: &str) -> Result<Vec<UserFont>, UserFontError> {
        self.remove_user_font_with(family, |path| std::fs::remove_file(path))
    }

    fn remove_user_font_with(&self, family: &str, mut remove_file: impl FnMut(&Path) -> std::io::Result<()>) -> Result<Vec<UserFont>, UserFontError> {
        // A file that is gone has nothing to check.
        #[cfg(not(target_arch = "wasm32"))]
        self.check_listed(|f| f.named(family) && matches!(&f.bytes, FontBytes::File(file) if file.path().exists()));
        let mut user = self.write_user();
        let ids: Vec<u32> = {
            let faces = self.read_faces();
            faces.iter().filter(|f| f.named(family)).map(|f| f.id).collect()
        };
        let mut gone = Vec::new();
        let mut failed = Vec::new();
        user.fonts.retain(|u| {
            if !u.faces.iter().any(|(f, _)| f.eq_ignore_ascii_case(family)) && !u.face_ids.iter().any(|i| ids.contains(i)) {
                return true;
            }
            if let Some(path) = &u.path
                && let Err(error) = remove_file(path)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                failed.push(format!("{:?}: {error}", u.file));
                return true;
            }
            gone.push(u.clone());
            false
        });
        if gone.is_empty() && failed.is_empty() {
            return Err(UserFontError::NotUserFont(family.to_string()));
        }
        if !gone.is_empty() {
            let drop_ids: Vec<u32> = gone.iter().flat_map(|u| u.face_ids.iter().copied()).collect();
            self.faces.write().unwrap_or_else(|e| e.into_inner()).retain(|f| !drop_ids.contains(&f.id));
            #[cfg(not(target_arch = "wasm32"))]
            {
                // Before another thread's correction can list them again from their entries. By the files'
                // exact names: two names can read the same once made text.
                let stored: Vec<&OsStr> = gone.iter().filter_map(|u| u.path.as_ref()?.file_name()).collect();
                user.entries.retain(|e| e.name().is_none_or(|name| !stored.contains(&name.as_os_str())));
            }
            drop(user);
            #[cfg(not(target_arch = "wasm32"))]
            if gone.iter().any(|u| u.path.is_some()) {
                self.save_catalog();
            }
            self.fonts_changed();
        }
        if failed.is_empty() {
            Ok(gone)
        } else {
            Err(UserFontError::RemoveFailed { removed: gone, warning: format!("couldn't delete {}", failed.join("; ")) })
        }
    }

    /// Check the added fonts' faces that `which` picks against their files as on first use
    /// ([`FontDb::checked`]), looking again after each correction: it can list another file's.
    #[cfg(not(target_arch = "wasm32"))]
    fn check_listed(&self, which: impl Fn(&super::FontFace) -> bool) {
        loop {
            let listed: Vec<Arc<super::FontFace>> = self.read_faces().iter().filter(|f| f.described.is_some() && which(f)).cloned().collect();
            if listed.iter().all(|f| self.checked(f)) {
                return;
            }
        }
    }

    /// Check the faces that are listed by the family and style of one in `new`, before it is added: it
    /// is then left out only for a face that is there.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn check_duplicates<'a>(&self, new: impl Iterator<Item = &'a super::FontFace>) {
        let key = |f: &super::FontFace| (f.family.to_ascii_lowercase(), f.style.to_ascii_lowercase());
        let new: std::collections::HashSet<(String, String)> = new.map(key).collect();
        self.check_listed(|f| new.contains(&key(f)));
    }

    /// Use `dir` as the user font folder: list the fonts stored there, and store fonts added later
    /// there. The folder is made when the first font is stored. The fonts are listed from the
    /// folder's catalogue ([`catalog`]), and a font's file is read when one of its faces is first
    /// handed out; a file the catalogue doesn't describe as it is now (added or changed since, or
    /// unusable before) is read and checked like an added font, and one that fails is logged and
    /// skipped. On Windows, where the catalogue can be wrong about a file, a start with more files
    /// than can be listed also reads the duplicates and the files that have their names. Returns the
    /// fonts listed and the files skipped (with why).
    #[cfg(not(target_arch = "wasm32"))]
    pub fn load_user_fonts(&self, dir: &Path) -> (Vec<UserFont>, Vec<(String, String)>) {
        self.write_user().dir = Some(dir.to_path_buf());
        let Ok(rd) = std::fs::read_dir(dir) else { return (Vec::new(), Vec::new()) };
        // Each font file with its metadata (read once: it is the catalogue's key).
        let mut paths: Vec<(PathBuf, std::fs::Metadata)> = Vec::new();
        for p in rd.flatten().map(|e| e.path()) {
            if catalog::abandoned(&p) {
                // A catalogue write that never finished: its process stopped.
                let _ = std::fs::remove_file(&p);
            } else if p.extension().and_then(OsStr::to_str).is_some_and(|e| STORED_EXTS.contains(&e.to_ascii_lowercase().as_str()))
                && let Some(m) = std::fs::metadata(&p).ok().filter(std::fs::Metadata::is_file)
            {
                paths.push((p, m));
            }
        }
        paths.sort_by(|a, b| a.0.cmp(&b.0));
        let mut known = catalog::read(dir);
        let described = known.len();
        let mut listed = Vec::new();
        let mut changed = false;
        for (path, m) in paths {
            let Some(name) = path.file_name() else { continue };
            let file = name.to_string_lossy().into_owned();
            let stamp = catalog::Stamp::of(&m);
            // Only usable files are catalogued: try a skipped file again at the next start.
            let item = if m.len() > MAX_FONT_FILE_BYTES as u64 {
                let error = UserFontError::TooLarge { bytes: usize::try_from(m.len()).unwrap_or(usize::MAX) };
                Listed { file, path, stamp, faces: Err(error.to_string()), unsure: false }
            } else if let Some(entry) = known.remove(name).filter(|e| stamp == Some(e.stamp)) {
                Listed { file, path, stamp, faces: Ok(entry.faces), unsure: catalog::REWRITE_CAN_KEEP_STAMP }
            } else {
                let item = Listed::scan(file, path, &self.files);
                changed |= item.stamp.is_some() && item.path.file_name().is_some_and(catalog::keeps);
                item
            };
            listed.push(item);
        }
        // Settle disputed places before publishing any faces. A correction can reveal another
        // duplicate, but each pass reads at least one more unsure file, outside the locks.
        let (mut user, mut faces) = loop {
            let user = self.write_user();
            let faces = self.faces.write().unwrap_or_else(|e| e.into_inner());
            let check = disputed_files(&listed, &faces, MAX_USER_FONTS.saturating_sub(user.fonts.len()));
            if check.is_empty() {
                break (user, faces);
            }
            drop(faces);
            drop(user);
            for i in check {
                let item = &mut listed[i];
                let read = Listed::scan(item.file.clone(), item.path.clone(), &self.files);
                changed |= item.stamp != read.stamp || item.faces != read.faces;
                *item = read;
            }
        };
        let (loaded, mut skipped) = self.add_catalogued(&mut user, &mut faces, &listed);
        user.entries = listed.into_iter().filter_map(|l| catalog::Entry::new(l.path.file_name()?, l.stamp?, l.faces.ok()?)).collect();
        // Rewritten when a file was read and kept, or one it described is gone or unusable now.
        let save = changed || user.entries.len() != described;
        drop(faces);
        drop(user);
        if !loaded.is_empty() {
            self.fonts_changed();
        }
        skipped.sort();
        if save {
            self.save_catalog();
        }
        (loaded, skipped)
    }

    /// Is `face` fit to hand out? A face of an added font's file, listed from the catalogue or from
    /// what this start read, is checked against the file the first time one of the file's faces
    /// is handed out ([`FontDb::face`], also when it makes a style at other axis values from one,
    /// and the fallback searches), which reads the file: when its faces aren't the ones listed, or
    /// don't map what a fallback search read of them before, they are made again from its bytes (or
    /// dropped, when it can't be used any more), the catalogue is corrected, and the answer is no,
    /// so the caller looks again.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn checked(&self, face: &super::FontFace) -> bool {
        // Faces made from the bytes (named instances, or faces a check made again) fit them, and so
        // do those left out that joined them.
        let (FontBytes::File(file), Some(_)) = (&face.bytes, &face.described) else { return true };
        file.listed_faces_fit(|| {
            let real = check_faces(FontBytes::File(file.clone()));
            let records: Option<Vec<catalog::FaceRecord>> = real.as_ref().ok().map(|faces| faces.iter().map(catalog::FaceRecord::of).collect());
            let name = file.path().file_name().map(OsStr::to_os_string);
            // Waits for a map that a search is still reading, maybe of what the file held before.
            let maps_fit = |f: &super::FontFace| match &f.bytes {
                FontBytes::File(of) if Arc::ptr_eq(of, file) => {
                    let map = file.coverage(f.index);
                    *f.ranges.get_or_init(|| map.clone()) == map
                }
                _ => true,
            };
            let fits = records.as_ref().is_some_and(|r| self.read_user().entries.iter().any(|e| e.name() == name && e.faces == *r))
                && self.read_faces().iter().all(|f| maps_fit(f));
            if !fits {
                self.refresh(file, real, records);
            }
            fits
        })
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn checked(&self, _face: &super::FontFace) -> bool {
        true
    }

    /// Replace the faces listed for `file` with `real`, the faces its bytes hold (in the same
    /// place in the face list, leaving out those already available), or drop them when it can't be
    /// used; describe it afresh in the catalogue (with `records`), list what was left out for the old
    /// faces, and forget lookups made with them ([`FontDb::generation`]).
    #[cfg(not(target_arch = "wasm32"))]
    fn refresh(&self, file: &Arc<catalog::FontFile>, real: Result<Vec<super::FontFace>, UserFontError>, records: Option<Vec<catalog::FaceRecord>>) {
        match &real {
            Ok(_) => log::warn!("the added font {} isn't as its catalogue described it: its faces are read from it again", file.path().display()),
            Err(e) => log::warn!("skipped the user font {}: {e}", file.path().display()),
        }
        let ours = |f: &super::FontFace| matches!(&f.bytes, FontBytes::File(g) if Arc::ptr_eq(g, file));
        let key = |f: &super::FontFace| face_key(&f.family, &f.style);
        // Held until the files left out are listed: a removal by another thread comes before or after.
        let mut user = self.write_user();
        let mut faces = self.faces.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        let stale: Vec<_> = faces.iter().filter(|f| ours(f)).cloned().collect();
        // Removed while its file was being checked: it stays so.
        let Some(i) = user.fonts.iter().position(|u| stale.iter().any(|f| u.face_ids.contains(&f.id))) else { return };
        let at = faces.iter().position(|f| ours(f)).unwrap_or(faces.len());
        faces.retain(|f| !ours(f));
        let mut present: std::collections::HashSet<_> = faces.iter().map(|f| key(f)).collect();
        let added: Vec<Arc<super::FontFace>> = real.into_iter().flatten().filter(|f| present.insert(key(f))).map(Arc::new).collect();
        faces.splice(at..at, added.iter().cloned());
        if added.is_empty() {
            user.fonts.remove(i);
        } else {
            user.fonts[i].faces = added.iter().map(|f| (f.family.clone(), f.style.clone())).collect();
            user.fonts[i].face_ids = added.iter().map(|f| f.id).collect();
        }
        let name = file.path().file_name().map(OsStr::to_os_string);
        user.entries.retain(|e| e.name() != name);
        if let (Some(name), Some(stamp), Some(records)) = (&name, file.stamp(), records)
            && let Some(entry) = catalog::Entry::new(name, stamp, records)
        {
            user.entries.push(entry);
        }
        let freed = stale.iter().map(|f| key(f)).filter(|k| !present.contains(k)).collect();
        self.list_left_out(&mut user, &mut faces, &freed, present, (i, at));
        drop(faces);
        drop(user);
        self.save_catalog();
        self.fonts_changed();
    }

    /// List the catalogued files with a face that was left out for one of the names in `freed`, each
    /// with all its faces whose names aren't `present`, in the order a fresh start would list them.
    /// Equal fallback ranks take the first face, so both file order and collection order matter.
    /// `place` is where the corrected file was in the list of fonts and in the list of faces.
    #[cfg(not(target_arch = "wasm32"))]
    fn list_left_out(
        &self,
        user: &mut UserFonts,
        faces: &mut Vec<Arc<super::FontFace>>,
        freed: &std::collections::HashSet<(String, String)>,
        mut present: std::collections::HashSet<(String, String)>,
        place: (usize, usize),
    ) {
        let Some(dir) = &user.dir else { return };
        // Corrections move catalogue entries to the end. Use their exact paths, not their
        // positions or display names, to decide which file gets a name that is free again.
        let key = |r: &catalog::FaceRecord| face_key(&r.family, &r.style);
        let left_out: std::collections::BTreeMap<_, _> =
            user.entries.iter().filter(|e| e.faces.iter().any(|r| freed.contains(&key(r)))).filter_map(|e| Some((dir.join(e.name()?), e))).collect();
        // An earlier file may itself have been corrected and left out for this one's names. Start at
        // the first folder font, or the corrected file's old place if it was first.
        let (mut i, mut at) = place;
        if let Some((start, first)) = faces[..at].iter().enumerate().find(|(_, f)| matches!(f.bytes, FontBytes::File(_)))
            && let Some(index) = user.fonts[..i].iter().position(|u| u.face_ids.first() == Some(&first.id))
        {
            (i, at) = (index, start);
        }
        for (path, entry) in left_out {
            // An earlier file may have the names now.
            if entry.faces.iter().all(|r| present.contains(&key(r))) {
                continue;
            }
            // Only advance through files listed together at startup, never through fonts added
            // during the session, even if their names sort earlier.
            while let Some(font) = user.fonts.get(i)
                && let Some(face) = faces.get(at)
                && font.face_ids.first() == Some(&face.id)
                && matches!(&face.bytes, FontBytes::File(file) if file.path() < path.as_path())
            {
                i += 1;
                at += font.face_ids.len();
            }
            let (i, at, bytes, checked) = if let Some((i, font)) = user.fonts.iter().enumerate().find(|(_, u)| u.path.as_ref() == Some(&path)) {
                // Its other faces may be in use. Keep them where they are and share their bytes.
                let Some(at) = faces.iter().position(|f| font.face_ids.first() == Some(&f.id)) else { continue };
                (i, at, faces[at].bytes.clone(), faces[at].described.is_none())
            } else if user.fonts.len() < MAX_USER_FONTS {
                let file = catalog::FontFile::new(path.clone(), Some(entry.stamp), self.files.clone());
                user.fonts.insert(i, UserFont { file: entry.file.clone(), path: Some(path), faces: Vec::new(), face_ids: Vec::new() });
                (i, at, FontBytes::File(Arc::new(file)), false)
            } else {
                log::warn!("skipped the user font {}: {}", path.display(), UserFontError::TooMany);
                continue;
            };
            let font = &mut user.fonts[i];
            let mut offset = 0;
            for r in &entry.faces {
                if present.insert(key(r)) {
                    let face = Arc::new(r.face(bytes.clone(), checked));
                    font.faces.insert(offset, (face.family.clone(), face.style.clone()));
                    font.face_ids.insert(offset, face.id);
                    faces.insert(at + offset, face);
                    offset += 1;
                } else if font.faces.get(offset).is_some_and(|(family, style)| *family == r.family && *style == r.style) {
                    offset += 1;
                }
            }
        }
    }

    /// The web has no font folder: its shell keeps added fonts in the browser itself.
    #[cfg(target_arch = "wasm32")]
    pub fn load_user_fonts(&self, dir: &Path) -> (Vec<UserFont>, Vec<(String, String)>) {
        self.write_user().dir = Some(dir.to_path_buf());
        (Vec::new(), Vec::new())
    }

    /// Add the usable fonts of `listed`, in order, as user fonts whose files are read on first
    /// use: each with the checks a font added on its own gets (at most [`MAX_USER_FONTS`]; faces
    /// whose family and style are already available are left out, and a font with nothing new is
    /// refused). Returns the fonts added and the files refused (with why).
    #[cfg(not(target_arch = "wasm32"))]
    fn add_catalogued(
        &self,
        user: &mut UserFonts,
        faces: &mut Vec<Arc<super::FontFace>>,
        listed: &[Listed],
    ) -> (Vec<UserFont>, Vec<(String, String)>) {
        let (mut loaded, mut refused) = (Vec::new(), Vec::new());
        // Indexed: a folder may hold a thousand fonts.
        let mut present: std::collections::HashSet<_> = faces.iter().map(|f| face_key(&f.family, &f.style)).collect();
        for Listed { file, path, stamp, faces: records, .. } in listed {
            let records = match records {
                Ok(records) => records,
                Err(why) => {
                    log::warn!("skipped the user font {}: {why}", path.display());
                    refused.push((file.clone(), why.clone()));
                    continue;
                }
            };
            let refuse = |e: UserFontError| {
                log::warn!("skipped the user font {}: {e}", path.display());
                (file.clone(), e.to_string())
            };
            if user.fonts.len() >= MAX_USER_FONTS {
                refused.push(refuse(UserFontError::TooMany));
                continue;
            }
            let fresh: Vec<(&catalog::FaceRecord, (String, String))> =
                records.iter().map(|r| (r, face_key(&r.family, &r.style))).filter(|(_, k)| !present.contains(k)).collect();
            if fresh.is_empty() {
                let mut families: Vec<String> = records.iter().map(|r| r.family.clone()).collect();
                families.dedup();
                refused.push(refuse(UserFontError::AlreadyAvailable(families)));
                continue;
            }
            let shared = Arc::new(catalog::FontFile::new(path.clone(), *stamp, self.files.clone()));
            let added: Vec<Arc<super::FontFace>> = fresh.iter().map(|(r, _)| Arc::new(r.face(FontBytes::File(shared.clone()), false))).collect();
            present.extend(fresh.into_iter().map(|(_, k)| k));
            faces.extend(added.iter().cloned());
            let font = UserFont {
                file: file.clone(),
                faces: added.iter().map(|f| (f.family.clone(), f.style.clone())).collect(),
                path: Some(path.clone()),
                face_ids: added.iter().map(|f| f.id).collect(),
            };
            user.fonts.push(font.clone());
            loaded.push(font);
        }
        (loaded, refused)
    }

    /// Keep the folder's catalogue as it stands now (a failure is logged: the next start reads the
    /// fonts it would have described).
    #[cfg(not(target_arch = "wasm32"))]
    fn save_catalog(&self) {
        let (dir, entries) = {
            let user = self.read_user();
            (user.dir.clone(), user.entries.clone())
        };
        if let Some(dir) = dir
            && let Err(e) = catalog::write(&dir, &entries)
        {
            log::warn!("couldn't keep the added fonts' catalogue in {}: {e}", dir.display());
        }
    }
}

/// A file in the user font folder, as a start found it: its faces (or why it can't be used), and
/// its stamp.
#[cfg(not(target_arch = "wasm32"))]
struct Listed {
    file: String,
    path: PathBuf,
    stamp: Option<catalog::Stamp>,
    faces: Result<Vec<catalog::FaceRecord>, String>,
    /// The faces are the catalogue's, and the file may have been rewritten under the same stamp.
    unsure: bool,
}

#[cfg(not(target_arch = "wasm32"))]
impl Listed {
    fn scan(file: String, path: PathBuf, files: &catalog::FileShared) -> Self {
        // Use the stamp of the file actually read, which may have changed since the listing.
        let (faces, stamp) = match catalog::scan(&path, files) {
            Ok((faces, stamp)) => (Ok(faces), stamp),
            Err(e) => (Err(e.to_string()), None),
        };
        Self { file, path, stamp, faces, unsure: false }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn face_key(family: &str, style: &str) -> (String, String) {
    (family.to_ascii_lowercase(), style.to_ascii_lowercase())
}

/// The files to read before `listed` is published with room for `places` more. A file left out
/// entirely as a duplicate gives its place to a later file: when they may not both fit, it is read
/// first, with the files that have its names, as far as their descriptions are unsure.
#[cfg(not(target_arch = "wasm32"))]
fn disputed_files(listed: &[Listed], faces: &[Arc<super::FontFace>], mut places: usize) -> std::collections::BTreeSet<usize> {
    let mut check = std::collections::BTreeSet::new();
    if places == 0 || listed.len() <= places {
        return check;
    }
    // For each name, the index of the first file claiming it, if that is unsure.
    let mut owners: std::collections::HashMap<_, Option<usize>> = faces.iter().map(|f| (face_key(&f.family, &f.style), None)).collect();
    for (i, item) in listed.iter().enumerate() {
        if places == 0 || listed.len() - i <= places {
            break;
        }
        let Ok(records) = &item.faces else { continue };
        let keys = records.iter().map(|r| face_key(&r.family, &r.style));
        if keys.clone().all(|k| owners.contains_key(&k)) {
            check.extend(item.unsure.then_some(i));
            check.extend(keys.filter_map(|k| owners.get(&k).copied().flatten()));
        } else {
            places -= 1;
            for key in keys {
                owners.entry(key).or_insert(item.unsure.then_some(i));
            }
        }
    }
    check
}

/// `name`, or `name` with `-2`, `-3`… before its extension, the first that `taken` refuses.
fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    (2..10_000).map(|n| format!("{stem}-{n}.{ext}")).find(|n| !taken(n)).unwrap_or_else(|| format!("{stem}-x.{ext}"))
}

/// Write `bytes` to a new file in `dir` named `name` (or a numbered variant when that exists),
/// through a temporary file so a crash never leaves half a font.
fn write_unique(dir: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    // One store at a time: two adds racing for the same name would otherwise pick the same file
    // and unlink each other's temporary. ponytail: in-process only; two app instances adding the
    // same name at the same instant can still collide (the later rename wins).
    static STORE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _held = STORE.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    std::fs::create_dir_all(dir)?;
    let name = unique_name(name, |n| dir.join(n).exists());
    let path = dir.join(&name);
    let tmp = dir.join(format!(".{name}.part"));
    // Created afresh, never opened through what is there: a link planted at the temporary name
    // would otherwise carry the write to a file outside the folder. A leftover from a crash (or
    // such a link) is unlinked, not followed, and the create tried once more.
    let create = || std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp);
    let mut file = match create() {
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            std::fs::remove_file(&tmp)?;
            create()?
        }
        r => r?,
    };
    let written = std::io::Write::write_all(&mut file, bytes);
    drop(file);
    if let Err(e) = written.and_then(|()| std::fs::rename(&tmp, &path)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(path)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) mod catalog;

#[cfg(test)]
pub(crate) mod tests;
