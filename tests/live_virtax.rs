//! What mutfork relies on, asked of a real cluster. Ignored unless there is one:
//! `VIRTAX_API=... VIRTAX_API_KEY=... cargo test --test live_virtax -- --ignored`
//! The cluster needs mutfork's guest service: see `guest/README.md`.

use std::time::{Duration, Instant};
use std::{process, thread};

use mutfork::runner;
use mutfork::sdk::SdkVirtax;
use mutfork::virtax::{Boot, Exec, Exit, Fork, GuestCall, Kind, Virtax};
use mutfork_guest::SERVICE;
use mutfork_guest::proto::agent::{StatusAnswer, StatusRequest};
use prost::Message;

const IMAGE: &str = "docker.io/library/alpine:3";
const FORKS: usize = 4;

/// All that one test makes, removed however it ends.
struct Run<'a> {
    vx: &'a SdkVirtax,
    name: String,
}

impl Drop for Run<'_> {
    fn drop(&mut self) {
        if let Err(error) = runner::clean(self.vx, Some(&self.name)) {
            eprintln!("{error:#}");
        }
    }
}

impl<'a> Run<'a> {
    fn new(vx: &'a SdkVirtax, name: &str) -> Self {
        let name = format!("live{name}{}", process::id());
        Self { vx, name }
    }

    fn name(&self, role: &str) -> String {
        format!("mutfork-{}-{role}", self.name)
    }

    /// A machine that does nothing, and its network.
    fn boot(&self, service: Option<&str>) -> (String, String) {
        let vx = self.vx;
        let network = vx.create_network(&self.name("net")).expect("a network");
        let disk = vx.create_disk_from_image(&self.name("boot"), IMAGE);
        let machine = vx.create_machine(&Boot {
            name: &self.name("source"),
            disk: &disk.expect("a disk"),
            network: &network,
            cpus: 1,
            memory: "256M",
            service,
        });
        (machine.expect("a machine"), network)
    }

    fn fork(&self, role: &str, point: &str, network: &str) -> String {
        let vx = self.vx;
        let name = self.name(role);
        let started = Instant::now();
        let disk = vx.point_boot_disk(point).expect("its disk");
        let found = started.elapsed();
        let disk = vx.copy_disk(&name, &disk).expect("a copy");
        let copied = started.elapsed();
        let machine = vx.fork_machine(&Fork {
            name: &name,
            point,
            disk: &disk,
            network,
        });
        let machine = machine.expect("a fork");
        println!(
            "{role}: disk found in {found:?}, copied after {copied:?}, forked after {:?}",
            started.elapsed()
        );
        machine
    }

    fn sh(&self, machine: &str, command: &str, seconds: u64) -> (Exit, String) {
        let ran = self.vx.exec(&Exec {
            machine,
            cwd: "/",
            command,
            timeout: Duration::from_secs(seconds),
        });
        let ran = ran.expect("it runs");
        (ran.exit, ran.output)
    }

    fn left(&self) -> usize {
        let named = |kind| {
            let listed = self.vx.list(kind).expect("the cluster lists");
            let ours = listed.iter().filter(|one| one.name.contains(&self.name));
            ours.count()
        };
        Kind::TEARDOWN.into_iter().map(named).sum()
    }
}

fn cluster() -> SdkVirtax {
    SdkVirtax::connect(None, None).expect("VIRTAX_API and VIRTAX_API_KEY are set")
}

#[test]
#[ignore = "needs a Virtax cluster"]
fn a_fork_goes_on_from_the_point_and_shares_nothing_after_it() {
    let vx = cluster();
    let run = Run::new(&vx, "plain");
    let (source, network) = run.boot(None);
    assert_eq!(run.sh(&source, "echo a; exit 3", 10).0, Exit::Code(3));
    let slow = Instant::now();
    let (exit, said) = run.sh(&source, "sleep 60", 1);
    assert_eq!(exit, Exit::TimedOut, "{said} after {:?}", slow.elapsed());
    assert!(slow.elapsed() < Duration::from_secs(10));
    vx.write_file(&source, "/root/a/b", b"before")
        .expect("a file");
    // Only in memory, and only in this process.
    let counting = "(i=0; while :; do i=$((i+1)); echo $i >/dev/shm/i; sleep 0.05; done) \
                    >/dev/null 2>&1 & echo $! >/dev/shm/pid; sleep 1";
    assert_eq!(run.sh(&source, counting, 10).0, Exit::Code(0));
    let point = vx.capture(&run.name("point"), &source).expect("a point");
    vx.write_file(&source, "/root/a/b", b"after")
        .expect("a file");
    for number in 0..FORKS {
        let fork = run.fork(&format!("m{number}"), &point, &network);
        assert_eq!(run.sh(&fork, "cat /root/a/b", 10).1, "before");
        let alive = "kill -0 $(cat /dev/shm/pid) && a=$(cat /dev/shm/i) && sleep 0.5 && \
                     test $(cat /dev/shm/i) -gt $a";
        assert_eq!(run.sh(&fork, alive, 10).0, Exit::Code(0));
        vx.remove(Kind::Machine, &fork).expect("it goes");
    }
    runner::clean(&vx, Some(&run.name)).expect("all of it goes");
    assert_eq!(run.left(), 0);
}

#[test]
#[ignore = "needs a Virtax cluster with mutfork's guest service"]
fn the_agent_hears_of_every_fork() {
    let vx = cluster();
    vx.require_service(SERVICE).expect("the cluster has it");
    let run = Run::new(&vx, "agent");
    let (source, network) = run.boot(Some(SERVICE));
    let status = |machine: &str| {
        let request = StatusRequest {}.encode_to_vec();
        let answer = vx.call_guest(&GuestCall {
            machine,
            service: SERVICE,
            method: "/mutfork.guest.Agent/Status",
            request: &request,
            limit: Duration::from_secs(30),
        });
        StatusAnswer::decode(&*answer.expect("the agent answers")).expect("its status")
    };
    // A machine that boots may run before its agent hears which one it is.
    let booted = (0..100).map(|_| {
        thread::sleep(Duration::from_millis(50));
        status(&source)
    });
    let booted = booted.into_iter().find(|status| !status.machine.is_empty());
    let booted = booted.expect("the agent hears which machine it is in");
    assert_eq!((booted.machine, booted.forks), (source.clone(), 0));
    for number in 0..FORKS {
        let point = run.name(&format!("point{number}"));
        let started = Instant::now();
        let point = vx.capture(&point, &source).expect("a point");
        println!("captured in {:?}", started.elapsed());
        let fork = run.fork(&format!("m{number}"), &point, &network);
        let forked = status(&fork);
        assert_eq!((forked.machine, forked.forks), (fork.clone(), 1));
        // The machine it is a fork of goes on as it was.
        assert_eq!(status(&source).forks, 0);
        vx.remove(Kind::Machine, &fork).expect("it goes");
        vx.remove(Kind::Point, &point).expect("it goes");
    }
    runner::clean(&vx, Some(&run.name)).expect("all of it goes");
    assert_eq!(run.left(), 0);
}
