//! What a VM does for the example projects, done by `cargo` on this computer.
#![allow(
    dead_code,
    reason = "some tests with this module use only a part of it"
)]

use std::fs::{self, Permissions};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use mutfork::mock::Files;
use mutfork::report::{Outcome, Report};
use mutfork::virtax::{ExecOutput, Exit};

/// Runs a command as a VM would, and kills it and all it started when it takes
/// too long, which is what Virtax does. `database` is the
/// variable that says where the fork's own database is.
pub fn exec(dir: &Path, command: &str, database: (&str, &str), seconds: u32) -> Result<ExecOutput> {
    // Not with `timeout`: that of Ubuntu 26.04 kills only the shell, and a test that never
    // ends would hold the output open.
    let running = Command::new("sh")
        .args(["-c", command])
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .env(database.0, database.1)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0)
        .spawn()
        .context("cannot run it")?;
    let group = format!("-{}", running.id());
    let (ended, end) = mpsc::channel::<()>();
    let limit = thread::spawn(move || {
        let waited = end.recv_timeout(Duration::from_secs(seconds.into()));
        let is_late = waited == Err(RecvTimeoutError::Timeout);
        if is_late {
            let kill = Command::new("kill").args(["-KILL", "--", &group]).output();
            kill.expect("it runs");
        }
        is_late
    });
    let ran = running.wait_with_output().context("cannot wait for it")?;
    drop(ended);
    let is_late = limit.join().expect("the limit does not panic");
    let output = [ran.stdout, ran.stderr].concat();
    Ok(ExecOutput {
        exit: match ran.status.code() {
            Some(code) if !is_late => Exit::Code(code),
            _ => Exit::TimedOut,
        },
        output: String::from_utf8_lossy(&output).into_owned(),
    })
}

/// The project's directory among these files of the machine, which are all under one of
/// their own as under the machine's root. The same files have the same one, so that a
/// test finds what the build before it made.
pub fn checkout(root: &Path, files: &Files) -> Result<PathBuf> {
    let mut hasher = DefaultHasher::new();
    files.hash(&mut hasher);
    let dir = root.join(format!("{:x}", hasher.finish()));
    if !dir.exists() {
        for (path, bytes) in files {
            let is_program = path.starts_with("/.cargo/");
            let path = dir.join(path.trim_start_matches('/'));
            fs::create_dir_all(path.parent().context("it has no directory")?)?;
            fs::write(&path, bytes)?;
            if is_program {
                fs::set_permissions(path, Permissions::from_mode(0o755))?;
            }
        }
    }
    Ok(dir.join("work"))
}

pub fn scratch(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&root);
    root
}

pub fn shown(report: &Report, outcome: &Outcome) -> Vec<String> {
    let tested = report.tested.iter().filter(|one| one.outcome == *outcome);
    tested.map(|one| one.mutant.to_string()).collect()
}
