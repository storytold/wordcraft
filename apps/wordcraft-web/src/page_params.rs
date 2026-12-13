use serde_json::{Value, json};

/// This frame's startup restore of fonts kept in IndexedDB.
#[derive(Clone, Copy)]
pub(super) enum FontStoreStatus {
    Pending,
    Complete,
    Failed,
}

pub(super) fn font_store_reply(method: &str, status: Option<FontStoreStatus>) -> Option<Value> {
    if method != "font.storeStatus" {
        return None;
    }
    let (settled, status) = match status? {
        FontStoreStatus::Pending => (false, "pending"),
        FontStoreStatus::Complete => (true, "complete"),
        FontStoreStatus::Failed => (true, "failed"),
    };
    Some(json!({"ok": true, "result": {"settled": settled, "status": status}}))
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

    use super::{FontStoreStatus, control_params, font_store_reply};

    #[test]
    fn hosted_status_distinguishes_pending_restore_from_completion_and_failure() {
        for (state, settled, name) in [
            (FontStoreStatus::Pending, false, "pending"),
            (FontStoreStatus::Complete, true, "complete"),
            (FontStoreStatus::Failed, true, "failed"),
        ] {
            let expected = Some(json!({"ok": true, "result": {"settled": settled, "status": name}}));
            assert_eq!(font_store_reply("font.storeStatus", Some(state)), expected);
            // A host that asks after completion sees the same result as the first caller.
            assert_eq!(font_store_reply("font.storeStatus", Some(state)), expected);
        }
    }

    #[test]
    fn font_store_status_is_host_only_and_other_requests_are_untouched() {
        assert!(font_store_reply("font.storeStatus", None).is_none());
        assert!(font_store_reply("engine.execute", Some(FontStoreStatus::Pending)).is_none());
        assert!(font_store_reply("engine.execute", Some(FontStoreStatus::Complete)).is_none());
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
