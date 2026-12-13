//! Files attached to a message: pictures and PDFs go to the model as they are; Word, OpenDocument
//! and RTF documents are read with WordCraft's own importer and go as their text; other text files
//! go as text.

use std::path::Path;

use serde_json::{Value as Json, json};

/// Largest picture the model takes.
const MAX_IMAGE: usize = 5 * 1024 * 1024;
/// Largest PDF.
const MAX_PDF: usize = 20 * 1024 * 1024;
/// Largest file read for its text or as a document.
const MAX_FILE: usize = 30 * 1024 * 1024;
/// Most characters of text one attachment adds to the message.
const MAX_TEXT: usize = 200_000;

/// What the file is, as the model gets it.
#[derive(Clone, Debug, PartialEq)]
enum Kind {
    Image { media_type: &'static str, data: String },
    Pdf { data: String },
    Text(String),
}

/// One file attached to the next message.
#[derive(Clone, Debug, PartialEq)]
pub struct Attachment {
    pub name: String,
    kind: Kind,
}

impl Attachment {
    /// The content block that carries the file in a user message.
    pub fn block(&self) -> Json {
        match &self.kind {
            Kind::Image { media_type, data } => json!({"type": "image", "source": {"type": "base64", "media_type": media_type, "data": data}}),
            Kind::Pdf { data } => {
                json!({"type": "document", "source": {"type": "base64", "media_type": "application/pdf", "data": data}, "title": self.name})
            }
            Kind::Text(text) => json!({"type": "text", "text": format!("<attachment name=\"{}\">\n{text}\n</attachment>", self.name)}),
        }
    }
}

/// "Couldn't read {name}", with why.
fn couldnt_read(name: &str, error: &str) -> String {
    crate::i18n::fmt(tl!("Couldn't read {name}: {error}"), &[("name", name), ("error", error)])
}

/// Reads a file to attach, or says why it can't be attached.
pub fn load(path: &Path) -> Result<Attachment, String> {
    let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
    let bytes = read_regular(path, &name)?;
    from_bytes(&name, &bytes)
}

/// The bytes of the regular file at `path`, at most [`MAX_FILE`] of them. Anything else (a named
/// pipe would block the window until something writes to it, a device may never end) is refused,
/// and the read stops past the limit even for a file that grows after the check.
fn read_regular(path: &Path, name: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let couldnt = |e: std::io::Error| couldnt_read(name, &e.to_string());
    let too_large = |size: u64| {
        let mb = |n: u64| (n / (1024 * 1024)).to_string();
        crate::i18n::fmt(
            tl!("{name} is too large to attach ({size} MB; the limit is {limit} MB)."),
            &[("name", name), ("size", &mb(size)), ("limit", &mb(MAX_FILE as u64))],
        )
    };
    let not_a_file = || crate::i18n::fmt(tl!("{name} can't be attached: it isn't a file."), &[("name", name)]);
    let meta = std::fs::metadata(path).map_err(couldnt)?;
    if !meta.is_file() {
        return Err(not_a_file());
    }
    if meta.len() > MAX_FILE as u64 {
        return Err(too_large(meta.len()));
    }
    let file = std::fs::File::open(path).map_err(couldnt)?;
    // What was opened, not only what the path named a moment before.
    if !file.metadata().map_err(couldnt)?.is_file() {
        return Err(not_a_file());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE as u64 + 1).read_to_end(&mut bytes).map_err(couldnt)?;
    if bytes.len() > MAX_FILE {
        return Err(too_large(bytes.len() as u64));
    }
    Ok(bytes)
}

/// [`load`], from the file's name and bytes.
pub fn from_bytes(name: &str, bytes: &[u8]) -> Result<Attachment, String> {
    let ext = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default();
    let too_large = |what: &str, limit: usize| crate::i18n::fmt(what, &[("name", name), ("limit", &(limit / (1024 * 1024)).to_string())]);
    let kind = match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "webp" => {
            if bytes.len() > MAX_IMAGE {
                return Err(too_large(tl!("{name} is too large: pictures can be up to {limit} MB."), MAX_IMAGE));
            }
            let media_type = match ext.as_str() {
                "png" => "image/png",
                "gif" => "image/gif",
                "webp" => "image/webp",
                _ => "image/jpeg",
            };
            Kind::Image { media_type, data: base64(bytes) }
        }
        "pdf" => {
            if bytes.len() > MAX_PDF {
                return Err(too_large(tl!("{name} is too large: PDFs can be up to {limit} MB."), MAX_PDF));
            }
            Kind::Pdf { data: base64(bytes) }
        }
        "docx" | "docm" | "dotx" | "dotm" | "doc" | "odt" | "rtf" => Kind::Text(document_text(name, bytes)?),
        _ => match std::str::from_utf8(bytes) {
            Ok(text) => Kind::Text(cut(text.to_string())),
            Err(_) => {
                return Err(crate::i18n::fmt(tl!("{name} can't be attached: attach pictures, PDFs, documents or text files."), &[("name", name)]));
            }
        },
    };
    Ok(Attachment { name: name.to_string(), kind })
}

/// The text of a document's body, paragraphs on their own lines and table cells tab-separated.
fn document_text(name: &str, bytes: &[u8]) -> Result<String, String> {
    let doc = wordcraft_engine::io::open_bytes(name, bytes).map_err(|e| couldnt_read(name, &e))?;
    Ok(cut(doc.plain_text(wordcraft_doc::StoryRef::Body)))
}

/// Text cut to [`MAX_TEXT`], with a note when it was cut.
fn cut(mut text: String) -> String {
    if text.len() > MAX_TEXT {
        let mut end = MAX_TEXT;
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
        text.push_str("\n[… the rest of the file was left out: it is too long]");
    }
    text
}

fn base64(bytes: &[u8]) -> String {
    wordcraft_engine::cmd::insert::base64_encode(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pictures and PDFs go as their own blocks, text files as text, and a binary file of no known
    /// kind is refused.
    #[test]
    fn files_become_the_right_blocks() {
        let png = from_bytes("chart.PNG", &[1, 2, 3]).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(png.block()["source"]["media_type"], "image/png");
        let pdf = from_bytes("report.pdf", b"%PDF-1.4").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(pdf.block()["type"], "document");
        let csv = from_bytes("data.csv", b"a,b\n1,2\n").unwrap_or_else(|e| panic!("{e}"));
        assert!(csv.block()["text"].as_str().unwrap_or("").contains("a,b\n1,2"));
        assert!(from_bytes("tool.exe", &[0xff, 0xfe, 0x00, 0x9f]).is_err());
    }

    /// Only files are attached: a folder (like a pipe or a device) is refused before it is read.
    #[test]
    fn only_regular_files_are_read() {
        assert!(load(&std::env::temp_dir()).is_err());
    }

    /// A Word document goes as its text, not its zipped bytes.
    #[test]
    fn a_document_is_read_as_its_text() {
        let doc = wordcraft_doc::Document::from_text("Quarterly report");
        let bytes = wordcraft_engine::io::save_bytes("report.docx", &doc).unwrap_or_else(|e| panic!("{e}"));
        let att = from_bytes("report.docx", &bytes).unwrap_or_else(|e| panic!("{e}"));
        assert!(att.block()["text"].as_str().unwrap_or("").contains("Quarterly report"), "{:?}", att.block());
    }
}
