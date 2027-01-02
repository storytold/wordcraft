//! Package model: bounded zip loading, content-type resolution, relationship parsing and the
//! reachability graph shared by the checks.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufReader, Cursor, Read, Seek, SeekFrom};
use std::rc::Rc;

use crate::xml::{NamespaceResolver, XmlReader};
use quick_xml::events::{BytesDecl, BytesStart, Event};
use quick_xml::name::{PrefixDeclaration, ResolveResult};

use crate::Acc;
use crate::resolution::Resolution;
use crate::scan::ParseGuard;

/// The main document part's content type (ECMA-376 Part 1 §11.3.10).
pub(crate) const MAIN_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml";
/// The template main-document content type (ECMA-376 Part 1 §11.3.10).
pub(crate) const TEMPLATE_MAIN_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.template.main+xml";
/// The macro-enabled main-document content type (`.docm`), lowercased to match manifest identity normalization.
pub(crate) const MACRO_MAIN_CONTENT_TYPE: &str = "application/vnd.ms-word.document.macroenabled.main+xml";
/// The macro-enabled template main-document content type (`.dotm`), lowercased to match manifest identity normalization.
pub(crate) const MACRO_TEMPLATE_MAIN_CONTENT_TYPE: &str = "application/vnd.ms-word.template.macroenabled.main+xml";
/// Every content type a package's main document part may carry: document, template, and their
/// macro-enabled variants. They are spellings of one main type, not different kinds of part.
pub(crate) const MAIN_CONTENT_TYPES: &[&str] =
    &[MAIN_CONTENT_TYPE, TEMPLATE_MAIN_CONTENT_TYPE, MACRO_MAIN_CONTENT_TYPE, MACRO_TEMPLATE_MAIN_CONTENT_TYPE];

/// Whether `ct` is one of the [`MAIN_CONTENT_TYPES`].
pub(crate) fn is_main_content_type(ct: &str) -> bool {
    MAIN_CONTENT_TYPES.contains(&ct)
}
/// A header part's content type.
pub(crate) const HEADER_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.header+xml";
/// A footer part's content type.
pub(crate) const FOOTER_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.footer+xml";
/// The comments part's content type.
pub(crate) const COMMENTS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.comments+xml";
/// The commentsExtended part's content type (lowercased for normalized matching).
pub(crate) const COMMENTS_EXTENDED_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsextended+xml";
/// The commentsIds part's content type (lowercased for normalized matching).
pub(crate) const COMMENTS_IDS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsids+xml";
/// The footnotes part's content type.
pub(crate) const FOOTNOTES_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.footnotes+xml";
/// The endnotes part's content type.
pub(crate) const ENDNOTES_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.endnotes+xml";
/// The numbering part's content type.
pub(crate) const NUMBERING_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.numbering+xml";
/// The styles part's content type.
pub(crate) const STYLES_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.styles+xml";
/// The settings part's content type.
pub(crate) const SETTINGS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.settings+xml";
/// The font table part's content type (lowercased for normalized matching).
pub(crate) const FONT_TABLE_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.fonttable+xml";
/// The theme part's content type.
pub(crate) const THEME_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.theme+xml";
/// The glossary document part's content type.
pub(crate) const GLOSSARY_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.document.glossary+xml";
/// The web-settings part's content type (ECMA-376 Part 1 §11.3.13; lowercased for normalized matching).
pub(crate) const WEB_SETTINGS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.websettings+xml";
/// The people part's content type (MS-DOCX; absent from ECMA-376 Part 1).
pub(crate) const PEOPLE_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml.people+xml";
/// The chart part's content type (ECMA-376 Part 1 §14.2.1).
pub(crate) const CHART_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.drawingml.chart+xml";
/// The plain-XML content type a custom XML item and a bibliography part require
/// (ECMA-376 Part 1 §§15.2.5, 15.2.3).
pub(crate) const XML_CONTENT_TYPE: &str = "application/xml";
/// A custom-XML item-properties part's content type (lowercased for normalized matching).
pub(crate) const CUSTOM_XML_PROPS_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.customxmlproperties+xml";
/// Standard spellings of the lowercased catalogue types above, for messages only: the lowercase
/// constants are comparison keys, but the standard writes these types in camelCase.
const CONTENT_TYPE_DISPLAY: &[(&str, &str)] = &[
    (COMMENTS_EXTENDED_CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsExtended+xml"),
    (COMMENTS_IDS_CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.wordprocessingml.commentsIds+xml"),
    (FONT_TABLE_CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.wordprocessingml.fontTable+xml"),
    (WEB_SETTINGS_CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.wordprocessingml.webSettings+xml"),
    (CUSTOM_XML_PROPS_CONTENT_TYPE, "application/vnd.openxmlformats-officedocument.customXmlProperties+xml"),
];

/// The standard spelling of a catalogue content type's comparison key, for display in messages;
/// a type with no distinct spelling is returned as given.
pub(crate) fn display_content_type(key: &str) -> &str {
    CONTENT_TYPE_DISPLAY.iter().find(|(k, _)| *k == key).map_or(key, |(_, shown)| shown)
}
/// The custom document-properties part's content type (docProps/custom.xml).
pub(crate) const CUSTOM_PROPERTIES_CONTENT_TYPE: &str = "application/vnd.openxmlformats-officedocument.custom-properties+xml";
/// The OPC package-level core-properties relationship type (ECMA-376 Part 2 §11.1).
pub(crate) const CORE_PROPERTIES_REL_TYPE: &str = "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";

fn clone_io_error(err: &std::io::Error) -> std::io::Error {
    if let Some(code) = err.raw_os_error() { std::io::Error::from_raw_os_error(code) } else { std::io::Error::new(err.kind(), err.to_string()) }
}

/// First underlying OS/disk I/O error observed on a [`BoundedFile`], preserved across wrapper
/// layers (`zip`, `flate2`, `BufReader`) so disk errors always propagate to `validate_path`
/// instead of being mistaken for archive-format defects or hidden by fallback paths.
#[derive(Clone, Default)]
pub(crate) struct IoErrorSlot(Rc<RefCell<Option<std::io::Error>>>);

impl IoErrorSlot {
    fn record(&self, err: &std::io::Error) {
        let mut slot = self.0.borrow_mut();
        if slot.is_none() {
            *slot = Some(clone_io_error(err));
        }
    }

    fn recorded(&self) -> Option<std::io::Error> {
        self.0.borrow().as_ref().map(clone_io_error)
    }

    pub(crate) fn check(&self) -> std::io::Result<()> {
        if let Some(err) = self.recorded() {
            return Err(err);
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod test_io {
    use std::io::{Read, Seek};
    pub(crate) trait ReadSeek: Read + Seek {}
    impl<T: Read + Seek> ReadSeek for T {}
}

enum FileInner {
    Fs(std::fs::File),
    #[cfg(test)]
    Custom(Box<dyn test_io::ReadSeek>),
}

impl Read for FileInner {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Fs(file) => file.read(buf),
            #[cfg(test)]
            Self::Custom(reader) => reader.read(buf),
        }
    }
}

impl Seek for FileInner {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        match self {
            Self::Fs(file) => file.seek(pos),
            #[cfg(test)]
            Self::Custom(reader) => reader.seek(pos),
        }
    }
}

/// A seekable regular file strictly bounded to `[0, len)` so concurrent file growth cannot cause
/// unbounded reads. Retries `Interrupted` reads and records underlying disk/truncation errors.
pub(crate) struct BoundedFile {
    file: FileInner,
    len: u64,
    pos: u64,
    io_error: IoErrorSlot,
}

impl BoundedFile {
    pub(crate) fn new(file: std::fs::File, len: u64) -> Self {
        Self { file: FileInner::Fs(file), len, pos: 0, io_error: IoErrorSlot::default() }
    }

    pub(crate) fn io_error_slot(&self) -> IoErrorSlot {
        self.io_error.clone()
    }

    #[cfg(test)]
    pub(crate) fn from_custom(reader: Box<dyn test_io::ReadSeek>, len: u64) -> Self {
        Self { file: FileInner::Custom(reader), len, pos: 0, io_error: IoErrorSlot::default() }
    }
}

impl Read for BoundedFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let remaining = self.len.saturating_sub(self.pos);
        if remaining == 0 || buf.is_empty() {
            return Ok(0);
        }
        let max_len = (buf.len() as u64).min(remaining) as usize;
        loop {
            match self.file.read(&mut buf[..max_len]) {
                Ok(0) => {
                    let err = std::io::Error::new(std::io::ErrorKind::UnexpectedEof, "file shrank while being read");
                    self.io_error.record(&err);
                    return Err(err);
                }
                Ok(n) => {
                    self.pos = self.pos.saturating_add(n as u64);
                    return Ok(n);
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => {
                    self.io_error.record(&err);
                    return Err(err);
                }
            }
        }
    }
}

impl Seek for BoundedFile {
    fn seek(&mut self, style: SeekFrom) -> std::io::Result<u64> {
        let target: i128 = match style {
            SeekFrom::Start(n) => i128::from(n),
            SeekFrom::End(off) => i128::from(self.len) + i128::from(off),
            SeekFrom::Current(off) => i128::from(self.pos) + i128::from(off),
        };
        if target < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid seek to a negative position"));
        }
        let clamped = u64::try_from(target).unwrap_or(self.len).min(self.len);
        match self.file.seek(SeekFrom::Start(clamped)) {
            Ok(new_pos) => {
                self.pos = new_pos.min(self.len);
                Ok(self.pos)
            }
            Err(err) => {
                self.io_error.record(&err);
                Err(err)
            }
        }
    }
}

/// Input backing a package load: either an in-memory byte slice or a bounded open file on disk.
pub(crate) enum ArchiveSource<'a> {
    Bytes(&'a [u8]),
    File(BoundedFile),
}

impl<'a> From<&'a [u8]> for ArchiveSource<'a> {
    fn from(bytes: &'a [u8]) -> Self {
        Self::Bytes(bytes)
    }
}

impl<'a> From<&'a Vec<u8>> for ArchiveSource<'a> {
    fn from(bytes: &'a Vec<u8>) -> Self {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "borrow an in-memory archive byte buffer as an ArchiveSource";
            loss: "none";
            fallback: "none";
            package_loss: "independent";
        }
        Self::Bytes(bytes.as_slice())
    }
}

const STREAM_BUF_BYTES: usize = 64 * 1024;
const SCRATCH_BUF_BYTES: usize = 256 * 1024;

/// Buffered seekable archive reader backing both `zip::ZipArchive` and bounded raw-directory reads.
enum ArchiveReader<'a> {
    Bytes(Cursor<&'a [u8]>),
    File(BufReader<BoundedFile>),
}

impl<'a> ArchiveReader<'a> {
    fn from_source(source: ArchiveSource<'a>) -> Self {
        match source {
            ArchiveSource::Bytes(bytes) => Self::Bytes(Cursor::new(bytes)),
            ArchiveSource::File(file) => Self::File(BufReader::with_capacity(STREAM_BUF_BYTES, file)),
        }
    }

    fn is_file(&self) -> bool {
        matches!(self, Self::File(_))
    }

    fn io_error_slot(&self) -> Option<IoErrorSlot> {
        match self {
            Self::Bytes(_) => None,
            Self::File(reader) => Some(reader.get_ref().io_error.clone()),
        }
    }

    fn check_io_error(&self) -> std::io::Result<()> {
        match self {
            Self::Bytes(_) => Ok(()),
            Self::File(reader) => reader.get_ref().io_error.check(),
        }
    }

    fn total_len(&self) -> u64 {
        match self {
            Self::Bytes(cursor) => cursor.get_ref().len() as u64,
            Self::File(reader) => reader.get_ref().len,
        }
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<Option<()>> {
        let Some(end) = offset.checked_add(buf.len() as u64) else {
            return Ok(None);
        };
        if end > self.total_len() {
            return Ok(None);
        }
        match self {
            Self::Bytes(cursor) => {
                let (Ok(start), Ok(end)) = (usize::try_from(offset), usize::try_from(end)) else {
                    return Ok(None);
                };
                let Some(slice) = cursor.get_ref().get(start..end) else {
                    return Ok(None);
                };
                buf.copy_from_slice(slice);
                Ok(Some(()))
            }
            Self::File(reader) => {
                seek_keeping_buffer(reader, SeekFrom::Start(offset))?;
                reader.read_exact(buf)?;
                Ok(Some(()))
            }
        }
    }

    fn read_u32_at(&mut self, offset: u64) -> std::io::Result<Option<u32>> {
        let mut buf = [0u8; 4];
        if self.read_exact_at(offset, &mut buf)?.is_none() {
            return Ok(None);
        }
        Ok(Some(u32::from_le_bytes(buf)))
    }

    fn read_range(&mut self, offset: u64, len: usize) -> std::io::Result<Option<Vec<u8>>> {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "bounded raw zip metadata window read from an in-memory slice or bounded file";
            loss: "I/O error or out-of-bounds offset";
            fallback: "propagate OS I/O errors; return Ok(None) on out-of-bounds offsets so the directory check fails closed";
            package_loss: "independent";
        }
        let Some(end) = offset.checked_add(len as u64) else {
            return Ok(None);
        };
        if end > self.total_len() {
            return Ok(None);
        }
        let mut out = vec![0u8; len];
        if self.read_exact_at(offset, &mut out)?.is_none() {
            return Ok(None);
        }
        Ok(Some(out))
    }

    /// Find the rightmost occurrence of the 4-byte central-directory header signature strictly
    /// before `before`, searching backward in 64 KiB windows (with 3-byte overlap down to byte 0)
    /// so large files are never materialized and signatures straddling window boundaries are found.
    fn rfind_cdfh(&mut self, before: u64) -> std::io::Result<Option<u64>> {
        const CDFH: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
        let limit = before.min(self.total_len());
        if limit < 4 {
            return Ok(None);
        }
        match self {
            Self::Bytes(cursor) => {
                let Ok(end) = usize::try_from(limit) else {
                    return Ok(None);
                };
                Ok(cursor.get_ref().get(..end).and_then(|s| s.windows(4).rposition(|w| w == CDFH)).map(|p| p as u64))
            }
            Self::File(reader) => {
                let mut hi = limit;
                let mut buf = vec![0u8; STREAM_BUF_BYTES + 3];
                while hi > 0 {
                    let lo = hi.saturating_sub(STREAM_BUF_BYTES as u64);
                    let window_end = hi.saturating_add(3).min(limit);
                    let Ok(window_len) = usize::try_from(window_end - lo) else {
                        return Ok(None);
                    };
                    let Some(slice) = buf.get_mut(..window_len) else {
                        return Ok(None);
                    };
                    reader.seek(SeekFrom::Start(lo))?;
                    reader.read_exact(slice)?;
                    if let Some(pos) = slice.windows(4).rposition(|w| w == CDFH) {
                        return Ok(Some(lo + pos as u64));
                    }
                    hi = lo;
                }
                Ok(None)
            }
        }
    }

    /// Seek and drop any buffered file bytes, so the next read comes from the open file. Used by
    /// on-demand reloads, which must not be served from bytes read before the reload began.
    fn seek_discarding_buffer(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        match self {
            Self::Bytes(cursor) => cursor.seek(pos),
            Self::File(reader) => reader.seek(pos),
        }
    }

    fn into_file(self) -> Option<BoundedFile> {
        match self {
            Self::Bytes(_) => None,
            Self::File(reader) => Some(reader.into_inner()),
        }
    }
}

impl Read for ArchiveReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Bytes(cursor) => cursor.read(buf),
            Self::File(reader) => read_filling_buffer(reader, buf),
        }
    }
}

/// Fill `buf` from a buffered bounded file until `buf` is full or bounded EOF (`Ok(0)`) is
/// reached, matching `Cursor<&[u8]>::read` chunk boundaries across 64 KiB `BufReader` window
/// refills and short OS reads while propagating underlying `BoundedFile` errors immediately.
fn read_filling_buffer(reader: &mut BufReader<BoundedFile>, mut buf: &mut [u8]) -> std::io::Result<usize> {
    let mut read_total = 0;
    while !buf.is_empty() {
        match reader.read(buf) {
            Ok(0) => break,
            Ok(n) => {
                read_total += n;
                buf = &mut buf[n..];
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        }
    }
    Ok(read_total)
}

impl Seek for ArchiveReader<'_> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        match self {
            Self::Bytes(cursor) => cursor.seek(pos),
            Self::File(reader) => seek_keeping_buffer(reader, pos),
        }
    }
}

/// Seek a buffered file reader, keeping its buffer when the seek lands inside the buffered
/// window: a plain `BufReader::seek` discards the buffer and the next small read would refill
/// the whole 64 KiB. A zero-offset relative seek (a position query) never needs to move.
fn seek_keeping_buffer(reader: &mut BufReader<BoundedFile>, pos: SeekFrom) -> std::io::Result<u64> {
    if let SeekFrom::Current(0) = pos {
        return reader.stream_position();
    }
    if let SeekFrom::Start(target) = pos
        && target <= reader.get_ref().len
    {
        let current = reader.stream_position()?;
        if let Ok(delta) = i64::try_from(i128::from(target) - i128::from(current)) {
            reader.seek_relative(delta)?;
            return Ok(target);
        }
    }
    reader.seek(pos)
}

/// First-pass zip record identity verified on any subsequent on-demand reload (H5 XML or
/// mismatched media) so a file rewritten in place cannot supply a different record or payload.
#[derive(Clone, Copy)]
struct ReloadIdentity {
    zip_index: usize,
    leading_slashes: usize,
    header_start: u64,
    data_start: u64,
    compressed_size: u64,
    decompressed_len: u64,
    crc32: u32,
    compression: zip::CompressionMethod,
}

/// One zip entry, held once for every check. Binary entries keep only their 4-byte magic prefix
/// in memory; full bytes are streamed on demand only for rare mismatched media or unconventional
/// XML parts.
pub(crate) struct Entry {
    pub name: String,
    /// First up to 4 decompressed bytes (enough for ZIP/tombstone/MEDIA-MAGIC checks).
    prefix: [u8; 4],
    prefix_len: u8,
    /// True when the entry's bytes were successfully decompressed within F1/F2 budgets.
    pub has_bytes: bool,
    /// Verified first-pass record identity when `has_bytes` is true, for lazy on-demand reloads.
    reload: Option<ReloadIdentity>,
    pub is_dir: bool,
    /// The strictly-decoded text of an XML or `.rels` part; every consumer reads this, never the
    /// raw bytes.
    pub decoded: Option<String>,
    /// Why decoding failed, when it did.
    pub decode_error: Option<crate::scan::DecodeError>,
    /// Prolog DOCTYPE form recovered from a malformed-encoding prefix, when present.
    pub malformed_doctype: Option<crate::scan::DoctypeForm>,
    /// True when a UTF-8 wire stream carried a conflicting UTF-16 XML declaration (#12180).
    pub utf8_declares_utf16: bool,
    /// The part is present in the package but its content could not be read (a blank entry, or one
    /// that failed strict decoding). Cross-part checks that would conclude *absence* from this
    /// part's content must skip instead: absence is not established from unavailable content.
    pub content_unavailable: bool,
}

impl Entry {
    /// Leading up to 4 bytes of this entry when its content was read within budgets.
    pub(crate) fn prefix_bytes(&self) -> Option<&[u8]> {
        self.has_bytes.then(|| &self.prefix[..usize::from(self.prefix_len)])
    }

    /// Verified decompressed byte length of this entry when its content was read within budgets.
    #[cfg(test)]
    pub(crate) fn decompressed_len(&self) -> Option<u64> {
        self.has_bytes.then(|| self.reload.map(|r| r.decompressed_len)).flatten()
    }

    /// Build an `Entry` carrying an optional verified decompressed length for budget unit tests.
    #[cfg(test)]
    pub(crate) fn with_decompressed_len(decompressed_len: Option<u64>) -> Self {
        let Some(decompressed_len) = decompressed_len else {
            return blank_entry(String::new(), false);
        };
        let reload = ReloadIdentity {
            zip_index: 0,
            leading_slashes: 0,
            header_start: 0,
            data_start: 0,
            compressed_size: 0,
            decompressed_len,
            crc32: 0,
            compression: zip::CompressionMethod::Stored,
        };
        binary_entry(String::new(), reload, [0; 4], 0)
    }
}

/// One validated manifest entry: the normalized content-type string (`type/subtype` lowercased,
/// `;...` parameters preserved verbatim) and whether its essence denotes XML (`+xml`, `text/xml`,
/// or `application/xml`), computed once at parse time.
struct ContentTypeEntry {
    value: String,
    is_xml: bool,
}

/// `[Content_Types].xml`: Override by part name, else Default by extension (both case-insensitive).
/// Recorded content-type values have their `type/subtype` essence lowercased once at parse time
/// while preserving any `;...` parameter text verbatim.
/// Duplicate declarations are recorded too, for `CT-DUP-DEFAULT`/`CT-DUP-OVERRIDE`.
#[derive(Default)]
pub(crate) struct ContentTypes {
    overrides: HashMap<String, ContentTypeEntry>,
    /// Every (normalized) value declared by an Override for a part name, including conflicting
    /// ones: a conflicted declaration may still carry a type a lookup asks for.
    override_values: HashMap<String, HashSet<String>>,
    /// Later declarations were not examined; absence and Default fallbacks are unestablished.
    pub incomplete: bool,
    defaults: HashMap<String, ContentTypeEntry>,
    /// Every (normalized) value declared by a Default for an extension, including conflicting ones.
    default_values: HashMap<String, HashSet<String>>,
    /// Extensions with more than one Default entry (lowercased).
    pub dup_defaults: BTreeSet<String>,
    /// Part names with more than one Override entry (lowercased, leading `/` stripped).
    pub dup_overrides: BTreeSet<String>,
}

impl ContentTypes {
    /// Shared effective-entry lookup: Override by part name, else Default by extension when complete.
    fn entry(&self, part: &str) -> Option<&ContentTypeEntry> {
        observation_contract! {
            rules: "-";
            collections: "field.defaults*1,field.incomplete*1,field.overrides*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        let trimmed = part.trim_start_matches('/');
        let lowered;
        let part: &str = if trimmed.bytes().any(|b| b.is_ascii_uppercase()) {
            lowered = trimmed.to_ascii_lowercase();
            &lowered
        } else {
            trimmed
        };
        if let Some(entry) = self.overrides.get(part) {
            return Some(entry);
        }
        // An unexamined Override can supersede any recorded Default.
        if self.incomplete {
            return None;
        }
        let ext = part.rsplit_once('.').map(|(_, e)| e)?;
        self.defaults.get(ext)
    }

    /// The effective content type of `part` (a package path, leading `/` ignored).
    pub fn of(&self, part: &str) -> Option<&str> {
        self.entry(part).map(|e| e.value.as_str())
    }

    /// Whether the effective content type of `part` denotes XML (`+xml`, `text/xml`, or
    /// `application/xml`), using the flag precomputed when the manifest entry was recorded.
    pub fn of_is_xml(&self, part: &str) -> bool {
        self.entry(part).is_some_and(|e| e.is_xml)
    }

    /// Whether `ct` is among the values declared for `part`'s selecting
    /// declaration (its Override when one exists, else the Default for its
    /// extension), even when those declarations conflict: a conflicted
    /// candidate may still carry the requested type, so absence must not be
    /// concluded from it.
    pub fn could_be(&self, part: &str, ct: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.default_values*1,field.incomplete*1,field.override_values*1";
            scope: "declared content type candidates for one package part";
            loss: "unexamined content-type declarations";
            fallback: "withhold absence conclusions that require an established effective type";
            package_loss: "independent";
        }

        let part = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(values) = self.override_values.get(&part) {
            return values.contains(ct);
        }
        // An unexamined Override can supersede any recorded Default, so on
        // an incomplete manifest a Default makes nothing possible either
        // (mirroring `of`): the unknown is unexamined discovery, not a
        // conflict among declarations that were never fully read.
        if self.incomplete {
            return false;
        }
        let Some(ext) = part.rsplit_once('.').map(|(_, e)| e) else { return false };
        self.default_values.get(ext).is_some_and(|values| values.contains(ct))
    }

    /// Whether `ct` is the ESTABLISHED content type of `part`: every value
    /// its selecting declaration carries (its Override when one exists, else
    /// the Default for its extension) is `ct`. A declaration whose values
    /// disagree establishes no type, however the last-wins [`ContentTypes::of`]
    /// happens to land; identical duplicates agree. Defaults are not
    /// consulted on an incomplete manifest, mirroring `of`: an unexamined
    /// Override can supersede any recorded Default.
    pub fn established(&self, part: &str, ct: &str) -> bool {
        observation_contract! {
            rules: "-";
            collections: "field.default_values*1,field.incomplete*1,field.override_values*1";
            scope: "declared content type candidates for one package part";
            loss: "unexamined content-type declarations or disagreeing selecting values";
            fallback: "withhold roles and grades that require a unique effective type";
            package_loss: "independent";
        }

        let part = part.trim_start_matches('/').to_ascii_lowercase();
        if let Some(values) = self.override_values.get(&part) {
            return values.len() == 1 && values.contains(ct);
        }
        if self.incomplete {
            return false;
        }
        let Some(ext) = part.rsplit_once('.').map(|(_, e)| e) else { return false };
        self.default_values.get(ext).is_some_and(|values| values.len() == 1 && values.contains(ct))
    }
}

/// Recognized relationship classification, parsed once when loading the declaration.
pub(crate) enum RelationKind {
    Supported(String),
    StrictEntry,
    Other,
}
impl RelationKind {
    /// Custom suffix lookalikes never acquire official roles.
    fn parse(uri: &str) -> Self {
        if uri == "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" {
            Self::StrictEntry
        } else if let Some(kind) = relationship_kind(uri) {
            Self::Supported(kind.to_string())
        } else {
            Self::Other
        }
    }
    /// Only the supported official vocabulary supplies document roles.
    pub(crate) fn kind(&self) -> Option<&str> {
        match self {
            Self::Supported(kind) => Some(kind),
            Self::StrictEntry | Self::Other => None,
        }
    }
}

/// Explicit or defaulted `TargetMode` on an OPC `<Relationship>` element (ECMA-376 Part 2 §9.3,
/// Annex D.4 `ST_TargetMode`: exact case-sensitive spellings `Internal` and `External`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum TargetMode {
    /// Omitted `TargetMode` or exact `TargetMode="Internal"`.
    Internal,
    /// Exact `TargetMode="External"`.
    External,
    /// Present `TargetMode` attribute with any other spelling (empty, case variant, or unrecognized).
    Invalid,
}

/// One relationship.
pub(crate) struct Rel {
    pub id: crate::scan::RelId,
    pub kind: String,
    pub role: RelationKind,
    /// Resolved package path for internal targets; `None` for external ones.
    pub target_abs: Option<String>,
    /// The same path as `target_abs`, but as spelled in the relationship (percent-escapes kept);
    /// `None` for external targets. Matched against stored entry names, which are never decoded.
    pub target_spelled: Option<String>,
    pub external: bool,
    pub target_mode: TargetMode,
}

/// Bind lexical relationship IDs consistently: the first declaration in XML order wins.
/// Duplicate declarations still produce REL-DUP-ID, and every declaration retains its
/// independent target/type checks. Reordering duplicate declarations changes binding evidence.
pub(crate) fn relationship_bindings(rp: &RelsPart) -> RelationshipBindings<'_> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*1,type.HashMap*1";
        scope: "per relationships part and lexical ID; first XML declaration binds; duplicates retain independent REL-DUP-ID and per-declaration target checks";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retained first bindings prove presence even in an incomplete suffix; missing IDs require complete declarations";
        package_loss: "independent";
    }

    let mut bindings = HashMap::new();
    for rel in &rp.rels {
        bindings.entry(rel.id.as_str()).or_insert(rel);
    }
    RelationshipBindings { first: bindings, complete: !rp.incomplete }
}

/// A sealed first-declaration index carrying completeness of the declaring XML source.
pub(crate) struct RelationshipBindings<'a> {
    first: HashMap<&'a str, &'a Rel>,
    complete: bool,
}
impl<'a> RelationshipBindings<'a> {
    /// A missing ID is Absent only after complete declaration discovery; prefix bindings survive.
    pub(crate) fn resolve(&self, id: &str) -> Resolution<&'a Rel> {
        observation_contract! {
            rules: "-";
            collections: "field.first*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        Resolution::discovered(self.first.get(id).copied(), self.complete)
    }
    /// Presence-only traversal of retained bindings, never negative membership evidence.
    pub(crate) fn values(&self) -> impl Iterator<Item = &'a Rel> + '_ {
        observation_contract! {
            rules: "-";
            collections: "field.first*1";
            scope: "source-local bounded extraction; no implicit document owner";
            loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
            fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
            package_loss: "independent";
        }

        self.first.values().copied()
    }
    /// The declaration actually bound for this ID; other duplicates retain their independent checks.
    pub(crate) fn is_first(&self, rel: &Rel) -> bool {
        matches!(self.resolve(rel.id.as_str()), Resolution::One(first) if std::ptr::eq(first, rel))
    }
}

/// One `.rels` part.
pub(crate) struct RelsPart {
    pub name: String,
    pub rels: Vec<Rel>,
    /// Later relationships were not examined, so missing IDs/kinds are unknown.
    pub incomplete: bool,
    /// A negative package-wide target lookup requires a well-formed OPC container with no lost declarations.
    pub inventory_complete: bool,
}

/// Non-directory entry lookup slot: first matching index preserves existing first-wins
/// resolution while `unique` records whether only one non-directory entry matches case-insensitively.
#[derive(Clone, Copy)]
struct EntrySlot {
    first: usize,
    unique: bool,
}

/// Case-insensitive `.rels` part lookup preserving declaration order for both first-wins
/// lookups and live completeness checks across every matching record.
enum RelIndices {
    One(usize),
    Many(Vec<usize>),
}

impl RelIndices {
    fn first(&self) -> usize {
        observation_contract! {
            rules: "-";
            collections: "field.first*1";
            scope: "first declaration index stored in a RelIndices bucket";
            loss: "none";
            fallback: "returns 0 only if a Many bucket were ever empty (never constructed)";
            package_loss: "independent";
        }

        match self {
            Self::One(i) => *i,
            Self::Many(indices) => indices.first().copied().unwrap_or(0),
        }
    }

    fn any(&self, mut predicate: impl FnMut(usize) -> bool) -> bool {
        match self {
            Self::One(i) => predicate(*i),
            Self::Many(indices) => indices.iter().copied().any(predicate),
        }
    }
}

/// Everything loaded from a package once.
pub(crate) struct Package {
    pub entries: Vec<Entry>,
    /// Case-insensitive index of non-directory entries in `entries`, built once at load time.
    entry_index: HashMap<String, EntrySlot>,
    /// Decoded, leading-slash-trimmed names with unexamined competing records.
    pub collapsed_names: HashSet<String>,
    /// Lowercased view of `collapsed_names`, populated only when `collapsed_names` is non-empty.
    collapsed_names_lower: HashSet<String>,
    pub content_types: ContentTypes,
    pub content_types_present: bool,
    pub rels: Vec<RelsPart>,
    /// Case-insensitive index of `rels` by part name, built once at load time.
    rels_index: HashMap<String, RelIndices>,
    pub main: Resolution<String>,
    /// The uniquely selected glossary, from the main document's relationships or content type.
    pub glossary: Resolution<String>,
    /// Competing document roots leave owner-dependent checks without an established scope.
    pub roots_ambiguous: bool,
    /// Lowercased names of parts reachable from the package root.
    pub reachable: HashSet<String>,
    /// Leading-slash-trimmed view of `reachable`, populated only when any entry starts with `/`.
    pub reachable_trimmed: HashSet<String>,
    /// Lowercased names of the non-directory entries, for single-lookup existence checks.
    pub entry_names: HashSet<String>,
    /// Lowercased names of parts classified as XML by the single classification shared by loading,
    /// decoding and the XML pass (J4).
    pub xml_parts: HashSet<String>,
    /// The archive declared more entries than the entry budget: the
    /// examined entry list is a prefix, so a part absent from
    /// `entries` is not proven absent from the archive.
    pub entries_truncated: bool,
    /// An unreadable archive entry had no recoverable identity and could be any source.
    pub identity_incomplete: bool,
    /// The raw central directory held more records than the entry budget (or was unavailable),
    /// so duplicate entry checking stopped early and later archive records were not checked.
    pub directory_truncated: bool,
    /// Open bounded file backing on-demand reads of mismatched media parts for `validate_path`.
    file_source: Option<RefCell<BoundedFile>>,
}

struct RefMutFile<'a>(std::cell::RefMut<'a, BoundedFile>);

impl Read for RefMutFile<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl Seek for RefMutFile<'_> {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.0.seek(pos)
    }
}

enum EntryReaderInner<'a> {
    Bytes(zip::ZipArchive<Cursor<&'a [u8]>>),
    File(zip::ZipArchive<BufReader<RefMutFile<'a>>>, IoErrorSlot),
}

/// Streaming single-archive reader for on-demand verified entry reloads (used by `check_media`).
pub(crate) struct EntryReader<'a>(EntryReaderInner<'a>);

impl EntryReader<'_> {
    /// Stream and verify one entry's full payload into `buf` against its first-pass identity,
    /// length, EOF, and CRC32. Reusing `buf` across candidates avoids allocator churn on macOS
    /// and keeps peak RSS bounded by a single candidate rather than the sum of mismatches.
    pub(crate) fn read_verified_entry_into(&mut self, entry: &Entry, max_bytes: u64, buf: &mut Vec<u8>) -> std::io::Result<bool> {
        observation_contract! {
            rules: "-";
            collections: "type.Vec*1";
            scope: "dispatch one verified zip entry reload over the active memory or bounded-file archive reader";
            loss: "underlying I/O error or changed archive source";
            fallback: "propagate OS I/O or changed-file errors on disk sources; return Ok(false) on non-file failure";
            package_loss: "independent";
        }
        match &mut self.0 {
            EntryReaderInner::Bytes(zip) => read_verified_zip_entry_into(zip, entry, max_bytes, None, false, buf),
            EntryReaderInner::File(zip, io_slot) => read_verified_zip_entry_into(zip, entry, max_bytes, Some(io_slot), true, buf),
        }
    }
}

#[cfg(test)]
impl Package {
    /// Rebuild `entry_index` after a test mutates `entries` in place (e.g. `retain`).
    pub(crate) fn rebuild_entry_index(&mut self) {
        observation_contract! {
            rules: "-";
            collections: "field.entries*1,field.entry_index*1";
            scope: "test-only refresh after in-place entry mutation";
            loss: "none beyond the underlying entries vector";
            fallback: "rebuilds the exact same index as package::load";
            package_loss: "independent";
        }

        self.entry_index = build_entry_index(&self.entries);
    }
}

impl Package {
    /// Open one streaming archive reader for on-demand verified reloads of mismatched media parts.
    pub(crate) fn open_entry_reader<'a>(&'a self, source_bytes: Option<&'a [u8]>) -> std::io::Result<Option<EntryReader<'a>>> {
        if let Some(bytes) = source_bytes {
            return Ok(zip::ZipArchive::new(Cursor::new(bytes)).ok().map(|zip| EntryReader(EntryReaderInner::Bytes(zip))));
        }
        let Some(file_cell) = &self.file_source else {
            return Ok(None);
        };
        let mut file = file_cell.borrow_mut();
        let io_slot = file.io_error.clone();
        file.seek(SeekFrom::Start(0))?;
        match zip::ZipArchive::new(BufReader::with_capacity(STREAM_BUF_BYTES, RefMutFile(file))) {
            Ok(zip) => {
                io_slot.check()?;
                Ok(Some(EntryReader(EntryReaderInner::File(zip, io_slot))))
            }
            Err(_) => {
                io_slot.check()?;
                Err(std::io::Error::other("archive changed while reopening for media check"))
            }
        }
    }
}

fn build_entry_index(entries: &[Entry]) -> HashMap<String, EntrySlot> {
    observation_contract! {
        rules: "-";
        collections: "type.HashMap*3";
        scope: "internal once-per-package case-insensitive index of non-directory entries";
        loss: "raw entries may be an examined prefix";
        fallback: "callers retain Package completeness flags; missing key is never established absence by itself";
        package_loss: "independent";
    }

    let mut index: HashMap<String, EntrySlot> = HashMap::new();
    for (i, e) in entries.iter().enumerate() {
        if e.is_dir {
            continue;
        }
        let key = e.name.to_ascii_lowercase();
        index.entry(key).and_modify(|slot| slot.unique = false).or_insert(EntrySlot { first: i, unique: true });
    }
    index
}

fn build_rels_index(rels: &[RelsPart]) -> HashMap<String, RelIndices> {
    observation_contract! {
        rules: "-";
        collections: "type.HashMap*3";
        scope: "internal once-per-package case-insensitive index of parsed relationships parts";
        loss: "none beyond the underlying rels slice";
        fallback: "declaration order preserved for first-wins lookups and all matching records checked for completeness";
        package_loss: "independent";
    }

    let mut index: HashMap<String, RelIndices> = HashMap::new();
    for (i, rp) in rels.iter().enumerate() {
        let key = rp.name.to_ascii_lowercase();
        match index.entry(key) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(RelIndices::One(i));
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => match slot.get_mut() {
                RelIndices::One(first) => {
                    let first = *first;
                    *slot.get_mut() = RelIndices::Many(vec![first, i]);
                }
                RelIndices::Many(indices) => indices.push(i),
            },
        }
    }
    index
}

fn build_collapsed_names_lower(collapsed_names: &HashSet<String>) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*3";
        scope: "internal once-per-package lowercased view of collapsed_names";
        loss: "none beyond collapsed_names";
        fallback: "empty when collapsed_names is empty";
        package_loss: "independent";
    }

    if collapsed_names.is_empty() { HashSet::new() } else { collapsed_names.iter().map(|name| name.to_ascii_lowercase()).collect() }
}

fn build_reachable_trimmed(reachable: &HashSet<String>) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*3";
        scope: "internal once-per-package leading-slash-trimmed view of reachable";
        loss: "none beyond reachable";
        fallback: "empty unless reachable holds a leading-slash spelling";
        package_loss: "independent";
    }

    if reachable.iter().any(|name| name.starts_with('/')) {
        reachable.iter().map(|name| name.trim_start_matches('/').to_string()).collect()
    } else {
        HashSet::new()
    }
}

fn read_verified_zip_entry_into<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    entry: &Entry,
    max_bytes: u64,
    io_slot: Option<&IoErrorSlot>,
    is_file: bool,
    buf: &mut Vec<u8>,
) -> std::io::Result<bool> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "re-read one verified zip entry into a caller-owned buffer, checking record identity, exact length, EOF, and checksum against the first pass";
        loss: "underlying I/O error or changed archive source";
        fallback: "propagate OS I/O or changed-file errors on disk sources; return Ok(false) on non-file failure so caller notes coverage loss";
        package_loss: "independent";
    }
    buf.clear();
    let check_io = || -> std::io::Result<()> { io_slot.map_or(Ok(()), IoErrorSlot::check) };
    let fail = |msg: String| -> std::io::Result<bool> {
        check_io()?;
        if is_file { Err(std::io::Error::other(msg)) } else { Ok(false) }
    };
    let Some(id) = entry.reload else {
        return fail(format!("missing first-pass identity for {}", entry.name));
    };
    if id.decompressed_len > max_bytes {
        return fail(format!("entry {} length exceeds per-part limit on reload", entry.name));
    }
    let mut f = match zip.by_index(id.zip_index) {
        Ok(f) => {
            check_io()?;
            f
        }
        Err(_) => return fail(format!("archive changed: could not reopen {}", entry.name)),
    };
    let raw_name = f.name();
    let name_matches = raw_name.trim_start_matches('/') == entry.name && raw_name.len() == entry.name.len().saturating_add(id.leading_slashes);
    let identity_matches = !f.is_dir()
        && name_matches
        && f.header_start() == id.header_start
        && f.data_start() == id.data_start
        && f.compressed_size() == id.compressed_size
        && f.crc32() == id.crc32
        && f.compression() == id.compression;
    if !identity_matches {
        return fail(format!("archive entry {} changed between reads", entry.name));
    }
    // `id.decompressed_len` was already verified in pass 1 and checked `<= max_bytes`, so reserving
    // `expected + 1` avoids repeated doubling reallocs (and allocator retention across parts).
    let target_cap = usize::try_from(id.decompressed_len.saturating_add(1)).unwrap_or(0);
    if buf.capacity() < target_cap {
        buf.reserve_exact(target_cap - buf.len());
    }
    // Reading with `take(expected + 1)` requires true EOF at `expected` bytes (so zip's CRC32
    // verification also runs to completion against `f.crc32() == id.crc32`) while rejecting both
    // shorter and longer replacement streams.
    if (&mut f).take(id.decompressed_len.saturating_add(1)).read_to_end(buf).is_err() {
        return fail(format!("archive entry {} failed decompression or checksum on re-read", entry.name));
    }
    check_io()?;
    if buf.len() as u64 != id.decompressed_len || buf.get(..usize::from(entry.prefix_len)) != Some(&entry.prefix[..usize::from(entry.prefix_len)]) {
        return fail(format!("archive entry {} payload changed between reads", entry.name));
    }
    Ok(true)
}

fn read_verified_zip_entry<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    entry: &Entry,
    max_bytes: u64,
    io_slot: Option<&IoErrorSlot>,
    is_file: bool,
) -> std::io::Result<Option<Vec<u8>>> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "re-read one verified zip entry, checking record identity, exact length, EOF, and checksum against the first pass";
        loss: "underlying I/O error or changed archive source";
        fallback: "propagate OS I/O or changed-file errors on disk sources; return Ok(None) on non-file failure so caller notes coverage loss";
        package_loss: "independent";
    }
    let mut buf = Vec::new();
    if read_verified_zip_entry_into(zip, entry, max_bytes, io_slot, is_file, &mut buf)? { Ok(Some(buf)) } else { Ok(None) }
}

/// Check compound-file directory-sector integrity and stream completeness for encrypted-package
/// detection: `EncryptedPackage` must be present in full (`>= 8` bytes), `EncryptionInfo` must be
/// complete when present (rights-managed packages have none), and any partial last sector must
/// either leave the file openable without it or consist of whole 128-byte directory entries that
/// still open when zero-padded to a full sector.
fn is_encrypted_package_cfb(mut data: std::borrow::Cow<'_, [u8]>) -> bool {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "compound-file completeness and directory-sector integrity check for encrypted-package detection";
        loss: "corrupt, truncated, or unreadable compound-file header, directory, or streams";
        fallback: "returns false so caller emits PKG-NOT-ZIP instead of Incomplete";
        package_loss: "independent";
    }
    const ENTRY: usize = 128;
    let sector = {
        let bytes: &[u8] = &data;
        let Ok(cf) = craft_cfb::CompoundFile::open(bytes) else {
            return false;
        };
        // `craft_cfb` opens a file cut inside its directory, without the entries after the cut, which
        // could include `EncryptionInfo`. Without the partial last sector, such a file no longer opens.
        // A last sector of whole directory entries (128 bytes) may be one its writer did not pad, or a
        // cut between two entries. `craft_cfb` ignores a link to a missing entry, so pad the sector with
        // zeros: a lost entry that is still linked then reads as one linking to the root, and the open fails.
        let sector = cf.sector_size();
        let last = bytes.len() % sector;
        let opens = |b: &[u8]| craft_cfb::CompoundFile::open(b).is_ok();
        let trimmed_ok = last == 0 || bytes.get(..bytes.len() - last).is_some_and(opens);
        if !trimmed_ok && !last.is_multiple_of(ENTRY) {
            return false;
        }
        let complete = |name: &str, least: u64| {
            let stream = cf.find(name).ok().and_then(|id| Some((id, cf.entry(id)?.size)));
            stream.is_some_and(|(id, size)| size >= least && cf.copy_stream_range(id, 0, size, std::io::sink()).is_ok())
        };
        // An `EncryptedPackage` starts with the size of what it holds, 8 bytes.
        let streams_ok = complete("EncryptedPackage", 8) && (cf.find("EncryptionInfo").is_err() || complete("EncryptionInfo", 0));
        if trimmed_ok {
            return streams_ok;
        }
        if !streams_ok {
            return false;
        }
        sector
    };
    let last = data.len() % sector;
    let Some(padded_len) = data.len().checked_add(sector - last) else {
        return false;
    };
    let buf = data.to_mut();
    buf.resize(padded_len, 0);
    craft_cfb::CompoundFile::open(buf).is_ok()
}

/// Is the input a compound file holding a complete `EncryptedPackage` stream (an encrypted package:
/// password-protected or rights-managed)? A file cut short can still open as a compound file, but it
/// is damage. So the stream must be there in full, and so must `EncryptionInfo` when present (a
/// rights-managed package has none). Underlying OS I/O errors propagate; any format/open error
/// means "not known to be encrypted". Streams are walked into a sink, never allocated; `craft_cfb`
/// bounds every chain by the input's length.
fn is_encrypted_package(reader: &mut ArchiveReader<'_>, max_bytes: usize) -> std::io::Result<bool> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }
    const CFB_MAGIC: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
    let mut head = [0u8; 8];
    if reader.read_exact_at(0, &mut head)?.is_none() || head != CFB_MAGIC {
        return Ok(false);
    }
    match reader {
        ArchiveReader::Bytes(cursor) => Ok(is_encrypted_package_cfb(std::borrow::Cow::Borrowed(cursor.get_ref()))),
        ArchiveReader::File(file_reader) => {
            let len = usize::try_from(file_reader.get_ref().len).unwrap_or(max_bytes).min(max_bytes);
            file_reader.seek(SeekFrom::Start(0))?;
            let mut buf = Vec::with_capacity(len.min(1 << 20));
            file_reader.take(len as u64).read_to_end(&mut buf)?;
            file_reader.get_ref().io_error.check()?;
            Ok(is_encrypted_package_cfb(std::borrow::Cow::Owned(buf)))
        }
    }
}

/// Report an input that is not a readable zip: an encrypted package is only unexamined
/// (Incomplete), anything else is `PKG-NOT-ZIP`. Propagates underlying disk I/O errors.
fn report_not_zip(reader: &mut ArchiveReader<'_>, acc: &mut Acc) -> std::io::Result<()> {
    observation_contract! {
        rules: "PKG-NOT-ZIP";
        collections: "-";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }
    if is_encrypted_package(reader, acc.limits.input_bytes)? {
        acc.note("the file is encrypted (an encrypted package); its contents were not examined".to_string());
        acc.set_incomplete();
        return Ok(());
    }
    acc.add(&crate::PKG_NOT_ZIP, None, "the input is not a readable zip archive".to_string());
    Ok(())
}

enum BinaryStreamError {
    /// Terminal CRC32 mismatch reported by `zip::Crc32Reader` at EOF after every decompressed
    /// byte was already delivered; holds the exact total decompressed length.
    InvalidChecksum(u64),
    /// Non-checksum stream/decompression error after `u64` delivered bytes.
    Other(u64),
}

fn is_terminal_checksum_error(err: &std::io::Error) -> bool {
    err.kind() == std::io::ErrorKind::InvalidData && err.to_string() == "Invalid checksum"
}

/// Stream a non-text zip entry into a reused scratch buffer, retrying `Interrupted` reads,
/// enforcing `read_cap` while streaming and capturing only its 4-byte magic prefix. Returns
/// `Ok((decompressed_len, prefix, prefix_len))` or a [`BinaryStreamError`] distinguishing a proven
/// terminal CRC mismatch from a partial decoder failure.
fn stream_binary_entry<R: Read>(f: &mut R, read_cap: u64, scratch: &mut [u8]) -> Result<(u64, [u8; 4], u8), BinaryStreamError> {
    let mut prefix = [0u8; 4];
    let mut prefix_len: usize = 0;
    let mut read_total: u64 = 0;
    let mut limited = f.take(read_cap.saturating_add(1));
    loop {
        match limited.read(scratch) {
            Ok(0) => return Ok((read_total, prefix, prefix_len as u8)),
            Ok(n) => {
                if prefix_len < 4 {
                    let take = (4 - prefix_len).min(n);
                    prefix[prefix_len..prefix_len + take].copy_from_slice(&scratch[..take]);
                    prefix_len += take;
                }
                read_total = read_total.saturating_add(n as u64);
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(err) if is_terminal_checksum_error(&err) => return Err(BinaryStreamError::InvalidChecksum(read_total)),
            Err(_) => return Err(BinaryStreamError::Other(read_total)),
        }
    }
}

const REPLAY_DEFAULT_BUF_SIZE: usize = 8_192;
const REPLAY_PROBE_SIZE: usize = 32;
/// Maximum physical scratch allocation for corrupt-DEFLATE `read_to_end` replay (9 MiB).
/// Strictly above the 8,455,694-byte single-read bound (8,455,434 max RFC 1951 output from one
/// 8 KiB `zip` `BufReader` chunk + 260-byte `zlib-rs` `INFLATE_FAST_MIN_LEFT` threshold) so every
/// `Deflated` `ZipFile::read` behaves identically to an unbounded `Vec`.
pub(crate) const MAX_REPLAY_SCRATCH_BYTES: usize = 9 * 1024 * 1024;

fn grow_amortized(cap: usize, len: usize, additional: usize) -> usize {
    cap.saturating_mul(2).max(len.saturating_add(additional)).max(8)
}

fn read_retrying_interrupted<R: Read>(r: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    loop {
        match r.read(buf) {
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            other => return other,
        }
    }
}

/// Replay a failing compressed entry through a bounded virtual-`Vec` emulation of
/// `std::io::default_read_to_end`, matching `Vec::with_capacity(declared_size.min(read_cap).min(1 << 20))`
/// paired with `f.take(read_cap.saturating_add(1)).read_to_end(&mut buf)` while capping physical
/// scratch storage at [`MAX_REPLAY_SCRATCH_BYTES`] (9 MiB) grown lazily on demand.
fn stream_discard_with_read_to_end_bounds<R: Read>(f: &mut R, declared_size: u64, read_cap: u64, replay_scratch: &mut Vec<u8>) -> Result<u64, u64> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "bounded virtual-Vec read_to_end replay scratch capped at 9 MiB for one failing compressed binary entry";
        loss: "stream decompression failure";
        fallback: "return exact partial decompressed byte count delivered before failure";
        package_loss: "independent";
    }
    let start_cap = usize::try_from(declared_size.min(read_cap).min(1 << 20)).unwrap_or(1 << 20);
    let mut len: usize = 0;
    let mut cap: usize = start_cap;
    let mut initialized: usize = 0;
    let mut max_read_size: usize = REPLAY_DEFAULT_BUF_SIZE;
    let mut limited = f.take(read_cap.saturating_add(1));

    loop {
        if cap.saturating_sub(len) < REPLAY_PROBE_SIZE && cap == start_cap {
            let mut probe = [0u8; REPLAY_PROBE_SIZE];
            match read_retrying_interrupted(&mut limited, &mut probe) {
                Ok(0) => return Ok(len as u64),
                Ok(n) => {
                    if cap.saturating_sub(len) < n {
                        cap = grow_amortized(cap, len, n);
                    }
                    len = len.saturating_add(n);
                    initialized = initialized.saturating_sub(n);
                    continue;
                }
                Err(_) => return Err(len as u64),
            }
        }

        if cap.saturating_sub(len) < REPLAY_PROBE_SIZE {
            cap = grow_amortized(cap, len, REPLAY_PROBE_SIZE);
        }

        let spare_cap = cap.saturating_sub(len);
        let buf_cap = spare_cap.min(max_read_size);
        if initialized <= REPLAY_PROBE_SIZE && buf_cap > initialized {
            initialized = buf_cap;
        }

        let phys_len = initialized.min(MAX_REPLAY_SCRATCH_BYTES);
        if replay_scratch.len() < phys_len {
            replay_scratch.clear();
            replay_scratch.reserve_exact(phys_len);
            replay_scratch.resize(phys_len, 0);
        }

        match read_retrying_interrupted(&mut limited, &mut replay_scratch[..phys_len]) {
            Ok(0) => return Ok(len as u64),
            Ok(filled) => {
                len = len.saturating_add(filled);
                initialized = initialized.saturating_sub(filled);
                if filled == buf_cap && buf_cap == max_read_size {
                    max_read_size = max_read_size.saturating_mul(2);
                }
            }
            Err(_) => return Err(len as u64),
        }
    }
}

/// Snapshot of the reader's central-directory identity metadata needed to cross-check against our
/// bounded raw central-directory parser after releasing the archive reader.
struct ReaderSummary {
    central_directory_start: u64,
    offset: u64,
    len: usize,
    names: Vec<String>,
}

fn capture_reader_summary<R: Read + Seek>(zip: &zip::ZipArchive<R>, limit: usize) -> ReaderSummary {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "reader central-directory identity snapshot for cross-checking against raw directory records";
        loss: "archive exceeding entry budget skips full name list";
        fallback: "truncated prefix still validates start and archive offset";
        package_loss: "independent";
    }
    let len = zip.len();
    let mut names = Vec::new();
    if len <= limit {
        names.reserve(len);
        for i in 0..len {
            if let Some(name) = zip.name_for_index(i) {
                names.push(name.to_string());
            }
        }
    }
    ReaderSummary { central_directory_start: zip.central_directory_start(), offset: zip.offset(), len, names }
}

/// Per-entry first-pass metadata captured before streaming, carried into `ReloadIdentity` on
/// success or used to replay corrupt compressed streams on failure.
#[derive(Clone, Copy)]
struct EntryMeta {
    zip_index: usize,
    leading_slashes: usize,
    header_start: u64,
    data_start: u64,
    compressed_size: u64,
    declared_size: u64,
    crc32: u32,
    compression: zip::CompressionMethod,
}

impl EntryMeta {
    fn into_reload_identity(self, decompressed_len: u64) -> ReloadIdentity {
        ReloadIdentity {
            zip_index: self.zip_index,
            leading_slashes: self.leading_slashes,
            header_start: self.header_start,
            data_start: self.data_start,
            compressed_size: self.compressed_size,
            decompressed_len,
            crc32: self.crc32,
            compression: self.compression,
        }
    }
}

struct LoadIoContext<'a> {
    io_slot: Option<&'a IoErrorSlot>,
    is_file: bool,
}

impl LoadIoContext<'_> {
    fn check_io_error(&self) -> std::io::Result<()> {
        self.io_slot.map_or(Ok(()), IoErrorSlot::check)
    }
}

struct ReplayEntry {
    name: String,
    meta: EntryMeta,
    read_cap: u64,
}

enum LoadEntryResult {
    Done(Entry),
    /// A compressed binary entry failed streaming decompression with a non-checksum error; replay
    /// through a loader-owned reusable bounded virtual-`Vec` `read_to_end` discard buffer (<= 9 MiB)
    /// so partial-output budget accounting matches `read_to_end` without accumulating whole-part output.
    ReplayCorrupt(ReplayEntry),
}

/// Read one opened non-directory zip entry while enforcing `part_bytes` and `total_bytes`.
/// Text parts (`.xml`/`.rels`) are decoded zero-copy and their raw buffer is dropped; binary
/// parts stream through `scratch` keeping only their 4-byte magic prefix. Underlying disk I/O
/// errors propagate immediately.
fn load_opened_entry<R: Read>(
    f: &mut R,
    name: String,
    meta: EntryMeta,
    total: &mut u64,
    scratch: &mut [u8],
    io_ctx: &LoadIoContext<'_>,
    acc: &mut Acc,
) -> std::io::Result<LoadEntryResult> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "bounded read of one non-directory zip entry under per-part and total byte limits (text parts decoded zero-copy; binary parts streamed through scratch keeping a 4-byte prefix)";
        loss: "declared or decompressed per-part/total byte limit exceeded, decompression or checksum failure, or underlying I/O error";
        fallback: "propagate OS I/O errors immediately; skip oversized declared entries or charge partial/decompressed bytes on read failure/overflow, mark the package incomplete with a coverage note, and return an unavailable entry (content_unavailable), or request ReplayCorrupt on a non-checksum compressed binary failure";
        package_loss: "independent";
    }
    let limits = acc.limits;
    if meta.declared_size > limits.part_bytes {
        acc.note(format!("part {name} is larger than the {}-byte per-part limit and was not checked", limits.part_bytes));
        acc.set_incomplete();
        return Ok(LoadEntryResult::Done(blank_entry(name, false)));
    }
    if total.saturating_add(meta.declared_size) > limits.total_bytes {
        acc.note(format!("part {name} would take the package past the {}-byte total limit and was not checked", limits.total_bytes));
        acc.set_incomplete();
        return Ok(LoadEntryResult::Done(blank_entry(name, false)));
    }
    let remaining_total = limits.total_bytes.saturating_sub(*total);
    let read_cap = limits.part_bytes.min(remaining_total);
    if is_text_part(&name) {
        let mut buf = Vec::with_capacity(meta.declared_size.min(read_cap).min(1 << 20) as usize);
        let read_res = f.take(read_cap.saturating_add(1)).read_to_end(&mut buf);
        io_ctx.check_io_error()?;
        match read_res {
            Ok(_) if buf.len() as u64 > limits.part_bytes => {
                *total = total.saturating_add(buf.len() as u64);
                acc.note(format!("part {name} decompresses past the {}-byte per-part limit and was not checked", limits.part_bytes));
                acc.set_incomplete();
                Ok(LoadEntryResult::Done(blank_entry(name, false)))
            }
            Ok(_) if total.saturating_add(buf.len() as u64) > limits.total_bytes => {
                *total = total.saturating_add(buf.len() as u64);
                acc.note(format!("part {name} would take the package past the {}-byte total limit and was not checked", limits.total_bytes));
                acc.set_incomplete();
                Ok(LoadEntryResult::Done(blank_entry(name, false)))
            }
            Ok(_) => {
                let len = buf.len() as u64;
                *total = total.saturating_add(len);
                Ok(LoadEntryResult::Done(text_entry(name, meta.into_reload_identity(len), buf)))
            }
            Err(_) => {
                *total = total.saturating_add(buf.len() as u64);
                acc.note(format!("part {name} could not be decompressed and was not checked"));
                acc.set_incomplete();
                Ok(LoadEntryResult::Done(blank_entry(name, false)))
            }
        }
    } else {
        let stream_res = stream_binary_entry(f, read_cap, scratch);
        io_ctx.check_io_error()?;
        match stream_res {
            Ok((len, _, _)) if len > limits.part_bytes => {
                *total = total.saturating_add(len);
                acc.note(format!("part {name} decompresses past the {}-byte per-part limit and was not checked", limits.part_bytes));
                acc.set_incomplete();
                Ok(LoadEntryResult::Done(blank_entry(name, false)))
            }
            Ok((len, _, _)) if total.saturating_add(len) > limits.total_bytes => {
                *total = total.saturating_add(len);
                acc.note(format!("part {name} would take the package past the {}-byte total limit and was not checked", limits.total_bytes));
                acc.set_incomplete();
                Ok(LoadEntryResult::Done(blank_entry(name, false)))
            }
            Ok((len, prefix, prefix_len)) => {
                *total = total.saturating_add(len);
                Ok(LoadEntryResult::Done(binary_entry(name, meta.into_reload_identity(len), prefix, prefix_len)))
            }
            Err(BinaryStreamError::InvalidChecksum(partial)) => {
                // `Crc32Reader` verifies the checksum only after the inner reader reaches EOF, so
                // every decompressed byte was already delivered and counted in `partial`.
                *total = total.saturating_add(partial);
                acc.note(format!("part {name} could not be decompressed and was not checked"));
                acc.set_incomplete();
                Ok(LoadEntryResult::Done(blank_entry(name, false)))
            }
            Err(BinaryStreamError::Other(partial)) => {
                if meta.compression != zip::CompressionMethod::Stored {
                    return Ok(LoadEntryResult::ReplayCorrupt(ReplayEntry { name, meta, read_cap }));
                }
                *total = total.saturating_add(partial);
                acc.note(format!("part {name} could not be decompressed and was not checked"));
                acc.set_incomplete();
                Ok(LoadEntryResult::Done(blank_entry(name, false)))
            }
        }
    }
}

/// Replay a failed compressed binary stream through a loader-owned reusable virtual-`Vec`
/// `read_to_end` discard buffer (lazily allocated on first corrupt entry and capped at
/// [`MAX_REPLAY_SCRATCH_BYTES`]) so partial decompressed bytes produced before a DEFLATE/format
/// error match `read_to_end` byte-for-byte without accumulating whole-part output or churning
/// per-entry large allocations under allocator page retention.
fn replay_corrupt_binary_entry<R: Read + Seek>(
    zip: &mut zip::ZipArchive<R>,
    req: ReplayEntry,
    total: &mut u64,
    replay_scratch: &mut Vec<u8>,
    io_ctx: &LoadIoContext<'_>,
    acc: &mut Acc,
) -> std::io::Result<Entry> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "reusable loader-owned replay scratch buffer lazily grown up to 9 MiB across failing compressed binary entries";
        loss: "archive reopen or decompression failure";
        fallback: "propagate OS I/O or changed-file errors on disk sources; charge exact read_to_end partial byte count and mark part incomplete";
        package_loss: "independent";
    }
    let name = req.name;
    let meta = req.meta;
    let read_cap = req.read_cap;
    let mut f = match zip.by_index(meta.zip_index) {
        Ok(f) => {
            io_ctx.check_io_error()?;
            f
        }
        Err(_) => {
            io_ctx.check_io_error()?;
            if io_ctx.is_file {
                return Err(std::io::Error::other(format!("archive changed while re-reading {name}")));
            }
            acc.note(format!("part {name} could not be decompressed and was not checked"));
            acc.set_incomplete();
            return Ok(blank_entry(name, false));
        }
    };
    #[cfg(test)]
    let replay_before = (replay_scratch.as_ptr() as usize, replay_scratch.capacity());
    let read_res = stream_discard_with_read_to_end_bounds(&mut f, meta.declared_size, read_cap, replay_scratch);
    #[cfg(test)]
    tests::record_replay_scratch(replay_before, (replay_scratch.as_ptr() as usize, replay_scratch.capacity()));
    io_ctx.check_io_error()?;
    match read_res {
        Err(partial) => {
            *total = total.saturating_add(partial);
            acc.note(format!("part {name} could not be decompressed and was not checked"));
            acc.set_incomplete();
            Ok(blank_entry(name, false))
        }
        Ok(len) => {
            if io_ctx.is_file {
                return Err(std::io::Error::other(format!("archive entry {name} changed while reading")));
            }
            *total = total.saturating_add(len);
            acc.note(format!("part {name} could not be decompressed and was not checked"));
            acc.set_incomplete();
            Ok(blank_entry(name, false))
        }
    }
}

/// Mark a batch of pending unconventional XML entries unavailable with explicit coverage notes.
fn mark_unconventional_xml_unreadable(entries: &mut [Entry], pending: &[usize], acc: &mut Acc) {
    for &idx in pending {
        if let Some(e) = entries.get_mut(idx) {
            e.content_unavailable = true;
            acc.note(format!("part {} could not be re-read and was not checked", e.name));
        }
    }
    acc.set_incomplete();
}

/// Decode entries classified as XML by content type or relationship role whose filenames did not
/// end with `.xml`/`.rels` (H5). Reads only those entries on demand from the archive reader,
/// verifying record identity, length, EOF, and checksum. Disk I/O or changed-file errors propagate.
fn decode_unconventional_xml_entries(
    reader: &mut ArchiveReader<'_>,
    entries: &mut [Entry],
    xml_parts: &HashSet<String>,
    part_bytes: u64,
    acc: &mut Acc,
) -> std::io::Result<()> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1,type.Vec*1";
        scope: "on-demand verified decode of non-.xml/.rels parts classified as XML by content type or role";
        loss: "archive reopen or read error";
        fallback: "propagate OS I/O or changed-file errors on disk sources; record coverage loss and mark unavailable on non-file failure";
        package_loss: "independent";
    }
    let pending: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter_map(|(idx, e)| {
            (!e.is_dir && e.decoded.is_none() && e.decode_error.is_none() && e.has_bytes && xml_parts.contains(&e.name.to_ascii_lowercase()))
                .then_some(idx)
        })
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    let is_file = reader.is_file();
    let io_slot = reader.io_error_slot();
    let check_io = || -> std::io::Result<()> { io_slot.as_ref().map_or(Ok(()), IoErrorSlot::check) };
    if let Err(err) = reader.seek_discarding_buffer(SeekFrom::Start(0)) {
        check_io()?;
        if is_file {
            return Err(err);
        }
        mark_unconventional_xml_unreadable(entries, &pending, acc);
        return Ok(());
    }
    let mut zip = match zip::ZipArchive::new(reader) {
        Ok(zip) => {
            check_io()?;
            zip
        }
        Err(_) => {
            check_io()?;
            if is_file {
                return Err(std::io::Error::other("archive changed while reopening unconventional XML parts"));
            }
            mark_unconventional_xml_unreadable(entries, &pending, acc);
            return Ok(());
        }
    };
    for idx in pending {
        let Some(e) = entries.get_mut(idx) else { continue };
        match read_verified_zip_entry(&mut zip, e, part_bytes, io_slot.as_ref(), is_file)? {
            Some(buf) => decode_entry_bytes(e, buf),
            None => {
                e.content_unavailable = true;
                acc.note(format!("part {} could not be re-read and was not checked", e.name));
                acc.set_incomplete();
            }
        }
    }
    check_io()?;
    Ok(())
}

/// Load a zip into the package model. Underlying OS I/O or changed-file errors return `Err`;
/// `Ok(None)` is returned only when the input is not a readable zip (after `PKG-NOT-ZIP` or an
/// encrypted-package coverage note) or when the raw central directory disagrees with the reader.
pub(crate) fn load<'a>(source: impl Into<ArchiveSource<'a>>, acc: &mut Acc) -> std::io::Result<Option<Package>> {
    observation_contract! {
        rules: "PKG-NO-CONTENT-TYPES,PKG-NO-MAIN,PKG-NOT-ZIP";
        collections: "field.entries*7,field.incomplete*6,field.rels*1,parser.parse_content_types*1,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "PKG-NO-CONTENT-TYPES,PKG-NO-MAIN";
    }

    acc.ran("PKG-NOT-ZIP");
    let mut reader = ArchiveReader::from_source(source.into());
    let is_file = reader.is_file();
    let io_slot = reader.io_error_slot();
    let io_ctx = LoadIoContext { io_slot: io_slot.as_ref(), is_file };
    let Ok(mut zip) = zip::ZipArchive::new(&mut reader) else {
        io_ctx.check_io_error()?;
        report_not_zip(&mut reader, acc)?;
        io_ctx.check_io_error()?;
        return Ok(None);
    };
    io_ctx.check_io_error()?;
    let limits = acc.limits;
    let entries_truncated = zip.len() > limits.entries;
    if entries_truncated {
        acc.note(format!("the archive declares {} entries; only the first {} were examined", zip.len(), limits.entries));
        acc.set_incomplete();
    }
    let limit = zip.len().min(limits.entries);
    let mut entries = Vec::new();
    let mut total: u64 = 0;
    // Set when an entry that failed to open could not be named at all. Its identity is unknown, so
    // nothing can be concluded about what is absent from the package while it is set.
    let mut unknown_unreadable = false;
    let mut scratch = vec![0u8; SCRATCH_BUF_BYTES];
    let mut replay_scratch = Vec::new();
    for i in 0..limit {
        // The identity is read before opening: `by_index` holds a mutable borrow of the archive for
        // the whole match, so the name must be cloned first. Both come from the same table, keyed by
        // the same index, so the recovered name can never disagree with the entry that failed.
        let name = zip.name_for_index(i).map(|n| n.trim_start_matches('/').to_string());
        let mut f = match zip.by_index(i) {
            Ok(f) => {
                io_ctx.check_io_error()?;
                f
            }
            Err(_) => {
                io_ctx.check_io_error()?;
                let described = match &name {
                    Some(n) => format!("entry {i} ({n})"),
                    None => format!("entry {i}"),
                };
                acc.note(format!("{described} could not be read from the archive and was not checked"));
                acc.set_incomplete();
                match name {
                    // A directory entry: never register it as a part (the readable path skips
                    // directories too, and the unreadable path must not invent one).
                    Some(n) if n.ends_with('/') => entries.push(blank_entry(n, true)),
                    // Register the part as present-but-unchecked. Its content is marked unavailable,
                    // which is what makes every cross-part check that would conclude absence from it
                    // skip; the marker, not the mere registration, is the mechanism.
                    Some(n) => entries.push(blank_entry(n, false)),
                    // `name_for_index` and `by_index` index the same table and the loop is bounded
                    // by `zip.len()`, so this should be unreachable. If it happens, an entry of
                    // unknown identity exists: it could be any part, so no absence conclusion is
                    // established (see `Acc::set_unknown_unreadable` and `ABSENCE_RULES`).
                    None => unknown_unreadable = true,
                }
                continue;
            }
        };
        let raw_name = f.name();
        let name = raw_name.trim_start_matches('/').to_string();
        let leading_slashes = raw_name.len().saturating_sub(name.len());
        if f.is_dir() {
            entries.push(blank_entry(name, true));
            continue;
        }
        let meta = EntryMeta {
            zip_index: i,
            leading_slashes,
            header_start: f.header_start(),
            data_start: f.data_start(),
            compressed_size: f.compressed_size(),
            declared_size: f.size(),
            crc32: f.crc32(),
            compression: f.compression(),
        };
        match load_opened_entry(&mut f, name, meta, &mut total, &mut scratch, &io_ctx, acc)? {
            LoadEntryResult::Done(entry) => entries.push(entry),
            LoadEntryResult::ReplayCorrupt(req) => {
                drop(f);
                entries.push(replay_corrupt_binary_entry(&mut zip, req, &mut total, &mut replay_scratch, &io_ctx, acc)?);
            }
        }
    }
    drop(replay_scratch);
    drop(scratch);
    let summary = capture_reader_summary(&zip, limits.entries);
    drop(zip);

    let (cd, directory_disagreement) = reader_checked_directory(&mut reader, &summary, acc.limits.entries, acc)?;
    io_ctx.check_io_error()?;
    unknown_unreadable |= directory_disagreement;
    if directory_disagreement {
        // The reader may have retained an arbitrary decoded-name twin. Even a
        // source-local finding would attribute that record's contents to an
        // unproven part identity, so do not inspect the selected bodies.
        acc.note("the selected entry bodies were not checked because their directory identities could not be established".to_string());
        acc.set_unknown_unreadable();
        acc.set_incomplete();
        return Ok(None);
    }
    let directory_truncated = cd.as_ref().is_none_or(|dir| dir.truncated);
    let (collapsed_names, unexplained) = check_duplicate_entries(cd.as_ref(), summary.len, acc);
    unknown_unreadable |= unexplained;
    if unknown_unreadable {
        acc.set_unknown_unreadable();
    }
    check_case_collisions(cd.as_ref(), &entries, acc);

    let ct_at = entries.iter().position(|e| !e.is_dir && e.name.eq_ignore_ascii_case("[Content_Types].xml"));
    acc.ran("PKG-NO-CONTENT-TYPES");
    let content_types_present = ct_at.is_some();
    // The archive suffix may hold the manifest; a prefix cannot establish its absence.
    if !content_types_present && !entries_truncated {
        acc.add(
            &crate::PKG_NO_CONTENT_TYPES,
            None,
            "the package has no [Content_Types].xml part, so part content types cannot be resolved".to_string(),
        );
    }
    let mut content_types = ContentTypes { incomplete: !content_types_present && entries_truncated, ..ContentTypes::default() };
    let mut ct_guard = ParseGuard::new(limits.events, limits.depth);
    if let Some(e) = ct_at.and_then(|i| entries.get(i))
        && let Some(text) = &e.decoded
        && parse_content_types(text, &mut content_types, limits.entries, &mut ct_guard)
    {
        content_types.incomplete = true;
        acc.note(format!("[Content_Types].xml declares more than {} entries; later ones were not recorded", limits.entries));
        acc.set_incomplete();
    }
    if ct_guard.exhausted() {
        content_types.incomplete = true;
        acc.note(format!("[Content_Types].xml exceeded the XML {} budget; later declarations were not recorded", ct_guard.budget()));
        acc.set_incomplete();
    }

    content_types.incomplete |= ct_at.and_then(|i| entries.get(i)).is_some_and(|e| e.content_unavailable);
    if content_types.incomplete {
        // Parser errors suppress manifest-dependent checks just as budget stops do.
        acc.note("[Content_Types].xml declarations were not fully examined; dependent absence checks were skipped".to_string());
        acc.set_incomplete();
    }

    let mut rels = load_rels(&entries, acc);
    align_targets_with_entries(&entries, &mut rels, !entries_truncated && !unknown_unreadable);

    // Classify XML parts once (J4) and decode every classified part, whichever its file name, so a
    // supporting or story part with an unconventional name still has its checks run (H5). The
    // classification is content type (+xml / text/xml / the rels type) OR a recognised relationship
    // role.
    let package_rels = rels
        .iter()
        .filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels"))
        .find(|r| r.incomplete)
        .or_else(|| rels.iter().find(|r| r.name.eq_ignore_ascii_case("_rels/.rels")));
    let package_rels_unavailable = entries.iter().any(|e| !e.is_dir && e.name.eq_ignore_ascii_case("_rels/.rels") && e.content_unavailable);
    let discovery_complete = !entries_truncated
        && !unknown_unreadable
        && !directory_truncated
        && !package_rels_unavailable
        && !package_rels.is_some_and(|rp| rp.incomplete);
    let xml_parts = classified_xml_parts(&entries, &content_types, &rels, discovery_complete);
    decode_unconventional_xml_entries(&mut reader, &mut entries, &xml_parts, limits.part_bytes, acc)?;
    io_ctx.check_io_error()?;

    acc.ran("PKG-NO-MAIN");
    let package_rels_collapsed = collapsed_names.iter().any(|name| name.eq_ignore_ascii_case("_rels/.rels"));
    let main_ambiguous = package_rels_collapsed
        || competing_targets(rels.iter().filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels")), is_office_document_relationship);
    let main_loss = match (package_rels_collapsed, main_ambiguous) {
        (true, _) => Some("the package main is unproven because _rels/.rels is duplicated; the other record was not examined"),
        (false, true) => Some(
            "ambiguous officeDocument selection for the package: distinct official targets compete; owner-dependent document checks were skipped",
        ),
        (false, false) => None,
    };
    if let Some(note) = main_loss {
        acc.note(note.to_string());
        acc.set_incomplete();
    }
    let main = rels
        .iter()
        .filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels"))
        .flat_map(|rp| rp.rels.iter())
        .find(|r| !r.external && is_office_document_relationship(&r.kind))
        .and_then(|r| r.target_abs.as_deref())
        .and_then(|t| canonical(&entries, t));
    let main = main_selection(main, package_rels_collapsed, main_ambiguous, discovery_complete);
    if matches!(main, Resolution::Absent) {
        acc.add(&crate::PKG_NO_MAIN, None, no_main_message(&rels));
    }
    let main_name = match &main {
        Resolution::One(name) => Some(name.as_str()),
        Resolution::Absent | Resolution::Ambiguous(_) | Resolution::Unknown(_) => None,
    };
    let glossary = if main_ambiguous {
        Resolution::Unknown("package main is ambiguous")
    } else {
        glossary_part(&entries, &content_types, &rels, main_name, !entries_truncated && !unknown_unreadable && !directory_truncated)
    };
    let glossary_ambiguous = matches!(glossary, Resolution::Ambiguous(_));
    if let Resolution::Ambiguous(reason) = &glossary {
        acc.note(format!("ambiguous glossaryDocument selection: {reason}; owner-dependent document checks were skipped"));
        acc.set_incomplete();
    } else if let Resolution::Unknown(reason) = &glossary {
        acc.note(format!(
            "unknown glossaryDocument selection: {reason}; no owner was established by selection; independently typed roots remain checkable"
        ));
        acc.set_incomplete();
    }
    let roots_ambiguous = main_ambiguous || glossary_ambiguous;
    let reachable = reachability(&rels, main_name);
    let reachable_trimmed = build_reachable_trimmed(&reachable);
    let entry_index = build_entry_index(&entries);
    let collapsed_names_lower = build_collapsed_names_lower(&collapsed_names);
    let rels_index = build_rels_index(&rels);
    let entry_names = entries.iter().filter(|e| !e.is_dir).map(|e| e.name.to_ascii_lowercase()).collect();
    Ok(Some(Package {
        entries,
        entry_index,
        collapsed_names,
        collapsed_names_lower,
        content_types,
        content_types_present,
        rels,
        rels_index,
        main,
        glossary,
        roots_ambiguous,
        reachable,
        reachable_trimmed,
        entry_names,
        xml_parts,
        entries_truncated,
        identity_incomplete: unknown_unreadable,
        directory_truncated,
        file_source: reader.into_file().map(RefCell::new),
    }))
}

fn main_selection(main: Option<String>, package_rels_collapsed: bool, main_ambiguous: bool, discovery_complete: bool) -> Resolution<String> {
    if package_rels_collapsed {
        Resolution::Unknown("_rels/.rels is duplicated")
    } else if main_ambiguous {
        Resolution::Ambiguous("distinct official targets compete")
    } else if !discovery_complete {
        // A retained target proves presence, not uniqueness: an unseen declaration
        // may select a competing document owner.
        Resolution::Unknown("officeDocument selection was not fully examined")
    } else {
        Resolution::discovered(main, discovery_complete)
    }
}

/// Whether official relationships for one singleton role name distinct internal target parts.
/// Normalized paths identify parts case-insensitively; repeated edges to one part are harmless.
/// Missing or unreadable targets still compete, independently of their own package/XML findings.
fn competing_targets<'a>(rps: impl IntoIterator<Item = &'a RelsPart>, matches: impl Fn(&str) -> bool) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut target: Option<&str> = None;
    for rp in rps {
        for r in &rp.rels {
            if r.external || !matches(&r.kind) {
                continue;
            }
            if let Some(t) = r.target_abs.as_deref() {
                if target.is_some_and(|first| !first.eq_ignore_ascii_case(t)) {
                    return true;
                }
                target = Some(t);
            }
        }
    }
    false
}

/// Select the main document's official glossary target, else the unique glossary-content-typed
/// part. Multiple fallback candidates are unknown selection, never a ZIP-order tie-break.
pub(crate) fn glossary_part(
    entries: &[Entry],
    ct: &ContentTypes,
    rels: &[RelsPart],
    main: Option<&str>,
    entries_complete: bool,
) -> Resolution<String> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*3,field.rels*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if let Some(main) = main {
        let want = rels_part_name(main);
        let mut matching_rels = rels.iter().filter(|r| r.name.eq_ignore_ascii_case(&want));
        let rp = matching_rels.next();
        let duplicate_rels = matching_rels.next().is_some();
        if competing_targets(rp, |kind| relationship_kind(kind) == Some("glossaryDocument")) {
            return Resolution::Ambiguous("distinct official targets compete");
        }
        if duplicate_rels || rp.is_some_and(|r| r.incomplete) {
            return Resolution::Unknown("glossaryDocument relationships were not fully examined");
        }
        if let Some(rp) = rp
            && let Some(r) = rp.rels.iter().find(|r| !r.external && r.role.kind() == Some("glossaryDocument"))
            && let Some(t) = &r.target_abs
            && let Some(name) = canonical(entries, t)
        {
            if !entries_complete {
                return Resolution::Unknown("glossaryDocument relationships were not fully examined");
            }
            return Resolution::One(name);
        }
    }
    let mut candidates = entries.iter().filter(|e| !e.is_dir && ct.of(&e.name) == Some(GLOSSARY_CONTENT_TYPE));
    let Some(first) = candidates.next() else {
        let complete = entries_complete
            && !ct.incomplete
            && !entries.iter().any(|e| e.name.eq_ignore_ascii_case("[Content_Types].xml") && e.content_unavailable)
            && main.is_none_or(|owner| {
                let want = rels_part_name(owner);
                !rels.iter().any(|r| r.name.eq_ignore_ascii_case(&want) && r.incomplete)
                    && !entries.iter().any(|e| e.name.eq_ignore_ascii_case(&want) && e.content_unavailable)
            });
        return Resolution::discovered(None, complete);
    };
    if candidates.next().is_some() {
        return Resolution::Ambiguous("multiple glossary-content-typed fallback candidates compete");
    }
    if !entries_complete {
        return Resolution::Unknown("glossaryDocument candidates were not fully examined");
    }
    Resolution::One(first.name.clone())
}

/// A directory entry, or one whose bytes were skipped. A skipped file entry's content is
/// unavailable (a directory has no content to be unavailable).
fn blank_entry(name: String, is_dir: bool) -> Entry {
    Entry {
        name,
        prefix: [0; 4],
        prefix_len: 0,
        has_bytes: false,
        reload: None,
        is_dir,
        decoded: None,
        decode_error: None,
        malformed_doctype: None,
        utf8_declares_utf16: false,
        content_unavailable: !is_dir,
    }
}

/// Extract the leading up to 4 bytes of a slice into a fixed inline prefix.
fn capture_prefix(bytes: &[u8]) -> ([u8; 4], u8) {
    let mut prefix = [0u8; 4];
    let n = bytes.len().min(4);
    prefix[..n].copy_from_slice(&bytes[..n]);
    (prefix, n as u8)
}

/// A binary (non-`.xml`/non-`.rels`) file entry whose bytes were streamed through the scratch
/// buffer and verified within budgets; only its 4-byte magic prefix is retained in memory.
fn binary_entry(name: String, reload: ReloadIdentity, prefix: [u8; 4], prefix_len: u8) -> Entry {
    Entry {
        name,
        prefix,
        prefix_len,
        has_bytes: true,
        reload: Some(reload),
        is_dir: false,
        decoded: None,
        decode_error: None,
        malformed_doctype: None,
        utf8_declares_utf16: false,
        content_unavailable: false,
    }
}

/// A text (`.xml` or `.rels`) file entry: decoded once, strictly, reusing the `Vec<u8>` buffer
/// directly for UTF-8 so raw bytes are never held alongside decoded text.
fn text_entry(name: String, reload: ReloadIdentity, bytes: Vec<u8>) -> Entry {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let (prefix, prefix_len) = capture_prefix(&bytes);
    let (decoded, utf8_declares_utf16, decode_error, malformed_doctype) = match crate::scan::decode_strict_owned(bytes) {
        Ok(d) => (Some(d.text), d.utf8_declares_utf16, None, None),
        Err((e, doctype)) => (None, false, Some(e), doctype),
    };
    let content_unavailable = decode_error.is_some();
    Entry {
        name,
        prefix,
        prefix_len,
        has_bytes: true,
        reload: Some(reload),
        is_dir: false,
        decoded,
        decode_error,
        malformed_doctype,
        utf8_declares_utf16,
        content_unavailable,
    }
}

/// Decode a part identified as XML by its effective content type, whichever its file name (H5).
fn decode_entry_bytes(e: &mut Entry, bytes: Vec<u8>) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let (decoded, utf8_declares_utf16, decode_error, malformed_doctype) = match crate::scan::decode_strict_owned(bytes) {
        Ok(d) => (Some(d.text), d.utf8_declares_utf16, None, None),
        Err((err, doctype)) => (None, false, Some(err), doctype),
    };
    e.content_unavailable = decode_error.is_some();
    e.decoded = decoded;
    e.utf8_declares_utf16 = utf8_declares_utf16;
    e.decode_error = decode_error;
    e.malformed_doctype = malformed_doctype;
}

/// Whether a part is XML text (a part the XML pass decodes and parses).
pub(crate) fn is_text_part(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".xml") || l.ends_with(".rels")
}

/// Relationship kinds whose target is an XML part, for the single XML-part classification (J4).
/// Package-level `core-properties` is handled separately in [`classified_xml_parts`] so only
/// `_rels/.rels` can grant that role.
fn is_xml_relationship_kind(kind: &str) -> bool {
    relationship_kind(kind).is_some_and(|kind| {
        matches!(
            kind,
            "officeDocument"
                | "styles"
                | "numbering"
                | "settings"
                | "comments"
                | "commentsExtended"
                | "commentsIds"
                | "footnotes"
                | "endnotes"
                | "header"
                | "footer"
                | "glossaryDocument"
                | "theme"
                | "fontTable"
                | "customXml"
                | "customXmlProps"
        )
    })
}

/// The single classification of XML parts (J4), used by loading, decoding and `check_xml`: a part
/// whose effective content type is XML (`+xml` / `text/xml` / `application/xml`), a `.rels`
/// relationship part, or a part reached through a recognised XML relationship role. Returns the
/// lowercased names.
fn classified_xml_parts(entries: &[Entry], ct: &ContentTypes, rels: &[RelsPart], discovery_complete: bool) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*1,type.HashSet*9";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut role_targets: HashSet<String> = HashSet::new();
    let mut alt_chunk_targets: HashSet<String> = HashSet::new();
    let mut office_document_targets: HashSet<String> = HashSet::new();
    // An unreadable or partly examined relationships part, or an archive whose entries were not all
    // examined (truncation, an unidentifiable unreadable entry, an unavailable `_rels/.rels`), leaves
    // officeDocument and XML-role membership unknown, so no part may be excluded on the strength of
    // not being the main document or not being an XML role target.
    let exclusion_sound = discovery_complete && !rels.iter().any(|rp| rp.incomplete);
    for rp in rels {
        let is_package_rels = rp.name.eq_ignore_ascii_case("_rels/.rels");
        for r in &rp.rels {
            if is_package_rels
                && !r.external
                && is_office_document_relationship(&r.kind)
                && let Some(t) = &r.target_abs
            {
                office_document_targets.insert(t.trim_start_matches('/').to_ascii_lowercase());
            }
            if r.role.kind() == Some("aFChunk")
                && let Some(t) = &r.target_abs
            {
                alt_chunk_targets.insert(t.trim_start_matches('/').to_ascii_lowercase());
            }
            let xml_role = is_xml_relationship_kind(&r.kind)
                || (is_package_rels && r.target_mode == TargetMode::Internal && is_core_properties_relationship(&r.kind));
            if xml_role && let Some(t) = &r.target_abs {
                role_targets.insert(t.trim_start_matches('/').to_ascii_lowercase());
            }
        }
    }
    // The manifest is always XML-classified, independently of its own declarations (K1): an
    // Override-only manifest has no effective content type and no relationship role, so without
    // this it would never reach the XML scanner and an illegal reference or malformed syntax
    // inside it would go unreported.
    let mut set: HashSet<String> = HashSet::from(["[content_types].xml".to_string()]);
    for e in entries.iter().filter(|e| !e.is_dir) {
        let l = e.name.to_ascii_lowercase();
        // A whole package embedded through an altChunk is a zip whatever its `+xml` type says. A
        // part an XML relationship role also reaches (the officeDocument target among them) stays
        // XML-classified so `check_xml` still validates it, and so does every part while
        // package or relationship discovery is incomplete.
        if alt_chunk_targets.contains(&l)
            && exclusion_sound
            && !office_document_targets.contains(&l)
            && !role_targets.contains(&l)
            && e.prefix_bytes().is_some_and(is_zip_package)
        {
            continue;
        }
        if ct.of_is_xml(&e.name) || l.ends_with(".rels") || role_targets.contains(&l) {
            set.insert(l);
        }
    }
    set
}

/// Whether `bytes` begin with a zip local file header, the mark of an embedded package.
pub(crate) fn is_zip_package(bytes: &[u8]) -> bool {
    bytes.starts_with(b"PK\x03\x04")
}

/// Whether `name` is an XML part, by the classification stored on the package (J4).
pub(crate) fn is_xml_part(pkg: &Package, name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.xml_parts*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    pkg.xml_parts.contains(&name.to_ascii_lowercase())
}

/// Format an explanatory error message when the package lacks a valid main document part.
fn no_main_message(rels: &[RelsPart]) -> String {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut package_rels = rels.iter().filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels"));
    let Some(first) = package_rels.next() else {
        return "the package has no _rels/.rels part, so it has no main document part".to_string();
    };
    match std::iter::once(first).chain(package_rels).flat_map(|rp| rp.rels.iter()).find(|r| !r.external && is_office_document_relationship(&r.kind)) {
        None => "the package's _rels/.rels has no officeDocument relationship".to_string(),
        Some(r) => format!("the officeDocument relationship targets {}, which is not in the package", r.target_abs.as_deref().unwrap_or("")),
    }
}

/// Strip leading ASCII slash bytes (`/`) from a raw entry name.
fn trim_leading_slash(mut b: &[u8]) -> &[u8] {
    while let Some(rest) = b.strip_prefix(b"/") {
        b = rest;
    }
    b
}

/// Inspect the raw zip central directory for duplicate entry names and report `PKG-DUP-ENTRY` findings.
fn check_duplicate_entries(dir: Option<&CentralDirectory>, unique_count: usize, acc: &mut Acc) -> (HashSet<String>, bool) {
    observation_contract! {
        rules: "PKG-DUP-ENTRY";
        collections: "field.decoded_names*1,field.entries*1,type.HashMap*2,type.HashSet*3,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    // The zip reader collapses duplicate names into one entry, so the central directory itself is
    // read to see every stored name (a package may legally list the same name twice). The parse is
    // bounded by the entry budget, exactly as the entry loop is.
    let Some(dir) = dir else {
        // The selection helper has already distinguished unparsed from disputed bytes in
        // its note. Neither path ran duplicate checking, so neither may claim a clean PASS.
        acc.set_incomplete();
        return (HashSet::new(), false);
    };
    acc.ran("PKG-DUP-ENTRY");
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for n in &dir.decoded_names {
        *counts.entry(n.trim_start_matches('/')).or_default() += 1;
    }
    let excess = counts.values().map(|c| c.saturating_sub(1) as u64).sum();
    let mut dups: Vec<&str> = counts.into_iter().filter(|(_, c)| *c > 1).map(|(n, _)| n).collect();
    dups.sort_unstable();
    let mut collapsed_names = HashSet::new();
    for n in dups {
        acc.add(&crate::PKG_DUP_ENTRY, None, format!("the entry {n} appears more than once in the archive"));
        acc.note(format!("duplicate records for {n}: the other record's content was not examined; dependent absence checks were skipped"));
        collapsed_names.insert(n.to_string());
    }
    let unexplained = directory_residual(dir.total, unique_count, excess, dir.truncated).is_some_and(|n| n != 0);
    if unexplained {
        acc.note(
            "the zip directory record count disagrees with the reader after decoded duplicates; unaccounted records were not examined".to_string(),
        );
        acc.set_incomplete();
    }
    // The raw directory holds more records than the budget allowed the parse to examine. The
    // unexamined records' names (and so any duplicate among them) are unknown, so duplicate
    // checking did not cover the whole directory: mark it incomplete rather than let a truncated
    // scan return a clean PASS. This is where the loader's deduplicated `zip.len()` check cannot
    // see the truncation: a directory whose duplicates deduplicate to the entry budget passes that
    // check while raw records remain.
    if dir.truncated {
        acc.note(format!(
            "the zip central directory holds {} records, more than the {} examined; duplicate entry checking stopped early and later names were not checked",
            dir.total, acc.limits.entries
        ));
        acc.set_incomplete();
    }
    (collapsed_names, unexplained)
}

/// A complete directory must account for every reader entry and decoded duplicate.
/// A capped prefix cannot establish a count disagreement about its unexamined suffix.
fn directory_residual(total: u64, unique_count: usize, excess: u64, truncated: bool) -> Option<i128> {
    if truncated { None } else { Some(i128::from(total) - unique_count as i128 - i128::from(excess)) }
}

/// IEEE CRC32 for the Info-ZIP Unicode Path field (APPNOTE 4.6.9).
/// Names and extra fields are bounded by their 16-bit central-directory lengths.
fn name_crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320u32 & 0u32.wrapping_sub(crc & 1));
        }
    }
    !crc
}

/// Decode a central name as zip 3.0.0 does, before the package's leading-slash trim.
/// Unicode Path fields replace the current raw name in order, even with the UTF-8 flag.
/// Bad CRCs and non-UTF-8 replacements are rejected, never treated as fallback names.
fn decode_zip_name<'a>(mut raw: &'a [u8], utf8: bool, extra: &'a [u8]) -> Option<String> {
    let mut unicode = false;
    let mut offset = 0usize;
    while offset < extra.len() {
        let tag = u16_at(extra, offset)?;
        let len = usize::from(u16_at(extra, offset + 2)?);
        offset = offset.checked_add(4)?;
        let end = offset.checked_add(len)?;
        let field = extra.get(offset..end)?;
        if tag == 0x7075 {
            // The version byte is deliberately unvalidated, matching the archive reader.
            let content = field.get(5..)?;
            if u32_at(field, 1)? != name_crc32(raw) {
                return None;
            }
            std::str::from_utf8(content).ok()?;
            raw = content;
            unicode = true;
        }
        offset = end;
    }
    if utf8 || unicode {
        Some(String::from_utf8_lossy(raw).into_owned())
    } else {
        Some(raw.iter().map(|&b| if b < 128 { char::from(b) } else { CP437_HIGH.get(usize::from(b - 128)).copied().unwrap_or('�') }).collect())
    }
}

/// Reject records the reader cannot include in its central table, returning the resolved
/// `(local_header_offset, compressed_size)` pair on acceptance. `by_index_raw` would parse local
/// headers, initialize data-start caches and seek the archive; do not make directory identity
/// depend on opening a part a second time. The walk already bounds these fields to their 16-bit
/// lengths. Reader-rejected metadata leaves identity unknown rather than allowing a retry to
/// invent duplicates.
fn reader_accepts_central_record(header: &[u8], extra: &[u8], comment: &[u8], directory_start: u64) -> Option<(u64, u64)> {
    let mut local = u64::from(u32_at(header, 42)?);
    let mut compressed = u64::from(u32_at(header, 20)?);
    let mut uncompressed = u64::from(u32_at(header, 24)?);
    let mut method = u16_at(header, 10)?;
    let mut aes = false;
    let mut decoded_comment = None;
    let mut offset = 0usize;
    'extras: while offset < extra.len() {
        let tag = u16_at(extra, offset)?;
        let len = u16_at(extra, offset + 2)?;
        offset = offset.checked_add(4)?;
        let end = offset.checked_add(usize::from(len))?;
        let field = extra.get(offset..end)?;
        match tag {
            0x0001 => {
                // ZIP64 consumes each sentinel field, or all three for len >= 24.
                let mut at = 0usize;
                for value in [&mut uncompressed, &mut compressed, &mut local] {
                    if len >= 24 || *value == u64::from(u32::MAX) {
                        // The reader ignores extra-parser I/O errors, retaining
                        // any ZIP64 values read before the short read.
                        let Some(next) = u64_at(extra, offset.checked_add(at)?) else { break 'extras };
                        *value = next;
                        at = at.checked_add(8)?;
                    }
                }
                field.get(at..)?;
            }
            0x000a => match zip::extra_fields::Ntfs::try_from_reader(&mut Cursor::new(extra.get(offset..)?), len) {
                Ok(_) => {}
                Err(zip::result::ZipError::Io(_)) => break,
                Err(_) => return None,
            },
            0x9901 => {
                if len != 7 || u16_at(field, 2)? != 0x4541 || !matches!(u16_at(field, 0)?, 1 | 2) || !matches!(*field.get(4)?, 1..=3) {
                    return None;
                }
                aes = true;
                method = u16_at(field, 5)?;
            }
            0x5455 => match zip::extra_fields::ExtendedTimestamp::try_from_reader(&mut Cursor::new(extra.get(offset..)?), len) {
                Ok(_) => {}
                Err(zip::result::ZipError::Io(_)) => break,
                Err(_) => return None,
            },
            0x6375 => {
                // Unicode Comment checks the current decoded comment, unlike Path,
                // which checks raw name bytes in decode_zip_name.
                // Its version and CRC are read before the length is validated;
                // a short read ends extra parsing without rejecting the record.
                if extra.get(offset..offset.checked_add(5)?).is_none() {
                    break;
                }
                let current = match decoded_comment.take() {
                    Some(current) => current,
                    None => decode_zip_name(comment, u16_at(header, 8)? & 0x800 != 0, &[])?,
                };
                if u32_at(field, 1)? != name_crc32(current.as_bytes()) {
                    return None;
                }
                decoded_comment = Some(std::str::from_utf8(field.get(5..)?).ok()?.to_string());
            }
            _ => {}
        }
        offset = end;
    }
    // The reader checks the final method after applying AES extra fields and the
    // final ZIP64 local offset before accepting this record into its table.
    if (method == 99 && !aes) || local >= directory_start { None } else { Some((local, compressed)) }
}

/// CP437's upper half; ASCII/control bytes in the lower half keep their byte values.
const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ', 'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£',
    '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ', 'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕', '╣',
    '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦', '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓',
    '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐', '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±', '≥', '≤',
    '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', ' ',
];

/// Read an unsigned 16-bit little-endian integer at byte offset `i`.
fn u16_at(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

/// Read an unsigned 32-bit little-endian integer at byte offset `i`.
fn u32_at(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

/// Read an unsigned 64-bit little-endian integer at byte offset `i`.
fn u64_at(b: &[u8], i: usize) -> Option<u64> {
    Some(u64::from_le_bytes(b.get(i..i + 8)?.try_into().ok()?))
}

/// The parsed zip central directory: the raw records examined within the entry budget, and
/// whether the budget stopped the parse before the last raw record.
struct CentralDirectory {
    /// Absolute byte offset actually used by the bounded parser (archive offset zero).
    start: u64,
    /// The selected footer's disk and count fields are consistent.
    consistent: bool,
    /// The raw entry names examined, in stored order, including duplicate names.
    names: Vec<Vec<u8>>,
    /// Reader-equivalent decoded names, in the same bounded directory order.
    decoded_names: Vec<String>,
    /// The total raw record count the directory declares.
    total: u64,
    /// True when fewer than `total` records were examined because the entry budget stopped the
    /// parse; duplicates among the unexamined records are then unknown.
    truncated: bool,
}

/// Reject disputed directory identities before deriving duplicates or absence from them.
fn reader_checked_directory(
    reader: &mut ArchiveReader<'_>,
    summary: &ReaderSummary,
    limit: usize,
    acc: &mut Acc,
) -> std::io::Result<(Option<CentralDirectory>, bool)> {
    let selection = find_eocd(reader)?;
    let cd = match selection.as_ref() {
        Some(selected) => central_directory(reader, limit, selected)?,
        None => None,
    };
    let reader_matches = cd.as_ref().is_some_and(|dir| dir.consistent && directory_matches_reader(dir, summary));
    let mut disputed = false;
    if let Some(selected) = selection.as_ref()
        && selected.disputed
    {
        let shielded = if selected.exact_end && reader_matches {
            match cd.as_ref() {
                Some(dir) if !dir.truncated => competing_footers_unreachable(reader, selected, dir)?,
                _ => false,
            }
        } else {
            false
        };
        disputed = !shielded;
    }
    let mut structural_disagreement = disputed;
    if !structural_disagreement
        && cd.is_none()
        && let Some(directory) = selection.as_ref().and_then(|s| s.directory.as_ref())
    {
        structural_disagreement = reader.read_u32_at(directory.start)? == Some(0x0201_4B50);
    }
    if structural_disagreement || cd.as_ref().is_some_and(|_| !reader_matches) {
        // A different directory or an inconsistent count can invent duplicates even when
        // decoded names and the residual agree. No finding may rely on those identities.
        acc.note("the zip central directory's selection or decoded names disagree with the reader; entry identities are unknown and dependent absence checks were skipped".to_string());
        Ok((None, true))
    } else if cd.is_none() {
        // Retain the unsupported-layout path, including trailing data and prepended stubs.
        // Unknown multiplicity can conceal a competing source, so suppress absence too.
        acc.note("the zip central directory could not be parsed; duplicate entry names were not checked".to_string());
        Ok((None, true))
    } else {
        Ok((cd, false))
    }
}

/// Compare the reader's exact decoded-name keys, before the package's slash trim.
/// The reader retains one record per decoded name; collapse that same multiplicity here.
fn directory_matches_reader(dir: &CentralDirectory, summary: &ReaderSummary) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.decoded_names*1,field.names*2,type.HashSet*1";
        scope: "bounded directory identities compared with the reader's decoded-name table";
        loss: "directory selection or decoded-name disagreement";
        fallback: "unknown entry identity; no duplicate finding from the disputed directory; global absence suppression";
        package_loss: "independent";
    }

    // Both starts are absolute: read.rs adds zip.offset() to the footer's relative
    // offset before exposing central_directory_start(). This parser uses footer offsets
    // as absolute and assumes archive offset zero; do not add the reader offset twice.
    // Check selection even for capped prefixes, whose names cannot prove suffix equality.
    if dir.start != summary.central_directory_start || summary.offset != 0 {
        return false;
    }
    // A capped prefix cannot establish equality with the unexamined suffix. Its existing
    // truncation handling retains prefix duplicate checks and reports incomplete coverage.
    if dir.truncated {
        return true;
    }
    let mut names: HashSet<&str> = dir.decoded_names.iter().map(String::as_str).collect();
    if names.len() != summary.len || summary.names.len() != summary.len {
        return false;
    }
    summary.names.iter().all(|name| names.remove(name.as_str())) && names.is_empty()
}

/// Read exact bytes from `reader` during central-directory traversal: propagates underlying disk
/// I/O errors while returning `Ok(false)` when a corrupt archive reaches bounded EOF.
fn read_exact_or_eof(reader: &mut ArchiveReader<'_>, buf: &mut [u8]) -> std::io::Result<bool> {
    let res = reader.read_exact(buf);
    reader.check_io_error()?;
    match res {
        Ok(()) => Ok(true),
        Err(_) => Ok(false),
    }
}

/// The raw entry name bytes in the zip central directory, in stored order, including duplicates,
/// stopping after `limit` names (the entry budget), together with whether any raw record remained
/// unexamined. `Ok(None)` when the directory cannot be parsed (not a zip, or a layout this reader
/// does not understand), in which case duplicate names are simply not checked.
///
/// Raw bytes remain available for the separate ASCII case-collision check. The duplicate key
/// decodes non-flagged names as CP437 (never lossy UTF-8), flagged names as lossy UTF-8,
/// and applies Unicode Path overrides exactly as the reader does. Records past the entry budget
/// remain unexamined and report INCOMPLETE rather than claiming coverage.
fn central_directory(reader: &mut ArchiveReader<'_>, limit: usize, selected: &EocdSelection) -> std::io::Result<Option<CentralDirectory>> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; reader-rejected central record; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let Some(directory) = selected.directory.as_ref() else {
        return Ok(None);
    };
    let count = directory.count;
    let cd_off = directory.start;
    // A zero-entry directory reads no records, so its declared offset is never
    // dereferenced: an out-of-range offset still describes the same empty directory.
    if count > 1_000_000 || (count > 0 && cd_off > reader.total_len()) {
        return Ok(None);
    }
    let limit = u64::try_from(limit).unwrap_or(u64::MAX);
    let truncated = count > limit;
    let examined = count.min(limit);
    let mut names = Vec::with_capacity(examined.min(1 << 16) as usize);
    let mut decoded_names = Vec::with_capacity(examined.min(1 << 16) as usize);
    reader.seek(SeekFrom::Start(cd_off))?;
    let mut header = [0u8; 46];
    let mut var_buf = Vec::new();
    for _ in 0..examined {
        if !read_exact_or_eof(reader, &mut header)? {
            return Ok(None);
        }
        let Some((name_len, extra_len, var_len)) = central_record_lengths(&header) else {
            return Ok(None);
        };
        var_buf.resize(var_len, 0);
        if !read_exact_or_eof(reader, &mut var_buf)? {
            return Ok(None);
        }
        let Some(decoded) = decode_central_record_name(&header, &var_buf, name_len, extra_len, cd_off) else {
            return Ok(None);
        };
        decoded_names.push(decoded);
        names.push(var_buf[..name_len].to_vec());
    }
    // Only the declared count selects records: directory size and bytes before the
    // footer do not bound the reader's walk. A capped prefix keeps its duplicate policy.
    let Ok(examined_len) = u64::try_from(names.len()) else {
        return Ok(None);
    };
    let consistent = directory.footer_consistent && (truncated || examined_len == count);
    Ok(Some(CentralDirectory { start: cd_off, consistent, names, decoded_names, total: count, truncated }))
}

fn central_record_lengths(header: &[u8; 46]) -> Option<(usize, usize, usize)> {
    if u32_at(header, 0)? != 0x0201_4B50 {
        return None;
    }
    let name_len = usize::from(u16_at(header, 28)?);
    let extra_len = usize::from(u16_at(header, 30)?);
    let comment_len = usize::from(u16_at(header, 32)?);
    let var_len = name_len.checked_add(extra_len)?.checked_add(comment_len)?;
    Some((name_len, extra_len, var_len))
}

fn decode_central_record_name(header: &[u8; 46], var_buf: &[u8], name_len: usize, extra_len: usize, cd_off: u64) -> Option<String> {
    let name = var_buf.get(..name_len)?;
    let extra = var_buf.get(name_len..name_len + extra_len)?;
    let comment = var_buf.get(name_len + extra_len..)?;
    reader_accepts_central_record(header, extra, comment, cd_off)?;
    decode_zip_name(name, u16_at(header, 8)? & 0x800 != 0, extra)
}

/// A footer's count-driven directory selection. Size is not a reader selection parameter.
struct DirectoryView {
    start: u64,
    count: u64,
    zip64: bool,
    footer_consistent: bool,
}
impl DirectoryView {
    fn tuple(&self) -> (u64, u64, bool) {
        (self.start, self.count, self.zip64)
    }
}

struct EocdCandidate {
    /// Start of the footer span (the adjacent ZIP64 EOCD record when present, else the ZIP64
    /// locator 20 bytes before the EOCD when attached, else the EOCD itself).
    span_start: u64,
    /// Exclusive end of the EOCD comment (`eocd + 22 + comment_len`).
    comment_end: u64,
    directory: Option<DirectoryView>,
}

struct EocdSelection {
    directory: Option<DirectoryView>,
    /// Whether the first (latest) selected candidate's comment ended at EOF.
    exact_end: bool,
    disputed: bool,
}

/// Read `buf.len()` bytes at absolute `offset`, serving from `tail` when covered to avoid I/O.
fn read_tail_or_reader(tail: &[u8], tail_start: u64, offset: u64, buf: &mut [u8], reader: &mut ArchiveReader<'_>) -> std::io::Result<Option<()>> {
    if offset >= tail_start
        && let Ok(rel) = usize::try_from(offset - tail_start)
        && let Some(end) = rel.checked_add(buf.len())
        && let Some(slice) = tail.get(rel..end)
    {
        buf.copy_from_slice(slice);
        return Ok(Some(()));
    }
    reader.read_exact_at(offset, buf)
}

/// Find the rightmost CDFH signature strictly before `before`, checking `tail` before touching disk.
fn rfind_cdfh_window(tail: &[u8], tail_start: u64, before: u64, reader: &mut ArchiveReader<'_>) -> std::io::Result<Option<u64>> {
    const CDFH: [u8; 4] = [0x50, 0x4B, 0x01, 0x02];
    if before > tail_start {
        let rel_end = usize::try_from(before - tail_start).unwrap_or(tail.len()).min(tail.len());
        if let Some(pos) = tail.get(..rel_end).and_then(|s| s.windows(4).rposition(|w| w == CDFH)) {
            return Ok(Some(tail_start + pos as u64));
        }
    }
    if tail_start == 0 {
        return Ok(None);
    }
    reader.rfind_cdfh(before.min(tail_start.saturating_add(3)))
}

/// Outer-file offset of an adjacent ZIP64 EOCD record referenced by `locator`.
fn zip64_adjacent_record_start(tail: &[u8], tail_start: u64, locator: u64, reader: &mut ArchiveReader<'_>) -> std::io::Result<Option<u64>> {
    let mut loc_buf = [0u8; 20];
    if read_tail_or_reader(tail, tail_start, locator, &mut loc_buf, reader)?.is_none() {
        return Ok(None);
    }
    if u32_at(&loc_buf, 0) != Some(0x0706_4B50) {
        return Ok(None);
    }
    let Some(off) = u64_at(&loc_buf, 8) else {
        return Ok(None);
    };
    let Some(expected) = locator.checked_sub(off) else {
        return Ok(None);
    };
    let mut rec_head = [0u8; 12];
    if read_tail_or_reader(tail, tail_start, off, &mut rec_head, reader)?.is_none() {
        return Ok(None);
    }
    if u32_at(&rec_head, 0) != Some(0x0606_4B50) {
        return Ok(None);
    }
    let Some(size) = u64_at(&rec_head, 4) else {
        return Ok(None);
    };
    // The locator is only a hint to the reader. A non-adjacent record can steer this
    // parser to a decoy; reject it rather than following the reader's forward scan.
    Ok((size >= 44 && size.checked_add(12) == Some(expected)).then_some(off))
}

/// The locator-targeted ZIP64 record only; never follow the reader's forward scan.
fn zip64_directory(tail: &[u8], tail_start: u64, locator: u64, off: u64, reader: &mut ArchiveReader<'_>) -> std::io::Result<Option<DirectoryView>> {
    let mut loc_buf = [0u8; 20];
    let mut rec_buf = [0u8; 56];
    if read_tail_or_reader(tail, tail_start, locator, &mut loc_buf, reader)?.is_none()
        || read_tail_or_reader(tail, tail_start, off, &mut rec_buf, reader)?.is_none()
    {
        return Ok(None);
    }
    Ok(extract_zip64_directory(&loc_buf, &rec_buf, off))
}

fn extract_zip64_directory(loc_buf: &[u8; 20], rec_buf: &[u8; 56], off: u64) -> Option<DirectoryView> {
    let count = u64_at(rec_buf, 32)?;
    let cd_off = u64_at(rec_buf, 48)?;
    if u32_at(loc_buf, 16)? > 1
        || u32_at(rec_buf, 20)? != u32_at(loc_buf, 4)?
        || u32_at(rec_buf, 16)? != u32_at(rec_buf, 20)?
        || u64_at(rec_buf, 24)? > count
        || u16_at(rec_buf, 14)? > u16_at(rec_buf, 12)?
        || off < count.saturating_mul(46).saturating_add(cd_off)
    {
        return None;
    }
    Some(DirectoryView { start: cd_off, count, zip64: true, footer_consistent: true })
}

/// Inspect a single EOCD signature at `rel_i` inside `tail` (anchored at `tail_start`), advancing
/// `last_header` backward as needed. Returns `Ok(None)` when not a finder-acceptable candidate.
fn eocd_candidate_at(
    tail: &[u8],
    tail_start: u64,
    file_len: u64,
    rel_i: usize,
    last_header: &mut Option<u64>,
    reader: &mut ArchiveReader<'_>,
) -> std::io::Result<Option<EocdCandidate>> {
    let Some(abs_i) = tail_start.checked_add(rel_i as u64) else {
        return Ok(None);
    };
    let Some(comment_len) = u16_at(tail, rel_i + 20) else {
        return Ok(None);
    };
    let Some(comment_end) = abs_i.checked_add(22).and_then(|v| v.checked_add(u64::from(comment_len))) else {
        return Ok(None);
    };
    if comment_end > file_len {
        return Ok(None);
    }
    if last_header.is_some_and(|header| header.checked_add(4).is_none_or(|after| after > abs_i)) {
        *last_header = rfind_cdfh_window(tail, tail_start, abs_i, reader)?;
    }
    let Some(total) = u16_at(tail, rel_i + 10).map(u64::from) else {
        return Ok(None);
    };
    let Some(offset) = u32_at(tail, rel_i + 16).map(u64::from) else {
        return Ok(None);
    };
    let locator = find_zip64_locator(tail, tail_start, abs_i, total, offset, reader)?;
    let (directory, span_start) = if let Some(loc) = locator {
        // An unsupported locator target is not permission to choose an earlier
        // footer: the reader may accept it by scanning. Keep identity unknown.
        match zip64_adjacent_record_start(tail, tail_start, loc, reader)? {
            Some(record_off) => (zip64_directory(tail, tail_start, loc, record_off, reader)?, record_off),
            None => (None, loc),
        }
    } else {
        if total != 0 && (offset >= abs_i || !last_header.is_some_and(|header| header >= offset)) {
            return Ok(None);
        }
        // read.rs uses files-on-this-disk for ZIP32, not the total field.
        let Some(count) = u16_at(tail, rel_i + 8).map(u64::from) else {
            return Ok(None);
        };
        let (Some(disk), Some(cd_disk)) = (u16_at(tail, rel_i + 4), u16_at(tail, rel_i + 6)) else {
            return Ok(None);
        };
        let dir = DirectoryView {
            start: offset,
            count,
            zip64: false,
            // Disk mismatch is rejected only after spec.rs selects this footer.
            // Reject its identities rather than silently selecting an earlier one.
            footer_consistent: count == total && disk == cd_disk,
        };
        (Some(dir), abs_i)
    };
    Ok(Some(EocdCandidate { span_start, comment_end, directory }))
}

fn find_zip64_locator(
    tail: &[u8],
    tail_start: u64,
    abs_i: u64,
    total: u64,
    offset: u64,
    reader: &mut ArchiveReader<'_>,
) -> std::io::Result<Option<u64>> {
    if total != 0xFFFF && offset != 0xFFFF_FFFF {
        return Ok(None);
    }
    let Some(loc) = abs_i.checked_sub(20) else {
        return Ok(None);
    };
    let mut sig = [0u8; 4];
    let has_sig = read_tail_or_reader(tail, tail_start, loc, &mut sig, reader)?.is_some() && u32::from_le_bytes(sig) == 0x0706_4B50;
    Ok(has_sig.then_some(loc))
}

/// Resolve the local header's compressed size, following the local ZIP64 extra field
/// when the 32-bit field holds the `0xFFFF_FFFF` sentinel.
fn local_compressed_size(local_header: &[u8], local_extra: &[u8]) -> Option<u64> {
    let raw = u32_at(local_header, 18)?;
    if raw != u32::MAX {
        return Some(u64::from(raw));
    }
    let mut offset = 0usize;
    while offset < local_extra.len() {
        let tag = u16_at(local_extra, offset)?;
        let len = usize::from(u16_at(local_extra, offset + 2)?);
        offset = offset.checked_add(4)?;
        let end = offset.checked_add(len)?;
        let field = local_extra.get(offset..end)?;
        if tag == 0x0001 {
            // APPNOTE §4.5.3: local ZIP64 extra field stores uncompressed (0..8) then compressed (8..16).
            return u64_at(field, 8);
        }
        offset = end;
    }
    None
}

/// Verified `[data_start, data_end)` payload range for one central-directory record.
/// Confirms local header signature, filename bytes, compression method, data-descriptor flag
/// consistency, and compressed-size agreement (allowing zeroed local sizes when the
/// data-descriptor flag is set), while permitting legitimate local vs central extra-field
/// differences. Bounded strictly before the central directory.
fn entry_payload_span(
    reader: &mut ArchiveReader<'_>,
    local_offset: u64,
    compressed_size: u64,
    central_header: &[u8],
    central_name: &[u8],
    directory_start: u64,
) -> std::io::Result<Option<(u64, u64)>> {
    let mut local_header = [0u8; 30];
    if reader.read_exact_at(local_offset, &mut local_header)?.is_none() {
        return Ok(None);
    }
    if u32_at(&local_header, 0) != Some(0x0403_4B50) {
        return Ok(None);
    }
    let (Some(name_len), Some(extra_len)) = (u16_at(&local_header, 26).map(usize::from), u16_at(&local_header, 28).map(usize::from)) else {
        return Ok(None);
    };
    if name_len != central_name.len() {
        return Ok(None);
    }
    let (Some(var_len), Some(name_start)) = (name_len.checked_add(extra_len), local_offset.checked_add(30)) else {
        return Ok(None);
    };
    let Some(var_buf) = reader.read_range(name_start, var_len)? else {
        return Ok(None);
    };
    let check = LocalSpanCheck {
        local_header: &local_header,
        var_buf: &var_buf,
        name_len,
        central_header,
        central_name,
        name_start,
        compressed_size,
        directory_start,
        total_len: reader.total_len(),
    };
    Ok(verify_local_payload_span(&check))
}

struct LocalSpanCheck<'a> {
    local_header: &'a [u8; 30],
    var_buf: &'a [u8],
    name_len: usize,
    central_header: &'a [u8],
    central_name: &'a [u8],
    name_start: u64,
    compressed_size: u64,
    directory_start: u64,
    total_len: u64,
}

fn verify_local_payload_span(c: &LocalSpanCheck<'_>) -> Option<(u64, u64)> {
    if c.var_buf.get(..c.name_len)? != c.central_name {
        return None;
    }
    let local_extra = c.var_buf.get(c.name_len..)?;
    if u16_at(c.local_header, 8)? != u16_at(c.central_header, 10)? {
        return None;
    }
    let local_dd = u16_at(c.local_header, 6)? & 0x0008 != 0;
    let central_dd = u16_at(c.central_header, 8)? & 0x0008 != 0;
    if local_dd != central_dd {
        return None;
    }
    if local_dd {
        let zeroed_local = u32_at(c.local_header, 18)? == 0 && u32_at(c.local_header, 22)? == 0;
        if !zeroed_local && local_compressed_size(c.local_header, local_extra)? != c.compressed_size {
            return None;
        }
    } else if local_compressed_size(c.local_header, local_extra)? != c.compressed_size {
        return None;
    }
    let data_start = c.name_start.checked_add(c.var_buf.len() as u64)?;
    let data_end = data_start.checked_add(c.compressed_size)?;
    (data_end <= c.directory_start && data_end <= c.total_len).then_some((data_start, data_end))
}

/// Verified payload interval of the final record in a complete central directory, provided it is
/// also physically last: every preceding central record must have a verified local-header payload
/// ending at or before this entry's local header (so no other entry extends past its payload end
/// or overlaps it). Only that central-and-physically-last record may shield a competing earlier
/// footer.
fn final_entry_payload_span(reader: &mut ArchiveReader<'_>, dir: &CentralDirectory) -> std::io::Result<Option<(u64, u64)>> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*1";
        scope: "verify physical layout of central-directory entries on the rare disputed-footer path";
        loss: "I/O error or overlapping/malformed local headers";
        fallback: "propagate OS I/O errors; return Ok(None) on layout mismatch so disputed footers remain rejected";
        package_loss: "independent";
    }
    if dir.total == 0 {
        return Ok(None);
    }
    let mut pos = dir.start;
    let mut max_other_end = 0u64;
    let mut header = [0u8; 46];
    let mut var_buf = Vec::new();
    for idx in 0..dir.total {
        if reader.read_exact_at(pos, &mut header)?.is_none() {
            return Ok(None);
        }
        let Some((name_len, extra_len, var_len)) = central_record_lengths(&header) else {
            return Ok(None);
        };
        let Some(var_off) = pos.checked_add(46) else {
            return Ok(None);
        };
        var_buf.resize(var_len, 0);
        if reader.read_exact_at(var_off, &mut var_buf)?.is_none() {
            return Ok(None);
        }
        let Some(next) = pos.checked_add(46 + var_len as u64) else {
            return Ok(None);
        };
        if next > reader.total_len() {
            return Ok(None);
        }
        let (name, rest) = var_buf.split_at(name_len);
        let (extra, comment) = rest.split_at(extra_len);
        let Some((local, compressed)) = reader_accepts_central_record(&header, extra, comment, dir.start) else {
            return Ok(None);
        };
        let Some((data_start, data_end)) = entry_payload_span(reader, local, compressed, &header, name, dir.start)? else {
            return Ok(None);
        };
        if idx + 1 == dir.total {
            return Ok((max_other_end <= local).then_some((data_start, data_end)));
        }
        max_other_end = max_other_end.max(data_end);
        pos = next;
    }
    Ok(None)
}

/// Whether every competing earlier EOCD candidate is provably unreachable: the first (latest)
/// candidate already ends at EOF and matched the reader across its full central directory, and
/// every disagreeing earlier candidate ends before EOF and lies entirely within the verified
/// local-header payload of the central-and-physically-last entry (e.g. a trailing stored nested
/// ZIP).
fn competing_footers_unreachable(reader: &mut ArchiveReader<'_>, selected: &EocdSelection, dir: &CentralDirectory) -> std::io::Result<bool> {
    const SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    let Some(first_tuple) = selected.directory.as_ref().map(DirectoryView::tuple) else {
        return Ok(false);
    };
    let Some((payload_start, payload_end)) = final_entry_payload_span(reader, dir)? else {
        return Ok(false);
    };
    let file_len = reader.total_len();
    let start = file_len.saturating_sub(22 + 0xFFFF);
    let Some(end) = file_len.checked_sub(22) else {
        return Ok(false);
    };
    let Ok(tail_len) = usize::try_from(file_len - start) else {
        return Ok(false);
    };
    let Some(tail) = reader.read_range(start, tail_len)? else {
        return Ok(false);
    };
    let mut last_header = rfind_cdfh_window(&tail, start, end, reader)?;
    let mut seen_first = false;
    let rel_end = tail.len().saturating_sub(22);
    for rel_i in (0..=rel_end).rev() {
        if tail.get(rel_i..rel_i + 4) != Some(&SIG) {
            continue;
        }
        let Some(candidate) = eocd_candidate_at(&tail, start, file_len, rel_i, &mut last_header, reader)? else {
            continue;
        };
        if !seen_first {
            seen_first = true;
            continue;
        }
        if candidate.directory.as_ref().map(DirectoryView::tuple) == Some(first_tuple) {
            continue;
        }
        if candidate.comment_end >= file_len || candidate.span_start < payload_start || candidate.comment_end > payload_end {
            return Ok(false);
        }
    }
    Ok(seen_first)
}

/// Select in the reader's backward order, then reject competing selection tuples.
/// Exact-comment-end remains a layout eligibility guard, never a selection rule:
/// removing it would newly parse trailing-data archives frozen as unsupported.
fn find_eocd(reader: &mut ArchiveReader<'_>) -> std::io::Result<Option<EocdSelection>> {
    const SIG: [u8; 4] = [0x50, 0x4B, 0x05, 0x06];
    let file_len = reader.total_len();
    let start = file_len.saturating_sub(22 + 0xFFFF);
    let Some(end) = file_len.checked_sub(22) else {
        return Ok(None);
    };
    let Ok(tail_len) = usize::try_from(file_len - start) else {
        return Ok(None);
    };
    let Some(tail) = reader.read_range(start, tail_len)? else {
        return Ok(None);
    };
    let mut exact_end = false;
    let mut selected: Option<EocdSelection> = None;
    // Existence of a CDFH in [relative offset, EOCD) is the ZIP32 finder predicate.
    // Move this cursor only backward so many footer candidates cannot multiply a
    // whole-file signature scan. We do not use the found position to parse records.
    let mut last_header = rfind_cdfh_window(&tail, start, end, reader)?;
    let Some(rel_end) = tail.len().checked_sub(22) else {
        return Ok(None);
    };
    for rel_i in (0..=rel_end).rev() {
        if tail.get(rel_i..rel_i + 4) != Some(&SIG) {
            continue;
        }
        let Some(abs_i) = start.checked_add(rel_i as u64) else {
            return Ok(None);
        };
        let Some(comment_len) = u16_at(&tail, rel_i + 20) else {
            return Ok(None);
        };
        let Some(comment_end) = abs_i.checked_add(22).and_then(|v| v.checked_add(u64::from(comment_len))) else {
            return Ok(None);
        };
        exact_end |= comment_end == file_len;
        let Some(candidate) = eocd_candidate_at(&tail, start, file_len, rel_i, &mut last_header, reader)? else {
            continue;
        };
        if let Some(first) = selected.as_mut() {
            // No tuple can be established for an unsupported ZIP64 target. It
            // cannot certify agreement with another candidate either.
            if first.directory.as_ref().map(DirectoryView::tuple) != candidate.directory.as_ref().map(DirectoryView::tuple)
                || candidate.directory.is_none()
            {
                first.disputed = true;
            }
        } else {
            selected = Some(EocdSelection { directory: candidate.directory, exact_end: candidate.comment_end == file_len, disputed: false });
        }
    }
    Ok(if exact_end { selected } else { None })
}

/// Check for package entries that differ only by ASCII case and report `PKG-CASE-COLLISION` findings.
///
/// Groups the raw central-directory names, folding ASCII case on the bytes,
/// so legacy-encoded names are compared as stored. When the central
/// directory cannot be parsed, falls back to the zip reader's entry list
/// (whose names the reader decoded) rather than not checking at all; the
/// run is already INCOMPLETE in that case via the duplicate check.
fn check_case_collisions(dir: Option<&CentralDirectory>, entries: &[Entry], acc: &mut Acc) {
    observation_contract! {
        rules: "PKG-CASE-COLLISION";
        collections: "field.decoded_names*1,field.names*1,type.HashMap*4,type.Vec*4";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    acc.ran("PKG-CASE-COLLISION");
    let mut collisions: Vec<Vec<String>> = match dir {
        Some(dir) => {
            let mut groups: HashMap<String, Vec<(&str, &[u8])>> = HashMap::new();
            for (raw, decoded) in dir.names.iter().zip(&dir.decoded_names) {
                let decoded_trimmed = decoded.trim_start_matches('/');
                if decoded_trimmed.ends_with('/') {
                    continue;
                }
                groups.entry(decoded_trimmed.to_ascii_lowercase()).or_default().push((decoded_trimmed, trim_leading_slash(raw)));
            }
            groups
                .into_values()
                .filter_map(|mut v| {
                    v.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(b.1)));
                    v.dedup_by(|a, b| a.0 == b.0);
                    (v.len() > 1).then(|| v.into_iter().map(|(_, raw)| String::from_utf8_lossy(raw).into_owned()).collect())
                })
                .collect()
        }
        None => {
            let mut groups: HashMap<String, Vec<&str>> = HashMap::new();
            for e in entries.iter().filter(|e| !e.is_dir) {
                groups.entry(e.name.to_ascii_lowercase()).or_default().push(e.name.as_str());
            }
            groups
                .into_values()
                .filter_map(|mut v| {
                    v.sort_unstable();
                    v.dedup();
                    (v.len() > 1).then(|| v.into_iter().map(str::to_string).collect())
                })
                .collect()
        }
    };
    collisions.sort();
    for v in collisions {
        acc.add(&crate::PKG_CASE_COLLISION, None, format!("part names differ only by ASCII case: {}", v.join(", ")));
    }
}

/// Parse all `.rels` relationship parts within the package entries up to configured resource limits.
fn load_rels(entries: &[Entry], acc: &mut Acc) -> Vec<RelsPart> {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1,parser.parse_rels*1,type.Vec*3";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let cap = acc.limits.entries;
    let limits = acc.limits;
    let mut rels = Vec::new();
    for e in entries.iter().filter(|e| !e.is_dir) {
        if !e.name.to_ascii_lowercase().ends_with(".rels") {
            continue;
        }
        let Some(dir) = rels_dir(&e.name) else { continue };
        let Some(text) = &e.decoded else {
            // An unreadable declaration source disables relationship-dependent joins too.
            acc.note(format!("{} declarations could not be read; dependent absence checks were skipped", e.name));
            acc.set_incomplete();
            rels.push(RelsPart { name: e.name.clone(), rels: Vec::new(), incomplete: true, inventory_complete: false });
            continue;
        };
        let mut guard = ParseGuard::new(limits.events, limits.depth);
        // A relationships part is read as expat delivers it: an internal entity whose replacement text is a
        // declaration is that declaration. The expansion is a read-only view for this walk; the part's decoded
        // source (what the XML diagnostics and the duplicate-DOCTYPE check read) stays the original.
        let expanded = crate::scan::expand_content_entities(text);
        let (parsed, c, complete, inventory_complete) = parse_rels(&dir, expanded.as_deref().unwrap_or(text), cap, &mut guard);
        if c {
            acc.note(format!("{} declares more than {cap} relationships; later ones were not recorded", e.name));
            acc.set_incomplete();
        }
        if guard.exhausted() {
            acc.note(format!("{} exceeded the XML {} budget; later relationships were not recorded", e.name, guard.budget()));
            acc.set_incomplete();
        }
        if !complete {
            // Suppression without report-level incompleteness would manufacture PASS.
            acc.note(format!("{} declarations were not fully examined; dependent absence checks were skipped", e.name));
            acc.set_incomplete();
        }
        rels.push(RelsPart { name: e.name.clone(), rels: parsed, incomplete: !complete, inventory_complete });
    }
    rels
}

/// The source directory of a `.rels` part, or `None` when it is not a relationship part.
pub(crate) fn rels_dir(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    if lower == "_rels/.rels" {
        return Some(String::new());
    }
    if let Some(i) = lower.rfind("/_rels/") {
        return Some(name.get(..i).unwrap_or("").to_string());
    }
    lower.starts_with("_rels/").then(String::new)
}

/// The `.rels` part name that holds `part`'s relationships.
pub(crate) fn rels_part_name(part: &str) -> String {
    let p = part.trim_start_matches('/');
    match p.rsplit_once('/') {
        Some((dir, file)) => format!("{dir}/_rels/{file}.rels"),
        None => format!("_rels/{p}.rels"),
    }
}

/// Find the stored case-preserving entry name matching `name` (case-insensitive, leading slash stripped).
fn canonical(entries: &[Entry], name: &str) -> Option<String> {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "internal presence-only entry-name extraction; only package lookup and reader assembly may call canonical";
        loss: "raw entries may be an examined prefix";
        fallback: "None is no observed candidate, never established package absence";
        package_loss: "independent";
    }

    let n = name.trim_start_matches('/');
    entries.iter().find(|e| !e.is_dir && e.name.eq_ignore_ascii_case(n)).map(|e| e.name.clone())
}

/// Indexed lookup of the stored case-preserving entry name matching `name` (case-insensitive,
/// leading slash stripped).
fn canonical_indexed(pkg: &Package, name: &str) -> Option<String> {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1,field.entry_index*1,field.first*1";
        scope: "internal presence-only indexed entry-name lookup matching canonical";
        loss: "raw entries may be an examined prefix";
        fallback: "None is no observed candidate, never established package absence";
        package_loss: "independent";
    }

    let key = name.trim_start_matches('/').to_ascii_lowercase();
    let slot = pkg.entry_index.get(&key)?;
    pkg.entries.get(slot.first).map(|e| e.name.clone())
}

/// Whether exactly one non-directory entry matches `name` (case-insensitive, leading `/` ignored).
pub(crate) fn has_unique_entry(pkg: &Package, name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.entry_index*1";
        scope: "case-insensitive uniqueness check against the package entry index";
        loss: "raw entries may be an examined prefix; callers check Package completeness flags";
        fallback: "false when absent or duplicated";
        package_loss: "independent";
    }

    let key = name.trim_start_matches('/').to_ascii_lowercase();
    pkg.entry_index.get(&key).is_some_and(|slot| slot.unique)
}

/// Whether `name` matches any collapsed duplicate entry name (case-insensitive, leading `/` ignored).
pub(crate) fn has_collapsed_name(pkg: &Package, name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.collapsed_names_lower*2";
        scope: "case-insensitive membership check against collapsed duplicate entry names";
        loss: "central directory truncation or unreadable directory leaves callers to guard completeness";
        fallback: "false when collapsed_names is empty or name is absent";
        package_loss: "independent";
    }

    !pkg.collapsed_names_lower.is_empty() && pkg.collapsed_names_lower.contains(&name.trim_start_matches('/').to_ascii_lowercase())
}

/// The first parsed relationships part matching `name` (ASCII case-insensitive).
pub(crate) fn rels_part<'a>(pkg: &'a Package, name: &str) -> Option<&'a RelsPart> {
    observation_contract! {
        rules: "-";
        collections: "field.first*1,field.rels*1,field.rels_index*1";
        scope: "case-insensitive lookup of the first parsed relationships part matching name";
        loss: "none beyond the underlying rels slice";
        fallback: "None means no parsed relationships part with that name was observed";
        package_loss: "independent";
    }

    let key = name.to_ascii_lowercase();
    let slot = pkg.rels_index.get(&key)?;
    pkg.rels.get(slot.first())
}

/// Whether any parsed relationships part matching `name` (ASCII case-insensitive) is incomplete.
fn rels_incomplete_named(pkg: &Package, name: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*1,field.rels_index*1";
        scope: "case-insensitive check across all parsed relationships parts matching name";
        loss: "none beyond the underlying rels slice";
        fallback: "reads rp.incomplete live on every matching record";
        package_loss: "independent";
    }

    let key = name.to_ascii_lowercase();
    pkg.rels_index.get(&key).is_some_and(|indices| indices.any(|i| pkg.rels.get(i).is_some_and(|rp| rp.incomplete)))
}

/// The stored spelling of the part at `name` (case-insensitive, leading `/` ignored).
/// A missing candidate is Absent only after complete entry-identity discovery; otherwise Unknown.
pub(crate) fn canonical_entry(pkg: &Package, name: &str) -> Resolution<String> {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "package entry identity and stored spelling; named unreadable entries remain present";
        loss: "archive entry cap or unreadable entry with unrecoverable identity; named byte/decode loss preserves presence";
        fallback: "One for observed identity; Absent only after complete entry discovery; otherwise Unknown";
        package_loss: "independent";
    }

    Resolution::discovered(canonical_indexed(pkg, name), !pkg.entries_truncated && !pkg.identity_incomplete)
}

/// The entry at `name` (case-insensitive, leading `/` ignored), with entry-identity completeness.
/// Named unreadable entries remain One; an unexamined suffix or unnamed entry prevents Absent.
pub(crate) fn entry_by_name<'a>(pkg: &'a Package, name: &str) -> Resolution<&'a Entry> {
    observation_contract! {
        rules: "-";
        collections: "field.entries*1,field.entry_index*1,field.first*1";
        scope: "package entry identity and retained entry reference; named unreadable entries remain present";
        loss: "archive entry cap or unreadable entry with unrecoverable identity; named byte/decode loss preserves presence";
        fallback: "One for observed identity; Absent only after complete entry discovery; otherwise Unknown";
        package_loss: "independent";
    }

    let key = name.trim_start_matches('/').to_ascii_lowercase();
    Resolution::discovered(pkg.entry_index.get(&key).and_then(|slot| pkg.entries.get(slot.first)), !pkg.entries_truncated && !pkg.identity_incomplete)
}

/// Whether the part at `name` is present in the package but its content could not be read. A
/// cross-part check that would conclude *absence* from this part's content must skip instead:
/// absence is not established from unavailable content. Part identity is matched exactly as part
/// lookup does (OPC names are case-insensitive), so `_RELS/.RELS` is recognised the same way.
/// One(false) is observed readability, One(true) observed unavailability, Absent a fully searched
/// missing entry, and Unknown neither readability nor unavailability. Callers must distinguish them.
pub(crate) fn content_unavailable(pkg: &Package, name: &str) -> Resolution<bool> {
    observation_contract! {
        rules: "-";
        collections: "lookup.entry_by_name*1";
        scope: "entry content availability; missing entries retain package completeness";
        loss: "archive entry cap; unknown entry identity; unreadable or undecodable bytes";
        fallback: "Unknown supplies neither availability nor unavailability";
        package_loss: "independent";
    }

    match entry_by_name(pkg, name) {
        Resolution::One(entry) => Resolution::One(entry.content_unavailable),
        Resolution::Absent => Resolution::discovered(None, !pkg.entries_truncated && !pkg.identity_incomplete),
        Resolution::Unknown(reason) => Resolution::Unknown(reason),
        Resolution::Ambiguous(reason) => Resolution::Ambiguous(reason),
    }
}

/// Compute the set of lowercased package part paths reachable from the package relationships root and main document.
fn reachability(rels: &[RelsPart], main: Option<&str>) -> HashSet<String> {
    observation_contract! {
        rules: "-";
        collections: "field.rels*2,type.HashMap*1,type.HashSet*4,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let by_name: HashMap<String, usize> = rels.iter().enumerate().map(|(i, r)| (r.name.to_ascii_lowercase(), i)).collect();
    let mut seen = HashSet::new();
    seen.insert("[content_types].xml".to_string());
    seen.insert("_rels/.rels".to_string());
    let mut queue: Vec<String> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    for rp in rels.iter().filter(|r| r.name.eq_ignore_ascii_case("_rels/.rels")) {
        for r in &rp.rels {
            if let Some(t) = &r.target_abs {
                seen.insert(t.to_ascii_lowercase());
                queue.push(t.clone());
            }
        }
    }
    if let Some(m) = main {
        queue.push(m.to_string());
    }
    while let Some(part) = queue.pop() {
        if !visited.insert(part.to_ascii_lowercase()) {
            continue;
        }
        if let Some(i) = by_name.get(&rels_part_name(&part).to_ascii_lowercase()) {
            for r in &rels[*i].rels {
                if let Some(t) = &r.target_abs {
                    seen.insert(t.to_ascii_lowercase());
                    queue.push(t.clone());
                }
            }
        }
    }
    seen
}

/// Rewrite each resolved internal target to the stored spelling of its entry when the entry
/// matches the target only as spelled. Relationship targets are URIs and `resolve` decodes them,
/// but a zip item name is never decoded: an entry `word/media/my%20image.png` is the part named
/// with those literal escapes, and only a target spelled with the same escapes
/// (`media/my%20image.png`) refers to it; the unescaped `media/my image.png` is a different name.
/// Likewise, a literal `%20` in the target does not match a literal space in a stored entry name
/// (Word requires repair for that mismatch): when the target carries a `%20`, only an entry spelled
/// the same matches, and otherwise a hit on the decoded space name is rewritten back to the
/// as-spelled target so it dangles. Other percent-escapes keep the existing behaviour.
/// Rewriting once, here, lets every later comparison of a target against an entry name (dangling,
/// reachability, ownership, content type) agree. Without a `%20`, a decoded target that matches an
/// entry as stored always wins and is left alone; otherwise the as-spelled target is matched
/// against the stored names and, on a hit, replaces the decoded one. Matching is ASCII
/// case-insensitive. The match is on the spelling, never on a decoded entry name, so a target whose
/// escapes did not decode to valid UTF-8 (`caf%E9.png`) or that encoded a separator (`a%2Fb.png`)
/// is aligned only with an entry spelled the same, and is never folded onto the replacement text or
/// folder its decoding invents. When entry discovery is incomplete nothing is rewritten: the exact
/// spelling may sit beyond the examined prefix.
fn align_targets_with_entries(entries: &[Entry], rels: &mut [RelsPart], entries_complete: bool) {
    observation_contract! {
        rules: "-";
        collections: "field.rels*1,type.HashMap*1";
        scope: "internal part-name spelling alignment of resolved relationship targets; no absence is concluded";
        loss: "raw entries may be an examined prefix";
        fallback: "an unmatched target, or any target while entry discovery is incomplete, keeps its resolved spelling";
        package_loss: "independent";
    }

    if !entries_complete {
        return;
    }
    let stored: HashMap<String, &str> = entries.iter().filter(|e| !e.is_dir).map(|e| (e.name.to_ascii_lowercase(), e.name.as_str())).collect();
    for rel in rels.iter_mut().flat_map(|rp| rp.rels.iter_mut()) {
        let (Some(target), Some(spelled)) = (rel.target_abs.as_mut(), rel.target_spelled.as_ref()) else { continue };
        let target_key = target.to_ascii_lowercase();
        if has_literal_percent20(spelled) {
            if let Some(name) = stored.get(&spelled.to_ascii_lowercase()) {
                *target = (*name).to_string();
            } else if stored.contains_key(target_key.trim_start_matches('/')) {
                *target = spelled.clone();
            }
            continue;
        }
        if stored.contains_key(&target_key) {
            continue;
        }
        if let Some(name) = stored.get(&spelled.to_ascii_lowercase()) {
            *target = (*name).to_string();
        }
    }
}

/// Resolve an internal relationship target against a source directory into a package path,
/// following the OPC resolution steps: strip any query/fragment (OPC §§6.3.2, 6.4),
/// percent-decode each segment, and root-clamp `..` segments (a leading `/` is
/// package-absolute). Part-name equivalence itself is ASCII case-insensitive (§6.2.2.3) and is
/// applied by the caller when it looks the result up. Returns the decoded path (an escape that is not
/// valid UTF-8 decodes to replacement text) and the same path as spelled, with the escapes kept;
/// `.` and `..` are decided on the decoded segment.
pub(crate) fn resolve(dir: &str, target: &str) -> (String, String) {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*4";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let decode = |seg: &str| match String::from_utf8(percent_decode_bytes(seg)) {
        Ok(s) => s,
        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
    };
    let target = target.split(['?', '#']).next().unwrap_or(target);
    let mut parts: Vec<String> = Vec::new();
    let mut spelled: Vec<&str> = Vec::new();
    if !target.starts_with('/') {
        for seg in dir.split('/').filter(|s| !s.is_empty()) {
            parts.push(decode(seg));
            spelled.push(seg);
        }
    }
    for raw in target.split('/') {
        let seg = decode(raw);
        match seg.as_str() {
            "" | "." => {}
            ".." => {
                parts.pop();
                spelled.pop();
            }
            _ => {
                parts.push(seg);
                spelled.push(raw);
            }
        }
    }
    (parts.join("/"), spelled.join("/"))
}

/// Percent-decode a URI path segment to raw bytes; invalid escapes are left as written.
fn percent_decode_bytes(s: &str) -> Vec<u8> {
    observation_contract! {
        rules: "-";
        collections: "type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(hi), Some(lo)) = (b.get(i + 1).and_then(|c| hex(*c)), b.get(i + 2).and_then(|c| hex(*c)))
        {
            out.push(hi * 16 + lo);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Whether `s` contains a `%20` escape that `percent_decode_bytes` decodes to an ASCII space
/// (ignoring escaped percents such as `%2520`).
fn has_literal_percent20(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(hi), Some(lo)) = (b.get(i + 1).and_then(|c| hex(*c)), b.get(i + 2).and_then(|c| hex(*c)))
        {
            if hi * 16 + lo == b' ' {
                return true;
            }
            i += 3;
            continue;
        }
        i += 1;
    }
    false
}

/// Convert an ASCII hexadecimal byte to its numeric nibble value (0..=15).
fn hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Only the Transitional and Strict officeDocument URIs establish a package entry point.
fn is_office_document_relationship(kind: &str) -> bool {
    matches!(
        kind,
        "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument"
            | "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument"
    )
}

/// Whether `kind` is the official OPC package-level core-properties relationship type.
pub(crate) fn is_core_properties_relationship(kind: &str) -> bool {
    kind == CORE_PROPERTIES_REL_TYPE
}

/// Whether an owner's relationship declarations are unavailable or only partially examined.
pub(crate) fn relationships_incomplete(pkg: &Package, part: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "lookup.content_unavailable*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let name = rels_part_name(part);
    // An unexamined archive suffix may hold the missing relationships part.
    (match content_unavailable(pkg, &name) {
        Resolution::One(unavailable) => unavailable,
        Resolution::Absent => false,
        Resolution::Unknown(_) => true,
        Resolution::Ambiguous(_) => true,
    }) || rels_incomplete_named(pkg, &name)
}

/// The local kind of a relationship in a supported official namespace. A matching suffix alone
/// cannot grant a custom relationship a Word role, select a supporting part, or prescribe its type.
pub(crate) fn relationship_kind(uri: &str) -> Option<&str> {
    let (namespace, kind) = uri.rsplit_once('/')?;
    let official = matches!(
        namespace,
        crate::NS_R
            | "http://schemas.microsoft.com/office/2006/relationships"
            | "http://schemas.microsoft.com/office/2007/relationships"
            | "http://schemas.microsoft.com/office/2011/relationships"
            | "http://schemas.microsoft.com/office/2016/09/relationships"
    );
    (official && !kind.is_empty()).then_some(kind)
}

/// Agreement of the recognized package entry points about the document profile.
pub(crate) enum EntryPointProfile {
    /// Every recognized entry point declares Transitional.
    Transitional,
    /// Every recognized entry point declares Strict, whose markup is unsupported.
    Strict,
}

/// Reason returned by [`entry_point_profile`] when a lone Transitional entry point is observed
/// while the raw directory held records beyond the examined entry set, so an unexamined
/// duplicate-named record could declare Strict.
pub(crate) const ENTRY_POINT_PROFILE_UNCERTAIN: crate::resolution::Reason = "entry-point profile agreement was not fully examined";

/// Resolve the profile across all recognized internal entry points, without choosing a target.
/// Repeated targets cannot excuse profile disagreement: first-match scanning could manufacture
/// a Transitional verdict for an uncertain package. The relationship loader bounds this walk.
/// Recognition remains separate from supported kind classification and Strict markup support.
pub(crate) fn entry_point_profile(pkg: &Package) -> Resolution<EntryPointProfile> {
    observation_contract! {
        rules: "-";
        collections: "field.incomplete*1,field.rels*3,lookup.content_unavailable*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let complete = !pkg.entries_truncated
        && !pkg.identity_incomplete
        && !pkg.directory_truncated
        && (match content_unavailable(pkg, "_rels/.rels") {
            Resolution::One(unavailable) => !unavailable,
            Resolution::Absent => true,
            Resolution::Unknown(_) => false,
            Resolution::Ambiguous(_) => false,
        })
        && !pkg.rels.iter().any(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels") && rp.incomplete);
    let mut package_rels = pkg.rels.iter().filter(|rp| rp.name.eq_ignore_ascii_case("_rels/.rels"));
    let Some(first) = package_rels.next() else {
        return Resolution::discovered(None, complete);
    };
    let mut transitional = false;
    let mut strict = false;
    for rp in std::iter::once(first).chain(package_rels) {
        for r in rp.rels.iter().filter(|r| !r.external && is_office_document_relationship(&r.kind)) {
            if r.kind == "http://purl.oclc.org/ooxml/officeDocument/relationships/officeDocument" {
                strict = true;
            } else {
                transitional = true;
            }
        }
    }
    match (transitional, strict) {
        (true, true) => Resolution::Ambiguous("mixed Transitional/Strict entry points"),
        (true, false) if pkg.directory_truncated && !pkg.entries_truncated => Resolution::Unknown(ENTRY_POINT_PROFILE_UNCERTAIN),
        (true, false) => Resolution::One(EntryPointProfile::Transitional),
        // Either completion of a lone Strict entry point (all Strict, or mixed) stops document checks.
        (false, true) => Resolution::One(EntryPointProfile::Strict),
        (false, false) => Resolution::discovered(None, complete),
    }
}

/// Parse `[Content_Types].xml`. Returns `true` when the declaration budget stopped it early.
///
/// Uses a dedicated walk (leaving `parse_opc_children` / `parse_rels` unchanged) so paired
/// `<Override>` / `<Default>` elements are committed only when their `Event::End` arrives without
/// disqualifying content: XML-whitespace-only `Event::Text` (space, tab, CR, LF — ignorable
/// whitespace used by real-world manifests such as `<Default ...> </Default>`), well-formed XML
/// comments, and well-formed processing instructions are permitted, whereas child elements,
/// non-whitespace text, character/entity references, malformed comments/PIs, `Decl`/`DocType`, and
/// any CDATA section (including whitespace-only CDATA, because CDATA is explicit character data
/// rather than ignorable whitespace) disqualify the pending entry.
fn parse_content_types(text: &str, ct: &mut ContentTypes, cap: usize, guard: &mut ParseGuard) -> bool {
    observation_contract! {
        rules: "-";
        collections: "access.is_complete*1,field.incomplete*1,parser.parse_content_types*1,parser.parse_doctype_entities*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut walk = ContentTypesWalk::default();
    let mut complete = false;
    loop {
        if !guard.tick() {
            break;
        }
        let Ok(event) = reader.read_event_into(&mut buf) else { break };
        let opens = matches!(event, Event::Start(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                if opens && !guard.enter() {
                    break;
                }
                walk.on_open(reader.resolver(), &e, opens, cap, ct);
            }
            Event::End(_) => {
                guard.leave();
                if walk.depth == 2
                    && let Some(entry) = walk.pending.take()
                {
                    record_content_type(entry, ct);
                }
                walk.depth = walk.depth.saturating_sub(1);
            }
            Event::Text(e) => {
                // XML-whitespace-only character content (space, tab, CR, LF) is ignorable
                // whitespace in paired `<Default>` / `<Override>` elements.
                if !crate::scan::is_whitespace(&e) {
                    walk.pending = None;
                }
            }
            Event::GeneralRef(e) => {
                walk.pending = None;
                let defined = matches!(e.as_ref(), b"lt" | b"gt" | b"amp" | b"apos" | b"quot");
                walk.unknown_namespace |= !defined && !e.as_ref().starts_with(b"#");
            }
            // Any CDATA section (including whitespace-only) is explicit character data and disqualifies.
            Event::CData(_) | Event::Decl(_) => walk.pending = None,
            Event::Comment(e) => {
                if !valid_xml_comment(e.as_ref()) {
                    walk.pending = None;
                }
            }
            Event::PI(e) => {
                if !valid_xml_pi_target(e.target()) || !std::str::from_utf8(e.as_ref()).is_ok_and(|s| s.chars().all(craft_xml::is_xml_char)) {
                    walk.pending = None;
                }
            }
            Event::DocType(e) => {
                walk.pending = None;
                walk.unknown_namespace |= !crate::scan::parse_doctype_entities(e.as_ref(), 4096).0.is_complete();
            }
            Event::Eof => {
                complete = walk.depth == 0 && !walk.unknown_namespace;
                break;
            }
        }
        buf.clear();
    }
    ct.incomplete |= walk.capped || !complete;
    walk.capped
}

#[derive(Default)]
struct ContentTypesWalk {
    depth: usize,
    valid_root: bool,
    unknown_namespace: bool,
    count: usize,
    capped: bool,
    pending: Option<PendingContentType>,
}

impl ContentTypesWalk {
    fn on_open(&mut self, res: &NamespaceResolver, e: &BytesStart, opens: bool, cap: usize, ct: &mut ContentTypes) {
        const CT_NS: &[u8] = b"http://schemas.openxmlformats.org/package/2006/content-types";
        let ns = crate::xml::resolve_element(res, e.name()).0;
        let local = e.local_name();
        self.unknown_namespace |= references_unexpanded_entity(e.attributes_raw());
        let recognized = matches!(&ns, ResolveResult::Bound(uri) if uri.as_ref() == CT_NS);
        self.unknown_namespace |= matches!(&ns, ResolveResult::Unknown(_))
            && (self.depth == 0 || (self.depth == 1 && matches!(local.as_ref(), b"Relationship" | b"Override" | b"Default")));
        if self.depth == 0 {
            self.valid_root = recognized && local.as_ref() == b"Types";
        } else if self.depth == 1 && self.valid_root && recognized && matches!(local.as_ref(), b"Default" | b"Override") {
            if self.count >= cap {
                self.capped = true;
            } else {
                // Count recognized declarations at their opening event even when later rejected.
                self.count += 1;
                let candidate = extract_content_type_entry(e);
                if opens {
                    self.pending = candidate;
                } else if let Some(entry) = candidate {
                    record_content_type(entry, ct);
                }
            }
        } else if self.depth >= 2 {
            self.pending = None;
        }
        self.depth += usize::from(opens);
    }
}

fn valid_xml_comment(raw: &[u8]) -> bool {
    !raw.ends_with(b"-")
        && !raw.windows(2).any(|bytes| bytes == b"--")
        && std::str::from_utf8(raw).is_ok_and(|s| s.chars().all(craft_xml::is_xml_char))
}

fn valid_xml_pi_target(target: &[u8]) -> bool {
    !target.eq_ignore_ascii_case(b"xml") && target.iter().all(|&b| b != b':') && std::str::from_utf8(target).is_ok_and(craft_xml::is_name)
}

/// Initial namespace-resolution work budget for an OPC XML container (`.rels`).
/// Parts with no `<` markup cannot open elements or attributes and receive a zero budget so
/// derived limits agree across BOM multiplicity on no-markup parts (R3).
pub(crate) fn opc_namespace_work_limit(text: &str) -> usize {
    let counted = crate::scan::reader_counted_str(text);
    if counted.find('<').is_some() { counted.len().saturating_mul(16) } else { 0 }
}

/// Visit only namespace-qualified direct children of the expected OPC root container.
/// All XML events still consume the guard, including ignored foreign or nested elements.
/// Returns traversal completeness and whether the traversal can certify an OPC inventory.
/// Other checks can still diagnose the declarations obtained from a source with inventory loss.
fn parse_opc_children(
    text: &str,
    container: &[u8],
    namespace: &[u8],
    guard: &mut ParseGuard,
    mut visit: impl FnMut(&BytesStart) -> bool,
) -> (bool, bool) {
    observation_contract! {
        rules: "-";
        collections: "access.is_complete*1,parser.parse_doctype_entities*1,parser.parse_opc_children*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "malformed XML or discarded declarations; XML event, depth, namespace and declaration budgets";
        fallback: "retain delivered declarations for positive checks; no negative membership from an incomplete inventory";
        package_loss: "independent";
    }

    let counted = crate::scan::reader_counted_str(text);
    // A no-markup part (no `<` or `&`) contains no elements, attributes, DOCTYPE, or entity
    // references; return immediately without spending guard ticks or namespace work (R3).
    if counted.find(['<', '&']).is_none() {
        return (!guard.exhausted(), false);
    }
    let mut reader = XmlReader::new(text);
    let mut buf = Vec::new();
    let mut depth = 0usize;
    let mut valid_root = false;
    let mut roots = 0usize;
    let mut inventory_complete = text.chars().all(craft_xml::is_xml_char);
    let mut at_start = true;
    // An element whose namespace is unknown may be a declaration the walk did not visit, so a traversal
    // that met one (by a declaration's local name) is not complete.
    // The same holds for content the walk cannot read as expat delivers it: a DOCTYPE declaring more than plain
    // internal entities (an ATTLIST default changes attributes without any reference), a reference to an entity
    // this walk does not expand, and an attribute value that uses one. Nothing absent from an unexamined part
    // is established.
    let mut unknown_namespace = false;
    // Hashing expanded attribute names can rescan an inherited URI. Bound that work
    // separately from reading namespace declarations, which are expanded once.
    let mut namespace_work = opc_namespace_work_limit(text);
    loop {
        if !guard.tick() {
            return (false, false);
        }
        let Ok(event) = reader.read_event_into(&mut buf) else { return (false, false) };
        let opens = matches!(event, Event::Start(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                if opens && !guard.enter() {
                    return (false, false);
                }
                let res = reader.resolver();
                let ns = crate::xml::resolve_element(res, e.name()).0;
                let local = e.local_name();
                unknown_namespace |= references_unexpanded_entity(e.attributes_raw());
                let recognized = matches!(&ns, ResolveResult::Bound(uri) if uri.as_ref() == namespace);
                // Only the root and a depth-1 element with a declaration's own local name could be one the walk did
                // not visit; an unresolved element of any other name is not a missing declaration.
                unknown_namespace |= matches!(&ns, ResolveResult::Unknown(_))
                    && (depth == 0 || (depth == 1 && matches!(local.as_ref(), b"Relationship" | b"Override" | b"Default")));
                if inventory_complete {
                    inventory_complete = !matches!(&ns, ResolveResult::Unknown(_))
                        && valid_element_name(e.name().as_ref())
                        && opc_attributes_valid(res, &e, &mut namespace_work) == OpcAttributesStatus::Valid;
                }
                if depth == 0 {
                    roots += 1;
                    valid_root = recognized && local.as_ref() == container;
                } else if valid_root && recognized {
                    if depth == 1 {
                        inventory_complete &= visit(&e);
                    } else if container == b"Relationships" && local.as_ref() == b"Relationship" {
                        // A known declaration in the wrong location was discarded.
                        inventory_complete = false;
                    }
                }
                depth += usize::from(opens);
            }
            Event::End(_) => {
                guard.leave();
                depth = depth.saturating_sub(1);
            }
            Event::Text(e) => {
                inventory_complete &= if depth == 0 { crate::scan::is_whitespace(&e) } else { !e.windows(3).any(|bytes| bytes == b"]]>") };
            }
            Event::GeneralRef(e) => {
                let defined = matches!(e.as_ref(), b"lt" | b"gt" | b"amp" | b"apos" | b"quot");
                unknown_namespace |= !defined && !e.as_ref().starts_with(b"#");
                inventory_complete &= depth > 0 && (defined || e.resolve_char_ref().is_ok_and(|c| c.is_some_and(craft_xml::is_xml_char)));
            }
            Event::CData(_) => inventory_complete &= depth > 0,
            Event::Comment(e) => inventory_complete &= !e.ends_with(b"-") && !e.windows(2).any(|bytes| bytes == b"--"),
            Event::PI(e) => {
                let target = e.target();
                inventory_complete &= !target.eq_ignore_ascii_case(b"xml")
                    && target.iter().all(|&b| b != b':')
                    && std::str::from_utf8(target).is_ok_and(craft_xml::is_name);
            }
            Event::Decl(e) => inventory_complete &= at_start && opc_xml_decl_valid(&e),
            // An unevaluated DTD can change declarations or present replacement markup
            // that this walk does not traverse.
            Event::DocType(e) => {
                inventory_complete = false;
                unknown_namespace |= !crate::scan::parse_doctype_entities(e.as_ref(), 4096).0.is_complete();
            }
            Event::Eof => return (depth == 0 && !unknown_namespace, depth == 0 && roots == 1 && valid_root && inventory_complete),
        }
        at_start = false;
        buf.clear();
    }
}

/// Whether raw start-tag attribute bytes contain a reference to anything but a predefined entity or a character.
fn references_unexpanded_entity(raw: &[u8]) -> bool {
    raw.split(|&byte| byte == b'&')
        .skip(1)
        .any(|rest| !(rest.starts_with(b"#") || [&b"lt;"[..], b"gt;", b"amp;", b"apos;", b"quot;"].iter().any(|name| rest.starts_with(name))))
}

/// Validate the lexical QName as well as its in-scope prefix, which the resolver checks separately.
fn valid_qname(raw: &[u8]) -> bool {
    std::str::from_utf8(raw).is_ok_and(|name| {
        let mut parts = name.split(':');
        parts.next().is_some_and(craft_xml::is_name) && parts.next().is_none_or(craft_xml::is_name) && parts.next().is_none()
    })
}

/// An element name is a legal QName whose prefix is not `xmlns`. quick-xml pre-installs the `xmlns`
/// binding, so the resolver reports `xmlns:x` as bound, but Namespaces in XML 1.0 (and expat) reject it.
/// The `xml` prefix is pre-bound to its own URI, which is legal.
pub(crate) fn valid_element_name(raw: &[u8]) -> bool {
    valid_qname(raw) && !raw.starts_with(b"xmlns:")
}

/// Whether a namespace declaration binds a reserved spelling illegally: `xmlns` is never declared,
/// `xml` is bound only to its own URI, and no other prefix or the default namespace is bound to the
/// `xml` or `xmlns` namespace URIs. (Attributes never carry the `xmlns` prefix except as declarations.)
fn illegal_binding(prefix: &PrefixDeclaration<'_>, value: &str) -> bool {
    const XMLNS_NS: &str = "http://www.w3.org/2000/xmlns/";
    match prefix {
        PrefixDeclaration::Default => matches!(value, craft_xml::XML_NS | XMLNS_NS),
        PrefixDeclaration::Named(b"xmlns") => true,
        PrefixDeclaration::Named(b"xml") => value != craft_xml::XML_NS,
        PrefixDeclaration::Named(_) => value.is_empty() || matches!(value, craft_xml::XML_NS | XMLNS_NS),
    }
}

/// quick-xml reports malformed attributes but accepts adjacent quoted attributes.
/// Consume the corresponding XML grammar from the original bytes as well, so
/// even the ignored attributes of foreign elements count towards inventory loss.
fn opc_attribute_tail<'a>(raw: &'a [u8], attr: &quick_xml::events::attributes::Attribute<'_>) -> Option<&'a [u8]> {
    let trim = |bytes: &'a [u8]| bytes.get(bytes.iter().position(|byte| !xml_space(byte)).unwrap_or(bytes.len())..);
    if !matches!(raw, [b' ' | b'\t' | b'\r' | b'\n', ..]) {
        return None;
    }
    let rest = trim(trim(raw)?.strip_prefix(attr.key.as_ref())?)?.strip_prefix(b"=")?;
    let (&quote, rest) = trim(rest)?.split_first()?;
    if !matches!(quote, b'\'' | b'"') {
        return None;
    }
    rest.strip_prefix(attr.value.as_ref())?.strip_prefix(&[quote])
}

fn xml_space(byte: &u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\r' | b'\n')
}

/// Result of checking one OPC element's attributes and namespace resolution work.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum OpcAttributesStatus {
    Valid,
    Malformed,
    BudgetExhausted,
}

/// Ensure raw, unqualified and expanded names are unique and all values are observable.
pub(crate) fn opc_attributes_valid(res: &NamespaceResolver, element: &BytesStart, work: &mut usize) -> OpcAttributesStatus {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1";
        scope: "attributes on one byte-bounded OPC element";
        loss: "malformed names or values, unresolved prefixes, duplicate expanded names, or namespace work budget";
        fallback: "return inventory loss; retain declarations for independent positive checks";
        package_loss: "independent";
    }

    let mut names = HashSet::new();
    let mut raw = element.attributes_raw();
    for attr in element.attributes().with_checks(false) {
        let Ok(attr) = attr else { return OpcAttributesStatus::Malformed };
        let Some(tail) = opc_attribute_tail(raw, &attr) else { return OpcAttributesStatus::Malformed };
        raw = tail;
        let key = attr.key.into_inner();
        if !valid_qname(key) || attr.value.split(|&byte| byte == b'<').nth(1).is_some() {
            return OpcAttributesStatus::Malformed;
        }
        let Ok(value) = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0) else { return OpcAttributesStatus::Malformed };
        if !value.chars().all(craft_xml::is_xml_char) {
            return OpcAttributesStatus::Malformed;
        }
        if let Some(prefix) = attr.key.as_namespace_binding() {
            if illegal_binding(&prefix, value.as_ref()) || !names.insert((None, key)) {
                return OpcAttributesStatus::Malformed;
            }
            continue;
        }
        let (ns, local) = res.resolve_attribute(attr.key);
        let uri = match ns {
            ResolveResult::Unbound => None,
            ResolveResult::Unknown(_) => return OpcAttributesStatus::Malformed,
            ResolveResult::Bound(uri) => {
                let Some(left) = work.checked_sub(uri.as_ref().len()) else { return OpcAttributesStatus::BudgetExhausted };
                *work = left;
                Some(uri.into_inner())
            }
        };
        if !names.insert((uri, local.into_inner())) {
            return OpcAttributesStatus::Malformed;
        }
    }
    if raw.iter().all(xml_space) { OpcAttributesStatus::Valid } else { OpcAttributesStatus::Malformed }
}

pub(crate) fn opc_xml_decl_valid(decl: &BytesDecl) -> bool {
    let Ok(raw) = std::str::from_utf8(decl.as_ref()) else { return false };
    let declaration = BytesStart::from_content(raw, 3);
    let mut tail = declaration.attributes_raw();
    for attr in declaration.attributes().take(3) {
        let Ok(attr) = attr else { return false };
        let Some(rest) = opc_attribute_tail(tail, &attr) else { return false };
        tail = rest;
    }
    if !tail.iter().all(xml_space) {
        return false;
    }
    let mut attrs = declaration.attributes();
    let Some(Ok(version)) = attrs.next() else { return false };
    if version.key.as_ref() != b"version" || version.value.as_ref() != b"1.0" {
        return false;
    }
    let mut next = attrs.next();
    if let Some(Ok(encoding)) = &next
        && encoding.key.as_ref() == b"encoding"
    {
        let mut bytes = encoding.value.iter();
        if !bytes.next().is_some_and(u8::is_ascii_alphabetic) || !bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
            return false;
        }
        next = attrs.next();
    }
    if let Some(Ok(standalone)) = &next
        && standalone.key.as_ref() == b"standalone"
        && matches!(standalone.value.as_ref(), b"yes" | b"no")
    {
        next = attrs.next();
    }
    next.is_none()
}

struct PendingContentType {
    is_override: bool,
    key: String,
    entry: ContentTypeEntry,
}

/// Record a validated `Override` or `Default` content type declaration once its empty content
/// model is established (immediately for self-closing elements, or at `Event::End` for paired ones).
fn record_content_type(pending: PendingContentType, ct: &mut ContentTypes) {
    observation_contract! {
        rules: "-";
        collections: "field.default_values*1,field.defaults*1,field.dup_defaults*1,field.dup_overrides*1,field.override_values*1,field.overrides*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let (map, dups, values) = if pending.is_override {
        (&mut ct.overrides, &mut ct.dup_overrides, &mut ct.override_values)
    } else {
        (&mut ct.defaults, &mut ct.dup_defaults, &mut ct.default_values)
    };
    values.entry(pending.key.clone()).or_default().insert(pending.entry.value.clone());
    if map.insert(pending.key.clone(), pending.entry).is_some() {
        dups.insert(pending.key);
    }
}

/// Validate and normalize one `<Override>` or `<Default>` element from `[Content_Types].xml`.
/// Enforces element QName validity, local attribute syntax (separating whitespace and trailing
/// bytes), attribute value readability (including `xmlns` bindings), legal/unique `xmlns`
/// declarations, exact non-namespace attribute set, key grammar, and `ST_ContentType` syntax.
fn extract_content_type_entry(e: &BytesStart) -> Option<PendingContentType> {
    observation_contract! {
        rules: "-";
        collections: "type.HashSet*1";
        scope: "attributes on one byte-bounded [Content_Types].xml declaration element";
        loss: "malformed names, syntax or values, illegal or duplicate bindings, or schema-invalid manifest fields";
        fallback: "omit only the invalid declaration; valid sibling declarations remain observable";
        package_loss: "independent";
    }

    if !valid_element_name(e.name().as_ref()) {
        return None;
    }
    let is_override = match e.local_name().as_ref() {
        b"Override" => true,
        b"Default" => false,
        _ => return None,
    };
    let expected_key: &[u8] = if is_override { b"PartName" } else { b"Extension" };
    let mut key: Option<String> = None;
    let mut content_type: Option<String> = None;
    let mut seen_ns = HashSet::new();
    let mut raw = e.attributes_raw();
    for attr in e.attributes().with_checks(false) {
        let attr = attr.ok()?;
        raw = opc_attribute_tail(raw, &attr)?;
        let raw_key = attr.key.into_inner();
        if !valid_qname(raw_key) || attr.value.split(|&byte| byte == b'<').nth(1).is_some() {
            return None;
        }
        let value = attr.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok()?;
        if !value.chars().all(craft_xml::is_xml_char) {
            return None;
        }
        if let Some(prefix) = attr.key.as_namespace_binding() {
            if illegal_binding(&prefix, value.as_ref()) || !seen_ns.insert(raw_key) {
                return None;
            }
            continue;
        }
        let slot = if raw_key == expected_key {
            &mut key
        } else if raw_key == b"ContentType" {
            &mut content_type
        } else {
            return None;
        };
        if slot.replace(value.into_owned()).is_some() {
            return None;
        }
    }
    if !raw.iter().all(xml_space) {
        return None;
    }
    let key = normalize_manifest_key(is_override, &key?)?;
    let entry = normalize_content_type(&content_type?)?;
    Some(PendingContentType { is_override, key, entry })
}

/// Validate and normalize a manifest entry key (`PartName` for `Override`, `Extension` for `Default`).
///
/// Extensions must match the full ECMA-376 Part 2 `ST_Extension` grammar
/// `([!$&'\(\)\*\+,:=]|(%[0-9a-fA-F][0-9a-fA-F])|[:@]|[a-zA-Z0-9\-_~])+`:
/// a non-empty sequence of those literal characters or complete `%HH` percent-encodings
/// (so `;`, `.`, `/`, whitespace and a bare or truncated `%` are all rejected).
fn normalize_manifest_key(is_override: bool, raw: &str) -> Option<String> {
    if is_override {
        let trimmed = raw.trim_start_matches('/');
        (!trimmed.is_empty()).then(|| trimmed.to_ascii_lowercase())
    } else {
        valid_extension(raw).then(|| raw.to_ascii_lowercase())
    }
}

/// Whether `raw` matches ECMA-376 Part 2 `ST_Extension` (see `normalize_manifest_key`).
fn valid_extension(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.is_empty() {
        return false;
    }
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'%' {
            if bytes.len() - i < 3 || !bytes[i + 1].is_ascii_hexdigit() || !bytes[i + 2].is_ascii_hexdigit() {
                return false;
            }
            i += 3;
        } else if b.is_ascii_alphanumeric()
            || matches!(b, b'!' | b'$' | b'&' | b'\'' | b'(' | b')' | b'*' | b'+' | b',' | b':' | b'=' | b'@' | b'-' | b'_' | b'~')
        {
            i += 1;
        } else {
            return false;
        }
    }
    true
}

/// Whether a validated `type/subtype` essence denotes XML (`+xml` suffix, `text/xml`, or
/// `application/xml`), evaluated once at manifest parse time.
fn is_xml_media_type(ty: &str, subtype: &str) -> bool {
    subtype.as_bytes().last_chunk::<4>().is_some_and(|s| s.eq_ignore_ascii_case(b"+xml"))
        || (subtype.eq_ignore_ascii_case("xml") && (ty.eq_ignore_ascii_case("text") || ty.eq_ignore_ascii_case("application")))
}

/// Validate an OPC `ST_ContentType` value, lowercase its `type/subtype` essence while preserving
/// any `;...` parameter text verbatim, and precompute whether the essence denotes XML.
fn normalize_content_type(raw: &str) -> Option<ContentTypeEntry> {
    let (media_raw, params_raw) = match raw.find(';') {
        Some(semi) => (&raw[..semi], Some(&raw[semi..])),
        None => (raw, None),
    };
    let media = if params_raw.is_some() { media_raw.trim_end_matches(|c: char| c.is_ascii_whitespace()) } else { media_raw };
    let (ty, subtype) = media.split_once('/')?;
    if !is_media_token(ty) || !is_media_token(subtype) {
        return None;
    }
    let is_xml = is_xml_media_type(ty, subtype);
    let value = if let Some(params) = params_raw {
        if !valid_media_params(params) {
            return None;
        }
        let mut out = String::with_capacity(raw.len());
        out.extend(media_raw.chars().map(|c| c.to_ascii_lowercase()));
        out.push_str(params);
        out
    } else {
        media_raw.to_ascii_lowercase()
    };
    Some(ContentTypeEntry { value, is_xml })
}

/// Whether `b` is a legal HTTP / OPC `ST_ContentType` token character.
fn is_media_token_byte(b: u8) -> bool {
    b.is_ascii_graphic()
        && !matches!(b, b'(' | b')' | b'<' | b'>' | b'@' | b',' | b';' | b':' | b'\\' | b'"' | b'/' | b'[' | b']' | b'?' | b'=' | b'{' | b'}')
}

fn is_media_token(s: &str) -> bool {
    !s.is_empty() && s.as_bytes().iter().all(|&b| is_media_token_byte(b))
}

/// Validate zero or more `; name=value` parameter segments starting at the leading `;`,
/// against the parameter grammar of ECMA-376 Part 2 `ST_ContentType`:
/// `((\s+)*;(\s+)* name = (token | quoted-string))*`, where a quoted string is a
/// double quote, then any sequence of ordinary quoted characters, whitespace, and
/// backslash escapes, then a closing double quote.
///
/// Inside a quoted string a backslash is ambiguous in the schema grammar: it is
/// itself an ordinary quoted character (Basic Latin or Latin-1 Supplement other than Cc and `"`)
/// and also the start of a `\` + Basic Latin escape, so `"\é"` and `"abc\"` are
/// valid alongside `"a\"b"`. Validity is therefore existential. A left-to-right
/// finite-state simulation tracks all live parses in a fixed set of modes,
/// taking linear time and constant auxiliary memory.
fn valid_media_params(params: &str) -> bool {
    observation_contract! {
        rules: "-";
        collections: "-";
        scope: "one [Content_Types].xml ContentType parameter suffix";
        loss: "malformed parameter grammar";
        fallback: "reject the declaration; valid sibling declarations remain observable";
        package_loss: "independent";
    }

    #[derive(Default)]
    struct Modes {
        at_boundary: bool,
        boundary_ws: bool,
        after_semi: bool,
        in_name: bool,
        expect_value: bool,
        in_token_value: bool,
        in_quote: bool,
        in_quote_after_backslash: bool,
    }

    let mut live = Modes { at_boundary: true, ..Modes::default() };
    for c in params.chars() {
        let ascii = c.is_ascii();
        let whitespace = c.is_ascii_whitespace();
        let token = ascii && is_media_token_byte(c as u8);
        let backslash = c == '\\';
        let can_separate = live.at_boundary || live.boundary_ws || live.in_token_value;

        // A preceding backslash can be ordinary content or can escape this ASCII character.
        let read_quoted = live.in_quote || live.in_quote_after_backslash;
        let escaped = live.in_quote_after_backslash && ascii;
        let ordinary_quoted = read_quoted && !backslash && (matches!(c, ' ' | '\t' | '\n' | '\r') || valid_quoted_char(c));

        live = Modes {
            at_boundary: read_quoted && c == '"',
            boundary_ws: can_separate && whitespace,
            after_semi: (can_separate && c == ';') || (live.after_semi && whitespace),
            in_name: (live.after_semi || live.in_name) && token,
            expect_value: live.in_name && c == '=',
            in_token_value: (live.expect_value || live.in_token_value) && token,
            in_quote: (live.expect_value && c == '"') || escaped || ordinary_quoted,
            in_quote_after_backslash: read_quoted && backslash,
        };
    }
    live.at_boundary || live.in_token_value
}

/// Whether `c` may appear unescaped inside an `ST_ContentType` quoted parameter value:
/// a Basic Latin or Latin-1 Supplement character that is neither a Cc control nor `"`.
/// (Whitespace reaches this check only as space; tab/newline/CR are handled by the
/// caller's whitespace arm, per the schema's separate `(\s+)` alternative.)
fn valid_quoted_char(c: char) -> bool {
    !c.is_control() && c != '"' && (c as u32) <= 0xFF
}

/// Parse a `.rels` part. Returns `(relationships, capped, complete, inventory_complete)` where `capped` is set when the budget
/// stopped further relationships from being recorded. The depth bound is tracked like every other
/// parser (J1), so a deeply nested relationships part stops before a later (possibly dangling)
/// relationship is read.
fn parse_rels(dir: &str, text: &str, cap: usize, guard: &mut ParseGuard) -> (Vec<Rel>, bool, bool, bool) {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_opc_children*1,parser.parse_rels*1,type.Vec*2";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let mut rels = Vec::new();
    let mut capped = false;
    let (complete, inventory_complete) =
        parse_opc_children(text, b"Relationships", b"http://schemas.openxmlformats.org/package/2006/relationships", guard, |e| {
            push_rel(dir, e, &mut rels, cap, &mut capped)
        });
    (rels, capped, complete && !capped, inventory_complete)
}

/// Record one `<Relationship>` element, returning false when a declaration is lost or partial.
fn push_rel(dir: &str, e: &BytesStart, rels: &mut Vec<Rel>, cap: usize, capped: &mut bool) -> bool {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_rel*1,type.Vec*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    if e.local_name().as_ref() != b"Relationship" {
        return true;
    }
    let Some((rel, complete)) = parse_rel(dir, e) else { return false };
    if rels.len() >= cap {
        *capped = true;
        return false;
    }
    rels.push(rel);
    complete
}

/// Parse attributes of a `<Relationship>` element into a [`Rel`] struct, resolving internal targets.
fn parse_rel(dir: &str, e: &BytesStart) -> Option<(Rel, bool)> {
    observation_contract! {
        rules: "-";
        collections: "parser.parse_rel*1";
        scope: "source-local bounded extraction; no implicit document owner";
        loss: "source unavailable or malformed; XML event/depth budget; category allocation cap";
        fallback: "retain proven prefix presence and duplicates; return loss to the caller; no negative membership from an incomplete set";
        package_loss: "independent";
    }

    let id = attr_plain(e, b"Id")?;
    let kind = attr_plain(e, b"Type").unwrap_or_default();
    let target = attr_plain(e, b"Target").unwrap_or_default();
    // A value this walk could not read (an entity it does not expand) is unknown, not absent: neither the mode nor the
    // target of such a declaration is established, so the declaration is not recorded (the part is then incomplete).
    let unread = |name: &[u8]| {
        e.attributes().any(|a| a.is_ok_and(|a| a.key.as_ref() == name && a.normalized_value(quick_xml::XmlVersion::Implicit1_0).is_err()))
    };
    if unread(b"TargetMode") || unread(b"Target") {
        return None;
    }
    let complete = !id.is_empty() && !kind.is_empty() && !target.is_empty();
    let raw_target_mode = attr_plain(e, b"TargetMode");
    let target_mode = match raw_target_mode.as_deref() {
        None | Some("Internal") => TargetMode::Internal,
        Some("External") => TargetMode::External,
        Some(_) => TargetMode::Invalid,
    };
    // Preserve the legacy case-insensitive external Boolean for unrelated callers while keeping
    // `target_mode` strictly aligned with ECMA-376 `ST_TargetMode`.
    let external = raw_target_mode.as_deref().is_some_and(|m| m.eq_ignore_ascii_case("External"));
    let (target_abs, target_spelled) = match (!external).then(|| resolve(dir, &target)) {
        Some((abs, spelled)) => (Some(abs), Some(spelled)),
        None => (None, None),
    };
    Some((Rel { id: id.into(), role: RelationKind::parse(&kind), kind, target_abs, target_spelled, external, target_mode }, complete))
}

/// An unqualified OPC attribute; foreign qualified lookalikes never declare OPC metadata.
fn attr_plain(e: &BytesStart, name: &[u8]) -> Option<String> {
    for a in e.attributes() {
        let a = a.ok()?;
        if a.key.as_ref() == name {
            return a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|c| c.into_owned());
        }
    }
    None
}

#[cfg(test)]
pub(crate) use tests::{ReplayScratchEvent, trace_replay_scratch};

#[cfg(test)]
mod tests {
    include!("zip_name_tests.rs");

    /// #8182 M2: `ContentTypes::of_is_xml` returns the XML flag precomputed at manifest parse time,
    /// handling parameter-bearing `+xml`, case-insensitive `TEXT/XML` / `Application/Xml`, non-XML
    /// types (even with `+xml` inside a parameter), Override precedence, and `incomplete` semantics.
    #[test]
    fn content_types_of_is_xml_uses_precomputed_flag() {
        let manifest = r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="chart" ContentType="application/vnd.openxmlformats-officedocument.drawingml.chart+XML; Charset=UTF-8"/>
  <Default Extension="txt" ContentType="TEXT/XML"/>
  <Default Extension="app" ContentType="Application/Xml; version=1"/>
  <Default Extension="png" ContentType="image/png"/>
  <Default Extension="fake" ContentType="text/plain; note=foo+xml"/>
  <Override PartName="/word/overridden.png" ContentType="application/custom+XML; k=V"/>
  <Override PartName="/word/overridden.txt" ContentType="application/octet-stream"/>
</Types>"#;
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1024, 32);
        assert!(!parse_content_types(manifest, &mut ct, 64, &mut guard));
        assert!(!ct.incomplete);

        // Parameter-bearing +XML and TEXT/XML / Application/Xml classify as XML via the precomputed flag.
        assert!(ct.of_is_xml("word/c1.chart"));
        assert_eq!(ct.of("word/c1.chart"), Some("application/vnd.openxmlformats-officedocument.drawingml.chart+xml; Charset=UTF-8"));
        assert!(ct.of_is_xml("word/note.txt"));
        assert_eq!(ct.of("word/note.txt"), Some("text/xml"));
        assert!(ct.of_is_xml("word/doc.app"));

        // Non-XML types (including a parameter containing `+xml`) do not classify as XML.
        assert!(!ct.of_is_xml("word/media/img.png"));
        assert!(!ct.of_is_xml("word/data.fake"));
        assert!(!ct.of_is_xml("word/undeclared.bin"));

        // Override precedence over Default in both directions.
        assert!(ct.of_is_xml("word/overridden.png"));
        assert!(!ct.of_is_xml("word/overridden.txt"));

        // Incomplete manifest withholds Defaults while preserving recorded Overrides (same as `of`).
        ct.incomplete = true;
        assert!(ct.of_is_xml("word/overridden.png"));
        assert!(!ct.of_is_xml("word/c1.chart"));
        assert!(!ct.of_is_xml("word/note.txt"));
    }

    /// #8182 CR 6319079053 item 1: `Default` extensions must be accepted over the full
    /// ECMA-376 Part 2 `ST_Extension` grammar, not the `[A-Za-z0-9_+-]` subset: `foo~`
    /// types `word/data.foo~`, as do the other literal characters and complete `%HH`
    /// encodings. Malformed extensions (`;`, `.`, `/`, whitespace, bare/truncated `%`)
    /// still drop only their own declaration.
    #[test]
    fn content_types_accept_full_st_extension_grammar() {
        let manifest = r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="foo~" ContentType="application/octet-stream"/>
  <Default Extension="a!b" ContentType="text/plain"/>
  <Default Extension="x@y" ContentType="text/plain"/>
  <Default Extension="a:b" ContentType="text/plain"/>
  <Default Extension="a%20B" ContentType="text/plain"/>
  <Default Extension="UP~" ContentType="text/plain"/>
  <Default Extension="chart;bad" ContentType="text/plain"/>
  <Default Extension="a%2" ContentType="text/plain"/>
  <Default Extension="a%zz" ContentType="text/plain"/>
  <Default Extension="a b" ContentType="text/plain"/>
  <Default Extension="a.b" ContentType="text/plain"/>
</Types>"#;
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1024, 32);
        assert!(!parse_content_types(manifest, &mut ct, 64, &mut guard));
        assert!(!ct.incomplete);

        assert_eq!(ct.of("word/data.foo~"), Some("application/octet-stream"));
        assert_eq!(ct.of("word/data.a!b"), Some("text/plain"));
        assert_eq!(ct.of("word/data.x@y"), Some("text/plain"));
        assert_eq!(ct.of("word/data.a:b"), Some("text/plain"));
        assert_eq!(ct.of("word/data.a%20b"), Some("text/plain"));
        assert_eq!(ct.of("word/data.up~"), Some("text/plain"));

        // Malformed extensions confer no type.
        assert_eq!(ct.of("word/data.chart;bad"), None);
        assert_eq!(ct.of("word/data.a%2"), None);
        assert_eq!(ct.of("word/data.a%zz"), None);
        assert_eq!(ct.of("word/data.a b"), None);
    }

    /// #8182 CR 6319079053 item 2: quoted parameter values accept the ECMA-376 Part 2
    /// `ST_ContentType` quoted-string repertoire (Basic Latin + Latin-1 Supplement minus
    /// Cc controls and the quote), so `note="café"` is preserved verbatim and the entry
    /// still types its part. Characters above U+00FF, unescaped Cc controls, and
    /// non-ASCII characters in unquoted token values still invalidate the entry.
    #[test]
    fn content_types_preserve_latin1_quoted_params() {
        let manifest = r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Override PartName="/word/doc.xml" ContentType='application/xml; note="café"'/>
  <Default Extension="bin" ContentType='application/octet-stream; note="café"'/>
  <Default Extension="esc" ContentType='application/octet-stream; note="a\"b"'/>
  <Default Extension="euro" ContentType='application/octet-stream; note="caf€"'/>
  <Default Extension="tok" ContentType="application/octet-stream; note=café"/>
</Types>"#;
        let nel_manifest =
            manifest.replace("</Types>", "  <Default Extension=\"nel\" ContentType='application/octet-stream; note=\"a\u{85}b\"'/>\n</Types>");
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1024, 32);
        assert!(!parse_content_types(&nel_manifest, &mut ct, 64, &mut guard));
        assert!(!ct.incomplete);

        assert_eq!(ct.of("word/doc.xml"), Some(r#"application/xml; note="café""#));
        assert!(ct.of_is_xml("word/doc.xml"));
        assert_eq!(ct.of("word/data.bin"), Some(r#"application/octet-stream; note="café""#));
        assert_eq!(ct.of("word/data.esc"), Some(r#"application/octet-stream; note="a\"b""#));

        // Out-of-repertoire quoted characters and non-ASCII token values confer no type.
        assert_eq!(ct.of("word/data.euro"), None);
        assert_eq!(ct.of("word/data.nel"), None);
        assert_eq!(ct.of("word/data.tok"), None);
    }
    /// #8182 Astra delta on c6e011ffd: inside an `ST_ContentType` quoted string a
    /// backslash is both an ordinary quoted character and an escape starter, so
    /// validity is existential — `note="\é"` (ordinary backslash) and `note="abc\"`
    /// (backslash before the closing quote) are schema-valid, as is the escape parse
    /// `note="a\"b"` followed by further parameters. Unterminated strings, including
    /// a trailing backslash with no closing quote, still invalidate the entry.
    #[test]
    fn content_types_quoted_param_backslash_is_existential() {
        let manifest = r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="bs1" ContentType='text/plain; note="\é"'/>
  <Default Extension="bs2" ContentType='text/plain; note="abc\"'/>
  <Default Extension="bs3" ContentType='text/plain; note="a\"b"; x=1'/>
  <Default Extension="bs4" ContentType='text/plain; note="abc'/>
  <Default Extension="bs5" ContentType='text/plain; note="a\'/>
</Types>"#;
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1024, 32);
        assert!(!parse_content_types(manifest, &mut ct, 64, &mut guard));
        assert!(!ct.incomplete);

        assert_eq!(ct.of("word/data.bs1"), Some(r#"text/plain; note="\é""#));
        assert_eq!(ct.of("word/data.bs2"), Some(r#"text/plain; note="abc\""#));
        assert_eq!(ct.of("word/data.bs3"), Some(r#"text/plain; note="a\"b"; x=1"#));

        // Unterminated quoted strings confer no type.
        assert_eq!(ct.of("word/data.bs4"), None);
        assert_eq!(ct.of("word/data.bs5"), None);
    }
    /// #8182 Astra delta round 2 on c5b7978d1: the suffix-table check must stay
    /// linear on pathological whitespace runs (a 10,000-space quoted value is
    /// schema-valid and must type its part, without rescanning the run per
    /// position), and long whitespace before a `;` segment separator is admitted
    /// exactly as the grammar's `(\s+)*` allows.
    #[test]
    fn content_types_params_long_whitespace_runs_stay_valid() {
        let spaces = " ".repeat(10_000);
        let manifest = format!(
            r#"<?xml version="1.0"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
  <Default Extension="big" ContentType='text/plain; note="{spaces}"'/>
  <Default Extension="gap" ContentType="text/plain; x=1 ; y=2"/>
</Types>"#
        );
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(1024, 32);
        assert!(!parse_content_types(&manifest, &mut ct, 64, &mut guard));
        assert!(!ct.incomplete);
        assert_eq!(ct.of("word/data.big"), Some(format!("text/plain; note=\"{spaces}\"").as_str()));
        assert_eq!(ct.of("word/data.gap"), Some("text/plain; x=1 ; y=2"));
    }

    #[test]
    fn media_params_accept_complete_segments() {
        for params in ["", r#"; note="café""#, r#"; a="\é""#, r#"; a="abc\""#, r#"; a="a\"b""#, "; a=b ; c=d", "; a=\"\\\x0c\""] {
            assert!(valid_media_params(params), "rejected {params:?}");
        }
        for params in ["; a=b ", r#"; a="b" "#, " \t\n\x0c\r", "; a=\"\x0c\""] {
            assert!(!valid_media_params(params), "accepted {params:?}");
        }
    }

    #[test]
    fn media_params_large_quoted_value_must_close() {
        let mut params = format!("; a=\"{}\"", "x".repeat(1024 * 1024));
        assert!(valid_media_params(&params));
        params.pop();
        assert!(!valid_media_params(&params));
    }

    fn parse_ct(body: &str) -> ContentTypes {
        let xml = format!(r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">{body}</Types>"#);
        let mut ct = ContentTypes::default();
        let mut guard = ParseGuard::new(100_000, 512);
        let capped = parse_content_types(&xml, &mut ct, 10_000, &mut guard);
        assert!(!capped);
        assert!(!ct.incomplete);
        ct
    }

    #[test]
    fn content_types_default_identical_and_conflicting_duplicates() {
        let ct_a = XML_CONTENT_TYPE;
        let ct_b = MAIN_CONTENT_TYPE;
        let ct_c = HEADER_CONTENT_TYPE;
        let part = "word/document.xml";

        let identical = parse_ct(&format!(r#"<Default Extension="xml" ContentType="{ct_a}"/><Default Extension="xml" ContentType="{ct_a}"/>"#));
        assert_eq!(identical.of(part), Some(ct_a));
        assert!(identical.established(part, ct_a));
        assert!(identical.could_be(part, ct_a));
        assert!(!identical.could_be(part, ct_b));

        let conflicting = parse_ct(&format!(r#"<Default Extension="xml" ContentType="{ct_a}"/><Default Extension="xml" ContentType="{ct_b}"/>"#));
        assert_eq!(conflicting.of(part), Some(ct_b));
        assert!(!conflicting.established(part, ct_a));
        assert!(!conflicting.established(part, ct_b));
        assert!(conflicting.could_be(part, ct_a));
        assert!(conflicting.could_be(part, ct_b));
        assert!(!conflicting.could_be(part, ct_c));
    }

    #[test]
    fn content_types_override_identical_and_conflicting_duplicates() {
        let ct_a = MAIN_CONTENT_TYPE;
        let ct_b = HEADER_CONTENT_TYPE;
        let ct_c = FOOTER_CONTENT_TYPE;
        let part = "word/document.xml";

        let identical = parse_ct(&format!(
            r#"<Override PartName="/word/document.xml" ContentType="{ct_a}"/><Override PartName="/word/document.xml" ContentType="{ct_a}"/>"#
        ));
        assert_eq!(identical.of(part), Some(ct_a));
        assert!(identical.established(part, ct_a));
        assert!(identical.could_be(part, ct_a));
        assert!(!identical.could_be(part, ct_b));

        let conflicting = parse_ct(&format!(
            r#"<Override PartName="/word/document.xml" ContentType="{ct_a}"/><Override PartName="/word/document.xml" ContentType="{ct_b}"/>"#
        ));
        assert_eq!(conflicting.of(part), Some(ct_b));
        assert!(!conflicting.established(part, ct_a));
        assert!(!conflicting.established(part, ct_b));
        assert!(conflicting.could_be(part, ct_a));
        assert!(conflicting.could_be(part, ct_b));
        assert!(!conflicting.could_be(part, ct_c));
    }

    fn aligned(names: &[&str], target: &str, entries_complete: bool) -> String {
        let entries: Vec<Entry> = names.iter().map(|n| blank_entry((*n).to_string(), false)).collect();
        let (target_abs, target_spelled) = resolve("word", target);
        let rel = Rel {
            id: crate::scan::RelId::from("rId1".to_string()),
            kind: String::new(),
            role: RelationKind::Other,
            target_abs: Some(target_abs),
            target_spelled: Some(target_spelled),
            external: false,
            target_mode: TargetMode::Internal,
        };
        let mut rels =
            vec![RelsPart { name: "word/_rels/document.xml.rels".to_string(), rels: vec![rel], incomplete: false, inventory_complete: true }];
        align_targets_with_entries(&entries, &mut rels, entries_complete);
        rels[0].rels[0].target_abs.clone().unwrap()
    }

    #[test]
    fn decoded_fallback_aligns_only_for_complete_discovery() {
        assert_eq!(aligned(&["word/media/my%20image.png"], "media/my%20image.png", true), "word/media/my%20image.png");
        assert_eq!(aligned(&["word/media/my%20image.png"], "media/my%20image.png", false), "word/media/my image.png");
        // An encoded entry is not the unescaped name.
        assert_eq!(aligned(&["word/media/my%20image.png"], "media/my image.png", true), "word/media/my image.png");
    }

    #[test]
    fn invalid_utf8_escapes_never_collapse_onto_a_decoded_fallback() {
        assert_eq!(aligned(&["word/media/a%FF.png"], "media/a%FE.png", true), resolve("word", "media/a%FE.png").0);
        // The same invalid escapes, spelled alike, name the same stored part.
        assert_eq!(aligned(&["word/media/a%FF.png", "word/media/a%FE.png"], "media/a%FE.png", true), "word/media/a%FE.png");
        assert_eq!(aligned(&["word/media/caf%C3%A9.png"], "media/caf%C3%A9.png", true), "word/media/caf%C3%A9.png");
    }

    #[test]
    fn invalid_target_escapes_never_match_a_decoded_replacement_character() {
        // `%FF` is lossily decoded to U+FFFD, which `%EF%BF%BD` encodes validly; they are distinct parts.
        assert_eq!(aligned(&["word/media/a%EF%BF%BD.png"], "media/a%FF.png", true), resolve("word", "media/a%FF.png").0);
        assert_eq!(aligned(&["word/media/a%EF%BF%BD.png"], "media/a%EF%BF%BD.png", true), "word/media/a%EF%BF%BD.png");
    }

    #[test]
    fn targets_with_an_encoded_separator_never_take_a_decoded_fallback() {
        // `a%2Fb%20c.png` names one segment; decoding its `%2F` would invent a folder `a`.
        assert_eq!(aligned(&["word/media/a/b%20c.png"], "media/a%2Fb%20c.png", true), resolve("word", "media/a%2Fb%20c.png").0);
        assert_eq!(aligned(&["word/media/a\\b%20c.png"], "media/a%5Cb%20c.png", true), resolve("word", "media/a%5Cb%20c.png").0);
        // The same encoded separator, spelled alike, names the stored part.
        assert_eq!(aligned(&["word/media/a%2Fb%20c.png"], "media/a%2Fb%20c.png", true), "word/media/a%2Fb%20c.png");
        // Ordinary escapes still align.
        assert_eq!(aligned(&["word/media/a/b%20c.png"], "media/a/b%20c.png", true), "word/media/a/b%20c.png");
    }

    #[test]
    fn has_collapsed_name_is_ascii_case_insensitive_and_ignores_leading_slash() {
        let chart_body = b"<?xml version=\"1.0\"?><c:chartSpace xmlns:c=\"http://schemas.openxmlformats.org/drawingml/2006/chart\"/>";
        let raw = build(&[Record::new("word/charts/chart1.xml", 0, chart_body), Record::new("word/charts/chart1.xml", 0, chart_body)]);
        let pkg = load(&raw, &mut Acc::with_limits(crate::Limits::default())).unwrap().unwrap();
        assert!(has_collapsed_name(&pkg, "/WORD/charts/CHART1.xml"));
        assert!(!has_collapsed_name(&pkg, "word/charts/chart2.xml"));
    }

    #[test]
    fn space_entry_never_matches_percent20_target() {
        assert_eq!(aligned(&["word/media/my image.png"], "media/my%20image.png", true), "word/media/my%20image.png");
        assert_eq!(aligned(&["word/media/my image.png", "word/media/my%20image.png"], "media/my%20image.png", true), "word/media/my%20image.png");
        assert_eq!(aligned(&["word/media/my image.png", "word/media/my%20image.png"], "media/my image.png", true), "word/media/my image.png");
        assert_eq!(aligned(&["word/media/a%20b.png"], "media/a%2520b.png", true), "word/media/a%20b.png");
        assert_eq!(aligned(&["word/media/a/b c.png", "word/media/a/b%20c.png"], "media/a%2Fb%20c.png", true), "word/media/a%2Fb%20c.png");
        assert_eq!(aligned(&["word/media/café.png"], "media/caf%C3%A9.png", true), "word/media/café.png");
        assert_eq!(aligned(&["word/media/café image.png"], "media/caf%C3%A9%20image.png", true), "word/media/caf%C3%A9%20image.png");
    }

    #[test]
    fn opc_rels_counters_agree_across_bom_multiplicity() {
        // R3 / F4 + round-8 Findings 1–3 & 6: pin OPC relationships guard ticks and namespace work
        // limits across BOM multiplicity for no-markup parts (including signature-preemption
        // controls, all 0 across 0..=3 BOMs), F1 / round-8 Finding 1 UTF-8 tripwire payloads,
        // Finding 2 PI-prefixed relationships, Finding 3 `<1>` (48 across all 9), and non-at-0
        // U+0100 (6,608 across UTF-8 0/1/2 + marked UTF-16 1/2, raw UTF-8 fallback at bom=0 UTF-16).
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        let encode_variants = |s: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
            let utf8 = UTF8_BOM.repeat(bom_count).into_iter().chain(s.bytes()).collect();
            let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect();
            let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect();
            [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
        };
        let limits = crate::Limits::default();
        let measure_raw = |raw: &[u8]| -> (usize, usize, bool) {
            match crate::scan::decode_strict(raw) {
                Ok(text) => {
                    let mut guard = ParseGuard::new(limits.events, limits.depth);
                    let _ = parse_rels("", &text, limits.entries, &mut guard);
                    (guard.events(), opc_namespace_work_limit(&text), guard.exhausted())
                }
                Err(crate::scan::DecodeError::Malformed(_)) => (0, 0, false),
                Err(other) => panic!("unexpected decode error {other:?}"),
            }
        };
        let long_ws = " \r".repeat(37);
        for sample in [
            "",
            "\n",
            "\r",
            "\t",
            " ",
            "\r\n\t ",
            " \t\r\n",
            long_ws.as_str(),
            "a",
            "\0",
            "\u{4141}",
            "\u{00A0}",
            "\u{2003}",
            "\u{EFBB}\u{BFA0}",
            "\u{EFBB}\u{BF20}",
            "\u{FFFE}",
        ] {
            for bom_count in 0..=3 {
                for (enc, raw) in encode_variants(sample, bom_count) {
                    let (guard_events, ns_limit) = match crate::scan::decode_strict(&raw) {
                        Ok(text) => {
                            let mut guard = ParseGuard::new(limits.events, limits.depth);
                            let (_, _, complete, inventory_complete) = parse_rels("", &text, limits.entries, &mut guard);
                            assert!(complete, "no-markup rels complete sample={sample:?} ({enc}, bom={bom_count})");
                            assert!(!inventory_complete, "no-markup rels inventory sample={sample:?} ({enc}, bom={bom_count})");
                            (guard.events(), opc_namespace_work_limit(&text))
                        }
                        Err(crate::scan::DecodeError::Malformed(_)) => (0, 0),
                        Err(other) => panic!("unexpected decode error {other:?} on sample={sample:?} ({enc}, bom={bom_count})"),
                    };
                    assert_eq!(guard_events, 0, "no-markup rels guard events sample={sample:?} ({enc}, bom={bom_count})");
                    assert_eq!(ns_limit, 0, "no-markup rels namespace limit sample={sample:?} ({enc}, bom={bom_count})");
                }
            }
        }

        // F1 26-byte payload + round-8 Finding 1 tripwire shapes: identical ticks and namespace
        // limits across 0/1/2 UTF-8 BOMs.
        for (label, payload, expected_ticks, expected_ns) in [
            ("F1 26-byte", &b" \0<!DOCTYPE r><r/>xx<\0a\0>\0"[..], 7usize, 416usize),
            ("R8-F1 0x<a", b"\0x<\0a\0>\0", 4, 128),
            ("R8-F1 x00<a", b"x\0\0<\0a\0>", 3, 128),
            ("R8-F1 0&amp;<a", b"\0&amp;<\0a\0>\0", 5, 192),
            ("R8-F1 x0&amp;y0<a", b"x\0&amp;y\0<\0a\0>\0", 6, 240),
        ] {
            for bom_count in 0..=2 {
                let raw = [UTF8_BOM.repeat(bom_count), payload.to_vec()].concat();
                assert_eq!(measure_raw(&raw), (expected_ticks, expected_ns, false), "{label} bom={bom_count}");
            }
        }

        // Round-8 Finding 3 `<1>` at byte 0: 2 ticks and 48 namespace limit across all 9 variants.
        for bom_count in 0..=2 {
            for (enc, raw) in encode_variants("<1>", bom_count) {
                assert_eq!(measure_raw(&raw), (2, 48, false), "F3 <1> ({enc}, bom={bom_count})");
            }
        }

        // Round-8 Finding 2 PI-prefixed relationships at byte 0: identical guard ticks and
        // namespace limit across all 9 variants.
        let rels_two = concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        );
        for (label, pi) in [("PI-013C", "<?\u{013C}\u{4141}?>"), ("PI-3C01", "<?\u{3C01}\u{4141}?>")] {
            let xml = format!("{pi}{rels_two}");
            let base = measure_raw(xml.as_bytes());
            for bom_count in 0..=2 {
                for (enc, raw) in encode_variants(&xml, bom_count) {
                    assert_eq!(measure_raw(&raw), base, "F2 {label} ({enc}, bom={bom_count})");
                }
            }
        }

        // Non-at-0 post-0 markup prefixes (delta-7 m5 & delta-8 Finding 5): the 411-byte ASCII
        // DOCTYPE + two-relationship body gives prefix-dependent counted lengths (412 for ASCII `x`,
        // 413 for U+0100, 414 for U+2000), so `opc_namespace_work_limit` (`counted.len() * 16`)
        // yields 6,592 / 6,608 / 6,624 across the 7 explicit/UTF-8 forms (all 7 ticks), whereas
        // unmarked UTF-16LE/BE fall back to 824 raw UTF-8 bytes (13,184 namespace limit; 12 LE / 11 BE
        // ticks), matching prepending a UTF-8 BOM to those raw bytes.
        for (prefix_label, prefix, expected_ns) in [("ASCII x", "x", 6_592usize), ("U+0100", "\u{0100}", 6_608), ("U+2000", "\u{2000}", 6_624)] {
            let f2_rels = format!("{prefix}<!DOCTYPE Relationships>{rels_two}");
            let f2_base = measure_raw(f2_rels.as_bytes());
            assert_eq!(f2_base, (7, expected_ns, false), "post-0 {prefix_label} baseline");
            for bom_count in 0..=2 {
                for (enc, raw) in encode_variants(&f2_rels, bom_count) {
                    if bom_count == 0 && enc != "utf8" {
                        let expected_ticks = if enc == "utf16le" { 12 } else { 11 };
                        assert_eq!(measure_raw(&raw), (expected_ticks, 13_184, false), "m5 {prefix_label} fallback ({enc}, bom=0)");
                        assert_eq!(measure_raw(&raw), measure_raw(&[UTF8_BOM, &raw].concat()), "non-at-0 {prefix_label} fallback ({enc}, bom=0)");
                    } else {
                        assert_eq!(measure_raw(&raw), f2_base, "{prefix_label} ({enc}, bom={bom_count})");
                    }
                }
            }
        }
    }

    #[test]
    fn opc_rels_r9_m1_and_m3_counter_pins() {
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        let limits = crate::Limits::default();
        let measure_raw = |raw: &[u8]| -> (usize, usize, bool) {
            match crate::scan::decode_strict(raw) {
                Ok(text) => {
                    let mut guard = ParseGuard::new(limits.events, limits.depth);
                    let _ = parse_rels("", &text, limits.entries, &mut guard);
                    (guard.events(), opc_namespace_work_limit(&text), guard.exhausted())
                }
                Err(crate::scan::DecodeError::Malformed(_)) => (0, 0, false),
                Err(other) => panic!("unexpected decode error {other:?}"),
            }
        };
        let rels_two = concat!(
            r#"<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">"#,
            r#"<Relationship Id="rId1" Type="http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument" Target="word/document.xml"/>"#,
            r#"<Relationship Id="rId2" Type="http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties" Target="docProps/core.xml"/>"#,
            r#"</Relationships>"#,
        );

        // Delta-7 Finding 1 (M1): U+2020-led 390-byte two-relationship body spends 7 OPC ticks and
        // 6,240 namespace limit in the matching unmarked UTF-16 order vs 0 / 0 on marked forms.
        let padded_rels = format!("  {rels_two} ").into_bytes();
        assert_eq!(padded_rels.len(), 390);
        for (is_le, bom_bytes) in [(true, [0xFFu8, 0xFE]), (false, [0xFEu8, 0xFF])] {
            let units: Vec<u16> =
                padded_rels.as_chunks::<2>().0.iter().map(|&p| if is_le { u16::from_le_bytes(p) } else { u16::from_be_bytes(p) }).collect();
            let logical = String::from_utf16(&units).expect("valid BMP");
            assert!(logical.starts_with('\u{2020}'));
            for bom_count in 0..=2 {
                let raw: Vec<u8> = bom_bytes
                    .repeat(bom_count)
                    .into_iter()
                    .chain(logical.encode_utf16().flat_map(|u| if is_le { u.to_le_bytes() } else { u.to_be_bytes() }))
                    .collect();
                let expected = if bom_count == 0 { (7, 6_240, false) } else { (0, 0, false) };
                assert_eq!(measure_raw(&raw), expected, "M1 rels is_le={is_le} bom={bom_count}");
            }
        }

        // Delta-7 Finding 3 (m3): leading-NUL duplicate-ID (388 bytes) and missing-target (377
        // bytes) rels parts spend 6 OPC ticks at 1/2 UTF-8 BOMs vs 1 / 0 ticks at 0 BOMs.
        let dup_rels = format!("\0{}", rels_two.replacen("rId2", "rId1", 1)).into_bytes();
        assert_eq!(dup_rels.len(), 388);
        assert_eq!(measure_raw(&dup_rels).0, 1, "m3 dup-id bom=0 ticks");
        for bom_count in 1..=2 {
            assert_eq!(measure_raw(&[UTF8_BOM.repeat(bom_count), dup_rels.clone()].concat()).0, 6, "m3 dup-id bom={bom_count} ticks");
        }
        let dangling_rels = format!("\0{}", rels_two.replacen("docProps/core.xml", "no.xml", 1)).into_bytes();
        assert_eq!(dangling_rels.len(), 377);
        assert_eq!(measure_raw(&dangling_rels).0, 0, "m3 dangling bom=0 ticks");
        for bom_count in 1..=2 {
            assert_eq!(measure_raw(&[UTF8_BOM.repeat(bom_count), dangling_rels.clone()].concat()).0, 6, "m3 dangling bom={bom_count} ticks");
        }
    }

    #[test]
    fn opc_rels_reference_only_guard_ticks_and_budget_bound() {
        // Round-8 Finding 5 (pre-existing residual retained with the 2,000,000 event bound kept):
        // there is no UTF-16 reference detector and `parse_opc_children` retains `&` in the XML
        // event walk so reference-only parts remain bounded by `limits.events` (`2,000,000`).
        // Pin the exact OPC `ParseGuard` ticks across all 9 variants for the reviewer's table and
        // the `999,999` / `1,000,000` x `&x;` budget transition.
        const UTF8_BOM: &[u8] = &[0xEF, 0xBB, 0xBF];
        let encode_variants = |s: &str, bom_count: usize| -> [(&'static str, Vec<u8>); 3] {
            let utf8 = UTF8_BOM.repeat(bom_count).into_iter().chain(s.bytes()).collect();
            let utf16_le = [0xFFu8, 0xFE].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_le_bytes)).collect();
            let utf16_be = [0xFEu8, 0xFF].repeat(bom_count).into_iter().chain(s.encode_utf16().flat_map(u16::to_be_bytes)).collect();
            [("utf8", utf8), ("utf16le", utf16_le), ("utf16be", utf16_be)]
        };
        let limits = crate::Limits::default();
        assert_eq!(limits.events, 2_000_000);
        let measure_raw = |raw: &[u8]| -> (usize, usize, bool) {
            match crate::scan::decode_strict(raw) {
                Ok(text) => {
                    let mut guard = ParseGuard::new(limits.events, limits.depth);
                    let _ = parse_rels("", &text, limits.entries, &mut guard);
                    (guard.events(), opc_namespace_work_limit(&text), guard.exhausted())
                }
                Err(crate::scan::DecodeError::Malformed(_)) => (0, 0, false),
                Err(other) => panic!("unexpected decode error {other:?}"),
            }
        };

        for (label, sample, le0_ticks, be0_ticks, other_ticks, le_be_ns) in [
            ("&amp;", "&amp;", 3usize, 3usize, 2usize, 0usize),
            ("&foo;", "&foo;", 3, 3, 2, 0),
            (" &amp;", " &amp;", 4, 3, 3, 0),
            ("&amp;&amp;", "&amp;&amp;", 5, 5, 3, 0),
            ("&aNBSP;", "&a\u{00A0};", 0, 0, 2, 0),
            ("x0&x;", "x\0&x;", 4, 3, 3, 0),
            ("U+2600", "\u{2600}", 2, 1, 0, 0),
            // Delta-7 Finding 1 (M1): lone U+413C gives raw `<A` (LE, 1 tick) / `A<` (BE, 2 ticks)
            // with namespace limit 32 vs 0 on the other seven — belongs to F5's class, not the
            // two-view no-markup exception.
            ("U+413C", "\u{413C}", 1, 2, 0, 32),
        ] {
            for bom_count in 0..=2 {
                for (enc, raw) in encode_variants(sample, bom_count) {
                    let (expected_ticks, expected_ns) = match (bom_count, enc) {
                        (0, "utf16le") => (le0_ticks, le_be_ns),
                        (0, "utf16be") => (be0_ticks, le_be_ns),
                        _ => (other_ticks, 0),
                    };
                    assert_eq!(measure_raw(&raw), (expected_ticks, expected_ns, false), "F5 {label} ({enc}, bom={bom_count})");
                    if bom_count == 0 && enc != "utf8" {
                        assert_eq!(measure_raw(&raw), measure_raw(&[UTF8_BOM, &raw].concat()), "F5 {label} raw fallback ({enc})");
                    }
                }
            }
        }

        // Budget transition at 999,999 vs 1,000,000 repetitions of `&x;` against limits.events = 2,000,000:
        // unmarked LE/BE spend 1,999,999 (unexhausted) vs 2,000,000 (exhausted), while the other 7
        // spend 1,000,000 vs 1,000,001 (both unexhausted).
        for (count, le_be_expected, other_expected) in [
            (999_999usize, (1_999_999usize, 0usize, false), (1_000_000usize, 0usize, false)),
            (1_000_000, (2_000_000, 0, true), (1_000_001, 0, false)),
        ] {
            let s = "&x;".repeat(count);
            for bom_count in 0..=2 {
                for (enc, raw) in encode_variants(&s, bom_count) {
                    let expected = if bom_count == 0 && enc != "utf8" { le_be_expected } else { other_expected };
                    assert_eq!(measure_raw(&raw), expected, "F5 {count}x&x; ({enc}, bom={bom_count})");
                }
            }
        }
    }

    #[test]
    fn core_properties_role_classification_vs_extension_decoding() {
        // Delta-8 Finding 7: distinguish loader extension decoding (`text_entry`, which already
        // decodes readable `.xml`/`.rels` entries) from XML classification (`classified_xml_parts`).
        // With an `application/octet-stream` override and only a part-level core-properties
        // relationship, `docProps/core.xml` is decoded=true, classified=false, while
        // `docProps/core.bin` is decoded=false, classified=false. A package-level internal
        // core-properties relationship makes both true for both names.
        use std::io::{Cursor, Write as _};
        use zip::CompressionMethod;
        use zip::write::SimpleFileOptions;

        const REL_CORE: &str = "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties";
        const REL_DOC: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument";
        let build_pkg = |target: &str, package_level: bool| -> Package {
            let ct = format!(
                concat!(
                    r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#,
                    r#"<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">"#,
                    r#"<Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>"#,
                    r#"<Default Extension="xml" ContentType="application/xml"/>"#,
                    r#"<Override PartName="/word/document.xml" ContentType="application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"/>"#,
                    r#"<Override PartName="/{target}" ContentType="application/octet-stream"/>"#,
                    r#"</Types>"#,
                ),
                target = target,
            );
            let pkg_rels = if package_level {
                format!(
                    r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL_DOC}" Target="word/document.xml"/><Relationship Id="rId2" Type="{REL_CORE}" Target="{target}"/></Relationships>"#
                )
            } else {
                format!(
                    r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{REL_DOC}" Target="word/document.xml"/></Relationships>"#
                )
            };
            let doc_rels = if package_level {
                r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"/>"#.to_string()
            } else {
                format!(
                    r#"<?xml version="1.0"?><Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rCore" Type="{REL_CORE}" Target="/{target}"/></Relationships>"#
                )
            };
            let doc_xml = r#"<?xml version="1.0"?><w:document xmlns:w="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><w:body><w:p/></w:body></w:document>"#;
            let core_body = r#"<cp:coreProperties xmlns:cp="http://schemas.openxmlformats.org/package/2006/metadata/core-properties"/>"#;

            let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
            for (name, data) in [
                ("[Content_Types].xml", ct.as_bytes()),
                ("_rels/.rels", pkg_rels.as_bytes()),
                ("word/document.xml", doc_xml.as_bytes()),
                ("word/_rels/document.xml.rels", doc_rels.as_bytes()),
                (target, core_body.as_bytes()),
            ] {
                w.start_file(name, opts).expect("start file");
                w.write_all(data).expect("write file");
            }
            let bytes = w.finish().expect("finish zip").into_inner();
            let mut acc = Acc::with_limits(crate::Limits::default());
            load(&bytes, &mut acc).unwrap().expect("package loads")
        };

        for (target, part_level_decoded) in [("docProps/core.xml", true), ("docProps/core.bin", false)] {
            let part_pkg = build_pkg(target, false);
            let entry = part_pkg.entries.iter().find(|e| e.name == target).expect("target present");
            assert_eq!(entry.decoded.is_some(), part_level_decoded, "part-level decoded for {target}");
            assert!(!is_xml_part(&part_pkg, target), "part-level classified for {target}");

            let root_pkg = build_pkg(target, true);
            let entry = root_pkg.entries.iter().find(|e| e.name == target).expect("target present");
            assert!(entry.decoded.is_some(), "package-level decoded for {target}");
            assert!(is_xml_part(&root_pkg, target), "package-level classified for {target}");
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) struct ReplayScratchEvent {
        pub(crate) before_ptr: usize,
        pub(crate) before_cap: usize,
        pub(crate) after_ptr: usize,
        pub(crate) after_cap: usize,
    }

    std::thread_local! {
        static REPLAY_SCRATCH_TRACE: std::cell::RefCell<Option<Vec<ReplayScratchEvent>>> =
            const { std::cell::RefCell::new(None) };
    }

    pub(super) fn record_replay_scratch(before: (usize, usize), after: (usize, usize)) {
        REPLAY_SCRATCH_TRACE.with(|slot| {
            if let Some(events) = slot.borrow_mut().as_mut() {
                events.push(ReplayScratchEvent { before_ptr: before.0, before_cap: before.1, after_ptr: after.0, after_cap: after.1 });
            }
        });
    }

    pub(crate) fn trace_replay_scratch<R>(f: impl FnOnce() -> R) -> (R, Vec<ReplayScratchEvent>) {
        struct Reset;
        impl Drop for Reset {
            fn drop(&mut self) {
                REPLAY_SCRATCH_TRACE.with(|slot| {
                    *slot.borrow_mut() = None;
                });
            }
        }
        REPLAY_SCRATCH_TRACE.with(|slot| {
            *slot.borrow_mut() = Some(Vec::new());
        });
        let _guard = Reset;
        let out = f();
        let events = REPLAY_SCRATCH_TRACE.with(|slot| slot.borrow_mut().take().unwrap_or_default());
        (out, events)
    }

    #[derive(Clone, Copy)]
    enum ReadStep {
        Full,
        Exact(usize),
        Leave(usize),
        Interrupted,
        Error,
        Eof,
    }

    struct ScriptedReader {
        steps: Vec<ReadStep>,
        pos: usize,
        offered: Vec<usize>,
    }

    impl ScriptedReader {
        fn new(steps: Vec<ReadStep>) -> Self {
            Self { steps, pos: 0, offered: Vec::new() }
        }
    }

    impl Read for ScriptedReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.offered.push(buf.len());
            let step = self.steps.get(self.pos).copied().unwrap_or(ReadStep::Eof);
            self.pos += 1;
            match step {
                ReadStep::Full => Ok(buf.len()),
                ReadStep::Exact(n) => Ok(n.min(buf.len())),
                ReadStep::Leave(rem) => Ok(buf.len().saturating_sub(rem).max(1).min(buf.len())),
                ReadStep::Interrupted => Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "interrupted")),
                ReadStep::Error => Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "corrupt")),
                ReadStep::Eof => Ok(0),
            }
        }
    }

    fn assert_replay_matches_std(label: &str, declared_size: u64, read_cap: u64, steps: &[ReadStep]) {
        let start_cap = usize::try_from(declared_size.min(read_cap).min(1 << 20)).unwrap_or(1 << 20);
        let mut std_reader = ScriptedReader::new(steps.to_vec());
        let mut std_buf = Vec::with_capacity(start_cap);
        let std_res = match (&mut std_reader).take(read_cap.saturating_add(1)).read_to_end(&mut std_buf) {
            Ok(_) => Ok(std_buf.len() as u64),
            Err(_) => Err(std_buf.len() as u64),
        };

        let mut replay_reader = ScriptedReader::new(steps.to_vec());
        let mut replay_scratch = Vec::new();
        let replay_res = stream_discard_with_read_to_end_bounds(&mut replay_reader, declared_size, read_cap, &mut replay_scratch);

        assert!(replay_scratch.capacity() <= MAX_REPLAY_SCRATCH_BYTES, "{label}: replay_scratch exceeded cap: {}", replay_scratch.capacity());
        if std_reader.offered.iter().all(|&n| n <= MAX_REPLAY_SCRATCH_BYTES) {
            assert_eq!(
                replay_reader.offered, std_reader.offered,
                "{label} (declared={declared_size}, read_cap={read_cap}): offered buffer lengths diverged"
            );
            assert_eq!(replay_res, std_res, "{label} (declared={declared_size}, read_cap={read_cap}): returned byte count diverged");
        }
    }

    fn deterministic_script(seed: &mut u64, len: usize, end_with_err: bool) -> Vec<ReadStep> {
        let mut next = || {
            let mut x = *seed;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *seed = x;
            x
        };
        let mut steps = Vec::with_capacity(len + 1);
        for _ in 0..len {
            let step = match next() % 11 {
                0 | 1 => ReadStep::Full,
                2 => ReadStep::Leave(1),
                3 => ReadStep::Leave(17),
                4 => ReadStep::Leave(31),
                5 => ReadStep::Leave(32),
                6 => ReadStep::Leave(33),
                7 => ReadStep::Leave(4096),
                8 => ReadStep::Exact(1 + (next() as usize % 64)),
                9 => ReadStep::Exact(1 + (next() as usize % 9000)),
                _ => ReadStep::Interrupted,
            };
            steps.push(step);
        }
        steps.push(if end_with_err { ReadStep::Error } else { ReadStep::Eof });
        steps
    }

    /// Direct equivalence between `stream_discard_with_read_to_end_bounds` and
    /// `(&mut reader).take(limit).read_to_end(&mut Vec::with_capacity(start_cap))`.
    #[test]
    fn virtual_vec_replay_matches_std_read_to_end_exactly() {
        let start_caps: &[u64] = &[0, 1, 7, 8, 16, 31, 32, 33, 100, 4097, 8192, 65_536, 500_000, 1 << 20];
        let scripted_cases: &[(&str, &[ReadStep])] = &[
            ("immediate-eof", &[ReadStep::Eof]),
            ("immediate-err", &[ReadStep::Error]),
            ("interrupted-then-err", &[ReadStep::Interrupted, ReadStep::Interrupted, ReadStep::Error]),
            ("interrupted-then-eof", &[ReadStep::Interrupted, ReadStep::Eof]),
            ("full-ramp-to-err", &[ReadStep::Full, ReadStep::Full, ReadStep::Full, ReadStep::Full, ReadStep::Full, ReadStep::Full, ReadStep::Error]),
            ("full-ramp-to-eof", &[ReadStep::Full, ReadStep::Full, ReadStep::Full, ReadStep::Full, ReadStep::Full, ReadStep::Eof]),
            (
                "short-leave-lt32-and-ge32",
                &[
                    ReadStep::Interrupted,
                    ReadStep::Leave(31),
                    ReadStep::Leave(32),
                    ReadStep::Leave(33),
                    ReadStep::Leave(1),
                    ReadStep::Exact(7),
                    ReadStep::Interrupted,
                    ReadStep::Full,
                    ReadStep::Leave(100),
                    ReadStep::Exact(31),
                    ReadStep::Error,
                ],
            ),
            (
                "probe-loop-tiny-reads",
                &[
                    ReadStep::Exact(1),
                    ReadStep::Interrupted,
                    ReadStep::Exact(5),
                    ReadStep::Exact(10),
                    ReadStep::Exact(15),
                    ReadStep::Exact(32),
                    ReadStep::Leave(31),
                    ReadStep::Full,
                    ReadStep::Error,
                ],
            ),
        ];

        for &cap in start_caps {
            for &(name, steps) in scripted_cases {
                assert_replay_matches_std(name, cap, 16 * 1024 * 1024, steps);
            }
            // Also verify `declared_size` clamping against `read_cap` and `1 << 20`, plus `Take` cutoffs.
            for &read_cap in &[0u64, 15, 31, 32, 100, 4096, 20_000, 100_000] {
                assert_replay_matches_std("take-cutoff-full", cap, read_cap, &[ReadStep::Full; 24]);
                assert_replay_matches_std(
                    "take-cutoff-short",
                    cap,
                    read_cap,
                    &[
                        ReadStep::Exact(7),
                        ReadStep::Leave(31),
                        ReadStep::Leave(32),
                        ReadStep::Interrupted,
                        ReadStep::Full,
                        ReadStep::Full,
                        ReadStep::Error,
                    ],
                );
            }
        }
        // `declared_size` larger than 1 MiB must clamp `start_cap` to `1 << 20`.
        assert_replay_matches_std(
            "declared-above-1mib",
            50 * 1024 * 1024,
            16 * 1024 * 1024,
            &[ReadStep::Full, ReadStep::Leave(32), ReadStep::Leave(31), ReadStep::Full, ReadStep::Error],
        );

        // Deterministic randomized sweep across every `start_cap`.
        let mut seed = 0x8122_C0DE_u64;
        for &cap in start_caps {
            for trial in 0..64 {
                let steps = deterministic_script(&mut seed, 4 + (trial % 16), trial % 2 == 0);
                let read_cap = if trial % 5 == 0 { 1024 + (trial as u64) * 3000 } else { 16 * 1024 * 1024 };
                assert_replay_matches_std("randomized", cap, read_cap, &steps);
            }
        }
        // Explicitly pin `cap == start_cap` transitions across `cap - len` = 33 -> 32 -> 31.
        for &cap in &[32u64, 33, 64] {
            assert_replay_matches_std(
                "start-cap-probe-boundary",
                cap,
                16 * 1024 * 1024,
                &[ReadStep::Leave(33), ReadStep::Leave(32), ReadStep::Exact(1), ReadStep::Exact(1), ReadStep::Full, ReadStep::Error],
            );
        }

        // Verify physical scratch clamp at `MAX_REPLAY_SCRATCH_BYTES` when `max_read_size` grows past 9 MiB.
        let mut big_reader = ScriptedReader::new([ReadStep::Full; 18].into_iter().chain(std::iter::once(ReadStep::Error)).collect());
        let mut big_scratch = Vec::new();
        let big_res = stream_discard_with_read_to_end_bounds(&mut big_reader, 1 << 20, 64 * 1024 * 1024, &mut big_scratch);
        assert!(big_res.is_err());
        assert_eq!(big_scratch.len(), MAX_REPLAY_SCRATCH_BYTES);
        assert_eq!(big_scratch.capacity(), MAX_REPLAY_SCRATCH_BYTES);
        assert!(big_reader.offered.iter().all(|&n| n <= MAX_REPLAY_SCRATCH_BYTES));
        assert!(big_reader.offered.contains(&MAX_REPLAY_SCRATCH_BYTES));
    }

    /// #10776 fix1: a zero-entry directory never dereferences its declared offset, while a
    /// non-empty one keeps the offset bound.
    #[test]
    fn zero_entry_directory_ignores_out_of_range_offset_but_count_keeps_the_bound() {
        let bytes = [0u8; 64];
        let selection = |count| EocdSelection {
            directory: Some(DirectoryView { start: 4096, count, zip64: false, footer_consistent: true }),
            exact_end: true,
            disputed: false,
        };

        let mut reader = ArchiveReader::Bytes(Cursor::new(&bytes[..]));
        let dir = central_directory(&mut reader, 1024, &selection(0)).unwrap().expect("zero-entry directory parses");
        assert_eq!(dir.start, 4096);
        assert_eq!(dir.total, 0);
        assert!(dir.consistent);
        assert!(dir.names.is_empty() && dir.decoded_names.is_empty());

        let mut reader = ArchiveReader::Bytes(Cursor::new(&bytes[..]));
        assert!(central_directory(&mut reader, 1024, &selection(1)).unwrap().is_none(), "count > 0 keeps the offset bound");
    }

    #[test]
    fn positive_count_directory_offset_bound_is_checked_before_any_read() {
        let bytes = [0u8; 64];
        let selection_at = |start, count| EocdSelection {
            directory: Some(DirectoryView { start, count, zip64: false, footer_consistent: true }),
            exact_end: true,
            disputed: false,
        };
        let selection = |count| selection_at(65, count);
        let mut reader = ArchiveReader::Bytes(Cursor::new(&bytes[..]));

        assert!(central_directory(&mut reader, 0, &selection(1)).unwrap().is_none(), "zero budget still enforces the offset bound");
        assert_eq!(reader.stream_position().unwrap(), 0);

        let dir = central_directory(&mut reader, 0, &selection_at(0, 1_000_000)).unwrap().expect("count at the cap parses a prefix");
        assert!(dir.truncated);
        assert!(dir.names.is_empty() && dir.decoded_names.is_empty());
        assert!(central_directory(&mut reader, 0, &selection_at(0, 1_000_001)).unwrap().is_none(), "count above the cap is rejected");
    }

    #[test]
    fn archive_reader_seek_keeps_buffer_across_entries_and_crosses_windows() {
        use std::cell::Cell;
        use std::io::Write;
        use std::rc::Rc;

        struct CountingReader {
            data: Rc<std::cell::RefCell<Vec<u8>>>,
            pos: usize,
            reads: Rc<Cell<usize>>,
        }

        impl Read for CountingReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.reads.set(self.reads.get() + 1);
                let data = self.data.borrow();
                let avail = data.len().saturating_sub(self.pos);
                let n = avail.min(buf.len());
                buf[..n].copy_from_slice(&data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }

        impl Seek for CountingReader {
            fn seek(&mut self, style: SeekFrom) -> std::io::Result<u64> {
                let len = self.data.borrow().len() as u64;
                let target: i128 = match style {
                    SeekFrom::Start(n) => i128::from(n),
                    SeekFrom::End(off) => i128::from(len) + i128::from(off),
                    SeekFrom::Current(off) => i128::from(self.pos as u64) + i128::from(off),
                };
                if target < 0 {
                    return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "negative seek"));
                }
                self.pos = (target as usize).min(len as usize);
                Ok(self.pos as u64)
            }
        }

        let build_zip = |items: &[(String, Vec<u8>)]| {
            let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
            let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
            for (name, bytes) in items {
                w.start_file(name, opts).unwrap();
                w.write_all(bytes).unwrap();
            }
            w.finish().unwrap().into_inner()
        };

        // 1. Small archive fitting inside a single 64 KiB buffer: scanning the central directory
        // and reading every entry must not refill the buffer once per entry or CD record.
        let entry_count = 20usize;
        let small_items: Vec<(String, Vec<u8>)> = (0..entry_count).map(|i| (format!("part_{i:02}.bin"), vec![i as u8; 64])).collect();
        let small_zip = build_zip(&small_items);
        assert!(small_zip.len() < STREAM_BUF_BYTES);
        let reads = Rc::new(Cell::new(0));
        let data = Rc::new(std::cell::RefCell::new(small_zip.clone()));
        let mut file_reader = ArchiveReader::from_source(ArchiveSource::File(BoundedFile::from_custom(
            Box::new(CountingReader { data: Rc::clone(&data), pos: 0, reads: Rc::clone(&reads) }),
            small_zip.len() as u64,
        )));
        let mut bytes_zip = zip::ZipArchive::new(ArchiveReader::Bytes(Cursor::new(&small_zip))).unwrap();
        let mut file_zip = zip::ZipArchive::new(&mut file_reader).unwrap();
        for i in 0..entry_count {
            let (mut expected, mut actual) = (Vec::new(), Vec::new());
            bytes_zip.by_index(i).unwrap().read_to_end(&mut expected).unwrap();
            file_zip.by_index(i).unwrap().read_to_end(&mut actual).unwrap();
            assert_eq!(actual, expected, "entry {i} mismatch");
        }
        drop(file_zip);
        let small_reads = reads.get();
        assert!(
            small_reads * 4 < entry_count,
            "expected buffered seeks to avoid per-entry and per-CD-record refills across {entry_count} entries, got {small_reads} reads"
        );

        // 2. Archive larger than 64 KiB: seeks that cross buffer window boundaries (forward and
        // backward) must agree byte-for-byte with an in-memory reader.
        let large_items: Vec<(String, Vec<u8>)> = vec![
            ("first.bin".to_string(), (0u8..=255).cycle().take(50 * 1024).collect()),
            ("middle.bin".to_string(), (17u8..=255).cycle().take(55 * 1024).collect()),
            ("last.bin".to_string(), (99u8..=255).cycle().take(50 * 1024).collect()),
        ];
        let large_zip = build_zip(&large_items);
        assert!(large_zip.len() > STREAM_BUF_BYTES * 2);
        let large_reads = Rc::new(Cell::new(0));
        let large_data = Rc::new(std::cell::RefCell::new(large_zip.clone()));
        let mut large_file_reader = ArchiveReader::from_source(ArchiveSource::File(BoundedFile::from_custom(
            Box::new(CountingReader { data: Rc::clone(&large_data), pos: 0, reads: Rc::clone(&large_reads) }),
            large_zip.len() as u64,
        )));
        let mut large_bytes_zip = zip::ZipArchive::new(ArchiveReader::Bytes(Cursor::new(&large_zip))).unwrap();
        let mut large_file_zip = zip::ZipArchive::new(&mut large_file_reader).unwrap();
        for i in [2usize, 0, 1, 2, 0] {
            let (mut expected, mut actual) = (Vec::new(), Vec::new());
            large_bytes_zip.by_index(i).unwrap().read_to_end(&mut expected).unwrap();
            large_file_zip.by_index(i).unwrap().read_to_end(&mut actual).unwrap();
            assert_eq!(actual, expected, "large entry {i} mismatch");
        }
        drop(large_file_zip);
        let mut tail_expected = [0u8; 4];
        let mut tail_actual = [0u8; 4];
        let tail_off = (large_zip.len() - 22) as u64;
        assert_eq!(ArchiveReader::Bytes(Cursor::new(&large_zip)).read_exact_at(tail_off, &mut tail_expected).unwrap(), Some(()));
        assert_eq!(large_file_reader.read_exact_at(tail_off, &mut tail_actual).unwrap(), Some(()));
        assert_eq!(tail_actual, tail_expected);
    }

    #[test]
    fn archive_reader_file_read_fills_across_window_and_propagates_refill_errors() {
        struct ShortOrFailingReader {
            data: Vec<u8>,
            pos: usize,
            max_chunk: usize,
            fail_on_call: Option<usize>,
            calls: usize,
        }

        impl Read for ShortOrFailingReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.calls += 1;
                if self.fail_on_call == Some(self.calls) {
                    return Err(std::io::Error::from_raw_os_error(5));
                }
                let avail = self.data.len().saturating_sub(self.pos);
                let n = buf.len().min(avail).min(self.max_chunk);
                buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
                self.pos += n;
                Ok(n)
            }
        }

        impl Seek for ShortOrFailingReader {
            fn seek(&mut self, style: SeekFrom) -> std::io::Result<u64> {
                let len = self.data.len() as u64;
                let target: i128 = match style {
                    SeekFrom::Start(n) => i128::from(n),
                    SeekFrom::End(off) => i128::from(len) + i128::from(off),
                    SeekFrom::Current(off) => i128::from(self.pos as u64) + i128::from(off),
                };
                if target < 0 {
                    return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "negative seek"));
                }
                self.pos = (target as usize).min(self.data.len());
                Ok(self.pos as u64)
            }
        }

        let payload: Vec<u8> = (0u8..=255).cycle().take(STREAM_BUF_BYTES + 4096).collect();

        // 1. Short OS reads + unaligned seek across the 64 KiB BufReader window must still fill
        //    8 KiB requests identically to `Cursor<&[u8]>` right up to bounded EOF.
        let mut cursor_reader = ArchiveReader::Bytes(Cursor::new(&payload));
        let mut file_reader = ArchiveReader::from_source(ArchiveSource::File(BoundedFile::from_custom(
            Box::new(ShortOrFailingReader { data: payload.clone(), pos: 0, max_chunk: 777, fail_on_call: None, calls: 0 }),
            payload.len() as u64,
        )));
        let mut head_c = [0u8; 38];
        let mut head_f = [0u8; 38];
        cursor_reader.read_exact(&mut head_c).unwrap();
        file_reader.read_exact(&mut head_f).unwrap();
        assert_eq!(head_f, head_c);

        loop {
            let mut bc = [0u8; 8192];
            let mut bf = [0u8; 8192];
            let nc = cursor_reader.read(&mut bc).unwrap();
            let nf = file_reader.read(&mut bf).unwrap();
            assert_eq!(nf, nc, "chunk length diverged between File and Bytes");
            assert_eq!(&bf[..nf], &bc[..nc]);
            if nc == 0 {
                break;
            }
        }

        // 2. When a read drains buffered bytes and then hits an OS error refilling the next
        //    window inside the fill-loop, the error must propagate immediately and be recorded.
        let bounded = BoundedFile::from_custom(
            Box::new(ShortOrFailingReader { data: payload.clone(), pos: 0, max_chunk: STREAM_BUF_BYTES, fail_on_call: Some(2), calls: 0 }),
            payload.len() as u64,
        );
        let io_slot = bounded.io_error_slot();
        let mut failing_reader = ArchiveReader::from_source(ArchiveSource::File(bounded));
        let mut skip = vec![0u8; STREAM_BUF_BYTES - 100];
        failing_reader.read_exact(&mut skip).unwrap();
        let mut straddle = [0u8; 256];
        let err = failing_reader.read(&mut straddle).expect_err("refill EIO must propagate instead of returning partial buffered bytes");
        assert_eq!(err.raw_os_error(), Some(5));
        assert_eq!(io_slot.check().unwrap_err().raw_os_error(), Some(5));
    }
}
