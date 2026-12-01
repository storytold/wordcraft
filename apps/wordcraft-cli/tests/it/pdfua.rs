//! `convert --pdfua 1` (#8070): an accessible PDF/UA-1 file, or nothing and the reason.
use std::process::{Command, Output};

fn convert(extra: &[&str]) -> (Output, std::path::PathBuf) {
    let d = std::env::temp_dir().join(format!("wc-cli-pdfua-{}-{}", extra.len(), std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let input = d.join("in.txt");
    std::fs::write(&input, "Written from the command line.").unwrap();
    let out = d.join("report.pdf");
    let o = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).arg("convert").arg(&input).arg(&out).args(extra).output().unwrap();
    (o, out)
}

#[test]
fn convert_pdfua_writes_a_declared_accessible_pdf() {
    let (o, out) = convert(&["--pdfua", "1"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let raw = String::from_utf8_lossy(&std::fs::read(&out).unwrap()).into_owned();
    assert!(raw.contains("<pdfuaid:part>1</pdfuaid:part>"));
    let _ = std::fs::remove_dir_all(out.parent().unwrap());
}

#[test]
fn convert_pdfua_needs_a_part_and_a_pdf() {
    let (o, out) = convert(&["--pdfua"]);
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains("--pdfua"));
    assert!(!out.exists(), "an accessible copy asked for is never quietly a plain one");
    let d = out.parent().unwrap().to_path_buf();
    let input = d.join("in.txt");
    let docx = d.join("out.docx");
    let o = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).arg("convert").arg(&input).arg(&docx).args(["--pdfua", "1"]).output().unwrap();
    assert!(!o.status.success() && String::from_utf8_lossy(&o.stderr).contains(".pdf"));
    let _ = std::fs::remove_dir_all(&d);
}
