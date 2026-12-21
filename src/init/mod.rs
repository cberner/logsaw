mod discover;

use std::fs;
use std::io;
use std::path::Path;

use anyhow::{Context, Result, ensure};

use crate::config::{FILTERS_DIR, SOURCES_DIR};
use crate::run::OUTPUT_DIR;
use crate::state::STATE_DIR;

pub use discover::{find_codex, offer as offer_source_discovery};

const HOSTS_DIR: &str = "hosts";
const REPORTS_DIR: &str = "reports";

/// The model that Codex runs with. The justfile template names it as well.
const CODEX_MODEL: &str = "gpt-6.3-astra";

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

/// Creates the layout of a logsaw directory, along with the Codex helpers, in `dir`. Apart from
/// hidden entries, `dir` must be empty, unless `force` is set. `force` is for updating an
/// existing directory: it overwrites the helpers, and keeps every other file. `.gitignore` is
/// only ever added to.
pub fn init(dir: &Path, force: bool) -> Result<()> {
    if !force {
        ensure_empty(dir)?;
    }
    for name in [
        SOURCES_DIR,
        FILTERS_DIR,
        HOSTS_DIR,
        REPORTS_DIR,
        OUTPUT_DIR,
        STATE_DIR,
    ] {
        let path = dir.join(name);
        create_dir(&path, force).with_context(|| format!("failed to create {}", path.display()))?;
    }
    for (name, contents) in TEMPLATES {
        let path = dir.join(name);
        fs::write(&path, contents)
            .with_context(|| format!("failed to create {}", path.display()))?;
    }
    ignore_output_dir(dir)
}

fn ensure_empty(dir: &Path) -> Result<()> {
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
        "{} is not empty: it contains {} (use --force to update an existing logsaw directory)",
        dir.display(),
        existing.join(", ")
    );
    Ok(())
}

/// Creates `path`. If `existing_ok`, a directory that already exists is accepted as well.
fn create_dir(path: &Path, existing_ok: bool) -> io::Result<()> {
    match fs::create_dir(path) {
        Err(err) if existing_ok && err.kind() == io::ErrorKind::AlreadyExists && path.is_dir() => {
            Ok(())
        }
        result => result,
    }
}

/// Makes git ignore the output directory, if `dir` is a git repository. Every run rewrites the
/// output, and it holds raw log content, so it does not belong in the history.
fn ignore_output_dir(dir: &Path) -> Result<()> {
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
        .any(|line| {
            let line = line.strip_prefix(b"/").unwrap_or(line);
            line.strip_suffix(b"/").unwrap_or(line) == OUTPUT_DIR.as_bytes()
        });
    if !ignored {
        if !contents.is_empty() && !contents.ends_with(b"\n") {
            contents.push(b'\n');
        }
        // Anchored, so that it only matches the directory that logsaw writes to
        contents.extend_from_slice(format!("/{OUTPUT_DIR}/\n").as_bytes());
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

        init(dir.path(), false).unwrap();

        assert_eq!(
            entries(dir.path()),
            [
                ".cache",
                ".gitignore",
                "codex_instructions.md",
                "expected",
                "hosts",
                "justfile",
                "output",
                "reports",
                "sources",
                "state",
            ]
        );
        for name in ["expected", "hosts", "output", "reports", "sources", "state"] {
            assert!(entries(&dir.path().join(name)).is_empty());
        }
        let justfile = fs::read_to_string(dir.path().join("justfile")).unwrap();
        assert!(justfile.contains("\nrun_with_codex "), "{justfile}");
        assert!(justfile.contains("\nmark:\n"), "{justfile}");
        let model = format!("codex exec \\\n            --model {CODEX_MODEL} \\\n");
        assert!(justfile.contains(&model), "{justfile}");
        // The justfile reads the line that the instructions tell Codex to begin a report with
        let instructions = fs::read_to_string(dir.path().join("codex_instructions.md")).unwrap();
        for line in ["# ALERT", "# No alert"] {
            assert!(
                instructions.contains(&format!("`{line}`")),
                "{instructions}"
            );
            assert!(justfile.contains(&format!("'{line}'")), "{justfile}");
        }
        // Not a git repository
        assert_eq!(gitignore(&dir), "target\n");
    }

    #[test]
    fn ignores_output_dir_in_git_repository() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();

        init(dir.path(), false).unwrap();

        assert_eq!(gitignore(&dir), "/output/\n");
    }

    #[test]
    fn adds_output_dir_to_existing_gitignore() {
        let dir = TempDir::new().unwrap();
        // A worktree or submodule has a `.git` file
        fs::write(dir.path().join(".git"), "gitdir: elsewhere\n").unwrap();
        fs::write(dir.path().join(".gitignore"), "*.swp\ntarget").unwrap();

        init(dir.path(), false).unwrap();

        assert_eq!(gitignore(&dir), "*.swp\ntarget\n/output/\n");
    }

    #[test]
    fn keeps_gitignore_that_ignores_output_dir() {
        for existing in ["output\n", "/output\n", "target\r\n/output/\r\n"] {
            let dir = TempDir::new().unwrap();
            fs::create_dir(dir.path().join(".git")).unwrap();
            fs::write(dir.path().join(".gitignore"), existing).unwrap();

            init(dir.path(), false).unwrap();

            assert_eq!(gitignore(&dir), existing);
        }
    }

    #[test]
    fn rejects_directory_that_is_not_empty() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("notes.txt"), "mine").unwrap();
        fs::create_dir(dir.path().join("expected")).unwrap();

        let err = init(dir.path(), false).unwrap_err();

        assert!(
            err.to_string()
                .contains("is not empty: it contains expected, notes.txt"),
            "{err}"
        );
        assert_eq!(entries(dir.path()), ["expected", "notes.txt"]);
    }

    #[test]
    fn force_updates_existing_directory() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join(".git")).unwrap();
        init(dir.path(), false).unwrap();
        fs::write(dir.path().join("justfile"), "outdated").unwrap();
        fs::write(dir.path().join("expected/cron.toml"), "mine").unwrap();
        fs::write(dir.path().join("notes.txt"), "mine").unwrap();
        fs::remove_dir(dir.path().join("output")).unwrap();

        init(dir.path(), true).unwrap();

        let justfile = fs::read_to_string(dir.path().join("justfile")).unwrap();
        assert_eq!(justfile, TEMPLATES[0].1);
        assert_eq!(
            fs::read_to_string(dir.path().join("expected/cron.toml")).unwrap(),
            "mine"
        );
        assert_eq!(
            fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
            "mine"
        );
        assert!(dir.path().join("output").is_dir());
        assert_eq!(gitignore(&dir), "/output/\n");
    }

    #[test]
    fn force_rejects_file_in_place_of_directory() {
        let dir = TempDir::new().unwrap();
        fs::write(dir.path().join("reports"), "mine").unwrap();

        let err = init(dir.path(), true).unwrap_err();

        assert!(err.to_string().contains("failed to create"), "{err}");
        assert_eq!(
            fs::read_to_string(dir.path().join("reports")).unwrap(),
            "mine"
        );
    }
}
