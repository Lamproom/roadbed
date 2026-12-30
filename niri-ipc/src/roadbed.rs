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
