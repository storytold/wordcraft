use std::process::Command;

#[test]
fn wasm_summary_lists_only_crates_with_checked_test_targets() {
    let output = Command::new(env!("CARGO_BIN_EXE_xtask")).arg("wasm").output().expect("run xtask wasm");

    assert!(output.status.success(), "xtask wasm failed:\n{}", String::from_utf8_lossy(&output.stderr));

    let stdout = String::from_utf8_lossy(&output.stdout);
    let summary = stdout.lines().find(|line| line.starts_with("wasm32-unknown-unknown check: ok")).expect("wasm summary");
    assert_eq!(
        summary,
        "wasm32-unknown-unknown check: ok (15 crates, 8 test crates: wordcraft-control-key, wordcraft-docbin, wordcraft-engine, wordcraft-geom, wordcraft-layout, wordcraft-mcp, wordcraft-pdf, wordcraft-render)"
    );
}
