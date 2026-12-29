//! Calls to the agent in a machine, which is the guest service in `guest/`.

use std::collections::BTreeSet;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use mutfork_guest::proto::agent::{
    NextAnswer, NextRequest, ProceedAnswer, ProceedRequest, StartAnswer, StartRequest,
    StatusAnswer, StatusRequest, next_answer::Event,
};
use mutfork_guest::{PROTOCOL, SERVICE};
use prost::Message;

use crate::runner::{Config, tail};
use crate::virtax::{Exec, Exit, GuestCall, Virtax};

/// How long one call waits for something to happen. Longer waits are many calls,
/// so that none is as long as a connection may last.
const WAIT: Duration = Duration::from_secs(10);
/// How long any other call may take. It only has to get to the machine and back.
const CALL_LIMIT: Duration = Duration::from_secs(120);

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

/// What a test of this run writes when it cannot ask the agent. Its random id keeps the
/// project's own output from being taken for it.
pub(crate) fn cry(run: &str) -> String {
    format!("mutfork {run}: the agent of this VM does not answer")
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
    fn call<A>(&self, method: &str, request: &impl Message, limit: Duration) -> Result<A>
    where
        A: Message + Default,
    {
        let answer = self.vx.call_guest(&GuestCall {
            machine: self.machine,
            service: SERVICE,
            method: &format!("/mutfork.guest.Agent/{method}"),
            request: &request.encode_to_vec(),
            limit,
        })?;
        A::decode(&*answer).with_context(|| format!("the agent's answer to {method} is no answer"))
    }

    pub fn start(&self, config: &Config, cwd: &str, who: &Identity, mode: Mode) -> Result<()> {
        let env = who.env.iter();
        let env = env.map(|(name, value)| (name.clone(), value.clone().into_bytes()));
        let request = StartRequest {
            command: config.test.clone(),
            cwd: cwd.to_owned(),
            env: env.collect(),
            uid: who.uid,
            gid: who.gid,
            hold: mode == Mode::Hold,
            cry: cry(&config.run),
        };
        self.call("Start", &request, CALL_LIMIT)
            .map(|StartAnswer {}| ())
    }

    /// Waits for what happens next, for at most `limit` and not much over 10 s, and
    /// gives how long the tests have run until then.
    pub fn next(&self, limit: Duration) -> Result<(Happened, Duration)> {
        // Not 0 for what is left of a millisecond, which would ask again at once.
        let wait_ms = u32::try_from(limit.min(WAIT).as_millis()).expect("10 s fit");
        let request = NextRequest {
            wait_ms: wait_ms.max(1),
        };
        let answer: NextAnswer = self.call("Next", &request, WAIT + CALL_LIMIT)?;
        let happened = match answer.event.context("the agent says nothing")? {
            Event::Running(_) => Happened::Nothing,
            Event::Reached(mutant) => Happened::Reached(usize::try_from(mutant)?),
            Event::Exited(exited) => Happened::Exited(Exited {
                code: exited.code,
                output: String::from_utf8_lossy(&exited.output).into_owned(),
            }),
        };
        if answer.broken {
            let said = match &happened {
                Happened::Exited(exited) => tail(&exited.output),
                _ => String::new(),
            };
            bail!("a test could not ask the agent which mutant to be, and gave up:\n{said}");
        }
        Ok((happened, Duration::from_millis(answer.ran_ms)))
    }

    pub fn proceed(&self, mutant: usize) -> Result<()> {
        let mutant = u32::try_from(mutant)?;
        let request = ProceedRequest { mutant };
        self.call("Proceed", &request, CALL_LIMIT)
            .map(|ProceedAnswer {}| ())
    }

    pub fn status(&self, limit: Duration) -> Result<StatusAnswer> {
        self.call("Status", &StatusRequest {}, limit)
    }

    /// Fails when the cluster has the agent of another mutfork: what that one leaves
    /// out would be taken for 0, and for no.
    pub fn check(&self) -> Result<()> {
        let protocol = self.status(CALL_LIMIT)?.protocol;
        ensure!(
            protocol == PROTOCOL,
            "the cluster's guest service `{SERVICE}` speaks version {protocol}, and this mutfork \
             {PROTOCOL}: install the one from this mutfork's guest/, as its README.md says"
        );
        Ok(())
    }

    /// The mutants gone past unmutated so far.
    pub fn passed(&self) -> Result<BTreeSet<usize>> {
        let passed = self.status(CALL_LIMIT)?.passed;
        Ok(passed.into_iter().map(|one| one as usize).collect())
    }
}
