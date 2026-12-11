//! The position up to which each source has been reviewed.
//!
//! `state/<source>.toml` holds the marked position of a source, which a run starts after. A run
//! writes the position that it reached to `output/<source>.state.toml`, next to the output that
//! it belongs to, and `logsaw mark` promotes that to the state. Codex can write both
//! directories, so their content is untrusted, and since logsaw also runs outside the sandbox, an
//! existing file is removed rather than written through: it may be a link to a file elsewhere.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;

use crate::config::Config;
use crate::run::OUTPUT_DIR;
use crate::source::Source;

pub const STATE_DIR: &str = "state";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct State {
    position: String,
}

fn marked_path(config_dir: &Path, source: &str) -> PathBuf {
    config_dir.join(STATE_DIR).join(format!("{source}.toml"))
}

fn pending_path(config_dir: &Path, source: &str) -> PathBuf {
    config_dir
        .join(OUTPUT_DIR)
        .join(format!("{source}.state.toml"))
}

/// Returns the position in a state file, if the file exists.
fn read(path: &Path, source: &dyn Source) -> Result<Option<String>> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(err).with_context(|| format!("failed to read {}", path.display())),
    };
    let state: State =
        toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))?;
    source
        .check_position(&state.position)
        .with_context(|| format!("invalid position in {}", path.display()))?;
    Ok(Some(state.position))
}

fn write(path: &Path, position: &str) -> Result<()> {
    let context = || format!("failed to write {}", path.display());
    remove(path)?;
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(context)?;
    writeln!(file, "position = {}", toml_string(position)).with_context(context)
}

fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => {
            Err(err).with_context(|| format!("failed to remove {}", path.display()))
        }
        _ => Ok(()),
    }
}

fn toml_string(text: &str) -> String {
    let mut string = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => string.extend(['\\', c]),
            c if c.is_control() => string.push_str(&format!("\\u{:04X}", u32::from(c))),
            c => string.push(c),
        }
    }
    string.push('"');
    string
}

/// Returns the marked position of a source, which is where a run starts.
pub fn marked(config_dir: &Path, name: &str, source: &dyn Source) -> Result<Option<String>> {
    read(&marked_path(config_dir, name), source)
}

/// Removes the position that an earlier run reached, which belongs to the output of that run.
pub fn clear_pending(config_dir: &Path, name: &str) -> Result<()> {
    remove(&pending_path(config_dir, name))
}

/// Records the position that a run reached.
pub fn write_pending(config_dir: &Path, name: &str, position: &str) -> Result<()> {
    write(&pending_path(config_dir, name), position)
}

/// Marks sources as reviewed up to the position that the last run reached, and returns their
/// names. `sources` limits this to the named sources. With `position`, the one named source is
/// marked up to that position instead.
pub fn mark(config_dir: &Path, sources: &[String], position: Option<&str>) -> Result<Vec<String>> {
    let config = Config::load(config_dir)?;
    for name in sources {
        ensure!(
            config.sources.contains_key(name),
            "there is no source '{name}'"
        );
    }
    let mut positions = Vec::new();
    if let Some(position) = position {
        let [name] = sources else {
            bail!("a position belongs to one source: name that source");
        };
        config.sources[name]
            .check_position(position)
            .with_context(|| format!("invalid position for source '{name}'"))?;
        positions.push((name, position.to_owned()));
    } else {
        for (name, source) in &config.sources {
            if !sources.is_empty() && !sources.contains(name) {
                continue;
            }
            match read(&pending_path(config_dir, name), source.as_ref())? {
                Some(reached) => positions.push((name, reached)),
                None => ensure!(
                    sources.is_empty(),
                    "nothing to mark for source '{name}': `logsaw run` has to read it first"
                ),
            }
        }
        ensure!(
            !positions.is_empty(),
            "nothing to mark: `logsaw run` has to read the sources first"
        );
    }

    let state_dir = config_dir.join(STATE_DIR);
    fs::create_dir_all(&state_dir)
        .with_context(|| format!("failed to create {}", state_dir.display()))?;
    for (name, marked) in &positions {
        write(&marked_path(config_dir, name), marked)?;
        // What the last run reached is promoted, and stays available after an explicit position
        if position.is_none() {
            clear_pending(config_dir, name)?;
        }
    }
    Ok(positions
        .into_iter()
        .map(|(name, _)| name.clone())
        .collect())
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroUsize;

    use tempfile::TempDir;

    use super::*;
    use crate::run::run;

    fn write_file(dir: &TempDir, name: &str, contents: &str) {
        let path = dir.path().join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    fn read_file(dir: &TempDir, name: &str) -> String {
        fs::read_to_string(dir.path().join(name)).unwrap()
    }

    /// Adds a `logfile` source whose log holds the line `one`.
    fn logfile_source(dir: &TempDir, name: &str) {
        let log_path = dir.path().join(format!("logs/{name}.log"));
        write_file(dir, &format!("logs/{name}.log"), "one\n");
        write_file(
            dir,
            &format!("sources/{name}.toml"),
            &format!(
                "source_type = \"logfile\"\n[config]\nfile_pattern = '{}'\n",
                log_path.display()
            ),
        );
    }

    fn mark_all(dir: &TempDir) -> Result<Vec<String>> {
        mark(dir.path(), &[], None)
    }

    const ONE: &str = "position = \"4:0715adb46adb6c5f\"\n";

    #[test]
    fn promotes_positions_of_last_run() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app");
        logfile_source(&dir, "web");
        run(dir.path(), NonZeroUsize::MIN).unwrap();
        assert_eq!(read_file(&dir, "output/app.state.toml"), ONE);
        assert!(!dir.path().join("state").exists());

        assert_eq!(mark_all(&dir).unwrap(), ["app", "web"]);

        assert_eq!(read_file(&dir, "state/app.toml"), ONE);
        assert_eq!(read_file(&dir, "state/web.toml"), ONE);
        assert!(!dir.path().join("output/app.state.toml").exists());
        let err = mark_all(&dir).unwrap_err();
        assert!(err.to_string().contains("nothing to mark"), "{err}");
    }

    #[test]
    fn marks_named_sources_only() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app");
        logfile_source(&dir, "web");
        run(dir.path(), NonZeroUsize::MIN).unwrap();

        assert_eq!(
            mark(dir.path(), &["web".to_owned()], None).unwrap(),
            ["web"]
        );

        assert!(!dir.path().join("state/app.toml").exists());
        assert!(dir.path().join("output/app.state.toml").exists());
        let err = mark(dir.path(), &["web".to_owned()], None).unwrap_err();
        assert!(
            err.to_string().contains("nothing to mark for source 'web'"),
            "{err}"
        );
        let err = mark(dir.path(), &["missing".to_owned()], None).unwrap_err();
        assert!(err.to_string().contains("no source 'missing'"), "{err}");
    }

    #[test]
    fn marks_explicit_position() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app");
        logfile_source(&dir, "web");
        run(dir.path(), NonZeroUsize::MIN).unwrap();
        let app = ["app".to_owned()];

        let position = "2:089bdc07b544e7b2";
        assert_eq!(mark(dir.path(), &app, Some(position)).unwrap(), ["app"]);

        assert_eq!(
            read_file(&dir, "state/app.toml"),
            "position = \"2:089bdc07b544e7b2\"\n"
        );
        // What the last run reached can still be marked
        assert!(dir.path().join("output/app.state.toml").exists());

        let err = mark(dir.path(), &app, Some("\u{1b}[2Kbogus")).unwrap_err();
        let message = format!("{err:#}");
        assert!(
            message.contains("invalid position for source 'app'"),
            "{message}"
        );
        assert!(!message.contains("bogus"), "{message}");
        assert!(mark(dir.path(), &[], Some(position)).is_err());
        let both = ["app".to_owned(), "web".to_owned()];
        assert!(mark(dir.path(), &both, Some(position)).is_err());
    }

    #[test]
    fn rejects_invalid_state() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app");

        write_file(&dir, "state/app.toml", "position = \"s=1;i=2\"\n");
        let message = format!("{:#}", run(dir.path(), NonZeroUsize::MIN).err().unwrap());
        assert!(message.contains("invalid position in"), "{message}");
        assert!(message.contains("state/app.toml"), "{message}");
        // The run stops before it replaces the output
        assert!(!dir.path().join("output").exists());

        write_file(&dir, "state/app.toml", "position = 4\n");
        let message = format!("{:#}", run(dir.path(), NonZeroUsize::MIN).err().unwrap());
        assert!(message.contains("failed to parse"), "{message}");

        fs::remove_file(dir.path().join("state/app.toml")).unwrap();
        write_file(&dir, "output/app.state.toml", "position = \"bogus\"\n");
        let message = format!("{:#}", mark_all(&dir).unwrap_err());
        assert!(message.contains("output/app.state.toml"), "{message}");
        assert!(!dir.path().join("state/app.toml").exists());
    }

    #[cfg(unix)]
    #[test]
    fn replaces_link_instead_of_writing_through_it() {
        let dir = TempDir::new().unwrap();
        logfile_source(&dir, "app");
        write_file(&dir, "elsewhere.txt", "keep me\n");
        fs::create_dir(dir.path().join("state")).unwrap();
        fs::create_dir(dir.path().join("output")).unwrap();
        for link in ["state/app.toml", "output/app.state.toml"] {
            std::os::unix::fs::symlink(dir.path().join("elsewhere.txt"), dir.path().join(link))
                .unwrap();
        }

        // The link in state/ is not a valid state, and marking replaces it
        assert!(run(dir.path(), NonZeroUsize::MIN).is_err());
        mark(dir.path(), &["app".to_owned()], Some("2:089bdc07b544e7b2")).unwrap();
        run(dir.path(), NonZeroUsize::MIN).unwrap();
        mark_all(&dir).unwrap();

        assert_eq!(read_file(&dir, "state/app.toml"), ONE);
        assert!(!dir.path().join("state/app.toml").is_symlink());
        assert_eq!(read_file(&dir, "elsewhere.txt"), "keep me\n");
    }

    #[test]
    fn writes_position_as_toml_string() {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("state.toml");
        for position in [
            "s=1;i=2",
            "a \"quoted\" \\ value",
            "line\nbreak\u{1b}\u{7f}",
            "caf\u{e9}",
        ] {
            write(&path, position).unwrap();
            let state: State = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
            assert_eq!(state.position, position);
        }
    }
}
