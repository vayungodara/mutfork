//! The `mutfork` command line.

use std::fs;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::panic::resume_unwind;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use clap::{Args, Parser, Subcommand};
use mutfork::bench::{self, Plan, Summary};
use mutfork::project::Project;
use mutfork::runner::{Engine, STACK};
use mutfork::sdk::SdkVirtax;
use mutfork::settings::Settings;
use mutfork::{html, runner};

/// Mutation testing on live VM forks.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Sub,
}

#[derive(Subcommand)]
enum Sub {
    /// Test every mutant of a Rust project in a fork of one running VM
    Run(Box<Run>),
    /// Compare the engines: whole runs with each, again and again
    // The last one of an option wins, so that a script can add to those it is given.
    #[command(args_override_self = true)]
    Bench(Box<Bench>),
    /// List the mutants of a Rust project, without a cluster
    Mutants {
        /// The project's directory
        project: PathBuf,
        /// Only those of this file or directory, and may be given again [default: as in
        /// the project's mutfork.toml]
        #[arg(long, value_name = "PATH")]
        mutate: Option<Vec<String>>,
    },
    /// Remove what an interrupted run left on the cluster
    Clean(Clean),
}

#[derive(Args)]
struct Run {
    /// The project's directory; the settings below may be in its mutfork.toml too
    project: PathBuf,
    /// Write the whole report to this file, as JSON
    #[arg(long, value_name = "PATH")]
    json: Option<PathBuf>,
    /// Write the whole report to this file, as one HTML page
    #[arg(long, value_name = "PATH")]
    html: Option<PathBuf>,
    /// The JSON report of a run to state the speedup over, usually at -j 1
    #[arg(long, value_name = "PATH")]
    baseline: Option<PathBuf>,
    #[command(flatten)]
    settings: Settings,
    #[command(flatten)]
    cluster: Cluster,
}

#[derive(Args)]
struct Bench {
    /// The project's directory
    project: PathBuf,
    /// The engines to compare; those the project can use unless given
    #[arg(long, value_enum, value_delimiter = ',', overrides_with = "engines")]
    engines: Vec<Engine>,
    /// Every one of these at -j
    #[arg(id = "at", overrides_with = "at", long = "at", value_name = "N,...", value_delimiter = ',', default_values_t = [1, 2, 4, 8])]
    concurrency: Vec<usize>,
    /// Runs of each engine at each concurrency
    #[arg(long, default_value_t = 5)]
    trials: usize,
    /// Forks made after each run to time the first answer of the --database
    #[arg(long, default_value_t = 10)]
    probes: usize,
    /// The directory for bench.json, bench.md and the reports of every run
    #[arg(long, value_name = "PATH")]
    out: PathBuf,
    /// Where this runs and on what, for the reader of the tables
    #[arg(long, default_value = "")]
    note: String,
    #[command(flatten)]
    settings: Settings,
    #[command(flatten)]
    cluster: Cluster,
}

#[derive(Args)]
struct Clean {
    /// Only what this run made; its id is in the first line it printed
    #[arg(long, required_unless_present = "all")]
    run: Option<String>,
    /// What every run made, those still going included
    #[arg(long, conflicts_with = "run")]
    all: bool,
    #[command(flatten)]
    cluster: Cluster,
}

#[derive(Args)]
struct Cluster {
    /// The cluster's API; VIRTAX_API unless given
    #[arg(long)]
    api: Option<String>,
    /// A file that holds the API key; VIRTAX_API_KEY unless given
    #[arg(long)]
    api_key_file: Option<PathBuf>,
}

impl Cluster {
    /// Connects to it, to send it this project if any.
    fn connect(self, project: Option<&Path>) -> Result<SdkVirtax> {
        let key = match self.api_key_file {
            Some(path) => {
                if let Some(project) = project
                    && path.canonicalize()?.starts_with(project.canonicalize()?)
                {
                    bail!(
                        "{} is in the project, and would be sent to every VM: keep it elsewhere",
                        path.display()
                    );
                }
                let key = fs::read_to_string(&path)
                    .with_context(|| format!("cannot read {}", path.display()))?;
                Some(key.trim().to_owned())
            }
            None => None,
        };
        let vx = SdkVirtax::connect(self.api.as_deref(), key.as_deref())?;
        vx.stop_on_signals()?;
        Ok(vx)
    }
}

fn main() -> Result<ExitCode> {
    let all = thread::Builder::new().stack_size(STACK).spawn(command)?;
    all.join().unwrap_or_else(|panic| resume_unwind(panic))
}

fn command() -> Result<ExitCode> {
    match Cli::parse().command {
        Sub::Run(run) => {
            // Now, and not after minutes of work that would be lost.
            for path in [&run.json, &run.html].into_iter().flatten() {
                make_directory(path)?;
            }
            let baseline = run.baseline.as_deref().map(wall_of).transpose()?;
            let settings = run.settings.or(Settings::load(&run.project)?);
            let config = settings.config(run_id());
            let mut report = runner::run(
                &run.cluster.connect(Some(&run.project))?,
                &run.project,
                &config,
            )?;
            report.baseline = baseline;
            println!("\n{report}");
            if let Some(path) = &run.json {
                write(path, &format!("{:#}\n", report.json()))?;
            }
            if let Some(path) = &run.html {
                write(path, &html::page(&report))?;
            }
            if !report.is_clean() {
                return Ok(ExitCode::FAILURE);
            }
        }
        Sub::Bench(bench) => return compare(*bench),
        Sub::Mutants {
            project: root,
            mutate,
        } => {
            let only = mutate.or(Settings::load(&root)?.mutate).unwrap_or_default();
            let mutants = Project::read(&root, &only)?.mutants;
            for mutant in &mutants {
                println!("{mutant}");
            }
            println!("{} mutants", mutants.len());
        }
        Sub::Clean(clean) => {
            // `--run` is there whenever `--all` is not: clap sees to it.
            let removed = runner::clean(&clean.cluster.connect(None)?, clean.run.as_deref())?;
            for one in &removed {
                println!("removed {} {}", one.kind.name(), one.name);
            }
            println!("{} things removed", removed.len());
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn compare(bench: Bench) -> Result<ExitCode> {
    if bench.settings.engine.is_some() || bench.settings.concurrency.is_some() {
        bail!("bench runs many engines and concurrencies: use --engines and --at");
    }
    if bench.concurrency.contains(&0) || bench.trials == 0 {
        bail!("there is nothing to run with a 0 in --at or --trials");
    }
    let settings = bench.settings.or(Settings::load(&bench.project)?);
    let mut config = settings.config(run_id());
    config.probes = bench.probes;
    let engines = match (&*bench.engines, &config.database) {
        ([], Some(_)) => vec![Engine::PgTemplate, Engine::Legacy, Engine::MidTest],
        ([], None) => vec![Engine::Legacy, Engine::MidTest],
        (engines, _) => engines.to_vec(),
    };
    let plan = Plan {
        engines,
        concurrency: bench.concurrency,
        trials: bench.trials,
    };
    let runs = bench.out.join("runs");
    fs::create_dir_all(&runs).with_context(|| format!("cannot make {}", runs.display()))?;
    let vx = bench.cluster.connect(Some(&bench.project))?;
    let virtax = vx.version()?;
    let trials = bench::run(&vx, &bench.project, &config, &plan, |trial| {
        let Ok(report) = &trial.report else {
            return Ok(());
        };
        let (engine, at, number) = (trial.engine.name(), trial.concurrency, trial.number);
        let path = runs.join(format!("{engine}-j{at}-{number}.json"));
        write(&path, &format!("{:#}\n", report.json()))?;
        write(&path.with_extension("html"), &html::page(report))
    })?;
    let summary = Summary {
        trials: &trials,
        note: &bench.note,
        virtax: &virtax,
    };
    println!("\n{}", summary.markdown());
    write(
        &bench.out.join("bench.json"),
        &format!("{:#}\n", summary.json()),
    )?;
    write(&bench.out.join("bench.md"), &summary.markdown())?;
    Ok(match summary.is_clean() {
        true => ExitCode::SUCCESS,
        false => ExitCode::FAILURE,
    })
}

/// A name for this run that no other run has, on this computer or another: whatever
/// has it on the cluster is removed at the end.
fn run_id() -> String {
    // The standard library's only random numbers: 64 bits from the system.
    format!("{:016x}", RandomState::new().build_hasher().finish())
}

/// The wall clock of an earlier run, from its JSON report.
fn wall_of(path: &Path) -> Result<Duration> {
    let text = fs::read(path).with_context(|| format!("cannot read {}", path.display()))?;
    let report: serde_json::Value =
        serde_json::from_slice(&text).with_context(|| format!("{} is no JSON", path.display()))?;
    let wall = report["timing"]["wall_ms"].as_f64();
    let wall = wall.with_context(|| format!("{} is no report of mutfork", path.display()))?;
    Ok(Duration::from_secs_f64(wall / 1000.0))
}

fn make_directory(file: &Path) -> Result<()> {
    let directory = file.parent().unwrap_or(Path::new(""));
    fs::create_dir_all(directory).with_context(|| format!("cannot make {}", directory.display()))
}

fn write(path: &Path, text: &str) -> Result<()> {
    fs::write(path, text).with_context(|| format!("cannot write {}", path.display()))?;
    println!("wrote {}", path.display());
    Ok(())
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    /// What clap checks for itself in debug builds alone.
    #[test]
    fn no_two_options_are_the_same() {
        Cli::command().debug_assert();
    }

    #[test]
    fn the_last_of_an_option_of_bench_wins() {
        let given = "mutfork bench . --out x --at 1,2 --timeout 5 --at 4 --timeout 6";
        let Sub::Bench(bench) = Cli::parse_from(given.split(' ')).command else {
            panic!("it is bench");
        };
        assert_eq!(bench.concurrency, [4]);
        assert_eq!(bench.settings.timeout.map(u64::from), Some(6));
        assert_eq!(bench.settings.concurrency, None);
    }
}
