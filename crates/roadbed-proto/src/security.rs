use std::fs::{self, Permissions};
use std::io;
use std::os::fd::BorrowedFd;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};

/// Default socket filename inside `$XDG_RUNTIME_DIR`.
pub const SHELL_SOCKET_NAME: &str = "roadbed-shell.sock";

/// Environment variable naming the privileged shell socket.
pub const SHELL_SOCKET_ENV: &str = "ROADBED_SHELL_SOCKET";

/// Kernel-verified Unix domain peer credentials from `SO_PEERCRED`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerCredentials {
    pub pid: i32,
    pub uid: u32,
    pub gid: u32,
    pub exe_path: Option<PathBuf>,
    pub exe_name: Option<String>,
}

impl PeerCredentials {
    /// Reads `SO_PEERCRED` from a connected Unix socket file descriptor.
    pub fn from_fd(fd: BorrowedFd<'_>) -> io::Result<Self> {
        use std::os::fd::AsRawFd;

        let mut ucred = libc::ucred {
            pid: 0,
            uid: 0,
            gid: 0,
        };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut ucred as *mut libc::ucred).cast(),
                &mut len,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        if len as usize != std::mem::size_of::<libc::ucred>() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "unexpected SO_PEERCRED length",
            ));
        }

        let exe_path = if ucred.pid > 0 {
            fs::read_link(format!("/proc/{}/exe", ucred.pid)).ok()
        } else {
            None
        };
        let exe_name = exe_path
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned());

        Ok(Self {
            pid: ucred.pid,
            uid: ucred.uid,
            gid: ucred.gid,
            exe_path,
            exe_name,
        })
    }

    /// Returns true if the peer executable basename matches any entry in `allow_bins`.
    pub fn matches_allowed_bin(&self, allow_bins: &[String]) -> bool {
        let Some(name) = self.exe_name.as_deref() else {
            return false;
        };
        // Strip Linux " (deleted)" suffix only when checking exact basename match?
        // Reject deleted binaries deliberately to avoid TOCTOU execution spoofing.
        allow_bins.iter().any(|allowed| allowed == name)
    }
}

/// Trust attributes captured for a Wayland client connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientTrust {
    pub via_shell_socket: bool,
    pub peer_uid: u32,
    pub compositor_uid: u32,
    pub has_security_context: bool,
}

impl ClientTrust {
    /// Returns true if this client may see and bind privileged `zlr_*_v1` globals.
    pub fn is_privileged(&self) -> bool {
        self.via_shell_socket && self.peer_uid == self.compositor_uid && !self.has_security_context
    }
}

/// Gate evaluated by Wayland `GlobalDispatch::can_view` / `Display::create_global` filters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrivilegedClientGate {
    compositor_uid: u32,
}

impl PrivilegedClientGate {
    pub fn new(compositor_uid: u32) -> Self {
        Self { compositor_uid }
    }

    pub fn for_current_uid() -> Self {
        let uid = unsafe { libc::geteuid() };
        Self::new(uid)
    }

    pub fn compositor_uid(&self) -> u32 {
        self.compositor_uid
    }

    pub fn allows(
        &self,
        via_shell_socket: bool,
        peer_uid: u32,
        has_security_context: bool,
    ) -> bool {
        ClientTrust {
            via_shell_socket,
            peer_uid,
            compositor_uid: self.compositor_uid,
            has_security_context,
        }
        .is_privileged()
    }
}

/// Returns the current effective UID.
pub fn current_euid() -> u32 {
    unsafe { libc::geteuid() }
}

/// Binds the privileged Lamproom shell Unix listener with mode `0600`.
///
/// If a stale socket already exists at `path`, it is unlinked first. Non-socket
/// entries at `path` return an error instead of being deleted.
pub fn bind_privileged_socket(path: &Path) -> io::Result<UnixListener> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            fs::create_dir_all(parent)?;
            fs::set_permissions(parent, Permissions::from_mode(0o700))?;
        }
    }

    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.file_type().is_socket() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("refusing to replace non-socket path {}", path.display()),
                ));
            }
            fs::remove_file(path)?;
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }

    let listener = UnixListener::bind(path)?;
    fs::set_permissions(path, Permissions::from_mode(0o600))?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}
