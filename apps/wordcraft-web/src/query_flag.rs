/// Whether the first decoded value of a present URL flag enables it.
///
/// Presence, decoding and repeated-key order belong to the browser's `URLSearchParams`; this
/// value rule is host-testable and shared with the Web startup path.
pub(crate) fn first_value_enables(value: Option<&str>) -> bool {
    value.is_some_and(|value| value != "0" && value != "false")
}

#[cfg(test)]
mod tests {
    use super::first_value_enables;

    #[test]
    fn present_flag_values_follow_pdfcraft_policy() {
        for (value, expected) in [
            (None, false),
            (Some(""), true),
            (Some("0"), false),
            (Some("false"), false),
            (Some("1"), true),
            (Some("true"), true),
            (Some("FALSE"), true),
            (Some(" false "), true),
        ] {
            assert_eq!(first_value_enables(value), expected, "{value:?}");
        }
    }
}
