//! The real backend against a scripted `vx`: what it asks, and how it reads the answers.
#![cfg(unix)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::time::Duration;

use mutfork::virtax::{Boot, Exec, Exit, Fork, Kind, Virtax};
use mutfork::vx::VxCli;

/// A `vx` that notes its arguments, then runs `script`.
struct Scripted {
    dir: PathBuf,
    vx: VxCli,
}

impl Scripted {
    fn new(test: &str, script: &str) -> Self {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(test);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("a directory for the test");
        // Linked and not written: a program just written cannot always be run
        // while other tests start programs too ("text file busy").
        let program = dir.join("vx");
        let launcher = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/scripted-vx");
        symlink(launcher, &program).expect("the launcher is linked");
        fs::write(dir.join("script"), script).expect("the script is written");
        let vx = VxCli::new(program, Some("api.test".into()), Some("key".into()));
        Self { dir, vx }
    }

    fn read(&self, name: &str) -> String {
        fs::read_to_string(self.dir.join(name)).expect("the script wrote it")
    }

    fn exec(&self, command: &str) -> anyhow::Result<Exit> {
        let exec = Exec {
            machine: "mch_1",
            cwd: "/work",
            command,
            timeout: Duration::from_secs(1),
        };
        self.vx.exec(&exec).map(|ran| ran.exit)
    }
}

#[test]
fn asks_for_a_fork_as_the_docs_do() {
    let scripted = Scripted::new(
        "fork",
        r#"case "$*" in
        *"point get"*) echo '{"id":"pnt_1","disks":[{"name":"data","disk":"dsk_8"},{"name":"boot","disk":"dsk_9"}]}' ;;
        *) echo '{"id":"new_1"}' ;;
        esac"#,
    );
    let vx = &scripted.vx;
    let boot = Boot {
        name: "src",
        disk: "dsk_1",
        network: "net_1",
        cpus: 2,
        memory: "2G",
    };
    assert_eq!(vx.create_machine(&boot).expect("made"), "new_1");
    vx.capture("pt", "mch_1").expect("captured");
    assert_eq!(vx.point_boot_disk("pnt_1").expect("found"), "dsk_9");
    vx.copy_disk("m1", "dsk_9").expect("copied");
    let fork = Fork {
        name: "m1",
        point: "pnt_1",
        disk: "dsk_2",
        network: "net_1",
    };
    vx.fork_machine(&fork).expect("forked");
    vx.remove(Kind::Machine, "mch_2").expect("removed");

    let asked = scripted.read("asked");
    assert_eq!(
        asked.lines().collect::<Vec<_>>(),
        [
            "--json machine create dsk_1 --name src --tag mutfork --cpus 2 --memory 2G \
             --net eth0=net_1 --wait --command sleep -- infinity",
            "--json machine capture mch_1 --name pt --tag mutfork",
            "point wait new_1",
            "--json point get pnt_1",
            "--json disk copy dsk_9 --name m1 --tag mutfork",
            "disk wait new_1",
            "--json machine create dsk_2 --point pnt_1 --name m1 --tag mutfork \
             --net eth0=net_1 --wait",
            "machine stop mch_2 --force --wait",
            "machine remove mch_2 --disks all",
        ]
    );
}

#[test]
fn tells_how_a_command_ended_from_how_vx_failed() {
    let scripted = Scripted::new(
        "exec",
        r#"for last; do :; done
        case "$last" in
        slow) sleep 1.1; exit 137 ;;
        lost) echo 'error: the connection to the machine was lost' >&2; exit 125 ;;
        *) exit "$last" ;;
        esac"#,
    );
    assert_eq!(scripted.exec("0").expect("ran"), Exit::Code(0));
    assert_eq!(scripted.exec("101").expect("ran"), Exit::Code(101));
    assert_eq!(scripted.exec("slow").expect("ran"), Exit::TimedOut);
    // Killed before its time was up, so by something else, such as no memory.
    assert_eq!(scripted.exec("137").expect("ran"), Exit::Code(137));
    let error = scripted.exec("lost").expect_err("vx failed").to_string();
    assert!(
        error.contains("connection to the machine was lost"),
        "{error}"
    );
    let asked = scripted.read("asked");
    assert_eq!(
        asked.lines().next(),
        Some("machine exec mch_1 --no-terminal --cwd /work --timeout 1s -- sh -c 0")
    );
}

#[test]
fn asks_again_after_a_conflict_and_after_nothing_else() {
    let conflict = Scripted::new(
        "conflict",
        r#"[ "$(wc -l < asked)" -ge 3 ] || exit 4
        echo '{"id":"pnt_1"}'"#,
    );
    conflict.vx.remove(Kind::Point, "pnt_1").expect("removed");
    assert_eq!(conflict.read("asked").lines().count(), 3);

    let missing = Scripted::new("missing", "echo 'error: no such point' >&2; exit 3");
    let error = missing.vx.remove(Kind::Point, "pnt_1").expect_err("gone");
    assert!(
        error
            .to_string()
            .contains("exit code 3: error: no such point")
    );
    assert_eq!(missing.read("asked").lines().count(), 1);
}

#[test]
fn sends_files_on_standard_input_and_the_key_in_the_environment() {
    let scripted = Scripted::new(
        "write",
        r#"cat > received; echo "$VIRTAX_API $VIRTAX_API_KEY" > environment"#,
    );
    let vx = &scripted.vx;
    vx.write_file("mch_1", "/work/a.rs", b"fn a() {}\n")
        .expect("written");
    assert_eq!(scripted.read("received"), "fn a() {}\n");
    assert_eq!(scripted.read("environment"), "api.test key\n");
    assert_eq!(
        scripted.read("asked"),
        "machine fs write mch_1 /work/a.rs\n"
    );
}

#[test]
fn lists_from_under_the_name_of_the_kind() {
    let scripted = Scripted::new(
        "list",
        r#"echo '{"disks":[{"id":"dsk_1","name":"mutfork-a-boot"},{"id":"dsk_2"}]}'"#,
    );
    let disks = scripted.vx.list(Kind::Disk).expect("listed");
    let named: Vec<_> = disks
        .iter()
        .map(|d| (d.id.as_str(), d.name.as_str()))
        .collect();
    assert_eq!(named, [("dsk_1", "mutfork-a-boot"), ("dsk_2", "")]);
    assert_eq!(scripted.read("asked"), "--json disk list --tag mutfork\n");
}
