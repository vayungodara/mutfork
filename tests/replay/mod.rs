//! A cluster without KVM for `--engine midtest`: the in-memory one, with the real
//! agent and real processes in its machines.
//!
//! A process cannot be forked in the middle of a test, so a fork here runs the
//! tests again, on a database of its own, until they stand where the trunk was
//! captured. Then it is told that it is a fork, as Virtax tells a real one. All
//! that follows is the code of a live run.
#![allow(
    dead_code,
    reason = "some tests with this module use only a part of it"
)]

use std::any::Any;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::{self, Command as Process};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use std::{env, fs};

use anyhow::{Context, Result, bail};
use mutfork::mock::MockVirtax;
use mutfork::virtax::{
    self, Boot, Error, Exec, ExecOutput, Fork, GuestCall, Kind, Resource, Virtax, Why,
};
use mutfork_guest::proto::agent::{
    NextAnswer, NextRequest, ProceedAnswer, ProceedRequest, StartAnswer, StartRequest, StatusAnswer,
};
use mutfork_guest::{Agent, Command, Event, PROTOCOL, SERVICE};
use prost::Message;
use tokio::net::UnixListener;
use tokio::runtime::{self, Runtime};

/// How long the tests may take to reach any mutant again.
const REPLAY: Duration = Duration::from_secs(60);
/// Runs the tests in a group of their own, which is what is killed with a machine.
const IN_A_GROUP: &str =
    r#"exec setsid -w sh -c 'echo $$ >"$REPLAY_GROUP"; eval "$REPLAY_COMMAND"'"#;

/// A database that one machine has to itself. It is removed with this.
pub struct Database {
    pub address: String,
    pub kept: Box<dyn Any + Send + Sync>,
}

type Databases = dyn Fn() -> Database + Send + Sync;
/// What a fork's agent hears of the fork.
type Hook = dyn Fn(&Agent) + Send + Sync;
/// What is done when a machine is captured in the middle of its tests.
type OnCapture = dyn Fn(&Database) + Send + Sync;

pub struct Replay {
    /// Runs all commands but the tests. `pwd` has to say where a machine's files are.
    cluster: MockVirtax,
    runtime: Runtime,
    dir: PathBuf,
    /// The variable that says where a machine's database is.
    variable: &'static str,
    databases: Box<Databases>,
    hook: Box<Hook>,
    on_capture: Box<OnCapture>,
    /// What every agent says its version is.
    protocol: u32,
    machines: Mutex<BTreeMap<String, Arc<Machine>>>,
    points: Mutex<BTreeMap<String, Captured>>,
}

struct Machine {
    agent: Agent,
    /// Where its tests ask, and the number of their process group.
    socket: PathBuf,
    group: PathBuf,
    database: Database,
    started: Mutex<Option<Command>>,
}

/// The tests as they were in a machine when it was captured.
#[derive(Clone, Default)]
struct Captured {
    standing: Option<(Command, u32)>,
}

impl Drop for Machine {
    fn drop(&mut self) {
        if let Ok(group) = fs::read_to_string(&self.group) {
            // It fails when all of them have ended, which is as good.
            let _ = Process::new("kill")
                .args(["-KILL", "--", &format!("-{}", group.trim())])
                .output();
        }
    }
}

impl Drop for Replay {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn failed(doing: &str, why: impl ToString) -> Error {
    Error::new(doing, Why::Failed(why.to_string()))
}

impl Replay {
    pub fn new(
        cluster: MockVirtax,
        variable: &'static str,
        databases: impl Fn() -> Database + Send + Sync + 'static,
    ) -> Self {
        static CLUSTERS: AtomicUsize = AtomicUsize::new(0);
        let number = CLUSTERS.fetch_add(1, Ordering::Relaxed);
        // A socket's path has to be short, which one in `target` may not be.
        let dir = env::temp_dir().join(format!("mutfork-replay-{}-{number}", process::id()));
        fs::create_dir_all(&dir).expect("it is made");
        let runtime = runtime::Builder::new_multi_thread().enable_all().build();
        Self {
            cluster,
            runtime: runtime.expect("it starts"),
            dir,
            variable,
            databases: Box::new(databases),
            hook: Box::new(Agent::after_start_from_point),
            on_capture: Box::new(|_| ()),
            protocol: PROTOCOL,
            machines: Mutex::default(),
            points: Mutex::default(),
        }
    }

    /// Lets every fork's agent hear this instead of what Virtax tells it.
    #[allow(dead_code, reason = "only some of the tests with this module use it")]
    pub fn with_hook(mut self, hook: impl Fn(&Agent) + Send + Sync + 'static) -> Self {
        self.hook = Box::new(hook);
        self
    }

    /// Makes every agent one of another version.
    #[allow(dead_code, reason = "only some of the tests with this module use it")]
    pub fn with_protocol(mut self, protocol: u32) -> Self {
        self.protocol = protocol;
        self
    }

    /// Looks at the database of every machine captured in the middle of its tests,
    /// while they stand still.
    pub fn with_captures(mut self, look: impl Fn(&Database) + Send + Sync + 'static) -> Self {
        self.on_capture = Box::new(look);
        self
    }

    /// Does what Ctrl-C does to a real run.
    #[allow(dead_code, reason = "only some of the tests with this module use it")]
    pub fn interrupt(&self) {
        self.cluster.interrupt();
    }

    fn machines(&self) -> MutexGuard<'_, BTreeMap<String, Arc<Machine>>> {
        self.machines.lock().expect("lock poisoned")
    }

    fn machine(&self, id: &str) -> Result<Arc<Machine>> {
        self.machines().get(id).cloned().context("no such machine")
    }

    /// Gives a machine its agent and its database.
    fn equip(&self, id: &str) -> Result<Arc<Machine>> {
        let agent = Agent::default();
        agent.configure(id.to_owned());
        let socket = self.dir.join(format!("{id}.sock"));
        let _inside = self.runtime.enter();
        let tests = UnixListener::bind(&socket)?;
        let answering = agent.clone();
        self.runtime
            .spawn(async move { answering.answer_tests(tests).await });
        let machine = Arc::new(Machine {
            agent,
            socket,
            group: self.dir.join(format!("{id}.group")),
            database: (self.databases)(),
            started: Mutex::default(),
        });
        let made = Arc::clone(&machine);
        self.machines().insert(id.to_owned(), made);
        Ok(machine)
    }

    /// Starts the tests in a machine, with what makes them this machine's.
    fn start(&self, id: &str, machine: &Machine, command: Command) -> Result<()> {
        let place = self.cluster.exec(&Exec {
            machine: id,
            cwd: "/work",
            command: "pwd",
            timeout: REPLAY,
        })?;
        let mut here = command.clone();
        place.output.trim().clone_into(&mut here.cwd);
        let mut set = |name: &str, value: &str| {
            here.env.insert(name.to_owned(), value.into());
        };
        set("REPLAY_COMMAND", &command.command);
        set("REPLAY_GROUP", &machine.group.to_string_lossy());
        set("MUTFORK_HOOK", &machine.socket.to_string_lossy());
        set(self.variable, &machine.database.address);
        IN_A_GROUP.clone_into(&mut here.command);
        self.runtime.block_on(machine.agent.start(here))?;
        *machine.started.lock().expect("lock poisoned") = Some(command);
        Ok(())
    }

    /// Brings a fork to where the machine it is of was captured.
    fn replay(&self, id: &str, captured: Captured) -> Result<()> {
        let machine = self.equip(id)?;
        if let Some((command, wanted)) = captured.standing {
            self.start(id, &machine, command)?;
            loop {
                match self.runtime.block_on(machine.agent.next(REPLAY)).event {
                    Event::Reached(mutant) if mutant == wanted => break,
                    Event::Reached(mutant) => machine.agent.proceed(mutant)?,
                    Event::Exited(_) => bail!("the tests did not reach mutant {wanted} again"),
                    Event::Running => bail!("the tests stand still"),
                }
            }
        }
        (self.hook)(&machine.agent);
        Ok(())
    }

    fn call(&self, id: &str, method: &str, request: &[u8]) -> Result<Vec<u8>> {
        let machine = self.machine(id)?;
        let agent = &machine.agent;
        Ok(match method {
            "/mutfork.guest.Agent/Start" => {
                let request = StartRequest::decode(request)?;
                self.start(id, &machine, request.into())?;
                StartAnswer {}.encode_to_vec()
            }
            "/mutfork.guest.Agent/Next" => {
                let wait = NextRequest::decode(request)?.wait_ms;
                let wait = Duration::from_millis(wait.into());
                let next = self.runtime.block_on(agent.next(wait));
                NextAnswer::from(next).encode_to_vec()
            }
            "/mutfork.guest.Agent/Proceed" => {
                agent.proceed(ProceedRequest::decode(request)?.mutant)?;
                ProceedAnswer {}.encode_to_vec()
            }
            "/mutfork.guest.Agent/Status" => {
                let mut status = StatusAnswer::from(agent.status());
                status.protocol = self.protocol;
                status.encode_to_vec()
            }
            _ => bail!("the agent has no {method}"),
        })
    }
}

impl Virtax for Replay {
    fn create_network(&self, name: &str) -> virtax::Result<String> {
        self.cluster.create_network(name)
    }

    fn create_disk_from_image(&self, name: &str, image: &str) -> virtax::Result<String> {
        self.cluster.create_disk_from_image(name, image)
    }

    fn copy_disk(&self, name: &str, disk: &str) -> virtax::Result<String> {
        self.cluster.copy_disk(name, disk)
    }

    fn create_machine(&self, boot: &Boot) -> virtax::Result<String> {
        let id = self.cluster.create_machine(boot)?;
        if boot.service == Some(SERVICE) {
            self.equip(&id)?;
        }
        Ok(id)
    }

    fn capture(&self, name: &str, machine: &str) -> virtax::Result<String> {
        let point = self.cluster.capture(name, machine)?;
        let machine = self.machine(machine)?;
        let started = machine.started.lock().expect("lock poisoned").clone();
        let standing = started.and_then(|command| {
            // It is told of the mutant once more, as it stands there still.
            let next = machine.agent.next(Duration::ZERO);
            match self.runtime.block_on(next).event {
                Event::Reached(mutant) => Some((command, mutant)),
                _ => None,
            }
        });
        if standing.is_some() {
            (self.on_capture)(&machine.database);
        }
        let mut points = self.points.lock().expect("lock poisoned");
        points.insert(point.clone(), Captured { standing });
        Ok(point)
    }

    fn point_boot_disk(&self, point: &str) -> virtax::Result<String> {
        self.cluster.point_boot_disk(point)
    }

    fn fork_machine(&self, fork: &Fork) -> virtax::Result<String> {
        let id = self.cluster.fork_machine(fork)?;
        let points = self.points.lock().expect("lock poisoned");
        let captured = points.get(fork.point).cloned().unwrap_or_default();
        drop(points);
        self.replay(&id, captured)?;
        Ok(id)
    }

    fn exec(&self, exec: &Exec) -> virtax::Result<ExecOutput> {
        self.cluster.exec(exec)
    }

    fn write_file(&self, machine: &str, path: &str, bytes: &[u8]) -> virtax::Result<()> {
        self.cluster.write_file(machine, path, bytes)
    }

    fn list(&self, kind: Kind) -> virtax::Result<Vec<Resource>> {
        self.cluster.list(kind)
    }

    fn remove(&self, kind: Kind, id: &str) -> virtax::Result<()> {
        self.cluster.remove(kind, id)?;
        // What runs in a machine ends with it, which takes its time. Others are not
        // to wait for that: the list of them is free again before.
        let machine = self.machines().remove(id);
        drop(machine);
        Ok(())
    }

    fn call_guest(&self, call: &GuestCall) -> virtax::Result<Vec<u8>> {
        if call.service != SERVICE {
            let why = format!("no machine has {}", call.service);
            return Err(failed(call.method, why));
        }
        self.call(call.machine, call.method, call.request)
            .map_err(|error| failed(call.method, format!("{error:#}")))
    }

    fn require_service(&self, service: &str) -> virtax::Result<()> {
        match service {
            SERVICE => Ok(()),
            _ => Err(failed(service, "this cluster does not have it")),
        }
    }

    fn most_processors(&self) -> virtax::Result<u32> {
        self.cluster.most_processors()
    }

    fn unanswered(&self) -> Vec<(Kind, String)> {
        self.cluster.unanswered()
    }

    fn interrupted(&self) -> bool {
        self.cluster.interrupted()
    }

    fn unpack(&self, machine: &str, archive: &[u8], dir: &str) -> virtax::Result<()> {
        self.cluster.unpack(machine, archive, dir)
    }
}
