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
    /// Whether the Wayland session is currently locked.
    pub locked: bool,
    /// Whether the compositor honors xdg-activation focus requests.
    pub honors_activation: bool,
    /// Current global logical pointer X coordinate, or `0.0` while locked or in Trusted Attention.
    pub cursor_x: f64,
    /// Current global logical pointer Y coordinate, or `0.0` while locked or in Trusted Attention.
    pub cursor_y: f64,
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
///
/// The anti-spoofing nonce is intentionally omitted from ordinary IPC so
/// untrusted clients on `NIRI_SOCKET` cannot copy it into a fake prompt.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedTrustStatus {
    /// Whether an exclusive Trusted Attention session is currently active.
    pub active: bool,
    /// Executable path of the holding client, if active.
    pub client_bin: Option<String>,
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

/// Per-output OLED care telemetry.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedOledOutput {
    /// Output name.
    pub output_name: String,
    /// Current horizontal integer micro-shift offset in pixels.
    pub shift_x: i32,
    /// Current vertical integer micro-shift offset in pixels.
    pub shift_y: i32,
    /// Whether this output is currently KMS solid-black blanked.
    pub blanked: bool,
    /// Accumulated static-zone dwell time in seconds.
    pub static_dwell_secs: u64,
    /// Peak dwell zone classification label.
    pub peak_zone_label: String,
}

/// Active Wayland idle inhibitor attributed to a surface.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedIdleInhibitor {
    /// Client app id.
    pub app_id: String,
    /// Client window title.
    pub title: String,
    /// Client process id.
    pub pid: i32,
    /// Output name where the inhibiting surface resides, if known.
    pub output_name: Option<String>,
}

/// PBP virtual span topology state and physical-mm override.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedPbpState {
    /// Active topology mode (`dual`, `span_32x9`, or `focus_center_rails`).
    pub mode: String,
    /// Primary physical output name.
    pub primary_output: String,
    /// Secondary physical output name.
    pub secondary_output: String,
    /// Overridden physical panel width in millimeters.
    pub physical_width_mm: u32,
    /// Overridden physical panel height in millimeters.
    pub physical_height_mm: u32,
}

/// Project or Waybill-bound Track record.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedTrack {
    /// Stable track id.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Waybill project slug.
    pub project: String,
    /// Repository directory path.
    pub repo_path: String,
    /// Bound workspace names or ids.
    pub workspace_ids: Vec<String>,
    /// Status lamp (`idle`, `active`, `warn`, `alarm`, `ok`).
    pub lamp: String,
    /// Whether this track is currently active.
    pub active: bool,
}

/// Summary of `roadbed-fx` Hyprland-parity motion and shader configuration.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedFxStatus {
    /// Whether `roadbed-fx` is enabled.
    pub enabled: bool,
    /// Number of non-root nodes in the hierarchical animation tree.
    pub animation_node_count: usize,
    /// Superellipse corner exponent (`2.0` = circular, `4.0` = iOS-like squircle).
    pub rounding_power: f64,
    /// Blur composite alpha cutoff.
    pub ignore_alpha: f64,
    /// Whether shadows cut out the window interior.
    pub shadow_ignore_window: bool,
    /// Rotating gradient border speed in degrees per second.
    pub border_angle_deg_per_sec: f64,
    /// Layer namespaces with animations disabled.
    pub no_anim_namespaces: Vec<String>,
    /// Number of layer exit snapshots currently animating out.
    pub active_exit_snapshots: usize,
}

/// Mapped layer-shell surface with global logical geometry and client process id.
#[derive(Debug, Serialize, Deserialize, Clone)]
#[cfg_attr(feature = "json-schema", derive(schemars::JsonSchema))]
pub struct RoadbedLayerSurface {
    /// Layer-shell namespace provided by the client.
    pub namespace: String,
    /// Name of the output containing this layer surface.
    pub output: String,
    /// Layer name (`background`, `bottom`, `top`, or `overlay`).
    pub layer: String,
    /// Global logical X coordinate.
    pub x: f64,
    /// Global logical Y coordinate.
    pub y: f64,
    /// Surface width in logical pixels.
    pub width: f64,
    /// Surface height in logical pixels.
    pub height: f64,
    /// Client process id, if available.
    pub pid: Option<i32>,
}
