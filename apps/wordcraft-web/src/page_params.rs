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
            (json!({"data": "true"}), json!({"data": "true"})),
        ] {
            let params = control_params("ui.screenshot", input);
            assert_eq!(params, expected);
            assert!(ScreenshotParams::from_params(&params).is_err());
        }
        for (input, expected) in
            [(json!({"data": true, "path": null}), json!({"data": true, "path": null})), (json!({"data": false}), json!({"data": false}))]
        {
            let params = control_params("ui.screenshot", input);
            assert_eq!(params, expected);
            assert!(ScreenshotParams::from_params(&params).is_ok());
        }
    }

    #[test]
    fn direct_requests_keep_their_parameters() {
        for (method, params) in [("ui.screenshot", json!({"path": "capture.png"})), ("file.new", json!({"data": true}))] {
            assert_eq!(control_params(method, params.clone()), params);
        }
    }
}
