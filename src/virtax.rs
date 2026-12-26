//! The Virtax operations mutfork needs, as a trait with a real and a mock backend.

use std::time::Duration;

use anyhow::{Result, ensure};

/// A kind of thing that exists on the cluster and must be removed again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Machine,
    Point,
    Disk,
    Network,
}

impl Kind {
    /// Every kind, in the order they can be removed: users before what they use.
    pub const TEARDOWN: [Self; 4] = [Self::Machine, Self::Point, Self::Disk, Self::Network];

    /// The kind's name, as `vx` spells its command group.
    pub fn name(self) -> &'static str {
        match self {
            Self::Machine => "machine",
            Self::Point => "point",
            Self::Disk => "disk",
            Self::Network => "network",
        }
    }
}

/// One listed thing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resource {
    pub kind: Kind,
    pub id: String,
    pub name: String,
}

/// A machine booted from an image disk.
#[derive(Clone, Copy, Debug)]
pub struct Boot<'a> {
    pub name: &'a str,
    pub disk: &'a str,
    pub network: &'a str,
    pub cpus: u32,
    /// Memory in `vx` notation, such as `2G`.
    pub memory: &'a str,
}

/// A machine that carries on from a point.
#[derive(Clone, Copy, Debug)]
pub struct Fork<'a> {
    pub name: &'a str,
    pub point: &'a str,
    /// A copy of the point's boot disk, for this fork alone.
    pub disk: &'a str,
    pub network: &'a str,
}

/// A shell command to run inside a machine.
#[derive(Clone, Copy, Debug)]
pub struct Exec<'a> {
    pub machine: &'a str,
    pub cwd: &'a str,
    pub command: &'a str,
    /// Whole seconds count; the command is killed after them.
    pub timeout: Duration,
}

/// How a command inside a machine ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    TimedOut,
}

/// What a command inside a machine did.
#[derive(Clone, Debug)]
pub struct ExecOutput {
    pub exit: Exit,
    /// Standard output followed by standard error.
    pub output: String,
}

/// A Virtax cluster.
///
/// Every operation returns once its result is usable: disks and points are
/// ready, machines run. An `Err` means the cluster failed, never that a command
/// inside a machine did.
pub trait Virtax: Sync {
    fn create_network(&self, name: &str) -> Result<String>;
    fn create_disk_from_image(&self, name: &str, image: &str) -> Result<String>;
    fn copy_disk(&self, name: &str, disk: &str) -> Result<String>;
    /// Boots a machine that idles until commands are run in it.
    fn create_machine(&self, boot: &Boot) -> Result<String>;
    fn capture(&self, name: &str, machine: &str) -> Result<String>;
    /// The point's frozen boot disk, which each fork needs a copy of.
    fn point_boot_disk(&self, point: &str) -> Result<String>;
    fn fork_machine(&self, fork: &Fork) -> Result<String>;
    fn exec(&self, exec: &Exec) -> Result<ExecOutput>;
    fn write_file(&self, machine: &str, path: &str, bytes: &[u8]) -> Result<()>;
    /// Everything of this kind that mutfork made, in any run.
    fn list(&self, kind: Kind) -> Result<Vec<Resource>>;
    /// Removes one thing. A machine is stopped first, and its disks go with it.
    fn remove(&self, kind: Kind, id: &str) -> Result<()>;

    /// Unpacks a tar archive into a directory of the machine.
    fn unpack(&self, machine: &str, archive: &[u8], dir: &str) -> Result<()> {
        const ARCHIVE: &str = "/tmp/mutfork.tar";
        self.write_file(machine, ARCHIVE, archive)?;
        let ran = self.exec(&Exec {
            machine,
            cwd: "/",
            command: &format!("mkdir -p {dir} && tar -xf {ARCHIVE} -C {dir} && rm {ARCHIVE}"),
            timeout: Duration::from_secs(300),
        })?;
        ensure!(
            ran.exit == Exit::Code(0),
            "unpacking the project in the machine failed: {}",
            ran.output
        );
        Ok(())
    }
}
