//! Privileged Wayland globals for Roadbed (`zlr_*_v1`), advertised exclusively
//! on the `0600` `roadbed-shell.sock` listener to same-UID non-sandboxed clients.

use std::sync::Mutex;

use roadbed_pbp::TopologyMode;
use roadbed_proto::security::PrivilegedClientGate;
use roadbed_proto::server::attention::zlr_attention_manager_v1::{self, ZlrAttentionManagerV1};
use roadbed_proto::server::attention::zlr_attention_surface_v1::{self, ZlrAttentionSurfaceV1};
use roadbed_proto::server::drawer::zlr_drawer_manager_v1::{self, ZlrDrawerManagerV1};
use roadbed_proto::server::drawer::zlr_drawer_surface_v1::{self, ZlrDrawerSurfaceV1};
use roadbed_proto::server::panel_care::zlr_panel_care_v1::{self, ZlrPanelCareV1};
use roadbed_proto::server::pbp::zlr_pbp_manager_v1::{self, ZlrPbpManagerV1};
use roadbed_proto::server::privacy::zlr_privacy_manager_v1::{self, ZlrPrivacyManagerV1};
use roadbed_proto::server::privacy::zlr_privacy_surface_v1::{self, ZlrPrivacySurfaceV1};
use roadbed_proto::server::siding::zlr_siding_manager_v1::{self, ZlrSidingManagerV1};
use roadbed_proto::server::siding::zlr_siding_token_v1::{self, ZlrSidingTokenV1};
use roadbed_proto::server::siding::zlr_siding_window_v1::{self, ZlrSidingWindowV1};
use roadbed_proto::server::tracks::zlr_tracks_manager_v1::{self, ZlrTracksManagerV1};
use roadbed_siding::{compute_drawer_rect, AnchorSpec, DrawerEdge};
use roadbed_tracks::LampState;
use roadbed_trust::{RedactionMode, TrustError};
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};
use smithay::wayland::compositor::with_states;

use crate::niri::{ClientState, State};
use crate::protocols::EmptyData;
use crate::roadbed::RoadbedSurfacePrivacy;

/// Returns true only for same-UID clients connected via `roadbed-shell.sock`
/// that are neither restricted nor attached to a `wp_security_context_v1`.
pub fn client_is_privileged_shell(client: &Client) -> bool {
    let Some(data) = client.get_data::<ClientState>() else {
        return false;
    };
    let gate = PrivilegedClientGate::for_current_uid();
    gate.allows(
        data.via_shell_socket,
        data.peer_uid,
        data.has_security_context || data.restricted,
    )
}

/// Registered Wayland globals owned by `Niri`.
pub struct RoadbedProtocolsState {
    pub drawer_global: GlobalId,
    pub siding_global: GlobalId,
    pub attention_global: GlobalId,
    pub privacy_global: GlobalId,
    pub panel_care_global: GlobalId,
    pub pbp_global: GlobalId,
    pub tracks_global: GlobalId,
}

impl RoadbedProtocolsState {
    pub fn new(display: &DisplayHandle) -> Self {
        let drawer_global = display.create_global::<State, ZlrDrawerManagerV1, _>(1, EmptyData);
        let siding_global = display.create_global::<State, ZlrSidingManagerV1, _>(1, EmptyData);
        let attention_global =
            display.create_global::<State, ZlrAttentionManagerV1, _>(1, EmptyData);
        let privacy_global = display.create_global::<State, ZlrPrivacyManagerV1, _>(1, EmptyData);
        let panel_care_global = display.create_global::<State, ZlrPanelCareV1, _>(1, EmptyData);
        let pbp_global = display.create_global::<State, ZlrPbpManagerV1, _>(1, EmptyData);
        let tracks_global = display.create_global::<State, ZlrTracksManagerV1, _>(1, EmptyData);
        Self {
            drawer_global,
            siding_global,
            attention_global,
            privacy_global,
            panel_care_global,
            pbp_global,
            tracks_global,
        }
    }
}

/// Per-surface Trusted Attention metadata.
pub struct AttentionSurfaceData {
    pub surface_id: u64,
    pub surface: WlSurface,
    pub reason: String,
}

/// Per-surface privacy redaction metadata.
pub struct PrivacySurfaceData {
    pub surface: WlSurface,
}

/// Per-surface drawer anchor state attached to a `zlr_drawer_surface_v1`.
pub struct DrawerSurfaceData {
    pub drawer_id: String,
    pub anchor: Mutex<Option<(AnchorSpec, (i32, i32))>>,
}

/// Per-token state attached to a `zlr_siding_token_v1`.
pub struct SidingTokenData {
    pub value: String,
}

/// Per-window state attached to a `zlr_siding_window_v1`.
pub struct SidingWindowData {
    pub window_id: u64,
}

impl GlobalDispatch<ZlrDrawerManagerV1, EmptyData> for State {
    fn bind(
        state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZlrDrawerManagerV1>,
        _data: &EmptyData,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let mgr = data_init.init(resource, ());
        mgr.active_drawer(
            state
                .niri
                .roadbed
                .drawers
                .active_drawer()
                .map(str::to_owned),
        );
    }

    fn can_view(client: Client, _data: &EmptyData) -> bool {
        client_is_privileged_shell(&client)
    }
}

impl Dispatch<ZlrDrawerManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZlrDrawerManagerV1,
        request: zlr_drawer_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let zlr_drawer_manager_v1::Request::GetDrawerSurface {
            id,
            surface: _,
            drawer_id,
        } = request
        {
            let surf = data_init.init(
                id,
                DrawerSurfaceData {
                    drawer_id: drawer_id.clone(),
                    anchor: Mutex::new(None),
                },
            );
            state.niri.roadbed.drawer_surfaces.insert(drawer_id, surf);
        }
    }
}

impl Dispatch<ZlrDrawerSurfaceV1, DrawerSurfaceData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZlrDrawerSurfaceV1,
        request: zlr_drawer_surface_v1::Request,
        data: &DrawerSurfaceData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zlr_drawer_surface_v1::Request::SetAnchor {
                output_name,
                edge,
                icon_x,
                icon_y,
                icon_width,
                icon_height,
                inset,
            } => {
                let edge = match edge {
                    WEnum::Value(zlr_drawer_surface_v1::Edge::Top) => DrawerEdge::Top,
                    WEnum::Value(zlr_drawer_surface_v1::Edge::Bottom) => DrawerEdge::Bottom,
                    WEnum::Value(zlr_drawer_surface_v1::Edge::Left) => DrawerEdge::Left,
                    WEnum::Value(zlr_drawer_surface_v1::Edge::Right) => DrawerEdge::Right,
                    _ => DrawerEdge::Top,
                };
                let (output_origin, output_width, output_height) = state
                    .niri
                    .global_space
                    .outputs()
                    .find(|o| output_name.as_deref().is_none_or(|name| o.name() == name))
                    .and_then(|o| state.niri.global_space.output_geometry(o))
                    .map(|g| ((g.loc.x, g.loc.y), g.size.w.max(1), g.size.h.max(1)))
                    .unwrap_or(((0, 0), 2560, 1440));
                *data.anchor.lock().unwrap() = Some((
                    AnchorSpec {
                        edge,
                        icon_x,
                        icon_y,
                        icon_width,
                        icon_height,
                        inset,
                        output_width,
                        output_height,
                        drawer_width: 380,
                        drawer_height: 420,
                    },
                    output_origin,
                ));
            }
            zlr_drawer_surface_v1::Request::SetBackdrop { .. }
            | zlr_drawer_surface_v1::Request::SetSpring { .. } => {}
            zlr_drawer_surface_v1::Request::Open => {
                let (spec, output_origin) = data.anchor.lock().unwrap().unwrap_or((
                    AnchorSpec {
                        edge: DrawerEdge::Top,
                        icon_x: 16,
                        icon_y: 0,
                        icon_width: 32,
                        icon_height: 36,
                        inset: 6,
                        output_width: 2560,
                        output_height: 1440,
                        drawer_width: 380,
                        drawer_height: 420,
                    },
                    (0, 0),
                ));
                let rect = compute_drawer_rect(spec);
                let (serial, displaced) = state.niri.roadbed.drawers.open_drawer(
                    data.drawer_id.clone(),
                    rect,
                    output_origin,
                );
                if let Some(prev_id) = displaced {
                    if let Some(prev_surf) = state.niri.roadbed.drawer_surfaces.get(&prev_id) {
                        if prev_surf.is_alive() {
                            prev_surf.displaced(data.drawer_id.clone());
                        }
                    }
                }
                resource.configure(
                    serial,
                    rect.x,
                    rect.y,
                    rect.width,
                    rect.height,
                    rect.origin_x,
                    rect.origin_y,
                );
            }
            zlr_drawer_surface_v1::Request::Close => {
                state.niri.roadbed.drawers.close_drawer(&data.drawer_id);
            }
            zlr_drawer_surface_v1::Request::Destroy => {
                state.niri.roadbed.drawers.close_drawer(&data.drawer_id);
                state.niri.roadbed.drawer_surfaces.remove(&data.drawer_id);
            }
            _ => {}
        }
    }
}

impl GlobalDispatch<ZlrSidingManagerV1, EmptyData> for State {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZlrSidingManagerV1>,
        _data: &EmptyData,
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _data: &EmptyData) -> bool {
        client_is_privileged_shell(&client)
    }
}

impl Dispatch<ZlrSidingManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZlrSidingManagerV1,
        request: zlr_siding_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zlr_siding_manager_v1::Request::IssueToken {
                id,
                label,
                target_hz,
                mute,
                ttl_secs,
            } => {
                let muted = matches!(mute, WEnum::Value(zlr_siding_manager_v1::MutePolicy::Muted));
                let tok = state.niri.roadbed.siding.issue_token(
                    label,
                    Some(target_hz),
                    muted,
                    (ttl_secs > 0).then_some(u64::from(ttl_secs)),
                );
                let handle = data_init.init(
                    id,
                    SidingTokenData {
                        value: tok.value.clone(),
                    },
                );
                handle.token(tok.value, tok.expires_unix_secs as u32);
            }
            zlr_siding_manager_v1::Request::ListWindows => {
                for win in state.niri.roadbed.siding.windows() {
                    resource.siding_window(
                        win.window_id as u32,
                        win.label,
                        win.app_id,
                        win.title,
                        win.real_pid,
                        win.target_hz,
                        u32::from(win.muted),
                    );
                }
            }
            zlr_siding_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ZlrSidingTokenV1, SidingTokenData> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &ZlrSidingTokenV1,
        _request: zlr_siding_token_v1::Request,
        _data: &SidingTokenData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
    }
}

impl Dispatch<ZlrSidingWindowV1, SidingWindowData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZlrSidingWindowV1,
        request: zlr_siding_window_v1::Request,
        data: &SidingWindowData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zlr_siding_window_v1::Request::SetTargetHz { hz } => {
                state.niri.roadbed.siding.set_window_hz(data.window_id, hz);
            }
            zlr_siding_window_v1::Request::SetMute { muted } => {
                state
                    .niri
                    .roadbed
                    .siding
                    .set_window_muted(data.window_id, muted != 0);
            }
            zlr_siding_window_v1::Request::Promote => {
                state.niri.roadbed.siding.remove_window(data.window_id);
                state.niri.roadbed.siding_handles.remove(&data.window_id);
            }
            zlr_siding_window_v1::Request::Destroy => {
                state.niri.roadbed.siding_handles.remove(&data.window_id);
            }
            _ => {}
        }
    }
}

impl GlobalDispatch<ZlrAttentionManagerV1, EmptyData> for State {
    fn bind(
        state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZlrAttentionManagerV1>,
        _data: &EmptyData,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let mgr = data_init.init(resource, ());
        let active = state.niri.roadbed.trust.active_session();
        mgr.state(
            u32::from(active.is_some()),
            active.map(|s| s.client_bin.clone()),
        );
    }

    fn can_view(client: Client, _data: &EmptyData) -> bool {
        client_is_privileged_shell(&client)
    }
}

impl Dispatch<ZlrAttentionManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZlrAttentionManagerV1,
        request: zlr_attention_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let zlr_attention_manager_v1::Request::CreateAttentionSurface {
            id,
            surface,
            reason,
        } = request
        {
            let surface_id = state.niri.roadbed.next_attention_id;
            state.niri.roadbed.next_attention_id += 1;
            let handle = data_init.init(
                id,
                AttentionSurfaceData {
                    surface_id,
                    surface: surface.clone(),
                    reason,
                },
            );
            state
                .niri
                .roadbed
                .attention_surfaces
                .insert(surface_id, handle);
            state
                .niri
                .roadbed
                .attention_wl_surfaces
                .insert(surface_id, surface);
        }
    }
}

impl Dispatch<ZlrAttentionSurfaceV1, AttentionSurfaceData> for State {
    fn request(
        state: &mut Self,
        client: &Client,
        resource: &ZlrAttentionSurfaceV1,
        request: zlr_attention_surface_v1::Request,
        data: &AttentionSurfaceData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zlr_attention_surface_v1::Request::BeginGrab => {
                let exe_identity = client
                    .get_data::<ClientState>()
                    .and_then(|c| c.peer_exe_identity.as_ref())
                    .map(|id| roadbed_trust::ExeIdentity {
                        path: id.path.clone(),
                        dev: id.dev,
                        ino: id.ino,
                        uid: id.uid,
                        mode: id.mode,
                        is_file: id.is_file,
                    });
                match state.niri.roadbed.trust.begin_session(
                    data.surface_id,
                    exe_identity.as_ref(),
                    data.reason.clone(),
                ) {
                    Ok(session) => {
                        state
                            .niri
                            .roadbed
                            .attention_wl_surfaces
                            .insert(data.surface_id, data.surface.clone());
                        state.enter_roadbed_trust_grab();
                        resource.granted(session.nonce);
                    }
                    Err(TrustError::Disabled) => {
                        resource.denied(
                            zlr_attention_surface_v1::Error::UnauthorizedClient,
                            String::from("Trusted Attention plane is disabled"),
                        );
                    }
                    Err(TrustError::UnauthorizedClient(bin)) => {
                        resource.denied(
                            zlr_attention_surface_v1::Error::UnauthorizedClient,
                            format!(
                                "client binary '{bin}' is not authorized for Trusted Attention"
                            ),
                        );
                    }
                    Err(TrustError::AlreadyActive(holder)) => {
                        resource.denied(
                            zlr_attention_surface_v1::Error::AlreadyActive,
                            format!("Trusted Attention grab already held by '{holder}'"),
                        );
                    }
                }
            }
            zlr_attention_surface_v1::Request::EndGrab => {
                if state.niri.roadbed.trust.end_session(data.surface_id) {
                    state.niri.roadbed.clear_trust_badge();
                    state.niri.roadbed_sync_privacy_all();
                    state.update_keyboard_focus();
                    state.update_pointer_contents();
                    state.niri.queue_redraw_all();
                }
            }
            zlr_attention_surface_v1::Request::Destroy => {
                let ended = state.niri.roadbed.trust.end_session(data.surface_id);
                state
                    .niri
                    .roadbed
                    .attention_surfaces
                    .remove(&data.surface_id);
                state
                    .niri
                    .roadbed
                    .attention_wl_surfaces
                    .remove(&data.surface_id);
                if ended {
                    state.niri.roadbed.clear_trust_badge();
                    state.niri.roadbed_sync_privacy_all();
                    state.update_keyboard_focus();
                    state.update_pointer_contents();
                    state.niri.queue_redraw_all();
                }
            }
            _ => {}
        }
    }
}

impl GlobalDispatch<ZlrPrivacyManagerV1, EmptyData> for State {
    fn bind(
        state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZlrPrivacyManagerV1>,
        _data: &EmptyData,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let mgr = data_init.init(resource, ());
        mgr.screencast_status(state.niri.roadbed.privacy.active_screencasts());
    }

    fn can_view(client: Client, _data: &EmptyData) -> bool {
        client_is_privileged_shell(&client)
    }
}

impl Dispatch<ZlrPrivacyManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZlrPrivacyManagerV1,
        request: zlr_privacy_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zlr_privacy_manager_v1::Request::GetPrivacySurface { id, surface } => {
                data_init.init(id, PrivacySurfaceData { surface });
            }
            zlr_privacy_manager_v1::Request::QueryWindowRects => {
                for rect in state.niri.roadbed_window_rects() {
                    resource.window_rect(
                        rect.window_id as u32,
                        rect.app_id,
                        rect.title,
                        rect.output,
                        rect.x.round() as i32,
                        rect.y.round() as i32,
                        rect.width.round() as i32,
                        rect.height.round() as i32,
                        u32::from(rect.floating),
                        match rect.redaction {
                            RedactionMode::None => zlr_privacy_manager_v1::RedactionMode::None,
                            RedactionMode::SolidNord => {
                                zlr_privacy_manager_v1::RedactionMode::SolidNord
                            }
                            RedactionMode::HeavyBlur => {
                                zlr_privacy_manager_v1::RedactionMode::HeavyBlur
                            }
                            RedactionMode::Omit => zlr_privacy_manager_v1::RedactionMode::Omit,
                        },
                    );
                }
                resource.window_rects_done();
            }
            zlr_privacy_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl Dispatch<ZlrPrivacySurfaceV1, PrivacySurfaceData> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &ZlrPrivacySurfaceV1,
        request: zlr_privacy_surface_v1::Request,
        data: &PrivacySurfaceData,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let zlr_privacy_surface_v1::Request::SetRedaction { mode } = request {
            let mode = match mode {
                WEnum::Value(m) => RedactionMode::from_u32(m as u32),
                WEnum::Unknown(v) => RedactionMode::from_u32(v),
            };
            // Store on the wl_surface data_map so pre-map tags survive initial map and unmap/remap.
            with_states(&data.surface, |states| {
                let priv_data = states
                    .data_map
                    .get_or_insert(RoadbedSurfacePrivacy::default);
                *priv_data.0.lock().unwrap() = if mode == RedactionMode::None {
                    None
                } else {
                    Some(mode)
                };
            });
            state.niri.roadbed_sync_privacy_all();
            state.niri.queue_redraw_all();
        }
    }
}

impl GlobalDispatch<ZlrPanelCareV1, EmptyData> for State {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZlrPanelCareV1>,
        _data: &EmptyData,
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }

    fn can_view(client: Client, _data: &EmptyData) -> bool {
        client_is_privileged_shell(&client)
    }
}

impl Dispatch<ZlrPanelCareV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZlrPanelCareV1,
        request: zlr_panel_care_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zlr_panel_care_v1::Request::SetBlank {
                output_name,
                blanked,
            } => {
                state
                    .niri
                    .roadbed
                    .oled
                    .set_blank(output_name.as_deref(), blanked != 0);
                state.niri.queue_redraw_all();
            }
            zlr_panel_care_v1::Request::SetMicroShift {
                max_px,
                interval_secs,
            } => {
                state
                    .niri
                    .roadbed
                    .oled
                    .set_micro_shift(max_px, u64::from(interval_secs));
            }
            zlr_panel_care_v1::Request::QueryStatus => {
                let outputs: Vec<String> = state
                    .niri
                    .global_space
                    .outputs()
                    .map(|o| o.name())
                    .collect();
                for s in state.niri.roadbed.oled.statuses(&outputs) {
                    resource.status(
                        s.output_name,
                        s.shift_x,
                        s.shift_y,
                        u32::from(s.blanked),
                        s.static_dwell_secs as u32,
                        s.peak_zone_label,
                    );
                }
            }
            zlr_panel_care_v1::Request::QueryIdleInhibitors => {
                state.niri.refresh_idle_inhibit();
                for inh in state.niri.roadbed.oled.inhibitors() {
                    resource.idle_inhibitor(
                        inh.app_id.clone(),
                        inh.title.clone(),
                        inh.pid,
                        inh.output_name.clone(),
                    );
                }
                resource.idle_inhibitors_done();
            }
            zlr_panel_care_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl GlobalDispatch<ZlrPbpManagerV1, EmptyData> for State {
    fn bind(
        state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZlrPbpManagerV1>,
        _data: &EmptyData,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let mgr = data_init.init(resource, ());
        let pbp = &state.niri.roadbed.pbp;
        let mode = match pbp.mode {
            TopologyMode::Dual => zlr_pbp_manager_v1::TopologyMode::Dual,
            TopologyMode::Span32x9 => zlr_pbp_manager_v1::TopologyMode::Span32x9,
            TopologyMode::FocusCenterRails => zlr_pbp_manager_v1::TopologyMode::FocusCenterRails,
        };
        mgr.state(
            mode,
            pbp.primary_output.clone(),
            pbp.secondary_output.clone(),
            pbp.physical_width_mm,
            pbp.physical_height_mm,
        );
    }

    fn can_view(client: Client, _data: &EmptyData) -> bool {
        client_is_privileged_shell(&client)
    }
}

impl Dispatch<ZlrPbpManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZlrPbpManagerV1,
        request: zlr_pbp_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zlr_pbp_manager_v1::Request::SetMode { mode: _ } => {
                // Virtual spanning modes are Phase 2 scaffolding; report the actual active mode.
                let pbp = &state.niri.roadbed.pbp;
                resource.state(
                    zlr_pbp_manager_v1::TopologyMode::Dual,
                    pbp.primary_output.clone(),
                    pbp.secondary_output.clone(),
                    pbp.physical_width_mm,
                    pbp.physical_height_mm,
                );
            }
            zlr_pbp_manager_v1::Request::QueryState => {
                let pbp = &state.niri.roadbed.pbp;
                let mode = match pbp.mode {
                    TopologyMode::Dual => zlr_pbp_manager_v1::TopologyMode::Dual,
                    TopologyMode::Span32x9 => zlr_pbp_manager_v1::TopologyMode::Span32x9,
                    TopologyMode::FocusCenterRails => {
                        zlr_pbp_manager_v1::TopologyMode::FocusCenterRails
                    }
                };
                resource.state(
                    mode,
                    pbp.primary_output.clone(),
                    pbp.secondary_output.clone(),
                    pbp.physical_width_mm,
                    pbp.physical_height_mm,
                );
            }
            zlr_pbp_manager_v1::Request::BeginOutputTx => {
                resource.tx_result(
                    0,
                    0,
                    String::from("atomic output transactions are not implemented in v0.1.0"),
                );
            }
            zlr_pbp_manager_v1::Request::CommitOutputTx { tx_id }
            | zlr_pbp_manager_v1::Request::RollbackOutputTx { tx_id } => {
                resource.tx_result(
                    tx_id,
                    0,
                    String::from("atomic output transactions are not implemented in v0.1.0"),
                );
            }
            zlr_pbp_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}

impl GlobalDispatch<ZlrTracksManagerV1, EmptyData> for State {
    fn bind(
        state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<ZlrTracksManagerV1>,
        _data: &EmptyData,
        data_init: &mut DataInit<'_, Self>,
    ) {
        let mgr = data_init.init(resource, ());
        mgr.profile_changed(state.niri.roadbed.tracks.profile().to_owned());
    }

    fn can_view(client: Client, _data: &EmptyData) -> bool {
        client_is_privileged_shell(&client)
    }
}

impl Dispatch<ZlrTracksManagerV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        resource: &ZlrTracksManagerV1,
        request: zlr_tracks_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        match request {
            zlr_tracks_manager_v1::Request::UpsertTrack {
                track_id,
                name,
                project,
                repo_path,
            } => {
                state
                    .niri
                    .roadbed
                    .tracks
                    .upsert_track(track_id, name, project, repo_path);
            }
            zlr_tracks_manager_v1::Request::ActivateTrack { track_id } => {
                state.niri.roadbed.tracks.activate_track(&track_id);
            }
            zlr_tracks_manager_v1::Request::SetTrackLamp {
                track_id,
                state: lamp,
            } => {
                let lamp = match lamp {
                    WEnum::Value(l) => LampState::from_u32(l as u32),
                    WEnum::Unknown(v) => LampState::from_u32(v),
                };
                state.niri.roadbed.tracks.set_lamp(&track_id, lamp);
            }
            zlr_tracks_manager_v1::Request::SetProfile { profile } => {
                if let Ok(applied) = state.niri.roadbed.tracks.set_profile(&profile) {
                    resource.profile_changed(applied);
                }
            }
            zlr_tracks_manager_v1::Request::ListTracks => {
                for t in state.niri.roadbed.tracks.tracks() {
                    let lamp = match t.lamp {
                        LampState::Idle => zlr_tracks_manager_v1::LampState::Idle,
                        LampState::Active => zlr_tracks_manager_v1::LampState::Active,
                        LampState::Warn => zlr_tracks_manager_v1::LampState::Warn,
                        LampState::Alarm => zlr_tracks_manager_v1::LampState::Alarm,
                        LampState::Ok => zlr_tracks_manager_v1::LampState::Ok,
                    };
                    resource.track(
                        t.id,
                        t.name,
                        t.project,
                        t.repo_path,
                        u32::from(t.active),
                        lamp,
                    );
                }
                resource.tracks_done();
            }
            zlr_tracks_manager_v1::Request::Destroy => {}
            _ => {}
        }
    }
}
