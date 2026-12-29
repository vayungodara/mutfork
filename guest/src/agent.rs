//! The state of one machine's tests, and what every fork of it changes in that.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::process::ExitStatusExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{oneshot, watch};
use tokio::time;

use crate::UNANSWERED;

/// What the tests are told when no mutant is on. The numbers of mutants start at 1.
const UNMUTATED: u32 = 0;
/// How much of each of the two outputs is kept: its end, where it says what
/// failed. Both together fit in one message of gRPC.
const KEPT: usize = 1 << 20;
/// How long a finished command's output is waited for. What it left running,
/// such as a server, may hold its pipes open for ever.
const DRAIN: Duration = Duration::from_millis(500);
/// What a shell adds to a signal's number for the exit code of what it ended.
const SIGNALLED: i32 = 128;

/// One machine's agent. A clone is the same agent.
#[derive(Clone, Default)]
pub struct Agent {
    state: Arc<Mutex<State>>,
    /// Told of every change that `next` may be waiting for.
    changed: watch::Sender<()>,
}

#[derive(Default)]
struct State {
    machine: String,
    forks: u32,
    run: Run,
    /// Whether the tests stop at a mutant they reach for the first time.
    hold: bool,
    /// The one mutant that is on. It stays on until the machine is removed.
    active: Option<u32>,
    /// The mutants gone past unmutated. None of them can be switched on any more
    /// in this machine or a fork of it: the tests would be half mutated.
    passed: BTreeSet<u32>,
    /// Tests that stand still, and the mutant each has reached.
    waiting: VecDeque<(u32, oneshot::Sender<u32>)>,
    /// The mutant that mutfork was told of. A fork made now is a fork for it.
    offered: Option<u32>,
    /// How long the tests have run, but for the time since `running`.
    ran: Duration,
    /// Since when they do, or `None` while any of them stands still. So a capture,
    /// and whatever a fork's clock does after it, is never in between.
    running: Option<Instant>,
    /// What a test leaves that could not ask here.
    unanswered: Option<PathBuf>,
    /// Whether one has written so.
    cried: Arc<AtomicBool>,
}

impl State {
    /// Goes on counting how long the tests run, if they do.
    fn count(&mut self) {
        self.ran = self.ran();
        let run = matches!(self.run, Run::Going) && self.waiting.is_empty();
        self.running = run.then(Instant::now);
    }

    fn ran(&self) -> Duration {
        self.ran + self.running.map_or(Duration::ZERO, |since| since.elapsed())
    }
}

#[derive(Default)]
enum Run {
    #[default]
    None,
    Going,
    Over(Exited),
}

/// A command to run the tests with.
#[derive(Clone, Debug, Default)]
pub struct Command {
    /// Run by `sh -c`.
    pub command: String,
    pub cwd: String,
    /// All of its environment.
    pub env: BTreeMap<String, Vec<u8>>,
    /// The user and group to run it as; the agent's own unless given.
    pub user: Option<(u32, u32)>,
    /// Whether it stops at each mutant it reaches for the first time.
    pub hold: bool,
    /// What a test writes that could not ask here, and nothing else.
    pub cry: String,
}

/// How the tests ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exited {
    pub code: i32,
    /// The end of the output, then the end of the errors.
    pub output: Vec<u8>,
}

/// What happened next.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    /// Nothing yet.
    Running,
    /// The tests stand still at this mutant.
    Reached(u32),
    Exited(Exited),
}

/// What happened, and what the tests came to so far.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Next {
    pub event: Event,
    /// How long the tests have run, in this machine and those it is a fork of, but
    /// for the time that any of them stood still at a mutant.
    pub ran: Duration,
    /// Whether a test could not ask which mutant to be, and gave up. Then nothing
    /// that the tests do says anything about any mutant.
    pub broken: bool,
}

/// What the agent knows of its machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub machine: String,
    pub forks: u32,
    pub active: Option<u32>,
    pub passed: Vec<u32>,
    pub ran: Duration,
}

/// Why the agent did not do something, in words. Nothing has changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refused(String);

impl fmt::Display for Refused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

impl fmt::Debug for Agent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Agent").field(&self.status()).finish()
    }
}

impl Agent {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().expect("lock poisoned")
    }

    /// Virtax says which machine this is. It says so again in every fork.
    pub fn configure(&self, machine: String) {
        self.state().machine = machine;
    }

    /// Virtax says that this machine has just been started from a point: it is a
    /// fork, and everything else in it still believes to be the machine that was
    /// captured. The mutant it was captured for is switched on for good, and all
    /// tests that stand still go on, with that one mutant or with none.
    pub fn after_start_from_point(&self) {
        let mut state = self.state();
        state.forks += 1;
        if let Some(mutant) = state.offered.take() {
            state.active = Some(mutant);
            for (_, waiting) in state.waiting.drain(..) {
                // One that has died meanwhile needs no answer.
                let _ = waiting.send(mutant);
            }
            state.count();
        }
    }

    /// Starts the tests.
    ///
    /// # Errors
    ///
    /// Refuses while others run, and in a machine that has a mutant on.
    pub async fn start(&self, command: Command) -> Result<(), Refused> {
        let mut state = self.state();
        if let Run::Going = state.run {
            return Err(Refused("a command runs already".to_owned()));
        }
        if state.active.is_some() {
            return Err(Refused("a mutant is on in this machine".to_owned()));
        }
        // What earlier tests left, and before these can leave their own.
        if let Some(mark) = &state.unanswered {
            let _ = fs::remove_dir(mark);
        }
        let mut child = tokio::process::Command::new("sh");
        child
            .args(["-c", &command.command])
            .current_dir(&command.cwd)
            .env_clear()
            .envs(
                command
                    .env
                    .into_iter()
                    .map(|(name, value)| (name, OsString::from_vec(value))),
            )
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some((user, group)) = command.user {
            child.uid(user).gid(group);
        }
        let mut child = child
            .spawn()
            .map_err(|error| Refused(format!("cannot run sh in {}: {error}", command.cwd)))?;
        state.cried = Arc::default();
        let heard = || Cry {
            words: command.cry.clone().into_bytes(),
            before: Vec::new(),
            heard: Arc::clone(&state.cried),
        };
        // Errors may go where the output does.
        let output = Tail::of(child.stdout.take().expect("it is piped"), heard());
        let errors = Tail::of(child.stderr.take().expect("it is piped"), heard());
        state.run = Run::Going;
        state.hold = command.hold;
        state.passed.clear();
        state.offered = None;
        state.running = None;
        state.ran = Duration::ZERO;
        state.count();
        drop(state);

        let agent = self.clone();
        tokio::spawn(async move {
            let ended = child.wait().await;
            {
                let mut state = agent.state();
                state.ran = state.ran();
                state.running = None;
            }
            let mut said = output.end().await;
            said.extend(errors.end().await);
            let code = code(ended);
            agent.state().run = Run::Over(Exited { code, output: said });
            agent.changed.send_replace(());
        });
        Ok(())
    }

    /// Waits for what happens next, and no longer than this. It says the same
    /// again until something is done about it.
    pub async fn next(&self, wait: Duration) -> Next {
        let mut changed = self.changed.subscribe();
        let happened = async {
            loop {
                if let Some(event) = self.event() {
                    return event;
                }
                // The sender is part of `self`, so there is always another one.
                let _ = changed.changed().await;
            }
        };
        let event = time::timeout(wait, happened).await;
        let event = event.unwrap_or(Event::Running);
        let state = self.state();
        let mark = state.unanswered.as_ref();
        // One that cannot be looked for may be there.
        let is_marked = mark.is_some_and(|mark| mark.try_exists().unwrap_or(true));
        Next {
            event,
            broken: is_marked || state.cried.load(Ordering::SeqCst),
            ran: state.ran(),
        }
    }

    fn event(&self) -> Option<Event> {
        let mut state = self.state();
        if let Run::Over(exited) = &state.run {
            return Some(Event::Exited(exited.clone()));
        }
        if state.offered.is_none() {
            state.offered = state.waiting.front().map(|(mutant, _)| *mutant);
        }
        state.offered.map(Event::Reached)
    }

    /// Lets the tests go on, unmutated, past the mutant they were said to have reached.
    ///
    /// # Errors
    ///
    /// Refuses for any other mutant: the tests do not stand still at it.
    pub fn proceed(&self, mutant: u32) -> Result<(), Refused> {
        let mut state = self.state();
        if state.passed.contains(&mutant) {
            return Ok(());
        }
        if state.offered != Some(mutant) {
            let offered = state.offered;
            return Err(Refused(format!(
                "the tests stand at {offered:?}, not at mutant {mutant}"
            )));
        }
        state.offered = None;
        state.passed.insert(mutant);
        let (here, others): (VecDeque<_>, _) = state
            .waiting
            .drain(..)
            .partition(|(reached, _)| *reached == mutant);
        state.waiting = others;
        for (_, waiting) in here {
            let _ = waiting.send(UNMUTATED);
        }
        state.count();
        Ok(())
    }

    pub fn status(&self) -> Status {
        let state = self.state();
        Status {
            machine: state.machine.clone(),
            forks: state.forks,
            active: state.active,
            passed: state.passed.iter().copied().collect(),
            ran: state.ran(),
        }
    }

    /// Answers the tests that ask on this socket whether to be a mutant.
    ///
    /// # Errors
    ///
    /// Fails when the socket does.
    pub async fn answer_tests(&self, socket: UnixListener) -> io::Result<()> {
        if let Some(path) = socket.local_addr()?.as_pathname() {
            let mut mark = path.as_os_str().to_owned();
            mark.push(UNANSWERED);
            self.state().unanswered = Some(mark.into());
        }
        loop {
            let (test, _) = socket.accept().await?;
            let agent = self.clone();
            // It ends with an error when the test dies, which is all it can do.
            tokio::spawn(async move { agent.answer(test).await });
        }
    }

    /// One test asks once: four bytes with the mutant it has reached, and four
    /// back with the one that is on.
    async fn answer(&self, mut test: UnixStream) -> io::Result<()> {
        let mut mutant = [0; 4];
        test.read_exact(&mut mutant).await?;
        let on = self.reach(u32::from_le_bytes(mutant));
        // Dropped only with the agent itself.
        let on = on.await.map_err(io::Error::other)?;
        test.write_all(&on.to_le_bytes()).await
    }

    fn reach(&self, mutant: u32) -> oneshot::Receiver<u32> {
        let (answer, answered) = oneshot::channel();
        let mut state = self.state();
        let known = match state.active {
            Some(active) => Some(active),
            None if !state.hold || state.passed.contains(&mutant) => {
                state.passed.insert(mutant);
                Some(UNMUTATED)
            }
            None => None,
        };
        match known {
            Some(on) => drop(answer.send(on)),
            None => {
                state.waiting.push_back((mutant, answer));
                state.count();
                self.changed.send_replace(());
            }
        }
        answered
    }
}

fn code(ended: io::Result<ExitStatus>) -> i32 {
    match ended {
        Ok(status) => status
            .code()
            .unwrap_or_else(|| SIGNALLED + status.signal().unwrap_or_default()),
        Err(_) => SIGNALLED,
    }
}

/// Listens for some words in all that a command writes, of which only the end is kept.
struct Cry {
    words: Vec<u8>,
    /// The end of what was heard: the words may come in two parts.
    before: Vec<u8>,
    heard: Arc<AtomicBool>,
}

impl Cry {
    fn listen(&mut self, more: &[u8]) {
        let length = self.words.len();
        if length == 0 {
            return;
        }
        self.before.extend(more);
        if self.before.windows(length).any(|part| part == self.words) {
            self.heard.store(true, Ordering::SeqCst);
        }
        let old = self.before.len().saturating_sub(length - 1);
        self.before.drain(..old);
    }
}

/// The end of what a command writes, read as it writes it.
struct Tail {
    kept: Arc<Mutex<Vec<u8>>>,
    reader: tokio::task::JoinHandle<()>,
}

impl Tail {
    fn of(mut pipe: impl AsyncRead + Unpin + Send + 'static, mut cry: Cry) -> Self {
        let kept = Arc::new(Mutex::new(Vec::new()));
        let reader = tokio::spawn({
            let kept = Arc::clone(&kept);
            async move {
                let mut chunk = vec![0; 16 << 10];
                while let Ok(1..) = pipe.read(&mut chunk).await.inspect(|read| {
                    cry.listen(&chunk[..*read]);
                    let mut kept = kept.lock().expect("lock poisoned");
                    kept.extend(&chunk[..*read]);
                    // Not every time, which would move it all for each chunk.
                    if kept.len() > 2 * KEPT {
                        let old = kept.len() - KEPT;
                        kept.drain(..old);
                    }
                }) {}
            }
        });
        Self { kept, reader }
    }

    async fn end(self) -> Vec<u8> {
        let _ = time::timeout(DRAIN, self.reader).await;
        let mut kept = std::mem::take(&mut *self.kept.lock().expect("lock poisoned"));
        let old = kept.len().saturating_sub(KEPT);
        kept.drain(..old);
        kept
    }
}
