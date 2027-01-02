use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD_PAD_INDIFFERENT, URL_SAFE_PAD_INDIFFERENT};
use serde_json::Value;

const MAX_ENCODED_DOC: usize = 1 << 20;

/// A host bridge supplies its own file. Only a same-origin frame can request an inline DOCX.
pub(super) fn initial_document(hosted: bool, same_origin_frame: bool, encoded: Option<&str>) -> Result<Option<Vec<u8>>, &'static str> {
    let Some(encoded) = encoded.filter(|_| !hosted) else {
        return Ok(None);
    };
    if !same_origin_frame {
        return Err("Opening a document from the address requires a same-origin frame.");
    }
    if encoded.len() > MAX_ENCODED_DOC {
        return Err("The document in the address is too large.");
    }
    if encoded.is_empty() {
        return Err("The document in the address is empty.");
    }
    URL_SAFE_PAD_INDIFFERENT
        .decode(encoded)
        .or_else(|_| STANDARD_PAD_INDIFFERENT.decode(encoded))
        .map(Some)
        .map_err(|_| "The document in the address is not valid base64.")
}

pub(super) fn control_params(method: &str, mut params: Value) -> Value {
    // The page helper asks for inline data. A screenshot without a path already returns it.
    if method == "ui.screenshot"
        && let Some(fields) = params.as_object_mut()
        && !fields.contains_key("path")
        && fields.get("data") == Some(&Value::Bool(true))
    {
        fields.remove("data");
    }
    params
}

#[cfg(test)]
mod tests {
    use craft::automation::screenshot::ScreenshotParams;
    use serde_json::json;

    use super::{MAX_ENCODED_DOC, control_params, initial_document};
    use base64::Engine as _;
    use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
    use wordcraft_doc::{Document, StoryRef};
    use wordcraft_engine::io::{open_bytes, save_bytes};

    #[test]
    fn inline_document_opens_with_either_base64_alphabet() -> Result<(), String> {
        let doc = Document::from_text("An embedded document");
        let bytes = save_bytes("Document.docx", &doc)?;
        for encoded in [STANDARD.encode(&bytes), URL_SAFE_NO_PAD.encode(&bytes)] {
            let decoded = initial_document(false, true, Some(&encoded))?.ok_or("missing document")?;
            let opened = open_bytes("Document.docx", &decoded)?;
            assert_eq!(opened.plain_text(StoryRef::Body), doc.plain_text(StoryRef::Body));
        }
        Ok(())
    }

    #[test]
    fn host_owns_startup_and_invalid_inline_documents_are_refused() {
        assert_eq!(initial_document(true, true, Some("bad!")), Ok(None));
        assert_eq!(initial_document(false, false, None), Ok(None));
        assert!(initial_document(false, false, Some("YQ==")).is_err());
        for invalid in ["", "bad!", &"A".repeat(MAX_ENCODED_DOC + 4)] {
            assert!(initial_document(false, true, Some(invalid)).is_err());
        }
    }

    #[test]
    fn page_helper_requests_the_same_capture_as_a_direct_request() {
        for (helper, direct) in
            [(json!({"data": true}), json!({})), (json!({"data": true, "region": [10, 20, 100, 200]}), json!({"region": [10, 20, 100, 200]}))]
        {
            let params = control_params("ui.screenshot", helper);
            assert_eq!(params, direct);
            assert!(ScreenshotParams::from_params(&params).is_ok());
        }
    }

    #[test]
    fn page_helper_keeps_screenshot_validation() {
        for (input, expected) in [
            (json!({"data": true, "region": [100, 200, 10, 20]}), json!({"region": [100, 200, 10, 20]})),
            (json!({"data": true, "viewport": "other"}), json!({"viewport": "other"})),
            (json!({"data": true, "path": "capture.png"}), json!({"data": true, "path": "capture.png"})),
            (json!({"data": true, "path": null}), json!({"data": true, "path": null})),
            (json!({"data": false}), json!({"data": false})),
            (json!({"data": "true"}), json!({"data": "true"})),
        ] {
            let params = control_params("ui.screenshot", input);
            assert_eq!(params, expected);
            assert!(ScreenshotParams::from_params(&params).is_err());
        }
    }

    #[test]
    fn direct_requests_keep_their_parameters() {
        for (method, params) in [("ui.screenshot", json!({"path": "capture.png"})), ("file.new", json!({"data": true}))] {
            assert_eq!(control_params(method, params.clone()), params);
        }
    }
}
