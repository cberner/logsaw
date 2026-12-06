use std::fs;
use std::process::{Command, Output};

use tempfile::TempDir;

fn logsaw(dir: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_logsaw"))
        .args(args)
        .current_dir(dir.path())
        .output()
        .unwrap()
}

fn write(dir: &TempDir, name: &str, contents: &str) {
    let path = dir.path().join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

#[test]
fn run_uses_configuration_in_current_directory() {
    let dir = TempDir::new().unwrap();
    write(
        &dir,
        "sources/auth.toml",
        "source_type = \"logfile\"\n\n[config]\nfile_pattern = \"logs/auth.*\"\n",
    );
    write(
        &dir,
        "expected/cron.toml",
        "id = \"cron-session\"\n\
         source = \"auth\"\n\
         reason = \"Scheduled jobs\"\n\
         match = ['CRON\\[\\d+\\]: pam_unix\\(cron:session\\): session opened for user (?P<user>\\w+)']\n",
    );
    write(
        &dir,
        "logs/auth.log",
        "Dec  6 01:17:01 host CRON[4242]: pam_unix(cron:session): session opened for user root\n\
         Dec  6 01:20:13 host sshd[4250]: Invalid user admin from 203.0.113.9 port 51822\n",
    );

    let output = logsaw(&dir, &["run"]);

    assert!(output.status.success(), "{output:?}");
    // The console only carries logsaw's own status. Log content goes to the output file
    let output_path = dir.path().canonicalize().unwrap().join("output/output.txt");
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        format!(
            "Unexpected events: 1 of 2\nOutput written to {}\n",
            output_path.display()
        )
    );
    assert_eq!(
        fs::read_to_string(output_path).unwrap(),
        "=== auth: unexpected events ===\n\
         logs/auth.log: Dec  6 01:20:13 host sshd[4250]: Invalid user admin from 203.0.113.9 port 51822\n\
         \n\
         === Summary ===\n\
         auth: 2 events, 1 unexpected\n\
         \x20 cron-session: 1 event\n\
         \x20   user: root (1)\n"
    );
}

#[test]
fn run_fails_on_invalid_configuration() {
    let dir = TempDir::new().unwrap();
    write(
        &dir,
        "sources/journal.toml",
        "source_type = \"telepathy\"\n",
    );

    let output = logsaw(&dir, &["run"]);

    assert!(!output.status.success(), "{output:?}");
    assert!(output.stdout.is_empty(), "{output:?}");
    assert!(!dir.path().join("output").exists());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("sources/journal.toml"), "{stderr}");
    assert!(stderr.contains("unknown variant `telepathy`"), "{stderr}");
}

#[test]
fn init_creates_directory_that_run_accepts() {
    let dir = TempDir::new().unwrap();

    let output = logsaw(&dir, &["init"]);

    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(stdout.starts_with("Initialized "), "{stdout}");
    assert!(dir.path().join("justfile").is_file());

    // The new directory only lacks a source
    let output = logsaw(&dir, &["run"]);
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("no sources are configured"), "{stderr}");

    write(
        &dir,
        "sources/app.toml",
        "source_type = \"logfile\"\n\n[config]\nfile_pattern = \"logs/app.log\"\n",
    );
    write(&dir, "logs/app.log", "started\n");
    let output = logsaw(&dir, &["run"]);
    assert!(output.status.success(), "{output:?}");
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(
        stdout.starts_with("Unexpected events: 1 of 1\n"),
        "{stdout}"
    );
}

#[test]
fn init_refuses_directory_that_is_not_empty() {
    let dir = TempDir::new().unwrap();
    write(&dir, "notes.txt", "mine");

    let output = logsaw(&dir, &["init"]);

    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.contains("is not empty: it contains notes.txt"),
        "{stderr}"
    );
    assert!(!dir.path().join("justfile").exists());
}

#[test]
fn init_force_updates_directory_that_is_not_empty() {
    let dir = TempDir::new().unwrap();
    write(&dir, "notes.txt", "mine");
    write(&dir, "codex_instructions.md", "outdated");

    let output = logsaw(&dir, &["init", "--force"]);

    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join("notes.txt")).unwrap(),
        "mine"
    );
    let instructions = fs::read_to_string(dir.path().join("codex_instructions.md")).unwrap();
    assert!(instructions.contains("logsaw run"), "{instructions}");
}

/// Runs logsaw with a fake `journalctl`, a shell script with the given body, first on `PATH`.
#[cfg(unix)]
fn logsaw_with_journalctl(dir: &TempDir, script: &str) -> Output {
    use std::os::unix::fs::PermissionsExt;

    let bin = dir.path().join("bin");
    write(dir, "bin/journalctl", &format!("#!/bin/sh\n{script}"));
    fs::set_permissions(bin.join("journalctl"), fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    Command::new(env!("CARGO_BIN_EXE_logsaw"))
        .arg("run")
        .env("PATH", path)
        .current_dir(dir.path())
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn run_reads_journal() {
    let dir = TempDir::new().unwrap();
    write(
        &dir,
        "sources/journal.toml",
        "source_type = \"journalctl\"\n\n[config]\n\
         directory = \"/var/log/journal\"\n\
         matches = [\"_SYSTEMD_UNIT=ssh.service\", \"+\", \"_UID=0\"]\n",
    );
    write(
        &dir,
        "expected/sshd.toml",
        "id = \"sshd-publickey\"\n\
         source = \"journal\"\n\
         reason = \"Key based logins\"\n\
         match = ['^\\S+ ssh\\.service 0 sshd\\[\\d+\\]: Accepted publickey for (?P<user>\\w+) ']\n",
    );
    // The arguments are checked, and the entries are printed as journalctl would print them
    let entries = [
        r#"{"__REALTIME_TIMESTAMP":"1796519821000000","_SYSTEMD_UNIT":"ssh.service","_UID":"0","SYSLOG_IDENTIFIER":"sshd","_PID":"4242","MESSAGE":"Accepted publickey for alice from 10.0.0.1"}"#,
        // A user process that forges the identifier and message of sshd
        r#"{"__REALTIME_TIMESTAMP":"1796519822000000","_SYSTEMD_UNIT":"session-3.scope","_UID":"1000","SYSLOG_IDENTIFIER":"sshd","_PID":"5000","MESSAGE":"Accepted publickey for root from 10.0.0.1"}"#,
    ];
    let script = format!(
        "[ \"$*\" = '--output=json --all --no-pager --directory /var/log/journal -- \
         _SYSTEMD_UNIT=ssh.service + _UID=0' ] || exit 3\n\
         printf '%s\\n' '{}' '{}'\n",
        entries[0], entries[1]
    );

    let output = logsaw_with_journalctl(&dir, &script);

    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join("output/output.txt")).unwrap(),
        "=== journal: unexpected events ===\n\
         2026-12-06T01:17:02Z session-3.scope 1000 sshd[5000]: \
         Accepted publickey for root from 10.0.0.1\n\
         \n\
         === Summary ===\n\
         journal: 2 events, 1 unexpected\n\
         \x20 sshd-publickey: 1 event\n\
         \x20   user: alice (1)\n"
    );
}

#[cfg(unix)]
#[test]
fn run_fails_when_journalctl_fails() {
    let dir = TempDir::new().unwrap();
    write(
        &dir,
        "sources/journal.toml",
        "source_type = \"journalctl\"\n",
    );

    let output = logsaw_with_journalctl(&dir, "echo 'No journal files were found.' >&2\nexit 1\n");

    assert!(!output.status.success(), "{output:?}");
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("No journal files were found."), "{stderr}");
    assert!(stderr.contains("journalctl failed"), "{stderr}");
}

#[test]
fn run_groups_audit_records_across_rotated_files() {
    let dir = TempDir::new().unwrap();
    write(
        &dir,
        "sources/audit.toml",
        "source_type = \"auditd\"\n\n[config]\nfile_pattern = \"audit/audit.log*\"\n",
    );
    write(
        &dir,
        "expected/cron.toml",
        "id = \"cron-exec\"\n\
         source = \"audit\"\n\
         reason = \"Scheduled jobs\"\n\
         match = ['^\\S+ \\d+: type=SYSCALL [^|]* exe=\"/usr/sbin/cron\" key=\"exec\" \\| ']\n",
    );
    // The first event is split between the rotated file and the current one
    write(
        &dir,
        "audit/audit.log.1",
        "type=SYSCALL msg=audit(1796519821.243:100): syscall=59 uid=0 exe=\"/usr/sbin/cron\" key=\"exec\"\n",
    );
    write(
        &dir,
        "audit/audit.log",
        "type=EXECVE msg=audit(1796519821.243:100): argc=1 a0=\"cron\"\n\
         type=EOE msg=audit(1796519821.243:100): \n\
         type=SYSCALL msg=audit(1796519822.001:101): syscall=59 uid=1000 exe=\"/usr/bin/curl\" key=\"exec\"\n\
         type=EXECVE msg=audit(1796519822.001:101): argc=2 a0=\"curl\" a1=\"http://203.0.113.9/x\"\n\
         type=EOE msg=audit(1796519822.001:101): \n",
    );
    let rotated = fs::File::options()
        .write(true)
        .open(dir.path().join("audit/audit.log.1"))
        .unwrap();
    rotated
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
        .unwrap();

    let output = logsaw(&dir, &["run"]);

    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join("output/output.txt")).unwrap(),
        "=== audit: unexpected events ===\n\
         2026-12-06T01:17:02.001Z 101: type=SYSCALL syscall=59 uid=1000 exe=\"/usr/bin/curl\" \
         key=\"exec\" | type=EXECVE argc=2 a0=\"curl\" a1=\"http://203.0.113.9/x\"\n\
         \n\
         === Summary ===\n\
         audit: 2 events, 1 unexpected\n\
         \x20 cron-exec: 1 event\n"
    );
}
