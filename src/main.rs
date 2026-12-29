//! The `mutfork` command line.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{self, ExitCode};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};
use mutfork::sdk::SdkVirtax;
use mutfork::settings::Settings;
use mutfork::{html, project, runner};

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
    /// List the mutants of a Rust project, without a cluster
    Mutants {
        /// The project's directory
        project: PathBuf,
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
    fn connect(self) -> Result<SdkVirtax> {
        let key = match self.api_key_file {
            Some(path) => {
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
    match Cli::parse().command {
        Sub::Run(run) => {
            // Now, and not after minutes of work that would be lost.
            for path in [&run.json, &run.html].into_iter().flatten() {
                make_directory(path)?;
            }
            let baseline = run.baseline.as_deref().map(wall_of).transpose()?;
            let settings = run.settings.or(Settings::load(&run.project)?);
            let config = settings.config(run_id()?);
            let mut report = runner::run(&run.cluster.connect()?, &run.project, &config)?;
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
        Sub::Mutants { project: root } => {
            let mutants = project::mutants(&root, &project::files(&root)?)?;
            for mutant in &mutants {
                println!("{mutant}");
            }
            println!("{} mutants", mutants.len());
        }
        Sub::Clean(clean) => {
            // `--run` is there whenever `--all` is not: clap sees to it.
            let removed = runner::clean(&clean.cluster.connect()?, clean.run.as_deref())?;
            for one in &removed {
                println!("removed {} {}", one.kind.name(), one.name);
            }
            println!("{} things removed", removed.len());
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// A name for this run that no other run on this computer has.
fn run_id() -> Result<String> {
    let now = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
    Ok(format!("{:x}x{:x}", now.as_secs(), process::id()))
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
