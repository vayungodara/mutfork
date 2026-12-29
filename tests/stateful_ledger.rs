//! The stateful example, for real except for the VMs: `cargo` builds and tests
//! every mutant, and each fork has its own copy of the filled database.
#![cfg(target_os = "linux")]

mod cargo_vm;
mod fake_redis;
mod replay;

use std::fs;
use std::path::Path;
use std::process::Command;

use cargo_vm::{checkout, exec, scratch, shown};
use fake_redis::Store;
use mutfork::mock::MockVirtax;
use mutfork::report::{How, Outcome, Report};
use mutfork::runner::{self, Engine};
use mutfork::settings::Settings;
use mutfork::virtax::{ExecOutput, Exit, Virtax};
use replay::{Database, Replay};

const CANARY: &str = "state_bleed_canary";
/// The variable that says where the ledger's Redis is.
const REDIS: &str = "LEDGER_REDIS";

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

/// A cluster whose machines build and test the ledger under this directory.
fn cluster(root: &Path) -> MockVirtax {
    let (root, seeded) = (root.to_owned(), seeded());
    MockVirtax::new(move |files, command| {
        match command {
            // It would install a real Redis on this computer.
            "sh setup.sh" => Ok(ExecOutput {
                exit: Exit::Code(0),
                output: String::new(),
            }),
            "cargo test --offline" => {
                let redis = fake_redis::serve(seeded.clone());
                exec(&checkout(&root, files)?, command, (REDIS, &redis), 5)
            }
            _ => exec(&checkout(&root, files)?, command, (REDIS, "nowhere"), 60),
        }
    })
}

/// The same with the agent in every machine, and the tests of a fork going on
/// from the middle.
fn cluster_with_agent(root: &Path) -> Replay {
    let seeded = seeded();
    Replay::new(cluster(root), REDIS, move || Database {
        address: fake_redis::serve(seeded.clone()),
        kept: Box::new(()),
    })
}

fn run(vx: &dyn Virtax, engine: Engine) -> Report {
    let settings = Settings::load(ledger()).expect("mutfork.toml is right");
    let mut config = settings.config("r1".to_owned());
    assert_eq!(config.setup, "sh setup.sh");
    config.engine = engine;
    runner::run(vx, ledger(), &config).expect("the run finishes")
}

/// Both engines have to come to this, one mutant at a time.
fn assert_as_meant(report: &Report) {
    assert_eq!(
        shown(report, &Outcome::Survived),
        [
            "src/lib.rs:81:19 replace `<=` with `<`",
            "src/lib.rs:89:22 replace `<` with `<=`",
            "src/lib.rs:115:35 replace `/` with `*`",
        ]
    );
    assert_eq!(
        shown(report, &Outcome::TimedOut),
        ["src/lib.rs:108:60 replace `>` with `>=`"]
    );
    assert_eq!(
        shown(report, &Outcome::Unviable),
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
}

#[test]
fn every_mutant_ends_as_the_example_means_it_to() {
    let root = scratch("ledger-mutants");
    let report = run(&cluster(&root), Engine::Legacy);
    assert_as_meant(&report);
    assert_eq!(report.decided(How::Rebuilt), 15);
    fs::remove_dir_all(root).expect("the builds are removed");
}

#[test]
fn forks_in_mid_test_come_to_the_same_verdicts() {
    let root = scratch("ledger-midtest");
    let vx = cluster_with_agent(&root);
    let report = run(&vx, Engine::MidTest);
    assert_as_meant(&report);
    // Only what does not build cannot be in the one build with all the others.
    assert_eq!(report.decided(How::Rebuilt), 1, "{report}");
    let forked = report.tested.iter().filter(|one| one.how == How::Forked);
    for one in forked {
        assert!(one.timing.active.is_some() && one.timing.build.is_none());
    }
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
    let run = || exec(&dir, &canary, (REDIS, &redis), 60).expect("cargo runs");
    let (first, second) = (run(), run());
    assert_eq!(first.exit, Exit::Code(0), "{}", first.output);
    assert_eq!(second.exit, Exit::Code(101), "{}", second.output);
    assert!(second.output.contains("another run has used this Redis"));
    fs::remove_dir_all(dir).expect("the build is removed");
}
