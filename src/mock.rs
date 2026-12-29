//! An in-memory cluster for tests, with the rules of a real one that mutfork relies on.

use std::collections::BTreeMap;
use std::fmt;
use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result, ensure};

use crate::virtax::{
    self, Boot, Error, Exec, ExecOutput, Fork, GuestCall, Kind, Resource, Unanswered, Virtax, Why,
};

/// What the one worker of this cluster has.
const PROCESSORS: u32 = 8;

/// A machine's files by absolute path.
pub type Files = BTreeMap<String, Vec<u8>>;
type Guest = dyn Fn(&Files, &str) -> Result<ExecOutput> + Send + Sync;
type Fault = dyn Fn(Call, &str) -> Result<()> + Send + Sync;

/// An operation that a test can make fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    /// The point is not taken.
    Capture,
    /// The disk is not copied.
    CopyDisk,
    /// The machine is made, and its maker is not told.
    ForkMachine,
    /// The file stays as it was.
    WriteFile,
    /// The thing stays.
    Remove,
}

/// A cluster that exists only in this process.
pub struct MockVirtax {
    state: Mutex<State>,
    guest: Box<Guest>,
    fault: Box<Fault>,
    interrupted: AtomicBool,
    unanswered: Unanswered,
    /// How often disks are listed before a copy without an answer is among them.
    late: usize,
}

#[derive(Default)]
struct State {
    /// Copies without an answer: how many lists are still without each.
    late: Vec<(usize, Disk)>,
    made: u32,
    captures: usize,
    forks: usize,
    networks: BTreeMap<String, String>,
    disks: BTreeMap<String, Disk>,
    machines: BTreeMap<String, Machine>,
    points: BTreeMap<String, Point>,
}

#[derive(Clone)]
struct Disk {
    name: String,
    files: Files,
    frozen: bool,
    copy_of: Option<String>,
}

struct Machine {
    name: String,
    disk: String,
    network: String,
}

struct Point {
    name: String,
    disk: String,
}

impl MockVirtax {
    /// Makes an empty cluster. `guest` stands for every shell command run in a
    /// machine: it is given the machine's files and the command.
    pub fn new(guest: impl Fn(&Files, &str) -> Result<ExecOutput> + Send + Sync + 'static) -> Self {
        Self {
            state: Mutex::default(),
            guest: Box::new(guest),
            fault: Box::new(|_, _| Ok(())),
            interrupted: AtomicBool::new(false),
            unanswered: Unanswered::default(),
            late: usize::MAX,
        }
    }

    /// Makes a copy that got no answer, by a fault that is none, appear once the
    /// disks were listed this often. Otherwise it never does.
    pub fn with_late_copies(mut self, lists: usize) -> Self {
        self.late = lists;
        self
    }

    /// Asks `fault` before each of these calls, with the name of the thing it
    /// is about. The call fails when it says so, and panics when it does.
    pub fn with_fault(
        mut self,
        fault: impl Fn(Call, &str) -> Result<()> + Send + Sync + 'static,
    ) -> Self {
        self.fault = Box::new(fault);
        self
    }

    /// How many points were captured.
    pub fn captures(&self) -> usize {
        self.state().captures
    }

    /// How many machines were started from a point.
    pub fn forks(&self) -> usize {
        self.state().forks
    }

    /// Does what Ctrl-C does to a real run: from now on it only lists and removes.
    pub fn interrupt(&self) {
        self.interrupted.store(true, Ordering::SeqCst);
    }

    fn unless_interrupted(&self, doing: &str) -> virtax::Result<()> {
        if self.interrupted() {
            return Err(Error::new(doing, Why::Interrupted));
        }
        Ok(())
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("lock poisoned")
    }
}

impl fmt::Debug for MockVirtax {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MockVirtax").finish_non_exhaustive()
    }
}

impl State {
    fn id(&mut self, prefix: &str) -> String {
        self.made += 1;
        format!("{prefix}_{}", self.made)
    }

    fn add_disk(&mut self, disk: Disk) -> String {
        let id = self.id("dsk");
        self.disks.insert(id.clone(), disk);
        id
    }

    fn disk(&self, id: &str) -> Result<&Disk> {
        self.disks.get(id).context("no such disk")
    }

    fn disk_of(&mut self, machine: &str) -> Result<&mut Disk> {
        let machine = self.machines.get(machine).context("no such machine")?;
        self.disks.get_mut(&machine.disk).context("no such disk")
    }

    fn add_machine(&mut self, name: &str, disk: &str, network: &str) -> Result<String> {
        ensure!(!self.disk(disk)?.frozen, "the disk is frozen");
        ensure!(
            self.machines.values().all(|machine| machine.disk != disk),
            "another machine has the disk"
        );
        ensure!(self.networks.contains_key(network), "no such network");
        let id = self.id("mch");
        let machine = Machine {
            name: name.to_owned(),
            disk: disk.to_owned(),
            network: network.to_owned(),
        };
        self.machines.insert(id.clone(), machine);
        Ok(id)
    }

    fn copy(&self, name: &str, disk: &str) -> Result<Disk> {
        Ok(Disk {
            name: name.to_owned(),
            files: self.disk(disk)?.files.clone(),
            frozen: false,
            copy_of: Some(disk.to_owned()),
        })
    }

    /// Notes that the disks are listed, and makes those copies that are due.
    fn copy_late(&mut self) {
        for (lists, copy) in std::mem::take(&mut self.late) {
            match lists.checked_sub(1) {
                None => drop(self.add_disk(copy)),
                Some(lists) => self.late.push((lists, copy)),
            }
        }
    }

    fn capture(&mut self, name: &str, machine: &str) -> Result<String> {
        let frozen = Disk {
            frozen: true,
            ..self.disk_of(machine)?.clone()
        };
        let disk = self.add_disk(frozen);
        let id = self.id("pnt");
        let name = name.to_owned();
        self.points.insert(id.clone(), Point { name, disk });
        self.captures += 1;
        Ok(id)
    }

    fn fork(&mut self, fork: &Fork) -> Result<String> {
        let point = self.points.get(fork.point).context("no such point")?;
        ensure!(
            self.disk(fork.disk)?.copy_of.as_ref() == Some(&point.disk),
            "the disk is not a copy of the point's"
        );
        let id = self.add_machine(fork.name, fork.disk, fork.network)?;
        self.forks += 1;
        Ok(id)
    }

    fn remove(&mut self, kind: Kind, id: &str) -> Result<()> {
        match kind {
            Kind::Machine => {
                let machine = self.machines.remove(id).context("no such machine")?;
                self.disks.remove(&machine.disk);
            }
            Kind::Point => {
                let point = self.points.remove(id).context("no such point")?;
                self.disks.remove(&point.disk);
            }
            Kind::Disk => {
                ensure!(!self.disk(id)?.frozen, "a point holds the disk");
                ensure!(
                    self.machines.values().all(|machine| machine.disk != id),
                    "a machine has the disk"
                );
                self.disks.remove(id);
            }
            Kind::Network => {
                ensure!(
                    self.machines.values().all(|machine| machine.network != id),
                    "a machine is on the network"
                );
                self.networks.remove(id).context("no such network")?;
            }
        }
        Ok(())
    }
}

impl Virtax for MockVirtax {
    fn create_network(&self, name: &str) -> virtax::Result<String> {
        self.unless_interrupted(name)?;
        let mut state = self.state();
        let id = state.id("net");
        state.networks.insert(id.clone(), name.to_owned());
        Ok(id)
    }

    fn create_disk_from_image(&self, name: &str, _image: &str) -> virtax::Result<String> {
        self.unless_interrupted(name)?;
        Ok(self.state().add_disk(Disk {
            name: name.to_owned(),
            files: Files::new(),
            frozen: false,
            copy_of: None,
        }))
    }

    fn copy_disk(&self, name: &str, disk: &str) -> virtax::Result<String> {
        self.unless_interrupted(name)?;
        let copy = self.state().copy(name, disk)?;
        let fault = (self.fault)(Call::CopyDisk, name).map_err(Error::from);
        let mut state = self.state();
        if fault.as_ref().is_err_and(|error| !error.is_answer()) {
            state.late.push((self.late, copy.clone()));
        }
        self.unanswered.note(Kind::Disk, name, fault)?;
        Ok(state.add_disk(copy))
    }

    fn create_machine(&self, boot: &Boot) -> virtax::Result<String> {
        self.unless_interrupted(boot.name)?;
        if boot.cpus > PROCESSORS {
            let why = Why::Failed(format!("no worker has {} processors", boot.cpus));
            return Err(Error::new(boot.name, why));
        }
        let mut state = self.state();
        Ok(state.add_machine(boot.name, boot.disk, boot.network)?)
    }

    fn capture(&self, name: &str, machine: &str) -> virtax::Result<String> {
        self.unless_interrupted(name)?;
        (self.fault)(Call::Capture, name)?;
        Ok(self.state().capture(name, machine)?)
    }

    fn point_boot_disk(&self, point: &str) -> virtax::Result<String> {
        let state = self.state();
        let point = state.points.get(point).context("no such point")?;
        Ok(point.disk.clone())
    }

    fn fork_machine(&self, fork: &Fork) -> virtax::Result<String> {
        self.unless_interrupted(fork.name)?;
        // The lock is let go before the fault, whose panic would poison it.
        let id = self.state().fork(fork)?;
        (self.fault)(Call::ForkMachine, fork.name)?;
        Ok(id)
    }

    fn exec(&self, exec: &Exec) -> virtax::Result<ExecOutput> {
        self.unless_interrupted(exec.command)?;
        let files = self.state().disk_of(exec.machine)?.files.clone();
        let ran = (self.guest)(&files, exec.command)?;
        self.unless_interrupted(exec.command)?;
        Ok(ran)
    }

    fn write_file(&self, machine: &str, path: &str, bytes: &[u8]) -> virtax::Result<()> {
        self.unless_interrupted(path)?;
        (self.fault)(Call::WriteFile, path)?;
        let mut state = self.state();
        let files = &mut state.disk_of(machine)?.files;
        files.insert(path.to_owned(), bytes.to_owned());
        Ok(())
    }

    fn list(&self, kind: Kind) -> virtax::Result<Vec<Resource>> {
        let mut state = self.state();
        if kind == Kind::Disk {
            state.copy_late();
        }
        let named: Vec<(&String, &String)> = match kind {
            Kind::Machine => state.machines.iter().map(|(id, m)| (id, &m.name)).collect(),
            Kind::Point => state.points.iter().map(|(id, p)| (id, &p.name)).collect(),
            Kind::Disk => state.disks.iter().map(|(id, d)| (id, &d.name)).collect(),
            Kind::Network => state.networks.iter().collect(),
        };
        let resource = |(id, name): (&String, &String)| Resource {
            kind,
            id: id.clone(),
            name: name.clone(),
        };
        let listed: Vec<Resource> = named.into_iter().map(resource).collect();
        self.unanswered.found(&listed);
        Ok(listed)
    }

    fn remove(&self, kind: Kind, id: &str) -> virtax::Result<()> {
        let named = self.list(kind)?.into_iter().find(|one| one.id == id);
        (self.fault)(Call::Remove, &named.context("no such thing")?.name)?;
        Ok(self.state().remove(kind, id)?)
    }

    /// No machine here has a guest service: a test that needs one brings a
    /// cluster of its own, as `tests/replay` does.
    fn call_guest(&self, call: &GuestCall) -> virtax::Result<Vec<u8>> {
        let why = Why::Failed(format!("no machine has {}", call.service));
        Err(Error::new(call.method, why))
    }

    fn require_service(&self, service: &str) -> virtax::Result<()> {
        let why = Why::Failed("this cluster does not have it".to_owned());
        Err(Error::new(service, why))
    }

    fn most_processors(&self) -> virtax::Result<u32> {
        Ok(PROCESSORS)
    }

    fn unanswered(&self) -> Vec<(Kind, String)> {
        self.unanswered.all()
    }

    fn interrupted(&self) -> bool {
        self.interrupted.load(Ordering::SeqCst)
    }

    fn unpack(&self, machine: &str, archive: &[u8], dir: &str) -> virtax::Result<()> {
        let unpacked = || -> Result<Files> {
            let mut files = Files::new();
            for entry in tar::Archive::new(archive).entries()? {
                let mut entry = entry?;
                let path = format!("{}/{}", dir.trim_end_matches('/'), entry.path()?.display());
                let mut bytes = Vec::new();
                entry.read_to_end(&mut bytes)?;
                files.insert(path, bytes);
            }
            Ok(files)
        };
        self.state().disk_of(machine)?.files.extend(unpacked()?);
        Ok(())
    }
}
