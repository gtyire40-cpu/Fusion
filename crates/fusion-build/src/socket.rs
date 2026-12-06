//! Unix sockets only their owner can use, created without a moment in
//! which others could connect.
//!
//! A socket bound in place gets the permissions of the umask (often
//! `0775`) until it is restricted, and a connection made in between waits
//! in the backlog to be accepted later: the permissions are checked only
//! when connecting. So the socket is bound in a new private directory
//! (`0700`), restricted to `0600` and then renamed into place, which also
//! replaces a socket left by a process that did not stop cleanly.

use std::{io, os::unix::fs::PermissionsExt, path::Path};

/// Binds a socket at `path` that only this user can connect to.
pub fn bind_private(path: &Path) -> io::Result<tokio::net::UnixListener> {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let private = tempfile::Builder::new()
        .prefix(".socket-")
        .tempdir_in(parent)?;
    let staged = private.path().join("s");
    let listener = tokio::net::UnixListener::bind(&staged)?;
    std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o600))?;
    std::fs::rename(&staged, path)?;
    Ok(listener)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn the_socket_is_private_in_place_and_replaces_a_stale_one() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("build.sock");
        // A socket left by a process that did not stop cleanly.
        drop(std::os::unix::net::UnixListener::bind(&path).expect("stale socket"));

        let listener = bind_private(&path).expect("bind");
        let mode = std::fs::metadata(&path)
            .expect("socket")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
        let client = tokio::net::UnixStream::connect(&path);
        let (accepted, connected) = tokio::join!(listener.accept(), client);
        accepted.expect("accept");
        connected.expect("connect");
        // Nothing left but the socket.
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .expect("dir")
            .flatten()
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(names, ["build.sock"]);
    }
}
