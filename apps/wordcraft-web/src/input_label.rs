//! Keep the accessible name of the browser text input across language switches and IME resets.

/// Last input and name set by this app. A reset can replace the input without a language change.
pub fn refresh<T: PartialEq>(
    last: &mut Option<(T, &'static str)>,
    input: Option<T>,
    name: &'static str,
    set: impl FnOnce(&T, Option<&str>, &str) -> bool,
) {
    let Some(input) = input else {
        *last = None;
        return;
    };
    let previous = last.as_ref().filter(|(node, _)| *node == input).map(|(_, label)| *label);
    if previous != Some(name) {
        *last = set(&input, previous, name).then_some((input, name));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn label_follows_the_language_and_replacement_input_only() {
        let mut last = None;
        let mut writes = Vec::new();
        let mut frame = |node, name| {
            super::refresh(&mut last, node, name, |id, previous, label| {
                writes.push((*id, previous.map(str::to_owned), label.to_owned()));
                true
            });
        };
        frame(None, "Document");
        frame(Some(1), "Document");
        frame(Some(1), "Document");
        frame(Some(1), "Document A");
        frame(Some(2), "Document A");
        assert_eq!(
            writes,
            [(1, None, "Document".to_owned()), (1, Some("Document".to_owned()), "Document A".to_owned()), (2, None, "Document A".to_owned()),]
        );
    }
}
