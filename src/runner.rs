//! Runs every mutant in its own fork of one prepared, running VM.

use std::any::Any;
use std::panic::{self, AssertUnwindSafe};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow, bail};
use clap::ValueEnum;
use serde::Deserialize;

use crate::midtest;
use crate::mutate::Mutant;
use crate::project::{self, Project};
use crate::report::{How, Outcome, Prepared, Report, Tested, Timing, human};
use crate::template::{self, Database};
use crate::virtax::{Boot, Exec, Exit, Fork, Kind, Resource, Virtax};

/// Where the project is inside every machine.
pub const WORKDIR: &str = "/work";
/// How long the setup, the first build or one mutant's build may take.
pub(crate) const BUILD_LIMIT: Duration = Duration::from_secs(30 * 60);
/// How long a fork's database may take to answer once.
const PROBE_LIMIT: Duration = Duration::from_secs(30);
/// The test timeout when none is given: this many times the unmutated run, and
/// never less than the floor, because short runs vary most.
const TIMEOUT_FACTOR: u32 = 5;
const TIMEOUT_FLOOR: Duration = Duration::from_secs(10);
/// How often the end of a run tries to remove what is left, and the wait
/// between two tries. A cluster that elects a leader is back within seconds.
const SWEEPS: u32 = 5;
const SWEEP_PAUSE: Duration = Duration::from_millis(500);
/// How long the end of a run waits for things that were asked for without an
/// answer, to remove them when they appear after all.
const LATE_LIMIT: Duration = Duration::from_secs(30);

/// How the mutants are tried. Every engine gives every mutant the same verdict.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    /// Forks a prepared VM for each mutant, which is built and tested in it from
    /// the start. Needs nothing of the cluster, and is what the other engine is
    /// checked against.
    #[default]
    Legacy,
    /// Builds all mutants at once, runs the tests once, and forks the VM in the
    /// middle of a test wherever a mutant first makes a difference. Needs the
    /// guest service `mutfork` on the cluster.
    #[value(name = "midtest")]
    MidTest,
    /// Without forks, to compare them with: one VM as large as all of them, and a
    /// copy of the PostgreSQL `--database` for each mutant.
    #[value(name = "pg-template")]
    #[serde(rename = "pg-template")]
    PgTemplate,
}

impl Engine {
    /// The engine's name, as the command line has it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Legacy => "legacy",
            Self::MidTest => "midtest",
            Self::PgTemplate => "pg-template",
        }
    }
}

/// What to run, and in which kind of machine.
#[derive(Clone, Debug)]
pub struct Config {
    /// Names this run's resources, `mutfork-<run>-...`. Has no `-` in it.
    pub run: String,
    pub image: String,
    pub cpus: u32,
    pub memory: String,
    /// Run once in the source VM, before the build. What it leaves running
    /// runs in every fork.
    pub setup: String,
    /// Run in the source VM and again in each fork. A mutant it fails for is unviable.
    pub build: String,
    pub test: String,
    pub timeout: Option<Duration>,
    /// How many forks run at the same time.
    pub concurrency: usize,
    pub engine: Engine,
    /// The PostgreSQL database that the tests use, as `VARIABLE=user@host:port/name`,
    /// where the variable is what tells the tests of it.
    pub database: Option<String>,
    /// How many forks to make after the mutants only to time the first answer of
    /// that database in each.
    pub probes: usize,
    /// The files and directories to mutate, or none for all of the project.
    pub mutate: Vec<String>,
}

/// Tests every mutant of the project, and removes all it made on the cluster.
///
/// # Errors
///
/// Fails when the project has no mutants, the source VM cannot be prepared, or
/// the tests do not pass without a mutation. A failure in one fork is that
/// mutant's [`Outcome::Error`] instead.
pub fn run(vx: &dyn Virtax, root: &Path, config: &Config) -> Result<Report> {
    run_read(vx, &read(root, &config.mutate)?, config)
}

/// Reads a project that has mutants.
pub(crate) fn read(root: &Path, only: &[String]) -> Result<Project> {
    let project = Project::read(root, only)?;
    if project.mutants.is_empty() {
        bail!("found nothing to mutate in {}", root.display());
    }
    Ok(project)
}

pub(crate) fn run_read(vx: &dyn Virtax, project: &Project, config: &Config) -> Result<Report> {
    let Project {
        mutants, archive, ..
    } = project;
    eprintln!("run {}: {} mutants", config.run, mutants.len());
    let made = Made::by(vx, &config.run)?;
    let measured = match config.engine {
        Engine::Legacy => measure(vx, config, archive, mutants),
        Engine::MidTest => midtest::measure(vx, config, project),
        Engine::PgTemplate => template::measure(vx, config, archive, mutants),
    };
    // Whatever failed may have made something all the same, and be late with it.
    let calm = measured.as_ref().is_ok_and(|report| report.errors() == 0);
    let leaked = made.remove(if calm { Looks::Once } else { Looks::Twice });
    if vx.interrupted() {
        bail!(
            "interrupted: {}",
            match leaked {
                Some(0) => "everything this run made is removed".to_owned(),
                _ => format!(
                    "remove what is left with: mutfork clean --run {}",
                    config.run
                ),
            }
        );
    }
    let mut report = measured?;
    report.project = project.name.clone();
    report.leaked = leaked;
    Ok(report)
}

/// All that a run made on the cluster. It is removed when this goes, however
/// that comes about: a failure, an interrupt or a panic.
pub(crate) struct Made<'a> {
    vx: &'a dyn Virtax,
    run: &'a str,
    removed: bool,
}

/// How often a run's end has to find nothing left, one time after the other, before
/// it believes it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Looks {
    Once,
    /// With a pause between: a call that broke off may still be doing its work.
    Twice,
}

impl<'a> Made<'a> {
    /// Begins with nothing: what has this run's name already is another's, and would
    /// be removed with it.
    pub fn by(vx: &'a dyn Virtax, run: &'a str) -> Result<Self> {
        for kind in Kind::TEARDOWN {
            if let Some(one) = vx.list(kind)?.iter().find(|one| is_of(run, &one.name)) {
                bail!("there is a run {run} already: the cluster has {}", one.name);
            }
        }
        let removed = false;
        Ok(Self { vx, run, removed })
    }

    /// Removes it, and gives how many things are left, if the cluster says.
    pub fn remove(mut self, looks: Looks) -> Option<usize> {
        self.removed = true;
        sweep(self.vx, self.run, looks, LATE_LIMIT)
    }
}

impl Drop for Made<'_> {
    fn drop(&mut self) {
        if !self.removed {
            sweep(self.vx, self.run, Looks::Twice, LATE_LIMIT);
        }
    }
}

fn measure(vx: &dyn Virtax, config: &Config, archive: &[u8], mutants: &[Mutant]) -> Result<Report> {
    let started = SystemTime::now();
    let source = Source::boot(vx, config, archive, None)?;
    eprintln!("build: {}", config.build);
    let build = source.once("build", &config.build)?;
    let capturing = Instant::now();
    let template = source.capture(config)?;
    let prepared = Prepared {
        boot: source.boot,
        setup: source.setup,
        build,
        capture: capturing.elapsed(),
    };
    let (control, timeout) = template.control(&mutants[0])?;
    let first = Instant::now();
    let tested = template.test_all(mutants, timeout);
    let wall = first.elapsed();
    Ok(Report {
        project: String::new(),
        config: config.clone(),
        started,
        timeout,
        prepared,
        control,
        tested,
        wall,
        trunk: None,
        first_queries: template.probe()?,
        leaked: None,
        baseline: None,
    })
}

/// Removes all a run made, again until nothing is left, and gives how many
/// things still are: `None` when the cluster does not say, or when one that it
/// never answered about has not appeared by `late` and may do so yet.
fn sweep(vx: &dyn Virtax, run: &str, looks: Looks, late: Duration) -> Option<usize> {
    let started = Instant::now();
    let wanted = if looks == Looks::Twice { 2 } else { 1 };
    let (mut empty, mut failed) = (0, 0);
    let (left, why) = loop {
        let cleaned = clean(vx, Some(run));
        let left = left(vx, run);
        let mut unanswered = vx.unanswered();
        unanswered.retain(|(_, name)| is_of(run, name));
        if left != Some(0) {
            (empty, failed) = (0, failed + 1);
            if failed == SWEEPS {
                break (left, cleaned.err().map(|error| format!("{error:#}")));
            }
        } else if unanswered.is_empty() {
            empty += 1;
            if empty == wanted {
                return left;
            }
        } else if started.elapsed() > late {
            let names = unanswered.iter();
            let names = names.map(|(kind, name)| format!("{} {name}", kind.name()));
            let names = names.collect::<Vec<_>>().join(", ");
            let why = format!("the cluster never said whether it made {names}");
            break (None, Some(why));
        }
        thread::sleep(SWEEP_PAUSE);
    };
    if let Some(why) = why {
        eprintln!("warning: {why}");
    }
    eprintln!("warning: remove what is left with: mutfork clean --run {run}");
    left
}

/// How many things of a run there are on the cluster, if it says.
pub(crate) fn left(vx: &dyn Virtax, run: &str) -> Option<usize> {
    Kind::TEARDOWN.into_iter().try_fold(0, |count, kind| {
        let listed = vx.list(kind).ok()?;
        let ours = listed.iter().filter(|one| is_of(run, &one.name));
        Some(count + ours.count())
    })
}

/// Removes what one run made, or every run, and gives what it removed.
///
/// # Errors
///
/// Fails when something could not be listed or removed, after trying the rest.
pub fn clean(vx: &dyn Virtax, run: Option<&str>) -> Result<Vec<Resource>> {
    remove_named(vx, |name| match run {
        Some(run) => is_of(run, name),
        None => name.starts_with("mutfork-"),
    })
}

/// Removes everything whose name is wanted, users before what they use.
fn remove_named(vx: &dyn Virtax, wanted: impl Fn(&str) -> bool) -> Result<Vec<Resource>> {
    let mut removed = Vec::new();
    let mut failures = Vec::new();
    for kind in Kind::TEARDOWN {
        let listed = match vx.list(kind) {
            Ok(listed) => listed,
            Err(error) => {
                failures.push(format!("{error:#}"));
                continue;
            }
        };
        for resource in listed.into_iter().filter(|one| wanted(&one.name)) {
            match vx.remove(kind, &resource.id) {
                Ok(()) => removed.push(resource),
                Err(error) => failures.push(format!("{}: {error:#}", resource.name)),
            }
        }
    }
    if !failures.is_empty() {
        bail!("not everything was removed:\n  {}", failures.join("\n  "));
    }
    Ok(removed)
}

pub(crate) fn resource_name(run: &str, role: &str) -> String {
    format!("mutfork-{run}-{role}")
}

/// The id of one run of a benchmark, which itself has an id like a run's.
pub(crate) fn trial_id(bench: &str, number: usize) -> String {
    format!("{bench}t{number}")
}

/// Whether a thing with this name is the run's, or that of any run of the benchmark.
fn is_of(run: &str, name: &str) -> bool {
    let rest = name.strip_prefix("mutfork-");
    let Some(rest) = rest.and_then(|rest| rest.strip_prefix(run)) else {
        return false;
    };
    let trial = rest.strip_prefix('t').and_then(|rest| rest.split_once('-'));
    rest.starts_with('-') || trial.is_some_and(|(number, _)| number.parse::<usize>().is_ok())
}

/// The VM that every other one of a run comes from.
pub(crate) struct Source<'a> {
    pub vx: &'a dyn Virtax,
    pub machine: String,
    network: String,
    pub boot: Duration,
    pub setup: Duration,
}

impl<'a> Source<'a> {
    /// Boots it, puts the project in it and sets it up.
    pub fn boot(
        vx: &'a dyn Virtax,
        config: &Config,
        archive: &[u8],
        service: Option<&str>,
    ) -> Result<Self> {
        let name = |role| resource_name(&config.run, role);
        let started = Instant::now();
        let network = vx.create_network(&name("net"))?;
        eprintln!("fetching {}", config.image);
        let boot = vx.create_disk_from_image(&name("boot"), &config.image)?;
        eprintln!("booting the source VM");
        let machine = vx.create_machine(&Boot {
            name: &name("source"),
            disk: &boot,
            network: &network,
            cpus: config.cpus,
            memory: &config.memory,
            service,
        })?;
        vx.unpack(&machine, &project::tools()?, "/")?;
        vx.unpack(&machine, archive, WORKDIR)?;
        let mut source = Self {
            vx,
            machine,
            network,
            boot: started.elapsed(),
            setup: Duration::ZERO,
        };
        eprintln!("setup: {}", config.setup);
        source.setup = source.once("setup", &config.setup)?;
        Ok(source)
    }

    /// Runs a command of the project in it. What it said is an `Err` when it failed.
    pub fn exec(&self, command: &str) -> Result<Result<String, String>> {
        let ran = self.vx.exec(&Exec {
            machine: &self.machine,
            cwd: WORKDIR,
            command,
            timeout: BUILD_LIMIT,
        })?;
        Ok(match ran.exit {
            Exit::Code(0) => Ok(ran.output),
            Exit::Code(_) => Err(ran.output),
            Exit::TimedOut => bail!("`{command}` did not end in {} s", BUILD_LIMIT.as_secs()),
        })
    }

    /// Runs one step that has to work, and gives how long it took.
    fn once(&self, step: &str, command: &str) -> Result<Duration> {
        let started = Instant::now();
        if let Err(output) = self.exec(command)? {
            bail!("the {step} failed in the source VM:\n{}", tail(&output));
        }
        Ok(started.elapsed())
    }

    /// Captures it as it is now. It runs on.
    pub fn capture<'b>(&self, config: &'b Config) -> Result<Template<'b>>
    where
        'a: 'b,
    {
        let started = Instant::now();
        let name = resource_name(&config.run, "point");
        let point = self.vx.capture(&name, &self.machine)?;
        eprintln!("captured the live VM in {}", human(started.elapsed()));
        Ok(Template {
            vx: self.vx,
            config,
            network: self.network.clone(),
            disk: self.vx.point_boot_disk(&point)?,
            point,
            restore: Vec::new(),
        })
    }
}

/// A captured VM with the project built in it, ready to be forked.
pub(crate) struct Template<'a> {
    pub vx: &'a dyn Virtax,
    pub config: &'a Config,
    pub network: String,
    point: String,
    disk: String,
    /// Files that are not the project's own in the VM, and what the project has.
    pub restore: Vec<(String, String)>,
}

/// One fork, its disk and whatever else has its name. All of it is removed when
/// this goes, however that comes about.
pub(crate) struct Lease<'a> {
    vx: &'a dyn Virtax,
    name: String,
    machine: Option<String>,
    /// The point it was made from, when that was taken for it alone.
    point: Option<String>,
}

impl<'a> Lease<'a> {
    pub fn new(vx: &'a dyn Virtax, name: String) -> Self {
        Self {
            vx,
            name,
            machine: None,
            point: None,
        }
    }

    /// Starts a machine from a point, on a copy of the point's disk, and gives its id.
    fn fork(&mut self, point: &str, disk: &str, network: &str) -> Result<String> {
        let copy = self.vx.copy_disk(&self.name, disk)?;
        let machine = self.vx.fork_machine(&Fork {
            name: &self.name,
            point,
            disk: &copy,
            network,
        })?;
        Ok(self.machine.insert(machine).clone())
    }

    /// Captures a running machine for this fork alone.
    pub fn capture(&mut self, machine: &str) -> Result<()> {
        self.point = Some(self.vx.capture(&self.name, machine)?);
        Ok(())
    }

    /// Starts a machine from the point just captured, and gives its id.
    pub fn fork_captured(&mut self, network: &str) -> Result<String> {
        let point = self.point.clone().context("nothing was captured")?;
        let disk = self.vx.point_boot_disk(&point)?;
        self.fork(&point, &disk, network)
    }

    /// Removes it all, and notes how long that and everything since `started` took.
    pub fn end(self, timing: &mut Timing, started: Instant) {
        let removing = Instant::now();
        drop(self);
        timing.cleanup = removing.elapsed();
        timing.total = started.elapsed();
    }
}

impl Drop for Lease<'_> {
    fn drop(&mut self) {
        let mut removed = match &self.machine {
            Some(machine) => self
                .vx
                .remove(Kind::Machine, machine)
                .map_err(anyhow::Error::from),
            // The disk may be there, and even the machine or the point: a call
            // that failed or took too long may have made it all the same.
            None => remove_named(self.vx, |found| found == self.name).map(drop),
        };
        if let (Some(_), Some(point)) = (&self.machine, &self.point) {
            let point = self.vx.remove(Kind::Point, point);
            removed = removed.and(point.map_err(anyhow::Error::from));
        }
        if let Err(error) = removed {
            let name = &self.name;
            eprintln!("warning: {name} is still there, and is tried again at the end: {error:#}");
        }
    }
}

/// How much stack a thread needs that reads source files, which are read as deep as they
/// are nested: more than the main thread's 8 MiB on Linux.
pub const STACK: usize = 32 << 20;

/// Does something `count` times, as often at once as there are workers, and gives
/// what came of it in order, or the first failure.
pub(crate) fn in_parallel<T: Send>(
    workers: usize,
    count: usize,
    work: impl Fn(usize) -> Result<T> + Sync,
) -> Result<Vec<T>> {
    let next = AtomicUsize::new(0);
    let done = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for _ in 0..workers.min(count) {
            let worker = thread::Builder::new().stack_size(STACK);
            let worker = worker.spawn_scoped(scope, || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= count {
                        return;
                    }
                    let one = caught(|| work(index));
                    done.lock().expect("lock poisoned").push((index, one));
                }
            });
            worker.expect("the system has room for a thread");
        }
    });
    let mut done = done.into_inner().expect("lock poisoned");
    done.sort_by_key(|(index, _)| *index);
    done.into_iter().map(|(_, one)| one).collect()
}

/// Does the work, and makes a panic in it a failure of this work alone.
pub(crate) fn caught<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    panic::catch_unwind(AssertUnwindSafe(work))
        .unwrap_or_else(|panic| Err(anyhow!("mutfork panicked: {}", said(&*panic))))
}

/// What the tests said about one fork.
pub(crate) struct Judged {
    pub outcome: Outcome,
    pub output: String,
}

/// Makes a report's line of what one fork said of a mutant, and prints it.
pub(crate) fn tested(
    number: usize,
    mutant: &Mutant,
    worker: usize,
    how: How,
    timing: Timing,
    judged: Result<Judged>,
) -> Tested {
    let (outcome, killed_by, output) = match judged {
        Ok(Judged { outcome, output }) if outcome == Outcome::Killed => {
            (outcome, failed_tests(&output), Some(tail(&output)))
        }
        Ok(Judged { outcome, .. }) => (outcome, Vec::new(), None),
        Err(error) => (Outcome::Error(format!("{error:#}")), Vec::new(), None),
    };
    let note = match &outcome {
        Outcome::Error(why) => why.clone(),
        _ if how == How::Trunk => "(it never made a difference)".to_owned(),
        _ => format!("({})", steps(how, &timing)),
    };
    // One call, so that lines of forks that end together stay whole.
    let role = format!("m{number}");
    println!("{role:>4}  {:<8}  {mutant}  {note}", outcome.label());
    Tested {
        mutant: mutant.clone(),
        outcome,
        killed_by,
        output,
        how,
        worker,
        timing,
    }
}

/// The timeout for the mutants, from a run without one. Without that run a fork
/// in which the tests cannot pass at all would look like a perfect score.
pub(crate) fn baseline(
    config: &Config,
    how: How,
    timing: Timing,
    judged: Result<Judged>,
) -> Result<(Timing, Duration)> {
    let judged = judged.context("the run without a mutation failed")?;
    if judged.outcome != Outcome::Survived {
        bail!(
            "the tests do not pass without a mutation ({}):\n{}",
            judged.outcome.label(),
            tail(&judged.output)
        );
    }
    let timeout = config
        .timeout
        .unwrap_or_else(|| TIMEOUT_FLOOR.max(timing.test.unwrap_or_default() * TIMEOUT_FACTOR));
    eprintln!(
        "tests pass without a mutation ({}); timeout {} s",
        steps(how, &timing),
        timeout.as_secs()
    );
    Ok((timing, timeout))
}

impl Template<'_> {
    /// Tests the project unmutated in a fork of its own, and gives the timeout
    /// for the mutants.
    fn control(&self, any: &Mutant) -> Result<(Timing, Duration)> {
        let limit = self.config.timeout.unwrap_or(BUILD_LIMIT);
        let (timing, judged) = self.trial("control", &any.file, any.source(), limit);
        baseline(self.config, How::Rebuilt, timing, judged)
    }

    /// Starts a fork of it for this lease, and gives its id.
    pub fn fork(&self, lease: &mut Lease) -> Result<String> {
        lease.fork(&self.point, &self.disk, &self.network)
    }

    /// How long it takes from asking for a fork until the database in it answers
    /// a query, as often and as many at a time as the configuration says.
    pub fn probe(&self) -> Result<Vec<Duration>> {
        let Some(database) = &self.config.database else {
            return Ok(Vec::new());
        };
        let database: Database = database.parse()?;
        let ask = database.ask();
        in_parallel(self.config.concurrency, self.config.probes, |index| {
            let name = resource_name(&self.config.run, &format!("probe{index}"));
            let mut lease = Lease::new(self.vx, name);
            let started = Instant::now();
            let machine = self.fork(&mut lease)?;
            let answered = self.vx.exec(&Exec {
                machine: &machine,
                cwd: "/",
                command: &ask,
                timeout: PROBE_LIMIT,
            })?;
            match answered.exit {
                Exit::Code(0) => Ok(started.elapsed()),
                _ => bail!(
                    "the database does not answer in a fork: {}",
                    answered.output
                ),
            }
        })
    }

    /// Tests the mutants, as many at a time as the configuration says.
    fn test_all(&self, mutants: &[Mutant], timeout: Duration) -> Vec<Tested> {
        let first = Instant::now();
        let next = AtomicUsize::new(0);
        let work = |worker| {
            let mut tested = Vec::new();
            loop {
                let index = next.fetch_add(1, Ordering::Relaxed);
                let mutant = mutants.get(index).filter(|_| !self.vx.interrupted());
                let Some(mutant) = mutant else {
                    return tested;
                };
                let started = first.elapsed();
                let role = format!("m{}", index + 1);
                let (mut timing, judged) =
                    self.trial(&role, &mutant.file, &mutant.mutated(), timeout);
                timing.started = started;
                let how = How::Rebuilt;
                let one = self::tested(index + 1, mutant, worker, how, timing, judged);
                tested.push((index, one));
            }
        };
        let mut tested: Vec<(usize, Tested)> = thread::scope(|scope| {
            let workers: Vec<_> = (0..self.config.concurrency.clamp(1, mutants.len()))
                .map(|worker| scope.spawn(move || work(worker)))
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().expect("a worker does not panic"))
                .collect()
        });
        tested.sort_by_key(|(index, _)| *index);
        tested.into_iter().map(|(_, tested)| tested).collect()
    }

    /// Forks the VM, puts `text` in `file`, builds, tests, and removes the fork,
    /// whatever happened before: a failure, a timeout or a panic.
    pub fn trial(
        &self,
        role: &str,
        file: &str,
        text: &str,
        timeout: Duration,
    ) -> (Timing, Result<Judged>) {
        let mut timing = Timing::default();
        let started = Instant::now();
        let mut lease = Lease::new(self.vx, resource_name(&self.config.run, role));
        let judged = caught(|| {
            let machine = self.fork(&mut lease)?;
            timing.fork = Some(started.elapsed());
            self.judge(&machine, file, text, timeout, &mut timing)
        });
        lease.end(&mut timing, started);
        (timing, judged)
    }

    fn judge(
        &self,
        machine: &str,
        file: &str,
        text: &str,
        timeout: Duration,
        timing: &mut Timing,
    ) -> Result<Judged> {
        let exec = |command, timeout| {
            let cwd = WORKDIR;
            self.vx.exec(&Exec {
                machine,
                cwd,
                command,
                timeout,
            })
        };
        let started = Instant::now();
        // Written now, and so newer than the last build, whatever it was of.
        let changed = (file, text);
        let restore = self
            .restore
            .iter()
            .map(|(file, text)| (&**file, &**text))
            .filter(|(restored, _)| *restored != file);
        for (file, text) in restore.chain([changed]) {
            let path = format!("{WORKDIR}/{file}");
            self.vx.write_file(machine, &path, text.as_bytes())?;
        }
        let built = exec(&self.config.build, BUILD_LIMIT)?;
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
        let started = Instant::now();
        let tested = exec(&self.config.test, timeout)?;
        timing.test = Some(started.elapsed());
        Ok(Judged {
            outcome: match tested.exit {
                Exit::Code(0) => Outcome::Survived,
                Exit::Code(_) => Outcome::Killed,
                Exit::TimedOut => Outcome::TimedOut,
            },
            output: tested.output,
        })
    }
}

/// The steps a mutant went through and how long each took, in one line.
fn steps(how: How, timing: &Timing) -> String {
    let mut steps = [
        ("capture", timing.capture),
        ("fork", timing.fork),
        ("build", timing.build),
        ("tests", timing.test),
        ("all", Some(timing.total)),
    ];
    if how == How::Copied {
        steps[1].0 = "copy";
        steps.swap(1, 2);
    }
    let shown = steps
        .iter()
        .filter_map(|(step, took)| Some(format!("{step} {}", human((*took)?))));
    shown.collect::<Vec<_>>().join(", ")
}

/// The tests that `cargo test` says failed.
fn failed_tests(output: &str) -> Vec<String> {
    let failed = |line: &str| {
        let name = line.strip_prefix("test ")?.strip_suffix(" ... FAILED")?;
        Some(name.to_owned())
    };
    output.lines().filter_map(failed).collect()
}

/// What a panic said.
fn said(panic: &(dyn Any + Send)) -> &str {
    let text = panic.downcast_ref::<&str>().copied();
    text.or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("it did not say why")
}

/// The last lines of what a command said, which is where it says what went wrong.
pub(crate) fn tail(output: &str) -> String {
    let lines: Vec<&str> = output.trim_end().lines().collect();
    lines[lines.len().saturating_sub(40)..].join("\n")
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
mod tests {
    use super::*;
    use crate::mock::{Call, MockVirtax};
    use crate::virtax::{Error, Why};

    /// Asks for a copy of a disk, without an answer.
    fn ask_for_a_copy(vx: MockVirtax) -> MockVirtax {
        ask_for_a_copy_in("r1", vx)
    }

    fn ask_for_a_copy_in(run: &str, vx: MockVirtax) -> MockVirtax {
        let vx = vx.with_fault(|call, _| match call {
            Call::CopyDisk => Err(Error::new("copy", Why::TimedOut(Duration::ZERO)).into()),
            _ => Ok(()),
        });
        let disk = vx.create_disk_from_image(&resource_name(run, "boot"), "rust");
        let copy = vx.copy_disk(&resource_name(run, "m1"), &disk.unwrap());
        assert!(!copy.unwrap_err().is_answer());
        vx
    }

    #[test]
    fn a_copy_that_comes_late_is_waited_for_and_removed() {
        // Each look lists twice, so that two looks find nothing.
        let vx = MockVirtax::new(|_, _| bail!("no commands here")).with_late_copies(5);
        let vx = ask_for_a_copy(vx);
        assert_eq!(sweep(&vx, "r1", Looks::Twice, LATE_LIMIT), Some(0));
        assert_eq!(vx.unanswered(), []);
        assert_eq!(vx.list(Kind::Disk).unwrap(), []);
    }

    #[test]
    fn a_thing_that_may_still_appear_is_not_reported_as_removed() {
        let vx = ask_for_a_copy(MockVirtax::new(|_, _| bail!("no commands here")));
        assert_eq!(sweep(&vx, "r1", Looks::Twice, Duration::ZERO), None);
        assert_eq!(vx.unanswered(), [(Kind::Disk, "mutfork-r1-m1".to_owned())]);
        // It is in the way of no other run.
        assert_eq!(sweep(&vx, "r2", Looks::Twice, Duration::ZERO), Some(0));
    }

    /// Another run of the benchmark sees it first, and leaves it.
    #[test]
    fn a_copy_that_comes_after_its_run_goes_at_the_end_of_the_benchmark() {
        let vx = MockVirtax::new(|_, _| bail!("no commands here")).with_late_copies(4);
        let vx = ask_for_a_copy_in("r1t1", vx);
        assert_eq!(sweep(&vx, "r1t1", Looks::Once, Duration::ZERO), None);
        assert_eq!(sweep(&vx, "r1t2", Looks::Twice, Duration::ZERO), Some(0));
        assert_eq!(vx.list(Kind::Disk).unwrap().len(), 1);
        assert_eq!(sweep(&vx, "r1", Looks::Once, Duration::ZERO), Some(0));
        assert_eq!(vx.list(Kind::Disk).unwrap(), []);
    }

    #[test]
    fn a_run_does_not_begin_where_another_has_its_name() {
        let vx = MockVirtax::new(|_, _| bail!("no commands here"));
        vx.create_network("mutfork-r1-net").unwrap();
        let refused = Made::by(&vx, "r1").err().unwrap();
        assert!(refused.to_string().contains("mutfork-r1-net"));
        assert_eq!(vx.list(Kind::Network).unwrap().len(), 1);
        assert!(Made::by(&vx, "r2").is_ok());
    }

    #[test]
    fn a_benchmark_has_what_its_runs_have() {
        for name in ["mutfork-ab-m1", "mutfork-abt1-m1", "mutfork-abt12-net"] {
            assert!(is_of("ab", name), "{name}");
        }
        for name in [
            "mutfork-abc-m1",
            "mutfork-abt-m1",
            "mutfork-ab1-m1",
            "mutfork-ab",
            "ab-m1",
        ] {
            assert!(!is_of("ab", name), "{name}");
        }
        assert!(is_of(&trial_id("ab", 1), "mutfork-abt1-m1"));
        assert!(!is_of(&trial_id("ab", 1), "mutfork-abt12-m1"));
    }

    #[test]
    fn failed_tests_are_named_and_passed_ones_are_not() {
        let output = "running 3 tests\ntest adds ... ok\ntest pays::twice ... FAILED\n\
                      test canary ... FAILED\n\nfailures:\n    pays::twice\n\n\
                      test result: FAILED. 1 passed; 2 failed\n";
        assert_eq!(failed_tests(output), ["pays::twice", "canary"]);
        assert_eq!(failed_tests("error: no such command"), [""; 0]);
    }
}
