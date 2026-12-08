//! File-boundary transport for opaque project data, shared in memory between content snapshots.
use crate::DocxError;
use wordcraft_doc::{CustomProp, Document};

const PROPERTY: &str = "Craft.ProjectData";
const LIMIT: usize = 32 * 1024 * 1024;

pub(crate) fn read(doc: &mut Document) -> Result<(), DocxError> {
    if doc.custom_props.iter().filter(|p| p.name.eq_ignore_ascii_case(PROPERTY)).count() > 1 {
        log::warn!("Duplicate project data properties were kept as custom properties.");
        return Ok(());
    }
    if let Some(text) = doc.custom_prop(PROPERTY) {
        if text.len() > LIMIT {
            log::warn!("Oversized project data was kept as a custom property.");
            return Ok(());
        }
        match serde_json::from_str(text) {
            Ok(extensions) => doc.extensions = extensions,
            Err(error) => {
                log::warn!("Invalid project data was kept as a custom property (JSON line {}, column {}).", error.line(), error.column());
                return Ok(());
            }
        }
        doc.remove_custom_prop(PROPERTY);
    }
    Ok(())
}

pub(crate) fn properties(doc: &Document) -> Result<Vec<CustomProp>, DocxError> {
    let mut props = doc.custom_props.clone();
    if !doc.extensions.is_empty() {
        if props.iter().filter(|p| !p.name.is_empty()).count() >= 10_000 {
            return Err(DocxError::Xml("project data would exceed the DOCX reader's custom-property limit".into()));
        }
        if props.iter().any(|p| p.name.eq_ignore_ascii_case(PROPERTY)) {
            return Err(DocxError::Xml("project data property is already in use".into()));
        }
        let value = serde_json::to_string(&doc.extensions)
            .map_err(|e| DocxError::Xml(e.to_string()))?
            .replace('\u{fffe}', "\\ufffe")
            .replace('\u{ffff}', "\\uffff");
        if value.len() > LIMIT {
            return Err(DocxError::Xml("project data exceeds the size limit".into()));
        }
        props.push(CustomProp { name: PROPERTY.into(), kind: "lpwstr".into(), value, ..Default::default() });
    }
    Ok(props)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn malformed_optional_metadata_does_not_block_the_document() {
        let mut doc = Document::default();
        doc.custom_props.push(CustomProp { name: PROPERTY.into(), kind: "lpwstr".into(), value: "not JSON".into(), ..Default::default() });
        let reopened = crate::read(&crate::write(&doc).unwrap()).unwrap();
        assert!(reopened.extensions.is_empty());
        assert_eq!(reopened.custom_prop(PROPERTY), Some("not JSON"));
        doc.custom_props.push(CustomProp { name: PROPERTY.into(), kind: "lpwstr".into(), value: "{}".into(), ..Default::default() });
        read(&mut doc).unwrap();
        assert_eq!(doc.custom_props.len(), 2);
    }

    #[test]
    fn native_extensions_round_trip_and_deleted_data_is_not_restored_by_passthrough() {
        let mut doc = Document::default();
        let value = Arc::new(serde_json::json!({"draft":"<draft> & Unicode λ\u{fffe}\u{ffff}"}));
        doc.extensions.insert("example.project-data".into(), value.clone());
        let mut reopened = crate::read(&crate::write(&doc).unwrap()).unwrap();
        assert_eq!(reopened.extensions.get("example.project-data"), Some(&value));
        reopened.extensions.clear();
        let cleaned = crate::read(&crate::write(&reopened).unwrap()).unwrap();
        assert!(cleaned.extensions.is_empty());
        assert!(cleaned.custom_prop(PROPERTY).is_none());
    }
}
