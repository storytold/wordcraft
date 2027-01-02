//! Schema for the object form of one script step. Describe a strict subset explicitly:
//! the registry's free-form parameter help isn't a grammar.
use serde_json::{Value, json};

fn step(id: &str, properties: Value, required: &[&str]) -> Value {
    let keys = if required.is_empty() { &["command"][..] } else { &["command", "params"][..] };
    json!({
        "type":"object", "required":keys, "additionalProperties":false,
        "properties":{
            "command":{"const":id},
            "params":{"type":"object", "properties":properties, "required":required, "additionalProperties":false}
        }
    })
}

fn position() -> Value {
    let index = json!({"type":"integer","minimum":0,"maximum":u32::MAX});
    let off = json!({"type":"integer","minimum":0,"maximum":usize::MAX,
        "description":"UTF-8 byte offset in the paragraph, starting at zero. Use a character boundary."});
    json!({
        "description":"A position in the current document. Read positions again after edits.",
        "oneOf":[
            {
                "type":"object", "required":["block"], "additionalProperties":false,
                "properties":{"block":index,"off":off},
                "description":"Body paragraph by zero-based block index. Omitted off means zero."
            },
            {
                "type":"object", "required":["story","path","off"], "additionalProperties":false,
                "properties":{
                    "story":{"oneOf":[{"const":"body"}, {
                        "type":"object","properties":{"part":index},"required":["part"],"additionalProperties":false
                    }]},
                    "path":{"type":"array","minItems":1,"items":index,
                        "description":"Zero-based block index followed by row, cell, block for each nested table."},
                    "off":off
                }
            }
        ]
    })
}

pub(crate) fn command_schema() -> Value {
    let pos = json!({"$ref":"#/$defs/position"});
    let flag = json!({"type":"boolean"});
    let mut steps = vec![
        step("text.insert", json!({"text":{"type":"string"},"raw":flag,"paragraphs":flag}), &["text"]),
        step("caret.set", json!({"pos":pos,"extend":flag}), &["pos"]),
        step("select.all", json!({"whole":flag}), &[]),
        step("select.line", json!({"pos":pos}), &[]),
        step("select.range", json!({"anchor":pos,"focus":pos}), &["anchor", "focus"]),
        step("select.text", json!({"text":{"type":"string","minLength":1},"occurrence":{"type":"integer","minimum":1,"default":1}}), &["text"]),
        step(
            "select.dragUnit",
            json!({
                "unit":{"enum":["word","sentence","line","paragraph","document"]},"start":pos,"end":pos,"pos":pos
            }),
            &["unit", "start", "end", "pos"],
        ),
        step("para.style", json!({"style":{"type":"string","minLength":1}}), &["style"]),
        step("document.inspect", json!({"text":flag}), &[]),
    ];
    for id in ["caret.docStart", "caret.docEnd"] {
        steps.push(step(id, json!({"extend":flag}), &[]));
    }
    for id in ["select.word", "select.sentence", "select.paragraph", "text.newParagraph", "text.lineBreak", "text.backspace", "text.delete"] {
        steps.push(step(id, json!({}), &[]));
    }
    json!({
        "$schema":"https://json-schema.org/draft/2020-12/schema",
        "title":"WordCraft editing command",
        "description":"One object in a run script's commands array. Covers a subset of text editing, selection and inspection. The examples run in order on a blank document.",
        "$defs":{"position":position()},
        "oneOf":steps,
        "examples":[
            {"command":"text.insert","params":{"text":"文A"}},
            {"command":"select.range","params":{"anchor":{"block":0,"off":3},"focus":{"story":"body","path":[0],"off":4}}},
            {"command":"text.insert","params":{"text":"B"}},
            {"command":"document.inspect"}
        ]
    })
}
