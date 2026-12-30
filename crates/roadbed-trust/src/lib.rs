//! Trusted Attention overlay plane, hardware-only input grab, and privacy redaction.

pub mod privacy;

use std::collections::HashSet;
use std::fs::File;
use std::io::Read;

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

/// Policy decision for an incoming input event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputDisposition {
    /// Normal desktop routing.
    Normal,
    /// Route hardware input exclusively to the active Trusted Attention surface.
    RouteToTrust,
    /// Hard-drop synthetic virtual keyboard/pointer input during Trust grab.
    RejectSynthetic,
}

/// Manages the compositor-enforced Trusted Attention plane above `Layer::Overlay`.
#[derive(Debug, Clone)]
pub struct TrustEngine {
    pub enabled: bool,
    pub block_virtual_input: bool,
    pub exclude_from_capture: bool,
    pub dim_color: String,
    allow_bins: HashSet<String>,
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
                String::from("broker-dialog"),
                String::from("credential-broker"),
                String::from("depot-polkit"),
                String::from("lamproom-polkit"),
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
            allow_bins: allow_bins.into_iter().collect(),
            active: None,
            blocked_synthetic_inputs: 0,
        }
    }

    pub fn set_allow_bins(&mut self, allow_bins: Vec<String>) {
        self.allow_bins = allow_bins.into_iter().collect();
    }

    pub fn is_bin_allowed(&self, bin_name: Option<&str>) -> bool {
        let Some(name) = bin_name else {
            return false;
        };
        self.allow_bins.contains(name)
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

    /// Starts an exclusive Trusted Attention grab after verifying client allowlist.
    pub fn begin_session(
        &mut self,
        surface_id: u64,
        client_bin: Option<&str>,
        reason: String,
    ) -> Result<TrustSession, TrustError> {
        if !self.enabled {
            return Err(TrustError::Disabled);
        }
        let Some(bin) = client_bin else {
            return Err(TrustError::UnauthorizedClient(String::from("<unknown>")));
        };
        if !self.allow_bins.contains(bin) {
            return Err(TrustError::UnauthorizedClient(bin.to_owned()));
        }
        if let Some(existing) = &self.active {
            if existing.surface_id != surface_id {
                return Err(TrustError::AlreadyActive(existing.client_bin.clone()));
            }
            return Ok(existing.clone());
        }
        let session = TrustSession {
            surface_id,
            client_bin: bin.to_owned(),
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

    /// Decides how hardware vs synthetic input should be handled right now.
    pub fn classify_input(&mut self, is_synthetic: bool) -> InputDisposition {
        if self.active.is_none() {
            return InputDisposition::Normal;
        }
        if is_synthetic && self.block_virtual_input {
            self.blocked_synthetic_inputs += 1;
            InputDisposition::RejectSynthetic
        } else {
            InputDisposition::RouteToTrust
        }
    }

    /// Trusted Attention surfaces are unconditionally excluded from captures.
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
    fn trust_allowlist_and_exclusive_grab() {
        let mut engine = TrustEngine::default();
        assert_eq!(
            engine.begin_session(1, Some("kitty"), "spoof".into()),
            Err(TrustError::UnauthorizedClient("kitty".into()))
        );
        let session = engine
            .begin_session(10, Some("broker-dialog"), "YubiKey touch".into())
            .unwrap();
        assert_eq!(session.nonce.len(), 6);
        assert!(session.nonce.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(
            engine.begin_session(11, Some("depot-polkit"), "sudo".into()),
            Err(TrustError::AlreadyActive("broker-dialog".into()))
        );
        assert!(engine.is_excluded_from_capture(10));
        assert!(!engine.is_excluded_from_capture(11));
        assert!(engine.end_session(10));
        assert!(!engine.is_active());
    }

    #[test]
    fn trust_blocks_synthetic_input_and_routes_hardware() {
        let mut engine = TrustEngine::default();
        assert_eq!(engine.classify_input(true), InputDisposition::Normal);
        engine
            .begin_session(5, Some("broker-dialog"), "grant".into())
            .unwrap();
        assert_eq!(
            engine.classify_input(true),
            InputDisposition::RejectSynthetic
        );
        assert_eq!(engine.blocked_synthetic_inputs(), 1);
        assert_eq!(engine.classify_input(false), InputDisposition::RouteToTrust);
    }

    #[test]
    fn privacy_redacts_only_on_capture_targets() {
        let mut privacy = PrivacyEngine::default();
        assert_eq!(
            privacy.effective_redaction(
                1,
                "io.github.nathanielinman.BrokerDialog",
                false,
                CaptureTarget::Output
            ),
            RedactionMode::None
        );
        assert_eq!(
            privacy.effective_redaction(
                1,
                "io.github.nathanielinman.BrokerDialog",
                false,
                CaptureTarget::Screencast
            ),
            RedactionMode::SolidNord
        );
        assert_eq!(
            privacy.effective_redaction(2, "kitty", true, CaptureTarget::ScreenCapture),
            RedactionMode::Omit
        );
        privacy.set_window_override(42, RedactionMode::HeavyBlur);
        assert_eq!(
            privacy.effective_redaction(42, "slack", false, CaptureTarget::Screencast),
            RedactionMode::HeavyBlur
        );
        assert_eq!(
            privacy.effective_redaction(42, "slack", false, CaptureTarget::Output),
            RedactionMode::None
        );
    }
}
