//! Checks incremental layouts against full ones: opens a document, edits it at random places
//! (typing, Return, Backspace, longer text), and counts the layouts resumed and any that differ.
//!
//! `cargo run --release -p wordcraft-engine --example incremental_fuzz -- doc.docx [edits] [seed] [view command]`

use serde_json::json;
use wordcraft_engine::Session;

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let path = args.first().ok_or("usage: incremental_fuzz doc.docx [edits] [seed] [view command]")?;
    let edits: usize = args.get(1).and_then(|s| s.parse().ok()).unwrap_or(100);
    let mut seed: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(7);
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n.max(1) as u64) as usize
    };
    let mut s = Session::new(wordcraft_engine::doc::Document::new());
    s.run("file.open", &json!({"path": path})).map_err(|e| e.to_string())?;
    if let Some(view) = args.get(3) {
        s.run(view, &json!({})).map_err(|e| e.to_string())?;
    }
    s.layout();
    wordcraft_layout::verify_incremental(true);
    let (mut done, mut differed) = (0, 0);
    for i in 0..edits {
        let block = next(s.doc.body.len());
        let Some(len) = s.doc.body.get(block).and_then(|b| b.as_para()).map(|p| p.text.len()) else { continue };
        let mut off = next(len + 1);
        while s.doc.body.get(block).and_then(|b| b.as_para()).is_some_and(|p| !p.text.is_char_boundary(off)) {
            off -= 1;
        }
        s.run("caret.set", &json!({"pos": {"story": "body", "path": [block], "off": off}})).map_err(|e| e.to_string())?;
        s.layout();
        let op = next(6);
        for _ in 0..3 {
            let r = match op {
                0 => s.run("text.newParagraph", &json!({})),
                1 => s.run("text.backspace", &json!({})),
                2 => s.run("text.insert", &json!({"text": "lorem ipsum dolor sit amet ".repeat(12)})),
                _ => s.run("text.insert", &json!({"text": "a"})),
            };
            if let Err(e) = r {
                println!("op {op}: {e}");
            }
            s.layout();
        }
        done += 1;
        let (_, d) = wordcraft_layout::incremental_checks();
        if d > differed {
            println!("edit {i} op {op} block {block} off {off}: {} layouts differed", d - differed);
            differed = d;
        }
    }
    let (checked, differed) = wordcraft_layout::incremental_checks();
    println!("edits {done} (3 layouts each), incremental {checked}, differed {differed}");
    Ok(())
}
