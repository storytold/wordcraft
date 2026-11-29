//! Revision hygiene for verbatim OOXML fragments carried on [`wordcraft_doc::control::ContentControl`]
//! (`w:sdtPr/w:rPr` and `w:sdtEndPr`).

use craft_xml::{El, Node};

/// Local names of OOXML tracked-change elements that may appear inside run-property bags
/// (`CT_RPr` / `CT_ParaRPr`: ECMA-376 §17.13.5).
fn is_revision_el(el: &El) -> bool {
    matches!(el.local(), "rPrChange" | "ins" | "del" | "moveFrom" | "moveTo")
}

/// Whether `el` carries no attributes, no child elements, and no non-whitespace text.
fn is_empty_el(el: &El) -> bool {
    el.attrs.is_empty() && el.children.iter().all(|n| matches!(n, Node::Text(t) if t.trim().is_empty()))
}

/// Prunes tracked-change elements from `el` and its descendants, returning whether any revision
/// element was removed.
///
/// When `canonicalize` is true or a revision element is removed inside an element-only property
/// container (`rPr`, `sdtEndPr`), whitespace-only text nodes and child `rPr` elements left empty
/// by stripping are also removed so identical visible formatting produces identical XML.
fn prune(el: &mut El, canonicalize: bool) -> bool {
    let mut stripped = false;
    let is_bag = matches!(el.local(), "rPr" | "sdtEndPr");
    let mut kept = Vec::with_capacity(el.children.len());
    for node in std::mem::take(&mut el.children) {
        match node {
            Node::El(mut child) => {
                if is_revision_el(&child) {
                    stripped = true;
                    continue;
                }
                let child_stripped = prune(&mut child, canonicalize);
                stripped |= child_stripped;
                if child.local() == "rPr" && (child_stripped || canonicalize) && is_empty_el(&child) {
                    continue;
                }
                kept.push(Node::El(child));
            }
            other => kept.push(other),
        }
    }
    if is_bag && (stripped || canonicalize) {
        kept.retain(|n| !matches!(n, Node::Text(t) if t.trim().is_empty()));
    }
    el.children = kept;
    stripped
}

/// Strips OOXML revision elements (`w:rPrChange`, `w:ins`, `w:del`, `w:moveFrom`, `w:moveTo`) from
/// a content control's verbatim `rpr_xml` or `end_pr_xml` fragment, preserving all other
/// formatting children.
///
/// Returns `(cleaned_xml, changed)`:
/// - If stripping (or `canonicalize`) leaves the root element empty, returns `""`.
/// - When `canonicalize` is false and no revision element is present, returns the input verbatim
///   with `changed = false`.
/// - Malformed XML is returned verbatim with `changed = false`.
pub fn clean_control_xml(xml: &str, canonicalize: bool) -> (String, bool) {
    if xml.is_empty() {
        return (String::new(), false);
    }
    let Ok(mut root) = craft_xml::parse(xml.as_bytes()) else {
        return (xml.to_string(), false);
    };
    let stripped = prune(&mut root, canonicalize);
    if !stripped && !canonicalize {
        return (xml.to_string(), false);
    }
    let out = if is_empty_el(&root) { String::new() } else { root.to_xml() };
    let changed = stripped || out != xml;
    (out, changed)
}

#[cfg(test)]
mod tests {
    use super::clean_control_xml;

    #[test]
    fn strips_rpr_change_and_preserves_formatting() {
        let xml = r#"<w:rPr><w:b/><w:rPrChange w:id="1" w:author="Alice" w:date="2026-01-01T00:00:00Z"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr>"#;
        let (cleaned, changed) = clean_control_xml(xml, false);
        assert!(changed);
        assert_eq!(cleaned, "<w:rPr><w:b/></w:rPr>");
    }

    #[test]
    fn removes_emptied_rpr_and_end_pr_wrappers() {
        let rpr_only = r#"<w:rPr><w:rPrChange w:id="1" w:author="Alice" w:date="2026-01-01T00:00:00Z"><w:rPr><w:b/></w:rPr></w:rPrChange></w:rPr>"#;
        assert_eq!(clean_control_xml(rpr_only, false), (String::new(), true));

        let end_pr =
            r#"<w:sdtEndPr><w:rPr><w:rPrChange w:id="2" w:author="Alice" w:date="2026-01-01T00:00:00Z"><w:rPr/></w:rPrChange></w:rPr></w:sdtEndPr>"#;
        assert_eq!(clean_control_xml(end_pr, false), (String::new(), true));
    }

    #[test]
    fn canonicalizes_pretty_printed_and_empty_bags() {
        let pretty = "<w:rPr>\n  <w:b/>\n</w:rPr>";
        assert_eq!(clean_control_xml(pretty, false), (pretty.to_string(), false));
        assert_eq!(clean_control_xml(pretty, true), ("<w:rPr><w:b/></w:rPr>".to_string(), true));
        assert_eq!(clean_control_xml("<w:rPr/>", true), (String::new(), true));
    }
}
