//! Desktop translation preview. Only an explicit launch option reads catalogs from disk.

use super::{Catalogs, I18N, LANGUAGES};
use craft::i18n::{Embedded, I18n};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::path::Path;

/// Install the preview before the first window or language lookup. Language handles are indices
/// into a single catalog shared by the app and Host, so it cannot change during the session.
pub fn preview_catalogs(root: &Path) -> io::Result<()> {
    let catalogs = load(root, super::CRAFT_I18N)?;
    I18N.set(catalogs).map_err(|_| io::Error::other("interface language already initialized"))
}

fn read(path: &Path, remaining: &mut u64) -> io::Result<Option<String>> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
        Ok(meta) if !meta.is_file() => return Err(io::Error::other("expected a regular catalog file")),
        Ok(_) => {}
    }
    let mut text = String::new();
    let limit = (*remaining).min(2 << 20);
    let bytes = fs::File::open(path)?.take(limit + 1).read_to_string(&mut text)?;
    if bytes as u64 > limit {
        return Err(io::Error::other("preview exceeds 2 MiB per file or 32 MiB in total"));
    }
    *remaining -= bytes as u64;
    Ok(Some(text))
}

fn load(root: &Path, embedded: &Embedded) -> io::Result<Catalogs> {
    let mut rows: BTreeMap<_, _> = embedded.iter().map(|&(code, common, app)| (code.to_owned(), (common.to_owned(), app.to_owned()))).collect();
    let mut codes: Vec<_> = LANGUAGES.iter().map(|l| l.code.to_owned()).collect();
    let mut remaining = 32 << 20;
    let mut found = false;
    for (i, entry) in fs::read_dir(root.join("locales"))?.enumerate() {
        if i >= 256 {
            return Err(io::Error::other("too many entries in locales"));
        }
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Some(app) = read(&entry.path().join("wordcraft.tsv"), &mut remaining)? else { continue };
        let code = entry.file_name().into_string().map_err(|_| io::Error::other("invalid locale folder name"))?;
        let language = code.split('-').next().unwrap_or_default();
        if !(2..=8).contains(&language.len())
            || !language.bytes().all(|b| b.is_ascii_lowercase())
            || code.len() > 63
            || !code.split('-').all(|s| (1..=8).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
            || matches!(code.as_str(), "auto" | "en" | "pseudo")
        {
            return Err(io::Error::other("expected a lowercase locale folder such as nb or pt-br"));
        }
        let row = rows.entry(code.clone()).or_default();
        if let Some(common) = read(&entry.path().join("common.tsv"), &mut remaining)? {
            row.0 = common;
        }
        row.1 = app;
        if !codes.contains(&code) {
            codes.push(code);
        }
        found = true;
    }
    if !found {
        return Err(io::Error::other("no locales/<language>/wordcraft.tsv found"));
    }
    // Directory enumeration order varies between file systems. Keep the built-in order first.
    if let Some(extra) = codes.get_mut(LANGUAGES.len()..) {
        extra.sort();
    }
    let offered: Vec<_> = codes.iter().map(String::as_str).collect();
    let (shared, problems) = I18n::from_owned(rows.into_iter().map(|(code, (common, app))| (code, common, app)), &offered);
    for problem in problems {
        log::warn!("interface catalogs: {problem}");
    }
    Ok(Catalogs { shared: shared.into(), codes })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_overrides_the_app_and_reloads_after_an_edit() {
        let root = craft_testkit::TempDir::new("translation-preview").unwrap();
        let dir = root.path().join("locales/nb");
        fs::create_dir_all(&dir).unwrap();
        let embedded: &Embedded = &[("nb", "\tOpen\tShared\n", "\tSave\tOriginal\n"), ("de", "", "\tSave\tOther\n")];
        let path = dir.join("wordcraft.tsv");
        fs::write(&path, "\tSave\tPreview\n").unwrap();
        let first = load(root.path(), embedded).unwrap().shared;
        let nb = first.from_code("nb").unwrap();
        assert_eq!(first.t(nb, "Save"), "Preview");
        assert_eq!(first.t(nb, "Open"), "Shared");
        assert_eq!(first.t(nb, "Close"), "Close");
        assert_eq!(first.t(first.from_code("de").unwrap(), "Save"), "Other");
        fs::write(&path, "\tSave\tRevised\n").unwrap();
        let next = load(root.path(), embedded).unwrap().shared;
        assert_eq!(next.t(next.from_code("nb").unwrap(), "Save"), "Revised");
        assert_eq!(first.t(nb, "Save"), "Preview");
    }

    #[test]
    fn preview_refuses_empty_checkouts_and_invalid_or_oversized_files() {
        let root = craft_testkit::TempDir::new("bad-translation-preview").unwrap();
        let dir = root.path().join("locales/nb");
        fs::create_dir_all(&dir).unwrap();
        assert!(load(root.path(), &[]).is_err());
        let path = dir.join("wordcraft.tsv");
        fs::write(&path, [0xff]).unwrap();
        assert!(load(root.path(), &[]).is_err());
        fs::write(&path, "\tOpen\tTest\n").unwrap();
        assert!(read(&path, &mut 4).is_err());
    }
}
