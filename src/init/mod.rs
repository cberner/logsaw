use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::config::{FILTERS_DIR, SOURCES_DIR};

const HOSTS_DIR: &str = "hosts";
const REPORTS_DIR: &str = "reports";

/// The helpers that run Codex as the security analyst, as the path in the initialized directory
/// and the contents. The `codex exec` flags in the justfile are the sandbox that isolates Codex
/// from the host, and are the part to review most carefully when changing any of these.
const TEMPLATES: &[(&str, &str)] = &[
    ("justfile", include_str!("templates/justfile")),
    (
        "codex_instructions.md",
        include_str!("templates/codex_instructions.md"),
    ),
];

/// Creates the layout of a logsaw directory, along with the Codex helpers, in `dir`. Nothing is
/// overwritten: apart from hidden entries, `dir` must be empty.
pub fn init(dir: &Path) -> Result<()> {
    let context = || format!("failed to read directory {}", dir.display());
    let mut existing = Vec::new();
    for entry in fs::read_dir(dir).with_context(context)? {
        let name = entry.with_context(context)?.file_name();
        if !name.as_encoded_bytes().starts_with(b".") {
            existing.push(name.to_string_lossy().into_owned());
        }
    }
    existing.sort();
    ensure!(
        existing.is_empty(),
        "{} is not empty: it contains {}",
        dir.display(),
        existing.join(", ")
    );

    for name in [SOURCES_DIR, FILTERS_DIR, HOSTS_DIR, REPORTS_DIR] {
        let path = dir.join(name);
        fs::create_dir(&path).with_context(|| format!("failed to create {}", path.display()))?;
    }
    for (name, contents) in TEMPLATES {
        let path = dir.join(name);
        fs::write(&path, contents)
            .with_context(|| format!("failed to create {}", path.display()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    fn entries(dir: &Path) -> Vec<String> {
        let mut entries: Vec<_> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        entries.sort();
        entries
    }

    #[test]
    fn creates_layout_and_helpers() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        fs::write(dir.path().join(".gitignore"), "output.txt\n").unwrap();

        init(dir.path()).unwrap();

        assert_eq!(
            entries(dir.path()),
            [
                ".git",
                ".gitignore",
                "codex_instructions.md",
                "expected",
                "hosts",
                "justfile",
                "reports",
                "sources",
            ]
        );
        for name in ["expected", "hosts", "reports", "sources"] {
            assert!(entries(&dir.path().join(name)).is_empty());
        }
        let justfile = fs::read_to_string(dir.path().join("justfile")).unwrap();
        assert!(justfile.contains("\nrun_with_codex:\n"), "{justfile}");
    }

    #[test]
    fn rejects_directory_that_is_not_empty() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("notes.txt"), "mine").unwrap();
        fs::create_dir(dir.path().join("expected")).unwrap();

        let err = init(dir.path()).unwrap_err();

        assert!(
            err.to_string()
                .ends_with("is not empty: it contains expected, notes.txt"),
            "{err}"
        );
        assert_eq!(entries(dir.path()), ["expected", "notes.txt"]);
    }
}
