use std::borrow::Cow;
use std::fs::{self, File};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::vec;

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
    fn events(&self, start: Option<&str>) -> Result<Box<dyn Events + '_>> {
        Ok(Box::new(LogfileEvents(self.files.lines(start)?)))
    }

    fn check_position(&self, position: &str) -> Result<()> {
        check_position(position)
    }
}

struct LogfileEvents(Lines);

impl Iterator for LogfileEvents {
    type Item = Result<Event>;

    fn next(&mut self) -> Option<Self::Item> {
        let line = self.0.next()?;
        Some(line.map(|Line { path, text }| Event {
            fields: vec![(Cow::Borrowed("line"), text)],
            metadata: vec![(Cow::Borrowed("path"), path.to_string())],
        }))
    }
}

impl Events for LogfileEvents {
    fn reached(&self) -> Option<String> {
        self.0.reached()
    }
}

/// A line of a log file.
pub struct Line {
    /// The path of the file, for display.
    pub path: Rc<str>,
    /// Without the line terminator.
    pub text: String,
}

/// The start of a file that has been read: its length in bytes, after decompression, and the
/// checksum of those bytes.
///
/// The position of a set of log files is the prefix that has been read of each file. A file is
/// recognized by its content alone, since rotation renames, copies and compresses files: reading
/// continues after the longest known prefix that a file starts with, and a file that starts with
/// none is read from its beginning. A position that does not fit the files therefore repeats
/// events, rather than skipping them.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct Prefix {
    length: u64,
    checksum: u64,
}

impl Prefix {
    const EMPTY: Self = Self {
        length: 0,
        checksum: 0xcbf2_9ce4_8422_2325,
    };

    /// The checksum is 64 bit FNV-1a, which is stable between versions of logsaw. It guards
    /// against mistaking one file for another, not against a forged file: whoever can write a
    /// log can also remove lines from it.
    fn extend(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.checksum = (self.checksum ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3);
        }
        self.length += bytes.len() as u64;
    }
}

/// Parses a position: `<length>:<checksum>` for each prefix, separated by commas, with the
/// checksum as 16 hex digits. Returns the prefixes ordered by length. The error does not repeat
/// the position, which is untrusted.
fn parse_position(position: &str) -> Result<Vec<Prefix>> {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    let parse = |prefix: &str| {
        let (length, checksum) = prefix.split_once(':')?;
        let valid = digits(length)
            && checksum.len() == 16
            && checksum.bytes().all(|byte| byte.is_ascii_hexdigit());
        valid.then_some(Prefix {
            length: length.parse().ok()?,
            checksum: u64::from_str_radix(checksum, 16).ok()?,
        })
    };
    let mut prefixes = position
        .split(',')
        .map(parse)
        .collect::<Option<Vec<_>>>()
        .context("not a position of log files, which is a list of <length>:<checksum>")?;
    prefixes.sort_unstable();
    Ok(prefixes)
}

pub fn check_position(position: &str) -> Result<()> {
    parse_position(position).map(drop)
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

    /// Returns the lines of every matching file that follow the position `start`, starting with
    /// the least recently modified file. This puts the rotated copies of a log in chronological
    /// order, whichever naming scheme the rotation uses.
    pub fn lines(&self, start: Option<&str>) -> Result<Lines> {
        Ok(Lines {
            files: self.files()?.into_iter(),
            read: start.map(parse_position).transpose()?.unwrap_or_default(),
            current: None,
            reached: Vec::new(),
        })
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

/// The lines of a set of log files, which are opened one after the other.
pub struct Lines {
    files: vec::IntoIter<PathBuf>,
    /// The prefixes of the start position, ordered by length.
    read: Vec<Prefix>,
    current: Option<FileLines>,
    /// What has been read of each file that was read to its end.
    reached: Vec<Prefix>,
}

impl Lines {
    /// The position after the files that were read to their end, which is all of them once the
    /// iterator is exhausted. A file that is missing from it is read again from its beginning.
    pub fn reached(&self) -> Option<String> {
        let mut prefixes = self.reached.clone();
        prefixes.sort_unstable();
        prefixes.dedup();
        let prefixes: Vec<_> = prefixes
            .iter()
            .map(|prefix| format!("{}:{:016x}", prefix.length, prefix.checksum))
            .collect();
        (!prefixes.is_empty()).then(|| prefixes.join(","))
    }
}

impl Iterator for Lines {
    type Item = Result<Line>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(file) = &mut self.current {
                match file.next_line() {
                    Ok(Some(line)) => return Some(Ok(line)),
                    Ok(None) => {
                        if file.prefix.length > 0 {
                            self.reached.push(file.prefix);
                        }
                        self.current = None;
                    }
                    Err(err) => {
                        self.current = None;
                        return Some(Err(err));
                    }
                }
            }
            match FileLines::open(self.files.next()?, &self.read) {
                Ok(file) => self.current = Some(file),
                Err(err) => return Some(Err(err)),
            }
        }
    }
}

struct FileLines {
    reader: Box<dyn BufRead>,
    path: PathBuf,
    display: Rc<str>,
    /// What has been read of the file so far.
    prefix: Prefix,
}

impl FileLines {
    /// Opens a file at the end of the longest of the prefixes `read` that it starts with.
    fn open(path: PathBuf, read: &[Prefix]) -> Result<Self> {
        let mut candidates = read.to_vec();
        let (reader, prefix) = loop {
            let mut reader = open(&path)?;
            let (prefix, at_its_end) = longest_prefix(&mut reader, &candidates)
                .with_context(|| format!("failed to read {}", path.display()))?;
            if at_its_end {
                break (reader, prefix);
            }
            // The reader has moved past the prefix, so start over and stop there. If the file
            // changed in the meantime, it is read from its beginning
            candidates = if prefix == Prefix::EMPTY {
                Vec::new()
            } else {
                vec![prefix]
            };
        };
        Ok(Self {
            reader,
            display: path.to_string_lossy().into(),
            path,
            prefix,
        })
    }

    fn next_line(&mut self) -> Result<Option<Line>> {
        let mut line = Vec::new();
        self.reader
            .read_until(b'\n', &mut line)
            .with_context(|| format!("failed to read {}", self.path.display()))?;
        if line.is_empty() {
            return Ok(None);
        }
        self.prefix.extend(&line);
        if line.last() == Some(&b'\n') {
            line.pop();
        }
        // Logs are not guaranteed to be valid UTF-8, and a single bad line must not stop the run
        let text = String::from_utf8_lossy(&line).into_owned();
        Ok(Some(Line {
            path: Rc::clone(&self.display),
            text,
        }))
    }
}

/// Reads up to the longest of `candidates`, which are ordered by length, or to the end of the
/// content. Returns the longest candidate that the content starts with, and whether the reader
/// is at the end of it.
fn longest_prefix(reader: &mut dyn BufRead, candidates: &[Prefix]) -> Result<(Prefix, bool)> {
    let mut read = Prefix::EMPTY;
    let mut longest = Prefix::EMPTY;
    for candidate in candidates {
        while read.length < candidate.length {
            let buffer = reader.fill_buf()?;
            if buffer.is_empty() {
                return Ok((longest, longest == read));
            }
            let wanted = candidate.length - read.length;
            let length =
                usize::try_from(wanted).map_or(buffer.len(), |wanted| wanted.min(buffer.len()));
            read.extend(&buffer[..length]);
            reader.consume(length);
        }
        if read == *candidate {
            longest = read;
        }
    }
    Ok((longest, longest == read))
}

fn open(path: &Path) -> Result<Box<dyn BufRead>> {
    let file = File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    if path.extension().is_some_and(|extension| extension == "gz") {
        Ok(Box::new(BufReader::new(MultiGzDecoder::new(file))))
    } else {
        Ok(Box::new(BufReader::new(file)))
    }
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

    /// Returns each event after `start` as `<file name>: <line>`, and the position reached.
    fn read(dir: &TempDir, pattern: &str, start: Option<&str>) -> (Vec<String>, Option<String>) {
        let file_pattern = dir.path().join(pattern).to_str().unwrap().to_owned();
        let source = Logfile::new(Config { file_pattern }).unwrap();
        let prefix = format!("{}/", dir.path().display());
        let mut events = source.events(start).unwrap();
        let messages = events
            .by_ref()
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
            .collect();
        (messages, events.reached())
    }

    fn messages(dir: &TempDir, pattern: &str) -> Vec<String> {
        read(dir, pattern, None).0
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

    #[test]
    fn continues_after_position() {
        let dir = TempDir::new().unwrap();
        write(&dir, "app.log", b"one\ntwo\n", Duration::ZERO);

        let (messages, position) = read(&dir, "app.log", None);
        assert_eq!(messages, ["app.log: one", "app.log: two"]);
        let (messages, unchanged) = read(&dir, "app.log", position.as_deref());
        assert!(messages.is_empty(), "{messages:?}");
        assert_eq!(unchanged, position);

        write(&dir, "app.log", b"one\ntwo\nthree\n", Duration::ZERO);
        let (messages, moved) = read(&dir, "app.log", position.as_deref());
        assert_eq!(messages, ["app.log: three"]);
        assert_ne!(moved, position);
    }

    #[test]
    fn recognizes_rotated_and_compressed_files() {
        let dir = TempDir::new().unwrap();
        write(&dir, "app.log", b"one\ntwo\n", Duration::ZERO);
        let (_, position) = read(&dir, "app.*", None);

        // The log gained a line before it was rotated
        fs::remove_file(dir.path().join("app.log")).unwrap();
        write(
            &dir,
            "app.log.1",
            b"one\ntwo\nthree\n",
            Duration::from_secs(60),
        );
        write(&dir, "app.log", b"four\n", Duration::ZERO);
        let (messages, position) = read(&dir, "app.*", position.as_deref());
        assert_eq!(messages, ["app.log.1: three", "app.log: four"]);

        fs::remove_file(dir.path().join("app.log.1")).unwrap();
        write(
            &dir,
            "app.log.2.gz",
            b"one\ntwo\nthree\n",
            Duration::from_secs(120),
        );
        write(&dir, "app.log.1", b"four\nfive\n", Duration::from_secs(60));
        write(&dir, "app.log", b"six\n", Duration::ZERO);
        let (messages, _) = read(&dir, "app.*", position.as_deref());
        assert_eq!(messages, ["app.log.1: five", "app.log: six"]);
    }

    #[test]
    fn continues_each_file_of_several_logs() {
        let dir = TempDir::new().unwrap();
        write(&dir, "a.log", b"one\n", Duration::from_secs(60));
        write(&dir, "b.log", b"alpha\nbeta\n", Duration::ZERO);
        let (_, position) = read(&dir, "*.log", None);

        // a.log is now longer than what was read of b.log, which it does not start with
        write(&dir, "a.log", b"one\ntwo\nthree\n", Duration::from_secs(60));
        write(&dir, "b.log", b"alpha\nbeta\ngamma\n", Duration::ZERO);
        let (messages, _) = read(&dir, "*.log", position.as_deref());
        assert_eq!(messages, ["a.log: two", "a.log: three", "b.log: gamma"]);
    }

    #[test]
    fn reads_replaced_file_from_its_beginning() {
        let dir = TempDir::new().unwrap();
        write(&dir, "app.log", b"one\ntwo\n", Duration::ZERO);
        let (_, position) = read(&dir, "app.log", None);

        write(&dir, "app.log", b"uno\ndos\ntres\n", Duration::ZERO);
        let (messages, _) = read(&dir, "app.log", position.as_deref());
        assert_eq!(messages, ["app.log: uno", "app.log: dos", "app.log: tres"]);

        write(&dir, "app.log", b"one\n", Duration::ZERO);
        let (messages, _) = read(&dir, "app.log", position.as_deref());
        assert_eq!(messages, ["app.log: one"]);
    }

    #[test]
    fn continues_within_unfinished_line() {
        let dir = TempDir::new().unwrap();
        write(&dir, "app.log", b"one\ntw", Duration::ZERO);
        let (messages, position) = read(&dir, "app.log", None);
        assert_eq!(messages, ["app.log: one", "app.log: tw"]);

        write(&dir, "app.log", b"one\ntwo\nthree\n", Duration::ZERO);
        let (messages, _) = read(&dir, "app.log", position.as_deref());
        assert_eq!(messages, ["app.log: o", "app.log: three"]);
    }

    #[test]
    fn position_lists_each_content_once() {
        let dir = TempDir::new().unwrap();
        assert_eq!(read(&dir, "*.log", None).1, None);

        write(&dir, "empty.log", b"", Duration::ZERO);
        assert_eq!(read(&dir, "*.log", None).1, None);

        write(&dir, "a.log", b"one\n", Duration::ZERO);
        write(&dir, "copy.log", b"one\n", Duration::ZERO);
        write(&dir, "b.log", b"a\n", Duration::ZERO);
        assert_eq!(
            read(&dir, "*.log", None).1.unwrap(),
            "2:089bdc07b544e7b2,4:0715adb46adb6c5f"
        );
    }

    #[test]
    fn rejects_invalid_position() {
        let dir = TempDir::new().unwrap();
        let file_pattern = dir.path().join("app.log").to_str().unwrap().to_owned();
        let source = Logfile::new(Config { file_pattern }).unwrap();

        for position in [
            "4:0715adb46adb6c5f",
            "4:0715ADB46ADB6C5F,0:0000000000000000",
        ] {
            assert!(source.check_position(position).is_ok(), "{position}");
            assert!(source.events(Some(position)).is_ok(), "{position}");
        }
        for position in [
            "",
            "4",
            "4:",
            "4:0715adb46adb6c5",
            "4:0715adb46adb6c5f,",
            "+4:0715adb46adb6c5f",
            "4:+715adb46adb6c5f",
            "99999999999999999999:0715adb46adb6c5f",
            "s=1;i=2",
        ] {
            assert!(source.check_position(position).is_err(), "{position}");
            assert!(source.events(Some(position)).is_err(), "{position}");
        }
    }
}
