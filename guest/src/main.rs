//! The guest service `mutfork`, which Virtax's init runs in every machine given it.

use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;

use anyhow::{Context, Result};
use mutfork_guest::{Agent, HOOK_SOCKET, serve};
use tokio::net::UnixListener;

// One thread: it waits nearly always, and leaves the processors to the tests.
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let init = std::env::args().next_back();
    let init = init.context("init names its socket as the last argument")?;
    let tests = listen(HOOK_SOCKET)?;
    // The tests may run as any user of the machine.
    fs::set_permissions(HOOK_SOCKET, Permissions::from_mode(0o666))?;
    serve(Agent::default(), listen(&init)?, tests).await?;
    Ok(())
}

fn listen(path: &str) -> Result<UnixListener> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != ErrorKind::NotFound => {
            return Err(error).with_context(|| format!("cannot replace {path}"));
        }
        _ => {}
    }
    UnixListener::bind(path).with_context(|| format!("cannot listen on {path}"))
}
