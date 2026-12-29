//! The real backend: a cluster reached through Virtax's own Rust SDK.
//!
//! The SDK is asynchronous and the runner is not, so each operation is one
//! `block_on` here. Everything mutfork asks of a cluster is in the SDK: nothing
//! is left to the `vx` program.

use std::fmt;
use std::future;
use std::time::{Duration, Instant};

use ::virtax::{
    ApiKey, Arrival, Bytes, Client, DiskState, Ended, Exec as SdkExec, MachineId, Member, Net,
    PointState, RemoveDisks, Size, Typed, UsesService, Written,
};
use anyhow::Context;
use tokio::runtime::{self, Runtime};
use tokio::signal::unix::{SignalKind, signal};
use tokio::sync::watch;
use tokio::time;
use tokio_stream::StreamExt;

use crate::virtax::{
    Boot, Error, Exec, ExecOutput, Exit, Fork, GuestCall, Kind, Resource, Result, Unanswered,
    Virtax, Why,
};

/// The tag on everything mutfork makes, which `list` finds it by.
const TAG: &str = "mutfork";
/// The net device every machine has. A fork's must be named as its source's.
const NET: &str = "eth0";
/// How long an ordinary call may take. The SDK itself waits for ever, for
/// example for a machine whose worker cannot start it.
const CALL_LIMIT: Duration = Duration::from_secs(120);
/// How long fetching and unpacking an image may take.
const IMAGE_LIMIT: Duration = Duration::from_secs(15 * 60);
/// How much longer than its own timeout an exec may take to report back.
const EXEC_GRACE: Duration = Duration::from_secs(30);
/// How long a refusal for the current state is tried again. A worker may need a
/// moment to let a disk go.
const CONFLICT_LIMIT: Duration = Duration::from_secs(10);
const CONFLICT_PAUSE: Duration = Duration::from_millis(100);
/// How long after the first signal another one is still the same request to stop:
/// `timeout` and some CI systems send it to a program and to its group.
const SAME_REQUEST: Duration = Duration::from_secs(1);
/// How much of each of a command's two outputs is kept: its end. One that prints
/// without an end would otherwise use up this computer's memory.
const KEPT: usize = 4 << 20;
/// What a shell adds to a signal's number for the exit code of what it ended.
const SIGNALLED: i32 = 128;

/// A cluster reached through its control API.
pub struct SdkVirtax {
    runtime: Runtime,
    client: Client,
    interrupted: watch::Sender<bool>,
    unanswered: Unanswered,
}

/// What an interrupt means for a call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Interrupt {
    /// It is not begun any more, but goes on to its end once it is: whoever
    /// dropped it half way would not know whether there is something to remove.
    BeforeOnly,
    /// It is given up at once. It only waits, and makes nothing.
    AtAnyTime,
    /// It is part of tidying up.
    Never,
}

impl From<::virtax::Error> for Why {
    fn from(error: ::virtax::Error) -> Self {
        Self::Api(Box::new(error))
    }
}

impl SdkVirtax {
    /// Connects to this API with this key. One left out is read from
    /// `VIRTAX_API` or `VIRTAX_API_KEY`.
    ///
    /// # Errors
    ///
    /// Fails when there is no address or it, or the key, cannot be one. A key
    /// that the cluster does not know shows on the first call.
    pub fn connect(api: Option<&str>, key: Option<&str>) -> anyhow::Result<Self> {
        let mut connecting = Client::builder();
        if let Some(api) = api {
            let api = api.parse();
            connecting = connecting.api(api.context("the API's address cannot be used")?);
        }
        if let Some(key) = key {
            // Not with the key in the message.
            let key: Result<ApiKey, _> = key.parse();
            connecting = connecting.proof(key.ok().context("the API key is not one of Virtax's")?);
        }
        let runtime = runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()?;
        let client = runtime
            .block_on(async { connecting.await })
            .context("cannot use the cluster's API")?;
        Ok(Self {
            runtime,
            client,
            interrupted: watch::Sender::new(false),
            unanswered: Unanswered::default(),
        })
    }

    /// The release of Virtax that the cluster runs.
    ///
    /// # Errors
    ///
    /// Fails when the cluster does not answer or does not know the key.
    pub fn version(&self) -> Result<String> {
        let doing = "ask the cluster for its version".to_owned();
        self.ask(doing, CALL_LIMIT, Interrupt::AtAnyTime, async || {
            Ok(self.client.version().await?.build.to_string())
        })
    }

    /// Makes Ctrl-C and SIGTERM end the run in order, with all it made removed.
    /// A second one ends mutfork on the spot.
    ///
    /// # Errors
    ///
    /// Fails when the system does not let signals be handled.
    pub fn stop_on_signals(&self) -> anyhow::Result<()> {
        let _in_runtime = self.runtime.enter();
        let mut interrupt = signal(SignalKind::interrupt())?;
        let mut terminate = signal(SignalKind::terminate())?;
        let interrupted = self.interrupted.clone();
        self.runtime.spawn(async move {
            let mut first = None;
            loop {
                tokio::select! {
                    _ = interrupt.recv() => {}
                    _ = terminate.recv() => {}
                }
                if is_asked_again(&mut first, Instant::now()) {
                    std::process::exit(130);
                }
                if !interrupted.send_replace(true) {
                    eprintln!(
                        "stopping, and removing what this run made; once more to leave it there"
                    );
                }
            }
        });
        Ok(())
    }

    /// Does one thing on the cluster, for at most `limit`. After a refusal for
    /// the current state nothing was made or changed, so it is asked again.
    fn ask<T>(
        &self,
        doing: String,
        limit: Duration,
        interrupt: Interrupt,
        mut ask: impl AsyncFnMut() -> Result<T, Why>,
    ) -> Result<T> {
        let mut interrupted = self.interrupted.subscribe();
        if interrupt != Interrupt::Never && *interrupted.borrow() {
            return Err(Error::new(doing, Why::Interrupted));
        }
        let started = Instant::now();
        let patient = async {
            loop {
                match ask().await {
                    Err(Why::Api(error))
                        if matches!(*error, ::virtax::Error::Conflict(_))
                            && started.elapsed() < CONFLICT_LIMIT =>
                    {
                        time::sleep(CONFLICT_PAUSE).await;
                    }
                    answer => return answer,
                }
            }
        };
        let stopped = async {
            // The sender is part of `self`, so this ends only with an interrupt.
            if interrupt != Interrupt::AtAnyTime
                || interrupted.wait_for(|stop| *stop).await.is_err()
            {
                future::pending::<()>().await;
            }
        };
        let answer = self.runtime.block_on(async {
            tokio::select! {
                answer = time::timeout(limit, patient) => {
                    answer.unwrap_or(Err(Why::TimedOut(limit)))
                }
                () = stopped => Err(Why::Interrupted),
            }
        });
        answer.map_err(|why| Error::new(doing, why))
    }

    /// Makes one thing on the cluster, and keeps in mind that it may still appear
    /// if there is no answer.
    fn make<T>(
        &self,
        (kind, name): (Kind, &str),
        doing: String,
        ask: impl AsyncFnMut() -> Result<T, Why>,
    ) -> Result<T> {
        let made = self.ask(doing, CALL_LIMIT, Interrupt::BeforeOnly, ask);
        self.unanswered.note(kind, name, made)
    }
}

/// Whether a signal to stop is a second request, and not the first one once more.
fn is_asked_again(first: &mut Option<Instant>, now: Instant) -> bool {
    now.duration_since(*first.get_or_insert(now)) > SAME_REQUEST
}

impl fmt::Debug for SdkVirtax {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Not the client, which carries the key.
        f.debug_struct("SdkVirtax").finish_non_exhaustive()
    }
}

/// The machine, if it runs.
fn arrived(arrival: Arrival) -> Result<String, Why> {
    match arrival {
        Arrival::Arrived(machine) => Ok(machine.id.to_string()),
        Arrival::CalledOff { machine, why, .. } => Err(Why::Failed(format!(
            "{} was not started: {why}",
            machine.id
        ))),
        Arrival::Overtaken(machine) => Err(Why::Failed(format!(
            "somebody else wants {} to be {}",
            machine.id, machine.wanted
        ))),
    }
}

fn ready(disk: &::virtax::Disk) -> Result<(), Why> {
    match &disk.state {
        DiskState::Failed { why } => Err(Why::Failed(why.clone())),
        _ => Ok(()),
    }
}

/// Adds to what a command has written, and forgets the start of too much.
fn keep(written: &mut Vec<u8>, more: &[u8]) {
    written.extend(more);
    // Not every time, which would move it all for each piece.
    if written.len() > 2 * KEPT {
        written.drain(..written.len() - KEPT);
    }
}

/// Virtax 0.1.25 says `kill` of a command, and `KILL` in its documentation.
fn is_kill(signal: &str) -> bool {
    let signal = signal.to_ascii_uppercase();
    signal.strip_prefix("SIG").unwrap_or(&signal) == "KILL"
}

/// How a command ended. One that outlives its timeout is killed by the machine.
fn exit(ended: &Ended, late: bool) -> Exit {
    match ended {
        Ended::Code(code) => Exit::Code(*code),
        Ended::Signal(name) if late && is_kill(name) => Exit::TimedOut,
        Ended::Signal(_) => Exit::Code(SIGNALLED),
    }
}

/// Reads memory as it is written in `mutfork.toml`: `2G`, `512M`, or bytes.
fn memory(text: &str) -> Result<Bytes, Why> {
    let split = text.find(|c: char| !c.is_ascii_digit());
    let (count, unit) = text.split_at(split.unwrap_or(text.len()));
    let unit = match unit {
        "" => 1,
        "K" | "KiB" => 1 << 10,
        "M" | "MiB" => 1 << 20,
        "G" | "GiB" => 1 << 30,
        "T" | "TiB" => 1 << 40,
        _ => 0,
    };
    let bytes = count.parse::<u64>().ok();
    match bytes.and_then(|count| count.checked_mul(unit)) {
        Some(bytes) if bytes > 0 => Ok(Bytes::new(bytes)),
        _ => Err(Why::Failed(format!(
            "`{text}` is no memory size, such as 2G"
        ))),
    }
}

impl Virtax for SdkVirtax {
    fn create_network(&self, name: &str) -> Result<String> {
        let doing = format!("create network {name}");
        self.make((Kind::Network, name), doing, async || {
            let network = self.client.networks().create().name(name).tag(TAG).await?;
            Ok(network.id.to_string())
        })
    }

    fn create_disk_from_image(&self, name: &str, image: &str) -> Result<String> {
        let doing = format!("make disk {name} from {image}");
        let disk = self.make((Kind::Disk, name), doing.clone(), async || {
            let made = self.client.disks().from_image(image).name(name).tag(TAG);
            Ok(made.await?.id)
        })?;
        self.ask(doing, IMAGE_LIMIT, Interrupt::AtAnyTime, async || {
            ready(&self.client.disk(&disk).ready().await?)
        })?;
        Ok(disk.to_string())
    }

    fn copy_disk(&self, name: &str, disk: &str) -> Result<String> {
        let doing = format!("copy disk {disk} as {name}");
        self.make((Kind::Disk, name), doing, async || {
            let copy = self.client.disk(disk).copy().name(name).tag(TAG);
            let copy = copy.wait().await?;
            ready(&copy)?;
            Ok(copy.id.to_string())
        })
    }

    fn create_machine(&self, boot: &Boot) -> Result<String> {
        let doing = format!("start machine {}", boot.name);
        self.make((Kind::Machine, boot.name), doing, async || {
            let size = Size::new(boot.cpus, memory(boot.memory)?);
            let mut machine = self
                .client
                .machines()
                .create_oci(boot.disk, size)
                .name(boot.name)
                .tag(TAG)
                .net(Net::new(NET, boot.network))
                // In place of what the image runs. The machine would stop when
                // this ended.
                .command(["sleep"])
                .args(["infinity"]);
            if let Some(service) = boot.service {
                machine = machine.service(UsesService::new(service));
            }
            arrived(machine.wait().await?)
        })
    }

    fn capture(&self, name: &str, machine: &str) -> Result<String> {
        let doing = format!("capture {machine} as {name}");
        self.make((Kind::Point, name), doing, async || {
            let capture = self.client.machine(machine).capture().name(name).tag(TAG);
            // Taken for certain only once it is ready: until then a worker may
            // still try again, and catch the machine at a later moment.
            let point = capture.wait().await?;
            match point.state {
                PointState::Failed { why } => Err(Why::Failed(why)),
                _ => Ok(point.id.to_string()),
            }
        })
    }

    fn point_boot_disk(&self, point: &str) -> Result<String> {
        let doing = format!("find the boot disk of {point}");
        self.ask(doing, CALL_LIMIT, Interrupt::AtAnyTime, async || {
            let found = self.client.point(point).get().await?;
            let disk = found.disk("boot").map(ToString::to_string);
            disk.ok_or_else(|| Why::Failed("it has none".to_owned()))
        })
    }

    fn fork_machine(&self, fork: &Fork) -> Result<String> {
        let doing = format!("fork {} as {}", fork.point, fork.name);
        self.make((Kind::Machine, fork.name), doing, async || {
            let machines = self.client.machines();
            let machine = machines
                .create_from_point(fork.point, fork.disk)
                .name(fork.name)
                .tag(TAG)
                .net(Net::new(NET, fork.network));
            arrived(machine.wait().await?)
        })
    }

    fn exec(&self, exec: &Exec) -> Result<ExecOutput> {
        let timeout = Duration::from_secs(exec.timeout.as_secs().max(1));
        let doing = format!("run `{}` in {}", exec.command, exec.machine);
        let limit = timeout + EXEC_GRACE;
        self.ask(doing, limit, Interrupt::AtAnyTime, async || {
            let command = SdkExec::new(["sh", "-c", exec.command])
                .cwd(exec.cwd)
                .timeout(timeout);
            let started = Instant::now();
            let machine = self.client.machine(exec.machine);
            let mut written = machine
                .exec(command, tokio_stream::once(Typed::End))
                .await?;
            let (mut output, mut errors) = (Vec::new(), Vec::new());
            let ended = loop {
                match written.next().await.transpose()? {
                    Some(Written::Output(bytes)) => keep(&mut output, &bytes),
                    Some(Written::Errors(bytes)) => keep(&mut errors, &bytes),
                    Some(Written::Exited(ended)) => break ended,
                    Some(_) => {}
                    None => return Err(Why::Failed("it broke off without an end".to_owned())),
                }
            };
            output.extend(errors);
            let mut output = String::from_utf8_lossy(&output).into_owned();
            if let Ended::Signal(name) = &ended {
                output.push_str(&format!("\nended by signal {name}\n"));
            }
            let exit = exit(&ended, started.elapsed() >= timeout);
            Ok(ExecOutput { exit, output })
        })
    }

    fn write_file(&self, machine: &str, path: &str, bytes: &[u8]) -> Result<()> {
        let doing = format!("write {path} in {machine}");
        self.ask(doing, CALL_LIMIT, Interrupt::AtAnyTime, async || {
            let bytes = tokio_stream::once(bytes.to_vec());
            let fs = self.client.machine(machine).fs();
            fs.write(path, bytes, None, None).await?;
            Ok(())
        })
    }

    fn list(&self, kind: Kind) -> Result<Vec<Resource>> {
        let doing = format!("list {}s", kind.name());
        let client = &self.client;
        let named = self.ask(doing, CALL_LIMIT, Interrupt::Never, async || {
            // Four types with the same two fields.
            macro_rules! named {
                ($list:expr) => {{
                    let found = $list.tag(TAG).await?.into_iter();
                    found.map(|one| (one.id.to_string(), one.name)).collect()
                }};
            }
            let named: Vec<(String, String)> = match kind {
                Kind::Machine => named!(client.machines().list()),
                Kind::Point => named!(client.points().list()),
                Kind::Disk => named!(client.disks().list()),
                Kind::Network => named!(client.networks().list()),
            };
            Ok(named)
        })?;
        let resource = |(id, name)| Resource { kind, id, name };
        let listed: Vec<Resource> = named.into_iter().map(resource).collect();
        self.unanswered.found(&listed);
        Ok(listed)
    }

    fn remove(&self, kind: Kind, id: &str) -> Result<()> {
        let client = &self.client;
        let doing = format!("remove {} {id}", kind.name());
        let removed = self.ask(doing, CALL_LIMIT, Interrupt::Never, async || {
            match kind {
                Kind::Machine => {
                    let machine = client.machine(MachineId::from(id));
                    // One that has stopped already refuses to stop, and can be
                    // removed.
                    if let Err(error) = machine.stop().force().wait().await
                        && !matches!(error, ::virtax::Error::Conflict(_))
                    {
                        return Err(error.into());
                    }
                    machine.remove().disks(RemoveDisks::All).await?;
                }
                Kind::Point => drop(client.point(id).remove().await?),
                Kind::Disk => drop(client.disk(id).remove().await?),
                Kind::Network => drop(client.network(id).remove().await?),
            }
            Ok(())
        });
        match removed {
            Err(error) if matches!(error.why(), Why::Api(api) if matches!(**api, ::virtax::Error::Missing(_))) => {
                Ok(())
            }
            removed => removed,
        }
    }

    fn call_guest(&self, call: &GuestCall) -> Result<Vec<u8>> {
        let doing = format!("call {} in {}", call.method, call.machine);
        self.ask(doing, call.limit, Interrupt::AtAnyTime, async || {
            let request = tokio_stream::once(call.request.to_vec());
            let machine = self.client.machine(call.machine);
            let mut answers = machine.call(call.service, call.method, request).await?;
            let answer = answers.next().await.transpose()?;
            answer.ok_or_else(|| Why::Failed("it did not answer".to_owned()))
        })
    }

    fn require_service(&self, service: &str) -> Result<()> {
        let doing = format!("look for the guest service {service}");
        self.ask(doing, CALL_LIMIT, Interrupt::AtAnyTime, async || match self
            .client
            .guest_services()
            .get(service)
            .await
        {
            Ok(_) => Ok(()),
            Err(::virtax::Error::Missing(_)) => Err(Why::Failed(format!(
                "this cluster does not have it. Add it to the cluster as guest/README.md \
                     says, or use --engine legacy, which needs no {service}"
            ))),
            Err(error) => Err(error.into()),
        })
    }

    fn most_processors(&self) -> Result<u32> {
        let doing = "look how large the workers are".to_owned();
        self.ask(doing, CALL_LIMIT, Interrupt::AtAnyTime, async || {
            let nodes = self.client.nodes().await?;
            let workers = nodes.members.iter().filter_map(|member| match member {
                Member::Worker(worker) => worker.cpus,
                _ => None,
            });
            let most = workers.max();
            most.ok_or_else(|| Why::Failed("no worker has said how many it has".to_owned()))
        })
    }

    fn unanswered(&self) -> Vec<(Kind, String)> {
        self.unanswered.all()
    }

    fn interrupted(&self) -> bool {
        *self.interrupted.borrow()
    }
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
mod tests {
    use super::*;

    const KEY: &str = "s3cret-key";

    /// A client of an address that nothing answers at. The work given to `ask`
    /// here never uses it.
    fn vx() -> SdkVirtax {
        SdkVirtax::connect(Some("192.0.2.1"), Some(KEY)).unwrap()
    }

    fn conflict() -> Why {
        let name = "eth0".to_owned();
        Why::from(::virtax::Error::Conflict(::virtax::Conflict::NameInUse {
            name,
        }))
    }

    fn long() -> Duration {
        Duration::from_secs(60)
    }

    #[test]
    fn a_refusal_for_the_current_state_is_asked_again_and_no_other() {
        let vx = vx();
        let mut asked = 0;
        let answer = vx.ask("a".into(), long(), Interrupt::BeforeOnly, async || {
            asked += 1;
            if asked < 3 {
                Err(conflict())
            } else {
                Ok(asked)
            }
        });
        assert_eq!(answer.unwrap(), 3);

        let mut asked = 0;
        let answer = vx.ask("b".into(), long(), Interrupt::BeforeOnly, async || {
            asked += 1;
            Err::<(), _>(Why::Failed("no".into()))
        });
        assert_eq!(
            (answer.unwrap_err().to_string(), asked),
            ("b: no".into(), 1)
        );
    }

    #[test]
    fn a_call_without_an_answer_ends_at_its_limit() {
        let limit = Duration::from_millis(50);
        let answer = vx().ask("wait".into(), limit, Interrupt::Never, async || {
            future::pending::<Result<(), Why>>().await
        });
        assert!(matches!(answer.unwrap_err().why(), Why::TimedOut(_)));
    }

    #[test]
    fn a_thing_asked_for_without_an_answer_may_appear_until_it_is_listed() {
        let vx = vx();
        let unavailable = Error::new("", Why::TimedOut(long()));
        let point = (Kind::Point, "p");
        assert!(
            vx.unanswered
                .note(point.0, point.1, Err::<(), _>(unavailable))
                .is_err()
        );
        let refused = vx.make((Kind::Disk, "d"), "copy".into(), async || {
            Err::<(), _>(Why::Failed("no".into()))
        });
        assert!(refused.is_err());
        let waited_for = [(Kind::Point, "p".to_owned())];
        assert_eq!(vx.unanswered(), waited_for, "a refusal is an answer");
        let listed = |kind| Resource {
            kind,
            id: "1".to_owned(),
            name: "p".to_owned(),
        };
        vx.unanswered.found(&[listed(Kind::Disk)]);
        assert_eq!(vx.unanswered(), waited_for, "this is another one");
        vx.unanswered.found(&[listed(Kind::Point)]);
        assert_eq!(vx.unanswered(), []);
    }

    #[test]
    fn an_interrupt_ends_waits_lets_what_is_begun_finish_and_never_stops_tidying() {
        let vx = vx();
        let interrupt = async || {
            vx.interrupted.send_replace(true);
            time::sleep(Duration::from_millis(50)).await;
            Ok(())
        };
        let interrupted = |answer: Result<()>| match answer {
            Ok(()) => false,
            Err(error) => matches!(error.why(), Why::Interrupted),
        };
        let making = vx.ask("make".into(), long(), Interrupt::BeforeOnly, interrupt);
        assert!(!interrupted(making), "it had begun");
        for (kind, stops) in [
            (Interrupt::BeforeOnly, true),
            (Interrupt::AtAnyTime, true),
            (Interrupt::Never, false),
        ] {
            let answer = vx.ask("later".into(), long(), kind, async || Ok(()));
            assert_eq!(interrupted(answer), stops, "{kind:?}");
        }

        vx.interrupted.send_replace(false);
        let waiting = vx.ask("wait".into(), long(), Interrupt::AtAnyTime, async || {
            vx.interrupted.send_replace(true);
            future::pending().await
        });
        assert!(interrupted(waiting));
    }

    #[test]
    fn a_signal_sent_twice_at_once_is_one_request() {
        let start = Instant::now();
        let mut first = None;
        let mut again = |millis| {
            let now = start + Duration::from_millis(millis);
            is_asked_again(&mut first, now)
        };
        assert_eq!([again(0), again(1), again(900)], [false; 3]);
        assert!(again(1100));
    }

    #[test]
    fn only_a_command_killed_at_its_timeout_has_timed_out() {
        let killed = |name: &str| Ended::Signal(name.to_owned());
        for name in ["kill", "KILL", "SIGKILL"] {
            assert_eq!(exit(&killed(name), true), Exit::TimedOut);
        }
        assert_eq!(exit(&killed("kill"), false), Exit::Code(SIGNALLED));
        assert_eq!(exit(&killed("segv"), true), Exit::Code(SIGNALLED));
        assert_eq!(exit(&Ended::Code(101), true), Exit::Code(101));
    }

    #[test]
    fn of_an_output_without_an_end_the_last_part_is_kept() {
        let mut written = Vec::new();
        for piece in 0..200_u32 {
            keep(&mut written, &piece.to_le_bytes().repeat(KEPT / 40));
            assert!(written.len() <= 2 * KEPT);
        }
        assert!(written.len() >= KEPT);
        assert!(written.ends_with(&199_u32.to_le_bytes()));
        let mut short = b"a".to_vec();
        keep(&mut short, b"b");
        assert_eq!(short, b"ab");
    }

    #[test]
    fn memory_is_read_as_people_write_it() {
        let bytes = |text| memory(text).map(Bytes::get).ok();
        assert_eq!(bytes("2G"), Some(2 << 30));
        assert_eq!(bytes("512MiB"), Some(512 << 20));
        assert_eq!(bytes("4096"), Some(4096));
        for wrong in ["", "G", "0G", "2 G", "2g", "-1G", "99999999999T"] {
            assert_eq!(bytes(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_api_key_is_not_shown() {
        assert!(!format!("{:?}", vx()).contains(KEY));
        let error = SdkVirtax::connect(Some("192.0.2.1"), Some("s3cret\nkey")).unwrap_err();
        assert!(!format!("{error:#} {error:?}").contains("s3cret"));
    }
}
