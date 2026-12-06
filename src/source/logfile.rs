use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::iter;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::{Context, Result};
use flate2::read::MultiGzDecoder;
use serde::Deserialize;

use super::{Event, Events, Source};

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Glob that matches the log file along with its rotated copies.
    file_pattern: String,
}

/// Text log files, such as `/var/log/auth.log`, in which every line is one event. The event has
/// the line as its `line` field, and the path of the file as its `path` metadata.
pub struct Logfile {
    files: LogFiles,
}

impl Logfile {
    pub fn new(config: Config) -> Result<Self> {
        Ok(Self {
            files: LogFiles::new(config.file_pattern)?,
        })
    }
}

impl Source for Logfile {
    fn events(&self) -> Result<Events<'_>> {
        let events = self.files.lines()?.map(|line| {
            let Line { path, text } = line?;
            Ok(Event {
                fields: vec![(Cow::Borrowed("line"), text)],
                metadata: vec![(Cow::Borrowed("path"), path.to_string())],
            })
        });
        Ok(Box::new(events))
    }
}

/// A line of a log file.
pub struct Line {
    /// The path of the file, for display.
    pub path: Rc<str>,
    /// Without the line terminator.
    pub text: String,
}

/// The files that match a glob, read line by line. Files ending in `.gz` are decompressed.
pub struct LogFiles {
    file_pattern: String,
}

impl LogFiles {
    pub fn new(file_pattern: String) -> Result<Self> {
        glob::Pattern::new(&file_pattern)
            .with_context(|| format!("invalid file_pattern '{file_pattern}'"))?;
        Ok(Self { file_pattern })
    }

    /// Returns the lines of every matching file, starting with the least recently modified file.
    /// This puts the rotated copies of a log in chronological order, whichever naming scheme the
    /// rotation uses.
    pub fn lines(&self) -> Result<impl Iterator<Item = Result<Line>> + use<>> {
        let lines =
            self.files()?
                .into_iter()
                .flat_map(|path| -> Box<dyn Iterator<Item = Result<Line>>> {
                    match open(&path) {
                        Ok(reader) => Box::new(read_lines(reader, path)),
                        Err(err) => Box::new(iter::once(Err(err))),
                    }
                });
        Ok(lines)
    }

    fn files(&self) -> Result<Vec<PathBuf>> {
        let pattern = &self.file_pattern;
        let mut files = Vec::new();
        for path in
            glob::glob(pattern).with_context(|| format!("invalid file_pattern '{pattern}'"))?
        {
            let path = path.with_context(|| format!("failed to expand '{pattern}'"))?;
            let metadata = fs::metadata(&path)
                .with_context(|| format!("failed to inspect {}", path.display()))?;
            if metadata.is_file() {
                let modified = metadata
                    .modified()
                    .with_context(|| format!("failed to inspect {}", path.display()))?;
                files.push((modified, path));
            }
        }
        files.sort();
        Ok(files.into_iter().map(|(_, path)| path).collect())
    }
}

fn open(path: &Path) -> Result<Box<dyn BufRead>> {
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    if path.extension().is_some_and(|extension| extension == "gz") {
        Ok(Box::new(BufReader::new(MultiGzDecoder::new(file))))
    } else {
        Ok(Box::new(BufReader::new(file)))
    }
}

fn read_lines(reader: Box<dyn BufRead>, path: PathBuf) -> impl Iterator<Item = Result<Line>> {
    let display: Rc<str> = path.to_string_lossy().into();
    reader.split(b'\n').map(move |line| {
        let line = line.with_context(|| format!("failed to read {}", path.display()))?;
        // Logs are not guaranteed to be valid UTF-8, and a single bad line must not stop the run
        let text = String::from_utf8_lossy(&line).into_owned();
        Ok(Line {
            path: Rc::clone(&display),
            text,
        })
    })
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::time::{Duration, SystemTime};

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use tempfile::TempDir;

    use super::*;

    fn write(dir: &TempDir, name: &str, contents: &[u8], age: Duration) {
        let path = dir.path().join(name);
        if name.ends_with(".gz") {
            let mut encoder = GzEncoder::new(File::create(&path).unwrap(), Compression::default());
            encoder.write_all(contents).unwrap();
            encoder.finish().unwrap();
        } else {
            fs::write(&path, contents).unwrap();
        }
        let file = File::options().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - age).unwrap();
    }

    /// Returns each event as `<file name>: <line>`.
    fn messages(dir: &TempDir, pattern: &str) -> Vec<String> {
        let file_pattern = dir.path().join(pattern).to_str().unwrap().to_owned();
        let source = Logfile::new(Config { file_pattern }).unwrap();
        let prefix = format!("{}/", dir.path().display());
        source
            .events()
            .unwrap()
            .map(|event| {
                let event = event.unwrap();
                let [(field, line)] = &event.fields[..] else {
                    panic!("{event:?}")
                };
                let [(metadata, path)] = &event.metadata[..] else {
                    panic!("{event:?}")
                };
                assert_eq!((field.as_ref(), metadata.as_ref()), ("line", "path"));
                format!("{}: {line}", path.strip_prefix(&prefix).unwrap())
            })
            .collect()
    }

    #[test]
    fn reads_rotated_files_oldest_first() {
        let dir = TempDir::new().unwrap();
        write(&dir, "auth.log", b"four\nfive\n", Duration::ZERO);
        write(&dir, "auth.log.1", b"three\n", Duration::from_secs(3600));
        write(
            &dir,
            "auth.log.2.gz",
            b"one\ntwo\n",
            Duration::from_secs(7200),
        );
        write(&dir, "other.log", b"unrelated\n", Duration::ZERO);

        assert_eq!(
            messages(&dir, "auth.*"),
            [
                "auth.log.2.gz: one",
                "auth.log.2.gz: two",
                "auth.log.1: three",
                "auth.log: four",
                "auth.log: five"
            ]
        );
    }

    #[test]
    fn reads_final_line_without_newline() {
        let dir = TempDir::new().unwrap();
        write(&dir, "app.log", b"one\ntwo", Duration::ZERO);

        assert_eq!(messages(&dir, "app.log"), ["app.log: one", "app.log: two"]);
    }

    #[test]
    fn replaces_invalid_utf8() {
        let dir = TempDir::new().unwrap();
        write(&dir, "app.log", b"bad \xff byte\nnext\n", Duration::ZERO);

        assert_eq!(
            messages(&dir, "app.log"),
            ["app.log: bad \u{fffd} byte", "app.log: next"]
        );
    }

    #[test]
    fn skips_directories() {
        let dir = TempDir::new().unwrap();
        fs::create_dir(dir.path().join("app.d")).unwrap();
        write(&dir, "app.log", b"one\n", Duration::ZERO);

        assert_eq!(messages(&dir, "app.*"), ["app.log: one"]);
    }

    #[test]
    fn no_matching_files_yields_no_events() {
        let dir = TempDir::new().unwrap();

        assert!(messages(&dir, "missing.*").is_empty());
    }

    #[test]
    fn rejects_invalid_pattern() {
        let config = Config {
            file_pattern: "/var/log/[".to_owned(),
        };

        assert!(Logfile::new(config).is_err());
    }
}
