use std::{fs, path::Path};

fn main() {
    let out = std::env::args_os().nth(1).unwrap();
    for entry in fs::read_dir("crates/validate/corpus/calibration").unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "docx") {
            let report = wordcraft_validate::validate_path(&path).unwrap();
            let output = Path::new(&out).join(path.file_name().unwrap()).with_extension("json");
            fs::write(output, serde_json::to_vec_pretty(&report).unwrap()).unwrap();
        }
    }
}
