use std::fs;
use std::io;
use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::config::{FILTERS_DIR, SOURCES_DIR};
use crate::run::OUTPUT_FILE;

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
/// overwritten: apart from hidden entries, `dir` must be empty, and `.gitignore` is only added to.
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
    ignore_output_file(dir)
}

/// Makes git ignore the output file, if `dir` is a git repository. Every run rewrites that file,
/// and it holds raw log content, so it does not belong in the history.
fn ignore_output_file(dir: &Path) -> Result<()> {
    if !dir.join(".git").exists() {
        return Ok(());
    }
    let path = dir.join(".gitignore");
    let context = || format!("failed to update {}", path.display());
    let mut contents = match fs::read(&path) {
        Ok(contents) => contents,
        Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(err).with_context(context),
    };
    let ignored = contents
        .split(|byte| *byte == b'\n')
        .map(<[u8]>::trim_ascii)
        .any(|line| line.strip_prefix(b"/").unwrap_or(line) == OUTPUT_FILE.as_bytes());
    if !ignored {
        if !contents.is_empty() && !contents.ends_with(b"\n") {
            contents.push(b'\n');
        }
        // Anchored, so that it only matches the file that logsaw writes
        contents.extend_from_slice(format!("/{OUTPUT_FILE}\n").as_bytes());
        fs::write(&path, contents).with_context(context)?;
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

    fn gitignore(dir: &TempDir) -> String {
        fs::read_to_string(dir.path().join(".gitignore")).unwrap()
    }

    #[test]
    fn creates_layout_and_helpers() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join(".cache")).unwrap();
        fs::write(dir.path().join(".gitignore"), "target\n").unwrap();

        init(dir.path()).unwrap();

        assert_eq!(
            entries(dir.path()),
            [
                ".cache",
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
        // Not a git repository
        assert_eq!(gitignore(&dir), "target\n");
    }

    #[test]
    fn ignores_output_file_in_git_repository() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();

        init(dir.path()).unwrap();

        assert_eq!(gitignore(&dir), "/output.txt\n");
    }

    #[test]
    fn adds_output_file_to_existing_gitignore() {
        let dir = TempDir::new().unwrap();
        // A worktree or submodule has a `.git` file
        fs::write(dir.path().join(".git"), "gitdir: elsewhere\n").unwrap();
        fs::write(dir.path().join(".gitignore"), "*.swp\ntarget").unwrap();

        init(dir.path()).unwrap();

        assert_eq!(gitignore(&dir), "*.swp\ntarget\n/output.txt\n");
    }

    #[test]
    fn keeps_gitignore_that_ignores_output_file() {
        for existing in ["output.txt\n", "target\r\n/output.txt\r\n"] {
            let dir = TempDir::new().unwrap();
            fs::create_dir(dir.path().join(".git")).unwrap();
            fs::write(dir.path().join(".gitignore"), existing).unwrap();

            init(dir.path()).unwrap();

            assert_eq!(gitignore(&dir), existing);
        }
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
