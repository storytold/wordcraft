//! Precompress Trunk modules only in the directory staged for the web zip.
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Write};
use std::path::Path;

pub fn stage(dir: &Path) -> Result<(), String> {
    let mut found = false;
    for entry in fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let entry = entry.map_err(|e| e.to_string())?;
        if entry.file_name().to_string_lossy().ends_with("_bg.wasm") && entry.file_type().map_err(|e| e.to_string())?.is_file() {
            let path = entry.path();
            sidecar(&path).map_err(|e| format!("compress {}: {e}", path.display()))?;
            found = true;
        }
    }
    if !found {
        return Err(format!("{} contains no *_bg.wasm module", dir.display()));
    }
    Ok(())
}

fn sidecar(module: &Path) -> io::Result<()> {
    let mut source = BufReader::new(File::open(module)?);
    let path = module.with_extension("wasm.br");
    let mut dest = BufWriter::new(File::create_new(&path)?);
    let params = brotli::enc::BrotliEncoderParams { quality: 11, ..Default::default() };
    let result = brotli::BrotliCompress(&mut source, &mut dest, &params).and_then(|_| dest.flush());
    if result.is_err() {
        drop(dest);
        let _ = fs::remove_file(path);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_trunk_modules_get_a_sidecar_and_the_original_bytes_survive() {
        let dir = std::env::temp_dir().join(format!("wordcraft-web-br-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("helper.wasm"), b"unrelated").unwrap();
        assert!(stage(&dir).is_err());
        let module = dir.join("site-123_bg.wasm");
        let bytes = b"module contents".repeat(512);
        fs::write(&module, &bytes).unwrap();
        stage(&dir).unwrap();
        let compressed = fs::read(dir.join("site-123_bg.wasm.br")).unwrap();
        let mut decoded = Vec::new();
        brotli::BrotliDecompress(&mut compressed.as_slice(), &mut decoded).unwrap();
        assert_eq!(decoded, bytes);
        assert_eq!(fs::read(module).unwrap(), bytes);
        assert!(!dir.join("helper.wasm.br").exists());
        fs::remove_dir_all(dir).unwrap();
    }
}
