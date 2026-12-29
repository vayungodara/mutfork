//! Whole runs against the in-memory cluster.

use std::collections::BTreeSet;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use std::{fs, thread};

use anyhow::{Result, bail};
use mutfork::bench::{self, Plan};
use mutfork::mock::{Call, Files, MockVirtax};
use mutfork::report::{Outcome, Report};
use mutfork::runner::{self, Config, Engine};
use mutfork::virtax::{ExecOutput, Exit, Kind, Virtax};

const TARGET: &str = "/work/src/lib.rs";

fn pricing() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/pricing"))
}

fn config(concurrency: usize) -> Config {
    Config {
        run: "r1".to_owned(),
        image: "rust".to_owned(),
        cpus: 1,
        memory: "1G".to_owned(),
        setup: "setup".to_owned(),
        build: "build".to_owned(),
        test: "test".to_owned(),
        timeout: None,
        concurrency,
        engine: Engine::Legacy,
        database: None,
        probes: 0,
        mutate: Vec::new(),
    }
}

fn ended(exit: Exit) -> Result<ExecOutput> {
    Ok(ExecOutput {
        exit,
        output: "said so".to_owned(),
    })
}

/// Judges the example as cargo would, by the text of its source.
fn cargo(files: &Files, command: &str) -> Result<ExecOutput> {
    let source = String::from_utf8_lossy(&files[TARGET]);
    let has = |text: &str| source.contains(text);
    match command {
        "build" if has("to_owned() - name") || has("- if fragile") => ended(Exit::Code(101)),
        "test" if has("while items >= 0") => ended(Exit::TimedOut),
        "test" if has("subtotal > FREE_SHIPPING") || has("boxes != 1") => ended(Exit::Code(0)),
        "test" if has("sum -= price") => bail!("the cluster went away"),
        "test" if source != include_str!("../examples/pricing/src/lib.rs") => {
            ended(Exit::Code(101))
        }
        _ => ended(Exit::Code(0)),
    }
}

fn assert_nothing_left(vx: &MockVirtax) {
    for kind in Kind::TEARDOWN {
        assert_eq!(vx.list(kind).expect("the mock lists"), [], "{kind:?}");
    }
}

fn mutants_with(report: &Report, outcome: &Outcome) -> Vec<String> {
    let tested = report.tested.iter();
    tested
        .filter(|tested| tested.outcome == *outcome)
        .map(|tested| tested.mutant.to_string())
        .collect()
}

#[test]
fn classifies_every_mutant_and_leaves_nothing_behind() {
    let vx = MockVirtax::new(cargo);
    let report = runner::run(&vx, pricing(), &config(4)).expect("the run finishes");

    assert_eq!(
        mutants_with(&report, &Outcome::Survived),
        [
            "src/lib.rs:19:17 replace `>=` with `>`",
            "src/lib.rs:37:25 replace `==` with `!=`",
        ]
    );
    assert_eq!(
        mutants_with(&report, &Outcome::TimedOut),
        ["src/lib.rs:28:17 replace `>` with `>=`"]
    );
    assert_eq!(report.count(&Outcome::Unviable), 2);
    assert_eq!(report.errors(), 1);
    assert_eq!(report.count(&Outcome::Killed), 4);
    assert_eq!(report.tested.len(), 10);
    // Unviable mutants and errors say nothing about the tests: (4 + 1) of 7.
    assert_eq!(report.score(), Some(5.0 / 7.0));
    assert_eq!(report.leaked, Some(0));
    assert!(!report.is_clean(), "one mutant could not be tried");

    assert_eq!(vx.captures(), 1, "the source is captured once");
    assert_eq!(vx.forks(), 11, "one fork each, and the control");
    assert_nothing_left(&vx);
}

#[test]
fn every_fork_has_one_mutation_and_none_of_the_others() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let vx = {
        let seen = Arc::clone(&seen);
        MockVirtax::new(move |files, command| {
            if command == "test" {
                let source = String::from_utf8(files[TARGET].clone())?;
                seen.lock().expect("lock poisoned").push(source);
            }
            ended(Exit::Code(0))
        })
    };
    let report = runner::run(&vx, pricing(), &config(3)).expect("the run finishes");

    let seen = seen.lock().expect("lock poisoned");
    let seen: BTreeSet<&str> = seen.iter().map(String::as_str).collect();
    let mut expected: BTreeSet<String> = report
        .tested
        .iter()
        .map(|tested| tested.mutant.mutated())
        .collect();
    expected.insert(report.tested[0].mutant.source().to_owned());
    assert_eq!(seen, expected.iter().map(String::as_str).collect());
    assert_eq!(report.score(), Some(0.0));
}

#[test]
fn tests_that_fail_without_a_mutation_stop_the_run() {
    let vx =
        MockVirtax::new(|_, command| ended(Exit::Code(if command == "test" { 101 } else { 0 })));
    let error = runner::run(&vx, pricing(), &config(2)).expect_err("there is no baseline");
    let error = format!("{error:#}");
    assert!(error.contains("without a mutation"), "{error}");
    assert!(error.contains("said so"), "{error}");
    assert_eq!(vx.forks(), 1, "no mutant was tried");
    assert_nothing_left(&vx);
}

#[test]
fn a_failed_build_stops_the_run_before_the_capture() {
    let vx =
        MockVirtax::new(|_, command| ended(Exit::Code(if command == "build" { 1 } else { 0 })));
    let error = runner::run(&vx, pricing(), &config(1)).expect_err("nothing was built");
    assert!(format!("{error:#}").contains("the build failed in the source VM"));
    assert_eq!(vx.captures(), 0);
    assert_nothing_left(&vx);
}

#[test]
fn clean_removes_one_run_or_all_and_nothing_else() {
    let vx = MockVirtax::new(cargo);
    for name in ["mutfork-a-net", "mutfork-ab-net", "somebody-elses"] {
        vx.create_network(name).expect("the mock makes networks");
    }
    let left = || -> Vec<String> {
        let networks = vx.list(Kind::Network).expect("the mock lists");
        networks.into_iter().map(|network| network.name).collect()
    };
    runner::clean(&vx, Some("a")).expect("one run is removed");
    assert_eq!(left(), ["mutfork-ab-net", "somebody-elses"]);
    runner::clean(&vx, None).expect("every run is removed");
    assert_eq!(left(), ["somebody-elses"]);
}

/// A guest whose tests take a while and always pass.
fn slow(_: &Files, command: &str) -> Result<ExecOutput> {
    if command == "test" {
        thread::sleep(Duration::from_millis(40));
    }
    ended(Exit::Code(0))
}

#[test]
fn as_many_forks_run_at_once_as_asked_and_never_more() {
    for (concurrency, expected) in [(1, 1), (3, 3), (99, 10)] {
        let now = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let vx = {
            let (now, most) = (Arc::clone(&now), Arc::clone(&most));
            MockVirtax::new(move |files, command| {
                most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                let ran = slow(files, command);
                now.fetch_sub(1, Ordering::SeqCst);
                ran
            })
        };
        let report = runner::run(&vx, pricing(), &config(concurrency)).expect("the run finishes");
        assert_eq!(most.load(Ordering::SeqCst), expected);
        let workers: BTreeSet<usize> = report.tested.iter().map(|one| one.worker).collect();
        assert_eq!(workers, (0..expected).collect());
        assert_eq!(report.tested.len(), 10, "each mutant is tried once");
    }
}

#[test]
fn times_add_up_and_forks_side_by_side_beat_the_clock() {
    let run = |concurrency| {
        let vx = MockVirtax::new(slow);
        runner::run(&vx, pricing(), &config(concurrency)).expect("the run finishes")
    };
    let (one, five) = (run(1), run(5));
    for report in [&one, &five] {
        assert!(report.sequential() >= Duration::from_millis(10 * 40));
        for tested in &report.tested {
            let timing = &tested.timing;
            let steps = [timing.fork, timing.build, timing.test, Some(timing.cleanup)];
            let steps: Duration = steps.into_iter().flatten().sum();
            assert!(timing.test >= Some(Duration::from_millis(40)));
            assert!(steps <= timing.total, "{timing:?}");
            assert!(timing.started + timing.total <= report.wall, "{timing:?}");
        }
    }
    // One worker has one mutant under way at most, and five have up to five.
    assert!(one.in_flight() <= 1.0, "{}", one.in_flight());
    assert!(
        five.in_flight() > 2.0 && five.in_flight() <= 5.0,
        "{}",
        five.in_flight()
    );
    assert!(five.wall < one.wall);
}

#[test]
fn a_fork_that_fails_or_panics_half_way_is_an_error_and_is_removed() {
    // The machine of m2 exists although the call failed. The copy for m3 does
    // not. Asking for m4 finds a bug in mutfork itself.
    let vx = MockVirtax::new(cargo).with_fault(|call, name| match (call, name) {
        (Call::ForkMachine, "mutfork-r1-m2") => bail!("no answer within 120 s"),
        (Call::CopyDisk, "mutfork-r1-m3") => bail!("no room"),
        (Call::ForkMachine, "mutfork-r1-m4") => panic!("a bug"),
        _ => Ok(()),
    });
    let report = runner::run(&vx, pricing(), &config(4)).expect("the others are tried");

    let why = |index: usize| match &report.tested[index].outcome {
        Outcome::Error(why) => why.clone(),
        other => panic!("m{} is {other:?}", index + 1),
    };
    assert_eq!(why(1), "no answer within 120 s");
    assert_eq!(why(2), "no room");
    assert_eq!(why(3), "mutfork panicked: a bug");
    assert_eq!(report.tested[1].timing.fork, None, "it never answered");
    assert_eq!(report.errors(), 3 + 1, "and the one the example has");
    assert_eq!(report.tested.len(), 10);
    assert_eq!(report.leaked, Some(0));
    assert_nothing_left(&vx);
}

#[test]
fn a_guest_that_panics_in_a_test_loses_its_fork_only() {
    let vx = MockVirtax::new(|files, command| {
        let source = String::from_utf8_lossy(&files[TARGET]);
        assert!(!source.contains("sum -= price"), "the guest is broken");
        cargo(files, command)
    });
    let report = runner::run(&vx, pricing(), &config(2)).expect("the others are tried");
    assert_eq!(report.errors(), 1);
    assert_eq!(report.count(&Outcome::Killed), 4);
    assert_nothing_left(&vx);
}

#[test]
fn a_panic_before_the_first_mutant_goes_on_once_the_cluster_is_clean() {
    let vx = MockVirtax::new(|_, _| panic!("a bug in the setup"));
    let run = || runner::run(&vx, pricing(), &config(2));
    let panic = panic::catch_unwind(AssertUnwindSafe(run)).expect_err("it is not hidden");
    assert_eq!(panic.downcast_ref(), Some(&"a bug in the setup"));
    assert_nothing_left(&vx);
}

#[test]
fn what_could_not_be_removed_at_first_is_removed_at_the_end() {
    let refusals = AtomicUsize::new(0);
    let vx = MockVirtax::new(cargo).with_fault(move |call, name| {
        let ours = call == Call::Remove && name == "mutfork-r1-m1";
        if ours && refusals.fetch_add(1, Ordering::SeqCst) < 2 {
            bail!("the cluster elects a leader");
        }
        Ok(())
    });
    let report = runner::run(&vx, pricing(), &config(2)).expect("the run finishes");
    assert_eq!(report.leaked, Some(0));
    assert_nothing_left(&vx);
}

#[test]
fn what_stays_for_good_is_counted() {
    let vx = MockVirtax::new(cargo).with_fault(|call, name| {
        if call == Call::Remove && name == "mutfork-r1-m1" {
            bail!("it is stuck");
        }
        Ok(())
    });
    let report = runner::run(&vx, pricing(), &config(2)).expect("the run finishes");
    // The machine, its disk, and the network it is on.
    assert_eq!(report.leaked, Some(3));
    assert!(!report.is_clean());
}

#[test]
fn an_interrupted_run_ends_early_and_leaves_nothing_behind() {
    let vx = Arc::new_cyclic(|itself: &std::sync::Weak<MockVirtax>| {
        let itself = itself.clone();
        let tests = AtomicUsize::new(0);
        MockVirtax::new(move |_, command| {
            // The control's is the first, so this is while mutants are tested.
            if command == "test" && tests.fetch_add(1, Ordering::SeqCst) == 2 {
                itself.upgrade().expect("it is running").interrupt();
            }
            ended(Exit::Code(0))
        })
    });
    let error = runner::run(&*vx, pricing(), &config(2)).expect_err("it says so");
    let error = format!("{error:#}");
    assert!(
        error.contains("everything this run made is removed"),
        "{error}"
    );
    assert!(vx.forks() < 11, "not every mutant was begun");
    assert_nothing_left(&vx);
}

/// The baseline without forks: it has to come to the same verdicts, and every copy
/// it makes of the database has to go.
#[test]
fn one_vm_with_a_database_copy_for_each_mutant_agrees_with_forks() {
    let databases = Arc::new(Mutex::new(BTreeSet::new()));
    let vx = {
        let databases = Arc::clone(&databases);
        MockVirtax::new(move |files, command| {
            let mut databases = databases.lock().expect("lock poisoned");
            let words: Vec<&str> = command.split([' ', '\'', '"']).collect();
            let word_after = |word: &str| {
                let after = words.iter().skip_while(|one| **one != word).skip(1);
                after.copied().find(|one| !one.is_empty())
            };
            if let Some(original) = word_after("TEMPLATE") {
                assert_eq!(original, "shop");
                let copy = word_after("DATABASE").expect("it has a name");
                assert!(copy.starts_with("shop_r1_"), "{command}");
                assert!(databases.insert(copy.to_owned()), "{command}");
                return ended(Exit::Code(0));
            }
            if words.contains(&"DROP") {
                databases.retain(|name| !words.contains(&&**name));
                return ended(Exit::Code(0));
            }
            // With one worker, everything else happens in its directory.
            let own = Files::from([(
                TARGET.to_owned(),
                match files.get("/mutfork-worker-0/src/lib.rs") {
                    Some(text) => text.clone(),
                    None => files[TARGET].clone(),
                },
            )]);
            if !command.starts_with("export SHOP=127.0.0.1:5432/shop_r1_") {
                return cargo(&own, command);
            }
            let test = "; timeout -s KILL 1 sh -c '(test\n); ";
            assert!(command.contains(test), "{command}");
            assert_eq!(databases.len(), 1, "the test has its copy");
            let ran = cargo(&own, "test")?;
            match ran.exit {
                Exit::TimedOut => {
                    thread::sleep(Duration::from_secs(1));
                    ended(Exit::Code(137))
                }
                _ => Ok(ran),
            }
        })
    };
    let mut config = config(1);
    config.engine = Engine::PgTemplate;
    config.timeout = Some(Duration::from_secs(1));
    config.database = Some("SHOP=me@127.0.0.1:5432/shop".to_owned());
    config.probes = 3;
    let report = runner::run(&vx, pricing(), &config).expect("the run finishes");

    let forks = MockVirtax::new(cargo);
    let forks = runner::run(&forks, pricing(), &self::config(1)).expect("the run finishes");
    for (one, forked) in report.tested.iter().zip(&forks.tested) {
        assert_eq!(one.outcome, forked.outcome, "{}", one.mutant);
        let copied = one.outcome != Outcome::Unviable;
        assert_eq!(one.timing.fork.is_some(), copied, "{}", one.mutant);
    }
    assert_eq!(report.first_queries.len(), 3);
    assert_eq!((vx.forks(), vx.captures()), (0, 0));
    assert_eq!(*databases.lock().expect("lock poisoned"), BTreeSet::new());
    assert_nothing_left(&vx);
}

/// In the one VM a mutant that is not taken back would be there with the next one.
#[test]
fn a_mutant_that_could_not_be_taken_back_is_never_tested_with_another() {
    let project = Path::new(env!("CARGO_TARGET_TMPDIR")).join("not-taken-back");
    let _ = fs::remove_dir_all(&project);
    fs::create_dir_all(project.join("src")).expect("it is made");
    for (file, text) in [
        ("a.rs", "pub fn a(x: i32) -> bool { x > 1 }"),
        ("b.rs", "pub fn b(x: i32) -> bool { x > 1 && x < 5 }"),
    ] {
        fs::write(project.join("src").join(file), text).expect("it is written");
    }
    let vx = MockVirtax::new(|files, command| {
        let changed = files.iter().filter(|(path, text)| {
            let own = path.strip_prefix("/mutfork-worker-0/");
            own.is_some_and(|file| files[&format!("/work/{file}")] != **text)
        });
        let tests = command.contains("timeout -s KILL");
        ended(Exit::Code(match changed.count() {
            0 | 1 if tests => 0,
            _ if tests => panic!("two mutants at once"),
            _ => 0,
        }))
    });
    // The control writes the file, then its mutant, and then it is taken back.
    let writes = AtomicUsize::new(0);
    let vx = vx.with_fault(move |call, path| {
        if call == Call::WriteFile
            && path.ends_with("a.rs")
            && writes.fetch_add(1, Ordering::SeqCst) == 2
        {
            bail!("the disk is full");
        }
        Ok(())
    });
    let mut config = config(1);
    config.engine = Engine::PgTemplate;
    config.database = Some("SHOP=me@127.0.0.1:5432/shop".to_owned());
    let report = runner::run(&vx, &project, &config).expect("the run finishes");
    let labels: Vec<&str> = report
        .tested
        .iter()
        .map(|one| one.outcome.label())
        .collect();
    assert_eq!(labels, ["survived", "error", "survived", "survived"]);
    fs::remove_dir_all(project).expect("it is removed");
}

#[test]
fn a_benchmark_runs_every_engine_at_every_concurrency_and_says_which_run_failed() {
    let vx = MockVirtax::new(cargo);
    let plan = Plan {
        engines: vec![Engine::Legacy, Engine::PgTemplate],
        concurrency: vec![1, 4],
        trials: 2,
    };
    let mut seen = 0;
    let trials = bench::run(&vx, pricing(), &config(1), &plan, |_| {
        seen += 1;
        Ok(())
    });
    let trials = trials.expect("a failed run does not end it");
    assert_eq!((trials.len(), seen), (8, 8));
    // Each round begins with another engine.
    let engines: Vec<Engine> = trials.iter().map(|trial| trial.engine).collect();
    assert_eq!(engines[0], engines[5]);
    for trial in &trials {
        match &trial.report {
            Ok(report) => assert_eq!(report.config.concurrency, trial.concurrency),
            Err(why) => assert!(why.contains("--database"), "{why}"),
        }
        assert_eq!(trial.report.is_ok(), trial.engine == Engine::Legacy);
    }
    assert_nothing_left(&vx);
}
