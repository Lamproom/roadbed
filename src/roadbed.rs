//! Roadbed runtime state aggregating all Lamproom subsystem engines.

use std::collections::HashMap;
use std::path::PathBuf;

use niri_config::Roadbed as RoadbedConfig;
use roadbed_proto::server::drawer::zlr_drawer_surface_v1::ZlrDrawerSurfaceV1;
use roadbed_proto::server::siding::zlr_siding_window_v1::ZlrSidingWindowV1;
use roadbed_siding::{DrawerCoordinator, SidingEngine};
use smithay::reexports::wayland_server::Resource as _;

/// Live compositor state owned by `Niri` for Roadbed extensions.
pub struct RoadbedState {
    /// Path to the `0600` privileged shell Wayland socket, when created.
    pub shell_socket_path: Option<PathBuf>,
    /// Offscreen Siding workspace engine, token table, and synthetic frame pacer.
    pub siding: SidingEngine,
    /// Single-drawer mutex and non-swallowing click-outside coordinator.
    pub drawers: DrawerCoordinator,
    /// Bound `zlr_drawer_surface_v1` handles keyed by suite drawer id.
    pub drawer_surfaces: HashMap<String, ZlrDrawerSurfaceV1>,
    /// Bound `zlr_siding_window_v1` handles keyed by compositor window id.
    pub siding_handles: HashMap<u64, ZlrSidingWindowV1>,
    /// Active session profile (`desk`, `game`, or `safe`).
    pub active_profile: String,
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
            drawer_surfaces: HashMap::new(),
            siding_handles: HashMap::new(),
            active_profile: cfg.tracks.default_profile.clone(),
            viewing_siding: false,
        }
    }

    pub fn update_config(&mut self, cfg: &RoadbedConfig) {
        self.siding.enabled = cfg.siding.enabled;
        self.siding.workspace_name = cfg.siding.workspace_name.clone();
        self.siding.default_hz = roadbed_siding::normalize_siding_hz(cfg.siding.default_hz);
        self.siding.focus_steal_immunity = cfg.siding.focus_steal_immunity;
        self.siding.token_ttl_secs = cfg.siding.token_ttl_secs.max(5);
    }

    /// Prunes dead Wayland handles for drawers whose clients disconnected.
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
        self.drawer_surfaces.retain(|_, surf| surf.is_alive());
        self.siding_handles.retain(|_, handle| handle.is_alive());
    }
}

impl Drop for RoadbedState {
    fn drop(&mut self) {
        if let Some(path) = self.shell_socket_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}
