//! File format dispatch by extension. Format crates plug in here.

use wordcraft_doc::Document;

#[cfg(target_os = "linux")]
pub mod confirmed_output;
#[cfg(all(target_os = "linux", not(target_arch = "wasm32")))]
pub(crate) mod link_safe;
#[cfg(not(target_arch = "wasm32"))]
mod safe_save;
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) use safe_save::backup_file_fingerprint;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use safe_save::backup_open_file_fingerprint;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use safe_save::recovery_record_events;

/// Formats WordCraft opens.
pub const OPEN_EXTS: &[&str] = &[
    "docx",
    "docm",
    "dotx",
    "dotm",
    "doc",
    "dot",
    "txt",
    "md",
    "markdown",
    "html",
    "htm",
    "mht",
    "mhtml",
    "rtf",
    "odt",
    "ott",
    "fodt",
    "tex",
    "latex",
    "ltx",
    "xml",
    "wcraft.json",
    "json",
];
/// Formats WordCraft saves (Save As).
pub const SAVE_EXTS: &[&str] =
    &["docx", "docm", "dotx", "dotm", "pdf", "txt", "md", "html", "rtf", "odt", "ott", "fodt", "tex", "png", "json", "xml"];

/// Magic number for ZIP package signatures (used by .docx/.docm/.dotx/.dotm).
const ZIP_SIG: &[u8] = b"PK\x03\x04";
/// Magic number for OLE compound document signatures (used by .doc/.dot).
const OLE_SIG: &[u8] = &[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];

/// The extension of a file name or path, lower-case; empty when the file name has none (a dot
/// in a folder name doesn't count).
pub(crate) fn ext_of(name: &str) -> String {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
    file.rsplit_once('.').map(|(_, ext)| ext.to_ascii_lowercase()).unwrap_or_default()
}

/// Is `ext` one of Word's package formats (.docx/.docm/.dotx/.dotm), which save without loss?
pub fn is_word_package(ext: &str) -> bool {
    wordcraft_docx::Flavor::from_ext(ext).is_some()
}

/// How a copy in another format is written.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExportOptions {
    /// Print Markup: PDFs show tracked changes marked up and, with `comments`, each page scaled
    /// down beside a markup area with the comments in balloons (page images get the area too);
    /// HTML, Markdown and text copies end with the comments.
    pub markup: bool,
    /// With `markup`, show the comments (Track Changes Options › Comments).
    pub comments: bool,
    /// An `.xml` copy is a Word 2003 XML Document (WordprocessingML 2003) instead of a Word XML
    /// Document (Flat OPC): `format: "wordml2003"` on the save commands.
    pub word2003: bool,
    /// Allow a Word package copy to render ODT radio choices as locked text.
    pub flatten_radio_controls: bool,
    /// How digits look in PDFs and page images (the Numeral setting, `System` resolved).
    pub numeral: wordcraft_layout::NumeralMode,
    /// How tracked changes are marked in PDFs and page images (Track Changes Options): the
    /// insertion and deletion marks and colours the screen shows (#5232).
    pub revisions: wordcraft_layout::display::MarkupOptions,
    /// A PDF or page image is written only if nothing in it is silently missing (a character no
    /// face can draw, a picture that is missing or can't be decoded); else the save fails with
    /// `strict: …` (#6005). Ignored for other formats.
    pub strict: bool,
}

/// A document password: wiped from memory when dropped, never printed (`Debug` shows `***`).
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Password(zeroize::Zeroizing<String>);

impl Password {
    pub fn new(s: &str) -> Password {
        Password(zeroize::Zeroizing::new(s.to_string()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    /// The text, for a password box to edit in place.
    pub fn as_mut_string(&mut self) -> &mut String {
        &mut self.0
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(***)")
    }
}

/// Does this open error mean the file is password-protected and no password was given?
pub fn needs_password(err: &str) -> bool {
    err.contains(wordcraft_docx::PASSWORD_REQUIRED)
}

/// Does this open error mean the password given was wrong?
pub fn wrong_password(err: &str) -> bool {
    err.contains(wordcraft_docx::WRONG_PASSWORD)
}

/// Is the file at `path` empty, zero bytes long? File Explorer's New › Microsoft Word Document
/// makes one, and `file.open` opens it as a new blank document (#1384). False for a file that
/// can't be read: opening it says why.
#[cfg(not(target_arch = "wasm32"))]
pub fn is_empty_file(path: &std::path::Path) -> bool {
    crate::file_access::check_read(&path.to_string_lossy()).is_ok() && std::fs::metadata(path).is_ok_and(|m| m.is_file() && m.len() == 0)
}

/// [`is_empty_file`]: on the web files come through the browser, never by path.
#[cfg(target_arch = "wasm32")]
pub fn is_empty_file(_path: &std::path::Path) -> bool {
    false
}

/// Hold a file reference for the lifetime of the open document. A numeric
/// file ID alone can be recycled after the last link disappears.
#[derive(Debug)]
pub(crate) struct SourceFile {
    _handle: std::fs::File,
    pub(crate) id: (u64, u64),
}

/// The save stamp and the live reference must describe the same file.
/// Only the stamp escapes through the public, document-independent APIs.
#[derive(Debug)]
pub(crate) struct DocumentFile {
    pub(crate) stamp: FileStamp,
    pub(crate) source: Option<SourceFile>,
}

#[cfg(not(target_arch = "wasm32"))]
impl DocumentFile {
    #[cfg(unix)]
    fn held(file: std::fs::File, meta: &std::fs::Metadata) -> Self {
        use std::os::unix::fs::MetadataExt;
        Self { stamp: FileStamp::of(meta), source: Some(SourceFile { _handle: file, id: (meta.dev(), meta.ino()) }) }
    }

    #[cfg(unix)]
    fn after_write(file: std::fs::File, meta: &std::fs::Metadata, _path: &std::path::Path) -> std::io::Result<Self> {
        // A live writer prevents execution on Linux and FreeBSD. Accept a
        // metadata handle only while the writer still pins the same inode.
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        let file = {
            use std::os::unix::fs::OpenOptionsExt;
            let by_name = || std::fs::OpenOptions::new().read(true).custom_flags(libc::O_PATH | libc::O_NOFOLLOW).open(_path);
            #[cfg(target_os = "freebsd")]
            let reference = by_name()?;
            #[cfg(target_os = "linux")]
            let reference = {
                use std::os::fd::AsRawFd;
                // Prefer the descriptor even if the original name is gone.
                let fd = format!("/proc/self/fd/{}", file.as_raw_fd());
                std::fs::OpenOptions::new().read(true).custom_flags(libc::O_PATH).open(fd).or_else(|_| by_name())?
            };
            if !safe_save::same_unix_file(meta, &reference.metadata()?) {
                return Err(std::io::Error::other("The written file changed before adoption"));
            }
            drop(file);
            reference
        };
        Ok(Self::held(file, meta))
    }

    fn written(file: std::fs::File, _path: &std::path::Path) -> std::io::Result<Self> {
        #[cfg(unix)]
        {
            let meta = file.metadata()?;
            Self::after_write(file, &meta, _path)
        }
        #[cfg(windows)]
        {
            // The writer must close to settle mtime. Acquire a metadata-only
            // handle with matching identity while the writer still pins it.
            let stamp = NativeVersion::snapshot(&file).ok_or_else(|| std::io::Error::other("Could not identify the written file"))?;
            let source = pin_source(_path, Some(stamp)).ok_or_else(|| std::io::Error::other("The written file changed before adoption"))?;
            drop(file);
            Ok(Self { stamp: FileStamp::of(&source._handle.metadata()?), source: Some(source) })
        }
        #[cfg(not(any(unix, windows)))]
        {
            Ok(Self { stamp: FileStamp::of(&file.metadata()?), source: None })
        }
    }
}

pub(crate) fn pin_source(path: &std::path::Path, stamp: Option<FileStamp>) -> Option<SourceFile> {
    #[cfg(any(unix, windows))]
    {
        crate::file_access::check_native_path(path).ok()?;
        if !crate::file_access::source_identity_available(&path.to_string_lossy()).ok()? {
            return None;
        }
        let mut options = std::fs::OpenOptions::new();
        options.read(true);
        #[cfg(target_os = "linux")]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_PATH);
        #[cfg(all(unix, not(target_os = "linux")))]
        std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, libc::O_NONBLOCK);
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::access_mode(&mut options, 0);
        let file = options.open(path).ok()?;
        let now = NativeVersion::snapshot(&file)?;
        let id = now.native?.identity;
        if let Some(saved) = stamp
            && (saved.len != now.len || saved.modified != now.modified || saved.native.is_some_and(|v| v.identity != id))
        {
            return None;
        }
        Some(SourceFile { _handle: file, id })
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (path, stamp);
        None
    }
}

pub(crate) type ExportSource<'a> = (&'a std::path::Path, Option<(u64, u64)>);

pub(crate) fn check_export_target(source: Option<ExportSource<'_>>, output: &std::path::Path) -> Result<(), String> {
    let Some((source, original)) = source else { return crate::file_access::check_write(&output.to_string_lossy()) };
    if aliases_original(source, output, original)? {
        return Err("An export copy cannot replace the working document".into());
    }
    Ok(())
}

/// Check the export destination under the same access rules as the eventual write.
#[cfg(any(test, not(target_arch = "wasm32")))]
pub(crate) fn copy_aliases_source(source: &std::path::Path, output: &std::path::Path) -> Result<bool, String> {
    aliases_original(source, output, None)
}

fn aliases_original(source: &std::path::Path, output: &std::path::Path, original: Option<(u64, u64)>) -> Result<bool, String> {
    crate::file_access::check_write(&output.to_string_lossy())?;
    if source == output {
        return Ok(true);
    }
    // A document saved by automation may live in a write-only output root.
    crate::file_access::check_native_path(source)?;
    #[cfg(any(unix, windows))]
    let identity = |path: &std::path::Path| match crate::file_access::file_identity(path) {
        Ok(id) => Ok(Some(id)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    };
    #[cfg(any(unix, windows))]
    let destination = identity(output)?;
    // A surviving hard link may be the only name left for the saved file.
    #[cfg(any(unix, windows))]
    if original.is_some() && original == destination {
        return Ok(true);
    }
    #[cfg(not(any(unix, windows)))]
    let _ = original;
    let path = source.to_string_lossy();
    // A narrower automation scope may still export to an authorized
    // destination. Compare the pinned ID without looking up a restricted source.
    let available = match crate::file_access::source_identity_available(&path) {
        Err(_) if original.is_some() => return Ok(false),
        other => other?,
    };
    if !available {
        // Each dangling leaf needs its own authority check. Stop at the
        // first missing target, even when several relative links lead to it.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut target = source.to_path_buf();
            for _ in 0..40 {
                let link = match std::fs::read_link(&target) {
                    Ok(link) => link,
                    // A broken directory link leaves no leaf to follow.
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                    Err(e) => return Err(e.to_string()),
                };
                target.pop();
                target.push(link);
                crate::file_access::check_native_path(&target)?;
                if crate::file_access::source_identity_available(&target.to_string_lossy())? {
                    return Ok(missing_export_alias(output, &target));
                }
            }
            return Err("Too many links in the working document path".into());
        }
        #[cfg(target_arch = "wasm32")]
        return Ok(false);
    }
    // Canonical names alone miss independent hard links on Windows.
    #[cfg(any(unix, windows))]
    {
        match (identity(source)?, destination) {
            (Some(a), Some(b)) => Ok(a == b),
            (None, None) => Ok(missing_export_alias(output, source)),
            _ => Ok(false),
        }
    }
    #[cfg(not(any(unix, windows, target_arch = "wasm32")))]
    {
        Ok(std::fs::canonicalize(source).is_ok_and(|resolved| std::fs::canonicalize(output).ok().as_ref() == Some(&resolved)))
    }
    #[cfg(target_arch = "wasm32")]
    Ok(false)
}

/// An inaccessible source cannot authorize replacement. A new document
/// can still be adopted if publication itself excludes every existing name.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn requires_new_destination(source: &std::path::Path, path: &std::path::Path) -> Result<bool, String> {
    crate::file_access::check_write(&path.to_string_lossy())?;
    match copy_aliases_source(source, path) {
        Ok(false) => Ok(false),
        Ok(true) => Err("An export copy cannot replace the working document".into()),
        Err(_) if matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound) => Ok(true),
        Err(e) => Err(e),
    }
}

/// The canonical form of `path` (symbolic links and `.`/`..` resolved), for telling whether two
/// spellings name one file; `None` when it can't be resolved or is outside the readable roots.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn canonical(path: &std::path::Path) -> Option<std::path::PathBuf> {
    crate::file_access::check_read(&path.to_string_lossy()).ok()?;
    std::fs::canonicalize(path).ok()
}

/// [`canonical`]: on the web files come through the browser, never by path.
#[cfg(target_arch = "wasm32")]
pub(crate) fn canonical(_path: &std::path::Path) -> Option<std::path::PathBuf> {
    None
}

/// Can files with this extension be saved with a password (Word's packages, ODT)?
pub fn can_encrypt(name: &str) -> bool {
    let ext = ext_of(name);
    is_word_package(&ext) || ext == "odt" || ext == "ott"
}

/// Open a password-protected ODT package (ODF 1.3 Part 2 §3.4). The errors for a missing or
/// wrong password are the `.docx` reader's texts, so [`needs_password`] and [`wrong_password`]
/// recognise them.
fn open_encrypted_odt(bytes: &[u8], password: Option<&str>, page: &wordcraft_doc::SectionProps) -> Result<Document, String> {
    let pw = password.ok_or_else(|| format!("ODT: {}", wordcraft_docx::PASSWORD_REQUIRED))?;
    let plain = wordcraft_formats::odt::decrypt(bytes, pw).map_err(|e| match e {
        wordcraft_formats::odt::CryptError::WrongPassword => format!("ODT: {}", wordcraft_docx::WRONG_PASSWORD),
        other => other.to_string(),
    })?;
    match crate::io_ext::open("odt", &plain, page) {
        Some(r) => r,
        None => Err("ODT: no reader".into()),
    }
}

/// Finish a document just read from a file: never leave it empty, and bring its unlocked
/// `DATE`/`TIME` fields up to now the way Word does on open (see
/// [`crate::cmd::references::refresh_date_fields`]).
fn opened(doc: &mut Document) {
    doc.ensure_nonempty();
    crate::cmd::references::refresh_date_fields(doc);
}

/// Parse a document from bytes; `name` gives the format by extension.
pub fn open_bytes(name: &str, bytes: &[u8]) -> Result<Document, String> {
    open_bytes_with(name, bytes, None).map(|(doc, _)| doc)
}

/// Open a Word 97-2003 binary file, decrypting it with `password` when it is password-protected
/// (XOR, RC4, RC4 CryptoAPI). The errors for a missing or wrong password are the same texts the
/// `.docx` reader gives, so [`needs_password`] and [`wrong_password`] recognise them.
fn open_binary_doc(bytes: &[u8], password: Option<&str>) -> Result<(Document, bool), String> {
    use wordcraft_docbin::DocbinError;
    let encrypted = wordcraft_docbin::is_encrypted(bytes);
    match wordcraft_docbin::read_with_password(bytes, password) {
        Ok(doc) => Ok((doc, encrypted)),
        Err(DocbinError::PasswordRequired) => Err(wordcraft_docx::PASSWORD_REQUIRED.to_string()),
        Err(DocbinError::WrongPassword) => Err(wordcraft_docx::WRONG_PASSWORD.to_string()),
        Err(e) => Err(e.to_string()),
    }
}

/// [`open_bytes`] for a file that may be password-protected: a Word document encrypted with a
/// password ([MS-OFFCRYPTO] agile or Standard encryption, under any Word extension, or the
/// Word 97-2003 schemes) is decrypted with
/// `password` first. Also says
/// whether the file was encrypted. Without the password needed the error satisfies
/// [`needs_password`]; with a wrong one, [`wrong_password`].
pub fn open_bytes_with(name: &str, bytes: &[u8], password: Option<&str>) -> Result<(Document, bool), String> {
    open_bytes_in(name, bytes, password, &wordcraft_geom::Region::default())
}

/// The page a file that gives no page size (plain text, Markdown, HTML) opens on: `region`'s
/// paper, as a new blank document (#838, #1381), with the default margins.
pub fn region_page(region: &wordcraft_geom::Region) -> wordcraft_doc::SectionProps {
    let (_, w, h) = region.paper();
    wordcraft_doc::SectionProps { page_w: w, page_h: h, ..Default::default() }
}

/// [`open_bytes_with`] in `region`: a file that gives no page size opens on the region's paper
/// (see [`region_page`]); a document with its own page size keeps it.
pub fn open_bytes_in(name: &str, bytes: &[u8], password: Option<&str>, region: &wordcraft_geom::Region) -> Result<(Document, bool), String> {
    let page = region_page(region);
    let (doc, encrypted) = read_bytes(name, bytes, password, &page)?;
    load_embedded_fonts(&doc);
    Ok((doc, encrypted))
}

/// Load the fonts `doc` embeds (#1171) for this run, in memory only: text set in a font that isn't
/// installed then lays out and exports with it instead of a fallback. Faces already available
/// stay as they are.
fn load_embedded_fonts(doc: &Document) {
    let files: Vec<(Vec<u8>, String)> = wordcraft_docx::embedded_fonts(doc)
        .into_iter()
        .filter_map(|f| wordcraft_fonts::decode_font_file(&f.data).ok().map(|data| (data, f.name)))
        .collect();
    if !files.is_empty() {
        wordcraft_fonts::FontDb::global().add_document_fonts(files);
    }
}

fn read_bytes(name: &str, bytes: &[u8], password: Option<&str>, page: &wordcraft_doc::SectionProps) -> Result<(Document, bool), String> {
    let ext = ext_of(name);
    if matches!(ext.as_str(), "docx" | "docm" | "dotx" | "dotm" | "doc" | "dot") && wordcraft_docx::is_encrypted(bytes) {
        let mut doc = read_docx(bytes, password).map_err(|e| e.to_string())?;
        opened(&mut doc);
        return Ok((doc, true));
    }
    if (ext == "odt" || ext == "ott") && wordcraft_formats::odt::is_encrypted(bytes) {
        let mut doc = open_encrypted_odt(bytes, password, page)?;
        opened(&mut doc);
        return Ok((doc, true));
    }
    if ext.is_empty() || signature_contradicts(&ext, bytes) {
        return open_by_content(name, &ext, bytes, password, page);
    }
    let mut doc = match ext.as_str() {
        "doc" | "dot" => {
            let (mut doc, encrypted) = open_binary_doc(bytes, password)?;
            opened(&mut doc);
            return Ok((doc, encrypted));
        }
        // Plain text goes through the formats importer: BOMs, unmarked UTF-16, Windows-1252.
        "txt" | "text" => wordcraft_formats::txt::import_on(bytes, page),
        "json" => {
            let mut d = read_native(bytes).map_err(|e| format!("{name}: {e}"))?;
            d.normalize_runs();
            d
        }
        other => match crate::io_ext::open(other, bytes, page) {
            Some(r) => r?,
            None => return open_by_content(name, other, bytes, password, page),
        },
    };
    opened(&mut doc);
    Ok((doc, false))
}

/// Nested JSON containers a native `.json` file may hold. serde_json's own limit (128) is below
/// what a save can write: Word files open with tables 24 deep (six containers each) and
/// equations 64 deep, so a save of one went past it and could not be reopened (#10209). Reading
/// recurses once per level, and files open on the UI thread, whose stack is 1 MB on Windows and
/// in the web build. The test build overflowed 1 MB at about 260 levels of nested tables, so the
/// bound sits below that: above the roughly 150 levels of 24 nested tables, and short of what
/// the smallest stack holds, so a deeper file is an error and not a crash.
pub(crate) const NATIVE_MAX_DEPTH: usize = 192;

#[derive(Default)]
struct JsonDepth {
    depth: usize,
    deepest: usize,
    in_str: bool,
    escaped: bool,
}
impl JsonDepth {
    fn feed(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.in_str {
                match b {
                    _ if self.escaped => self.escaped = false,
                    b'\\' => self.escaped = true,
                    b'"' => self.in_str = false,
                    _ => {}
                }
                continue;
            }
            match b {
                b'"' => self.in_str = true,
                b'[' | b'{' => {
                    self.depth += 1;
                    self.deepest = self.deepest.max(self.depth);
                }
                b']' | b'}' => self.depth = self.depth.saturating_sub(1),
                _ => {}
            }
        }
    }
}

/// The deepest nesting of arrays and objects in `bytes`, read without recursion; strings skipped.
pub(crate) fn json_depth(bytes: &[u8]) -> usize {
    let mut scan = JsonDepth::default();
    scan.feed(bytes);
    scan.deepest
}

/// A native `.json` document, nested at most [`NATIVE_MAX_DEPTH`] deep.
fn read_native(bytes: &[u8]) -> Result<Document, String> {
    use serde::Deserialize;
    if json_depth(bytes) > NATIVE_MAX_DEPTH {
        return Err(format!("nested more than {NATIVE_MAX_DEPTH} levels deep"));
    }
    let mut de = serde_json::Deserializer::from_slice(bytes);
    // The scan above bounds the depth serde_json would otherwise cap at 128.
    de.disable_recursion_limit();
    let doc = Document::deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(doc)
}

/// Read JSON from `file` (at most `max_bytes` bytes) nested at most `max_depth` levels deep.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_json_file_bounded<T: serde::de::DeserializeOwned>(
    file: &mut std::fs::File,
    max_bytes: u64,
    max_depth: usize,
) -> Result<T, String> {
    use std::io::{BufReader, Read, Seek};
    let mut scan = JsonDepth::default();
    let mut total = 0u64;
    let mut buf = [0u8; 64 * 1024];
    {
        let mut limited = file.by_ref().take(max_bytes + 1);
        loop {
            let n = limited.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            total += n as u64;
            if total > max_bytes {
                return Err(format!("file exceeds {max_bytes} bytes"));
            }
            scan.feed(&buf[..n]);
        }
    }
    if scan.deepest > max_depth {
        return Err(format!("nested more than {max_depth} levels deep"));
    }
    file.rewind().map_err(|e| e.to_string())?;
    let mut de = serde_json::Deserializer::from_reader(BufReader::new(file.take(max_bytes + 1)));
    // The scan above bounds the depth serde_json would otherwise cap at 128.
    de.disable_recursion_limit();
    let value = T::deserialize(&mut de).map_err(|e| e.to_string())?;
    de.end().map_err(|e| e.to_string())?;
    Ok(value)
}

/// Read a Word package (decrypted with `password` if it is encrypted), bringing in its
/// alternative format chunks (`w:altChunk`) as Word does when it opens one: see [`import_chunk`].
pub(crate) fn read_docx(bytes: &[u8], password: Option<&str>) -> Result<Document, wordcraft_docx::DocxError> {
    wordcraft_docx::read_with(bytes, &wordcraft_docx::ReadOptions { password, chunks: Some(&import_chunk) })
}

/// An alternative format chunk in a format the docx reader leaves to the format importers, as a
/// document: an MHT web archive, HTML, RTF or plain text, told by its content type, its part's
/// extension or what it holds. Its pictures fit the text width, as when the file is opened.
fn import_chunk(c: &wordcraft_docx::AltChunk) -> Option<Document> {
    use wordcraft_formats::{html, mht, rtf, txt};
    let full = c.content_type.to_ascii_lowercase();
    let ct = full.split(';').next().unwrap_or("").trim();
    let charset = full.split(';').skip(1).find_map(|p| p.trim().strip_prefix("charset=")).map(|v| v.trim_matches('"'));
    let ext = ext_of(c.part);
    let b = c.bytes;
    let mut doc = if matches!(ct, "message/rfc822" | "application/x-mimearchive")
        || ct.starts_with("multipart/")
        || matches!(ext.as_str(), "mht" | "mhtml")
        || mht::is_mht(b)
    {
        mht::import(b).map_err(|e| log::warn!("altChunk {}: the MHT cannot be read: {e}", c.part)).ok()?
    } else if ct.contains("rtf") || ext == "rtf" || b.starts_with(b"{\\rtf") {
        rtf::import(b).map_err(|e| log::warn!("altChunk {}: the RTF cannot be read: {e}", c.part)).ok()?
    } else if ct.contains("html") || matches!(ext.as_str(), "html" | "htm" | "xhtml") {
        html::import_page(&html::decode_as(b, charset), &|_| None)
            .map_err(|e| log::warn!("altChunk {}: the HTML cannot be read: {e}", c.part))
            .ok()?
    } else if ct == "text/plain" || ext == "txt" {
        txt::import(b)
    } else {
        log::warn!("altChunk {}: its type ({ct}) is not one WordCraft reads", c.part);
        return None;
    };
    // shortcut: pictures fit the chunk's default page, not the section it lands in; fit them there if wide pictures in chunks overflow narrow sections.
    fit_pictures(&mut doc);
    Some(doc)
}

/// The narrowest text width of the document's sections, points: what a picture must fit.
pub(crate) fn text_width(doc: &Document) -> f32 {
    doc.sections().iter().map(|(_, sp)| sp.text_width()).fold(f32::INFINITY, f32::min).clamp(36.0, 4000.0)
}

/// Shrink inline pictures wider than `max_w` to it, keeping their proportions. Layout keeps a
/// picture's size (as Word does), so formats whose pictures come at their pixel size (HTML,
/// Markdown, ODT, RTF) are fitted when they are read, as Insert › Pictures does.
pub(crate) fn fit_block_pictures(b: &mut wordcraft_doc::Block, max_w: f32) {
    crate::cmd::paste::each_para(b, 0, &mut |p| {
        let mut changed = false;
        for o in &mut p.objects {
            if let wordcraft_doc::InlineObject::Image { w, h, float, .. } = o
                && float.wrap == wordcraft_doc::para::Wrap::Inline
                && w.is_finite()
                && *w > max_w
            {
                let k = max_w / *w;
                *w = max_w;
                *h = (*h * k).max(1.0);
                changed = true;
            }
        }
        if changed {
            p.touch();
        }
    });
}

/// [`fit_block_pictures`] for a whole document read from a file, against its own text width.
pub(crate) fn fit_pictures(doc: &mut Document) {
    let max_w = text_width(doc);
    for b in &mut doc.body {
        fit_block_pictures(std::sync::Arc::make_mut(b), max_w);
    }
}

/// Does the file hold a different document format than its Word or RTF extension says? An RTF
/// file saved as `.doc` (as accounting systems and report generators often save their
/// documents), a `.docx` package renamed `.doc`, a Word 97-2003 file renamed `.docx`, a Word XML
/// Document (2003 or Flat OPC) or a web page (HTML or MHT) saved as `.doc` (#2853): Word opens
/// each by what it holds, so they go through [`open_by_content`] instead of failing.
fn signature_contradicts(ext: &str, bytes: &[u8]) -> bool {
    let expected = match ext {
        "docx" | "docm" | "dotx" | "dotm" => "zip",
        "doc" | "dot" => "ole",
        "rtf" => "rtf",
        _ => return false,
    };
    let held = if bytes.starts_with(ZIP_SIG) {
        "zip"
    } else if bytes.starts_with(OLE_SIG) {
        "ole"
    } else if bytes.starts_with(b"{\\rtf") {
        "rtf"
    } else if is_word_xml(bytes) {
        "xml"
    } else if looks_like_web_page(bytes) {
        "html"
    } else if wordcraft_formats::mht::is_mht(bytes) {
        "mht"
    } else {
        return false;
    };
    held != expected
}

/// The bytes after a UTF-8 byte-order mark and leading white space.
fn after_bom(bytes: &[u8]) -> &[u8] {
    let b = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF][..]).unwrap_or(bytes);
    let start = b.iter().position(|c| !c.is_ascii_whitespace()).unwrap_or(b.len());
    b.get(start..).unwrap_or_default()
}

/// Is this a Word XML Document: Word 2003 XML (`w:wordDocument`) or Flat OPC (`pkg:package`)?
/// Only text that starts with markup is parsed (UTF-16 has its byte-order mark).
fn is_word_xml(bytes: &[u8]) -> bool {
    let utf16 = bytes.starts_with(&[0xFF, 0xFE]) || bytes.starts_with(&[0xFE, 0xFF]);
    (utf16 || after_bom(bytes).starts_with(b"<")) && !matches!(wordcraft_docx::sniff_xml(bytes), wordcraft_docx::XmlKind::Other)
}

/// Does the file start like a web page (`<!DOCTYPE html …>` or `<html …>`, after an XML
/// declaration and comments)? Word's Save as Web Page and many report generators write HTML
/// under a `.doc` name, and Word opens it as a web page.
fn looks_like_web_page(bytes: &[u8]) -> bool {
    let head = wordcraft_formats::txt::decode(bytes.get(..bytes.len().min(4096)).unwrap_or(bytes)).to_ascii_lowercase();
    let mut t = head.trim_start_matches(['\u{FEFF}', ' ', '\t', '\r', '\n']);
    for _ in 0..64 {
        let skip = if t.starts_with("<!--") {
            t.find("-->").map(|i| i + 3)
        } else if t.starts_with("<?") {
            t.find("?>").map(|i| i + 2)
        } else {
            break;
        };
        let Some(rest) = skip.and_then(|i| t.get(i..)) else { return false };
        t = rest.trim_start();
    }
    // The tag name ends there: `<htmlish>` is some other XML, not a web page.
    let tag = |name: &str| {
        t.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/'))
    };
    tag("<!doctype html") || tag("<html")
}

/// A file whose extension names no format WordCraft knows (`.m3u`, `.log`, `.ini`, none…),
/// opened by what it holds, as Word does: a Word document or RTF file by its signature, a Word
/// XML Document by its root element, a web page under a Word or RTF name as one
/// (#2853), any other text through the plain-text import with encoding detection (#569).
/// Anything else is refused with a clear error rather than shown as garbage.
fn open_by_content(
    name: &str,
    ext: &str,
    bytes: &[u8],
    password: Option<&str>,
    page: &wordcraft_doc::SectionProps,
) -> Result<(Document, bool), String> {
    let (mut doc, encrypted) = if bytes.starts_with(OLE_SIG) && wordcraft_docx::is_encrypted(bytes) {
        (read_docx(bytes, password).map_err(|e| e.to_string())?, true)
    } else if bytes.starts_with(ZIP_SIG) {
        (read_docx(bytes, None).map_err(|e| format!("{name}: not a document WordCraft can open ({e})"))?, false)
    } else if bytes.starts_with(OLE_SIG) {
        open_binary_doc(bytes, password)
            .map_err(|e| if needs_password(&e) || wrong_password(&e) { e } else { format!("{name}: not a document WordCraft can open ({e})") })?
    } else if bytes.starts_with(b"{\\rtf") {
        (wordcraft_formats::rtf::import(bytes)?, false)
    } else if is_word_xml(bytes) {
        (wordcraft_docx::read_xml(bytes).map_err(|e| format!("{name}: {e}"))?, false)
    } else if matches!(ext, "doc" | "dot" | "docx" | "docm" | "dotx" | "dotm" | "rtf") && looks_like_web_page(bytes) {
        let opened = crate::io_ext::open("html", bytes, page).unwrap_or_else(|| Err(format!("{name}: can't open web pages")));
        (opened?, false)
    } else if matches!(ext, "doc" | "dot" | "docx" | "docm" | "dotx" | "dotm" | "rtf") && wordcraft_formats::mht::is_mht(bytes) {
        let opened = crate::io_ext::open("mht", bytes, page).unwrap_or_else(|| Err(format!("{name}: can't open web archives")));
        (opened?, false)
    } else if wordcraft_formats::txt::is_text(bytes) {
        (wordcraft_formats::txt::import_on(bytes, page), false)
    } else if ext.is_empty() {
        return Err(format!("{name}: not a document or text file WordCraft can open"));
    } else {
        return Err(format!("{name}: unsupported format `.{ext}` (not a document or text file)"));
    };
    opened(&mut doc);
    Ok((doc, encrypted))
}

/// Serialise a document; `name` gives the format by extension.
pub fn save_bytes(name: &str, doc: &Document) -> Result<Vec<u8>, String> {
    save_bytes_opts(name, doc, &ExportOptions::default())
}

/// [`save_bytes`] with export options (Print Markup).
pub fn save_bytes_opts(name: &str, doc: &Document, opts: &ExportOptions) -> Result<Vec<u8>, String> {
    let ext = ext_of(name);
    match ext.as_str() {
        // List paragraphs get their label and a tab, as in Word's plain-text save.
        "txt" | "text" => {
            let bytes = wordcraft_formats::txt::export(doc);
            Ok(if opts.markup && opts.comments { wordcraft_formats::comments::append("txt", doc, bytes) } else { bytes })
        }
        "json" => serde_json::to_vec_pretty(doc).map_err(|e| e.to_string()),
        other => match crate::io_ext::save(other, doc, opts) {
            Some(r) => r,
            None => Err(format!("{name}: can't save as `.{other}`")),
        },
    }
}

/// [`save_bytes`], encrypted with `password` when there is one and the format is a Word package
/// or OpenDocument text file (.odt, .ott); other formats are copies and are written as they are.
pub fn save_bytes_with(name: &str, doc: &Document, password: Option<&str>, opts: &ExportOptions) -> Result<Vec<u8>, String> {
    let bytes = save_bytes_opts(name, doc, opts)?;
    match password {
        Some(pw) if matches!(ext_of(name).as_str(), "odt" | "ott") => wordcraft_formats::odt::encrypt(&bytes, pw).map_err(|e| e.to_string()),
        Some(pw) if can_encrypt(name) => wordcraft_docx::encrypt(&bytes, pw).map_err(|e| e.to_string()),
        _ => Ok(bytes),
    }
}

pub fn open_path(path: &std::path::Path) -> Result<Document, String> {
    open_path_with(path, None).map(|(doc, _)| doc)
}

/// [`open_path`] for a file that may be password-protected (see [`open_bytes_with`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn open_path_with(path: &std::path::Path, password: Option<&str>) -> Result<(Document, bool), String> {
    open_path_in(path, password, &wordcraft_geom::Region::default())
}

/// [`open_path_with`] in `region` (see [`open_bytes_in`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn open_path_in(path: &std::path::Path, password: Option<&str>, region: &wordcraft_geom::Region) -> Result<(Document, bool), String> {
    let bytes = read_document(path)?;
    parse_path_bytes(path, &bytes, password, region)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn parse_path_bytes(
    path: &std::path::Path,
    bytes: &[u8],
    password: Option<&str>,
    region: &wordcraft_geom::Region,
) -> Result<(Document, bool), String> {
    let name = path.to_string_lossy();
    if matches!(ext_of(&name).as_str(), "html" | "htm" | "xhtml") {
        // Pictures referenced by a relative path load from beside the HTML file.
        let images = LocalImages::new(path.parent().unwrap_or(std::path::Path::new("")));
        let html = wordcraft_formats::html::decode(bytes);
        let mut doc = wordcraft_formats::html::import_on(&html, &|src| images.load(src), &region_page(region))?;
        fit_pictures(&mut doc);
        opened(&mut doc);
        return Ok((doc, false));
    }
    open_bytes_in(&name, bytes, password, region)
}

/// Largest document file opened by path.
const MAX_DOCUMENT: u64 = 2u64 << 30;

/// The bytes of the document at `path`, read as `file.open` reads a path: inside the automation
/// read root, and only a regular file of at most 2 GB. A named pipe would block the open and a
/// device such as `/dev/zero` would never end ([`read_regular_file`]). Public for the app, which
/// opens a file whose name isn't valid Unicode through `file.open`'s `data` (#1440).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_document(path: &std::path::Path) -> Result<Vec<u8>, String> {
    read_document_source(path).map(|(bytes, _)| bytes)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_document_source(path: &std::path::Path) -> Result<(Vec<u8>, DocumentFile), String> {
    crate::file_access::check_native_path(path)?;
    crate::file_access::check_read(&path.to_string_lossy())?;
    let (file, meta) = open_regular_file(path)?;
    let large = || format!("{}: file is larger than 2 GB", path.display());
    if meta.len() > MAX_DOCUMENT {
        return Err(large());
    }
    let before = NativeVersion::snapshot(&file);
    let bytes = read_bounded(&file, &meta, MAX_DOCUMENT).map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_DOCUMENT {
        return Err(large());
    }
    if bytes.len() as u64 != meta.len() || before != NativeVersion::snapshot(&file) {
        return Err(format!("{}: the file changed while it was being read", path.display()));
    }
    #[cfg(unix)]
    let opened = DocumentFile::held(file, &meta);
    #[cfg(not(unix))]
    let opened = DocumentFile {
        stamp: FileStamp::of(&meta),
        source: before.and_then(|s| s.native.map(|native| SourceFile { _handle: file, id: native.identity })),
    };
    Ok((bytes, opened))
}

/// The pictures an HTML file names by a path relative to its folder.
///
/// Only regular files inside the folder (after resolving `..` and symlinks) are read. The folder is
/// the HTML file's own, which `open_path_with` has already checked against the automation read root. URLs
/// (`http:`, `file:`…) and absolute paths are not followed. Each file is read at most once and
/// at most `max_file` bytes of it; every reference, cached or not, counts against a budget for
/// the whole document, so one large picture can't be multiplied by referencing it many times.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct LocalImages {
    /// The folder, canonical; `None` when it can't be resolved (nothing loads then).
    dir: Option<std::path::PathBuf>,
    max_file: u64,
    /// Bytes the document may still load.
    left: std::cell::Cell<u64>,
    cache: std::cell::RefCell<Vec<(std::path::PathBuf, std::sync::Arc<Vec<u8>>)>>,
}

#[cfg(not(target_arch = "wasm32"))]
impl LocalImages {
    /// Largest picture file read.
    const MAX_FILE: u64 = 256 << 20;
    /// Picture bytes one document may load, counting every reference.
    const BUDGET: u64 = 1 << 30;
    /// Files whose bytes are kept for further references.
    const CACHE: usize = 64;

    pub(crate) fn new(dir: &std::path::Path) -> LocalImages {
        LocalImages::with_limits(dir, LocalImages::MAX_FILE, LocalImages::BUDGET)
    }

    pub(crate) fn with_limits(dir: &std::path::Path, max_file: u64, budget: u64) -> LocalImages {
        let dir = if dir.as_os_str().is_empty() { std::path::Path::new(".") } else { dir };
        LocalImages { dir: std::fs::canonicalize(dir).ok(), max_file, left: std::cell::Cell::new(budget), cache: Default::default() }
    }

    /// Bytes of the file `src` names, or `None` when it isn't a regular file inside the folder,
    /// is too large, or the budget is spent.
    pub(crate) fn load(&self, src: &str) -> Option<std::sync::Arc<Vec<u8>>> {
        let path = self.resolve(src)?;
        let cached = self.cache.borrow().iter().find(|(p, _)| *p == path).map(|(_, d)| d.clone());
        if let Some(data) = cached {
            self.charge(data.len())?;
            return Some(data);
        }
        let limit = self.max_file.min(self.left.get());
        let bytes = read_regular_file(&path, limit)?;
        // What was read is spent even when it's over the limit.
        self.charge(bytes.len())?;
        if bytes.len() as u64 > limit {
            return None;
        }
        let data = std::sync::Arc::new(bytes);
        let mut cache = self.cache.borrow_mut();
        if cache.len() < LocalImages::CACHE {
            cache.push((path, data.clone()));
        }
        Some(data)
    }

    /// Take `n` bytes from the budget; `None` (and the budget emptied) when there aren't enough.
    fn charge(&self, n: usize) -> Option<()> {
        let left = self.left.get().checked_sub(n as u64);
        self.left.set(left.unwrap_or(0));
        left.map(|_| ())
    }

    /// The canonical path `src` names, if it's inside the folder and may be read.
    fn resolve(&self, src: &str) -> Option<std::path::PathBuf> {
        let src = src.split(['#', '?']).next().unwrap_or("");
        if src.is_empty() || src.starts_with("//") || src.split_once(':').is_some_and(|(scheme, _)| !scheme.contains('/')) {
            return None;
        }
        let rel = String::from_utf8(wordcraft_formats::model::percent_decode(src)).ok()?;
        let rel = std::path::Path::new(&rel);
        if rel.components().any(|c| matches!(c, std::path::Component::Prefix(_) | std::path::Component::RootDir)) {
            return None;
        }
        let dir = self.dir.as_ref()?;
        // Canonical paths have `..` and symlinks resolved, so this keeps both inside the folder.
        let path = std::fs::canonicalize(dir.join(rel)).ok()?;
        // The folder is the one the HTML path names, which may be a link from outside the
        // automation read root; the picture itself must be inside it (#3736).
        crate::file_access::check_read(&path.to_string_lossy()).ok()?;
        path.starts_with(dir).then_some(path)
    }
}

/// Identity and stamp for rejecting a stale native open after background verification.
#[cfg(not(target_arch = "wasm32"))]
pub struct NativeVersion {
    stamp: FileStamp,
    // Stable Windows std lacks ChangeTime. Deny writers until the UI has
    // checked the name and adopted the path. Allow rename/delete.
    #[cfg(windows)]
    _guard: std::fs::File,
}

#[cfg(not(target_arch = "wasm32"))]
impl NativeVersion {
    fn open(path: &std::path::Path) -> Option<std::fs::File> {
        crate::file_access::check_native_path(path).ok()?;
        crate::file_access::check_read(&path.to_string_lossy()).ok()?;
        open_regular_with(path, true).ok().map(|(file, _)| file)
    }

    fn snapshot(file: &std::fs::File) -> Option<FileStamp> {
        let info = file.metadata().ok().filter(std::fs::Metadata::is_file)?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        #[cfg(windows)]
        let id = winapi_util::file::information(winapi_util::HandleRef::from_file(file)).ok()?;
        let mut stamp = FileStamp::of(&info);
        stamp.native = Some(NativeIdentity {
            digest: [0; 32],
            #[cfg(unix)]
            identity: (info.dev(), info.ino()),
            #[cfg(windows)]
            identity: (id.volume_serial_number(), id.file_index()),
            #[cfg(unix)]
            changed: (info.ctime(), info.ctime_nsec()),
        });
        #[cfg(not(any(unix, windows)))]
        return None;
        #[cfg(any(unix, windows))]
        Some(stamp)
    }

    /// Verify the name still selects the file that was compared.
    pub fn matches(&self, path: &std::path::Path) -> bool {
        // The Windows guard still excludes writers here. Avoid reading the file on the UI thread.
        Self::open(path).is_some_and(|file| self.stamp.checked_handle(&file, false, false).is_some())
    }

    /// Preserve the verified version for the first save to this native path.
    pub fn stamp(&self) -> FileStamp {
        self.stamp
    }
}

/// Compare a platform open against its original base64 data without another file-sized allocation.
#[cfg(not(target_arch = "wasm32"))]
pub fn verify_native_data(path: &std::path::Path, mut data: &str) -> Option<NativeVersion> {
    use std::io::Read;
    let mut file = NativeVersion::open(path)?;
    use sha2::Digest;
    let mut digest = sha2::Sha256::new();
    let mut stamp = NativeVersion::snapshot(&file)?;
    let mut remaining = stamp.len;
    if remaining > MAX_DOCUMENT || remaining.div_ceil(3) * 4 != data.len() as u64 {
        return None;
    }
    // Whole triples ensure only the last block carries base64 padding.
    let mut buffer = vec![0; 3 * 16384];
    while remaining > 0 {
        let len = remaining.min(buffer.len() as u64) as usize;
        let chunk = buffer.get_mut(..len)?;
        file.read_exact(chunk).ok()?;
        digest.update(&*chunk);
        data = data.strip_prefix(&crate::cmd::insert::base64_encode(chunk))?;
        remaining -= len as u64;
    }
    if !data.is_empty() || file.read(&mut [0]).ok()? != 0 || NativeVersion::snapshot(&file)? != stamp {
        return None;
    }
    stamp.native.as_mut()?.digest = digest.finalize().into();
    let version = NativeVersion {
        stamp,
        #[cfg(windows)]
        _guard: file,
    };
    version.matches(path).then_some(version)
}

/// Up to `limit + 1` bytes of the regular file at `path` (more than `limit` means too large), or
/// `None` for anything else. A named pipe blocks when opened and a device reports a length of 0
/// and may never end, so the path is checked before opening, the opened handle is checked again,
/// and the read is bounded whatever length the file reports. Public for the app (a copied picture
/// file, Paste Special).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_regular_file(path: &std::path::Path, limit: u64) -> Option<Vec<u8>> {
    let (file, meta) = open_regular_file(path).ok()?;
    read_bounded(&file, &meta, limit).ok()
}

#[cfg(target_arch = "wasm32")]
pub fn read_regular_file(_path: &std::path::Path, _limit: u64) -> Option<Vec<u8>> {
    None
}

/// The bytes of the regular file at `path` when it holds at most `limit` of them; `None` for
/// anything else. A file whose opened handle reports more than `limit` bytes is refused before
/// anything is read; the read stays bounded for a file that grows after the check. Public for the
/// app (a copied picture file, Paste Special).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_regular_file_within(path: &std::path::Path, limit: u64) -> Option<Vec<u8>> {
    let (file, meta) = open_regular_file(path).ok()?;
    if meta.len() > limit {
        return None;
    }
    read_bounded(&file, &meta, limit).ok().filter(|b| b.len() as u64 <= limit)
}

#[cfg(target_arch = "wasm32")]
pub fn read_regular_file_within(_path: &std::path::Path, _limit: u64) -> Option<Vec<u8>> {
    None
}

/// The regular file at `path`, opened once, with the opened handle's metadata. The path is
/// checked before opening (a named pipe blocks in `open` until a writer appears) and the handle
/// after (the path may have been swapped in between); anything but a regular file is "not a file".
#[cfg(not(target_arch = "wasm32"))]
fn open_regular_file(path: &std::path::Path) -> Result<(std::fs::File, std::fs::Metadata), String> {
    open_regular_with(path, false)
}

#[cfg(not(target_arch = "wasm32"))]
fn open_regular_with(path: &std::path::Path, _verify: bool) -> Result<(std::fs::File, std::fs::Metadata), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{}: not a file", path.display()));
    }
    let mut open = std::fs::OpenOptions::new();
    open.read(true);
    #[cfg(windows)]
    if _verify {
        use std::os::windows::fs::OpenOptionsExt;
        open.share_mode(1 | 4); // FILE_SHARE_READ | FILE_SHARE_DELETE
    }
    // A path swapped for a named pipe since the check above would block `open`; non-blocking
    // opens it at once (no effect on a regular file) and the handle check below refuses it.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK);
    let file = open.open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let meta = file.metadata().map_err(|e| format!("{}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("{}: not a file", path.display()));
    }
    Ok((file, meta))
}

/// Up to `limit + 1` bytes of `file` (more than `limit` means too large), however long it says it is.
#[cfg(not(target_arch = "wasm32"))]
fn read_bounded(file: &std::fs::File, meta: &std::fs::Metadata, limit: u64) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut out = Vec::with_capacity(usize::try_from(meta.len().min(limit)).unwrap_or(0));
    file.take(limit.saturating_add(1)).read_to_end(&mut out)?;
    Ok(out)
}

/// Largest file [`read_file`] reads whole — the same 2 GB ceiling [`open_path_with`] gives a
/// document.
pub const MAX_READ_FILE: u64 = MAX_DOCUMENT;

/// The bytes of the file at `path`, for commands that take a path (pictures, mail-merge data).
/// Every such read goes through here so the automation read root applies ([`crate::file_access`]).
/// Only a regular file is read, and at most [`MAX_READ_FILE`] bytes of it: a named pipe blocks
/// when opened and a device like `/dev/zero` never reaches end of file.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_file(path: &str) -> Result<Vec<u8>, String> {
    read_file_capped(path, MAX_READ_FILE, "file")
}

#[cfg(target_arch = "wasm32")]
pub fn read_file(path: &str) -> Result<Vec<u8>, String> {
    Err(format!("{path}: files are opened through the browser on the web"))
}

/// [`read_file`] for a file that must be a regular file of at most `max` bytes, checked before
/// anything is read (a font named by the user, which could be any size). The file is opened once
/// and the read stops past `max`, so a file swapped or grown after the check is refused too (#3666).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_file_capped(path: &str, max: u64, what: &str) -> Result<Vec<u8>, String> {
    crate::file_access::check_read(path)?;
    let too_large = || format!("{path}: the {what} is larger than {} MB", max >> 20);
    let (file, meta) = open_regular_file(std::path::Path::new(path))?;
    if meta.len() > max {
        return Err(too_large());
    }
    let bytes = read_bounded(&file, &meta, max).map_err(|e| format!("{path}: {e}"))?;
    if bytes.len() as u64 > max {
        return Err(too_large());
    }
    Ok(bytes)
}

/// The first `max` bytes of the file at `path` (fewer when it is shorter), inside the automation
/// read root when there is one: enough to tell a file's format by its start. Only a regular file
/// is opened: a named pipe would block the open until a writer appeared (#3666).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_file_head(path: &str, max: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    crate::file_access::check_read(path)?;
    let (file, _) = open_regular_file(std::path::Path::new(path))?;
    let mut head = Vec::new();
    file.take(max).read_to_end(&mut head).map_err(|e| format!("{path}: {e}"))?;
    Ok(head)
}

/// Web fallback for [`read_file_capped`] and [`read_file_head`], returning an error explaining
/// that files are opened through the browser on the web.
pub fn wasm_read_file_fallback(path: &str) -> Result<Vec<u8>, String> {
    Err(format!("{path}: files are opened through the browser on the web"))
}

/// Web fallback for [`read_file_capped`].
#[cfg(target_arch = "wasm32")]
pub fn read_file_capped(path: &str, _max: u64, _what: &str) -> Result<Vec<u8>, String> {
    wasm_read_file_fallback(path)
}

/// Web fallback for [`read_file_head`].
#[cfg(target_arch = "wasm32")]
pub fn read_file_head(path: &str, _max: u64) -> Result<Vec<u8>, String> {
    wasm_read_file_fallback(path)
}

/// Classification of file validation errors for configuration settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileCheckError {
    /// Automation access violation or I/O error.
    Access(String),
    /// The target path is a directory instead of a regular file.
    IsDirectory(String),
    /// The target path is a symbolic link instead of a regular file.
    IsSymlink(String),
    /// The path does not exist or is not a regular file.
    NotFound(String),
    /// The file exceeds the permitted size limit.
    TooLarge(String),
}

impl std::fmt::Display for FileCheckError {
    /// Format the file check error message.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Access(s) | Self::IsDirectory(s) | Self::IsSymlink(s) | Self::NotFound(s) | Self::TooLarge(s) => f.write_str(s),
        }
    }
}

/// Check that `path` is an accessible regular file within `max` bytes.
///
/// Ensures the path is within automation read and write roots, exists, is not a symbolic link,
/// is not a directory, is a regular writable file, and does not exceed `max` bytes.
#[cfg(not(target_arch = "wasm32"))]
pub fn check_regular_file_setting(path: &std::path::Path, max: u64, key: &str) -> Result<(), FileCheckError> {
    crate::file_access::check_read(&path.to_string_lossy()).map_err(FileCheckError::Access)?;
    crate::file_access::check_write(&path.to_string_lossy()).map_err(FileCheckError::Access)?;
    let sym_meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => return Err(FileCheckError::Access(format!("{}: {e}", path.display()))),
    };
    if sym_meta.file_type().is_symlink() {
        return Err(FileCheckError::IsSymlink(format!("`{key}`: {} is a symbolic link, not a regular file", path.display())));
    }
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => return Err(FileCheckError::Access(format!("{}: {e}", path.display()))),
    };
    if meta.is_dir() {
        return Err(FileCheckError::IsDirectory(format!("`{key}`: {} is a folder, not a file", path.display())));
    }
    if !meta.is_file() {
        return Err(FileCheckError::NotFound(format!("no file at {}", path.display())));
    }
    if meta.len() > max {
        return Err(FileCheckError::TooLarge(format!("{} is larger than the custom dictionary limit", path.display())));
    }
    if meta.permissions().readonly() {
        return Err(FileCheckError::Access(format!("{}: file is read-only", path.display())));
    }
    let mut open = std::fs::OpenOptions::new();
    open.write(true);
    // A named pipe swapped in after the metadata check would block `open`; non-blocking fails it at once.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut open, libc::O_NONBLOCK);
    open.open(path).map_err(|e| FileCheckError::Access(format!("{}: {e}", path.display())))?;
    Ok(())
}

/// Web fallback for [`check_regular_file_setting`].
#[cfg(target_arch = "wasm32")]
pub fn check_regular_file_setting(path: &std::path::Path, _max: u64, _key: &str) -> Result<(), FileCheckError> {
    Err(FileCheckError::Access(format!("{}: files are opened through the browser on the web", path.display())))
}

/// An entry of [`list_dir`]: a file or folder (links followed).
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Debug)]
pub struct DirEntry {
    pub name: String,
    pub path: std::path::PathBuf,
    pub dir: bool,
    /// The file's size in bytes (0 for a folder).
    pub len: u64,
    /// When it last changed, in seconds since the Unix epoch, if the system says.
    pub modified: Option<u64>,
}

/// The files and folders in the folder at `path`, inside the automation read root (entries
/// leading outside it, and ones that can't be read, are left out); at most `max` entries are
/// looked at, and `true` says the listing was cut short there.
#[cfg(not(target_arch = "wasm32"))]
pub fn list_dir(path: &std::path::Path, max: usize) -> Result<(Vec<DirEntry>, bool), String> {
    crate::file_access::check_read(&path.to_string_lossy())?;
    let read = std::fs::read_dir(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out = Vec::new();
    for (seen, entry) in read.enumerate() {
        if seen >= max {
            return Ok((out, true));
        }
        let Ok(entry) = entry else { continue };
        let path = entry.path();
        if crate::file_access::check_read(&path.to_string_lossy()).is_err() {
            continue;
        }
        let Ok(meta) = std::fs::metadata(&path) else { continue };
        if !meta.is_dir() && !meta.is_file() {
            continue;
        }
        let modified = meta.modified().ok().and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs());
        let name = entry.file_name().to_string_lossy().into_owned();
        out.push(DirEntry { name, path, dir: meta.is_dir(), len: if meta.is_file() { meta.len() } else { 0 }, modified });
    }
    Ok((out, false))
}

/// The title in the core properties of the Word package at `path` (a file of at most `max_file`
/// bytes; at most `max_part` bytes of the part are read), inside the automation read root.
#[cfg(not(target_arch = "wasm32"))]
pub fn package_title(path: &std::path::Path, max_file: u64, max_part: u64) -> Option<String> {
    crate::file_access::check_read(&path.to_string_lossy()).ok()?;
    let (file, meta) = open_regular_file(path).ok()?;
    if meta.len() > max_file {
        return None;
    }
    wordcraft_docx::package_title(std::io::BufReader::new(file), max_part)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NativeIdentity {
    digest: [u8; 32],
    #[cfg(any(unix, windows))]
    identity: (u64, u64),
    #[cfg(unix)]
    changed: (i64, i64),
}

/// How a file looks on disk without reading it: its size and last-modified time. Another
/// program's write changes one or both, so a document compares the stamp it took when it read or
/// saved the file with the file's stamp now before AutoSave writes over it (#7069). A writer
/// that keeps both (same size, and the modified time set back) goes unseen: the check reads no
/// content, so AutoSave costs no read of the file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStamp {
    native: Option<NativeIdentity>,
    len: u64,
    modified: Option<std::time::SystemTime>,
}

/// The [`FileStamp`] of the file at `path`, `None` when there is none (or it can't be looked at).
#[cfg(not(target_arch = "wasm32"))]
pub fn file_stamp(path: &std::path::Path) -> Option<FileStamp> {
    std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file).map(|meta| FileStamp::of(&meta))
}

impl FileStamp {
    pub(crate) fn verified_native(self) -> bool {
        self.native.is_some()
    }

    pub(crate) fn matches_path(self, path: &std::path::Path) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        if self.verified_native() {
            return NativeVersion::open(path).is_some_and(|file| self.matches_save_handle(&file, false));
        }
        file_stamp(path) == Some(self)
    }

    // A link or rename can change Unix ctime. Only accept that change after
    // checking the original identity, size, mtime and verified content.
    #[cfg(not(target_arch = "wasm32"))]
    fn checked_handle(self, file: &std::fs::File, moved: bool, compare_bytes: bool) -> Option<Self> {
        let original = self.native?;
        let before = NativeVersion::snapshot(file)?;
        let mut current = before;
        let id = current.native.as_mut()?;
        id.digest = original.digest;
        #[cfg(not(unix))]
        let expected = self;
        #[cfg(unix)]
        let mut expected = self;
        #[cfg(unix)]
        if moved {
            expected.native.as_mut()?.changed = id.changed;
        }
        if current != expected {
            return None;
        }
        if (moved || compare_bytes) && (!self.content_matches(file, original.digest) || NativeVersion::snapshot(file)? != before) {
            return None;
        }
        Some(current)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn content_matches(self, mut file: &std::fs::File, expected: [u8; 32]) -> bool {
        use sha2::Digest;
        use std::io::{Read, Seek};
        let Ok(offset) = file.stream_position() else { return false };
        let compare = |reader: &mut &std::fs::File| -> std::io::Result<bool> {
            reader.rewind()?;
            let mut hash = sha2::Sha256::new();
            let mut buf = [0; 16 * 1024];
            let mut remaining = self.len;
            while remaining > 0 {
                let len = remaining.min(buf.len() as u64) as usize;
                reader.read_exact(&mut buf[..len])?;
                hash.update(&buf[..len]);
                remaining -= len as u64;
            }
            Ok(reader.read(&mut [0])? == 0 && <[u8; 32]>::from(hash.finalize()) == expected)
        };
        let matches = compare(&mut file);
        file.seek(std::io::SeekFrom::Start(offset)).is_ok() && matches.unwrap_or(false)
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn matches_save_handle(self, file: &std::fs::File, moved: bool) -> bool {
        // Link creation and rollback can both bump ctime, even if the command
        // failed. Keep the original stamp. Only the save check may tolerate a
        // changed ctime by proving that the same inode still has the same bytes.
        if !moved && self.checked_handle(file, false, cfg!(windows)).is_some() {
            return true;
        }
        (moved || cfg!(unix)) && self.checked_handle(file, true, true).is_some()
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn matches_save(self, path: &std::path::Path, held: Option<safe_save::SaveFile<'_>>) -> bool {
        match held {
            None => self.matches_path(path),
            Some(file) if self.verified_native() => file.handle.is_some_and(|handle| self.matches_save_handle(handle, file.moved)),
            Some(file) => file.meta.is_file() && Self::of(file.meta) == self,
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn of(meta: &std::fs::Metadata) -> FileStamp {
        FileStamp { native: None, len: meta.len(), modified: meta.modified().ok() }
    }
}

/// Why a save that may write only over an unchanged file ([`save_path_checked`]) wrote nothing.
#[derive(Debug)]
pub(crate) struct ChangedOnDisk(pub(crate) String);

impl std::fmt::Display for ChangedOnDisk {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} may have been changed or removed by another program or by a failed save. Check the file and any recovery copy before saving again.",
            self.0
        )
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl std::error::Error for ChangedOnDisk {}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Default)]
pub(crate) struct DocumentSaveTarget<'a> {
    pub(crate) protected_source: Option<ExportSource<'a>>,
    pub(crate) create_only: bool,
    pub(crate) allow_in_place: bool,
    pub(crate) recovery_root: Option<&'a std::path::Path>,
}

/// Write `bytes` to `path` as [`save_path_with`] does, and return the written file's stamp. With
/// `unchanged`, only while the file at `path` still has that stamp, checked once the new bytes
/// are ready, just before they replace it (AutoSave, #7069): otherwise nothing is written.
#[cfg(not(target_arch = "wasm32"))]
fn write_checked(
    path: &std::path::Path,
    bytes: &[u8],
    unchanged: Option<FileStamp>,
    policy: safe_save::FallbackPolicy,
    target: DocumentSaveTarget<'_>,
) -> Result<DocumentFile, String> {
    let name = || path.file_name().map_or_else(|| path.to_string_lossy(), |n| n.to_string_lossy()).to_string();
    let check = |held: Option<safe_save::SaveFile<'_>>| {
        // Rendering may take seconds. Recheck the source at the same point
        // as AutoSave, including on retries and before moving a file aside.
        if target.protected_source.is_some() && !target.create_only {
            check_export_target(target.protected_source, path).map_err(std::io::Error::other)?;
        }
        if let Some(stamp) = unchanged
            && !stamp.matches_save(path, held)
        {
            return Err(std::io::Error::other(ChangedOnDisk(name())));
        }
        Ok(())
    };
    match safe_save::write_checked(path, bytes, policy, unchanged.is_some(), target.recovery_root, check) {
        Ok(saved) => Ok(saved),
        Err(e) if safe_save::has_error::<ChangedOnDisk>(&e) => Err(e.to_string()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[cfg(target_arch = "wasm32")]
pub fn file_stamp(_path: &std::path::Path) -> Option<FileStamp> {
    None
}

/// Rename without replacing another file, respecting both automation access roots.
#[cfg(not(target_arch = "wasm32"))]
pub fn rename_file(source: &std::path::Path, destination: &std::path::Path) -> Result<(), String> {
    crate::file_access::check_read(&source.to_string_lossy())?;
    crate::file_access::check_write(&source.to_string_lossy())?;
    crate::file_access::check_write(&destination.to_string_lossy())?;
    // Creating a sibling hard link refuses collisions atomically and keeps the original bytes.
    if let Err(e) = std::fs::hard_link(source, destination) {
        if e.kind() == std::io::ErrorKind::AlreadyExists && only_case_differs(source, destination) {
            return std::fs::rename(source, destination).map_err(|e| format!("Could not rename document: {e}"));
        }
        return Err(format!("Could not rename document: {e}"));
    }
    if let Err(e) = std::fs::remove_file(source) {
        let _ = std::fs::remove_file(destination);
        return Err(format!("Could not rename document: {e}"));
    }
    Ok(())
}

/// Whether `destination` names `source` in the same directory spelled with different case, and
/// the directory holds no entry spelled exactly as `destination`.
#[cfg(not(target_arch = "wasm32"))]
fn only_case_differs(source: &std::path::Path, destination: &std::path::Path) -> bool {
    let (Some(dir), Some(from), Some(to)) = (source.parent(), source.file_name(), destination.file_name()) else {
        return false;
    };
    if destination.parent() != Some(dir) || from == to || from.to_string_lossy().to_lowercase() != to.to_string_lossy().to_lowercase() {
        return false;
    }
    let dir = if dir.as_os_str().is_empty() { std::path::Path::new(".") } else { dir };
    std::fs::read_dir(dir).is_ok_and(|entries| entries.filter_map(Result::ok).all(|entry| entry.file_name() != to))
}

/// The app's own file at `path` (the Normal template): `Ok(None)` when there is none, an error
/// for anything but a regular file of at most `limit` bytes. Not for paths a command was given:
/// those go through [`read_file`] and the automation read root.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_app_file(path: &std::path::Path, limit: u64) -> Result<Option<Vec<u8>>, String> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
        Ok(_) => {}
    }
    read_regular_file_within(path, limit).map(Some).ok_or_else(|| format!("{}: not a readable file of at most {limit} bytes", path.display()))
}

/// Replace the app's own file at `path` with `bytes`, making its folder first; the old file is
/// replaced only once the new bytes are fully written.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_app_file(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    safe_save::write(path, bytes).map_err(|e| format!("{}: {e}", path.display()))
}

/// Delete the app's own file at `path`; a missing one is not an error.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn remove_app_file(path: &std::path::Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(format!("{}: {e}", path.display())),
        _ => Ok(()),
    }
}

/// Write `bytes` to the file at `path`, inside the automation write root when there is one.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_file(path: &str, bytes: &[u8]) -> Result<(), String> {
    crate::file_access::check_write(path)?;
    // Like a document save: the old file is replaced only once the new bytes are fully written.
    safe_save::write(std::path::Path::new(path), bytes).map_err(|e| format!("{path}: {e}"))
}

#[cfg(target_arch = "wasm32")]
pub fn write_file(path: &str, _bytes: &[u8]) -> Result<(), String> {
    Err(format!("{path}: files are saved through the browser on the web"))
}

/// What [`write_file_beside_open`] refuses with when `path` is an open document's file.
pub const OPEN_DOCUMENT_FILE: &str = "that is an open document's file; choose another name";

/// [`write_file`], refused when `path` is the file of an open document (`open`, their paths):
/// that document would go on showing text its file no longer holds (#8823). The files are
/// compared by the file system's identity for them, whatever the spelling, and whatever the
/// automation roots allow reading. When the identity of a file that exists can't be read, the
/// write is refused rather than risked. An open document whose file is missing (moved, deleted)
/// still owns its path: its next save writes there (#11482).
#[cfg(not(target_arch = "wasm32"))]
pub fn write_file_beside_open(path: &str, bytes: &[u8], open: &[std::path::PathBuf]) -> Result<(), String> {
    crate::file_access::check_write(path)?;
    if is_an_open_file(std::path::Path::new(path), open)? {
        return Err(OPEN_DOCUMENT_FILE.into());
    }
    safe_save::write(std::path::Path::new(path), bytes).map_err(|e| format!("{path}: {e}"))
}

#[cfg(target_arch = "wasm32")]
pub fn write_file_beside_open(path: &str, bytes: &[u8], _open: &[std::path::PathBuf]) -> Result<(), String> {
    write_file(path, bytes)
}

/// Whether `path` names one of the files `open`, by identity; an error when that can't be told.
#[cfg(not(target_arch = "wasm32"))]
fn is_an_open_file(path: &std::path::Path, open: &[std::path::PathBuf]) -> Result<bool, String> {
    use std::io::ErrorKind::NotFound;
    let unknown = |p: &std::path::Path, e: std::io::Error| format!("{}: can't tell whether this is an open document's file: {e}", p.display());
    if open.iter().any(|p| p == path) {
        return Ok(true);
    }
    let wanted = match crate::file_access::file_identity(path) {
        Ok(id) => id,
        Err(e) if e.kind() == NotFound => return Ok(is_a_missing_open_file(path, open)),
        Err(e) => return Err(unknown(path, e)),
    };
    for p in open {
        match crate::file_access::file_identity(p) {
            Ok(id) if id == wanted => return Ok(true),
            Ok(_) => {}
            // An open document whose file is gone can't be the file at `path`, which exists.
            Err(e) if e.kind() == NotFound => {}
            Err(e) => return Err(unknown(p, e)),
        }
    }
    Ok(false)
}

/// Whether `path`, where no file exists, is where one of the files `open` would be written again:
/// the same name in the same folder. Names that differ only in case count as the same, as whether
/// the folder tells them apart can't be seen without the file.
#[cfg(not(target_arch = "wasm32"))]
fn is_a_missing_open_file(path: &std::path::Path, open: &[std::path::PathBuf]) -> bool {
    // No folder: nothing can be written there.
    let Some(wanted) = missing_file_place(path, true) else { return false };
    // A file that exists isn't the one missing at `path`.
    open.iter().any(|p| crate::file_access::file_identity(p).is_err() && missing_file_place(p, true).as_ref() == Some(&wanted))
}

// No existing bytes are at risk when both names are missing. Keep the
// conservative case folding for batch writes, but allow distinct Linux
// export names. Existing entries are always compared by filesystem ID.
#[cfg(not(target_arch = "wasm32"))]
fn missing_export_alias(output: &std::path::Path, source: &std::path::Path) -> bool {
    let place = |path| missing_file_place(path, !cfg!(target_os = "linux"));
    place(output).is_some_and(|wanted| place(source) == Some(wanted))
}

// Inspect the actual folder without creating a probe file. When we lack
// permission to inspect it, conservatively compare canonical caseless names.
#[cfg(target_os = "linux")]
fn missing_export_name(parent: &std::path::Path, name: &str) -> String {
    use caseless::Caseless;
    use std::os::unix::fs::OpenOptionsExt;
    use unicode_normalization::UnicodeNormalization;
    const FS_CASEFOLD_FL: u32 = 0x4000_0000;
    const EXFAT_SUPER_MAGIC: u32 = 0x2011_bab0;
    let canonical = || name.nfd().default_case_fold().nfd().collect();
    let Ok(dir) = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY).open(parent) else {
        return canonical();
    };
    // VFAT can report FS_CASEFOLD_FL too, but does not apply ext4's
    // canonical decomposition or full Unicode folding.
    if rustix::fs::fstatfs(&dir).is_ok_and(|stat| matches!(stat.f_type as u32, 0x4d44 | EXFAT_SUPER_MAGIC)) {
        name.to_lowercase()
    } else if rustix::fs::ioctl_getflags(&dir).is_ok_and(|flags| flags.bits() & FS_CASEFOLD_FL != 0) {
        canonical()
    } else {
        name.to_owned()
    }
}

/// Where the missing file `path` leads to would be: its folder's identity and its name, optionally
/// folded to lower case. Links that lead to no file are followed as far as the folder they name exists. `None`
/// when `path`'s own folder can't be found.
#[cfg(not(target_arch = "wasm32"))]
fn missing_file_place(path: &std::path::Path, fold: bool) -> Option<((u64, u64), String)> {
    let place = |p: &std::path::Path| {
        let folder = crate::file_access::file_identity(p.parent()?).ok()?;
        let name = p.file_name()?.to_string_lossy();
        #[cfg(target_os = "linux")]
        if !fold {
            return Some((folder, missing_export_name(p.parent()?, &name)));
        }
        Some((folder, if fold { name.to_lowercase() } else { name.into_owned() }))
    };
    let mut at = std::path::absolute(path).ok()?;
    let mut found = place(&at)?;
    // As many links as Linux follows; more is a loop.
    for _ in 0..40 {
        let Ok(target) = std::fs::read_link(&at) else { break };
        at = at.parent()?.join(target);
        let Some(next) = place(&at) else { break };
        found = next;
    }
    Some(found)
}

#[cfg(target_arch = "wasm32")]
pub fn open_path_with(path: &std::path::Path, _password: Option<&str>) -> Result<(Document, bool), String> {
    Err(format!("{}: files are opened through the browser on the web", path.display()))
}

#[cfg(target_arch = "wasm32")]
pub fn open_path_in(path: &std::path::Path, password: Option<&str>, _region: &wordcraft_geom::Region) -> Result<(Document, bool), String> {
    open_path_with(path, password)
}

pub fn save_path(path: &std::path::Path, doc: &Document) -> Result<(), String> {
    save_path_with(path, doc, None, &ExportOptions::default())
}

/// [`save_path`], encrypted with `password` as [`save_bytes_with`] does.
#[cfg(not(target_arch = "wasm32"))]
pub fn save_path_with(path: &std::path::Path, doc: &Document, password: Option<&str>, opts: &ExportOptions) -> Result<(), String> {
    save_path_checked(path, doc, password, opts, None).map(|_| ())
}

/// [`save_path_with`], returning the written file's stamp; with `unchanged`, writing only over a
/// file that still has that stamp (see [`write_checked`]). Uses replacement-only fallback (never
/// in-place overwrite, and atomic-only when encrypting with a password).
#[cfg(not(target_arch = "wasm32"))]
pub fn save_path_checked(
    path: &std::path::Path,
    doc: &Document,
    password: Option<&str>,
    opts: &ExportOptions,
    unchanged: Option<FileStamp>,
) -> Result<FileStamp, String> {
    save_path_checked_for_document(path, doc, password, opts, unchanged, DocumentSaveTarget::default()).map(|file| file.stamp)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn save_path_checked_for_document(
    path: &std::path::Path,
    doc: &Document,
    password: Option<&str>,
    opts: &ExportOptions,
    unchanged: Option<FileStamp>,
    target: DocumentSaveTarget<'_>,
) -> Result<DocumentFile, String> {
    let policy = if target.create_only {
        safe_save::FallbackPolicy::CreateOnly
    } else if password.is_some() && can_encrypt(&path.to_string_lossy()) {
        safe_save::FallbackPolicy::AtomicOnly
    } else if target.allow_in_place {
        safe_save::FallbackPolicy::AllowInPlace
    } else {
        safe_save::FallbackPolicy::ReplaceOnly
    };
    save_generated_path(path, unchanged, policy, target, || save_bytes_with(&path.to_string_lossy(), doc, password, opts))
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn save_path_checked_for_document(
    path: &std::path::Path,
    doc: &Document,
    password: Option<&str>,
    opts: &ExportOptions,
    unchanged: Option<FileStamp>,
    _allow_in_place: bool,
) -> Result<FileStamp, String> {
    save_path_checked(path, doc, password, opts, unchanged)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn write_export(path: &str, bytes: &[u8], protected_source: Option<ExportSource<'_>>) -> Result<(), String> {
    crate::file_access::check_write(path)?;
    let target = DocumentSaveTarget { protected_source, ..Default::default() };
    write_checked(path.as_ref(), bytes, None, safe_save::FallbackPolicy::ReplaceOnly, target).map(|_| ())
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn write_export(path: &str, bytes: &[u8], _: Option<ExportSource<'_>>) -> Result<(), String> {
    write_file(path, bytes)
}

#[cfg(all(test, any(target_os = "linux", target_os = "freebsd")))]
#[test]
fn export_copy_keeps_saved_scripts_executable() {
    use std::os::unix::fs::PermissionsExt;
    let dir = crate::tests::ExportTestDir::new("saved-script");
    let path = dir.0.join("script.txt");
    std::fs::write(&path, b"#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
    // Some test environments mount the temporary directory noexec.
    let run = || std::process::Command::new(&path).status();
    if !run().is_ok_and(|s| s.success()) {
        return;
    }
    let document = save_text_path_checked_for_document(&path, "#!/bin/sh\nexit 7\n", None, DocumentSaveTarget::default()).unwrap();
    assert_eq!(run().unwrap().code(), Some(7));
    assert_eq!(document.source.unwrap().id, crate::file_access::file_identity(&path).unwrap());
}

#[cfg(all(test, unix))]
#[test]
fn export_copy_uses_the_handle_that_read_or_wrote_the_document() {
    use std::os::unix::fs::PermissionsExt;
    for write in [false, true] {
        let dir = crate::tests::ExportTestDir::new("adoption");
        let path = dir.0.join("draft.txt");
        let alias = dir.0.join("last.txt");
        std::fs::write(&path, b"original").unwrap();
        let document = if write {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o200)).unwrap();
            save_text_path_checked_for_document(&path, "document", None, DocumentSaveTarget::default()).unwrap()
        } else {
            let (bytes, file) = read_document_source(&path).unwrap();
            assert_eq!(bytes, b"original");
            file
        };
        std::fs::rename(&path, &alias).unwrap();
        std::fs::write(&path, b"external").unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(document.stamp.modified.unwrap()).unwrap();
        assert_eq!(file_stamp(&path), Some(document.stamp));
        let id = document.source.unwrap();
        assert_eq!(id.id, crate::file_access::file_identity(&alias).unwrap());
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if write {
            assert!(rustix::fs::fcntl_getfl(&id._handle).unwrap().contains(rustix::fs::OFlags::PATH));
        }
        assert!(check_export_target(Some((&path, Some(id.id))), &alias).is_err());
    }
}

#[cfg(all(test, unix))]
#[test]
fn export_copy_rechecks_aliases_after_rendering() {
    let dir = crate::tests::ExportTestDir::new("late-alias");
    let source = dir.0.join("document.txt");
    let output = dir.0.join("copy.txt");
    std::fs::write(&source, b"original").unwrap();
    check_export_target(Some((&source, None)), &output).unwrap();
    let target = DocumentSaveTarget { protected_source: Some((&source, None)), ..Default::default() };
    let result = save_generated_path(&output, None, safe_save::FallbackPolicy::ReplaceOnly, target, || {
        std::fs::hard_link(&source, &output).unwrap();
        Ok(b"export".to_vec())
    });
    assert!(result.is_err());
    assert_eq!(std::fs::read(&source).unwrap(), b"original");
    assert_eq!(std::fs::read(&output).unwrap(), b"original");
}

#[cfg(not(target_arch = "wasm32"))]
type PdfSave = DocumentFile;
#[cfg(target_arch = "wasm32")]
type PdfSave = FileStamp;

/// Write a PDF and report the non-metric substitutions used in that output.
pub(crate) fn save_pdf_with_font_notices(
    path: &std::path::Path,
    doc: &Document,
    opts: &ExportOptions,
    unchanged: Option<FileStamp>,
    #[cfg(not(target_arch = "wasm32"))] target: DocumentSaveTarget<'_>,
) -> Result<(PdfSave, Vec<(&'static str, String)>), String> {
    let mut notices = Vec::new();
    #[cfg(not(target_arch = "wasm32"))]
    let stamp = save_generated_path(path, unchanged, safe_save::FallbackPolicy::ReplaceOnly, target, || {
        crate::io_ext::export_pdf(doc, opts, |layout| notices = crate::cmd::font::output_metric_font_notices(&layout.pages))
    })?;
    #[cfg(target_arch = "wasm32")]
    let stamp = save_generated_path(path, unchanged, || {
        crate::io_ext::export_pdf(doc, opts, |layout| notices = crate::cmd::font::output_metric_font_notices(&layout.pages))
    })?;
    Ok((stamp, notices))
}

#[cfg(not(target_arch = "wasm32"))]
fn save_generated_path(
    path: &std::path::Path,
    unchanged: Option<FileStamp>,
    policy: safe_save::FallbackPolicy,
    target: DocumentSaveTarget<'_>,
    generate: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<DocumentFile, String> {
    crate::file_access::check_write(&path.to_string_lossy())?;
    let bytes = generate()?;
    write_checked(path, &bytes, unchanged, policy, target)
}

#[cfg(target_arch = "wasm32")]
fn save_generated_path(
    path: &std::path::Path,
    _unchanged: Option<FileStamp>,
    _generate: impl FnOnce() -> Result<Vec<u8>, String>,
) -> Result<FileStamp, String> {
    Err(format!("{}: files are saved through the browser on the web", path.display()))
}

/// Saves a document to `path` with optional password and export options on web targets.
#[cfg(target_arch = "wasm32")]
pub fn save_path_with(path: &std::path::Path, _doc: &Document, _password: Option<&str>, _opts: &ExportOptions) -> Result<(), String> {
    Err(format!("{}: files are saved through the browser on the web", path.display()))
}

/// Write `text` to `path` as it is (a Markdown file's own text), as safely as [`save_path_with`].
#[cfg(not(target_arch = "wasm32"))]
pub fn save_text_path(path: &std::path::Path, text: &str) -> Result<(), String> {
    save_text_path_checked(path, text, None).map(|_| ())
}

/// [`save_text_path`], returning the written file's stamp; with `unchanged`, writing only over a
/// file that still has that stamp (see [`write_checked`]).
#[cfg(not(target_arch = "wasm32"))]
pub fn save_text_path_checked(path: &std::path::Path, text: &str, unchanged: Option<FileStamp>) -> Result<FileStamp, String> {
    save_text_path_checked_for_document(path, text, unchanged, DocumentSaveTarget::default()).map(|file| file.stamp)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn save_text_path_checked_for_document(
    path: &std::path::Path,
    text: &str,
    unchanged: Option<FileStamp>,
    target: DocumentSaveTarget<'_>,
) -> Result<DocumentFile, String> {
    crate::file_access::check_write(&path.to_string_lossy())?;
    let policy = if target.allow_in_place { safe_save::FallbackPolicy::AllowInPlace } else { safe_save::FallbackPolicy::ReplaceOnly };
    write_checked(path, text.as_bytes(), unchanged, policy, target)
}

#[cfg(target_arch = "wasm32")]
pub(crate) fn save_text_path_checked_for_document(
    path: &std::path::Path,
    text: &str,
    unchanged: Option<FileStamp>,
    _allow_in_place: bool,
) -> Result<FileStamp, String> {
    save_text_path_checked(path, text, unchanged)
}

/// Write `text` to `path` as it is (a Markdown file's own text), as safely as [`save_path_with`].
#[cfg(target_arch = "wasm32")]
pub fn save_text_path(path: &std::path::Path, _text: &str) -> Result<(), String> {
    Err(format!("{}: files are saved through the browser on the web", path.display()))
}

#[cfg(target_arch = "wasm32")]
pub fn save_text_path_checked(path: &std::path::Path, _text: &str, _unchanged: Option<FileStamp>) -> Result<FileStamp, String> {
    Err(format!("{}: files are saved through the browser on the web", path.display()))
}

#[cfg(target_arch = "wasm32")]
pub fn save_path_checked(
    path: &std::path::Path,
    _doc: &Document,
    _password: Option<&str>,
    _opts: &ExportOptions,
    _unchanged: Option<FileStamp>,
) -> Result<FileStamp, String> {
    Err(format!("{}: files are saved through the browser on the web", path.display()))
}

/// Decode text bytes: UTF-8 (with or without BOM), UTF-16 LE/BE (BOM or sniffed), else the
/// legacy encoding they look like — GBK, Big5, Shift_JIS, Windows-1252… (see
/// [`wordcraft_formats::txt::decode`]).
pub fn decode_text(b: &[u8]) -> String {
    wordcraft_formats::txt::decode(b)
}
