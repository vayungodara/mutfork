//! The Virtax operations mutfork needs, as a trait with a real and a mock backend.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Mutex;
use std::time::Duration;

/// Why the cluster did not do what it was asked.
#[derive(Debug)]
pub struct Error {
    /// What was being done, such as `copy disk mutfork-r1-m2`.
    doing: String,
    why: Why,
}

/// The kinds of failure that mutfork tells apart.
#[derive(Debug)]
#[non_exhaustive]
pub enum Why {
    /// The control API refused, or could not be reached.
    Api(Box<::virtax::Error>),
    /// There was no answer in this time. It may have been done all the same.
    TimedOut(Duration),
    /// mutfork was asked to stop, so it did not wait for the end.
    Interrupted,
    /// Anything else, in words: a machine that did not start, a point that
    /// could not be kept, a guest service that said no.
    Failed(String),
}

impl Error {
    pub fn new(doing: impl Into<String>, why: Why) -> Self {
        Self {
            doing: doing.into(),
            why,
        }
    }

    pub fn why(&self) -> &Why {
        &self.why
    }

    /// Whether the cluster has said no. If it has not, it may still do what it was
    /// asked, and at any later time.
    pub fn is_answer(&self) -> bool {
        use ::virtax::Error::{Transport, Unavailable};
        match &self.why {
            Why::Api(error) => !matches!(**error, Transport(_) | Unavailable(_)),
            Why::TimedOut(_) => false,
            Why::Interrupted | Why::Failed(_) => true,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if !self.doing.is_empty() {
            write!(f, "{}: ", self.doing)?;
        }
        match &self.why {
            Why::Api(error) => match error.class() {
                Some(class) => write!(f, "{class}: {error}"),
                None => write!(f, "{error}"),
            },
            Why::TimedOut(limit) => write!(f, "no answer within {} s", limit.as_secs()),
            Why::Interrupted => f.write_str("interrupted"),
            Why::Failed(why) => f.write_str(why),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.why {
            Why::Api(error) => error.source(),
            _ => None,
        }
    }
}

/// For the parts of a backend that are not the cluster's own calls.
impl From<anyhow::Error> for Error {
    fn from(error: anyhow::Error) -> Self {
        error
            .downcast()
            .unwrap_or_else(|error| Self::new("", Why::Failed(format!("{error:#}"))))
    }
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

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

    /// The kind's name, as Virtax spells it.
    pub fn name(self) -> &'static str {
        match self {
            Self::Machine => "machine",
            Self::Point => "point",
            Self::Disk => "disk",
            Self::Network => "network",
        }
    }
}

/// The things that a cluster was asked to make without an answer, until a list
/// has them. Each may still appear.
#[derive(Debug, Default)]
pub struct Unanswered(Mutex<BTreeSet<(Kind, String)>>);

impl Unanswered {
    /// Notes the thing if this is no answer.
    pub fn note<T>(&self, kind: Kind, name: &str, made: Result<T>) -> Result<T> {
        if made.as_ref().is_err_and(|error| !error.is_answer()) {
            let mut all = self.0.lock().expect("lock poisoned");
            all.insert((kind, name.to_owned()));
        }
        made
    }

    /// Strikes off what is there, and so can be removed.
    pub fn found(&self, listed: &[Resource]) {
        let mut all = self.0.lock().expect("lock poisoned");
        all.retain(|(kind, name)| {
            let there = |one: &Resource| one.kind == *kind && one.name == *name;
            !listed.iter().any(there)
        });
    }

    /// The names of those that have not appeared, each with its kind.
    pub fn names(&self) -> Vec<String> {
        let all = self.0.lock().expect("lock poisoned");
        let names = all
            .iter()
            .map(|(kind, name)| format!("{} {name}", kind.name()));
        names.collect()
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
    /// Memory, such as `2G` or `512M`.
    pub memory: &'a str,
    /// The guest service to run in it, which its forks take over.
    pub service: Option<&'a str>,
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
    /// Whole seconds count, and at least one; the command is killed after them.
    pub timeout: Duration,
}

/// One operation of a guest service, to call in a machine.
#[derive(Clone, Copy, Debug)]
pub struct GuestCall<'a> {
    pub machine: &'a str,
    pub service: &'a str,
    /// Such as `/package.Service/Method`.
    pub method: &'a str,
    /// The encoded message.
    pub request: &'a [u8],
    /// How long to wait for the answer.
    pub limit: Duration,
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
/// inside a machine did. A call that made something and failed may leave it
/// there, so whoever calls removes by name what it has no id of.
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
    /// It is no failure when the thing is gone already.
    fn remove(&self, kind: Kind, id: &str) -> Result<()>;
    /// Calls a guest service, and gives the encoded answer.
    fn call_guest(&self, call: &GuestCall) -> Result<Vec<u8>>;
    /// Fails, saying how to add it, when machines cannot be given this service.
    fn require_service(&self, service: &str) -> Result<()>;
    /// How many processors a machine can have at most: those of the largest worker.
    fn most_processors(&self) -> Result<u32>;

    /// The things that were asked for without an answer and that no list has had
    /// since: each may still appear, and is in nobody's way until then.
    fn unanswered(&self) -> Vec<String> {
        Vec::new()
    }

    /// Whether mutfork was asked to stop. Nothing new is begun from then on, and
    /// only listing and removing still work.
    fn interrupted(&self) -> bool {
        false
    }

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
        if ran.exit != Exit::Code(0) {
            let doing = "unpack the project in the machine";
            return Err(Error::new(doing, Why::Failed(ran.output)));
        }
        Ok(())
    }
}
