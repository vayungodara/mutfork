//! Calls to the agent in a machine, which is the guest service in `guest/`.

use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::{Context, Result, ensure};
use mutfork_guest::SERVICE;
use mutfork_guest::proto::agent::{
    NextAnswer, NextRequest, ProceedAnswer, ProceedRequest, StartAnswer, StartRequest,
    StatusAnswer, StatusRequest, next_answer::Event,
};
use prost::Message;

use crate::virtax::{Exec, Exit, Virtax};

/// How long one call waits for something to happen. Longer waits are many calls,
/// so that none is as long as a connection may last.
const WAIT: Duration = Duration::from_secs(10);

/// The agent of one machine.
#[derive(Clone, Copy)]
pub(crate) struct Agent<'a> {
    pub vx: &'a dyn Virtax,
    pub machine: &'a str,
}

/// How the tests ended.
pub(crate) struct Exited {
    pub code: i32,
    pub output: String,
}

/// What happened to the tests.
pub(crate) enum Happened {
    Nothing,
    /// They stand still where this mutant would first make a difference.
    Reached(usize),
    Exited(Exited),
}

/// Who runs the tests, and with which environment: the same as any command that
/// Virtax runs in the machine, not the agent's own.
#[derive(Clone)]
pub(crate) struct Identity {
    uid: u32,
    gid: u32,
    env: Vec<(String, String)>,
}

impl Identity {
    /// Looks it up in a running machine.
    pub fn of(vx: &dyn Virtax, machine: &str, cwd: &str) -> Result<Self> {
        let ran = vx.exec(&Exec {
            machine,
            cwd,
            command: "id -u && id -g && env -0",
            timeout: Duration::from_secs(30),
        })?;
        let unreadable = || format!("cannot tell the machine's environment: {}", ran.output);
        ensure!(ran.exit == Exit::Code(0), unreadable());
        let mut parts = ran.output.splitn(3, '\n');
        let mut number = || parts.next()?.trim().parse().ok();
        let (uid, gid) = number().zip(number()).with_context(unreadable)?;
        let env = parts.next().unwrap_or_default().split('\0');
        let env = env.filter_map(|one| one.split_once('='));
        let env = env.map(|(name, value)| (name.to_owned(), value.to_owned()));
        let env = env.collect();
        Ok(Self { uid, gid, env })
    }
}

/// Whether the tests stop at each mutant they reach for the first time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Hold,
    RunThrough,
}

impl Agent<'_> {
    fn call<A: Message + Default>(&self, method: &str, request: &impl Message) -> Result<A> {
        let path = format!("/mutfork.guest.Agent/{method}");
        let request = request.encode_to_vec();
        let answer = self.vx.call_guest(self.machine, SERVICE, &path, request)?;
        A::decode(&*answer).with_context(|| format!("the agent's answer to {method} is no answer"))
    }

    pub fn start(&self, command: &str, cwd: &str, who: &Identity, mode: Mode) -> Result<()> {
        let env = who.env.iter();
        let env = env.map(|(name, value)| (name.clone(), value.clone().into_bytes()));
        let request = StartRequest {
            command: command.to_owned(),
            cwd: cwd.to_owned(),
            env: env.collect(),
            uid: who.uid,
            gid: who.gid,
            hold: mode == Mode::Hold,
        };
        self.call("Start", &request).map(|StartAnswer {}| ())
    }

    /// Waits for what happens next, for at most `limit` and not much over 10 s.
    pub fn next(&self, limit: Duration) -> Result<Happened> {
        let wait_ms = u32::try_from(limit.min(WAIT).as_millis()).expect("10 s fit");
        let answer: NextAnswer = self.call("Next", &NextRequest { wait_ms })?;
        Ok(match answer.event.context("the agent says nothing")? {
            Event::Running(_) => Happened::Nothing,
            Event::Reached(mutant) => Happened::Reached(usize::try_from(mutant)?),
            Event::Exited(exited) => Happened::Exited(Exited {
                code: exited.code,
                output: String::from_utf8_lossy(&exited.output).into_owned(),
            }),
        })
    }

    pub fn proceed(&self, mutant: usize) -> Result<()> {
        let mutant = u32::try_from(mutant)?;
        let request = ProceedRequest { mutant };
        self.call("Proceed", &request).map(|ProceedAnswer {}| ())
    }

    pub fn status(&self) -> Result<StatusAnswer> {
        self.call("Status", &StatusRequest {})
    }

    /// The mutants gone past unmutated so far.
    pub fn passed(&self) -> Result<BTreeSet<usize>> {
        let passed = self.status()?.passed;
        Ok(passed.into_iter().map(|one| one as usize).collect())
    }
}
