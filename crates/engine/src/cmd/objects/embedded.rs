//! The file an embedded object holds (#8823): a workbook, document or other file a Word document
//! carries inside it, shown as its preview picture. WordCraft keeps the file untouched in
//! [`wordcraft_doc::Document::passthrough`]; these commands hand a copy of it to the user.

use std::sync::Arc;

// Reads bytes in memory, never a file on disk.
use craft_cfb::CompoundFile as OleStorage;

use super::{CmdError, CmdResult, InlineObject, Session, Value, json, p, selected};

/// The relationship an embedded object's own file is reached by: the file as it was (a workbook,
/// a document), not wrapped in OLE storage.
const PACKAGE: &str = "/relationships/package";
/// The relationship of an object kept in OLE storage (`oleObject1.bin`, or an older Office file), or
/// of a linked one.
const OLE_OBJECT: &str = "/relationships/oleObject";

/// The main stream of each older Office file, and the file's extension: [MS-DOC] §2.1.1, [MS-XLS]
/// §2.1.7.20 and [MS-PPT] §2.1.2.
const OLDER_OFFICE: [(&str, &str); 3] = [("WordDocument", "doc"), ("Workbook", "xls"), ("PowerPoint Document", "ppt")];

/// The file an embedded object holds: its part name in the package, the name to save it under
/// and its bytes.
#[derive(Debug)]
pub struct EmbeddedFile {
    pub part: String,
    pub name: String,
    pub bytes: Arc<Vec<u8>>,
}

/// The selected object's embedded file, or why there is none to save.
pub fn embedded_file(s: &Session) -> Result<EmbeddedFile, &'static str> {
    let Some((_, InlineObject::Image { ole: Some(object), .. })) = selected(s) else {
        return Err("select an embedded object first");
    };
    if object.is_odf_object() {
        return Err("files embedded in OpenDocument files can't be saved yet");
    }
    let package = object.refs.iter().filter(|r| !r.external && r.kind.ends_with(PACKAGE)).find_map(|r| {
        let part = r.target.trim_start_matches('/');
        s.doc.passthrough.get(part).map(|bytes| (part, bytes))
    });
    if let Some((part, bytes)) = package {
        let name = part.rsplit('/').next().unwrap_or(part).to_string();
        return Ok(EmbeddedFile { part: part.to_string(), name, bytes: Arc::clone(bytes) });
    }
    let ole = || object.refs.iter().filter(|r| r.kind.ends_with(OLE_OBJECT));
    match ole().map(|r| r.external).reduce(|a, b| a || b) {
        Some(true) => Err("this object is linked to a file outside the document, not stored in it"),
        Some(false) => ole()
            .find_map(|r| older_office_file(s, r.target.trim_start_matches('/')))
            .ok_or("this object is stored in an older format whose file can't be saved yet"),
        None => Err("this picture holds no embedded file"),
    }
}

/// The older Office file kept in `part` (#11902). Its OLE storage is the file itself, so the part is
/// saved as it is, under its own name with the extension the file needs to open.
fn older_office_file(s: &Session, part: &str) -> Option<EmbeddedFile> {
    let bytes = s.doc.passthrough.get(part)?;
    let extension = older_office_extension(bytes)?;
    let name = part.rsplit('/').next().unwrap_or(part);
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    Some(EmbeddedFile { part: part.to_string(), name: format!("{stem}.{extension}"), bytes: Arc::clone(bytes) })
}

/// The extension of the older Office file `storage` looks like, or `None`. This goes by the name of
/// its main stream; it doesn't check that the file is sound. Storage that can't be read is refused,
/// but a file with damaged contents is still saved as stored, so the user can try to repair it, and
/// another program's storage with a stream of the same name would be saved too. That is safe only
/// because these files are never opened from here, just saved.
fn older_office_extension(storage: &[u8]) -> Option<&'static str> {
    let file = OleStorage::open(storage).ok()?;
    let (stream, extension) = OLDER_OFFICE.into_iter().find(|(stream, _)| file.has_stream(stream))?;
    // A Microsoft Graph chart's stream is called `Workbook` too ([MS-OGRAPH] §2.1.7.3). Its first
    // record, BOF, has version 0x0680 (§2.4.13) where a workbook's has 0x0600 ([MS-XLS] §2.4.21).
    let mut start = Vec::new();
    let read = file.find(stream).and_then(|id| file.copy_stream_range(id, 0, 6, &mut start));
    let is_graph = read.is_ok() && matches!(start[..], [0x09, 0x08, _, _, 0x80, 0x06]);
    (!is_graph).then_some(extension)
}

/// Enabled when the selected object holds a file that can be saved.
pub(super) fn has_embedded_file(s: &Session) -> Option<&'static str> {
    embedded_file(s).err()
}

/// Object › Save Embedded File As: writes the selected object's file to `path`. Without a path the
/// app asks where to save it, as File › Export does; the request names the file's part, so a
/// request handled later (in a window drawn after this one) saves this file or none. A path that
/// is an open document's file, in any window and however it is spelled, is refused: the file
/// would replace a document the user is still editing.
pub(super) fn save_embedded(s: &mut Session, v: &Value) -> CmdResult {
    let file = embedded_file(s).map_err(|why| CmdError::Disabled(why.into()))?;
    let Some(path) = p::str(v, "path") else {
        s.push_ui_request(json!({"open": "saveEmbedded", "name": file.name, "part": file.part}));
        return Ok(json!({"saved": false, "name": file.name}));
    };
    crate::io::write_file_beside_open(path, &file.bytes, &s.open_paths()).map_err(CmdError::Failed)?;
    Ok(json!({"saved": true, "path": path, "name": file.name, "part": file.part, "bytes": file.bytes.len()}))
}

#[cfg(test)]
mod tests;
