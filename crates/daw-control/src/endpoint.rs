//! Where running apps listen: one socket per process in a folder only the user can open.

use std::fs::{self, DirBuilder, Permissions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use daw_core::app_config_dir;

const SOCKET_EXTENSION: &str = "sock";

pub(crate) fn default_dir() -> io::Result<PathBuf> {
    app_config_dir()
        .map(|dir| dir.join("control"))
        .ok_or_else(|| io::Error::other("no configuration folder on this system"))
}

/// Socket path for this process, with leftovers of crashed processes cleared away.
pub(crate) fn prepare(dir: &Path) -> io::Result<PathBuf> {
    DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    fs::set_permissions(dir, Permissions::from_mode(0o700))?;
    let path = dir.join(format!("{}.{SOCKET_EXTENSION}", std::process::id()));
    for (_, socket) in sockets(dir) {
        if socket == path || is_dead(&socket) {
            let _ = fs::remove_file(socket);
        }
    }
    Ok(path)
}

/// Connect to the most recently started app.
pub(crate) fn connect(dir: &Path) -> Option<UnixStream> {
    sockets(dir)
        .into_iter()
        .find_map(|(_, path)| UnixStream::connect(path).ok())
}

fn is_dead(socket: &Path) -> bool {
    UnixStream::connect(socket).is_err_and(|e| e.kind() == io::ErrorKind::ConnectionRefused)
}

/// Sockets in `dir`, newest first.
fn sockets(dir: &Path) -> Vec<(SystemTime, PathBuf)> {
    let mut found: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|e| e == SOCKET_EXTENSION))
        .filter_map(|path| Some((fs::metadata(&path).ok()?.modified().ok()?, path)))
        .collect();
    found.sort_unstable_by(|a, b| b.cmp(a));
    found
}
