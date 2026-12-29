//! The agent over its real sockets: these tests are init, mutfork and the tests
//! under mutation at once.

use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};
use std::{env, fs, process};

use hyper_util::rt::TokioIo;
use mutfork_guest::proto::agent::agent_client::AgentClient;
use mutfork_guest::proto::agent::next_answer::Event;
use mutfork_guest::proto::agent::{
    Exited, NextRequest, ProceedRequest, Running, StartRequest, StatusAnswer, StatusRequest,
};
use mutfork_guest::proto::init::guest_client::GuestClient;
use mutfork_guest::proto::init::{ConfigureRequest, Hook, HookRequest, Why};
use mutfork_guest::{Agent, serve};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinHandle;
use tonic::Code;
use tonic::transport::{Channel, Endpoint, Uri};

/// One machine, as far as the agent can tell.
struct Machine {
    dir: PathBuf,
    init: GuestClient<Channel>,
    mutfork: AgentClient<Channel>,
}

impl Drop for Machine {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

impl Machine {
    async fn boot(name: &str) -> Self {
        static MACHINES: AtomicUsize = AtomicUsize::new(0);
        let number = MACHINES.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("mutfork-guest-{}-{number}", process::id()));
        fs::create_dir_all(&dir).expect("it is made");
        let socket = dir.join("init.sock");
        let init = UnixListener::bind(&socket).expect("it listens");
        let tests = UnixListener::bind(dir.join("tests.sock")).expect("it listens");
        tokio::spawn(serve(Agent::default(), init, tests));
        let connect = tower::service_fn(move |_: Uri| {
            let socket = socket.clone();
            async move { UnixStream::connect(socket).await.map(TokioIo::new) }
        });
        let channel = Endpoint::from_static("http://agent")
            .connect_with_connector(connect)
            .await
            .expect("the agent is there");
        let mut machine = Self {
            dir,
            init: GuestClient::new(channel.clone()),
            mutfork: AgentClient::new(channel),
        };
        machine.configure(name).await;
        machine
    }

    async fn configure(&mut self, name: &str) {
        let request = ConfigureRequest {
            config: "null".to_owned(),
            machine: name.to_owned(),
            why: Why::Started.into(),
        };
        self.init.configure(request).await.expect("it is told");
    }

    /// What Virtax does to a machine it has started from another one's point.
    async fn become_fork(&mut self, name: &str) {
        self.configure(name).await;
        let moment = Hook::AfterStartFromPoint.into();
        let told = self.init.hook(HookRequest { moment }).await;
        assert!(told.expect("it is told").into_inner().done);
    }

    async fn start(&mut self, command: &str, hold: bool) -> Result<(), tonic::Status> {
        // This very user, who has just made the directory.
        let owner = fs::metadata(&self.dir).expect("it is there");
        let request = StartRequest {
            command: command.to_owned(),
            cwd: self.dir.display().to_string(),
            env: [("PATH", env!("PATH")), ("WORD", "from the image")]
                .map(|(name, value)| (name.to_owned(), value.as_bytes().to_vec()))
                .into(),
            uid: owner.uid(),
            gid: owner.gid(),
            hold,
        };
        self.mutfork.start(request).await.map(drop)
    }

    async fn next(&mut self, wait_ms: u32) -> Event {
        let next = self.mutfork.next(NextRequest { wait_ms }).await;
        let next = next.expect("it answers").into_inner().event;
        next.expect("there always is one")
    }

    async fn exited(&mut self) -> Exited {
        match self.next(10_000).await {
            Event::Exited(exited) => exited,
            other => panic!("it is {other:?}"),
        }
    }

    async fn proceed(&mut self, mutant: u32) -> Result<(), tonic::Status> {
        let request = ProceedRequest { mutant };
        self.mutfork.proceed(request).await.map(drop)
    }

    async fn status(&mut self) -> StatusAnswer {
        let status = self.mutfork.status(StatusRequest {}).await;
        status.expect("it answers").into_inner()
    }

    /// A test that reaches a mutant: it ends with the answer.
    async fn reach(&self, mutant: u32) -> JoinHandle<u32> {
        let mut agent = UnixStream::connect(self.dir.join("tests.sock"))
            .await
            .expect("the agent is there");
        agent
            .write_all(&mutant.to_le_bytes())
            .await
            .expect("it is asked");
        tokio::spawn(async move {
            let mut answer = [0; 4];
            agent.read_exact(&mut answer).await.expect("it answers");
            u32::from_le_bytes(answer)
        })
    }
}

/// Three threads of the tests stand still, two at mutant 5 and then one at 7.
async fn held(name: &str) -> (Machine, [JoinHandle<u32>; 3]) {
    let mut machine = Machine::boot(name).await;
    machine.start("sleep 30", true).await.expect("it starts");
    let first = machine.reach(5).await;
    assert_eq!(machine.next(10_000).await, Event::Reached(5));
    let others = [machine.reach(5).await, machine.reach(7).await];
    let [second, third] = others;
    // It says the same until something is done about it, so a lost answer is
    // no loss.
    assert_eq!(machine.next(100).await, Event::Reached(5));
    (machine, [first, second, third])
}

#[tokio::test]
async fn the_captured_machine_goes_on_unmutated_to_the_next_mutant() {
    let (mut machine, [first, second, third]) = held("mch_trunk").await;
    let refused = machine.proceed(7).await.expect_err("5 is first");
    assert_eq!(refused.code(), Code::FailedPrecondition);

    machine.proceed(5).await.expect("it goes on");
    machine.proceed(5).await.expect("once more is no failure");
    assert_eq!(first.await.expect("it is answered"), 0);
    assert_eq!(second.await.expect("it is answered"), 0);
    assert_eq!(machine.next(10_000).await, Event::Reached(7));
    machine.proceed(7).await.expect("it goes on");
    assert_eq!(third.await.expect("it is answered"), 0);

    // Past it once is past it for good, in every process of the tests.
    let again = machine.reach(5).await;
    assert_eq!(again.await.expect("it is answered"), 0);
    assert_eq!(machine.next(50).await, Event::Running(Running {}));
    let status = machine.status().await;
    assert_eq!((status.active, status.forks), (None, 0));
    assert_eq!(status.passed, [5, 7]);
}

#[tokio::test]
async fn a_fork_has_the_one_mutant_it_was_captured_for() {
    let (mut machine, waiting) = held("mch_trunk").await;
    machine.become_fork("mch_fork").await;
    // All are told which one is on, those at another mutant too: it is not theirs.
    for thread in waiting {
        assert_eq!(thread.await.expect("it is answered"), 5);
    }
    let later = machine.reach(9).await;
    assert_eq!(later.await.expect("it is answered"), 5);
    assert_eq!(machine.next(50).await, Event::Running(Running {}));

    let status = machine.status().await;
    assert_eq!(status.machine, "mch_fork");
    assert_eq!((status.active, status.forks), (Some(5), 1));
    assert_eq!(status.passed, [0; 0]);
    let refused = machine.start("true", false).await;
    refused.expect_err("nothing else is run in it");
}

#[tokio::test]
async fn a_fork_made_while_nothing_stands_still_has_no_mutant() {
    let mut machine = Machine::boot("mch_source").await;
    machine.become_fork("mch_control").await;
    let status = machine.status().await;
    assert_eq!((status.active, status.forks), (None, 1));

    // Its tests run through, and what they went past is noted.
    machine.start("sleep 0.2", false).await.expect("it starts");
    assert_eq!(machine.reach(3).await.await.expect("it is answered"), 0);
    assert_eq!(machine.exited().await.code, 0);
    assert_eq!(machine.status().await.passed, [3]);
}

#[tokio::test]
async fn mutants_reached_before_any_tests_are_noted() {
    // A build does this, when it runs code of the project itself.
    let mut machine = Machine::boot("mch_source").await;
    assert_eq!(machine.reach(4).await.await.expect("it is answered"), 0);
    assert_eq!(machine.status().await.passed, [4]);
    machine.start("true", true).await.expect("it starts");
    machine.exited().await;
    assert_eq!(machine.status().await.passed, [0; 0], "a new count");
}

#[tokio::test]
async fn a_command_ends_with_its_code_and_all_it_said() {
    let mut machine = Machine::boot("mch_source").await;
    let command = "echo \"$WORD\"; echo wrong >&2; env | wc -l; exit 7";
    machine.start(command, false).await.expect("it starts");
    let ended = machine.exited().await;
    let said = String::from_utf8(ended.output).expect("it is text");
    // `sh` adds PWD and the like, and nothing of the agent's own is there.
    assert!(said.starts_with("from the image\n"), "{said}");
    assert!(said.ends_with("wrong\n"), "{said}");
    assert_eq!(ended.code, 7);

    machine.start("kill -9 $$", false).await.expect("it starts");
    assert_eq!(machine.exited().await.code, 128 + 9);
}

#[tokio::test]
async fn a_server_left_running_does_not_hold_the_end_back() {
    let mut machine = Machine::boot("mch_source").await;
    let started = Instant::now();
    machine
        .start("sleep 20 & echo done", false)
        .await
        .expect("it starts");
    machine
        .start("true", false)
        .await
        .expect_err("one at a time");
    assert_eq!(machine.exited().await.output, b"done\n");
    assert!(started.elapsed() < Duration::from_secs(10));
}

#[tokio::test]
async fn the_end_of_a_long_output_is_kept_and_fits_in_one_answer() {
    let mut machine = Machine::boot("mch_source").await;
    let long = "yes 0123456789 | head -c 9000000; echo; echo the end";
    machine.start(long, false).await.expect("it starts");
    let output = machine.exited().await.output;
    assert!(output.ends_with(b"\nthe end\n"));
    assert_eq!(output.len(), 1 << 20);
}
