//! `wordcraft-cli run`: Undo back to the file that a script names, not opened with `file.open`,
//! leaves no unsaved changes (#10653).

use std::process::Command;

use serde_json::{Value, json};

#[test]
fn a_script_that_undoes_its_edit_has_nothing_to_save() {
    let dir = std::env::temp_dir().join(format!("wordcraft-cli-10653-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("script.json");
    std::fs::write(dir.join("saved.txt"), "The saved words\n").unwrap();
    let insert = json!({"command": "text.insert", "params": {"text": "x"}});
    let commands = json!(["file.info", insert, "file.info", "edit.undo", "file.info"]);
    std::fs::write(&script, json!({"file": "saved.txt", "commands": commands}).to_string()).unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_wordcraft-cli")).args(["run", "--print", "--script"]).arg(&script).output().unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(run.status.success(), "stderr: {}", String::from_utf8_lossy(&run.stderr));
    let out = String::from_utf8(run.stdout).unwrap();
    let info = out.lines().filter_map(|line| line.strip_prefix("file.info: "));
    let dirty: Vec<Value> = info.map(|line| serde_json::from_str::<Value>(line).unwrap()["dirty"].clone()).collect();
    assert_eq!(dirty, [false, true, false], "{out}");
}
