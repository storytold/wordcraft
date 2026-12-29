use serde_json::Value;

/// The decoded `fonts` parameter for an embedded editor. Preserve the host's order and
/// spelling. Refuse the entire list if a row could not be applied by `format.font`.
pub(super) fn font_families(value: &str) -> Option<Vec<String>> {
    const MAX_FAMILIES: usize = 256;
    const MAX_NAME_BYTES: usize = 128;
    if value.len() > MAX_FAMILIES * (MAX_NAME_BYTES + 1) {
        return None;
    }
    let mut families = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for (i, item) in value.split('|').enumerate() {
        let name = item.trim();
        if i >= MAX_FAMILIES || name.is_empty() || name.len() > MAX_NAME_BYTES || item.chars().any(char::is_control) {
            return None;
        }
        if seen.insert(name.to_lowercase()) {
            families.push(name.to_owned());
        }
    }
    Some(families)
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

    use super::{control_params, font_families};

    #[test]
    fn hosted_fonts_keep_the_first_spelling_and_refuse_invalid_lists_as_a_whole() {
        assert_eq!(font_families(" Valley Sans |Črke|črke|VALLEY SANS").unwrap(), ["Valley Sans", "Črke"]);
        for invalid in ["", "Serif||Sans", "Serif|Bad\nName", &"Č".repeat(65), &format!("{}B", "A|".repeat(256))] {
            assert!(font_families(invalid).is_none());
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
