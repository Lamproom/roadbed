//! Privileged Wayland globals for Roadbed (`zlr_*_v1`), advertised exclusively
//! on the `0600` `roadbed-shell.sock` listener to same-UID non-sandboxed clients.

use std::sync::Mutex;

use roadbed_proto::security::PrivilegedClientGate;
use roadbed_proto::server::drawer::zlr_drawer_manager_v1::{self, ZlrDrawerManagerV1};
use roadbed_proto::server::drawer::zlr_drawer_surface_v1::{self, ZlrDrawerSurfaceV1};
use roadbed_proto::server::siding::zlr_siding_manager_v1::{self, ZlrSidingManagerV1};
use roadbed_proto::server::siding::zlr_siding_token_v1::{self, ZlrSidingTokenV1};
use roadbed_proto::server::siding::zlr_siding_window_v1::{self, ZlrSidingWindowV1};
use roadbed_siding::{compute_drawer_rect, AnchorSpec, DrawerEdge};
use smithay::reexports::wayland_server::backend::GlobalId;
use smithay::reexports::wayland_server::{
    Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource, WEnum,
};

use crate::niri::{ClientState, State};
use crate::protocols::EmptyData;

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
}

impl RoadbedProtocolsState {
    pub fn new(display: &DisplayHandle) -> Self {
        let drawer_global =
            display.create_global::<State, ZlrDrawerManagerV1, _>(1, EmptyData);
        let siding_global =
            display.create_global::<State, ZlrSidingManagerV1, _>(1, EmptyData);
        Self {
            drawer_global,
            siding_global,
        }
    }
}

/// Per-surface drawer anchor state attached to a `zlr_drawer_surface_v1`.
pub struct DrawerSurfaceData {
    pub drawer_id: String,
    pub anchor: Mutex<Option<AnchorSpec>>,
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
        mgr.active_drawer(state.niri.roadbed.drawers.active_drawer().map(str::to_owned));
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
            state
                .niri
                .roadbed
                .drawer_surfaces
                .insert(drawer_id, surf);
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
                let (output_width, output_height) = state
                    .niri
                    .global_space
                    .outputs()
                    .find(|o| {
                        output_name
                            .as_deref()
                            .is_none_or(|name| o.name() == name)
                    })
                    .and_then(|o| o.current_mode())
                    .map(|m| (m.size.w.max(1), m.size.h.max(1)))
                    .unwrap_or((2560, 1440));
                *data.anchor.lock().unwrap() = Some(AnchorSpec {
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
                });
            }
            zlr_drawer_surface_v1::Request::SetBackdrop { .. }
            | zlr_drawer_surface_v1::Request::SetSpring { .. } => {}
            zlr_drawer_surface_v1::Request::Open => {
                let spec = data.anchor.lock().unwrap().unwrap_or(AnchorSpec {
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
                });
                let rect = compute_drawer_rect(spec);
                let (serial, displaced) = state
                    .niri
                    .roadbed
                    .drawers
                    .open_drawer(data.drawer_id.clone(), rect);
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
                let muted = matches!(
                    mute,
                    WEnum::Value(zlr_siding_manager_v1::MutePolicy::Muted)
                );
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
