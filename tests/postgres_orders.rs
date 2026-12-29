//! The PostgreSQL example, for real except for the VMs: `cargo` builds and tests
//! every mutant, and each fork has its own copy of the filled database.
//!
//! The ignored tests need the server that the example's `setup.sh` starts:
//! `sh examples/postgres-orders/setup.sh && cargo test --test postgres_orders -- --ignored`
#![cfg(target_os = "linux")]

mod cargo_vm;
#[expect(dead_code, reason = "a test here needs only some of it")]
#[path = "../examples/postgres-orders/src/pg.rs"]
mod pg;
mod replay;

use std::fs;
use std::path::{Path, PathBuf};
use std::process;
use std::sync::atomic::{AtomicUsize, Ordering};

use cargo_vm::{checkout, exec, scratch, shown};
use mutfork::mock::MockVirtax;
use mutfork::report::{How, Outcome, Report};
use mutfork::runner::{self, Engine};
use mutfork::settings::Settings;
use mutfork::virtax::{ExecOutput, Exit, Virtax};
use pg::Pg;
use replay::{Database, Replay};

const CANARY: &str = "state_bleed_canary";
const SERVER: &str = "127.0.0.1:54320";
/// The variable that says where the shop's database is.
const DATABASE: &str = "ORDERS_DATABASE";

fn orders() -> &'static Path {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/postgres-orders"
    ))
}

/// A copy of the filled database, which is removed when this goes.
struct DatabaseCopy {
    name: String,
}

impl DatabaseCopy {
    fn new() -> Self {
        static COPIES: AtomicUsize = AtomicUsize::new(0);
        let copy = COPIES.fetch_add(1, Ordering::Relaxed);
        let name = format!("fork_{}_{copy}", process::id());
        let copy = format!("CREATE DATABASE {name} TEMPLATE orders");
        admin(&copy).expect("nobody uses the original");
        Self { name }
    }

    fn address(&self) -> String {
        format!("{SERVER}/{}", self.name)
    }
}

impl Drop for DatabaseCopy {
    fn drop(&mut self) {
        // The first way fails while autovacuum is in it, which the second one ends.
        let dropped = [" WITH (FORCE)", ""]
            .iter()
            .any(|how| admin(&format!("DROP DATABASE {}{how}", self.name)).is_ok());
        if !dropped {
            eprintln!("the database {} is still there", self.name);
        }
    }
}

fn admin(sql: &str) -> std::io::Result<()> {
    let pg = Pg::connect(&format!("{SERVER}/postgres"), "shop");
    let mut pg = pg.expect("PostgreSQL runs: see examples/postgres-orders/setup.sh");
    pg.query(sql, &[]).map(drop)
}

/// The example alone in a directory, as it is in a VM.
fn copied(name: &str) -> PathBuf {
    let dir = scratch(name);
    for file in [
        "Cargo.toml",
        "Cargo.lock",
        "src/lib.rs",
        "src/pg.rs",
        "tests/orders.rs",
    ] {
        let to = dir.join(file);
        fs::create_dir_all(to.parent().expect("it has a directory")).expect("it is made");
        fs::copy(orders().join(file), to).expect("it is copied");
    }
    dir
}

#[test]
fn it_builds_without_a_single_crate_to_fetch() {
    let dir = copied("orders-build");
    let build = "CARGO_HOME=$PWD/empty cargo test --offline --no-run";
    let built = exec(&dir, build, (DATABASE, "nowhere"), 120).expect("cargo runs");
    assert_eq!(built.exit, Exit::Code(0), "{}", built.output);
    fs::remove_dir_all(dir).expect("the build is removed");
}

/// A cluster whose machines build and test the shop under this directory.
fn cluster(root: &Path) -> MockVirtax {
    let root = root.to_owned();
    MockVirtax::new(move |files, command| match command {
        // It has been run before this test.
        "sh setup.sh" => Ok(ExecOutput {
            exit: Exit::Code(0),
            output: String::new(),
        }),
        "cargo test --offline" => {
            let copy = DatabaseCopy::new();
            let database = (DATABASE, &*copy.address());
            exec(&checkout(&root, files)?, command, database, 20)
        }
        _ => exec(&checkout(&root, files)?, command, (DATABASE, "nowhere"), 60),
    })
}

/// The same with the agent in every machine, and the tests of a fork going on
/// from the middle.
fn cluster_with_agent(root: &Path) -> Replay {
    Replay::new(cluster(root), DATABASE, || {
        let copy = DatabaseCopy::new();
        Database {
            address: copy.address(),
            kept: Box::new(copy),
        }
    })
}

fn run(vx: &dyn Virtax, engine: Engine) -> Report {
    let settings = Settings::load(orders()).expect("mutfork.toml is right");
    let mut config = settings.config("r1".to_owned());
    assert_eq!(config.setup, "sh setup.sh");
    config.engine = engine;
    runner::run(vx, orders(), &config).expect("the run finishes")
}

/// Both engines have to come to this, one mutant at a time.
fn assert_as_meant(report: &Report) {
    assert_eq!(
        shown(report, &Outcome::Survived),
        [
            "src/lib.rs:49:14 replace `>=` with `>`",
            "src/lib.rs:55:17 replace `>=` with `>`",
            "src/lib.rs:180:65 replace `>` with `>=`",
        ]
    );
    assert_eq!(report.count(&Outcome::Killed), 23);
    assert_eq!(report.tested.len(), 26);
    for tested in &report.tested {
        let killed = tested.outcome == Outcome::Killed;
        assert_eq!(killed, !tested.killed_by.is_empty(), "{tested:?}");
        // It would be a test of the database, not of the change.
        assert!(!tested.killed_by.iter().any(|name| name == CANARY));
    }
    assert!(report.is_clean());
}

#[test]
#[ignore = "needs PostgreSQL, filled by examples/postgres-orders/setup.sh"]
fn every_mutant_ends_as_the_example_means_it_to() {
    let root = scratch("orders-mutants");
    assert_as_meant(&run(&cluster(&root), Engine::Legacy));
    fs::remove_dir_all(root).expect("the builds are removed");
}

#[test]
#[ignore = "needs PostgreSQL, filled by examples/postgres-orders/setup.sh"]
fn forks_in_mid_test_come_to_the_same_verdicts() {
    let root = scratch("orders-midtest");
    let report = run(&cluster_with_agent(&root), Engine::MidTest);
    assert_as_meant(&report);
    // `a || b || c || d` is regrouped by two of its mutants: `a || (b && c) || d` is not
    // what the build with a switch for each operator could be.
    let rebuilt = report.tested.iter().filter(|one| one.how == How::Rebuilt);
    let rebuilt: Vec<String> = rebuilt.map(|one| one.mutant.to_string()).collect();
    assert_eq!(
        rebuilt,
        [
            "src/lib.rs:180:40 replace `||` with `&&`",
            "src/lib.rs:180:57 replace `||` with `&&`",
        ]
    );
    fs::remove_dir_all(root).expect("the builds are removed");
}

#[test]
#[ignore = "needs PostgreSQL, filled by examples/postgres-orders/setup.sh"]
fn the_canary_notices_a_database_that_was_used_before() {
    let dir = copied("orders-canary");
    let copy = DatabaseCopy::new();
    let database = (DATABASE, &*copy.address());
    let canary = format!("cargo test --offline {CANARY}");
    let run = || exec(&dir, &canary, database, 60).expect("cargo runs");
    let (first, second) = (run(), run());
    assert_eq!(first.exit, Exit::Code(0), "{}", first.output);
    assert_eq!(second.exit, Exit::Code(101), "{}", second.output);
    assert!(
        second
            .output
            .contains("another run has used this PostgreSQL")
    );
    fs::remove_dir_all(dir).expect("the build is removed");
}
