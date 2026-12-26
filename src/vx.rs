//! The real backend: drives a cluster through the `vx` command line.

use std::fmt;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use serde_json::Value;

use crate::virtax::{Boot, Exec, ExecOutput, Exit, Fork, Kind, Resource, Virtax};

/// The tag on everything mutfork makes, which `list` finds it by.
const TAG: &str = "mutfork";
/// The net device every machine has. A fork's must be named as its source's.
const NET: &str = "eth0";
/// How long an ordinary call may take. `vx` itself waits for ever, for example
/// for a machine whose worker cannot start it.
const CALL_LIMIT: Duration = Duration::from_secs(120);
/// How long fetching and unpacking an image may take.
const IMAGE_LIMIT: Duration = Duration::from_secs(15 * 60);
/// How much longer than its own timeout an exec may take to report back.
const EXEC_GRACE: Duration = Duration::from_secs(30);
/// How long a refusal for the current state (exit code 4) is tried again. A
/// worker may need a moment to let a disk go.
const CONFLICT_LIMIT: Duration = Duration::from_secs(10);
const CONFLICT_PAUSE: Duration = Duration::from_millis(100);

// Exit codes of vx: https://docs.virtax.dev/reference/vx#exit-codes
const CONFLICT: i32 = 4;
const EXEC_FAILED: i32 = 125;
/// 128 + SIGKILL, which is how a command that outlived its timeout ends.
const KILLED: i32 = 137;

/// A cluster reached through the `vx` program.
pub struct VxCli {
    program: PathBuf,
    api: Option<String>,
    api_key: Option<String>,
}

impl VxCli {
    /// Uses this `vx`. An address or key left out is whatever `vx` finds itself:
    /// `VIRTAX_API`, `VIRTAX_API_KEY` or a signed-in session.
    pub fn new(program: PathBuf, api: Option<String>, api_key: Option<String>) -> Self {
        Self {
            program,
            api,
            api_key,
        }
    }

    /// Runs `vx` once and waits for it, for at most `limit`.
    fn run(&self, args: &[&str], input: Option<&[u8]>, limit: Duration) -> Result<Ran> {
        let mut command = Command::new(&self.program);
        command.args(args);
        // The key goes in the environment: arguments are visible to every user.
        if let Some(api) = &self.api {
            command.env("VIRTAX_API", api);
        }
        if let Some(key) = &self.api_key {
            command.env("VIRTAX_API_KEY", key);
        }
        run(command, input, limit)
            .with_context(|| format!("{} {}", self.program.display(), args.join(" ")))
    }

    /// Runs a command that changes or reads the cluster, and gives its output.
    fn call(&self, args: &[&str], limit: Duration) -> Result<Vec<u8>> {
        let started = Instant::now();
        loop {
            let ran = self.run(args, None, limit)?;
            match ran.code {
                Some(0) => return Ok(ran.stdout),
                // Nothing was made or changed, so asking again is safe.
                Some(CONFLICT) if started.elapsed() < CONFLICT_LIMIT => {
                    thread::sleep(CONFLICT_PAUSE);
                }
                _ => return Err(ran.failure(args)),
            }
        }
    }

    fn json(&self, args: &[&str]) -> Result<Value> {
        // First, because words after `--` belong to the machine.
        let args = [&["--json"], args].concat();
        let answer = self.call(&args, CALL_LIMIT)?;
        serde_json::from_slice(&answer)
            .with_context(|| format!("vx {} did not answer in JSON", args.join(" ")))
    }

    /// Runs a command that makes something, and gives the new thing's id.
    fn make(&self, args: &[&str]) -> Result<String> {
        text(&self.json(args)?, "id")
    }
}

impl fmt::Debug for VxCli {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VxCli")
            .field("program", &self.program)
            .field("api", &self.api)
            .field("api_key", &self.api_key.as_ref().map(|_| "redacted"))
            .finish()
    }
}

impl Virtax for VxCli {
    fn create_network(&self, name: &str) -> Result<String> {
        self.make(&["network", "create", "--name", name, "--tag", TAG])
    }

    fn create_disk_from_image(&self, name: &str, image: &str) -> Result<String> {
        let disk = self.make(&["disk", "from-image", image, "--name", name, "--tag", TAG])?;
        self.call(&["disk", "wait", &disk], IMAGE_LIMIT)?;
        Ok(disk)
    }

    fn copy_disk(&self, name: &str, disk: &str) -> Result<String> {
        let copy = self.make(&["disk", "copy", disk, "--name", name, "--tag", TAG])?;
        self.call(&["disk", "wait", &copy], CALL_LIMIT)?;
        Ok(copy)
    }

    fn create_machine(&self, boot: &Boot) -> Result<String> {
        self.make(&[
            "machine",
            "create",
            boot.disk,
            "--name",
            boot.name,
            "--tag",
            TAG,
            "--cpus",
            &boot.cpus.to_string(),
            "--memory",
            boot.memory,
            "--net",
            &format!("{NET}={}", boot.network),
            "--wait",
            // The command replaces the image's entrypoint, and the words after
            // `--` its arguments. The machine would stop when this ended.
            "--command",
            "sleep",
            "--",
            "infinity",
        ])
    }

    fn capture(&self, name: &str, machine: &str) -> Result<String> {
        let point = self.make(&["machine", "capture", machine, "--name", name, "--tag", TAG])?;
        self.call(&["point", "wait", &point], CALL_LIMIT)?;
        Ok(point)
    }

    fn point_boot_disk(&self, point: &str) -> Result<String> {
        let answer = self.json(&["point", "get", point])?;
        let disks = answer["disks"].as_array().into_iter().flatten();
        let boot = disks
            .into_iter()
            .find(|disk| disk["name"] == "boot")
            .with_context(|| format!("point {point} has no boot disk"))?;
        text(boot, "disk")
    }

    fn fork_machine(&self, fork: &Fork) -> Result<String> {
        self.make(&[
            "machine",
            "create",
            fork.disk,
            "--point",
            fork.point,
            "--name",
            fork.name,
            "--tag",
            TAG,
            "--net",
            &format!("{NET}={}", fork.network),
            "--wait",
        ])
    }

    fn exec(&self, exec: &Exec) -> Result<ExecOutput> {
        let timeout = Duration::from_secs(exec.timeout.as_secs().max(1));
        let args = [
            "machine",
            "exec",
            exec.machine,
            "--no-terminal",
            "--cwd",
            exec.cwd,
            "--timeout",
            &format!("{}s", timeout.as_secs()),
            "--",
            "sh",
            "-c",
            exec.command,
        ];
        let started = Instant::now();
        let ran = self.run(&args, None, timeout + EXEC_GRACE)?;
        let exit = match ran.code {
            Some(KILLED) if started.elapsed() >= timeout => Exit::TimedOut,
            Some(code) if code != EXEC_FAILED => Exit::Code(code),
            _ => return Err(ran.failure(&args)),
        };
        let mut output = String::from_utf8_lossy(&ran.stdout).into_owned();
        output.push_str(&String::from_utf8_lossy(&ran.stderr));
        Ok(ExecOutput { exit, output })
    }

    fn write_file(&self, machine: &str, path: &str, bytes: &[u8]) -> Result<()> {
        let args = ["machine", "fs", "write", machine, path];
        let ran = self.run(&args, Some(bytes), CALL_LIMIT)?;
        match ran.code {
            Some(0) => Ok(()),
            _ => Err(ran.failure(&args)),
        }
    }

    fn list(&self, kind: Kind) -> Result<Vec<Resource>> {
        let answer = self.json(&[kind.name(), "list", "--tag", TAG])?;
        let key = format!("{}s", kind.name());
        let listed = answer[&key]
            .as_array()
            .with_context(|| format!("vx {} list answered without .{key}", kind.name()))?;
        listed
            .iter()
            .map(|one| {
                Ok(Resource {
                    kind,
                    id: text(one, "id")?,
                    name: one["name"].as_str().unwrap_or_default().to_owned(),
                })
            })
            .collect()
    }

    fn remove(&self, kind: Kind, id: &str) -> Result<()> {
        if kind == Kind::Machine {
            // One that has stopped already refuses to stop, and can be removed.
            self.run(
                &["machine", "stop", id, "--force", "--wait"],
                None,
                CALL_LIMIT,
            )?;
            self.call(&["machine", "remove", id, "--disks", "all"], CALL_LIMIT)?;
        } else {
            self.call(&[kind.name(), "remove", id], CALL_LIMIT)?;
        }
        Ok(())
    }
}

fn text(value: &Value, key: &str) -> Result<String> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| anyhow!("vx answered without .{key}: {value}"))
}

struct Ran {
    /// `None` when a signal ended it.
    code: Option<i32>,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Ran {
    fn failure(&self, args: &[&str]) -> anyhow::Error {
        let code = self
            .code
            .map_or("a signal".to_owned(), |code| format!("exit code {code}"));
        let said = String::from_utf8_lossy(&self.stderr);
        anyhow!("vx {} ended with {code}: {}", args.join(" "), said.trim())
    }
}

/// Runs a program to its end, and kills it when it takes longer than `limit`.
fn run(mut command: Command, input: Option<&[u8]>, limit: Duration) -> Result<Ran> {
    let mut child = command
        .stdin(input.map_or_else(Stdio::null, |_| Stdio::piped()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("cannot start it")?;
    let stdin = child.stdin.take();
    let stdout = child.stdout.take().context("it has no standard output")?;
    let stderr = child.stderr.take().context("it has no standard error")?;

    thread::scope(|scope| {
        // Each reader holds a sender until its pipe closes, so the channel is
        // disconnected exactly when the program has nothing more to say.
        let (open, closed) = mpsc::channel::<()>();
        let reader = |mut pipe: Box<dyn Read + Send>| {
            let open = open.clone();
            scope.spawn(move || {
                let _open = open;
                let mut bytes = Vec::new();
                pipe.read_to_end(&mut bytes).map(|_| bytes)
            })
        };
        let stdout = reader(Box::new(stdout));
        let stderr = reader(Box::new(stderr));
        drop(open);
        let writer = stdin
            .zip(input)
            .map(|(mut pipe, bytes)| scope.spawn(move || pipe.write_all(bytes)));

        let too_long = closed.recv_timeout(limit) == Err(RecvTimeoutError::Timeout);
        if too_long {
            child.kill().context("cannot kill it")?;
        }
        let status = child.wait()?;
        if too_long {
            bail!("gave no answer within {} s", limit.as_secs());
        }
        let ran = Ran {
            code: status.code(),
            stdout: stdout.join().expect("the reader does not panic")?,
            stderr: stderr.join().expect("the reader does not panic")?,
        };
        let sent = writer.map_or(Ok(()), |writer| {
            writer.join().expect("the writer does not panic")
        });
        // A program that failed says why itself, better than a broken pipe does.
        if status.success() {
            sent.context("cannot send it its input")?;
        }
        Ok(ran)
    })
}

#[cfg(test)]
#[expect(clippy::unwrap_used, reason = "a test fails by panicking")]
mod tests {
    use super::*;

    fn sh(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn a_program_that_hangs_is_killed_at_the_limit() {
        let started = Instant::now();
        let error = run(sh("exec sleep 30"), None, Duration::from_millis(100))
            .err()
            .unwrap();
        assert!(error.to_string().contains("no answer"), "{error}");
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn more_than_a_pipe_holds_goes_in_and_comes_out() {
        let bytes = vec![b'x'; 1 << 20];
        let ran = run(sh("cat"), Some(&bytes), Duration::from_secs(10)).unwrap();
        assert_eq!((ran.code, ran.stdout.len()), (Some(0), bytes.len()));
    }

    #[test]
    fn the_api_key_is_not_shown() {
        let vx = VxCli::new("vx".into(), None, Some("s3cret".into()));
        assert!(!format!("{vx:?}").contains("s3cret"));
    }
}
