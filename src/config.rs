use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use serde::de::DeserializeOwned;

use crate::filter::Filter;
use crate::source::{Source, SourceConfig};

pub const SOURCES_DIR: &str = "sources";
pub const FILTERS_DIR: &str = "expected";

/// The validated contents of a configuration directory.
pub struct Config {
    /// Keyed by source name, which is the file stem of the source's file in `sources/`.
    pub sources: BTreeMap<String, Box<dyn Source>>,
    /// Sorted by id. Every filter refers to an entry of `sources`.
    pub filters: Vec<Filter>,
}

impl Config {
    pub fn load(dir: &Path) -> Result<Self> {
        let sources_dir = dir.join(SOURCES_DIR);
        let mut sources = BTreeMap::new();
        for path in toml_files(&sources_dir)? {
            let name = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .with_context(|| format!("{} has a non UTF-8 name", path.display()))?;
            let source = parse::<SourceConfig>(&path)?
                .build()
                .with_context(|| format!("invalid source in {}", path.display()))?;
            sources.insert(name.to_owned(), source);
        }
        ensure!(
            !sources.is_empty(),
            "no sources are configured in {}",
            sources_dir.display()
        );

        // A new configuration has no filters yet, so the directory is optional
        let filters_dir = dir.join(FILTERS_DIR);
        let filter_files = if filters_dir.exists() {
            toml_files(&filters_dir)?
        } else {
            Vec::new()
        };
        let mut filters = Vec::new();
        let mut ids = HashSet::new();
        for path in filter_files {
            let filter = Filter::new(parse(&path)?)
                .with_context(|| format!("invalid filter in {}", path.display()))?;
            ensure!(
                sources.contains_key(filter.source()),
                "filter '{}' in {} refers to unknown source '{}'",
                filter.id(),
                path.display(),
                filter.source()
            );
            ensure!(
                ids.insert(filter.id().to_owned()),
                "filter id '{}' in {} is already in use",
                filter.id(),
                path.display()
            );
            filters.push(filter);
        }
        filters.sort_by(|a, b| a.id().cmp(b.id()));

        Ok(Self { sources, filters })
    }
}

/// Returns the `.toml` files directly inside `dir`, sorted by path.
fn toml_files(dir: &Path) -> Result<Vec<PathBuf>> {
    let context = || format!("failed to read directory {}", dir.display());
    let mut files = Vec::new();
    for entry in fs::read_dir(dir).with_context(context)? {
        let path = entry.with_context(context)?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "toml")
            && path.is_file()
        {
            files.push(path);
        }
    }
    files.sort();
    Ok(files)
}

fn parse<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let text =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const SOURCE: &str =
        "source_type = \"logfile\"\n[config]\nfile_pattern = \"/var/log/auth.*\"\n";

    fn config_dir(files: &[(&str, &str)]) -> TempDir {
        let dir = TempDir::new().unwrap();
        for (name, contents) in files {
            let path = dir.path().join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }
        dir
    }

    fn filter(id: &str, source: &str) -> String {
        format!("id = \"{id}\"\nsource = \"{source}\"\nreason = \"r\"\n[field]\nline = 'a'\n")
    }

    fn load_error(files: &[(&str, &str)]) -> String {
        let dir = config_dir(files);
        let err = Config::load(dir.path()).err().expect("load should fail");
        format!("{err:#}")
    }

    #[test]
    fn loads_sources_and_filters() {
        let dir = config_dir(&[
            ("sources/auth.toml", SOURCE),
            ("sources/web.toml", SOURCE),
            ("sources/notes.txt", "not a source"),
            ("expected/b.toml", &filter("alpha", "web")),
            ("expected/a.toml", &filter("beta", "auth")),
            ("expected/a.toml.bak", "not a filter"),
        ]);

        let config = Config::load(dir.path()).unwrap();

        assert_eq!(config.sources.keys().collect::<Vec<_>>(), ["auth", "web"]);
        let filters: Vec<_> = config
            .filters
            .iter()
            .map(|filter| (filter.id(), filter.source()))
            .collect();
        assert_eq!(filters, [("alpha", "web"), ("beta", "auth")]);
    }

    #[test]
    fn filters_directory_is_optional() {
        let dir = config_dir(&[("sources/auth.toml", SOURCE)]);

        let config = Config::load(dir.path()).unwrap();

        assert!(config.filters.is_empty());
    }

    #[test]
    fn loads_sources_with_optional_config() {
        let dir = config_dir(&[
            ("sources/journal.toml", "source_type = \"journalctl\"\n"),
            ("sources/audit.toml", "source_type = \"auditd\"\n"),
            (
                "sources/ssh.toml",
                "source_type = \"journalctl\"\n\n[config]\n\
                 directory = \"/var/log/journal\"\n\
                 matches = [\"_SYSTEMD_UNIT=ssh.service\"]\n\
                 metadata_fields = [\"_AUDIT_LOGINUID\"]\n",
            ),
        ]);

        let config = Config::load(dir.path()).unwrap();

        assert_eq!(
            config.sources.keys().collect::<Vec<_>>(),
            ["audit", "journal", "ssh"]
        );
    }

    #[test]
    fn rejects_missing_sources() {
        assert!(load_error(&[]).contains("failed to read directory"));
        assert!(load_error(&[("sources/notes.txt", "")]).contains("no sources are configured"));
    }

    #[test]
    fn rejects_invalid_sources() {
        let cases = [
            ("source_type = \"carrier_pigeon\"\n", "unknown variant"),
            (
                "source_type = \"logfile\"\n",
                "missing field `file_pattern`",
            ),
            (
                "source_type = \"logfile\"\n[config]\nfile_pattern = \"a\"\nfoo = 1\n",
                "unknown field `foo`",
            ),
            (
                "source_type = \"logfile\"\nfoo = 1\n[config]\nfile_pattern = \"a\"\n",
                "unknown field `foo`, expected `source_type` or `config`",
            ),
            (
                "source_type = \"logfile\"\n[config]\nfile_pattern = \"[\"\n",
                "invalid file_pattern",
            ),
            (
                "source_type = \"journalctl\"\n[config]\nmatches = [\"--since=today\"]\n",
                "invalid match '--since=today'",
            ),
            (
                "source_type = \"journalctl\"\n[config]\nmetadata_fields = [\"message\"]\n",
                "invalid metadata field name 'message'",
            ),
            (
                "source_type = \"journalctl\"\n[config]\nunit = \"ssh\"\n",
                "unknown field `unit`",
            ),
            (
                "source_type = \"auditd\"\n[config]\nmetadata_fields = [\"tty\"]\n",
                "invalid metadata field name 'tty'",
            ),
        ];
        for (source, expected) in cases {
            let err = load_error(&[("sources/auth.toml", source)]);
            assert!(err.contains(expected), "{err}");
            assert!(err.contains("auth.toml"), "{err}");
        }
    }

    #[test]
    fn rejects_invalid_filters() {
        let unknown_field = format!("colour = \"red\"\n{}", filter("a", "auth"));
        let cases = [
            (filter("a", "missing"), "unknown source 'missing'"),
            (unknown_field, "unknown field `colour`"),
            ("id = \"a\"\n".to_owned(), "missing field"),
        ];
        for (contents, expected) in cases {
            let err = load_error(&[
                ("sources/auth.toml", SOURCE),
                ("expected/a.toml", &contents),
            ]);
            assert!(err.contains(expected), "{err}");
            assert!(err.contains("a.toml"), "{err}");
        }
    }

    #[test]
    fn rejects_duplicate_filter_ids() {
        let err = load_error(&[
            ("sources/auth.toml", SOURCE),
            ("expected/a.toml", &filter("same", "auth")),
            ("expected/b.toml", &filter("same", "auth")),
        ]);

        assert!(err.contains("filter id 'same'"), "{err}");
        assert!(err.contains("b.toml"), "{err}");
    }
}
