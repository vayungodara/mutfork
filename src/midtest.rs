//! The engine that builds once and forks in the middle of a test.
//!
//! All mutants are in one build, each switched off. The tests run once, in the
//! source VM, the trunk. Where a mutant would first make a difference they stand
//! still, the VM is captured, and a fork of it goes on as that mutant from this
//! very instruction: with its threads, its connections and whatever transactions
//! they have open. The trunk goes on unmutated to the next one.
//!
//! What ran before that point ran the same as it would have with the mutant, so
//! the fork's verdict is that of a whole run. A mutant that never makes a
//! difference needs no fork: the trunk's own tests passed with it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, anyhow, bail, ensure};
use mutfork_guest::SERVICE;

use crate::agent::{Agent, Exited, Happened, Identity, Mode, cry};
use crate::mutate::Mutant;
use crate::project::Project;
use crate::report::{How, Outcome, Prepared, Report, Tested, Timing, human};
use crate::runner::{
    self, BUILD_LIMIT, Config, Judged, Lease, Source, Template, WORKDIR, caught, resource_name,
    tail,
};
use crate::schemata::Schemata;
use crate::virtax::Virtax;

/// How long a fork may take to say that its mutant is on. Virtax itself waits up
/// to 10 s for the agent to hear of the fork, and then starts it all the same.
const ACTIVATION_LIMIT: Duration = Duration::from_secs(20);
const ACTIVATION_PAUSE: Duration = Duration::from_millis(5);
/// How much longer than their timeout the tests may seem to run from here.
const AGENT_GRACE: Duration = Duration::from_secs(120);
/// How many builds may fail over a mutant before all are tried one by one.
const BUILDS: usize = 20;

pub(crate) fn measure(vx: &dyn Virtax, config: &Config, project: &Project) -> Result<Report> {
    let mutants = &project.mutants;
    let started = SystemTime::now();
    vx.require_service(SERVICE)?;
    let mut schemata = Schemata::new(project)?;
    let source = Source::boot(vx, config, &project.archive, Some(SERVICE))?;
    let agent = Agent {
        vx,
        machine: &source.machine,
    };
    agent.check()?;
    let building = Instant::now();
    build(&source, config, &mut schemata)?;
    let built = building.elapsed();

    // Code that a build runs, a macro's or a build script's, was not mutated in
    // it. Those mutants, and all that are not in the build, get one of their own.
    let mut alone: BTreeSet<usize> = (1..=mutants.len()).collect();
    for mutant in schemata.embedded().difference(&agent.passed()?) {
        alone.remove(mutant);
    }
    eprintln!(
        "{} of {} mutants are in one build",
        mutants.len() - alone.len(),
        mutants.len()
    );

    let who = Identity::of(vx, &source.machine, WORKDIR)?;
    let capturing = Instant::now();
    let mut template = source.capture(config)?;
    let prepared = Prepared {
        boot: source.boot,
        setup: source.setup,
        build: built,
        capture: capturing.elapsed(),
    };
    let originals = schemata.originals();
    template.restore = originals
        .map(|(file, text)| (file.to_owned(), text.to_owned()))
        .collect();

    let engine = Engine {
        template: &template,
        who,
        mutants,
        slots: Slots::new(config.concurrency.clamp(1, mutants.len())),
        tested: Mutex::default(),
        stop: AtomicBool::new(false),
        first: Instant::now(),
    };
    let (control, timeout) = engine.control()?;
    let engine = Engine {
        first: Instant::now(),
        ..engine
    };
    let trunk = engine.test_all(agent, &alone, timeout)?;
    let wall = engine.first.elapsed();
    let first_queries = template.probe()?;
    let tested = engine.tested.into_inner().expect("lock poisoned");
    Ok(Report {
        project: String::new(),
        config: config.clone(),
        started,
        timeout,
        prepared,
        control,
        tested: tested.into_values().collect(),
        wall,
        trunk: Some(trunk),
        first_queries,
        leaked: None,
        baseline: None,
    })
}

/// Builds the project with all mutants in it, but for those it does not build
/// with: these are left out.
fn build(source: &Source, config: &Config, schemata: &mut Schemata) -> Result<()> {
    eprintln!("build, with all mutants: {}", config.build);
    for attempt in 1.. {
        for (file, text) in schemata.files(&cry(&config.run)) {
            let path = format!("{WORKDIR}/{file}");
            source
                .vx
                .write_file(&source.machine, &path, text.as_bytes())?;
        }
        let ran = source.exec(&config.build)?;
        if ran.is_ok() {
            return Ok(());
        }
        let output = ran.unwrap_or_else(|failed| failed);
        // Without any mutant in it, it is the project that does not build.
        if schemata.embedded().is_empty() {
            bail!("the build failed in the source VM:\n{}", tail(&output));
        }
        let blamed = match attempt {
            ..BUILDS => schemata.blamed(&output),
            _ => schemata.embedded(),
        };
        schemata.leave_out(&blamed);
    }
    unreachable!("a build without mutants ends the loop")
}

/// The right to have one fork, of as many as the configuration allows.
struct Slots {
    free: Mutex<BTreeSet<usize>>,
    freed: Condvar,
}

struct Slot<'a> {
    slots: &'a Slots,
    worker: usize,
}

impl Slots {
    fn new(count: usize) -> Self {
        Self {
            free: Mutex::new((0..count).collect()),
            freed: Condvar::new(),
        }
    }

    /// Waits for one that is free.
    fn take(&self) -> Slot<'_> {
        let free = self.free.lock().expect("lock poisoned");
        let mut free = self
            .freed
            .wait_while(free, |free| free.is_empty())
            .expect("lock poisoned");
        let worker = free.pop_first().expect("one is free");
        Slot {
            slots: self,
            worker,
        }
    }
}

impl Drop for Slot<'_> {
    fn drop(&mut self) {
        let mut free = self.slots.free.lock().expect("lock poisoned");
        free.insert(self.worker);
        self.slots.freed.notify_one();
    }
}

struct Engine<'a> {
    template: &'a Template<'a>,
    who: Identity,
    mutants: &'a [Mutant],
    slots: Slots,
    /// By the mutant's number, from 1.
    tested: Mutex<BTreeMap<usize, Tested>>,
    /// Set when the trunk has failed, and nothing more is worth starting.
    stop: AtomicBool,
    first: Instant,
}

impl Engine<'_> {
    /// Runs the tests unmutated in a fork of their own, and gives the timeout.
    fn control(&self) -> Result<(Timing, Duration)> {
        let config = self.template.config;
        let limit = config.timeout.unwrap_or(BUILD_LIMIT);
        let mut timing = Timing::default();
        let started = Instant::now();
        let mut lease = self.lease("control");
        let judged = caught(|| {
            let machine = self.template.fork(&mut lease)?;
            timing.fork = Some(started.elapsed());
            let agent = self.agent(&machine);
            self.start(agent, Mode::RunThrough)?;
            self.judge(agent, limit, Duration::ZERO, &mut timing)
        });
        lease.end(&mut timing, started);
        runner::baseline(config, How::Rebuilt, timing, judged)
    }

    fn agent<'b>(&'b self, machine: &'b str) -> Agent<'b> {
        let vx = self.template.vx;
        Agent { vx, machine }
    }

    fn lease(&self, role: &str) -> Lease<'_> {
        let name = resource_name(&self.template.config.run, role);
        Lease::new(self.template.vx, name)
    }

    fn start(&self, agent: Agent, mode: Mode) -> Result<()> {
        agent.start(self.template.config, WORKDIR, &self.who, mode)
    }

    /// Waits for the end of the tests in a fork, or of their time. What they had
    /// `ran` before the fork was made is part of it, as in a whole run.
    fn judge(
        &self,
        agent: Agent,
        timeout: Duration,
        mut ran: Duration,
        timing: &mut Timing,
    ) -> Result<Judged> {
        let started = Instant::now();
        // The agent's count is what the tests had. This only ends a wait for an agent
        // that does not count.
        let limit = timeout.saturating_sub(ran) + AGENT_GRACE;
        let exited = loop {
            if ran >= timeout {
                break None;
            }
            ensure!(
                started.elapsed() < limit,
                "the agent says after {} that the tests have run for {}",
                human(started.elapsed()),
                human(ran)
            );
            let happened;
            (happened, ran) = agent.next(timeout - ran)?;
            match happened {
                Happened::Exited(exited) if ran < timeout => break Some(exited),
                Happened::Nothing | Happened::Exited(_) => {}
                Happened::Reached(mutant) => bail!("a fork stands still at mutant {mutant}"),
            }
        };
        timing.test = Some(started.elapsed());
        Ok(match exited {
            None => Judged {
                outcome: Outcome::TimedOut,
                output: String::new(),
            },
            Some(Exited { code, output }) => Judged {
                outcome: match code {
                    0 => Outcome::Survived,
                    _ => Outcome::Killed,
                },
                output,
            },
        })
    }

    /// Runs the trunk to its end with a fork at each mutant, and beside it, as
    /// far as there are slots, the mutants that need a build of their own. Gives how
    /// long the trunk took, all the time it stood still included.
    fn test_all(
        &self,
        trunk: Agent,
        alone: &BTreeSet<usize>,
        timeout: Duration,
    ) -> Result<Duration> {
        let took = thread::scope(|scope| {
            scope.spawn(move || {
                for &mutant in alone {
                    let slot = self.slots.take();
                    if self.stopped() {
                        return;
                    }
                    scope.spawn(move || self.test_alone(&slot, mutant, timeout));
                }
            });
            let ended = caught(|| {
                self.start(trunk, Mode::Hold)?;
                let started = Instant::now();
                loop {
                    match trunk.next(BUILD_LIMIT)?.0 {
                        Happened::Exited(Exited { code: 0, .. }) => {
                            return Ok(self.first.elapsed());
                        }
                        Happened::Exited(Exited { output, .. }) => bail!(
                            "the tests passed without a mutation once, and then did not:\n{}",
                            tail(&output)
                        ),
                        Happened::Reached(mutant) if alone.contains(&mutant) => {
                            trunk.proceed(mutant)?;
                        }
                        Happened::Reached(mutant) => {
                            ensure!(mutant <= self.mutants.len(), "there is no mutant {mutant}");
                            let slot = self.slots.take();
                            let asked = Instant::now();
                            let mut lease = self.lease(&format!("m{mutant}"));
                            let captured = lease.capture(trunk.machine);
                            let capture = asked.elapsed();
                            // Only now: until the point is there, it may still be
                            // taken, and has to find the tests standing here.
                            trunk.proceed(mutant)?;
                            scope.spawn(move || {
                                let timing = Timing {
                                    started: asked.duration_since(self.first),
                                    capture: Some(capture),
                                    ..Timing::default()
                                };
                                let fork = (lease, captured, timing, asked);
                                self.test_fork(&slot, mutant, fork, timeout);
                            });
                        }
                        Happened::Nothing if started.elapsed() > BUILD_LIMIT => {
                            bail!("the tests of the trunk do not end");
                        }
                        Happened::Nothing => {}
                    }
                }
            });
            if ended.is_err() {
                self.stop.store(true, Ordering::SeqCst);
            }
            ended
        })?;
        if self.stopped() {
            return Ok(took);
        }
        let all = 1..=self.mutants.len();
        let never: Vec<usize> = {
            let tested = self.tested.lock().expect("lock poisoned");
            all.filter(|number| !tested.contains_key(number)).collect()
        };
        for number in never {
            let timing = Timing {
                started: self.first.elapsed(),
                ..Timing::default()
            };
            let judged = Ok(Judged {
                outcome: Outcome::Survived,
                output: String::new(),
            });
            self.note(number, 0, How::Trunk, timing, judged);
        }
        Ok(took)
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst) || self.template.vx.interrupted()
    }

    /// Tries a mutant as the legacy engine does, in a fork with the project's own
    /// files put back.
    fn test_alone(&self, slot: &Slot, number: usize, timeout: Duration) {
        let mutant = &self.mutants[number - 1];
        let started = self.first.elapsed();
        let role = format!("m{number}");
        let template = self.template;
        let (mut timing, judged) = template.trial(&role, &mutant.file, &mutant.mutated(), timeout);
        timing.started = started;
        self.note(number, slot.worker, How::Rebuilt, timing, judged);
    }

    /// Lets one fork of the trunk run to its end as the mutant it was made for.
    fn test_fork(
        &self,
        slot: &Slot,
        number: usize,
        (mut lease, captured, mut timing, asked): (Lease, Result<()>, Timing, Instant),
        timeout: Duration,
    ) {
        let judged = caught(|| {
            captured?;
            let forking = Instant::now();
            let machine = lease.fork_captured(&self.template.network)?;
            timing.fork = Some(forking.elapsed());
            let agent = self.agent(&machine);
            let ran = switched_on(agent, number)?;
            timing.active = Some(forking.elapsed());
            self.judge(agent, timeout, ran, &mut timing)
        });
        lease.end(&mut timing, asked);
        self.note(number, slot.worker, How::Forked, timing, judged);
    }

    fn note(&self, number: usize, worker: usize, how: How, timing: Timing, judged: Result<Judged>) {
        let mutant = &self.mutants[number - 1];
        let tested = runner::tested(number, mutant, worker, how, timing, judged);
        let mut all = self.tested.lock().expect("lock poisoned");
        all.insert(number, tested);
    }
}

/// Waits until a fork says that it is one, and that this mutant is on in it. No
/// verdict of a fork that does not say so counts for anything. Gives how long the
/// tests have run until then.
fn switched_on(agent: Agent, mutant: usize) -> Result<Duration> {
    let started = Instant::now();
    loop {
        // The first calls may come before the machine's init takes any.
        let left = ACTIVATION_LIMIT.saturating_sub(started.elapsed());
        let status = agent.status(left.max(ACTIVATION_PAUSE));
        let why = match &status {
            Ok(status) if status.machine != agent.machine || status.forks == 0 => {
                anyhow!("it has not been told that it is a fork")
            }
            Ok(status) if status.active.map(|on| on as usize) == Some(mutant) => {
                return Ok(Duration::from_millis(status.ran_ms));
            }
            Ok(status) => bail!(
                "mutant {mutant} should be on in this fork, and not {:?}",
                status.active
            ),
            Err(error) => anyhow!("{error:#}"),
        };
        if started.elapsed() > ACTIVATION_LIMIT || agent.vx.interrupted() {
            return Err(why).with_context(|| {
                format!(
                    "mutant {mutant} was not on within {}",
                    human(ACTIVATION_LIMIT)
                )
            });
        }
        thread::sleep(ACTIVATION_PAUSE);
    }
}
