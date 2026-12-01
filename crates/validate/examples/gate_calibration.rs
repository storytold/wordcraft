use std::{error::Error, fs, io, path::PathBuf};

fn main() -> Result<(), Box<dyn Error>> {
    let out = PathBuf::from(
        std::env::args_os().nth(1).ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "expected a calibration output directory"))?,
    );
    for entry in fs::read_dir("crates/validate/corpus/calibration")? {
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
