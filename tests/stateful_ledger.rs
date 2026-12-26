//! The stateful example, for real except for the VMs: `cargo` builds and tests
//! every mutant, and each fork has its own copy of the filled database.
#![cfg(target_os = "linux")]

mod fake_redis;

use std::fs;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result};
use fake_redis::Store;
use mutfork::mock::{Files, MockVirtax};
use mutfork::report::{Outcome, Report};
use mutfork::runner;
use mutfork::settings::Settings;
use mutfork::virtax::{ExecOutput, Exit};

const CANARY: &str = "state_bleed_canary";

fn ledger() -> &'static Path {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/stateful-ledger"
    ))
}

/// The database as seed.sh fills it.
fn seeded() -> Store {
    let seed = Command::new("sh").arg(ledger().join("seed.sh")).output();
    let seed = seed.expect("seed.sh runs").stdout;
    Store::filled(&String::from_utf8(seed).expect("commands are text"))
}

/// Runs a command as a VM would, and kills it and all it started when it takes
/// too long, which is what `vx machine exec --timeout` does.
fn exec(dir: &Path, command: &str, redis: &str, seconds: u32) -> Result<ExecOutput> {
    let ran = Command::new("timeout")
        .args(["-s", "KILL", &seconds.to_string(), "sh", "-c", command])
        .current_dir(dir)
        .env("CARGO_TARGET_DIR", dir.join("target"))
        .env("LEDGER_REDIS", redis)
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
fn checkout(root: &Path, files: &Files) -> Result<PathBuf> {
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

fn scratch(name: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&root);
    root
}

fn shown(report: &Report, outcome: &Outcome) -> Vec<String> {
    let tested = report.tested.iter().filter(|one| one.outcome == *outcome);
    tested.map(|one| one.mutant.to_string()).collect()
}

#[test]
fn every_mutant_ends_as_the_example_means_it_to() {
    let root = scratch("ledger-mutants");
    let vx = {
        let (root, seeded) = (root.clone(), seeded());
        MockVirtax::new(move |files, command| {
            match command {
                // It would install a real Redis on this computer.
                "sh setup.sh" => Ok(ExecOutput {
                    exit: Exit::Code(0),
                    output: String::new(),
                }),
                "cargo test --offline" => {
                    let redis = fake_redis::serve(seeded.clone());
                    exec(&checkout(&root, files)?, command, &redis, 5)
                }
                _ => exec(&checkout(&root, files)?, command, "nowhere", 60),
            }
        })
    };
    let settings = Settings::load(ledger()).expect("mutfork.toml is right");
    let config = settings.config("r1".to_owned());
    assert_eq!(config.setup, "sh setup.sh");
    let report = runner::run(&vx, ledger(), &config).expect("the run finishes");

    assert_eq!(
        shown(&report, &Outcome::Survived),
        [
            "src/lib.rs:81:19 replace `<=` with `<`",
            "src/lib.rs:89:22 replace `<` with `<=`",
            "src/lib.rs:115:35 replace `/` with `*`",
        ]
    );
    assert_eq!(
        shown(&report, &Outcome::TimedOut),
        ["src/lib.rs:108:60 replace `>` with `>=`"]
    );
    assert_eq!(
        shown(&report, &Outcome::Unviable),
        ["src/lib.rs:35:31 replace `+` with `-`"]
    );
    assert_eq!(report.count(&Outcome::Killed), 10);
    assert_eq!(report.score(), Some(11.0 / 14.0));
    for tested in &report.tested {
        let killed = tested.outcome == Outcome::Killed;
        assert_eq!(killed, !tested.killed_by.is_empty(), "{tested:?}");
        // It would be a test of the database, not of the change.
        assert!(!tested.killed_by.iter().any(|name| name == CANARY));
    }
    assert!(report.is_clean());
    fs::remove_dir_all(root).expect("the builds are removed");
}

#[test]
fn the_canary_notices_a_database_that_was_used_before() {
    let dir = scratch("ledger-canary");
    for file in [
        "Cargo.toml",
        "Cargo.lock",
        "src/lib.rs",
        "src/resp.rs",
        "tests/ledger.rs",
    ] {
        let to = dir.join(file);
        fs::create_dir_all(to.parent().expect("it has a directory")).expect("it is made");
        fs::copy(ledger().join(file), to).expect("it is copied");
    }
    let redis = fake_redis::serve(seeded());
    let canary = format!("cargo test --offline {CANARY}");
    let run = || exec(&dir, &canary, &redis, 60).expect("cargo runs");
    let (first, second) = (run(), run());
    assert_eq!(first.exit, Exit::Code(0), "{}", first.output);
    assert_eq!(second.exit, Exit::Code(101), "{}", second.output);
    assert!(second.output.contains("another run has used this Redis"));
    fs::remove_dir_all(dir).expect("the build is removed");
}
