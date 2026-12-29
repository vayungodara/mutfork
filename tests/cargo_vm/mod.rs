//! What a VM does for the example projects, done by `cargo` on this computer.
#![allow(
    dead_code,
    reason = "some tests with this module use only a part of it"
)]

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use mutfork::mock::Files;
use mutfork::report::{Outcome, Report};
use mutfork::virtax::{ExecOutput, Exit};

/// Runs a command as a VM would, and kills it and all it started when it takes
/// too long, which is what Virtax does. `database` is the
/// variable that says where the fork's own database is.
pub fn exec(dir: &Path, command: &str, database: (&str, &str), seconds: u32) -> Result<ExecOutput> {
    let ran = Command::new("timeout")
        .args(["-s", "KILL", &seconds.to_string(), "sh", "-c", command])
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .env(database.0, database.1)
        .output()
        .context("cannot run it")?;
    let output = [ran.stdout, ran.stderr].concat();
    Ok(ExecOutput {
        // `timeout` dies of its own signal together with the command.
        exit: ran.status.code().map_or(Exit::TimedOut, Exit::Code),
        output: String::from_utf8_lossy(&output).into_owned(),
    })
}

/// A directory with these files of the machine. The same files have the same
/// one, so that a test finds what the build before it made.
pub fn checkout(root: &Path, files: &Files) -> Result<PathBuf> {
    let mut hasher = DefaultHasher::new();
    files.hash(&mut hasher);
    let dir = root.join(format!("{:x}", hasher.finish()));
    if !dir.exists() {
        for (path, bytes) in files {
            let path = dir.join(path.strip_prefix("/work/").context("outside of /work")?);
            fs::create_dir_all(path.parent().context("it has no directory")?)?;
            fs::write(path, bytes)?;
        }
    }
    Ok(dir)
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
