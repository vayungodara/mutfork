//! The same mutants with every engine and at every concurrency, again and again,
//! and what came of it as JSON and as tables.

use std::fmt::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, ensure};
use serde_json::{Value, json};

use crate::report::{Latency, Outcome, Report, Timing, counted, human, latency_json, millis};
use crate::runner::{self, Config, Engine, LATE_LIMIT, Looks};
use crate::virtax::Virtax;

/// What to compare.
#[derive(Clone, Debug)]
pub struct Plan {
    pub engines: Vec<Engine>,
    pub concurrency: Vec<usize>,
    /// How many runs each engine gets at each concurrency. Every one of them boots
    /// and prepares a VM of its own.
    pub trials: usize,
}

/// One whole run.
#[derive(Clone, Debug)]
pub struct Trial {
    pub engine: Engine,
    pub concurrency: usize,
    /// Which one of its kind, from 1.
    pub number: usize,
    /// What came of it, or why nothing did.
    pub report: Result<Report, String>,
    /// How many things it left on the cluster, or `None` when that is not certain.
    pub left: Option<usize>,
}

/// Runs all of the plan, and gives each run to `each` as soon as it has ended.
///
/// The engines take turns within a round, and each round begins with another one.
/// So a host that gets slower with time does it to all of them.
///
/// # Errors
///
/// Fails when `each` does and when the run is interrupted. A run that fails is a
/// [`Trial`] without a report.
pub fn run(
    vx: &dyn Virtax,
    root: &Path,
    config: &Config,
    plan: &Plan,
    mut each: impl FnMut(&Trial) -> Result<()>,
) -> Result<Vec<Trial>> {
    let packed = runner::packed(root)?;
    let trials = run_all(vx, root, config, plan, |mut trial| {
        // Runs of two projects cannot be compared.
        if runner::packed(root)? != packed {
            trial.report = Err("the project was changed while the benchmark ran".to_owned());
        }
        each(&trial)?;
        Ok(trial)
    });
    // What a run was not told of may have appeared since it ended.
    runner::sweep(vx, &config.run, Looks::Once, LATE_LIMIT);
    trials
}

fn run_all(
    vx: &dyn Virtax,
    root: &Path,
    config: &Config,
    plan: &Plan,
    mut each: impl FnMut(Trial) -> Result<Trial>,
) -> Result<Vec<Trial>> {
    let mut trials = Vec::new();
    let all = plan.trials * plan.concurrency.len() * plan.engines.len();
    for round in 0..plan.trials {
        for &concurrency in &plan.concurrency {
            for turn in 0..plan.engines.len() {
                let engine = plan.engines[(turn + round) % plan.engines.len()];
                let number = trials.len() + 1;
                eprintln!("\n[{number}/{all}] {} -j {concurrency}", engine.name());
                let config = Config {
                    run: runner::trial_id(&config.run, number),
                    engine,
                    concurrency,
                    ..config.clone()
                };
                let report = runner::run(vx, root, &config);
                ensure!(!vx.interrupted(), "interrupted after {} runs", number - 1);
                let left = match &report {
                    Ok(report) => report.leaked,
                    Err(error) => {
                        eprintln!("this run failed: {error:#}");
                        // One that may still appear is not nothing.
                        let certain = vx.unanswered().is_empty();
                        runner::left(vx, &config.run).filter(|_| certain)
                    }
                };
                let trial = Trial {
                    engine,
                    concurrency,
                    number: round + 1,
                    report: report.map_err(|error| format!("{error:#}")),
                    left,
                };
                trials.push(each(trial)?);
            }
        }
    }
    Ok(trials)
}

/// All runs of a benchmark, summed up.
#[derive(Debug)]
pub struct Summary<'a> {
    pub trials: &'a [Trial],
    /// Where and on what it ran, in the words of whoever ran it.
    pub note: &'a str,
    /// The release of the cluster.
    pub virtax: &'a str,
}

/// The runs of one engine at one concurrency.
struct Cell<'a> {
    engine: Engine,
    concurrency: usize,
    failed: usize,
    reports: Vec<&'a Report>,
    /// Whether they all have the mutants and the verdicts of the reference.
    agrees: bool,
}

/// The middle and both ends of a few runs' times.
struct Spread {
    median: Duration,
    least: Duration,
    most: Duration,
}

impl Spread {
    fn of(times: impl Iterator<Item = Duration>) -> Option<Self> {
        let times: Vec<Duration> = times.collect();
        let least = *times.iter().min()?;
        let latency = Latency::of(times)?;
        Some(Self {
            median: latency.p50,
            least,
            most: latency.max,
        })
    }

    fn json(&self) -> Value {
        json!({
            "median_ms": millis(self.median),
            "min_ms": millis(self.least),
            "max_ms": millis(self.most),
        })
    }
}

impl Cell<'_> {
    /// Whether each of its runs ended, tried every mutant and came to the right
    /// verdicts. One that did not has done something else, and its time is no time to
    /// compare.
    fn is_whole(&self) -> bool {
        let is_whole = |report: &&Report| report.errors() == 0;
        self.failed == 0 && self.agrees && self.reports.iter().all(is_whole)
    }

    fn wall(&self) -> Option<Spread> {
        Spread::of(self.reports.iter().map(|report| report.wall))
    }

    fn prepared(&self) -> Option<Spread> {
        let whole = |report: &&Report| report.prepared_once() + report.prepared.capture;
        Spread::of(self.reports.iter().map(whole))
    }

    /// One kind of latency, over all mutants of all runs.
    fn pooled<I: IntoIterator<Item = Duration>>(
        &self,
        samples: impl Fn(&Report) -> I,
    ) -> Option<Latency> {
        Latency::of(self.reports.iter().flat_map(|one| samples(one)).collect())
    }

    /// Whether what it makes for a mutant is a copy of the database, and no fork.
    fn copies(&self) -> bool {
        self.engine == Engine::PgTemplate
    }

    fn forks(&self) -> Option<Latency> {
        self.pooled(|report| timings(report, |timing| timing.fork))
    }

    fn captures(&self) -> Option<Latency> {
        self.pooled(|report| timings(report, |timing| timing.capture))
    }

    fn activations(&self) -> Option<Latency> {
        self.pooled(|report| timings(report, |timing| timing.active))
    }

    fn first_queries(&self) -> Option<Latency> {
        self.pooled(|report| report.first_queries.clone())
    }

    /// From starting on a mutant until all of it was removed.
    fn mutants(&self) -> Option<Latency> {
        self.pooled(|report| timings(report, |timing| timing.fork.map(|_| timing.total)))
    }
}

fn timings(report: &Report, step: impl Fn(&Timing) -> Option<Duration>) -> Vec<Duration> {
    let tested = report.tested.iter();
    tested.filter_map(|one| step(&one.timing)).collect()
}

/// What one run came to differently from another, in words.
fn differences(report: &Report, reference: &Report) -> Vec<String> {
    // With all of the source, as another one may have an operator in the same place.
    let mutants = report.tested.iter().map(|one| &one.mutant);
    if !mutants.eq(reference.tested.iter().map(|one| &one.mutant)) {
        return vec!["other mutants".to_owned()];
    }
    let both = report.tested.iter().zip(&reference.tested);
    let differ = both.filter(|(one, meant)| one.outcome != meant.outcome);
    let differ = differ.map(|(one, meant)| {
        let (is, meant) = (one.outcome.label(), meant.outcome.label());
        format!("{} is {is} and not {meant}", one.mutant)
    });
    differ.collect()
}

impl Summary<'_> {
    fn cells(&self) -> Vec<Cell<'_>> {
        let mut cells: Vec<Cell> = Vec::new();
        let reference = self.reference().map(|(_, report)| report);
        for trial in self.trials {
            let kind = (trial.engine, trial.concurrency);
            let known = cells
                .iter()
                .position(|cell| (cell.engine, cell.concurrency) == kind);
            let index = match known {
                Some(index) => index,
                None => {
                    cells.push(Cell {
                        engine: trial.engine,
                        concurrency: trial.concurrency,
                        failed: 0,
                        reports: Vec::new(),
                        agrees: true,
                    });
                    cells.len() - 1
                }
            };
            let cell = &mut cells[index];
            match &trial.report {
                Ok(report) => {
                    let agrees = reference.is_some_and(|one| differences(report, one).is_empty());
                    cell.agrees &= agrees;
                    cell.reports.push(report);
                }
                Err(_) => cell.failed += 1,
            }
        }
        cells.sort_by_key(|cell| (cell.concurrency, order(cell.engine)));
        cells
    }

    fn reports(&self) -> impl Iterator<Item = (&Trial, &Report)> {
        let trials = self.trials.iter();
        trials.filter_map(|trial| Some((trial, trial.report.as_ref().ok()?)))
    }

    /// The run whose verdicts all others have to come to: the first one that tried
    /// every mutant, of the engine that forks for whole runs if there is one.
    fn reference(&self) -> Option<(&Trial, &Report)> {
        self.reports()
            .min_by_key(|(trial, report)| (report.errors() > 0, trial.engine != Engine::Legacy))
    }

    /// Everything that is not as in the reference, in words.
    pub fn differences(&self) -> Vec<String> {
        let Some((_, reference)) = self.reference() else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for (trial, report) in self.reports() {
            let (engine, at) = (trial.engine.name(), trial.concurrency);
            for difference in differences(report, reference) {
                let number = trial.number;
                found.push(format!("{engine} -j {at}, run {number}: {difference}"));
            }
        }
        found
    }

    /// What all runs left on the cluster, or `None` when it did not always say.
    pub fn leaked(&self) -> Option<usize> {
        self.trials.iter().map(|trial| trial.left).sum()
    }

    /// Whether every run tried every mutant, came to the same verdicts and left
    /// nothing behind.
    pub fn is_clean(&self) -> bool {
        let clean = |trial: &Trial| trial.report.as_ref().is_ok_and(Report::is_clean);
        self.trials.iter().all(clean) && self.differences().is_empty()
    }

    /// How many times shorter this cell's median wall clock is than that of
    /// another engine at the same concurrency, if all their runs were whole.
    fn speedup(cells: &[Cell], of: &Cell, over: Engine) -> Option<f64> {
        let other = cells
            .iter()
            .find(|cell| (cell.engine, cell.concurrency) == (over, of.concurrency))
            .filter(|cell| cell.is_whole() && of.is_whole())?;
        let (wall, other) = (of.wall()?.median, other.wall()?.median);
        Some(other.as_secs_f64() / wall.as_secs_f64())
    }

    /// Everything for programs. Every time is in milliseconds.
    pub fn json(&self) -> Value {
        let cells = self.cells();
        let latency = |latency: Option<Latency>| latency.as_ref().map(latency_json);
        let rounded = |times: Option<f64>| times.map(|times| (times * 100.0).round() / 100.0);
        let rows = cells.iter().map(|cell| {
            json!({
                "engine": cell.engine.name(),
                "concurrency": cell.concurrency,
                "runs": cell.reports.len(),
                "failed_runs": cell.failed,
                "untried_mutants": cell.reports.iter().map(|one| one.errors()).sum::<usize>(),
                "vm": cell.reports.first().map(|one| json!({
                    "cpus": one.config.cpus,
                    "memory": one.config.memory,
                })),
                "wall": cell.wall().map(|wall| wall.json()),
                "walls_ms": cell.reports.iter().map(|one| millis(one.wall)).collect::<Vec<_>>(),
                "prepare": cell.prepared().map(|prepared| prepared.json()),
                "speedup_over_legacy": rounded(Self::speedup(&cells, cell, Engine::Legacy)),
                "speedup_over_pg_template":
                    rounded(Self::speedup(&cells, cell, Engine::PgTemplate)),
                // For `pg-template` not of a VM, but of a database.
                "fork_latency": latency(cell.forks().filter(|_| !cell.copies())),
                "copy_latency": latency(cell.forks().filter(|_| cell.copies())),
                "capture_latency": latency(cell.captures()),
                "activation_latency": latency(cell.activations()),
                "first_query_latency": latency(cell.first_queries()),
                "mutant_time": latency(cell.mutants()),
            })
        });
        let first = self.reference().map(|(_, report)| report);
        json!({
            "schema": 1,
            "mutfork": env!("CARGO_PKG_VERSION"),
            "virtax": self.virtax,
            "note": self.note,
            "project": first.map(|report| &report.project),
            "mutants": first.map(|report| report.tested.len()),
            "image": first.map(|report| &report.config.image),
            "clean": self.is_clean(),
            "leaked": self.leaked(),
            "different_verdicts": self.differences(),
            "cells": rows.collect::<Vec<_>>(),
        })
    }

    /// The tables, as Markdown.
    pub fn markdown(&self) -> String {
        let cells = self.cells();
        let mut text = String::new();
        let mut line = |what: &str| writeln!(text, "{what}").expect("a String takes it");
        let Some((reference, first)) = self.reference() else {
            return "No run came to an end.\n".to_owned();
        };
        line(&format!("# {}: engines compared", first.project));
        line("");
        line(&format!(
            "{} mutants on Virtax build {}.{}{}",
            first.tested.len(),
            self.virtax,
            if self.note.is_empty() { "" } else { " " },
            self.note
        ));
        line("");
        line("## Wall clock");
        line("");
        line("All mutants, from the first one started to the last one removed. The VM that");
        line("they come from is prepared before. Median of the runs, with the least and the most.");
        line("There is no comparison with runs that failed, that left a mutant untried, or whose");
        line("verdicts are not those of the reference below.");
        line("");
        line(
            "| Engine | -j | Runs | Wall clock | Least to most | Over `pg-template` | Over `legacy` |",
        );
        line("|---|--:|--:|--:|--:|--:|--:|");
        let times = |times: Option<f64>| times.map_or("–".to_owned(), |one| format!("{one:.2}x"));
        for cell in &cells {
            let Some(wall) = cell.wall() else {
                line(&format!(
                    "| `{}` | {} | 0 of {} | failed | | | |",
                    cell.engine.name(),
                    cell.concurrency,
                    cell.failed
                ));
                continue;
            };
            line(&format!(
                "| `{}` | {} | {} | {} | {} to {} | {} | {} |",
                cell.engine.name(),
                cell.concurrency,
                match cell.failed {
                    0 => cell.reports.len().to_string(),
                    failed => format!("{} of {}", cell.reports.len(), cell.reports.len() + failed),
                },
                human(wall.median),
                human(wall.least),
                human(wall.most),
                times(Self::speedup(&cells, cell, Engine::PgTemplate)),
                times(Self::speedup(&cells, cell, Engine::Legacy)),
            ));
        }
        line("");
        line("## Latency");
        line("");
        line("Each is p50 / p95 / max over all mutants of all runs. *Fork* is from asking for a");
        line("fork until Virtax says it runs, and for `pg-template` how long");
        line("`CREATE DATABASE ... TEMPLATE` took. *Mutant on* is from the same moment until the");
        line("fork's tests go on as the mutant. *First query* is from asking for a fork, or a");
        line("copy, until `SELECT 1` came back from the database in it, in forks made for that");
        line(
            "alone after the mutants. *Capture* is from asking for a point until it is there; the",
        );
        line("tests stand still that long, and before it as long as no fork is free.");
        line("");
        line(
            "| Engine | -j | Fork or copy | Mutant on | First query | Capture | One mutant, all steps |",
        );
        line("|---|--:|--:|--:|--:|--:|--:|");
        let shown = |latency: Option<Latency>| {
            latency.map_or("–".to_owned(), |one| {
                let Latency { p50, p95, max, .. } = one;
                format!("{} / {} / {}", human(p50), human(p95), human(max))
            })
        };
        for cell in &cells {
            line(&format!(
                "| `{}` | {} | {} | {} | {} | {} | {} |",
                cell.engine.name(),
                cell.concurrency,
                shown(cell.forks()),
                shown(cell.activations()),
                shown(cell.first_queries()),
                shown(cell.captures()),
                shown(cell.mutants()),
            ));
        }
        line("");
        line("## Preparation");
        line("");
        line("Once in every run and not part of the wall clock above: boot, setup, build and the");
        line("first point. `pg-template` builds once for each worker, in one VM for all of them.");
        line("The other two have a VM of this size for each mutant.");
        line("");
        line("| Engine | -j | VM | Median | Least to most |");
        line("|---|--:|--:|--:|--:|");
        for cell in &cells {
            let (Some(prepared), Some(one)) = (cell.prepared(), cell.reports.first()) else {
                continue;
            };
            line(&format!(
                "| `{}` | {} | {}, {} | {} | {} to {} |",
                cell.engine.name(),
                cell.concurrency,
                counted(one.config.cpus as usize, "processor"),
                one.config.memory,
                human(prepared.median),
                human(prepared.least),
                human(prepared.most),
            ));
        }
        line("");
        line("## Verdicts");
        line("");
        let counts = Outcome::ALL.into_iter().filter_map(|outcome| {
            let count = first.count(&outcome);
            (count > 0).then(|| format!("{count} {}", outcome.label()))
        });
        let counts = counts.collect::<Vec<_>>().join(", ");
        let differences = self.differences();
        let failures = self.trials.iter().any(|trial| trial.report.is_err());
        if first.errors() > 0 {
            line("No run tried every mutant: an `error` below is no verdict.");
            line("");
        }
        if differences.is_empty() {
            line(&format!(
                "Every run{} came to the same for each mutant: {counts}.",
                if failures { " that ended" } else { "" }
            ));
        } else {
            line(&format!(
                "The reference is run {} of `{}` at -j {}: {counts}. Different from it:",
                reference.number,
                reference.engine.name(),
                reference.concurrency
            ));
            line("");
            for difference in differences {
                line(&format!("- {difference}"));
            }
        }
        line("");
        line(&format!(
            "Left on the cluster by all runs: {}.",
            self.leaked()
                .map_or("not certain for each".to_owned(), |left| left.to_string())
        ));
        let failed = self.trials.iter().filter_map(|trial| {
            let why = trial.report.as_ref().err()?;
            let why = why.lines().next().unwrap_or_default();
            let (engine, number) = (trial.engine.name(), trial.number);
            Some(format!(
                "- {engine} -j {}, run {number}: {why}",
                trial.concurrency
            ))
        });
        let failed: Vec<String> = failed.collect();
        if !failed.is_empty() {
            line("");
            line("Runs that failed:");
            line("");
            for one in failed {
                line(&one);
            }
        }
        text
    }
}

fn order(engine: Engine) -> u8 {
    match engine {
        Engine::PgTemplate => 0,
        Engine::Legacy => 1,
        Engine::MidTest => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mutate;
    use crate::report::tests::sample;

    fn trial(engine: Engine, number: usize, wall: u64) -> Trial {
        let mut report = sample();
        report.tested.pop().expect("the one that was not tried");
        report.config.engine = engine;
        report.wall = Duration::from_secs(wall);
        Trial {
            engine,
            concurrency: 2,
            number,
            report: Ok(report),
            left: Some(0),
        }
    }

    fn summary(trials: &[Trial]) -> Summary<'_> {
        Summary {
            trials,
            note: "On a desk.",
            virtax: "0.1.25",
        }
    }

    #[test]
    fn a_speedup_is_one_median_over_another_at_the_same_concurrency() {
        let mut trials = vec![
            trial(Engine::Legacy, 1, 30),
            trial(Engine::MidTest, 1, 10),
            trial(Engine::MidTest, 2, 8),
            trial(Engine::Legacy, 2, 50),
            trial(Engine::Legacy, 3, 40),
            trial(Engine::MidTest, 3, 90),
        ];
        let json = summary(&trials).json();
        let cells = json["cells"].as_array().expect("it has cells");
        let engines: Vec<&str> = cells.iter().filter_map(|c| c["engine"].as_str()).collect();
        assert_eq!(engines, ["legacy", "midtest"]);
        assert_eq!(cells[1]["wall"]["median_ms"], 10_000.0);
        assert_eq!(cells[1]["speedup_over_legacy"], 4.0);
        assert_eq!(cells[1]["speedup_over_pg_template"], Value::Null);
        // Three runs with four forks.
        assert_eq!(cells[1]["fork_latency"]["count"], 12);
        assert_eq!(json["clean"], true);

        trials[5].concurrency = 8;
        let json = summary(&trials).json();
        assert_eq!(json["cells"][2]["speedup_over_legacy"], Value::Null);
    }

    #[test]
    fn another_verdict_a_leak_or_a_failed_run_is_said_and_is_not_clean() {
        let trials = [trial(Engine::Legacy, 1, 30), trial(Engine::MidTest, 1, 10)];
        let shown = summary(&trials).markdown();
        assert!(shown.contains("| `midtest` | 2 | 1 | 10.0 s | 10.0 s to 10.0 s | – | 3.00x |"));
        assert!(shown.contains("Every run came to the same for each mutant"));
        assert!(shown.contains("| `midtest` | 2 | 2 processors, 2G | 11.6 s |"));

        let mut differs = trials.clone();
        if let Ok(report) = &mut differs[1].report {
            report.tested[0].outcome = Outcome::Survived;
        }
        assert!(!summary(&differs).is_clean());
        let shown = summary(&differs).markdown();
        assert!(shown.contains("is survived and not killed"), "{shown}");

        let json = summary(&differs).json();
        assert_eq!(json["cells"][1]["speedup_over_legacy"], Value::Null);

        let mut edited = trials.clone();
        if let Ok(report) = &mut edited[1].report {
            let source = "// All.\nfn f(a: i64, b: i64) -> i64 {\n    a + b\n}\n";
            let mutant = mutate::find("src/lib.rs", source)
                .expect("it is parsed")
                .remove(0);
            let label = report.tested[0].mutant.to_string();
            report.tested[0].mutant = mutant;
            assert_eq!(
                report.tested[0].mutant.to_string(),
                label,
                "it looks the same"
            );
        }
        assert!(!summary(&edited).is_clean());

        let mut fewer = trials.clone();
        if let Ok(report) = &mut fewer[1].report {
            report.tested.pop();
        }
        assert!(!summary(&fewer).is_clean());
        let shown = summary(&fewer).markdown();
        assert!(
            shown.contains("- midtest -j 2, run 1: other mutants"),
            "{shown}"
        );

        let mut leaks = trials.clone();
        if let Ok(report) = &mut leaks[0].report {
            report.leaked = Some(2);
        }
        assert!(!summary(&leaks).is_clean());

        let mut fails = trials;
        fails[1].report = Err("no worker has room\nand more".to_owned());
        fails[1].left = Some(3);
        assert!(!summary(&fails).is_clean());
        let shown = summary(&fails).markdown();
        assert!(
            shown.contains("Every run that ended came to the same"),
            "{shown}"
        );
        assert!(
            shown.contains("Left on the cluster by all runs: 3."),
            "{shown}"
        );
        assert!(
            shown.contains("- midtest -j 2, run 1: no worker has room\n"),
            "{shown}"
        );
        assert!(
            shown.contains("| `midtest` | 2 | 0 of 1 | failed |"),
            "{shown}"
        );
    }

    #[test]
    fn runs_that_left_a_mutant_untried_are_not_clean_and_not_compared() {
        let mut trials = [trial(Engine::Legacy, 1, 30), trial(Engine::MidTest, 1, 10)];
        for trial in &mut trials {
            let report = trial.report.as_mut().expect("it has one");
            report.tested = sample().tested;
        }
        let summary = summary(&trials);
        assert_eq!(
            summary.differences(),
            [""; 0],
            "both failed at the same one"
        );
        assert!(!summary.is_clean());
        let json = summary.json();
        assert_eq!(json["cells"][1]["speedup_over_legacy"], Value::Null);
        assert_eq!(json["cells"][1]["untried_mutants"], 1);
        let shown = summary.markdown();
        assert!(shown.contains("No run tried every mutant"), "{shown}");
    }
}
