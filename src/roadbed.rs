//! Roadbed runtime state aggregating all Lamproom subsystem engines.

use std::collections::HashMap;
use std::path::PathBuf;

use niri_config::Roadbed as RoadbedConfig;
use roadbed_fx::FxEngine;
use roadbed_oled::OledCareEngine;
use roadbed_pbp::{PbpEngine, TopologyMode};
use roadbed_proto::server::attention::zlr_attention_surface_v1::ZlrAttentionSurfaceV1;
use roadbed_proto::server::drawer::zlr_drawer_surface_v1::ZlrDrawerSurfaceV1;
use roadbed_proto::server::siding::zlr_siding_window_v1::ZlrSidingWindowV1;
use roadbed_siding::{DrawerCoordinator, SidingEngine};
use roadbed_tracks::TrackRegistry;
use roadbed_trust::{PrivacyEngine, RedactionMode, TrustEngine};
use smithay::reexports::wayland_server::Resource as _;

/// Live compositor state owned by `Niri` for Roadbed extensions.
pub struct RoadbedState {
    /// Path to the `0600` privileged shell Wayland socket, when created.
    pub shell_socket_path: Option<PathBuf>,
    /// Offscreen Siding workspace engine, token table, and synthetic frame pacer.
    pub siding: SidingEngine,
    /// Single-drawer mutex and non-swallowing click-outside coordinator.
    pub drawers: DrawerCoordinator,
    /// Trusted Attention exclusive grab engine.
    pub trust: TrustEngine,
    /// Capture-plane privacy redaction engine.
    pub privacy: PrivacyEngine,
    /// OLED dwell telemetry, integer micro-shift, solid-black blanking, and inhibitors.
    pub oled: OledCareEngine,
    /// PBP virtual span topology, EDID physical-mm overrides, and output transactions.
    pub pbp: PbpEngine,
    /// Project/Waybill-bound Track registry and session profile orchestration.
    pub tracks: TrackRegistry,
    /// Hyprland-parity hierarchical animation tree, focus choreography, and shader settings.
    pub fx: FxEngine,
    /// Bound `zlr_drawer_surface_v1` handles keyed by suite drawer id.
    pub drawer_surfaces: HashMap<String, ZlrDrawerSurfaceV1>,
    /// Bound `zlr_siding_window_v1` handles keyed by compositor window id.
    pub siding_handles: HashMap<u64, ZlrSidingWindowV1>,
    /// Bound `zlr_attention_surface_v1` handles keyed by protocol surface id.
    pub attention_surfaces: HashMap<u64, ZlrAttentionSurfaceV1>,
    /// Next numeric surface id assigned to a Trusted Attention surface.
    pub next_attention_id: u64,
    /// Whether the compositor is currently viewing the Siding workspace.
    pub viewing_siding: bool,
}

impl RoadbedState {
    pub fn from_config(cfg: &RoadbedConfig, shell_socket_path: Option<PathBuf>) -> Self {
        Self {
            shell_socket_path,
            siding: SidingEngine::new(
                cfg.siding.enabled,
                cfg.siding.workspace_name.clone(),
                cfg.siding.default_hz,
                cfg.siding.focus_steal_immunity,
                cfg.siding.token_ttl_secs,
            ),
            drawers: DrawerCoordinator::default(),
            trust: TrustEngine::new(
                cfg.trust.enabled,
                cfg.trust.block_virtual_input,
                cfg.trust.exclude_from_capture,
                cfg.trust.allow_bins.clone(),
                cfg.trust.dim_color.clone(),
            ),
            privacy: PrivacyEngine::new(
                cfg.privacy.enabled,
                RedactionMode::parse(&cfg.privacy.default_mode),
                cfg.privacy.redact_app_ids.clone(),
            ),
            oled: OledCareEngine::new(
                cfg.oled.enabled,
                cfg.oled.micro_shift_px,
                cfg.oled.shift_interval_secs,
                cfg.oled.keep_dp_link_on_blank,
            ),
            pbp: PbpEngine::new(
                cfg.pbp.enabled,
                TopologyMode::parse(&cfg.pbp.mode),
                cfg.pbp.outputs.clone(),
                cfg.pbp.physical_mm_override.as_deref(),
            ),
            tracks: TrackRegistry::new(cfg.tracks.enabled, &cfg.tracks.default_profile),
            fx: FxEngine::new(
                cfg.fx.enabled,
                cfg.fx.rounding_power,
                cfg.fx.ignore_alpha,
                cfg.fx.shadow_ignore_window,
                cfg.fx.border_angle_deg_per_sec,
                cfg.fx.no_anim_namespaces.clone(),
            ),
            drawer_surfaces: HashMap::new(),
            siding_handles: HashMap::new(),
            attention_surfaces: HashMap::new(),
            next_attention_id: 1,
            viewing_siding: false,
        }
    }

    pub fn update_config(&mut self, cfg: &RoadbedConfig) {
        self.siding.enabled = cfg.siding.enabled;
        self.siding.workspace_name = cfg.siding.workspace_name.clone();
        self.siding.default_hz = roadbed_siding::normalize_siding_hz(cfg.siding.default_hz);
        self.siding.focus_steal_immunity = cfg.siding.focus_steal_immunity;
        self.siding.token_ttl_secs = cfg.siding.token_ttl_secs.max(5);
        self.trust.enabled = cfg.trust.enabled;
        self.trust.block_virtual_input = cfg.trust.block_virtual_input;
        self.trust.exclude_from_capture = cfg.trust.exclude_from_capture;
        self.trust.set_allow_bins(cfg.trust.allow_bins.clone());
        self.trust.dim_color = cfg.trust.dim_color.clone();
        self.privacy.enabled = cfg.privacy.enabled;
        self.privacy.default_mode = RedactionMode::parse(&cfg.privacy.default_mode);
        self.privacy.set_app_ids(cfg.privacy.redact_app_ids.clone());
        self.oled.enabled = cfg.oled.enabled;
        self.oled
            .set_micro_shift(cfg.oled.micro_shift_px, cfg.oled.shift_interval_secs);
        self.oled.keep_dp_link_on_blank = cfg.oled.keep_dp_link_on_blank;
        self.pbp.enabled = cfg.pbp.enabled;
        self.pbp.set_mode(TopologyMode::parse(&cfg.pbp.mode));
        self.tracks.enabled = cfg.tracks.enabled;
        self.fx.enabled = cfg.fx.enabled;
        self.fx.tree.enabled = cfg.fx.enabled;
        self.fx.rounding_power = cfg.fx.rounding_power.clamp(1.0, 10.0);
        self.fx.ignore_alpha = cfg.fx.ignore_alpha.clamp(0.0, 1.0);
        self.fx.shadow_ignore_window = cfg.fx.shadow_ignore_window;
        self.fx.border_angle_deg_per_sec = cfg.fx.border_angle_deg_per_sec.max(0.0);
        self.fx
            .tree
            .set_no_anim_namespaces(cfg.fx.no_anim_namespaces.clone());
    }

    /// Converts a `RedactionMode` into Niri's `BlockOutFrom` rule representation.
    pub fn redaction_to_block_out(mode: RedactionMode) -> Option<niri_config::BlockOutFrom> {
        match mode {
            RedactionMode::None => None,
            RedactionMode::SolidNord | RedactionMode::HeavyBlur => {
                Some(niri_config::BlockOutFrom {
                    target: niri_config::BlockOutTarget::ScreenCapture,
                    kind: niri_config::BlockOutKind::Fill,
                })
            }
            RedactionMode::Omit => Some(niri_config::BlockOutFrom {
                target: niri_config::BlockOutTarget::ScreenCapture,
                kind: niri_config::BlockOutKind::Hide,
            }),
        }
    }

    /// Prunes dead Wayland handles for drawers, siding windows, and attention surfaces.
    pub fn prune_dead_drawers(&mut self) {
        let active_dead = self
            .drawers
            .active_drawer()
            .and_then(|id| self.drawer_surfaces.get(id).map(|s| !s.is_alive()))
            .unwrap_or(false);
        if active_dead {
            if let Some(id) = self.drawers.active_drawer().map(str::to_owned) {
                self.drawers.close_drawer(&id);
            }
        }
        let trust_dead = self
            .trust
            .active_session()
            .and_then(|s| {
                self.attention_surfaces
                    .get(&s.surface_id)
                    .map(|h| !h.is_alive())
            })
            .unwrap_or(false);
        if trust_dead {
            if let Some(sid) = self.trust.active_session().map(|s| s.surface_id) {
                self.trust.end_session(sid);
            }
        }
        self.drawer_surfaces.retain(|_, surf| surf.is_alive());
        self.siding_handles.retain(|_, handle| handle.is_alive());
        self.attention_surfaces
            .retain(|_, handle| handle.is_alive());
    }
}

impl Drop for RoadbedState {
    fn drop(&mut self) {
        if let Some(path) = self.shell_socket_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}
