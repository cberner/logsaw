//! Has Codex propose log sources for `sources/`, and asks the user about each proposal.
//!
//! Codex reads the host, which includes untrusted log content, so it runs in the same kind of
//! sandbox as the `run_with_codex` helper. Its only writable directory is a private temporary
//! directory, and nothing that it writes reaches `sources/` without the user's approval.

use std::env;
use std::ffi::OsStr;
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use tempfile::TempDir;

use super::CODEX_MODEL;
use crate::config::SOURCES_DIR;
use crate::help;
use crate::source::SourceConfig;

const INSTRUCTIONS: &str = include_str!("templates/discover_sources.md");

/// Proposals larger than this are not shown, so that they cannot flood the terminal.
const MAX_PROPOSAL_BYTES: u64 = 16 * 1024;

/// Returns the absolute path of the `codex` executable on the `PATH`, if there is one.
pub fn find_codex() -> Option<PathBuf> {
    find_in_path(&env::var_os("PATH")?)
}

fn find_in_path(path: &OsStr) -> Option<PathBuf> {
    // Relative entries are skipped: Codex is started in a different working directory
    env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join("codex"))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Asks the user whether Codex should propose sources, and if so runs it and reviews its
/// proposals with the user. Returns the number of sources that were added.
pub fn offer(
    codex: &Path,
    config_dir: &Path,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<usize> {
    writeln!(
        output,
        "\nCodex is installed. It can look for the logs on this host and propose a source for\n\
         each log that sources/ does not cover yet. It runs in its sandbox: it can read every\n\
         file that you can read, but it can only write to a temporary directory, and it has no\n\
         network access. You review each proposal before it is added."
    )?;
    if !confirm("Have Codex propose log sources?", input, output)? {
        return Ok(0);
    }
    writeln!(output, "Running Codex. This can take several minutes...")?;
    output.flush()?;
    let proposals = run_codex(codex, config_dir)?;
    review(
        &proposals.path().join(PROPOSALS_DIR),
        config_dir,
        input,
        output,
    )
}

/// Codex's working directory inside the temporary directory. Its log is kept next to it, out of
/// its reach.
const PROPOSALS_DIR: &str = "proposed";
const LOG_FILE: &str = "codex.log";

/// Runs Codex in a new temporary directory, and returns that directory, whose `PROPOSALS_DIR`
/// then holds the proposed source files.
/// The instructions for Codex, with the reference of the source types of this version of logsaw.
fn instructions(sources_dir: &Path) -> String {
    // Its headings move two levels down, below the heading of the reference
    let mut reference = String::new();
    let mut in_code = false;
    for line in help::Topic::Sources.text().lines() {
        in_code ^= line.starts_with("```");
        if !in_code && line.starts_with('#') {
            reference.push_str("##");
        }
        reference.push_str(line);
        reference.push('\n');
    }
    INSTRUCTIONS
        .replace("{SOURCES_DIR}", &sources_dir.display().to_string())
        .replace("{SOURCE_TYPES}", &reference)
}

fn run_codex(codex: &Path, config_dir: &Path) -> Result<TempDir> {
    // Codex only warns when its sandbox does not work, so check it first (see the justfile)
    let status = Command::new(codex)
        .args(["sandbox", "--", "true"])
        .stdin(Stdio::null())
        .status()
        .with_context(|| format!("failed to run {}", codex.display()))?;
    ensure!(
        status.success(),
        "the sandbox of Codex does not work: `codex sandbox -- true` failed ({status})"
    );

    let temp_dir = TempDir::with_prefix("logsaw-sources-")
        .context("failed to create a temporary directory")?;
    let workspace = temp_dir.path().join(PROPOSALS_DIR);
    fs::create_dir(&workspace)
        .with_context(|| format!("failed to create {}", workspace.display()))?;
    let log_path = temp_dir.path().join(LOG_FILE);
    // Codex's output can quote log content, which is untrusted, so it does not go to the terminal
    let log = File::create(&log_path)
        .with_context(|| format!("failed to create {}", log_path.display()))?;
    let sources_dir = config_dir.join(SOURCES_DIR);
    let instructions = instructions(&sources_dir);

    // The sandbox flags mirror those of the run_with_codex helper, which explains each of them.
    // The working directory is the only writable one
    let mut child = Command::new(codex)
        .current_dir(&workspace)
        .args([
            "exec",
            "--model",
            CODEX_MODEL,
            "--skip-git-repo-check",
            "--ignore-user-config",
            "--ignore-rules",
            "--sandbox",
            "workspace-write",
            "-c",
            "approval_policy=never",
            "-c",
            "sandbox_workspace_write.network_access=false",
            "-c",
            "sandbox_workspace_write.exclude_slash_tmp=true",
            "-c",
            "sandbox_workspace_write.exclude_tmpdir_env_var=true",
            "-c",
            "web_search=disabled",
            "-c",
            "features.apps=false",
            "-c",
            "project_doc_max_bytes=0",
            "-",
        ])
        .stdin(Stdio::piped())
        .stdout(
            log.try_clone()
                .context("failed to duplicate the log file")?,
        )
        .stderr(log)
        .spawn()
        .with_context(|| format!("failed to run {}", codex.display()))?;
    let mut stdin = child.stdin.take().expect("stdin is piped");
    let written = stdin.write_all(instructions.as_bytes());
    drop(stdin);
    let status = child.wait().context("failed to wait for Codex")?;
    if !status.success() || written.is_err() {
        let dir = temp_dir.keep();
        bail!(
            "Codex failed ({status}). Its output is in {}",
            dir.join(LOG_FILE).display()
        );
    }
    Ok(temp_dir)
}

/// Shows each proposal in `proposals` to the user, and copies those that they accept to
/// `sources/`. Returns the number of sources that were added.
fn review(
    proposals: &Path,
    config_dir: &Path,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<usize> {
    let context = || format!("failed to read directory {}", proposals.display());
    let mut entries = Vec::new();
    for entry in fs::read_dir(proposals).with_context(context)? {
        entries.push(entry.with_context(context)?.path());
    }
    entries.sort();

    let sources_dir = config_dir.join(SOURCES_DIR);
    let mut added = 0;
    for path in &entries {
        // The name and contents were written by Codex, so they are escaped or validated before
        // they are printed
        let file_name = path.file_name().unwrap_or_default().to_string_lossy();
        let proposal = match load_proposal(path) {
            Ok(proposal) => proposal,
            Err(err) => {
                writeln!(output, "\nSkipping {:?}: {err:#}", file_name)?;
                continue;
            }
        };
        let destination = sources_dir.join(format!("{}.toml", proposal.name));
        if destination.exists() {
            writeln!(
                output,
                "\nSkipping source '{}': sources/{}.toml exists already",
                proposal.name, proposal.name
            )?;
            continue;
        }
        writeln!(
            output,
            "\nProposed source '{}' (sources/{}.toml):\n",
            proposal.name, proposal.name
        )?;
        for line in proposal.contents.lines() {
            if line.is_empty() {
                writeln!(output)?;
            } else {
                writeln!(output, "    {line}")?;
            }
        }
        writeln!(output)?;
        if !confirm("Add this source?", input, output)? {
            continue;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
            .with_context(|| format!("failed to create {}", destination.display()))?;
        file.write_all(proposal.contents.as_bytes())
            .with_context(|| format!("failed to write {}", destination.display()))?;
        added += 1;
    }

    if entries.is_empty() {
        writeln!(output, "\nCodex did not propose any sources.")?;
    } else {
        let proposed = entries.len();
        writeln!(
            output,
            "\nAdded {added} of {proposed} proposed sources to sources/."
        )?;
    }
    Ok(added)
}

struct Proposal {
    name: String,
    contents: String,
}

/// Reads and validates a proposed source file.
fn load_proposal(path: &Path) -> Result<Proposal> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(".toml"))
        .context("not a .toml file")?;
    ensure!(
        !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_'),
        "the name may only contain letters, digits, '-' and '_'"
    );
    // Does not follow symlinks, so that a link cannot pull in another file
    let metadata = fs::symlink_metadata(path).context("failed to inspect it")?;
    ensure!(metadata.is_file(), "not a regular file");
    ensure!(
        metadata.len() <= MAX_PROPOSAL_BYTES,
        "larger than {MAX_PROPOSAL_BYTES} bytes"
    );
    let contents = fs::read_to_string(path).context("failed to read it")?;
    // Rules out terminal escape sequences and characters that display deceptively
    ensure!(
        contents
            .bytes()
            .all(|byte| byte == b'\n' || byte == b'\t' || (b' '..=b'~').contains(&byte)),
        "contains characters other than printable ASCII"
    );
    toml::from_str::<SourceConfig>(&contents)
        .context("not a valid source")?
        .build()
        .context("not a valid source")?;
    Ok(Proposal {
        name: name.to_owned(),
        contents,
    })
}

/// Asks a yes/no question, which defaults to no.
fn confirm(question: &str, input: &mut impl BufRead, output: &mut impl Write) -> Result<bool> {
    write!(output, "{question} [y/N] ")?;
    output.flush()?;
    let mut answer = String::new();
    if input.read_line(&mut answer)? == 0 {
        // End of input
        writeln!(output)?;
        return Ok(false);
    }
    Ok(matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes"
    ))
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    const SOURCE: &str = "# Authentication\nsource_type = \"logfile\"\n\n[config]\nfile_pattern = \"/var/log/auth.log*\"\n";

    fn write(path: &Path, contents: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, contents).unwrap();
    }

    #[cfg(unix)]
    fn write_executable(path: &Path, contents: &str) {
        use std::os::unix::fs::PermissionsExt;
        write(path, contents);
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Writes a stand-in for Codex, and returns a guard to hold while it runs. A process that
    /// another test starts in the meantime would inherit the script while it is open for
    /// writing, and Linux refuses to run such a file.
    #[cfg(unix)]
    fn write_stub(path: &Path, contents: &str) -> std::sync::MutexGuard<'static, ()> {
        static RUNS_STUB: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let guard = RUNS_STUB
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        write_executable(path, contents);
        guard
    }

    fn review_with(proposals: &Path, config_dir: &Path, answers: &str) -> (usize, String) {
        let mut output = Vec::new();
        let added = review(
            proposals,
            config_dir,
            &mut Cursor::new(answers.as_bytes()),
            &mut output,
        )
        .unwrap();
        (added, String::from_utf8(output).unwrap())
    }

    #[cfg(unix)]
    #[test]
    fn finds_executable_codex_on_path() {
        let dir = TempDir::new().unwrap();
        let first = dir.path().join("first");
        let second = dir.path().join("second");
        write(&first.join("codex"), "not executable");
        write_executable(&second.join("codex"), "#!/bin/sh\n");
        let path =
            env::join_paths(["relative".as_ref(), first.as_path(), second.as_path()]).unwrap();

        assert_eq!(find_in_path(&path), Some(second.join("codex")));
        assert_eq!(find_in_path(first.as_os_str()), None);
    }

    #[test]
    fn adds_accepted_proposals() {
        let proposals = TempDir::new().unwrap();
        let config = TempDir::new().unwrap();
        fs::create_dir(config.path().join(SOURCES_DIR)).unwrap();
        let kernel = SOURCE.replace("auth.log", "kern.log");
        write(&proposals.path().join("auth.toml"), SOURCE);
        write(&proposals.path().join("kern.toml"), &kernel);

        let (added, output) = review_with(proposals.path(), config.path(), "y\nn\n");

        assert_eq!(added, 1);
        assert!(
            output
                .contains("Proposed source 'auth' (sources/auth.toml):\n\n    # Authentication\n"),
            "{output}"
        );
        assert!(output.contains("Proposed source 'kern'"), "{output}");
        assert!(
            output.ends_with("Added 1 of 2 proposed sources to sources/.\n"),
            "{output}"
        );
        assert_eq!(
            fs::read_to_string(config.path().join("sources/auth.toml")).unwrap(),
            SOURCE
        );
        assert!(!config.path().join("sources/kern.toml").exists());
    }

    #[test]
    fn end_of_input_declines() {
        let proposals = TempDir::new().unwrap();
        let config = TempDir::new().unwrap();
        fs::create_dir(config.path().join(SOURCES_DIR)).unwrap();
        write(&proposals.path().join("auth.toml"), SOURCE);

        let (added, _) = review_with(proposals.path(), config.path(), "");

        assert_eq!(added, 0);
        assert!(!config.path().join("sources/auth.toml").exists());
    }

    #[test]
    fn instructions_include_source_reference() {
        let instructions = instructions(Path::new("/srv/logsaw/sources"));

        assert!(
            instructions.contains("\n    /srv/logsaw/sources\n"),
            "{instructions}"
        );
        assert!(instructions.contains("\n### Sources\n"), "{instructions}");
        assert!(
            instructions.contains("\n#### journalctl\n"),
            "{instructions}"
        );
        // Comments in the examples are left alone
        assert!(
            instructions.contains("\n# sources/auth.toml\n"),
            "{instructions}"
        );
        assert!(!instructions.contains("{SOURCE"), "{instructions}");
    }

    #[test]
    fn skips_invalid_proposals_without_asking() {
        let proposals = TempDir::new().unwrap();
        let config = TempDir::new().unwrap();
        write(&config.path().join("sources/auth.toml"), "mine");
        let cases = [
            ("auth.toml", SOURCE.to_owned(), "exists already"),
            ("bad name.toml", SOURCE.to_owned(), "the name may only"),
            ("notes.txt", SOURCE.to_owned(), "not a .toml file"),
            (
                "escape.toml",
                SOURCE.replace("Authentication", "\x1b[2J"),
                "printable ASCII",
            ),
            (
                "pigeon.toml",
                "source_type = \"carrier_pigeon\"\n".to_owned(),
                "not a valid source",
            ),
            (
                "huge.toml",
                format!("{SOURCE}{}", "#".repeat(20_000)),
                "larger than",
            ),
        ];
        for (name, contents, _) in &cases {
            write(&proposals.path().join(name), contents);
        }
        fs::create_dir(proposals.path().join("dir.toml")).unwrap();

        // Any question would be answered with yes
        let (added, output) = review_with(proposals.path(), config.path(), "y\ny\ny\ny\ny\ny\n");

        assert_eq!(added, 0);
        assert!(!output.contains("[y/N]"), "{output}");
        for (_, _, reason) in cases {
            assert!(output.contains(reason), "{reason}: {output}");
        }
        assert!(output.contains("not a regular file"), "{output}");
        assert!(!output.contains('\x1b'), "{output}");
        assert_eq!(
            fs::read_to_string(config.path().join("sources/auth.toml")).unwrap(),
            "mine"
        );
    }

    /// A stand-in for Codex that checks how it is invoked, and proposes a source.
    #[cfg(unix)]
    const STUB_CODEX: &str = r#"#!/bin/sh
set -eu
if [ "$1" = sandbox ]; then
    [ "$*" = "sandbox -- true" ]
    exit 0
fi
case "$*" in
    "exec --model gpt-6.3-astra "*"--sandbox workspace-write "*"sandbox_workspace_write.network_access=false "*" -") ;;
    *) echo "unexpected arguments: $*" >&2; exit 1 ;;
esac
[ "$(basename "$PWD")" = proposed ]
cat > ../instructions.md
echo "progress" >&2
printf 'source_type = "logfile"\n[config]\nfile_pattern = "/var/log/syslog*"\n' > syslog.toml
"#;

    #[cfg(unix)]
    #[test]
    fn runs_codex_in_temporary_directory() {
        let bin = TempDir::new().unwrap();
        let codex = bin.path().join("codex");
        let _guard = write_stub(&codex, STUB_CODEX);
        let config = TempDir::new().unwrap();
        fs::create_dir(config.path().join(SOURCES_DIR)).unwrap();

        let temp_dir = run_codex(&codex, config.path()).unwrap();

        let instructions = fs::read_to_string(temp_dir.path().join("instructions.md")).unwrap();
        let sources_dir = config.path().join(SOURCES_DIR);
        assert!(
            instructions.contains(&format!("\n    {}\n", sources_dir.display())),
            "{instructions}"
        );
        assert_eq!(
            fs::read_to_string(temp_dir.path().join(LOG_FILE)).unwrap(),
            "progress\n"
        );
        let (added, _) = review_with(&temp_dir.path().join(PROPOSALS_DIR), config.path(), "y\n");
        assert_eq!(added, 1);
        assert!(config.path().join("sources/syslog.toml").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn keeps_log_when_codex_fails() {
        let bin = TempDir::new().unwrap();
        let codex = bin.path().join("codex");
        let _guard = write_stub(
            &codex,
            "#!/bin/sh\n[ \"$1\" = sandbox ] && exit 0\necho 'not logged in' >&2\nexit 1\n",
        );
        let config = TempDir::new().unwrap();

        let err = run_codex(&codex, config.path()).unwrap_err().to_string();

        let log = err.rsplit(' ').next().unwrap();
        assert!(err.starts_with("Codex failed"), "{err}");
        assert_eq!(fs::read_to_string(log).unwrap(), "not logged in\n");
        fs::remove_dir_all(Path::new(log).parent().unwrap()).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_run_codex_without_sandbox() {
        let bin = TempDir::new().unwrap();
        let codex = bin.path().join("codex");
        // Exits successfully for every other command
        let _guard = write_stub(&codex, "#!/bin/sh\n[ \"$1\" != sandbox ]\n");
        let config = TempDir::new().unwrap();

        let err = run_codex(&codex, config.path()).unwrap_err().to_string();

        assert!(err.contains("sandbox of Codex does not work"), "{err}");
    }
}
