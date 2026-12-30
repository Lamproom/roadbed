use std::path::Path;

use niri_config::{BlockOutKind, BlockOutTarget, Config};
use roadbed_siding::{compute_drawer_rect, AnchorSpec, DrawerEdge};
use roadbed_trust::RedactionMode;
use smithay::wayland::compositor::with_states;
use wayland_client::protocol::wl_pointer;

use super::client::ClientId;
use super::*;
use crate::layout::LayoutElement as _;
use crate::niri::KeyboardFocus;
use crate::roadbed::RoadbedSurfacePrivacy;

fn map_window(
    f: &mut Fixture,
    id: ClientId,
    app_id: Option<&str>,
) -> wayland_client::protocol::wl_surface::WlSurface {
    let win = f.client(id).create_window();
    let surface = win.surface.clone();
    if let Some(app_id) = app_id {
        win.xdg_toplevel.set_app_id(String::from(app_id));
    }
    win.commit();
    f.roundtrip(id);
    let win = f.client(id).window(&surface);
    win.attach_new_buffer();
    win.set_size(400, 300);
    win.ack_last_and_commit();
    f.double_roundtrip(id);
    surface
}

#[test]
fn privacy_pre_map_tag_survives_unmap_and_post_map_app_id_updates_rule() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    // Create window and tag server wl_surface BEFORE initial map.
    let win = f.client(id).create_window();
    let surface = win.surface.clone();
    win.xdg_toplevel
        .set_app_id(String::from("com.example.normal"));
    win.commit();
    f.roundtrip(id);

    let srv_surf = f
        .niri()
        .unmapped_windows
        .keys()
        .next()
        .cloned()
        .expect("unmapped server surface");
    with_states(&srv_surf, |states| {
        let tag = states
            .data_map
            .get_or_insert(RoadbedSurfacePrivacy::default);
        *tag.0.lock().unwrap() = Some(RedactionMode::Omit);
    });

    // Map: pre-map Omit must apply immediately.
    let win = f.client(id).window(&surface);
    win.attach_new_buffer();
    win.set_size(400, 300);
    win.ack_last_and_commit();
    f.double_roundtrip(id);

    {
        let (mapped, _) = f
            .niri()
            .layout
            .find_window_and_output(&srv_surf)
            .expect("mapped window");
        let rule = mapped.effective_block_out_from().expect("block out set");
        assert_eq!(rule.target, BlockOutTarget::ScreenCapture);
        assert_eq!(rule.kind, BlockOutKind::Hide);
    }

    // Post-map app_id change on a second untagged window must recompute privacy immediately (S4).
    let surface2 = map_window(&mut f, id, Some("com.example.benign"));
    let srv_surf2 = f
        .niri()
        .layout
        .windows()
        .find_map(|m| {
            let s = m.1.toplevel().wl_surface();
            (s != &srv_surf).then(|| s.clone())
        })
        .expect("second server surface");
    assert!(f
        .niri()
        .layout
        .find_window_and_output(&srv_surf2)
        .unwrap()
        .0
        .effective_block_out_from()
        .is_none());

    let win2 = f.client(id).window(&surface2);
    win2.xdg_toplevel
        .set_app_id(String::from("org.keepassxc.KeePassXC"));
    win2.commit();
    f.double_roundtrip(id);

    let rule2 = f
        .niri()
        .layout
        .find_window_and_output(&srv_surf2)
        .unwrap()
        .0
        .effective_block_out_from()
        .expect("redacted after app_id change");
    assert_eq!(rule2.target, BlockOutTarget::ScreenCapture);
    assert_eq!(rule2.kind, BlockOutKind::Fill);

    // Unmap and remap first window: wl_surface tag must persist (S2).
    let win = f.client(id).window(&surface);
    win.surface.attach(None, 0, 0);
    win.commit();
    f.double_roundtrip(id);

    let win = f.client(id).window(&surface);
    win.commit();
    f.roundtrip(id);
    let win = f.client(id).window(&surface);
    win.attach_new_buffer();
    win.set_size(400, 300);
    win.ack_last_and_commit();
    f.double_roundtrip(id);

    let rule_after = f
        .niri()
        .layout
        .find_window_and_output(&srv_surf)
        .unwrap()
        .0
        .effective_block_out_from()
        .expect("pre-map tag survived unmap/remap");
    assert_eq!(rule_after.kind, BlockOutKind::Hide);
}

#[test]
fn trusted_attention_grabs_focus_isolates_pointer_and_blocks_virtual_press() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    let _surface = map_window(&mut f, id, Some("kitty"));

    let trust_wl = f
        .niri()
        .layout
        .windows()
        .next()
        .unwrap()
        .1
        .toplevel()
        .wl_surface()
        .clone();

    // Production default rejects non-root / unlisted binaries (S6).
    let fake_bin = Path::new("/tmp/broker-dialog");
    assert!(f
        .niri()
        .roadbed
        .trust
        .begin_session(99, Some(fake_bin), "spoof".into())
        .is_err());

    // Start valid grab (using test helper for root-ownership check).
    let exe = std::env::current_exe().unwrap();
    f.niri()
        .roadbed
        .trust
        .set_allow_bins(vec![exe.display().to_string()]);
    f.niri()
        .roadbed
        .trust
        .set_require_root_owned_for_tests(false);
    let session = f
        .niri()
        .roadbed
        .trust
        .begin_session(42, Some(&exe), "YubiKey touch".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl.clone());
    f.niri().roadbed_sync_privacy_all();
    f.niri_state().update_keyboard_focus();

    assert!(matches!(
        &f.niri().keyboard_focus,
        KeyboardFocus::TrustedAttention { surface } if surface == &trust_wl
    ));
    let trust_block = f
        .niri()
        .layout
        .find_window_and_output(&trust_wl)
        .unwrap()
        .0
        .effective_block_out_from()
        .expect("trust surface excluded from capture");
    assert_eq!(trust_block.target, BlockOutTarget::ScreenCapture);
    assert_eq!(trust_block.kind, BlockOutKind::Hide);

    // Clicking outside the centered Trust surface must hit no background window (S1).
    let outside = f.niri().contents_under((10., 10.).into());
    assert!(outside.surface.is_none());

    // Virtual pointer press increments blocked counter while release is forwarded (S9).
    let ptr = f.client(id).state.virtual_pointer();
    ptr.button(0, 272, wl_pointer::ButtonState::Pressed);
    f.roundtrip(id);
    assert_eq!(f.niri().roadbed.trust.blocked_synthetic_inputs(), 1);
    ptr.button(1, 272, wl_pointer::ButtonState::Released);
    f.roundtrip(id);
    assert_eq!(f.niri().roadbed.trust.blocked_synthetic_inputs(), 1);

    assert!(f.niri().roadbed.trust.end_session(42));
    f.niri().roadbed.clear_trust_badge();
    f.niri_state().update_keyboard_focus();
    assert!(!matches!(
        f.niri().keyboard_focus,
        KeyboardFocus::TrustedAttention { .. }
    ));
}

#[test]
fn siding_registers_paces_blocks_steal_and_unregisters_on_unmap() {
    let cfg = Config::parse(
        Path::new("test.kdl"),
        r#"
workspace "1"
workspace "10"
window-rule {
    match app-id="godot"
    open-on-workspace "10"
}
"#,
    )
    .config
    .unwrap();
    let mut f = Fixture::with_config(cfg);
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    // First window stays on workspace 1.
    let _main_win = map_window(&mut f, id, Some("kitty"));

    // Spawn a second window routed to workspace "10" by window-rule; compositor.rs must auto-register it.
    let surface2 = map_window(&mut f, id, Some("godot"));
    let siding_windows = f.niri().roadbed.siding.windows();
    assert_eq!(siding_windows.len(), 1);
    let wid = siding_windows[0].window_id;

    let _ = f.niri().send_roadbed_siding_frames();
    assert_eq!(f.niri().roadbed.siding.windows()[0].frame_seq, 1);
    assert_eq!(
        f.niri().roadbed.siding.check_focus_request(wid, false),
        roadbed_siding::FocusDecision::BlockSidingSteal
    );

    // Unmapping cleans up Siding tracking (S11).
    let win2 = f.client(id).window(&surface2);
    win2.surface.attach(None, 0, 0);
    win2.commit();
    f.double_roundtrip(id);
    assert!(f.niri().roadbed.siding.windows().is_empty());
}

#[test]
fn drawer_dp2_global_coords_and_window_rects_active_only() {
    let mut f = Fixture::new();
    f.add_output(1, (2560, 1440));
    f.add_output(2, (2560, 1440));
    let id = f.add_client();

    let rect = compute_drawer_rect(AnchorSpec {
        edge: DrawerEdge::Top,
        icon_x: 100,
        icon_y: 0,
        icon_width: 32,
        icon_height: 36,
        inset: 6,
        output_width: 2560,
        output_height: 1440,
        drawer_width: 360,
        drawer_height: 400,
    });
    f.niri()
        .roadbed
        .drawers
        .open_drawer("roundhouse".into(), rect, (2560, 0));

    // Click inside DP-2 drawer in global coords must NOT dismiss it (S14).
    let inside = f
        .niri()
        .roadbed
        .drawers
        .on_pointer_press(2560 + rect.x + 20, rect.y + 20);
    assert!(inside.dismissed_drawer.is_none());
    assert!(f.niri().roadbed.drawers.active_drawer().is_some());

    // Click outside dismisses with DP-2 local coords and forwards press.
    let outside = f.niri().roadbed.drawers.on_pointer_press(2560 + 1800, 900);
    assert_eq!(outside.dismissed_drawer.as_deref(), Some("roundhouse"));
    assert_eq!(outside.local_x, 1800);
    assert!(outside.forward_to_target);

    // Windows on inactive workspaces must be excluded from roadbed_window_rects() (S15).
    let _w1 = map_window(&mut f, id, Some("kitty"));
    assert_eq!(f.niri().roadbed_window_rects().len(), 1);
    f.niri().layout.switch_workspace_down(false);
    assert!(f.niri().roadbed_window_rects().is_empty());
}

#[test]
fn oled_blanking_marks_output_blanked() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let name = f.niri_output(1).name();
    assert!(!f.niri().roadbed.oled.is_blanked(&name));
    f.niri().roadbed.oled.set_blank(Some(&name), true);
    assert!(f.niri().roadbed.oled.is_blanked(&name));
    f.niri().roadbed.oled.record_dwell(&name, 180);
    assert_ne!(f.niri().roadbed.oled.current_shift(), (0, 0));
}
