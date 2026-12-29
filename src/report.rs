//! What a run found, the numbers drawn from it, and its text and JSON forms.

use std::fmt;
use std::mem;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};

use crate::mutate::Mutant;
use crate::runner::{Config, Engine};

/// Lines shown around a surviving mutant in the JSON and HTML reports.
pub(crate) const CONTEXT: usize = 3;

/// What became of one mutant.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The tests failed: they notice the change.
    Killed,
    /// The tests passed: nothing checks this.
    Survived,
    /// The tests did not end in time, which counts as noticing.
    TimedOut,
    /// The change does not compile, so it says nothing about the tests.
    Unviable,
    /// The mutant could not be tried.
    Error(String),
}

impl Outcome {
    /// Every outcome, noticed ones first.
    pub(crate) const ALL: [Self; 5] = [
        Self::Killed,
        Self::TimedOut,
        Self::Survived,
        Self::Unviable,
        Self::Error(String::new()),
    ];

    /// The outcome in one word.
    pub fn label(&self) -> &'static str {
        match self {
            Self::Killed => "killed",
            Self::Survived => "survived",
            Self::TimedOut => "timeout",
            Self::Unviable => "unviable",
            Self::Error(_) => "error",
        }
    }
}

/// What gave a mutant its verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum How {
    /// A fork made before the build, in which it was built and tested whole.
    Rebuilt,
    /// A copy of the database, on which it was tested whole after its build.
    Copied,
    /// A fork made in the middle of a test, where it first made a difference.
    Forked,
    /// The run without any mutant, in which it never would have made one.
    Trunk,
}

impl How {
    pub fn label(self) -> &'static str {
        match self {
            Self::Rebuilt => "own build",
            Self::Copied => "database copy",
            Self::Forked => "mid-test fork",
            Self::Trunk => "no difference",
        }
    }
}

/// How long each step of one fork took. A step that was not reached is `None`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    /// When the fork was asked for, since the first mutant was.
    pub started: Duration,
    /// Taking the point for this fork alone, while the tests stood still.
    pub capture: Option<Duration>,
    /// From asking for the disk copy until the fork ran.
    pub fork: Option<Duration>,
    /// From the same moment until the fork said that its mutant was on.
    pub active: Option<Duration>,
    /// Writing the mutant and building it.
    pub build: Option<Duration>,
    pub test: Option<Duration>,
    pub cleanup: Duration,
    /// All of it, the removal included.
    pub total: Duration,
}

/// One mutant and what became of it.
#[derive(Clone, Debug)]
pub struct Tested {
    pub mutant: Mutant,
    pub outcome: Outcome,
    /// The names of the tests that failed.
    pub killed_by: Vec<String>,
    /// The end of what those tests said.
    pub output: Option<String>,
    pub how: How,
    /// Which of the parallel workers ran it, from 0.
    pub worker: usize,
    pub timing: Timing,
}

/// How long the work done once, before any fork, took.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Prepared {
    /// Network, image, boot and upload.
    pub boot: Duration,
    pub setup: Duration,
    pub build: Duration,
    pub capture: Duration,
}

/// A finished run.
#[derive(Clone, Debug)]
pub struct Report {
    /// The name of the project's directory.
    pub project: String,
    pub config: Config,
    pub started: SystemTime,
    /// How long each mutant's tests were given.
    pub timeout: Duration,
    pub prepared: Prepared,
    /// The fork without a mutation.
    pub control: Timing,
    /// In the order of the source.
    pub tested: Vec<Tested>,
    /// All mutants, from the first fork to the last removal.
    pub wall: Duration,
    /// The one run of the tests that `midtest` forks from, from the same start until
    /// they had passed, all the time they stood still included.
    pub trunk: Option<Duration>,
    /// From asking for a fork until the database in it answered a query, for the
    /// forks made after the mutants to time just that.
    pub first_queries: Vec<Duration>,
    /// How many things the run left on the cluster, or `None` when the cluster
    /// did not say.
    pub leaked: Option<usize>,
    /// The wall clock of the run this one is compared with, usually at `-j 1`.
    pub baseline: Option<Duration>,
}

/// How long forks took to start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Latency {
    pub count: usize,
    pub p50: Duration,
    pub p95: Duration,
    pub max: Duration,
    pub mean: Duration,
}

impl Latency {
    /// Sums the samples up, or gives `None` without any.
    pub fn of(mut samples: Vec<Duration>) -> Option<Self> {
        samples.sort();
        let max = *samples.last()?;
        let count = samples.len();
        Some(Self {
            count,
            p50: percentile(&samples, 0.50),
            p95: percentile(&samples, 0.95),
            max,
            mean: samples.iter().sum::<Duration>().div_f64(count as f64),
        })
    }
}

/// The value below which this share of the samples lies, drawn on the line
/// between the two nearest ones, as numpy and spreadsheets do it.
fn percentile(sorted: &[Duration], share: f64) -> Duration {
    let rank = share * (sorted.len() - 1) as f64;
    let (low, high) = (sorted[rank.floor() as usize], sorted[rank.ceil() as usize]);
    low + (high - low).mul_f64(rank.fract())
}

impl Report {
    /// How many mutants had this outcome, whatever an error said.
    pub fn count(&self, outcome: &Outcome) -> usize {
        self.with(outcome).count()
    }

    /// Mutants that could not be tried.
    pub fn errors(&self) -> usize {
        self.count(&Outcome::Error(String::new()))
    }

    /// Whether every mutant was tried and nothing is left on the cluster.
    pub fn is_clean(&self) -> bool {
        self.errors() == 0 && self.leaked == Some(0)
    }

    /// The mutants no test noticed.
    pub fn survivors(&self) -> impl Iterator<Item = &Tested> {
        self.with(&Outcome::Survived)
    }

    fn with(&self, outcome: &Outcome) -> impl Iterator<Item = &Tested> {
        let wanted = mem::discriminant(outcome);
        self.tested
            .iter()
            .filter(move |tested| mem::discriminant(&tested.outcome) == wanted)
    }

    pub(crate) fn noticed(&self) -> usize {
        self.count(&Outcome::Killed) + self.count(&Outcome::TimedOut)
    }

    pub(crate) fn viable(&self) -> usize {
        self.noticed() + self.count(&Outcome::Survived)
    }

    /// The share of viable mutants the tests noticed, or `None` without any.
    pub fn score(&self) -> Option<f64> {
        let viable = self.viable();
        (viable > 0).then(|| self.noticed() as f64 / viable as f64)
    }

    /// How long the mutants' forks took to start, those that did.
    pub fn forks(&self) -> Option<Latency> {
        Latency::of(
            self.tested
                .iter()
                .filter_map(|one| one.timing.fork)
                .collect(),
        )
    }

    /// How long it took from asking for a fork made in mid-test until its mutant
    /// was on.
    pub fn activations(&self) -> Option<Latency> {
        let active = self.tested.iter().filter_map(|one| one.timing.active);
        Latency::of(active.collect())
    }

    /// How long the tests stood still for each point taken in the middle of them.
    pub fn captures(&self) -> Option<Latency> {
        let captures = self.tested.iter().filter_map(|one| one.timing.capture);
        Latency::of(captures.collect())
    }

    /// How many mutants got their verdict in this way.
    pub fn decided(&self, how: How) -> usize {
        self.tested.iter().filter(|one| one.how == how).count()
    }

    /// Every mutant's own time added up: what they take one after another.
    pub fn sequential(&self) -> Duration {
        self.tested.iter().map(|one| one.timing.total).sum()
    }

    /// How many times shorter the wall clock was than that of the run this one
    /// is compared with, or `None` without one: a run alone has no speedup.
    pub fn speedup(&self) -> Option<f64> {
        let wall = self.wall.as_secs_f64();
        let baseline = self.baseline.filter(|_| wall > 0.0)?;
        Some(baseline.as_secs_f64() / wall)
    }

    /// How many mutants were under way at once, on average. It is no speedup:
    /// on a crowded host each of them takes longer, and this counts that as work.
    pub fn in_flight(&self) -> f64 {
        let wall = self.wall.as_secs_f64();
        if wall > 0.0 {
            self.sequential().as_secs_f64() / wall
        } else {
            1.0
        }
    }

    /// What a run without forks repeats for every mutant.
    pub(crate) fn prepared_once(&self) -> Duration {
        let Prepared {
            boot, setup, build, ..
        } = self.prepared;
        boot + setup + build
    }

    /// The whole report for programs. Every time is in milliseconds.
    pub fn json(&self) -> Value {
        let config = &self.config;
        let started = self.started.duration_since(SystemTime::UNIX_EPOCH);
        let copies = config.engine == Engine::PgTemplate;
        json!({
            "schema": 2,
            "mutfork": env!("CARGO_PKG_VERSION"),
            "run": {
                "id": config.run,
                "project": self.project,
                "started_unix": started.unwrap_or_default().as_secs(),
                "image": config.image,
                "cpus": config.cpus,
                "memory": config.memory,
                "concurrency": config.concurrency,
                "engine": config.engine.name(),
                "setup": config.setup,
                "build": config.build,
                "test": config.test,
                "mutate": config.mutate,
                "timeout_ms": millis(self.timeout),
            },
            "summary": {
                "mutants": self.tested.len(),
                "killed": self.count(&Outcome::Killed),
                "survived": self.count(&Outcome::Survived),
                "timeout": self.count(&Outcome::TimedOut),
                "unviable": self.count(&Outcome::Unviable),
                "error": self.errors(),
                "score": self.score(),
                "leaked": self.leaked,
            },
            "prepare": {
                "boot_ms": millis(self.prepared.boot),
                "setup_ms": millis(self.prepared.setup),
                "build_ms": millis(self.prepared.build),
                "capture_ms": millis(self.prepared.capture),
            },
            "control": timing_json(&self.control, copies),
            "fork_latency": self.forks().filter(|_| !copies).as_ref().map(latency_json),
            "copy_latency": self.forks().filter(|_| copies).as_ref().map(latency_json),
            "activation_latency": self.activations().as_ref().map(latency_json),
            "capture_latency": self.captures().as_ref().map(latency_json),
            "first_query_latency": Latency::of(self.first_queries.clone()).as_ref().map(latency_json),
            "timing": {
                "wall_ms": millis(self.wall),
                "trunk_ms": self.trunk.map(millis),
                "sequential_ms": millis(self.sequential()),
                "in_flight": round(self.in_flight(), 100.0),
                "baseline_wall_ms": self.baseline.map(millis),
                "speedup": self.speedup().map(|times| round(times, 100.0)),
            },
            "survivors": self.survivors().map(survivor_json).collect::<Vec<_>>(),
            "mutants": self.tested.iter().map(tested_json).collect::<Vec<_>>(),
        })
    }
}

pub(crate) fn latency_json(latency: &Latency) -> Value {
    json!({
        "count": latency.count,
        "p50_ms": millis(latency.p50),
        "p95_ms": millis(latency.p95),
        "max_ms": millis(latency.max),
        "mean_ms": millis(latency.mean),
    })
}

fn mutant_json(mutant: &Mutant) -> Value {
    json!({
        "file": mutant.file,
        "line": mutant.line,
        "column": mutant.column,
        "original": mutant.original,
        "replacement": mutant.replacement,
    })
}

fn survivor_json(tested: &Tested) -> Value {
    let diff = tested.mutant.diff(CONTEXT);
    let mut value = mutant_json(&tested.mutant);
    value["diff"] = json!({
        "first_line": diff.line - diff.before.len(),
        "before": diff.before,
        "original": diff.original,
        "mutated": diff.mutated,
        "after": diff.after,
    });
    value
}

fn tested_json(tested: &Tested) -> Value {
    let mut value = mutant_json(&tested.mutant);
    value["outcome"] = json!(tested.outcome.label());
    value["error"] = match &tested.outcome {
        Outcome::Error(why) => json!(why),
        _ => Value::Null,
    };
    value["killed_by"] = json!(tested.killed_by);
    value["output"] = json!(tested.output);
    value["how"] = json!(tested.how.label());
    value["worker"] = json!(tested.worker);
    value["timing"] = timing_json(&tested.timing, tested.how == How::Copied);
    value
}

/// `copies` says that what was made for the mutant is a copy of the database, which
/// must not pass for a fork.
fn timing_json(timing: &Timing, copies: bool) -> Value {
    json!({
        "started_ms": millis(timing.started),
        "capture_ms": timing.capture.map(millis),
        "fork_ms": timing.fork.filter(|_| !copies).map(millis),
        "copy_ms": timing.fork.filter(|_| copies).map(millis),
        "active_ms": timing.active.map(millis),
        "build_ms": timing.build.map(millis),
        "test_ms": timing.test.map(millis),
        "cleanup_ms": millis(timing.cleanup),
        "total_ms": millis(timing.total),
    })
}

pub(crate) fn millis(time: Duration) -> f64 {
    round(time.as_secs_f64() * 1000.0, 10.0)
}

fn round(value: f64, parts: f64) -> f64 {
    (value * parts).round() / parts
}

/// A time as people read it: `197 ms` below a second, `12.4 s` from there.
pub(crate) fn human(time: Duration) -> String {
    if time < Duration::from_millis(1000) {
        format!("{} ms", time.as_millis())
    } else {
        format!("{:.1} s", time.as_secs_f64())
    }
}

/// `1 fork`, `2 forks`, `3 copies`.
pub(crate) fn counted(count: usize, one: &str) -> String {
    match one.strip_suffix('y') {
        _ if count == 1 => format!("{count} {one}"),
        Some(stem) => format!("{count} {stem}ies"),
        None => format!("{count} {one}s"),
    }
}

pub(crate) fn percent(share: f64) -> String {
    format!("{:.1}%", share * 100.0)
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let width = match self.config.engine {
            Engine::Legacy | Engine::PgTemplate => 16,
            Engine::MidTest => 26,
        };
        let mut row = |name: &str, value: String| writeln!(f, "  {name:<width$}{value}");
        row("project", self.project.clone())?;
        row("engine", self.config.engine.name().to_owned())?;
        row("concurrency", self.config.concurrency.to_string())?;
        row("mutants", self.tested.len().to_string())?;
        for outcome in &Outcome::ALL {
            let count = self.count(outcome);
            row(&format!("  {}", outcome.label()), count.to_string())?;
        }
        row(
            "mutation score",
            self.score()
                .map_or("none, no mutant could be judged".to_owned(), |score| {
                    format!(
                        "{} ({} of {} noticed)",
                        percent(score),
                        self.noticed(),
                        self.viable()
                    )
                }),
        )?;
        if self.config.engine == Engine::MidTest {
            for how in [How::Forked, How::Rebuilt, How::Trunk] {
                row(&format!("  {}", how.label()), self.decided(how).to_string())?;
            }
        }
        let (forks, one) = match self.config.engine {
            Engine::PgTemplate => ("copy latency", "copy"),
            _ => ("fork latency", "fork"),
        };
        let latencies = [
            ("capture latency", self.captures(), "capture"),
            (forks, self.forks(), one),
            ("mutant on after", self.activations(), "fork"),
            ("first query", Latency::of(self.first_queries.clone()), one),
        ];
        for (name, latency, one) in latencies {
            let Some(latency) = latency else { continue };
            row(
                name,
                format!(
                    "p50 {}, p95 {}, max {} ({})",
                    human(latency.p50),
                    human(latency.p95),
                    human(latency.max),
                    counted(latency.count, one),
                ),
            )?;
        }
        row("wall clock", human(self.wall))?;
        if let (Some(times), Some(baseline)) = (self.speedup(), self.baseline) {
            let against = human(baseline);
            row(
                "speedup",
                format!("{times:.2}x, wall clock against {against}"),
            )?;
        }
        row(
            "mutant time",
            format!(
                "{}, {:.2} in flight on average",
                human(self.sequential()),
                self.in_flight()
            ),
        )?;
        row(
            "prepared once",
            format!(
                "{} (boot {}, setup {}, build {}), captured in {}",
                human(self.prepared_once()),
                human(self.prepared.boot),
                human(self.prepared.setup),
                human(self.prepared.build),
                human(self.prepared.capture),
            ),
        )?;
        row(
            "left behind",
            self.leaked
                .map_or("unknown, the cluster did not say".to_owned(), |left| {
                    left.to_string()
                }),
        )?;
        let survivors: Vec<&Tested> = self.survivors().collect();
        if survivors.is_empty() {
            return Ok(());
        }
        write!(f, "\nsurviving mutants, which no test noticed:")?;
        for tested in survivors {
            let diff = tested.mutant.diff(0);
            write!(
                f,
                "\n\n  {}\n    - {}\n    + {}",
                tested.mutant,
                diff.original.trim(),
                diff.mutated.trim()
            )?;
        }
        writeln!(f)
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
pub(crate) mod tests {
    use super::*;
    use crate::mutate;

    const SOURCE: &str =
        "// <money>\nfn f(a: i32, b: i32) -> bool {\n    a + b < 3 && !(a == b)\n}\n";

    fn ms(millis: u64) -> Duration {
        Duration::from_millis(millis)
    }

    /// Five mutants on two workers, one of each outcome.
    pub(crate) fn sample() -> Report {
        let outcomes = [
            Outcome::Killed,
            Outcome::Survived,
            Outcome::TimedOut,
            Outcome::Unviable,
            Outcome::Error("the cluster <went> away".to_owned()),
        ];
        let mutants = mutate::find("src/lib.rs", SOURCE).unwrap();
        let tested = mutants.into_iter().zip(outcomes).zip(0..);
        Report {
            project: "sample".to_owned(),
            config: Config {
                run: "r1".to_owned(),
                image: "rust".to_owned(),
                cpus: 2,
                memory: "2G".to_owned(),
                setup: "sh setup.sh && echo \"<ready>\"".to_owned(),
                build: "build".to_owned(),
                test: "test".to_owned(),
                timeout: None,
                concurrency: 2,
                engine: Engine::Legacy,
                database: None,
                probes: 0,
                mutate: Vec::new(),
            },
            started: SystemTime::UNIX_EPOCH + ms(1_798_300_000_000),
            timeout: ms(5_000),
            prepared: Prepared {
                boot: ms(2_000),
                setup: ms(8_000),
                build: ms(1_500),
                capture: ms(101),
            },
            control: Timing::default(),
            tested: tested
                .map(|((mutant, outcome), index)| Tested {
                    mutant,
                    killed_by: match outcome {
                        Outcome::Killed => vec!["tests::adds".to_owned()],
                        _ => vec![],
                    },
                    output: (outcome == Outcome::Killed).then(|| "tests::adds failed".to_owned()),
                    how: How::Rebuilt,
                    worker: index % 2,
                    timing: Timing {
                        started: ms(1_000 * (index as u64 / 2)),
                        capture: None,
                        active: None,
                        fork: (!matches!(outcome, Outcome::Error(_)))
                            .then(|| ms(100 * (index as u64 + 1))),
                        build: Some(ms(500)),
                        test: (outcome != Outcome::Unviable).then(|| ms(200)),
                        cleanup: ms(50),
                        total: ms(1_000),
                    },
                    outcome,
                })
                .collect(),
            wall: ms(2_500),
            trunk: None,
            first_queries: vec![],
            leaked: Some(0),
            baseline: None,
        }
    }

    #[test]
    fn percentiles_lie_between_the_nearest_samples() {
        let forks = Latency::of(vec![ms(400), ms(100), ms(300), ms(200)]).unwrap();
        assert_eq!(forks.count, 4);
        assert_eq!(forks.p50, ms(250));
        assert_eq!(forks.p95, ms(385));
        assert_eq!(forks.max, ms(400));
        assert_eq!(forks.mean, ms(250));

        let one = Latency::of(vec![ms(7)]).unwrap();
        assert_eq!(
            (one.p50, one.p95, one.max, one.mean),
            (ms(7), ms(7), ms(7), ms(7))
        );
        assert_eq!(Latency::of(vec![]), None);
    }

    #[test]
    fn a_speedup_is_wall_clock_against_wall_clock_and_needs_another_run() {
        let mut report = sample();
        assert_eq!(report.sequential(), ms(5_000));
        assert_eq!(report.in_flight(), 2.0);
        assert_eq!(report.speedup(), None, "it was compared with nothing");
        report.baseline = Some(ms(4_000));
        assert_eq!(report.speedup(), Some(1.6), "not the 2.0 in flight");
        assert_eq!(report.json()["timing"]["speedup"], 1.6);
        assert!(
            report
                .to_string()
                .contains("1.60x, wall clock against 4.0 s")
        );
        report.wall = Duration::ZERO;
        assert_eq!((report.in_flight(), report.speedup()), (1.0, None));
    }

    #[test]
    fn a_fork_that_never_ran_has_no_latency() {
        let forks = sample().forks().unwrap();
        assert_eq!((forks.count, forks.max), (4, ms(400)));
    }

    #[test]
    fn unviable_mutants_and_errors_are_not_in_the_score() {
        let mut report = sample();
        assert_eq!(report.score(), Some(2.0 / 3.0));
        report.tested.retain(|one| one.outcome == Outcome::Unviable);
        assert_eq!(report.score(), None);
    }

    #[test]
    fn a_run_is_clean_only_when_it_is_known_to_be() {
        let mut report = sample();
        assert!(!report.is_clean(), "one mutant could not be tried");
        report.tested.pop();
        assert!(report.is_clean());
        report.leaked = Some(1);
        assert!(!report.is_clean());
        report.leaked = None;
        assert!(!report.is_clean());
    }

    #[test]
    fn the_json_has_all_there_is_to_know() {
        let json = sample().json();
        assert_eq!(json["run"]["concurrency"], 2);
        assert_eq!(json["run"]["started_unix"], 1_798_300_000);
        assert_eq!(
            json["summary"],
            json!({
                "mutants": 5, "killed": 1, "survived": 1, "timeout": 1, "unviable": 1,
                "error": 1, "score": 2.0 / 3.0, "leaked": 0,
            })
        );
        assert_eq!(
            json["fork_latency"],
            json!({"count": 4, "p50_ms": 250.0, "p95_ms": 385.0, "max_ms": 400.0, "mean_ms": 250.0})
        );
        assert_eq!(
            json["timing"],
            json!({
                "wall_ms": 2500.0, "trunk_ms": null, "sequential_ms": 5000.0, "in_flight": 2.0,
                "baseline_wall_ms": null, "speedup": null,
            })
        );
        assert_eq!(
            json["survivors"],
            json!([{
                "file": "src/lib.rs", "line": 3, "column": 11,
                "original": "<", "replacement": "<=",
                "diff": {
                    "first_line": 1,
                    "before": ["// <money>", "fn f(a: i32, b: i32) -> bool {"],
                    "original": "    a + b < 3 && !(a == b)",
                    "mutated": "    a + b <= 3 && !(a == b)",
                    "after": ["}"],
                },
            }])
        );
        let mutants = json["mutants"].as_array().unwrap();
        assert_eq!(mutants.len(), 5);
        assert_eq!(mutants[0]["killed_by"], json!(["tests::adds"]));
        assert_eq!(mutants[0]["output"], json!("tests::adds failed"));
        assert_eq!(mutants[3]["timing"]["test_ms"], Value::Null);
        assert_eq!(mutants[4]["error"], "the cluster <went> away");
        assert_eq!(mutants[4]["timing"]["fork_ms"], Value::Null);
    }

    #[test]
    fn a_copy_of_a_database_does_not_pass_for_a_fork() {
        let mut report = sample();
        report.config.engine = Engine::PgTemplate;
        report.tested[0].how = How::Copied;
        let json = report.json();
        assert_eq!(json["fork_latency"], Value::Null);
        assert_eq!(json["copy_latency"]["p50_ms"], 250.0);
        let timing = &json["mutants"][0]["timing"];
        assert_eq!(
            (&timing["fork_ms"], &timing["copy_ms"]),
            (&Value::Null, &json!(100.0))
        );
    }

    #[test]
    fn the_text_has_the_numbers_and_the_survivors() {
        let text = sample().to_string();
        for line in [
            "  mutation score  66.7% (2 of 3 noticed)",
            "  fork latency    p50 250 ms, p95 385 ms, max 400 ms (4 forks)",
            "  wall clock      2.5 s",
            "  mutant time     5.0 s, 2.00 in flight on average",
            "  left behind     0",
            "  src/lib.rs:3:11 replace `<` with `<=`",
            "    - a + b < 3 && !(a == b)",
            "    + a + b <= 3 && !(a == b)",
        ] {
            assert!(
                text.lines().any(|one| one == line),
                "no {line:?} in:\n{text}"
            );
        }
    }
}
