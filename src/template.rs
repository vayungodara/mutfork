//! What there is without VM forks, to compare them with: one VM, and a copy of
//! the PostgreSQL database for each mutant, made by `CREATE DATABASE ... TEMPLATE`.
//!
//! The VM has the memory of all the forks that would run at the same time, and
//! their processors as far as the host has that many. Every worker keeps a build of
//! its own from one mutant to the next. Whatever else the tests change in the VM,
//! later mutants find changed.

use std::str::FromStr;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Error, Result, anyhow, bail, ensure};

use crate::mutate::Mutant;
use crate::report::{How, Outcome, Prepared, Report, Tested, Timing};
use crate::runner::{self, BUILD_LIMIT, Config, Judged, Source, WORKDIR, caught, tail};
use crate::virtax::{Exec, ExecOutput, Exit, Virtax};

/// How long one statement about a whole database may take.
const COPY_LIMIT: Duration = Duration::from_secs(120);
/// What a command gets on top, so that it is `timeout` that ends it.
const TIMEOUT_GRACE: Duration = Duration::from_secs(10);
/// How long the name of a database can be: PostgreSQL cuts off what is longer, and
/// it would be another database's.
const NAME_LIMIT: usize = 63;
/// What a shell says of a command that `timeout -s KILL` ended: GNU's dies with it, and
/// that of uutils, which Ubuntu 26.04 has, says that the time was up.
const KILLED: [i32; 2] = [137, 124];

/// The database that the tests use, as in `ORDERS_DATABASE=shop@127.0.0.1:5432/orders`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Database {
    /// The variable that tells the tests of it, as `host:port/name`.
    variable: String,
    user: String,
    host: String,
    port: u16,
    name: String,
}

impl FromStr for Database {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self> {
        let parts = || {
            let (variable, rest) = text.split_once('=')?;
            let (user, rest) = rest.split_once('@')?;
            let (server, name) = rest.split_once('/')?;
            // Only a server in the VM: copies are made and dropped on it, and all that
            // could be left there has to go with the VM.
            let (host, port) = server.split_once(':')?;
            let here = matches!(host, "127.0.0.1" | "localhost");
            // They become part of shell commands and of SQL.
            let plain = |text: &str| {
                let allowed = |c: char| c.is_ascii_alphanumeric() || "_.".contains(c);
                (!text.is_empty() && text.chars().all(allowed)).then(|| text.to_owned())
            };
            Some(Self {
                variable: plain(variable)?,
                user: plain(user)?,
                host: here.then(|| host.to_owned())?,
                port: port.parse().ok()?,
                name: plain(name)?,
            })
        };
        parts().with_context(|| {
            format!("`{text}` is not VARIABLE=user@127.0.0.1:port/database, of a server in the VM")
        })
    }
}

impl Database {
    fn psql(&self, database: &str, sql: &str) -> String {
        let Self {
            user, host, port, ..
        } = self;
        // What the machine's environment says of a server goes before `-h`.
        // Debian's own `psql` is a Perl script that looks for the real one. To start
        // Perl in a new fork would take longer than the query.
        format!(
            "(unset PGHOSTADDR PGSERVICE PGSERVICEFILE; for bin in /usr/lib/postgresql/*/bin; do PATH=$bin:$PATH; done; \
             exec psql -X -q -A -t -v ON_ERROR_STOP=1 -h {host} -p {port} -U {user} \
             -d {database} -c '{sql}')"
        )
    }

    /// The shortest question there is, to know that it answers.
    pub fn ask(&self) -> String {
        self.psql(&self.name, "SELECT 1")
    }

    /// The name of this run's copy for one mutant, which no other database has.
    fn copy(&self, run: &str, role: &str) -> Result<String> {
        let copy = format!("{}_{run}_{role}", self.name);
        ensure!(
            copy.len() <= NAME_LIMIT,
            "`{copy}` is too long for the name of a database"
        );
        Ok(copy)
    }

    fn copying(&self, copy: &str) -> String {
        let name = &self.name;
        let sql = format!("CREATE DATABASE \"{copy}\" TEMPLATE \"{name}\"");
        self.psql("postgres", &sql)
    }

    /// Drops a copy, whoever is still in it. With FORCE, PostgreSQL ends every session
    /// or, when autovacuum has one and the user is no superuser, none. Without, it ends
    /// autovacuum's, and waits 5 s for the others.
    fn dropping(&self, copy: &str) -> String {
        let drop = |how| self.psql("postgres", &format!("DROP DATABASE \"{copy}\"{how}"));
        let (forced, plain) = (drop(" WITH (FORCE)"), drop(""));
        format!("for try in 1 2 3; do {forced} || {plain} && exit; done; exit 1")
    }
}

pub(crate) fn measure(
    vx: &dyn Virtax,
    config: &Config,
    archive: &[u8],
    mutants: &[Mutant],
) -> Result<Report> {
    let started = SystemTime::now();
    let database = config.database.as_deref();
    let database = database.context("--engine pg-template needs to know the --database")?;
    let workers = config.concurrency.clamp(1, mutants.len());
    let whole = Config {
        // Forks that have more than the host in all share the same ones too.
        cpus: vx
            .most_processors()?
            .min(config.cpus * u32::try_from(workers)?),
        memory: times(&config.memory, workers)?,
        ..config.clone()
    };
    let source = Source::boot(vx, &whole, archive, None)?;
    let one = OneVm {
        source: &source,
        config,
        database: database.parse()?,
        mutants,
    };
    let building = Instant::now();
    one.build_for(workers)?;
    let prepared = Prepared {
        boot: source.boot,
        setup: source.setup,
        build: building.elapsed(),
        capture: Duration::ZERO,
    };
    let limit = config.timeout.unwrap_or(BUILD_LIMIT);
    let any = &mutants[0];
    let (timing, judged) = one.trial("control", 0, &any.file, any.source(), limit);
    let (control, timeout) = runner::baseline(config, How::Copied, timing, judged)?;
    let first = Instant::now();
    let tested = one.test_all(workers, timeout, first);
    let wall = first.elapsed();
    let first_queries = runner::in_parallel(workers, config.probes, |index| one.probe(index))?;
    Ok(Report {
        project: String::new(),
        // With the size that the one VM had.
        config: whole.clone(),
        started,
        timeout,
        prepared,
        control,
        tested,
        wall,
        trunk: None,
        first_queries,
        leaked: None,
        baseline: None,
    })
}

/// `2G` three times is `6G`.
fn times(memory: &str, workers: usize) -> Result<String> {
    let split = memory.find(|c: char| !c.is_ascii_digit());
    let (count, unit) = memory.split_at(split.unwrap_or(memory.len()));
    let count: usize = count.parse().context("the memory is no number")?;
    Ok(format!("{}{unit}", count * workers))
}

/// Where a worker has its build.
fn directory(worker: usize) -> String {
    format!("/mutfork-worker-{worker}")
}

/// The verdict of a command that `timeout` had this many seconds for. The system may
/// also kill it before, when it has no memory left.
fn judged(exit: Exit, took: Duration, seconds: u64) -> Outcome {
    match exit {
        Exit::Code(0) => Outcome::Survived,
        Exit::Code(code) if KILLED.contains(&code) && took >= Duration::from_secs(seconds) => {
            Outcome::TimedOut
        }
        Exit::Code(_) => Outcome::Killed,
        Exit::TimedOut => Outcome::TimedOut,
    }
}

fn quoted(command: &str) -> String {
    format!("'{}'", command.replace('\'', r"'\''"))
}

struct OneVm<'a> {
    source: &'a Source<'a>,
    config: &'a Config,
    database: Database,
    mutants: &'a [Mutant],
}

impl OneVm<'_> {
    fn sh(&self, cwd: &str, command: &str, timeout: Duration) -> Result<ExecOutput> {
        Ok(self.source.vx.exec(&Exec {
            machine: &self.source.machine,
            cwd,
            command,
            timeout,
        })?)
    }

    /// Runs a command that has to work.
    fn must(&self, command: &str, timeout: Duration) -> Result<()> {
        let ran = self.sh("/", command, timeout)?;
        match ran.exit {
            Exit::Code(0) => Ok(()),
            _ => Err(anyhow!("`{command}` failed:\n{}", tail(&ran.output))),
        }
    }

    /// Gives every worker the project in a directory of its own, built.
    fn build_for(&self, workers: usize) -> Result<()> {
        eprintln!("build, {workers} times: {}", self.config.build);
        runner::in_parallel(workers, workers, |worker| {
            let own = directory(worker);
            let build = &self.config.build;
            // Without the build, which cargo does not take over from another place.
            let command = format!(
                "mkdir {own} && tar -C {WORKDIR} -c --exclude=./target . | tar -C {own} -x && \
                 cd {own} && {build}"
            );
            self.must(&command, BUILD_LIMIT)
        })?;
        Ok(())
    }

    fn test_all(&self, workers: usize, timeout: Duration, first: Instant) -> Vec<Tested> {
        let next = AtomicUsize::new(0);
        let done = Mutex::new(Vec::new());
        thread::scope(|scope| {
            for worker in 0..workers {
                let (next, done) = (&next, &done);
                scope.spawn(move || {
                    let mut before: Option<&Mutant> = None;
                    loop {
                        let index = next.fetch_add(1, Ordering::Relaxed);
                        let vx = self.source.vx;
                        let mutant = self.mutants.get(index).filter(|_| !vx.interrupted());
                        let Some(mutant) = mutant else { return };
                        let started = first.elapsed();
                        let restored = match before {
                            Some(before) if before.file != mutant.file => {
                                self.write(worker, &before.file, before.source())
                            }
                            _ => Ok(()),
                        };
                        let (mut timing, judged) = match restored {
                            Ok(()) => {
                                before = Some(mutant);
                                let role = format!("m{}", index + 1);
                                let text = mutant.mutated();
                                self.trial(&role, worker, &mutant.file, &text, timeout)
                            }
                            // It would be tested with the mutant before still in place.
                            Err(error) => (Timing::default(), Err(error)),
                        };
                        timing.started = started;
                        let how = How::Copied;
                        let one = runner::tested(index + 1, mutant, worker, how, timing, judged);
                        done.lock().expect("lock poisoned").push((index, one));
                    }
                });
            }
        });
        let mut done = done.into_inner().expect("lock poisoned");
        done.sort_by_key(|(index, _)| *index);
        done.into_iter().map(|(_, tested)| tested).collect()
    }

    fn write(&self, worker: usize, file: &str, text: &str) -> Result<()> {
        let path = format!("{}/{file}", directory(worker));
        let machine = &self.source.machine;
        Ok(self.source.vx.write_file(machine, &path, text.as_bytes())?)
    }

    /// Builds a worker's project with this text in the file, and tests it on a
    /// new copy of the database. `fork` in the timing is how long that copy took.
    fn trial(
        &self,
        role: &str,
        worker: usize,
        file: &str,
        text: &str,
        timeout: Duration,
    ) -> (Timing, Result<Judged>) {
        let mut timing = Timing::default();
        let started = Instant::now();
        let mut copied = None;
        let judged = caught(|| {
            let copy = self.database.copy(&self.config.run, role)?;
            self.write(worker, file, text)?;
            let own = directory(worker);
            let built = self.sh(&own, &self.config.build, BUILD_LIMIT)?;
            timing.build = Some(started.elapsed());
            match built.exit {
                Exit::Code(0) => {}
                Exit::Code(_) => {
                    return Ok(Judged {
                        outcome: Outcome::Unviable,
                        output: built.output,
                    });
                }
                Exit::TimedOut => bail!("the build did not end in {} s", BUILD_LIMIT.as_secs()),
            }
            let copying = Instant::now();
            self.must(&self.database.copying(&copy), COPY_LIMIT)?;
            let copy = copied.insert(copy);
            timing.fork = Some(copying.elapsed());
            let testing = Instant::now();
            let Database {
                variable,
                host,
                port,
                ..
            } = &self.database;
            // Nothing else ends what the tests have started: this VM stays.
            // shortcut: uutils' kills only the shell, so a test that never ends goes on
            // beside the next ones. Kill by process group if images with it matter.
            let seconds = timeout.as_secs().max(1);
            // Every failure of the tests is a 1: the other codes are said of a timeout.
            let test = format!("({}\n); [ $? = 0 ] || exit 1", self.config.test);
            let test = format!(
                "export {variable}={host}:{port}/{copy}; timeout -s KILL {seconds} sh -c {}",
                quoted(&test)
            );
            let tested = self.sh(&own, &test, timeout + TIMEOUT_GRACE)?;
            let took = testing.elapsed();
            timing.test = Some(took);
            let outcome = judged(tested.exit, took, seconds);
            Ok(Judged {
                outcome,
                output: tested.output,
            })
        });
        let removing = Instant::now();
        let dropped = match copied {
            Some(copy) => self.must(&self.database.dropping(&copy), COPY_LIMIT),
            None => Ok(()),
        };
        timing.cleanup = removing.elapsed();
        timing.total = started.elapsed();
        (timing, judged.and_then(|judged| dropped.map(|()| judged)))
    }

    /// How long it takes from asking for a copy until it answers a query.
    fn probe(&self, index: usize) -> Result<Duration> {
        let database = &self.database;
        let copy = database.copy(&self.config.run, &format!("probe{index}"))?;
        let first = database.psql(&copy, "SELECT 1");
        let started = Instant::now();
        // If one of the two fails so does the run, and the copy goes with the VM.
        self.must(
            &format!("{} && {first}", database.copying(&copy)),
            COPY_LIMIT,
        )?;
        let took = started.elapsed();
        self.must(&database.dropping(&copy), COPY_LIMIT)?;
        Ok(took)
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
mod tests {
    use super::*;

    #[test]
    fn a_database_is_read_and_nothing_in_it_can_become_a_command() {
        let database: Database = "ORDERS_DATABASE=shop@127.0.0.1:54320/orders"
            .parse()
            .unwrap();
        assert_eq!(database.variable, "ORDERS_DATABASE");
        assert_eq!((&*database.name, database.port), ("orders", 54_320));
        assert!(database.ask().contains("-U shop -d orders -c 'SELECT 1'"));
        for wrong in [
            "",
            "A=b@localhost/d",
            "A=b@localhost:x/d",
            "A=b@localhost:1/d;rm",
            "A=$(b)@localhost:1/d",
            "A=b@localhost:1/",
            "A=b@db.example:5432/d",
        ] {
            assert!(wrong.parse::<Database>().is_err(), "{wrong}");
        }
    }

    #[test]
    fn a_copy_has_a_name_that_no_other_database_has() {
        let database: Database = "A=b@localhost:1/Shop".parse().unwrap();
        let copy = database.copy("r1", "m2").unwrap();
        assert_eq!(copy, "Shop_r1_m2");
        let sql = r#"CREATE DATABASE "Shop_r1_m2" TEMPLATE "Shop""#;
        assert!(database.copying(&copy).contains(sql));
        assert!(database.copy(&"r".repeat(60), "m2").is_err());
    }

    #[test]
    fn the_vm_has_the_memory_of_all_the_forks_it_stands_for() {
        assert_eq!(times("2G", 3).unwrap(), "6G");
        assert_eq!(times("512M", 8).unwrap(), "4096M");
        assert!(times("much", 2).is_err());
    }

    #[test]
    fn tests_that_end_with_the_code_of_a_kill_have_not_timed_out() {
        for code in KILLED {
            let after = |millis| judged(Exit::Code(code), Duration::from_millis(millis), 10);
            assert_eq!(after(9_000), Outcome::Killed);
            assert_eq!(after(10_050), Outcome::TimedOut);
        }
        // A failure of the tests is never one of the time, however long it took.
        let failed = judged(Exit::Code(1), Duration::from_secs(11), 10);
        assert_eq!(failed, Outcome::Killed);
    }

    #[test]
    fn a_quoted_command_is_one_word() {
        assert_eq!(quoted("echo 'a b'"), r"'echo '\''a b'\'''");
    }
}
