//! Trusted Attention overlay plane, hardware-only input grab, and privacy redaction.

pub mod privacy;

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use privacy::{CaptureTarget, PrivacyEngine, RedactionMode, WindowScreenRect};

/// Generates a 6-character lowercase hex nonce from `/dev/urandom`.
fn generate_nonce() -> String {
    let mut bytes = [0u8; 3];
    let mut file = File::open("/dev/urandom").expect("failed to open /dev/urandom");
    file.read_exact(&mut bytes)
        .expect("failed to read randomness from /dev/urandom");
    format!("{:02x}{:02x}{:02x}", bytes[0], bytes[1], bytes[2])
}

/// Resolves an allowlist entry to an absolute executable path.
///
/// Bare names without `/` resolve strictly under `/usr/bin/<name>` so a
/// same-UID binary placed in `/tmp/<name>` can never satisfy the allowlist.
fn normalize_allowed_bin(entry: &str) -> PathBuf {
    let raw = if entry.starts_with('/') {
        PathBuf::from(entry)
    } else {
        Path::new("/usr/bin").join(entry)
    };
    fs::canonicalize(&raw).unwrap_or(raw)
}

/// Kernel-resolved executable identity obtained by stat-ing `/proc/<pid>/exe`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExeIdentity {
    pub path: PathBuf,
    pub dev: u64,
    pub ino: u64,
    pub uid: u32,
    pub mode: u32,
    pub is_file: bool,
}

impl ExeIdentity {
    /// Captures identity metadata for a path on the current mount namespace.
    pub fn from_path(path: &Path) -> Option<Self> {
        let meta = fs::metadata(path).ok()?;
        Some(Self {
            path: path.to_path_buf(),
            dev: meta.dev(),
            ino: meta.ino(),
            uid: meta.uid(),
            mode: meta.mode(),
            is_file: meta.is_file(),
        })
    }
}

/// Verifies `peer` refers to a non-deleted, regular file whose `(dev, ino)`
/// matches an allowlisted host executable (preventing mount-namespace bind spoofs).
fn verify_trusted_exe(
    peer: &ExeIdentity,
    allow_bins: &HashSet<PathBuf>,
    require_root_owned: bool,
) -> Result<PathBuf, TrustError> {
    let raw_s = peer.path.to_string_lossy();
    if !peer.path.is_absolute() || raw_s.ends_with(" (deleted)") || !peer.is_file {
        return Err(TrustError::UnauthorizedClient(raw_s.into_owned()));
    }
    if require_root_owned && (peer.uid != 0 || (peer.mode & 0o022) != 0) {
        return Err(TrustError::UnauthorizedClient(raw_s.into_owned()));
    }
    let canon = fs::canonicalize(&peer.path)
        .map_err(|_| TrustError::UnauthorizedClient(raw_s.into_owned()))?;
    if !allow_bins.contains(&canon) {
        return Err(TrustError::UnauthorizedClient(canon.display().to_string()));
    }
    let host_meta = fs::metadata(&canon)
        .map_err(|_| TrustError::UnauthorizedClient(canon.display().to_string()))?;
    if !host_meta.is_file() {
        return Err(TrustError::UnauthorizedClient(canon.display().to_string()));
    }
    if require_root_owned && (host_meta.uid() != 0 || (host_meta.mode() & 0o022) != 0) {
        return Err(TrustError::UnauthorizedClient(canon.display().to_string()));
    }
    if peer.dev != host_meta.dev() || peer.ino != host_meta.ino() {
        return Err(TrustError::UnauthorizedClient(canon.display().to_string()));
    }
    Ok(canon)
}

/// Active Trusted Attention session holding the exclusive hardware input grab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustSession {
    pub surface_id: u64,
    pub client_bin: String,
    pub reason: String,
    pub nonce: String,
}

/// Error returned when a Trusted Attention grab request is rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustError {
    Disabled,
    UnauthorizedClient(String),
    AlreadyActive(String),
}

/// Manages the compositor-enforced Trusted Attention plane above `Layer::Overlay`.
#[derive(Debug, Clone)]
pub struct TrustEngine {
    pub enabled: bool,
    pub block_virtual_input: bool,
    pub exclude_from_capture: bool,
    pub dim_color: String,
    allow_bins: HashSet<PathBuf>,
    require_root_owned: bool,
    active: Option<TrustSession>,
    blocked_synthetic_inputs: u64,
}

impl Default for TrustEngine {
    fn default() -> Self {
        Self::new(
            true,
            true,
            true,
            vec![
                String::from("/usr/bin/broker-dialog"),
                String::from("/usr/bin/credential-broker"),
                String::from("/usr/bin/depot-polkit"),
                String::from("/usr/bin/lamproom-polkit"),
            ],
            String::from("#2e3440cc"),
        )
    }
}

impl TrustEngine {
    pub fn new(
        enabled: bool,
        block_virtual_input: bool,
        exclude_from_capture: bool,
        allow_bins: Vec<String>,
        dim_color: String,
    ) -> Self {
        Self {
            enabled,
            block_virtual_input,
            exclude_from_capture,
            dim_color,
            allow_bins: allow_bins
                .into_iter()
                .map(|entry| normalize_allowed_bin(&entry))
                .collect(),
            require_root_owned: true,
            active: None,
            blocked_synthetic_inputs: 0,
        }
    }

    pub fn set_allow_bins(&mut self, allow_bins: Vec<String>) {
        self.allow_bins = allow_bins
            .into_iter()
            .map(|entry| normalize_allowed_bin(&entry))
            .collect();
    }

    /// Relaxes root-ownership check for in-process compositor tests running as a normal user.
    pub fn set_require_root_owned_for_tests(&mut self, require: bool) {
        self.require_root_owned = require;
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    pub fn active_session(&self) -> Option<&TrustSession> {
        self.active.as_ref()
    }

    pub fn blocked_synthetic_inputs(&self) -> u64 {
        self.blocked_synthetic_inputs
    }

    /// Starts an exclusive Trusted Attention grab after verifying full canonical
    /// executable path, regular-file status, root ownership, `(dev, ino)` match
    /// against the host filesystem, and allowlist membership.
    pub fn begin_session(
        &mut self,
        surface_id: u64,
        client_exe: Option<&ExeIdentity>,
        reason: String,
    ) -> Result<TrustSession, TrustError> {
        if !self.enabled {
            return Err(TrustError::Disabled);
        }
        let Some(exe) = client_exe else {
            return Err(TrustError::UnauthorizedClient(String::from("<unknown>")));
        };
        let canon = verify_trusted_exe(exe, &self.allow_bins, self.require_root_owned)?;
        if let Some(existing) = &self.active {
            if existing.surface_id != surface_id {
                return Err(TrustError::AlreadyActive(existing.client_bin.clone()));
            }
            return Ok(existing.clone());
        }
        let session = TrustSession {
            surface_id,
            client_bin: canon.display().to_string(),
            reason,
            nonce: generate_nonce(),
        };
        self.active = Some(session.clone());
        Ok(session)
    }

    /// Ends the Trusted Attention grab if held by `surface_id`.
    pub fn end_session(&mut self, surface_id: u64) -> bool {
        if self
            .active
            .as_ref()
            .is_some_and(|s| s.surface_id == surface_id)
        {
            self.active = None;
            true
        } else {
            false
        }
    }

    /// Returns true and increments the blocked counter when synthetic input must be dropped.
    pub fn should_reject_synthetic(&mut self) -> bool {
        if self.active.is_some() && self.block_virtual_input {
            self.blocked_synthetic_inputs += 1;
            true
        } else {
            false
        }
    }

    /// Trusted Attention surfaces are unconditionally excluded from captures when configured.
    pub fn is_excluded_from_capture(&self, surface_id: u64) -> bool {
        self.exclude_from_capture
            && self
                .active
                .as_ref()
                .is_some_and(|s| s.surface_id == surface_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trust_rejects_unlisted_temp_spoof_and_non_root_binary() {
        let spoof = std::env::temp_dir().join(format!("broker-dialog-{}", std::process::id()));
        fs::write(&spoof, b"fake").unwrap();
        let spoof_id = ExeIdentity::from_path(&spoof).unwrap();
        let mut engine = TrustEngine::new(
            true,
            true,
            true,
            vec![String::from("broker-dialog"), spoof.display().to_string()],
            String::from("#2e3440cc"),
        );
        // Even if the path is listed, a user-owned binary is rejected when require_root_owned=true.
        assert!(matches!(
            engine.begin_session(1, Some(&spoof_id), "spoof".into()),
            Err(TrustError::UnauthorizedClient(_))
        ));

        // Bare "broker-dialog" must never match a binary placed under /tmp.
        let mut bare_only = TrustEngine::new(
            true,
            true,
            true,
            vec![String::from("broker-dialog")],
            String::from("#2e3440cc"),
        );
        bare_only.set_require_root_owned_for_tests(false);
        assert!(matches!(
            bare_only.begin_session(2, Some(&spoof_id), "spoof".into()),
            Err(TrustError::UnauthorizedClient(_))
        ));

        let _ = fs::remove_file(&spoof);
    }

    #[test]
    fn trust_rejects_mount_namespace_inode_spoof() {
        let target = std::env::temp_dir().join(format!("trust-host-{}", std::process::id()));
        fs::write(&target, b"real").unwrap();
        let real_id = ExeIdentity::from_path(&target).unwrap();
        let mut engine = TrustEngine::new(
            true,
            true,
            true,
            vec![target.display().to_string()],
            String::from("#2e3440cc"),
        );
        engine.set_require_root_owned_for_tests(false);

        // Simulate unshare -rm bind-mount over an allowlisted path: path matches,
        // but (dev, ino) differs from the host file.
        let spoofed = ExeIdentity {
            path: target.clone(),
            dev: real_id.dev,
            ino: real_id.ino.wrapping_add(1),
            uid: 0,
            mode: 0o100755,
            is_file: true,
        };
        assert!(matches!(
            engine.begin_session(3, Some(&spoofed), "bind-spoof".into()),
            Err(TrustError::UnauthorizedClient(_))
        ));
        assert!(engine
            .begin_session(4, Some(&real_id), "real".into())
            .is_ok());

        let _ = fs::remove_file(&target);
    }
}
