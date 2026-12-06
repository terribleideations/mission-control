//! The hub's Unix socket for the channel adapter: where it is, and who may be on either end
//! (impl-notes "Hub", "The adapter's socket").
//!
//! The socket is the adapter's only credential, so both ends check the other before any HTTP:
//! - the hub accepts a connection only from a process running as the state folder's owner
//!   ([`peer_allowed`]);
//! - `mc channel` connects only if the state folder is this user's and 0700, and `hub.sock` is
//!   a socket owned by this user ([`check_path`]), and then only talks to a peer running as
//!   this user ([`peer_allowed`]). Without the peer check, an account that could replace the
//!   folder's directory entry could serve a socket of its own.

use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The adapter's socket, in the state folder.
pub const SOCKET_FILE: &str = "hub.sock";
/// Held (an exclusive `flock`) by the running hub, for its whole life.
pub const LOCK_FILE: &str = "hub.lock";

/// Where the hub listens for the adapter.
pub fn socket_path(dir: &Path) -> PathBuf {
    dir.join(SOCKET_FILE)
}

/// This process's effective uid, read as the peer credentials of a socket pair it has just
/// made (std has no `getuid`, and no libc crate is used). Needs a tokio runtime.
pub fn own_uid() -> std::io::Result<u32> {
    let (a, _b) = tokio::net::UnixStream::pair()?;
    Ok(a.peer_cred()?.uid())
}

/// What `mc channel` finds on disk before it connects.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Facts {
    pub own_uid: u32,
    pub dir_uid: u32,
    pub dir_mode: u32,
    pub sock_is_socket: bool,
    pub sock_uid: u32,
}

/// Reads [`Facts`] for a state folder. The folder is followed if it is a symlink; the socket
/// is not.
pub fn facts(dir: &Path, own_uid: u32) -> std::io::Result<Facts> {
    let d = std::fs::metadata(dir)?;
    let s = std::fs::symlink_metadata(socket_path(dir))?;
    Ok(Facts {
        own_uid,
        dir_uid: d.uid(),
        dir_mode: if d.is_dir() {
            d.permissions().mode() & 0o777
        } else {
            0
        },
        sock_is_socket: s.file_type().is_socket(),
        sock_uid: s.uid(),
    })
}

/// The adapter's checks before it connects: the folder is this user's and 0700, and the socket
/// is a socket owned by this user.
pub fn check_path(f: &Facts) -> Result<(), String> {
    if f.dir_uid != f.own_uid {
        return Err("the state folder is not owned by this user".into());
    }
    if f.dir_mode != 0o700 {
        return Err("the state folder is not a directory with mode 0700".into());
    }
    if !f.sock_is_socket {
        return Err(format!("{SOCKET_FILE} is not a socket"));
    }
    if f.sock_uid != f.own_uid {
        return Err(format!("{SOCKET_FILE} is not owned by this user"));
    }
    Ok(())
}

/// Both ends, once connected: the other process runs as the state folder's owner.
pub fn peer_allowed(owner_uid: u32, peer_uid: u32) -> bool {
    owner_uid == peer_uid
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u32 = 501;
    const OTHER: u32 = 502;

    fn good() -> Facts {
        Facts {
            own_uid: ME,
            dir_uid: ME,
            dir_mode: 0o700,
            sock_is_socket: true,
            sock_uid: ME,
        }
    }

    #[test]
    fn the_adapter_trusts_only_its_own_private_folder_and_socket() {
        assert_eq!(check_path(&good()), Ok(()));
        let cases = [
            (
                Facts {
                    dir_uid: OTHER,
                    ..good()
                },
                "folder owned by another account",
            ),
            (
                Facts {
                    dir_mode: 0o750,
                    ..good()
                },
                "folder others can enter",
            ),
            (
                Facts {
                    dir_mode: 0o755,
                    ..good()
                },
                "folder others can enter",
            ),
            (
                Facts {
                    dir_mode: 0,
                    ..good()
                },
                "not a directory",
            ),
            (
                Facts {
                    sock_is_socket: false,
                    ..good()
                },
                "not a socket",
            ),
            (
                Facts {
                    sock_uid: OTHER,
                    ..good()
                },
                "socket owned by another account",
            ),
            // Another account that owns all of it is still not this user.
            (
                Facts {
                    dir_uid: OTHER,
                    sock_uid: OTHER,
                    ..good()
                },
                "everything owned by another account",
            ),
        ];
        for (f, why) in cases {
            assert!(check_path(&f).is_err(), "{why}: {f:?}");
        }
    }

    #[test]
    fn only_the_folder_owner_may_be_on_the_other_end() {
        assert!(peer_allowed(ME, ME));
        assert!(!peer_allowed(ME, OTHER));
        assert!(!peer_allowed(ME, 0), "not even root");
    }

    #[tokio::test]
    async fn own_uid_matches_a_file_this_process_creates() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("f");
        std::fs::write(&p, "x").unwrap();
        assert_eq!(own_uid().unwrap(), std::fs::metadata(&p).unwrap().uid());
    }
}
