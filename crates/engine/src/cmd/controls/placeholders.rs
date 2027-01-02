//! Literal placeholders in the document body (#4423), separate from fields and content controls.

use serde_json::{Value, json};
use wordcraft_doc::{Pos, StoryRef, para::OBJ};

use crate::{CmdError, CmdResult, Session};

fn parts(text: &str) -> Option<(&str, &str, Option<&str>)> {
    if text.contains(['{', OBJ]) || text.chars().any(char::is_control) {
        return None;
    }
    let (spec, default) = text.split_once("||").map_or((text, None), |(s, d)| (s, Some(d)));
    let (name, kind) = spec.split_once("::").unwrap_or((spec, "text"));
    if !matches!(kind, "text" | "date" | "time" | "multiline") {
        return None;
    }
    let mut chars = name.chars();
    let first = chars.next()?;
    ((first == '_' || first.is_alphabetic()) && chars.all(|c| c == '_' || c.is_alphanumeric())).then_some((name, kind, default))
}

pub(super) fn list(s: &mut Session, v: &Value) -> CmdResult {
    let count = |key: &str, fallback| match v.get(key) {
        None => Ok(fallback),
        Some(n) => n.as_u64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| CmdError::Params(format!("`{key}` must be a nonnegative integer"))),
    };
    let offset = count("offset", 0)?;
    let limit = count("limit", 256)?;
    if !(1..=256).contains(&limit) {
        return Err(CmdError::Params("`limit` must be between 1 and 256".into()));
    }
    let mut items = Vec::new();
    let mut skip = offset;
    let story = StoryRef::Body;
    for path in s.doc.para_paths(story) {
        let Some(p) = s.doc.para(story, &path) else { continue };
        // Walk deletion ranges alongside the matches. A change of formatting within a name
        // does not split it, but a partly deleted token is not safe to offer for filling.
        let mut deleted = p
            .runs
            .iter()
            .scan(0, |off, run| {
                let start = *off;
                *off += run.len;
                Some((start..*off, run.props.del.is_some()))
            })
            .filter_map(|(range, del)| del.then_some(range))
            .peekable();
        let mut from = 0;
        for (close, _) in p.text.match_indices('}') {
            let chunk = &p.text[from..close];
            from = close + 1;
            let Some((_, text)) = chunk.split_once('{') else { continue };
            let Some((name, kind, default)) = parts(text) else { continue };
            let open = close - text.len() - 1;
            while deleted.next_if(|r| r.end <= open).is_some() {}
            if deleted.peek().is_some_and(|r| r.start <= close) {
                continue;
            }
            if skip > 0 {
                skip -= 1;
                continue;
            }
            if items.len() == limit {
                return Ok(json!({"items":items, "next": offset + limit}));
            }
            if text.chars().count() > super::MAX_CONTROL_TEXT {
                return Err(CmdError::Params(format!("placeholder exceeds {} characters", super::MAX_CONTROL_TEXT)));
            }
            items.push(json!({"name": name, "type": kind, "default": default,
                "start": Pos::new(story, path.clone(), open), "end": Pos::new(story, path.clone(), close + 1)}));
        }
    }
    Ok(json!({"items":items, "next": null}))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use wordcraft_doc::{Document, Pos, StoryRef};

    use crate::Session;

    #[test]
    fn placeholders_span_formatting_and_return_selectable_ranges() {
        let mut s = Session::new(Document::new());
        let prefix = "Résumé — ";
        let text = format!("{prefix}{{prénom}} {{jour::date||now}} {{heure::time||14:30}} {{notes::multiline}} {{prénom||Zoë}}");
        s.run("text.insert", &json!({"text": text})).unwrap();
        let start = Pos::body(0, prefix.len());
        s.doc.para_mut(StoryRef::Body, &start.path).unwrap().format(start.off, start.off + 2, &|c| c.bold = Some(true)).unwrap();
        let before = s.sel.clone();
        let page = s.run("developer.placeholders", &json!({"limit": 2})).unwrap();
        assert_eq!(s.sel, before);
        assert_eq!(
            page["items"][0],
            json!({
                "name": "prénom", "type": "text", "default": null, "start": start, "end": Pos::body(0, prefix.len() + "{prénom}".len())
            })
        );
        assert_eq!(page["items"][1]["type"], "date");
        assert_eq!(page["items"][1]["default"], "now");
        let rest = s.run("developer.placeholders", &json!({"offset": page["next"]})).unwrap();
        assert_eq!(rest["items"][0]["type"], "time");
        assert_eq!(rest["items"][0]["default"], "14:30");
        assert_eq!(rest["items"][1]["type"], "multiline");
        assert_eq!(rest["items"][2]["default"], "Zoë");
        assert!(rest["next"].is_null());
    }

    #[test]
    fn placeholders_skip_deleted_and_malformed_text_inside_cells() {
        let mut s = Session::new(Document::new());
        s.run("insert.table", &json!({"rows": 1, "cols": 2})).unwrap();
        s.run("text.insert", &json!({"text": "{gone} {} {x::unknown} {a b} {{nested}} {company||North Sea}"})).unwrap();
        let pos = s.sel.focus.clone();
        s.doc.para_mut(pos.story, &pos.path).unwrap().format(1, 2, &|c| c.del = Some(1)).unwrap();
        let page = s.run("developer.placeholders", &json!({})).unwrap();
        let [item] = page["items"].as_array().unwrap().as_slice() else { panic!("{page}") };
        assert_eq!(item["name"], "company");
        assert_eq!(item["default"], "North Sea");
        assert_eq!(item["end"], json!(pos));
    }
}
