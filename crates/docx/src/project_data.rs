//! File-boundary transport for opaque project data, shared in memory between content snapshots.
use crate::DocxError;
use wordcraft_doc::{CustomProp, Document};

const PROPERTY: &str = "Craft.ProjectData";
const LIMIT: usize = 32 * 1024 * 1024;

pub(crate) fn read(doc: &mut Document) -> Result<(), DocxError> {
    if doc.custom_props.iter().filter(|p| p.name.eq_ignore_ascii_case(PROPERTY)).count() > 1 {
        return Err(DocxError::Xml("duplicate project data properties".into()));
    }
    if let Some(text) = doc.custom_prop(PROPERTY) {
        if text.len() > LIMIT {
            return Err(DocxError::Xml("project data exceeds the size limit".into()));
        }
        doc.extensions = serde_json::from_str(text).map_err(|e| DocxError::Xml(format!("project data: {e}")))?;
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
        let value = serde_json::to_string(&doc.extensions).map_err(|e| DocxError::Xml(e.to_string()))?;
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
    fn native_extensions_round_trip_and_deleted_data_is_not_restored_by_passthrough() {
        let mut doc = Document::default();
        let value = Arc::new(serde_json::json!({"draft":"<draft> & Unicode λ"}));
        doc.extensions.insert("example.project-data".into(), value.clone());
        let mut reopened = crate::read(&crate::write(&doc).unwrap()).unwrap();
        assert_eq!(reopened.extensions.get("example.project-data"), Some(&value));
        reopened.extensions.clear();
        let cleaned = crate::read(&crate::write(&reopened).unwrap()).unwrap();
        assert!(cleaned.extensions.is_empty());
        assert!(cleaned.custom_prop(PROPERTY).is_none());
    }
}
