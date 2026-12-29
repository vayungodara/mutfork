//! The example whose mutants are first reached inside open transactions, for real
//! except for the VMs. All of it needs the server that its `setup.sh` starts:
//! `sh examples/postgres-settlement/setup.sh &&
//! cargo test --test postgres_settlement -- --ignored`
#![cfg(target_os = "linux")]

mod cargo_vm;
#[path = "../examples/postgres-settlement/pg/pg.rs"]
mod pg;
mod replay;

use std::fs;
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use cargo_vm::{checkout, exec, scratch, shown};
use mutfork::mock::MockVirtax;
use mutfork::report::{How, Outcome, Report};
use mutfork::runner::{self, Engine};
use mutfork::settings::Settings;
use mutfork::virtax::{ExecOutput, Exit, Virtax};
use pg::Pg;
use replay::{Database, Replay};

const SERVER: &str = "127.0.0.1:54321";
/// The variable that says where the desks' database is.
const DATABASE: &str = "SETTLEMENT_DATABASE";

fn settlement() -> &'static Path {
    Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/examples/postgres-settlement"
    ))
}

fn connect(database: &str) -> Pg {
    let pg = Pg::connect(&format!("{SERVER}/{database}"), "desk");
    pg.expect("PostgreSQL runs: see examples/postgres-settlement/setup.sh")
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
        copy_database("settlement", &name).expect("nobody uses the original");
        Self { name }
    }

    fn address(&self) -> String {
        format!("{SERVER}/{}", self.name)
    }
}

impl Drop for DatabaseCopy {
    fn drop(&mut self) {
        // The first way fails while autovacuum is in it, which the second one ends.
        // Never with a panic, which would end a test that has failed without a word.
        let dropped = [" WITH (FORCE)", ""].repeat(3).iter().any(|how| {
            let sql = format!("DROP DATABASE {}{how}", self.name);
            let pg = Pg::connect(&format!("{SERVER}/postgres"), "desk");
            pg.and_then(|mut pg| pg.query(&sql, &[])).is_ok()
        });
        if !dropped {
            eprintln!("the database {} is still there", self.name);
        }
    }
}

fn copy_database(from: &str, to: &str) -> std::io::Result<()> {
    let sql = format!("CREATE DATABASE {to} TEMPLATE {from}");
    connect("postgres").query(&sql, &[]).map(drop)
}

/// A cluster whose machines build and test the desks under this directory.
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

fn run(vx: &dyn Virtax, engine: Engine) -> Report {
    let settings = Settings::load(settlement()).expect("mutfork.toml is right");
    let mut config = settings.config("r1".to_owned());
    assert_eq!(config.engine, Engine::MidTest);
    config.engine = engine;
    runner::run(vx, settlement(), &config).expect("the run finishes")
}

/// What the desks said of their threads and transactions at this moment of the test.
fn desks<'a>(output: &'a str, when: &str) -> Vec<&'a str> {
    let said = output.lines().filter_map(|line| line.strip_prefix(when));
    let mut said: Vec<&str> = said.collect();
    said.sort_unstable();
    said
}

fn assert_as_meant(report: &Report) {
    for tested in &report.tested {
        let Some(output) = &tested.output else {
            continue;
        };
        let (before, after) = (desks(output, "before "), desks(output, "after "));
        assert_eq!((before.len(), after.len()), (3, 3), "{output}");
        for (before, after) in before.iter().zip(after) {
            // PostgreSQL refuses what some mutants write, and then says no more in there.
            assert!(before.contains("since"), "{output}");
            assert!(*before == after || after.contains("25P02"), "{output}");
        }
    }
    assert_eq!(
        shown(report, &Outcome::Survived),
        ["src/lib.rs:75:23 replace `>` with `>=`"]
    );
    assert_eq!(report.count(&Outcome::Killed), 11, "{report}");
    assert!(report.is_clean());
}

#[test]
#[ignore = "needs PostgreSQL, filled by examples/postgres-settlement/setup.sh"]
fn both_engines_come_to_the_same_verdicts() {
    let root = scratch("settlement-mutants");
    assert_as_meant(&run(&cluster(&root), Engine::Legacy));
    let vx = Replay::new(cluster(&root), DATABASE, || {
        let copy = DatabaseCopy::new();
        Database {
            address: copy.address(),
            kept: Box::new(copy),
        }
    });
    // A desk has this lock for as long as its transaction is open.
    let open = Arc::new(Mutex::new(Vec::new()));
    let vx = vx.with_captures({
        let open = Arc::clone(&open);
        move |database| {
            let name = database.address.rsplit('/').next().expect("it has a name");
            let desks = "SELECT count(*) FROM pg_locks JOIN pg_database ON oid = database
                         WHERE datname = current_database() AND locktype = 'advisory' AND granted";
            let desks = connect(name).int(desks, &[]).expect("it counts");
            open.lock().expect("lock poisoned").push(desks);
        }
    });
    let report = run(&vx, Engine::MidTest);
    assert_as_meant(&report);
    assert_eq!(report.decided(How::Forked), 11, "{report}");
    // What the README says: each of them is forked with three transactions open.
    assert_eq!(*open.lock().expect("lock poisoned"), [3; 11]);
    drop(vx);
    fs::remove_dir_all(root).expect("the builds are removed");
}

/// Why the state these mutants are forked from needs a VM: PostgreSQL copies no
/// database that a session uses, and a copy would have none of its transactions.
#[test]
#[ignore = "needs PostgreSQL, filled by examples/postgres-settlement/setup.sh"]
fn no_template_copy_is_made_of_a_database_with_an_open_transaction() {
    let original = DatabaseCopy::new();
    let mut desk = connect(&original.name);
    desk.query("BEGIN", &[]).expect("it begins");
    let hold = "UPDATE payouts SET status = 'held' WHERE id = 1";
    desk.query(hold, &[]).expect("it is held");

    let copy = format!("{}_copy", original.name);
    let refused = copy_database(&original.name, &copy).expect_err("a session uses it");
    assert!(refused.to_string().contains("55006"), "{refused}");
    // Nothing of it can be seen from outside, so nothing outside can copy it.
    let mut other = connect(&original.name);
    let held = "SELECT count(*) FROM payouts WHERE status = 'held'";
    assert_eq!(other.int(held, &[]).expect("it counts"), 0);
    assert_eq!(desk.int(held, &[]).expect("it counts"), 1);
}
