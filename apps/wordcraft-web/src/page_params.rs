use serde_json::Value;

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

    use super::control_params;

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

/// Only one host picture may be in flight. Leave room for the command's base64
/// representation and the decoded copy in the WebAssembly heap.
#[cfg(target_arch = "wasm32")]
pub(super) const MAX_PICTURE_BYTES: usize = 8 << 20;

pub(super) fn picture_command(mime: &str, data: &[u8]) -> Result<Value, &'static str> {
    let signature: &[u8] = match mime {
        "image/png" => b"\x89PNG\r\n\x1a\n",
        "image/jpeg" => b"\xff\xd8\xff",
        _ => return Err("Expected image/png or image/jpeg"),
    };
    if !data.starts_with(signature) {
        return Err("Picture bytes do not match the given image type");
    }
    // The engine probes the image and applies its normal decoding and size limits.
    let encoded = wordcraft_engine::cmd::insert::base64_encode(data);
    Ok(serde_json::json!({"command": "insert.picture", "params": {"data": encoded}}))
}

pub(super) fn inserted_media(reply: &Value) -> Result<&str, &str> {
    if reply["ok"] == true
        && let Some(key) = reply["result"]["media"].as_str().filter(|s| !s.is_empty())
    {
        return Ok(key);
    }
    Err(reply["error"].as_str().unwrap_or("WordCraft did not confirm picture insertion"))
}

#[cfg(test)]
mod picture_tests {
    use super::*;
    use serde_json::json;
    use wordcraft_doc::{Document, Pos, StoryRef};
    use wordcraft_engine::{Selection, Session};

    #[test]
    fn host_picture_replaces_the_selection_in_one_undoable_step() {
        let bytes = wordcraft_engine::io::save_bytes("preview.png", &Document::from_text("Picture")).unwrap();
        let command = picture_command("image/png", &bytes).unwrap();
        let mut s = Session::new(Document::from_text("a word here"));
        s.sel = Selection { anchor: Pos::body(0, 2), focus: Pos::body(0, 6) };
        let result = s.run(command["command"].as_str().unwrap(), &command["params"]).unwrap();
        let reply = json!({"ok":true, "result":result});
        let key = inserted_media(&reply).unwrap();
        assert!(s.doc.media.contains_key(key));
        let after = s.doc.plain_text(StoryRef::Body);
        assert!(after.starts_with("a ") && after.ends_with(" here") && !after.contains("word"));
        assert!(s.undo());
        assert_eq!(s.doc.plain_text(StoryRef::Body), "a word here");
        assert!(s.redo());
        assert_eq!(s.doc.plain_text(StoryRef::Body), after);
    }

    #[test]
    fn host_picture_rejects_bad_formats_and_requires_an_engine_receipt() {
        assert!(picture_command("image/svg+xml", b"<svg/>").is_err());
        assert!(picture_command("image/png", b"\xff\xd8\xff").is_err());
        let bad = picture_command("image/jpeg", b"\xff\xd8\xff").unwrap();
        let mut s = Session::new(Document::new());
        assert!(s.run(bad["command"].as_str().unwrap(), &bad["params"]).is_err());
        assert_eq!(s.undo_depth(), 0);
        assert!(inserted_media(&json!({"ok":true,"result":{}})).is_err());
        assert_eq!(inserted_media(&json!({"ok":false,"error":"read only"})), Err("read only"));
    }
}
