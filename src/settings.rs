//! How a project is run: from the command line, its `mutfork.toml` or the defaults.

use std::fs;
use std::io::ErrorKind;
use std::num::{NonZeroU64, NonZeroUsize};
use std::path::Path;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::Args;
use serde::Deserialize;

use crate::runner::{Config, Engine};

/// The file in a project's directory that has its settings.
pub const FILE: &str = "mutfork.toml";

/// The settings of a run, each of which may be left out.
#[derive(Args, Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    /// The OCI image the VM boots from; it needs cargo, sh and tar [default: docker.io/library/rust:1-slim]
    #[arg(long)]
    pub image: Option<String>,
    /// Processors of each VM [default: 2]
    #[arg(long)]
    pub cpus: Option<u32>,
    /// Memory of each VM [default: 2G]
    #[arg(long)]
    pub memory: Option<String>,
    /// Shell command run once in the source VM, before the build. What it leaves
    /// running, such as a database, runs in every fork [default: cargo fetch]
    #[arg(long)]
    pub setup: Option<String>,
    /// Shell command that builds the tests; a mutant it fails for is unviable [default: cargo test --offline --no-run]
    #[arg(long)]
    pub build: Option<String>,
    /// Shell command that runs the tests; a mutant it fails for is killed [default: cargo test --offline]
    #[arg(long)]
    pub test: Option<String>,
    /// Seconds the tests may take [default: 5 times the unmutated run, at least 10]
    #[arg(long)]
    pub timeout: Option<NonZeroU64>,
    /// How many forks run at the same time [default: 4]
    #[arg(short = 'j', long, visible_alias = "jobs", value_name = "N")]
    pub concurrency: Option<NonZeroUsize>,
    /// How the mutants are tried [default: legacy]
    #[arg(long, value_enum)]
    pub engine: Option<Engine>,
    /// The PostgreSQL database the tests use, and the variable that tells them of
    /// it, as VARIABLE=user@host:port/name; for --engine pg-template and `bench`
    #[arg(long)]
    pub database: Option<String>,
    /// A file or directory of the project to mutate, and may be given again. All of the
    /// project is still sent to the VM, and `--build` and `--test` have to be about this
    /// part of it: what they leave out survives [default: every `src` directory]
    #[arg(long, value_name = "PATH")]
    pub mutate: Option<Vec<String>>,
}

impl Settings {
    /// Reads the project's `mutfork.toml`, and gives no settings without one.
    ///
    /// # Errors
    ///
    /// Fails when the file cannot be read, is not TOML or has a setting that
    /// does not exist.
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join(FILE);
        let text = match fs::read_to_string(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            text => text.with_context(|| format!("cannot read {}", path.display()))?,
        };
        toml::from_str(&text).with_context(|| format!("cannot use {}", path.display()))
    }

    /// These settings, with those left out taken from `other`.
    pub fn or(self, other: Self) -> Self {
        Self {
            image: self.image.or(other.image),
            cpus: self.cpus.or(other.cpus),
            memory: self.memory.or(other.memory),
            setup: self.setup.or(other.setup),
            build: self.build.or(other.build),
            test: self.test.or(other.test),
            timeout: self.timeout.or(other.timeout),
            concurrency: self.concurrency.or(other.concurrency),
            engine: self.engine.or(other.engine),
            database: self.database.or(other.database),
            mutate: self.mutate.or(other.mutate),
        }
    }

    /// The configuration of the run `run`, with the default for what is left out.
    pub fn config(self, run: String) -> Config {
        let text = |set: Option<String>, default: &str| set.unwrap_or_else(|| default.to_owned());
        Config {
            run,
            image: text(self.image, "docker.io/library/rust:1-slim"),
            cpus: self.cpus.unwrap_or(2),
            memory: text(self.memory, "2G"),
            setup: text(self.setup, "cargo fetch"),
            build: text(self.build, "cargo test --offline --no-run"),
            test: text(self.test, "cargo test --offline"),
            timeout: self
                .timeout
                .map(|seconds| Duration::from_secs(seconds.get())),
            concurrency: self.concurrency.map_or(4, NonZeroUsize::get),
            engine: self.engine.unwrap_or_default(),
            database: self.database,
            probes: 0,
            mutate: self.mutate.unwrap_or_default(),
        }
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_wins_over_the_file_and_the_file_over_the_defaults() {
        let file: Settings = toml::from_str("setup = 'sh setup.sh'\nconcurrency = 2").unwrap();
        let line = Settings {
            concurrency: NonZeroUsize::new(8),
            ..Settings::default()
        };
        let config = line.or(file).config("r1".to_owned());
        assert_eq!(config.concurrency, 8);
        assert_eq!(config.setup, "sh setup.sh");
        assert_eq!(config.test, "cargo test --offline");
        assert_eq!(config.engine, Engine::Legacy);
        let file: Settings = toml::from_str("engine = 'midtest'").unwrap();
        assert_eq!(file.config("r1".to_owned()).engine, Engine::MidTest);
    }

    #[test]
    fn a_misspelt_or_senseless_setting_is_refused() {
        for text in ["set-up = 'x'", "concurrency = 0", "timeout = 0"] {
            assert!(toml::from_str::<Settings>(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_project_needs_no_file() {
        let root = Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/examples/pricing"));
        assert!(Settings::load(root).unwrap().setup.is_none());
    }
}
