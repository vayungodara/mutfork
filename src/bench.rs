//! The same mutants with every engine and at every concurrency, again and again,
//! and what came of it as JSON and as tables.

use std::fmt::Write;
use std::path::Path;
use std::time::Duration;

use anyhow::{Result, ensure};
use serde_json::{Value, json};

use crate::report::{Latency, Outcome, Report, Timing, human, latency_json, millis};
use crate::runner::{self, Config, Engine};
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
    let mut trials = Vec::new();
    let all = plan.trials * plan.concurrency.len() * plan.engines.len();
    for round in 0..plan.trials {
        for &concurrency in &plan.concurrency {
            for turn in 0..plan.engines.len() {
                let engine = plan.engines[(turn + round) % plan.engines.len()];
                let number = trials.len() + 1;
                eprintln!("\n[{number}/{all}] {} -j {concurrency}", engine.name());
                let config = Config {
                    run: format!("{}t{number}", config.run),
                    engine,
                    concurrency,
                    ..config.clone()
                };
                let report = runner::run(vx, root, &config);
                ensure!(!vx.interrupted(), "interrupted after {} runs", number - 1);
                if let Err(error) = &report {
                    eprintln!("this run failed: {error:#}");
                }
                let trial = Trial {
                    engine,
                    concurrency,
                    number: round + 1,
                    report: report.map_err(|error| format!("{error:#}")),
                };
                each(&trial)?;
                trials.push(trial);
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

impl Summary<'_> {
    fn cells(&self) -> Vec<Cell<'_>> {
        let mut cells: Vec<Cell> = Vec::new();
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
                    });
                    cells.len() - 1
                }
            };
            match &trial.report {
                Ok(report) => cells[index].reports.push(report),
                Err(_) => cells[index].failed += 1,
            }
        }
        cells.sort_by_key(|cell| (cell.concurrency, order(cell.engine)));
        cells
    }

    fn reports(&self) -> impl Iterator<Item = (&Trial, &Report)> {
        let trials = self.trials.iter();
        trials.filter_map(|trial| Some((trial, trial.report.as_ref().ok()?)))
    }

    /// The run whose verdicts all others have to come to: the first one of the
    /// engine that forks for whole runs.
    fn reference(&self) -> Option<&Report> {
        let mut reports = self.reports();
        let legacy = reports.find(|(trial, _)| trial.engine == Engine::Legacy);
        legacy.or_else(|| self.reports().next()).map(|(_, one)| one)
    }

    /// Every verdict that is not that of the reference, in words.
    pub fn differences(&self) -> Vec<String> {
        let Some(reference) = self.reference() else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for (trial, report) in self.reports() {
            for (one, meant) in report.tested.iter().zip(&reference.tested) {
                if one.outcome != meant.outcome {
                    found.push(format!(
                        "{} -j {}, run {}: {} is {} and not {}",
                        trial.engine.name(),
                        trial.concurrency,
                        trial.number,
                        one.mutant,
                        one.outcome.label(),
                        meant.outcome.label(),
                    ));
                }
            }
        }
        found
    }

    /// What all runs left on the cluster, or `None` when it did not always say.
    pub fn leaked(&self) -> Option<usize> {
        self.reports().map(|(_, report)| report.leaked).sum()
    }

    /// Whether every run ended, came to the same verdicts and left nothing behind.
    pub fn is_clean(&self) -> bool {
        let failed = self.trials.iter().any(|trial| trial.report.is_err());
        !failed && self.differences().is_empty() && self.leaked() == Some(0)
    }

    /// How many times shorter this cell's median wall clock is than that of
    /// another engine at the same concurrency.
    fn speedup(cells: &[Cell], of: &Cell, over: Engine) -> Option<f64> {
        let other = cells
            .iter()
            .find(|cell| (cell.engine, cell.concurrency) == (over, of.concurrency))?;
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
                "wall": cell.wall().map(|wall| wall.json()),
                "walls_ms": cell.reports.iter().map(|one| millis(one.wall)).collect::<Vec<_>>(),
                "prepare": cell.prepared().map(|prepared| prepared.json()),
                "speedup_over_legacy": rounded(Self::speedup(&cells, cell, Engine::Legacy)),
                "speedup_over_pg_template":
                    rounded(Self::speedup(&cells, cell, Engine::PgTemplate)),
                "fork_latency": latency(cell.forks()),
                "capture_latency": latency(cell.captures()),
                "activation_latency": latency(cell.activations()),
                "first_query_latency": latency(cell.first_queries()),
                "mutant_time": latency(cell.mutants()),
            })
        });
        let first = self.reference();
        json!({
            "schema": 1,
            "mutfork": env!("CARGO_PKG_VERSION"),
            "virtax": self.virtax,
            "note": self.note,
            "project": first.map(|report| &report.project),
            "mutants": first.map(|report| report.tested.len()),
            "vm": first.map(|report| json!({
                "image": report.config.image,
                "cpus": report.config.cpus,
                "memory": report.config.memory,
            })),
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
        let Some(first) = self.reference() else {
            return "No run came to an end.\n".to_owned();
        };
        line(&format!("# {}: engines compared", first.project));
        line("");
        line(&format!(
            "{} mutants on Virtax build {}, each VM with {} processors and {} of memory.{}{}",
            first.tested.len(),
            self.virtax,
            first.config.cpus,
            first.config.memory,
            if self.note.is_empty() { "" } else { " " },
            self.note
        ));
        line("");
        line("## Wall clock");
        line("");
        line("All mutants, from the first one started to the last one removed. The VM that");
        line("they come from is prepared before. Median of the runs, with the least and the most.");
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
        line("alone after the mutants. *Capture* is how long the tests stood still for a point.");
        line("");
        line("| Engine | -j | Fork | Mutant on | First query | Capture | One mutant, all steps |");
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
        line("first point. `pg-template` builds once for each worker.");
        line("");
        line("| Engine | -j | Median | Least to most |");
        line("|---|--:|--:|--:|");
        for cell in &cells {
            let Some(prepared) = cell.prepared() else {
                continue;
            };
            line(&format!(
                "| `{}` | {} | {} | {} to {} |",
                cell.engine.name(),
                cell.concurrency,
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
        if differences.is_empty() {
            line(&format!(
                "Every run came to the same verdict for each mutant: {counts}."
            ));
        } else {
            line(&format!(
                "The reference is the first `legacy` run: {counts}. Different from it:"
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
                .map_or("unknown".to_owned(), |left| left.to_string())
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
    use crate::report::tests::sample;

    fn trial(engine: Engine, number: usize, wall: u64) -> Trial {
        let mut report = sample();
        report.config.engine = engine;
        report.wall = Duration::from_secs(wall);
        Trial {
            engine,
            concurrency: 2,
            number,
            report: Ok(report),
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
        // The sample has a fork for 4 of its 5 mutants.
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
        assert!(shown.contains("Every run came to the same verdict"));

        let mut differs = trials.clone();
        if let Ok(report) = &mut differs[1].report {
            report.tested[0].outcome = Outcome::Survived;
        }
        assert!(!summary(&differs).is_clean());
        let shown = summary(&differs).markdown();
        assert!(shown.contains("is survived and not killed"), "{shown}");

        let mut leaks = trials.clone();
        if let Ok(report) = &mut leaks[0].report {
            report.leaked = Some(2);
        }
        assert!(!summary(&leaks).is_clean());

        let mut fails = trials;
        fails[1].report = Err("no worker has room\nand more".to_owned());
        assert!(!summary(&fails).is_clean());
        let shown = summary(&fails).markdown();
        assert!(
            shown.contains("- midtest -j 2, run 1: no worker has room\n"),
            "{shown}"
        );
        assert!(
            shown.contains("| `midtest` | 2 | 0 of 1 | failed |"),
            "{shown}"
        );
    }
}
