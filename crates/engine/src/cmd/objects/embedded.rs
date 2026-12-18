//! The file an embedded object holds (#8823): a workbook, document or other file a Word document
//! carries inside it, shown as its preview picture. WordCraft keeps the file untouched in
//! [`wordcraft_doc::Document::passthrough`]; these commands hand a copy of it to the user.

use std::sync::Arc;

use super::{CmdError, CmdResult, InlineObject, Session, Value, json, p, selected};

/// The relationship an embedded object's own file is reached by: the file as it was (a workbook,
/// a document), not wrapped in OLE storage.
const PACKAGE: &str = "/relationships/package";
/// The relationship of an object kept in OLE storage (`oleObject1.bin`), or of a linked one.
const OLE_OBJECT: &str = "/relationships/oleObject";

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
    let ole = object.refs.iter().filter(|r| r.kind.ends_with(OLE_OBJECT));
    match ole.map(|r| r.external).reduce(|a, b| a || b) {
        Some(true) => Err("this object is linked to a file outside the document, not stored in it"),
        Some(false) => Err("this object is stored in an older format whose file can't be saved yet"),
        None => Err("this picture holds no embedded file"),
    }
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
