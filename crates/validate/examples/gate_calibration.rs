//! Example binary used by the calibration gate: runs `wordcraft-validate` over
//! every `.docx` in `crates/validate/corpus/calibration` and writes one JSON
//! report per fixture to the directory named by its first argument.

use std::{
    error::Error,
    fs, io,
    path::{Path, PathBuf},
};

fn main() -> Result<(), Box<dyn Error>> {
    let out = PathBuf::from(
        std::env::args_os().nth(1).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a calibration output directory"))?,
    );
    let corpus_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/calibration");
    for entry in fs::read_dir(corpus_dir)? {
        let entry = entry?;
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "docx") {
            let report = wordcraft_validate::validate_path(&path)?;
            let output = out.join(entry.file_name()).with_extension("json");
            fs::write(output, serde_json::to_vec_pretty(&report)?)?;
        }
    }
    Ok(())
}
