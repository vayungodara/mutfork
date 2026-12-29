//! What `--engine midtest` does when something fails: never a verdict that no
//! test gave, and never anything left on the cluster.
#![cfg(target_os = "linux")]

mod cargo_vm;
mod replay;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use std::{fs, thread};

use anyhow::bail;
use cargo_vm::{checkout, exec, scratch};
use mutfork::mock::{Call, MockVirtax};
use mutfork::report::{How, Outcome, Report};
use mutfork::runner::{self, Config, Engine};
use mutfork::virtax::{Kind, Virtax};
use replay::{Database, Replay};

/// Three mutants that make a difference, and one that never does.
const SOURCE: &str = "\
pub fn sum(a: i64, b: i64) -> i64 {
    a + b
}

pub fn left(a: i64, b: i64) -> i64 {
    a - b
}

pub fn big(a: i64) -> bool {
    a > 10
}

pub fn product(a: i64, b: i64) -> i64 {
    a * b
}
";
const TESTS: &str = "\
#[test]
fn numbers() {
    assert_eq!(project::sum(2, 3), 5);
    assert_eq!(project::left(5, 3), 2);
    assert!(project::big(11) && !project::big(9));
    assert_eq!(project::product(2, 3), 6);
}
";

/// The project under a directory of this name, and where its machines build it.
fn project(name: &str) -> (PathBuf, PathBuf) {
    project_of(name, SOURCE, TESTS)
}

fn project_of(name: &str, source: &str, tests: &str) -> (PathBuf, PathBuf) {
    let root = scratch(name);
    let project = root.join("project");
    let manifest = "[package]\nname = \"project\"\nedition = \"2024\"\n\n[workspace]\n";
    for (file, text) in [
        ("Cargo.toml", manifest),
        ("src/lib.rs", source),
        ("tests/numbers.rs", tests),
    ] {
        let file = project.join(file);
        fs::create_dir_all(file.parent().expect("it has a directory")).expect("it is made");
        fs::write(file, text).expect("it is written");
    }
    (project, root.join("machines"))
}

fn cluster(machines: &Path) -> MockVirtax {
    let machines = machines.to_owned();
    MockVirtax::new(move |files, command| {
        exec(&checkout(&machines, files)?, command, ("UNUSED", ""), 60)
    })
}

fn with_agent(cluster: MockVirtax) -> Replay {
    Replay::new(cluster, "UNUSED", || Database {
        address: String::new(),
        kept: Box::new(()),
    })
}

fn config() -> Config {
    Config {
        run: "r1".to_owned(),
        image: "rust".to_owned(),
        cpus: 1,
        memory: "1G".to_owned(),
        setup: "true".to_owned(),
        build: "cargo test --offline --no-run".to_owned(),
        test: "cargo test --offline".to_owned(),
        timeout: None,
        concurrency: 2,
        engine: Engine::MidTest,
        database: None,
        probes: 0,
        mutate: Vec::new(),
    }
}

fn outcomes(report: &Report) -> Vec<(&Outcome, How)> {
    let tested = report.tested.iter();
    tested.map(|one| (&one.outcome, one.how)).collect()
}

fn assert_nothing_left(vx: &dyn Virtax) {
    for kind in Kind::TEARDOWN {
        assert_eq!(vx.list(kind).expect("the mock lists"), [], "{kind:?}");
    }
}

#[test]
fn every_way_to_a_verdict_is_told_apart() {
    let (project, machines) = project("midtest-ways");
    let vx = with_agent(cluster(&machines));
    let report = runner::run(&vx, &project, &config()).expect("the run finishes");
    let killed = (&Outcome::Killed, How::Forked);
    assert_eq!(
        outcomes(&report),
        [killed, killed, (&Outcome::Survived, How::Trunk), killed]
    );
    assert_eq!(report.tested[0].killed_by, ["numbers"]);
    assert_eq!(report.json()["run"]["engine"], "midtest");
    assert_eq!(report.json()["mutants"][2]["how"], "no difference");
    assert_eq!(report.activations().map(|latency| latency.count), Some(3));
    let trunk = report.trunk.expect("the trunk ended");
    let last = &report.tested[3].timing;
    assert!(last.started < trunk && trunk <= report.wall, "{trunk:?}");
    assert!(report.is_clean());
}

#[test]
fn a_point_or_a_fork_that_fails_costs_one_mutant_its_verdict_and_no_other() {
    let (project, machines) = project("midtest-faults");
    let cluster = cluster(&machines).with_fault(|call, name| match (call, name) {
        (Call::Capture, "mutfork-r1-m1") => bail!("no room for a point"),
        // It is made all the same, and nobody is told.
        (Call::ForkMachine, "mutfork-r1-m2") => panic!("the connection broke"),
        _ => Ok(()),
    });
    let vx = with_agent(cluster);
    let report = runner::run(&vx, &project, &config()).expect("the run finishes");
    let why = |index: usize| match &report.tested[index].outcome {
        Outcome::Error(why) => why.clone(),
        other => panic!("{other:?}"),
    };
    assert!(why(0).contains("no room for a point"), "{}", why(0));
    assert!(why(1).contains("the connection broke"), "{}", why(1));
    assert_eq!(report.tested[2].outcome, Outcome::Survived);
    assert_eq!(report.tested[3].outcome, Outcome::Killed);
    assert_eq!(report.leaked, Some(0));
    assert_nothing_left(&vx);
}

/// Lints that a project makes errors, or that are, would refuse some of these mutants in
/// a build of their own, and not in the one with all of them.
#[test]
fn what_the_compiler_warns_of_decides_nothing_in_either_engine() {
    let source = "\
#![forbid(unused)]

pub fn known() -> i32 {
    let n = 2;
    [1, 2][n - 1] + 8 / (1 + 1)
}

pub mod strict {
    #![deny(warnings)]
    macro_rules! zero {
        () => { 0 };
    }

    pub fn some(x: u32) -> bool {
        x > 0 && x > zero!()
    }

    pub fn not(x: bool) -> bool {
        if !(x) { true } else { !{x} }
    }
}
";
    let tests = "\
use project::strict::{not, some};

#[test]
fn numbers() {
    assert_eq!(project::known(), 6);
    assert!(some(1) && not(false) && !not(true));
}
";
    let (project, machines) = project_of("midtest-lints", source, tests);
    let forked = runner::run(&with_agent(cluster(&machines)), &project, &config());
    let mut config = config();
    config.engine = Engine::Legacy;
    let rebuilt = runner::run(&cluster(&machines), &project, &config);
    let verdicts = |report: &Report| -> Vec<(String, &str)> {
        let tested = report.tested.iter();
        let tested = tested.map(|one| (one.mutant.to_string(), one.outcome.label()));
        tested.collect()
    };
    let (forked, rebuilt) = (forked.expect("it finishes"), rebuilt.expect("it finishes"));
    assert_eq!(verdicts(&forked), verdicts(&rebuilt));
    assert_eq!(forked.decided(How::Rebuilt), 0);
    let count = |outcome| forked.count(&outcome);
    assert_eq!((count(Outcome::Killed), count(Outcome::Survived)), (7, 3));
}

/// A whole run as this mutant takes 4 s, of which the fork runs the last two.
#[test]
fn what_ran_before_the_fork_is_part_of_the_time_that_a_mutant_has() {
    let source = "pub fn sum(a: i64, b: i64) -> i64 {\n    a + b\n}\n";
    let tests = "\
use std::{thread::sleep, time::Duration};

#[test]
fn slow_when_it_is_wrong() {
    sleep(Duration::from_secs(2));
    if project::sum(2, 3) != 5 {
        sleep(Duration::from_secs(2));
    }
}
";
    let (project, machines) = project_of("midtest-time", source, tests);
    let run = |timeout| {
        let vx = with_agent(cluster(&machines));
        let mut config = config();
        config.timeout = Some(Duration::from_secs(timeout));
        let report = runner::run(&vx, &project, &config).expect("the run finishes");
        report.tested[0].outcome.clone()
    };
    assert_eq!(run(3), Outcome::TimedOut);
    assert_eq!(run(20), Outcome::Survived);
}

/// The tests fail in the fork, but only because they cannot ask which mutant to be.
#[test]
fn a_test_that_cannot_ask_the_agent_kills_no_mutant() {
    let source = "pub fn sum(a: i64, b: i64) -> i64 {\n    a + b\n}\n";
    // After a run as the mutant, the next one has no file descriptor to ask with.
    let tests = "\
use std::{env, fs::File, path::Path};

#[test]
fn numbers() {
    let full = env::var(\"MUTFORK_HOOK\").unwrap() + \".full\";
    let mut all = Vec::new();
    while Path::new(&full).exists() && let Ok(file) = File::open(\"/dev/null\") {
        all.push(file);
    }
    if project::sum(2, 3) != 5 {
        File::create(full).unwrap();
    }
}
";
    let (project, machines) = project_of("midtest-mute", source, tests);
    let vx = with_agent(cluster(&machines));
    let mut config = config();
    for test in [
        "ulimit -n 64; cargo test --offline && cargo test --offline",
        // Nor can it leave a mark for the agent there.
        "cargo test --offline && if [ -e $MUTFORK_HOOK.full ]; then \
         MUTFORK_HOOK=/nowhere/hook cargo test --offline; fi",
    ] {
        config.test = test.to_owned();
        let report = runner::run(&vx, &project, &config).expect("the run finishes");
        let Outcome::Error(why) = &report.tested[0].outcome else {
            panic!("{test}: {:?}", report.tested[0].outcome);
        };
        assert!(why.contains("could not ask the agent"), "{why}");
        assert_nothing_left(&vx);
    }
}

#[test]
fn an_agent_of_another_mutfork_is_refused() {
    let (project, machines) = project("midtest-old");
    let vx = with_agent(cluster(&machines)).with_protocol(1);
    let error = runner::run(&vx, &project, &config()).expect_err("it is another one");
    let error = format!("{error:#}");
    assert!(error.contains("speaks version 1"), "{error}");
    assert_nothing_left(&vx);
}

/// Virtax starts a fork even when its guest service did not hear of it in time.
/// That fork is no mutant, and that its tests pass says nothing.
#[test]
fn a_fork_that_does_not_know_that_it_is_one_gets_no_verdict() {
    let (project, machines) = project("midtest-deaf");
    let vx = with_agent(cluster(&machines)).with_hook(|_| {});
    let mut config = config();
    config.concurrency = 3;
    let report = runner::run(&vx, &project, &config).expect("the run finishes");
    for (index, one) in report.tested.iter().enumerate().filter(|(i, _)| *i != 2) {
        let Outcome::Error(why) = &one.outcome else {
            panic!("mutant {index}: {:?}", one.outcome);
        };
        assert!(why.contains("not been told that it is a fork"), "{why}");
    }
    assert_eq!(report.errors(), 3);
    assert_nothing_left(&vx);
}

#[test]
fn a_run_interrupted_in_mid_test_ends_and_leaves_nothing_behind() {
    let (project, machines) = project("midtest-interrupted");
    let vx = Arc::new(with_agent(cluster(&machines)));
    let forked = Arc::new(AtomicBool::new(false));
    let ran = thread::scope(|scope| {
        scope.spawn(|| {
            // The point `m1` is there: some tests stand still in the trunk.
            let is_there = || {
                let points = vx.list(Kind::Point).expect("the mock lists");
                points.iter().any(|point| point.name.ends_with("-m1"))
            };
            while !is_there() && !forked.load(Ordering::SeqCst) {
                thread::yield_now();
            }
            vx.interrupt();
        });
        let ran = runner::run(&*vx, &project, &config());
        forked.store(true, Ordering::SeqCst);
        ran
    });
    let error = format!("{:#}", ran.expect_err("it was interrupted"));
    assert!(
        error.contains("everything this run made is removed"),
        "{error}"
    );
    assert_nothing_left(&*vx);
}

#[test]
fn a_cluster_without_the_guest_service_is_refused_before_anything_is_made() {
    let (project, machines) = project("midtest-refused");
    let vx = cluster(&machines);
    let error = runner::run(&vx, &project, &config()).expect_err("it has no agent");
    assert!(
        format!("{error:#}").contains("does not have it"),
        "{error:#}"
    );
    assert_eq!(vx.captures(), 0);
    assert_nothing_left(&vx);
}
