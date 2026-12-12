//! Revision hygiene for verbatim OOXML fragments carried on [`wordcraft_doc::control::ContentControl`]
//! (`w:sdtPr/w:rPr` and `w:sdtEndPr`).

use craft_xml::{El, Node};

/// Transitional OOXML WordprocessingML namespace URI (ECMA-376 / ISO/IEC 29500-1).
const WML_NS: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
/// Strict OOXML WordprocessingML namespace URI (ISO/IEC 29500-1 Strict).
const WML_STRICT_NS: &str = "http://purl.oclc.org/ooxml/wordprocessingml/main";

/// In-scope XML namespace bindings while walking a verbatim control property fragment.
///
/// Fragments extracted from DOCX use the canonical `w:` prefix without repeating the enclosing
/// `<w:document xmlns:w="...">` declaration, so `"w"` starts bound to [`WML_NS`]. Explicit
/// `xmlns` / `xmlns:*` declarations inside the fragment extend or shadow that initial scope
/// according to XML Namespaces 1.0: rebinding `xmlns:w="urn:..."` (or `xmlns:w=""`) takes `w:`
/// out of WordprocessingML, whereas binding another prefix or the default namespace to
/// [`WML_NS`] / [`WML_STRICT_NS`] resolves those elements to WordprocessingML. Unprefixed
/// elements without a default WordprocessingML `xmlns`, and prefixes not bound to
/// WordprocessingML, never resolve to WordprocessingML.
struct NsScope {
    bindings: Vec<(String, String)>,
}

impl NsScope {
    fn new() -> Self {
        Self { bindings: vec![("w".to_string(), WML_NS.to_string())] }
    }

    fn push_el(&mut self, el: &El) -> usize {
        let mark = self.bindings.len();
        for (prefix, uri) in el.ns_decls() {
            self.bindings.push((prefix.to_string(), uri.to_string()));
        }
        mark
    }

    fn pop_to(&mut self, mark: usize) {
        self.bindings.truncate(mark);
    }

    fn uri(&self, prefix: &str) -> Option<&str> {
        self.bindings.iter().rev().find(|(p, _)| p == prefix).map(|(_, u)| u.as_str()).filter(|u| !u.is_empty())
    }

    fn is_wml_prefix(&self, prefix: &str) -> bool {
        matches!(self.uri(prefix), Some(WML_NS | WML_STRICT_NS))
    }
}

/// Splits a valid XML qualified name into `(prefix, local)` (`""` prefix when unprefixed).
/// Returns `None` for malformed names (empty, leading colon, empty local, or multiple colons).
fn split_qname(name: &str) -> Option<(&str, &str)> {
    match name.split_once(':') {
        Some(("", _)) => None,
        Some((prefix, local)) if !local.is_empty() && !local.contains(':') => Some((prefix, local)),
        Some(_) => None,
        None if !name.is_empty() => Some(("", name)),
        None => None,
    }
}

fn is_ns_decl(name: &str) -> bool {
    name == "xmlns" || name.starts_with("xmlns:")
}

/// Returns `el`'s local name if `el` is in the WordprocessingML namespace (Transitional or
/// Strict) under `scope`, taking `el`'s own `xmlns` declarations into account.
fn wml_local<'a>(el: &'a El, scope: &mut NsScope) -> Option<&'a str> {
    let mark = scope.push_el(el);
    let local = split_qname(&el.name).and_then(|(prefix, local)| scope.is_wml_prefix(prefix).then_some(local));
    scope.pop_to(mark);
    local
}

/// Local names of OOXML tracked-change elements that may appear inside run-property bags
/// (`CT_RPr` / `CT_ParaRPr`: ECMA-376 §17.13.5).
fn is_revision_local(local: &str) -> bool {
    matches!(local, "rPrChange" | "ins" | "del" | "moveFrom" | "moveTo")
}

/// Whether a WordprocessingML property bag carries no non-namespace attributes, no child
/// elements, and no non-whitespace text.
fn is_empty_wml_bag(el: &El) -> bool {
    el.attrs.iter().all(|(k, _)| is_ns_decl(k)) && el.children.iter().all(|n| matches!(n, Node::Text(t) if t.trim().is_empty()))
}

/// Prunes WordprocessingML tracked-change elements from `el` and its descendants, returning
/// whether any revision element was removed.
///
/// Elements in any non-WordprocessingML namespace and unnamespaced lookalikes are never matched
/// as revision elements or WordprocessingML property bags, preserving their structure untouched.
///
/// When `canonicalize` is true or a revision element is removed inside a WordprocessingML
/// element-only property container (`w:rPr`, `w:sdtEndPr`), whitespace-only text nodes and child
/// `w:rPr` elements left empty by stripping are also removed so identical visible formatting
/// produces identical XML.
fn prune(el: &mut El, scope: &mut NsScope, canonicalize: bool) -> bool {
    let mark = scope.push_el(el);
    let is_bag = split_qname(&el.name).is_some_and(|(prefix, local)| scope.is_wml_prefix(prefix) && matches!(local, "rPr" | "sdtEndPr"));
    let mut stripped = false;
    let mut kept = Vec::with_capacity(el.children.len());
    for node in std::mem::take(&mut el.children) {
        match node {
            Node::El(mut child) => {
                if wml_local(&child, scope).is_some_and(is_revision_local) {
                    stripped = true;
                    continue;
                }
                let child_stripped = prune(&mut child, scope, canonicalize);
                stripped |= child_stripped;
                if (child_stripped || canonicalize) && wml_local(&child, scope) == Some("rPr") && is_empty_wml_bag(&child) {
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
    scope.pop_to(mark);
    stripped
}

/// Strips WordprocessingML revision elements (`w:rPrChange`, `w:ins`, `w:del`, `w:moveFrom`,
/// `w:moveTo` in the Transitional or Strict WordprocessingML namespace) from a content control's
/// verbatim `rpr_xml` or `end_pr_xml` fragment, preserving all other formatting and non-WML
/// extension children.
///
/// Returns `(cleaned_xml, changed)`:
/// - If stripping (or `canonicalize`) leaves a WordprocessingML `rPr`/`sdtEndPr` root element
///   empty, returns `""`.
/// - When `canonicalize` is false and no WordprocessingML revision element is present, returns
///   the input verbatim with `changed = false`.
/// - Malformed XML is returned verbatim with `changed = false`.
pub fn clean_control_xml(xml: &str, canonicalize: bool) -> (String, bool) {
    if xml.is_empty() {
        return (String::new(), false);
    }
    let Ok(mut root) = craft_xml::parse(xml.as_bytes()) else {
        return (xml.to_string(), false);
    };
    let mut scope = NsScope::new();
    let root_is_wml_bag = wml_local(&root, &mut scope).is_some_and(|l| matches!(l, "rPr" | "sdtEndPr"));
    let stripped = prune(&mut root, &mut scope, canonicalize);
    if !stripped && !canonicalize {
        return (xml.to_string(), false);
    }
    let out = if root_is_wml_bag && is_empty_wml_bag(&root) { String::new() } else { root.to_xml() };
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

    #[test]
    fn preserves_non_wml_and_unnamespaced_colliding_local_names() {
        // Explicit extension namespace with colliding local names (ins, del, rPrChange, moveFrom, moveTo, rPr).
        let ext_declared = r#"<w:rPr xmlns:ext="urn:example:ext"><ext:ins>v1</ext:ins><ext:del/><ext:rPrChange><ext:rPr/></ext:rPrChange><ext:moveFrom>a</ext:moveFrom><ext:moveTo>b</ext:moveTo></w:rPr>"#;
        assert_eq!(clean_control_xml(ext_declared, false), (ext_declared.to_string(), false));
        assert_eq!(clean_control_xml(ext_declared, true), (ext_declared.to_string(), false));

        // Undeclared foreign prefix (as in an ambiently scoped fragment).
        let ext_undeclared = r#"<w:rPr><ext:ins ext:val="keep">v1</ext:ins></w:rPr>"#;
        assert_eq!(clean_control_xml(ext_undeclared, false), (ext_undeclared.to_string(), false));
        assert_eq!(clean_control_xml(ext_undeclared, true), (ext_undeclared.to_string(), false));

        // Unnamespaced lookalikes (no default WML xmlns in scope).
        let unnamespaced = r#"<w:rPr><ins>v1</ins><del>v2</del><rPrChange/><moveFrom/><moveTo/><rPr/></w:rPr>"#;
        assert_eq!(clean_control_xml(unnamespaced, false), (unnamespaced.to_string(), false));
        assert_eq!(clean_control_xml(unnamespaced, true), (unnamespaced.to_string(), false));

        // Rebinding `xmlns:w` to a non-WML URI protects `w:ins` from being mistaken for WML.
        let rebound_w = r#"<w:rPr><w:ins xmlns:w="urn:custom:not-wml">keep</w:ins></w:rPr>"#;
        assert_eq!(clean_control_xml(rebound_w, false), (rebound_w.to_string(), false));
        assert_eq!(clean_control_xml(rebound_w, true), (rebound_w.to_string(), false));

        // Default WML namespace unbound via `xmlns=""` protects unprefixed `<ins>`.
        let unbound_default = r#"<rPr xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><ins xmlns="">keep</ins></rPr>"#;
        assert_eq!(clean_control_xml(unbound_default, false), (unbound_default.to_string(), false));
        assert_eq!(clean_control_xml(unbound_default, true), (unbound_default.to_string(), false));
    }

    #[test]
    fn prunes_wml_revision_elements_across_prefixes_and_preserves_sibling_extensions() {
        // Canonical w: revision elements are all pruned while sibling <ext:ins> survives untouched.
        let mixed = r#"<w:rPr xmlns:ext="urn:example:ext"><w:b/><ext:ins>keep</ext:ins><w:ins w:id="1" w:author="A" w:date="2026-01-01T00:00:00Z"/><w:del w:id="2" w:author="A" w:date="2026-01-01T00:00:00Z"/><w:moveFrom w:id="3" w:author="A" w:date="2026-01-01T00:00:00Z"/><w:moveTo w:id="4" w:author="A" w:date="2026-01-01T00:00:00Z"/><w:rPrChange w:id="5" w:author="A" w:date="2026-01-01T00:00:00Z"><w:rPr><w:i/></w:rPr></w:rPrChange></w:rPr>"#;
        assert_eq!(
            clean_control_xml(mixed, false),
            (r#"<w:rPr xmlns:ext="urn:example:ext"><w:b/><ext:ins>keep</ext:ins></w:rPr>"#.to_string(), true)
        );

        // Custom prefix bound to Transitional WML is recognized and pruned.
        let custom_wml = r#"<wml:rPr xmlns:wml="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><wml:b/><wml:ins wml:id="1" wml:author="A"/></wml:rPr>"#;
        assert_eq!(
            clean_control_xml(custom_wml, false),
            (r#"<wml:rPr xmlns:wml="http://schemas.openxmlformats.org/wordprocessingml/2006/main"><wml:b/></wml:rPr>"#.to_string(), true)
        );

        // Strict OOXML WordprocessingML namespace is recognized and pruned; emptied root clears to "".
        let strict_only = r#"<s:rPr xmlns:s="http://purl.oclc.org/ooxml/wordprocessingml/main"><s:rPrChange s:id="1" s:author="A"><s:rPr><s:b/></s:rPr></s:rPrChange></s:rPr>"#;
        assert_eq!(clean_control_xml(strict_only, false), (String::new(), true));

        // Default namespace bound to WML prunes unprefixed revision elements while keeping sibling <ext:ins>.
        let default_wml = r#"<rPr xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:ext="urn:example:ext"><ext:ins>stay</ext:ins><ins id="1" author="A"/></rPr>"#;
        assert_eq!(
            clean_control_xml(default_wml, false),
            (r#"<rPr xmlns="http://schemas.openxmlformats.org/wordprocessingml/2006/main" xmlns:ext="urn:example:ext"><ext:ins>stay</ext:ins></rPr>"#.to_string(), true)
        );
    }
}
