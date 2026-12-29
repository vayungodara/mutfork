//! The guest service `mutfork`, which Virtax's init runs in every machine given it.

use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::Path;

use anyhow::{Context, Result, bail};
use mutfork_guest::{Agent, HOOK_SOCKET, serve};
use tokio::net::UnixListener;

// One thread: it waits nearly always, and leaves the processors to the tests.
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let init = std::env::args().skip(1).last();
    let init = init.context("Virtax's init names its socket as the last argument")?;
    let init = listen(&init)?;
    // The tests may run as any user of the machine. They ask here, and leave a
    // mark beside the socket when they cannot.
    let shared = Path::new(HOOK_SOCKET).parent().unwrap_or(Path::new("/"));
    fs::create_dir_all(shared)?;
    fs::set_permissions(shared, Permissions::from_mode(0o1777))?;
    let tests = listen(HOOK_SOCKET)?;
    fs::set_permissions(HOOK_SOCKET, Permissions::from_mode(0o666))?;
    serve(Agent::default(), init, tests).await?;
    Ok(())
}

/// Listens on a socket at this path, in place of one that was there. Anything
/// else there stays, and is a failure.
fn listen(path: &str) -> Result<UnixListener> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_socket() => {
            fs::remove_file(path).with_context(|| format!("cannot replace {path}"))?;
        }
        Ok(_) => bail!("{path} is there already, and is no socket"),
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("cannot look at {path}")),
    }
    UnixListener::bind(path).with_context(|| format!("cannot listen on {path}"))
}
