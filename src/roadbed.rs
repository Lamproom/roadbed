//! Roadbed runtime state aggregating all Lamproom subsystem engines.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

use niri_config::Roadbed as RoadbedConfig;
use ordered_float::NotNan;
use pangocairo::cairo::{self, ImageSurface};
use pangocairo::pango::FontDescription;
use roadbed_fx::FxEngine;
use roadbed_oled::OledCareEngine;
use roadbed_pbp::{PbpEngine, TopologyMode};
use roadbed_proto::security::PrivilegedSocketGuard;
use roadbed_proto::server::attention::zlr_attention_surface_v1::ZlrAttentionSurfaceV1;
use roadbed_proto::server::drawer::zlr_drawer_surface_v1::ZlrDrawerSurfaceV1;
use roadbed_proto::server::siding::zlr_siding_window_v1::ZlrSidingWindowV1;
use roadbed_siding::{DrawerCoordinator, SidingEngine};
use roadbed_tracks::TrackRegistry;
use roadbed_trust::{PrivacyEngine, RedactionMode, TrustEngine};
use smithay::backend::renderer::element::Kind;
use smithay::backend::renderer::gles::{GlesRenderer, GlesTexture};
use smithay::reexports::gbm::Format as Fourcc;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::Resource as _;
use smithay::utils::{Point, Transform};

use crate::render_helpers::primary_gpu_texture::PrimaryGpuTextureRenderElement;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::texture::{TextureBuffer, TextureRenderElement};

/// Per-`wl_surface` privacy override that persists before mapping and across unmap/remap.
#[derive(Default)]
pub struct RoadbedSurfacePrivacy(pub Mutex<Option<RedactionMode>>);

/// Cached compositor-drawn anti-spoof nonce badge for the active Trusted Attention surface.
type TrustBadgeCache = Option<(String, NotNan<f64>, TextureBuffer<GlesTexture>)>;

/// Tracks per-bit/per-group XKB state changes introduced by virtual keyboards sharing
/// the seat's keymap, so Trust entry reverts only untouched virtual changes without
/// clobbering physical modifiers or layouts.
#[derive(Debug, Default)]
pub struct VirtualModifierOverrides {
    pub depressed_dirty: bool,
    /// Bit index -> `(pre_virtual_bit, virtual_bit)`.
    pub latched: HashMap<u32, (bool, bool)>,
    /// Bit index -> `(pre_virtual_bit, virtual_bit)`.
    pub locked: HashMap<u32, (bool, bool)>,
    /// `(pre_virtual_group, virtual_group)`.
    pub group: Option<(u32, u32)>,
}

impl VirtualModifierOverrides {
    pub fn is_empty(&self) -> bool {
        !self.depressed_dirty
            && self.latched.is_empty()
            && self.locked.is_empty()
            && self.group.is_none()
    }

    pub fn record(
        &mut self,
        before_depressed: u32,
        before_latched: u32,
        before_locked: u32,
        before_group: u32,
        mods_depressed: u32,
        mods_latched: u32,
        mods_locked: u32,
        group: u32,
    ) {
        if mods_depressed != before_depressed {
            self.depressed_dirty = true;
        }
        Self::record_bits(&mut self.latched, before_latched, mods_latched);
        Self::record_bits(&mut self.locked, before_locked, mods_locked);
        if group != before_group {
            let orig = self.group.map(|(o, _)| o).unwrap_or(before_group);
            if group == orig {
                self.group = None;
            } else {
                self.group = Some((orig, group));
            }
        }
    }

    /// Drops any recorded override whose live state has moved away from the
    /// virtual value (for example after a physical toggle or layout switch).
    pub fn prune_overridden(&mut self, cur_latched: u32, cur_locked: u32, cur_group: u32) {
        self.latched
            .retain(|&bit, &mut (_, virt)| (((cur_latched >> bit) & 1) != 0) == virt);
        self.locked
            .retain(|&bit, &mut (_, virt)| (((cur_locked >> bit) & 1) != 0) == virt);
        if let Some((_, virt)) = self.group {
            if cur_group != virt {
                self.group = None;
            }
        }
    }

    fn record_bits(map: &mut HashMap<u32, (bool, bool)>, before: u32, after: u32) {
        let diff = before ^ after;
        for bit in 0..32u32 {
            if (diff & (1u32 << bit)) != 0 {
                let orig = map
                    .get(&bit)
                    .map(|(o, _)| *o)
                    .unwrap_or(((before >> bit) & 1) != 0);
                let virt = ((after >> bit) & 1) != 0;
                if virt == orig {
                    map.remove(&bit);
                } else {
                    map.insert(bit, (orig, virt));
                }
            }
        }
    }
}

/// Live compositor state owned by `Niri` for Roadbed extensions.
pub struct RoadbedState {
    /// Exclusive lock + inode-checked guard for the `0600` privileged shell Wayland socket.
    pub shell_socket_guard: Option<PrivilegedSocketGuard>,
    /// Offscreen Siding workspace engine, token table, and synthetic frame pacer.
    pub siding: SidingEngine,
    /// Background XWayland client PID index and late-arrival Siding matcher.
    pub x11_siding: crate::utils::xwayland::siding_x11::X11SidingTracker,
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
    /// Phase 2 scaffolding for Hyprland-parity hierarchical motion and shaders (disabled in v0.1.0).
    pub fx: FxEngine,
    /// Bound `zlr_drawer_surface_v1` handles keyed by suite drawer id.
    pub drawer_surfaces: HashMap<String, ZlrDrawerSurfaceV1>,
    /// Bound `zlr_siding_window_v1` handles keyed by compositor window id.
    pub siding_handles: HashMap<u64, ZlrSidingWindowV1>,
    /// Bound `zlr_attention_surface_v1` handles keyed by protocol surface id.
    pub attention_surfaces: HashMap<u64, ZlrAttentionSurfaceV1>,
    /// Wayland surfaces backing active/pending Trusted Attention objects.
    pub attention_wl_surfaces: HashMap<u64, WlSurface>,
    /// Cached `pangocairo` texture for the compositor-drawn anti-spoof nonce badge.
    trust_badge_cache: RefCell<TrustBadgeCache>,
    /// Next numeric surface id assigned to a Trusted Attention surface.
    pub next_attention_id: u64,
    /// Output to which the active Trusted Attention surface is pinned.
    pub trust_output: Option<smithay::output::Output>,
    /// Auxiliary keyboard sources seen from `zwp_virtual_keyboard_v1`, released on Trust entry.
    pub virtual_keyboard_sources:
        std::collections::HashSet<smithay::input::keyboard::KeyboardSource>,
    /// Per-bit/per-group XKB changes introduced by virtual keyboards sharing the seat keymap.
    pub virtual_mods: VirtualModifierOverrides,
    /// Keycodes currently held via `forward_input_method_key`, keyed by source, released on Trust entry.
    pub ime_forwarded_keys: std::collections::HashMap<
        smithay::backend::input::Keycode,
        smithay::input::keyboard::KeyboardSource,
    >,
    /// Active layout group recorded when each physical key was pressed, for Trust replay.
    pub physical_key_groups: HashMap<smithay::backend::input::Keycode, u32>,
    /// Allows in-process unit tests that bypass `zlr_attention_surface_v1` to keep
    /// synthetic sessions alive across the 16 ms prune timer.
    #[cfg(test)]
    pub skip_missing_trust_handle: bool,
}

impl RoadbedState {
    pub fn from_config(
        cfg: &RoadbedConfig,
        shell_socket_guard: Option<PrivilegedSocketGuard>,
    ) -> Self {
        Self {
            shell_socket_guard,
            siding: SidingEngine::new(
                cfg.siding.enabled,
                cfg.siding.workspace_name.clone(),
                cfg.siding.default_hz,
                cfg.siding.focus_steal_immunity,
                cfg.siding.token_ttl_secs,
            ),
            x11_siding: Default::default(),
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
                TopologyMode::Dual,
                cfg.pbp.outputs.clone(),
                cfg.pbp.physical_mm_override.as_deref(),
            ),
            tracks: TrackRegistry::new(cfg.tracks.enabled, &cfg.tracks.default_profile),
            fx: FxEngine::new(
                false,
                cfg.fx.rounding_power,
                cfg.fx.ignore_alpha,
                cfg.fx.shadow_ignore_window,
                cfg.fx.border_angle_deg_per_sec,
                cfg.fx.no_anim_namespaces.clone(),
            ),
            drawer_surfaces: HashMap::new(),
            siding_handles: HashMap::new(),
            attention_surfaces: HashMap::new(),
            attention_wl_surfaces: HashMap::new(),
            trust_badge_cache: RefCell::new(None),
            next_attention_id: 1,
            trust_output: None,
            virtual_keyboard_sources: std::collections::HashSet::new(),
            virtual_mods: VirtualModifierOverrides::default(),
            ime_forwarded_keys: std::collections::HashMap::new(),
            physical_key_groups: HashMap::new(),
            #[cfg(test)]
            skip_missing_trust_handle: false,
        }
    }

    pub fn shell_socket_path(&self) -> Option<&Path> {
        self.shell_socket_guard.as_ref().map(|g| g.path())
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
        self.pbp.set_mode(TopologyMode::Dual);
        self.tracks.enabled = cfg.tracks.enabled;
        // Phase 2 scaffolding stays disabled in v0.1.0 until GLES hooks land.
        self.fx.enabled = false;
        self.fx.tree.enabled = false;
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

    /// Returns the live `WlSurface` holding Trusted Attention, if any.
    pub fn active_trust_surface(&self) -> Option<WlSurface> {
        let session = self.trust.active_session()?;
        let surf = self.attention_wl_surfaces.get(&session.surface_id)?;
        surf.is_alive().then(|| surf.clone())
    }

    /// Invalidates the cached nonce badge texture and clears the pinned output when a Trust session ends.
    pub fn clear_trust_badge(&mut self) {
        *self.trust_badge_cache.borrow_mut() = None;
        self.trust_output = None;
    }

    /// Renders a compositor-owned anti-spoof badge showing the session nonce.
    pub fn render_trust_badge(
        &self,
        renderer: &mut impl NiriRenderer,
        scale: f64,
        loc: Point<f64, smithay::utils::Logical>,
    ) -> Option<PrimaryGpuTextureRenderElement> {
        let session = self.trust.active_session()?;
        let scale_key = NotNan::new(scale).ok()?;
        let label = format!("TRUSTED INPUT  |  NONCE {}", session.nonce.to_uppercase());
        let mut cache = self.trust_badge_cache.borrow_mut();
        let needs_rebuild = !matches!(
            cache.as_ref(),
            Some((cached_label, cached_scale, _))
                if cached_label == &label && *cached_scale == scale_key
        );
        if needs_rebuild {
            let buf = render_nonce_badge_buffer(renderer.as_gles_renderer(), &label, scale)?;
            *cache = Some((label, scale_key, buf));
        }
        let buf = cache.as_ref().map(|(_, _, b)| b.clone())?;
        let elem =
            TextureRenderElement::from_texture_buffer(buf, loc, 1., None, None, Kind::Unspecified);
        Some(PrimaryGpuTextureRenderElement(elem))
    }

    /// Prunes dead Wayland handles for drawers, siding windows, and attention surfaces.
    /// Returns true if an active Trusted Attention session ended due to disconnect/destroy.
    pub fn prune_dead_drawers(&mut self) -> bool {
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
        let mut trust_ended = false;
        let trust_dead = self
            .trust
            .active_session()
            .map(|s| {
                #[cfg(test)]
                let missing_is_dead = !self.skip_missing_trust_handle;
                #[cfg(not(test))]
                let missing_is_dead = true;
                let handle_dead = match self.attention_surfaces.get(&s.surface_id) {
                    Some(h) => !h.is_alive(),
                    None => missing_is_dead,
                };
                let wl_dead = self
                    .attention_wl_surfaces
                    .get(&s.surface_id)
                    .is_none_or(|w| !w.is_alive());
                handle_dead || wl_dead
            })
            .unwrap_or(false);
        if trust_dead {
            if let Some(sid) = self.trust.active_session().map(|s| s.surface_id) {
                trust_ended = self.trust.end_session(sid);
                self.clear_trust_badge();
            }
        }
        self.drawer_surfaces.retain(|_, surf| surf.is_alive());
        self.siding_handles.retain(|_, handle| handle.is_alive());
        self.attention_surfaces
            .retain(|_, handle| handle.is_alive());
        self.attention_wl_surfaces.retain(|_, surf| surf.is_alive());
        trust_ended
    }
}

fn render_nonce_badge_buffer(
    renderer: &mut GlesRenderer,
    label: &str,
    scale: f64,
) -> Option<TextureBuffer<GlesTexture>> {
    let mut font = FontDescription::from_string("monospace bold 12px");
    font.set_absolute_size(12.0 * scale * pangocairo::pango::SCALE as f64);

    let dummy = ImageSurface::create(cairo::Format::ARgb32, 1, 1).ok()?;
    let cr = cairo::Context::new(&dummy).ok()?;
    let layout = pangocairo::functions::create_layout(&cr);
    layout.set_font_description(Some(&font));
    layout.set_text(label);
    let (tw, th) = layout.pixel_size();
    let pad_x = (12.0 * scale).round() as i32;
    let pad_y = (6.0 * scale).round() as i32;
    let width = (tw + pad_x * 2).max(1);
    let height = (th + pad_y * 2).max(1);

    let surface = ImageSurface::create(cairo::Format::ARgb32, width, height).ok()?;
    let cr = cairo::Context::new(&surface).ok()?;
    // Nord Polar Night background + Frost cyan border matching Signal Box branding.
    cr.set_source_rgba(0.180, 0.204, 0.251, 0.96);
    cr.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
    let _ = cr.fill();

    let border = (2.0 * scale).max(1.0);
    cr.set_source_rgba(0.533, 0.753, 0.816, 1.0);
    cr.set_line_width(border);
    cr.rectangle(
        border / 2.0,
        border / 2.0,
        f64::from(width) - border,
        f64::from(height) - border,
    );
    let _ = cr.stroke();

    cr.set_source_rgba(0.925, 0.937, 0.957, 1.0);
    cr.move_to(f64::from(pad_x), f64::from(pad_y));
    let layout = pangocairo::functions::create_layout(&cr);
    layout.set_font_description(Some(&font));
    layout.set_text(label);
    pangocairo::functions::show_layout(&cr, &layout);
    drop(cr);

    let data = surface.take_data().ok()?;
    TextureBuffer::from_memory(
        renderer,
        &data,
        Fourcc::Argb8888,
        (width, height),
        false,
        scale,
        Transform::Normal,
        Vec::new(),
    )
    .ok()
}
