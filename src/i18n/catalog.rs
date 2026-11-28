//! Turning a directory of `.po` files into a gettext locale tree.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};

use super::{mo, po};

/// The result of [`compile_catalogs`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CompiledCatalogs {
    /// Directory to pass to `bindtextdomain`.
    pub locale_dir: PathBuf,
    /// Languages found, e.g. `["de", "zh_TW"]`.
    pub languages: Vec<String>,
}

/// Compiles `<source>/<lang>.po` (or `<source>/<lang>/LC_MESSAGES/*.po`) into
/// `<target>/<hash>/<lang>/LC_MESSAGES/<domain>.mo`, where `<hash>` names the compiled
/// content. gettext maps `.mo` files into memory and keeps them: a file rewritten in place
/// would change (or shrink) under it and crash the process on the next lookup, and a file
/// it already read would never be read again. So new translations go into a directory of
/// their own, written whole and renamed into place, and older ones are removed (unlinking
/// leaves the mappings intact).
pub fn compile_catalogs(
    source: &Path,
    target: &Path,
    domain: &str,
) -> io::Result<CompiledCatalogs> {
    let mut catalogs = Vec::new();
    for entry in std::fs::read_dir(source)? {
        let path = entry?.path();
        let (language, po_file) = if path.extension().is_some_and(|e| e == "po") {
            let Some(stem) = path.file_stem() else { continue };
            (stem.to_string_lossy().into_owned(), path.clone())
        } else if path.is_dir() {
            let messages = path.join("LC_MESSAGES");
            let Some(po_file) = std::fs::read_dir(&messages)
                .into_iter()
                .flatten()
                .flatten()
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|e| e == "po"))
            else {
                continue;
            };
            (path.file_name().unwrap_or_default().to_string_lossy().into_owned(), po_file)
        } else {
            continue;
        };
        let messages = po::parse_po(&std::fs::read_to_string(&po_file)?);
        catalogs.push((language, mo::write_mo(&messages)));
    }
    catalogs.sort();

    let mut hasher = DefaultHasher::new();
    catalogs.hash(&mut hasher);
    let name = format!("{:016x}", hasher.finish());
    let locale_dir = target.join(&name);
    if !locale_dir.is_dir() {
        let partial = target.join(format!("{name}.{}.part", std::process::id()));
        let _ = std::fs::remove_dir_all(&partial);
        for (language, mo) in &catalogs {
            let out_dir = partial.join(language).join("LC_MESSAGES");
            std::fs::create_dir_all(&out_dir)?;
            std::fs::write(out_dir.join(format!("{domain}.mo")), mo)?;
        }
        std::fs::create_dir_all(&partial)?;
        std::fs::rename(&partial, &locale_dir)?;
    }
    for entry in std::fs::read_dir(target)?.flatten() {
        if entry.file_name() != name.as_str() {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
    Ok(CompiledCatalogs { locale_dir, languages: catalogs.into_iter().map(|(l, _)| l).collect() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiles_both_layouts() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        std::fs::write(source.path().join("de.po"), "msgid \"Hi\"\nmsgstr \"Hallo\"\n").unwrap();
        let nested = source.path().join("zh_TW/LC_MESSAGES");
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::write(nested.join("shell.po"), "msgid \"Hi\"\nmsgstr \"你好\"\n").unwrap();
        std::fs::write(source.path().join("README"), "ignored").unwrap();

        let compiled = compile_catalogs(source.path(), target.path(), "slintlu").unwrap();
        assert_eq!(compiled.languages, vec!["de", "zh_TW"]);
        assert!(compiled.locale_dir.join("de/LC_MESSAGES/slintlu.mo").is_file());
        assert!(compiled.locale_dir.join("zh_TW/LC_MESSAGES/slintlu.mo").is_file());
    }

    #[test]
    fn changed_translations_get_a_new_directory_and_old_ones_go() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        std::fs::write(source.path().join("de.po"), "msgid \"Hi\"\nmsgstr \"Hallo\"\n").unwrap();
        let first = compile_catalogs(source.path(), target.path(), "slintlu").unwrap();
        // The same content keeps its directory (and gettext's mapping of it).
        assert_eq!(compile_catalogs(source.path(), target.path(), "slintlu").unwrap(), first);
        std::fs::write(source.path().join("de.po"), "msgid \"Hi\"\nmsgstr \"Servus\"\n").unwrap();
        let second = compile_catalogs(source.path(), target.path(), "slintlu").unwrap();
        assert_ne!(first.locale_dir, second.locale_dir);
        assert!(!first.locale_dir.exists());
        assert_eq!(std::fs::read_dir(target.path()).unwrap().count(), 1);
    }
}
