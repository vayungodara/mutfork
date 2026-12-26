//! An in-memory cluster for tests, with the rules of a real one that mutfork relies on.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Mutex, MutexGuard};

use anyhow::{Context, Result, ensure};

use crate::virtax::{Boot, Exec, ExecOutput, Fork, Kind, Resource, Virtax};

/// A machine's files by absolute path.
pub type Files = BTreeMap<String, Vec<u8>>;
type Guest = dyn Fn(&Files, &str) -> Result<ExecOutput> + Send + Sync;
type Fault = dyn Fn(Call, &str) -> Result<()> + Send + Sync;

/// An operation that a test can make fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    /// The disk is not copied.
    CopyDisk,
    /// The machine is made, and its maker is not told.
    ForkMachine,
    /// The thing stays.
    Remove,
}

/// A cluster that exists only in this process.
pub struct MockVirtax {
    state: Mutex<State>,
    guest: Box<Guest>,
    fault: Box<Fault>,
}

#[derive(Default)]
struct State {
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
        }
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
}

impl Virtax for MockVirtax {
    fn create_network(&self, name: &str) -> Result<String> {
        let mut state = self.state();
        let id = state.id("net");
        state.networks.insert(id.clone(), name.to_owned());
        Ok(id)
    }

    fn create_disk_from_image(&self, name: &str, _image: &str) -> Result<String> {
        Ok(self.state().add_disk(Disk {
            name: name.to_owned(),
            files: Files::new(),
            frozen: false,
            copy_of: None,
        }))
    }

    fn copy_disk(&self, name: &str, disk: &str) -> Result<String> {
        (self.fault)(Call::CopyDisk, name)?;
        let mut state = self.state();
        let copy = Disk {
            name: name.to_owned(),
            files: state.disk(disk)?.files.clone(),
            frozen: false,
            copy_of: Some(disk.to_owned()),
        };
        Ok(state.add_disk(copy))
    }

    fn create_machine(&self, boot: &Boot) -> Result<String> {
        self.state().add_machine(boot.name, boot.disk, boot.network)
    }

    fn capture(&self, name: &str, machine: &str) -> Result<String> {
        let mut state = self.state();
        let frozen = Disk {
            frozen: true,
            ..state.disk_of(machine)?.clone()
        };
        let disk = state.add_disk(frozen);
        let id = state.id("pnt");
        let name = name.to_owned();
        state.points.insert(id.clone(), Point { name, disk });
        state.captures += 1;
        Ok(id)
    }

    fn point_boot_disk(&self, point: &str) -> Result<String> {
        let state = self.state();
        let point = state.points.get(point).context("no such point")?;
        Ok(point.disk.clone())
    }

    fn fork_machine(&self, fork: &Fork) -> Result<String> {
        let mut state = self.state();
        let point = state.points.get(fork.point).context("no such point")?;
        ensure!(
            state.disk(fork.disk)?.copy_of.as_ref() == Some(&point.disk),
            "the disk is not a copy of the point's"
        );
        let id = state.add_machine(fork.name, fork.disk, fork.network)?;
        state.forks += 1;
        // Not under the lock, which a panic would poison.
        drop(state);
        (self.fault)(Call::ForkMachine, fork.name)?;
        Ok(id)
    }

    fn exec(&self, exec: &Exec) -> Result<ExecOutput> {
        let files = self.state().disk_of(exec.machine)?.files.clone();
        (self.guest)(&files, exec.command)
    }

    fn write_file(&self, machine: &str, path: &str, bytes: &[u8]) -> Result<()> {
        let mut state = self.state();
        let files = &mut state.disk_of(machine)?.files;
        files.insert(path.to_owned(), bytes.to_owned());
        Ok(())
    }

    fn list(&self, kind: Kind) -> Result<Vec<Resource>> {
        let state = self.state();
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
        Ok(named.into_iter().map(resource).collect())
    }

    fn remove(&self, kind: Kind, id: &str) -> Result<()> {
        let named = self.list(kind)?.into_iter().find(|one| one.id == id);
        (self.fault)(Call::Remove, &named.context("no such thing")?.name)?;
        let mut state = self.state();
        match kind {
            Kind::Machine => {
                let machine = state.machines.remove(id).context("no such machine")?;
                state.disks.remove(&machine.disk);
            }
            Kind::Point => {
                let point = state.points.remove(id).context("no such point")?;
                state.disks.remove(&point.disk);
            }
            Kind::Disk => {
                ensure!(!state.disk(id)?.frozen, "a point holds the disk");
                ensure!(
                    state.machines.values().all(|machine| machine.disk != id),
                    "a machine has the disk"
                );
                state.disks.remove(id);
            }
            Kind::Network => {
                ensure!(
                    state.machines.values().all(|machine| machine.network != id),
                    "a machine is on the network"
                );
                state.networks.remove(id).context("no such network")?;
            }
        }
        Ok(())
    }

    fn unpack(&self, machine: &str, archive: &[u8], dir: &str) -> Result<()> {
        for entry in tar::Archive::new(archive).entries()? {
            let mut entry = entry?;
            let path = format!("{dir}/{}", entry.path()?.display());
            let mut bytes = Vec::new();
            std::io::Read::read_to_end(&mut entry, &mut bytes)?;
            self.write_file(machine, &path, &bytes)?;
        }
        Ok(())
    }
}
