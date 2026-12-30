//! Typed IPC payloads for Roadbed compositor extensions.

use serde::{Deserialize, Serialize};

/// Basic Roadbed runtime info and capability flags.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedInfo {
    /// Roadbed version string.
    pub version: String,
    /// Upstream Niri compatibility base.
    pub base_niri: String,
    /// Path to the `0600` privileged shell Wayland socket, if active.
    pub shell_socket: Option<String>,
    /// Active Siding workspace name.
    pub siding_workspace: String,
    /// Active session profile (`desk`, `game`, or `safe`).
    pub active_profile: String,
    /// Currently open anchored drawer, if any.
    pub active_drawer: Option<String>,
    /// Whether Trusted Attention exclusive grab is currently active.
    pub trust_active: bool,
    /// Count of blocked Siding focus steals since boot.
    pub blocked_focus_steals: u64,
}

/// Minted single-use Siding spawn token returned by `Request::RoadbedSidingSpawn`.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedSidingToken {
    /// Opaque token value to pass in `ROADBED_SIDING_TOKEN`.
    pub value: String,
    /// Caller label for tracking.
    pub label: String,
    /// Synthetic frame clock rate in Hz.
    pub target_hz: u32,
    /// Whether audio is muted by default.
    pub muted: bool,
    /// Unix timestamp when this token expires.
    pub expires_unix_secs: u64,
}

/// One mapped window on an offscreen Siding workspace.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedSidingWindow {
    /// Compositor window id.
    pub window_id: u64,
    /// Siding label.
    pub label: String,
    /// Wayland app id or X11 class.
    pub app_id: String,
    /// Window title.
    pub title: String,
    /// Real process id (resolved past `xwayland-satellite` when known).
    pub real_pid: i32,
    /// Synthetic frame clock rate in Hz.
    pub target_hz: u32,
    /// Whether audio is muted.
    pub muted: bool,
    /// Number of synthetic frame ticks emitted.
    pub frame_seq: u64,
}

/// Active anchored drawer status.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedDrawerStatus {
    /// Currently open drawer id, if any.
    pub active_drawer: Option<String>,
    /// Screen-local X position.
    pub x: Option<i32>,
    /// Screen-local Y position.
    pub y: Option<i32>,
    /// Drawer width.
    pub width: Option<i32>,
    /// Drawer height.
    pub height: Option<i32>,
}

/// Exact screen-space geometry for one mapped tiled or floating window.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedWindowRect {
    /// Compositor window id.
    pub window_id: u64,
    /// Wayland app id or X11 class.
    pub app_id: String,
    /// Window title.
    pub title: String,
    /// Output name containing this window.
    pub output: String,
    /// Global logical X coordinate.
    pub x: f64,
    /// Global logical Y coordinate.
    pub y: f64,
    /// Window width in logical pixels.
    pub width: f64,
    /// Window height in logical pixels.
    pub height: f64,
    /// Whether this window is floating.
    pub floating: bool,
    /// Effective capture-plane redaction mode (`none`, `solid_nord`, `heavy_blur`, `omit`).
    pub redaction: String,
}

/// Status of the Trusted Attention exclusive grab plane.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedTrustStatus {
    /// Whether an exclusive Trusted Attention session is currently active.
    pub active: bool,
    /// Executable basename of the holding client, if active.
    pub client_bin: Option<String>,
    /// Prompt reason reported by the client, if active.
    pub reason: Option<String>,
    /// 6-character hex nonce rendered in compositor chrome, if active.
    pub nonce: Option<String>,
    /// Count of synthetic virtual keyboard/pointer events dropped during grabs.
    pub blocked_synthetic_inputs: u64,
}

/// Summary of capture-plane privacy redaction settings.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedPrivacyStatus {
    /// Whether privacy redaction is enabled.
    pub enabled: bool,
    /// Default redaction mode for matched sensitive app IDs.
    pub default_mode: String,
    /// Redacted app ID list.
    pub redact_app_ids: Vec<String>,
    /// Number of active screencasts reported to privacy tracking.
    pub active_screencasts: u32,
}
