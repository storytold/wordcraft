//! Opening and converting Markdown with fenced Mermaid diagrams through the CLI: the diagram
//! becomes a picture on the rendered page, survives a DOCX round trip, and comes back as a
//! fenced `mermaid` block when Markdown is written.

use std::path::{Path, PathBuf};
use std::process::Command;

const MARKDOWN: &str = "# Architecture\n\n```mermaid\nflowchart TD\n    Start[\"Initialize System<br/>(Ready State)\"] --> Process[\"Run Execution Loop\"]\n    Process --> Check{\"Is Validation Passed?\"}\n    Check -->|Yes| Output[\"Export Deliverable\"]\n    Check -->|No| Fallback[\"Log Diagnostic<br/>(Retry Later)\"]\n    Fallback --> Process\n```\n\nAfter.\n";

fn convert(input: &Path, output: &Path) -> String {
    let run = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).arg("convert").arg(input).arg(output).output().unwrap();
    assert!(run.status.success(), "convert {} -> {}: {}", input.display(), output.display(), String::from_utf8_lossy(&run.stderr));
    std::fs::read_to_string(output).unwrap_or_default()
}

struct TempDir(PathBuf);

impl TempDir {
    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_dir() -> TempDir {
    let dir = std::env::temp_dir().join(format!("wordcraft-cli-mermaid-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    TempDir(dir)
}

/// The page picture is rendered from Markdown, saved to DOCX, and rendered again: it has the
/// diagram's coloured fills on the page (not just the heading), and the source survives as a
/// Markdown fence from both the Markdown and the DOCX document.
// Five CLI processes run here (two renders and two Markdown writes), about a second in the
// debug build; one end-to-end pipeline check is worth that time.
#[test]
fn markdown_mermaid_diagram_renders_and_round_trips_through_docx() {
    let dir = temp_dir();
    let md = dir.path("diagram.md");
    let docx = dir.path("diagram.docx");
    let page = dir.path("page.png");
    let from_md = dir.path("from-md.md");
    let from_docx = dir.path("from-docx.md");
    std::fs::write(&md, MARKDOWN).unwrap();

    convert(&md, &docx);
    convert(&docx, &page);
    let page_text = convert(&md, &from_md);
    let docx_text = convert(&docx, &from_docx);
    let png = std::fs::read(&page).unwrap();

    assert!(page_text.contains("```mermaid\nflowchart TD\n"), "{page_text}");
    assert!(page_text.contains("    Fallback --> Process\n```"), "{page_text}");
    assert!(!page_text.contains("image.png"), "{page_text}");
    assert!(docx_text.contains("```mermaid\nflowchart TD\n"), "{docx_text}");
    assert!(docx_text.contains("    Fallback --> Process\n```"), "{docx_text}");
    assert!(docx_text.contains("After."), "{docx_text}");

    let img = craft_image_codecs::decode(&png).unwrap();
    let pixels = img.as_u8().unwrap();
    let coloured = pixels.chunks_exact(4).filter(|p| p[3] > 128 && p[..3].iter().max().unwrap() - p[..3].iter().min().unwrap() > 20).count();
    assert!(coloured > 5_000, "the diagram's coloured shapes are on the page ({coloured} coloured pixels)");
}
