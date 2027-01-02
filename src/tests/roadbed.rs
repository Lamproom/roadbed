use std::path::Path;
use std::sync::atomic::Ordering;

use niri_config::{BlockOutKind, BlockOutTarget, Config};
use roadbed_siding::{compute_drawer_rect, AnchorSpec, DrawerEdge};
use roadbed_trust::{ExeIdentity, RedactionMode};
use smithay::backend::input::{ButtonState, InputEvent, InputTime, KeyState, Keycode};
use smithay::input::pointer::MotionEvent;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface as ServerWlSurface;
use smithay::reexports::wayland_server::Resource as _;
use smithay::utils::{Logical, Point, SERIAL_COUNTER};
use smithay::wayland::compositor::with_states;
use smithay::wayland::input_method::InputMethodSeat as _;
use wayland_client::protocol::{wl_keyboard, wl_pointer};
use wayland_client::Proxy as _;

use super::client::{ClientId, KeyboardEvent, SyncData};
use super::*;
use crate::layout::LayoutElement as _;
use crate::niri::KeyboardFocus;
use crate::roadbed::RoadbedSurfacePrivacy;
use crate::tests::test_input_backend::{
    TestInputBackend, TestKeyboardKeyEvent, TestPointerButtonEvent,
};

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

    // Production default rejects non-root / unlisted binaries (S6 / N3).
    let fake_bin = ExeIdentity {
        path: Path::new("/tmp/broker-dialog").to_path_buf(),
        dev: 1,
        ino: 2,
        uid: 1000,
        mode: 0o100755,
        is_file: true,
    };
    assert!(f
        .niri()
        .roadbed
        .trust
        .begin_session(99, Some(&fake_bin), "spoof".into())
        .is_err());

    // Start valid grab (using test helper for root-ownership check).
    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
        .begin_session(42, Some(&exe_id), "YubiKey touch".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl.clone());
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();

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
fn trusted_attention_bypasses_ime_grab_and_blocks_ime_virtual_input() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id_a = f.add_client();
    let surface_a = map_window(&mut f, id_a, Some("trust-ui"));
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

    // Unrestricted client B takes the zwp_input_method_v2 keyboard grab and creates a virtual keyboard.
    let id_b = f.add_client();
    let _grab = f.client(id_b).state.grab_input_method_keyboard();
    let vk = f.client(id_b).state.virtual_keyboard();
    let devnull = std::fs::File::open("/dev/null").unwrap();
    use std::os::fd::AsFd as _;
    vk.keymap(
        wl_keyboard::KeymapFormat::NoKeymap as u32,
        devnull.as_fd(),
        0,
    );
    f.roundtrip(id_b);
    assert!(f.niri().seat.input_method().keyboard_grabbed());

    // Enter Trusted Attention on client A.
    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
        .begin_session(77, Some(&exe_id), "passphrase".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl);
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();
    f.roundtrip(id_a);
    let _ = f
        .client(id_a)
        .state
        .recent_keyboard_events(&surface_a)
        .count();

    // Physical key press/release must bypass client B's IME grab and reach client A (N1).
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(100),
            code: Keycode::new(38),
            state: KeyState::Pressed,
            count: 1,
        },
    });
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(200),
            code: Keycode::new(38),
            state: KeyState::Released,
            count: 2,
        },
    });
    f.roundtrip(id_a);
    f.roundtrip(id_b);

    assert!(
        f.client(id_b).state.ime_grab_keys.is_empty(),
        "IME grab sniffed physical keys during Trust"
    );
    let a_keys: Vec<_> = f
        .client(id_a)
        .state
        .recent_keyboard_events(&surface_a)
        .filter(|e| matches!(e, KeyboardEvent::Key { key: 30, .. }))
        .collect();
    assert_eq!(a_keys.len(), 2, "Trust surface missed physical keys");

    // IME virtual keyboard press and all modifiers (including zero clear) must be blocked (N1/N5/R3-7).
    vk.key(1, 30, wl_keyboard::KeyState::Pressed as u32);
    vk.modifiers(0, 1, 0, 0);
    vk.modifiers(0, 0, 2, 0);
    vk.modifiers(0, 0, 0, 1);
    vk.modifiers(0, 0, 0, 0);
    // Key release passes through without incrementing blocked count.
    vk.key(2, 30, wl_keyboard::KeyState::Released as u32);
    f.roundtrip(id_b);
    f.roundtrip(id_a);

    assert_eq!(f.niri().roadbed.trust.blocked_synthetic_inputs(), 5);
    let injected_keys = f
        .client(id_a)
        .state
        .recent_keyboard_events(&surface_a)
        .filter(|e| {
            matches!(
                e,
                KeyboardEvent::Key {
                    key: 30,
                    state: wl_keyboard::KeyState::Pressed,
                }
            )
        })
        .count();
    assert_eq!(injected_keys, 0);

    // After Trust ends, physical keys go to the IME grab again.
    assert!(f.niri().roadbed.trust.end_session(77));
    f.niri().roadbed.clear_trust_badge();
    f.niri_state().update_keyboard_focus();
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(300),
            code: Keycode::new(38),
            state: KeyState::Pressed,
            count: 3,
        },
    });
    f.roundtrip(id_b);
    assert_eq!(f.client(id_b).state.ime_grab_keys.len(), 1);
}

#[test]
fn trusted_attention_blocks_background_clicks_pins_output_and_paces_bare_surface() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    f.add_output(2, (1920, 1080));
    let out1 = f.niri_output(1);
    let id = f.add_client();
    let _bg = map_window(&mut f, id, Some("kitty"));

    // Create a bare wl_surface with no xdg or layer role and request a frame callback.
    let frame_done = std::sync::Arc::new(SyncData::default());
    let bare = {
        let client = f.client(id);
        let bare = client.state.create_surface();
        let buf =
            client
                .state
                .spbm
                .as_ref()
                .unwrap()
                .create_u32_rgba_buffer(0, 0, 0, 0, &client.qh, ());
        bare.attach(Some(&buf), 0, 0);
        bare.frame(&client.qh, frame_done.clone());
        bare.commit();
        bare
    };
    f.roundtrip(id);

    let dh = f.niri().display_handle.clone();
    let srv_client = f
        .niri()
        .layout
        .windows()
        .next()
        .unwrap()
        .1
        .toplevel()
        .wl_surface()
        .client()
        .unwrap();
    let srv_bare: ServerWlSurface = srv_client
        .object_from_protocol_id(&dh, bare.id().protocol_id())
        .expect("server bare wl_surface");

    // Start Trust pinned to output 1.
    f.niri_focus_output(1);
    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
        .begin_session(88, Some(&exe_id), "sudo".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, srv_bare);
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();

    // Background window and workspace hit tests must return None during Trust (N2).
    assert!(f.niri().window_under(Point::from((100., 100.))).is_none());
    assert!(f
        .niri()
        .workspace_under(false, Point::from((100., 100.)))
        .is_none());

    // Physical click on output 2 must NOT shift active_output or move the pinned Trust prompt (N2).
    let pointer = f.niri().seat.get_pointer().unwrap();
    let state = f.niri_state();
    pointer.motion(
        state,
        None,
        &MotionEvent {
            location: Point::<f64, Logical>::from((2500., 500.)),
            serial: SERIAL_COUNTER.next_serial(),
            time: InputTime::from_micros(100),
        },
    );
    state.process_input_event(InputEvent::<TestInputBackend>::PointerButton {
        event: TestPointerButtonEvent {
            time: InputTime::from_micros(110),
            code: 0x110,
            state: ButtonState::Pressed,
        },
    });
    assert_eq!(f.niri().layout.active_output(), Some(&out1));
    assert_eq!(f.niri().roadbed_trust_output(), Some(&out1));

    // Frame callback on bare Trust wl_surface must fire when output 1 sends frame callbacks (N6).
    f.niri().send_frame_callbacks(&out1, true);
    f.roundtrip(id);
    assert!(frame_done.done.load(Ordering::Relaxed));
}

#[test]
fn trusted_attention_dismisses_popup_grab_and_preserves_focus_on_click_and_repeat() {
    let cfg = Config::parse(
        Path::new("test.kdl"),
        r#"
input {
    keyboard {
        repeat-delay 15
        repeat-rate 100
    }
}
"#,
    )
    .config
    .unwrap();
    let mut f = Fixture::with_config(cfg);
    f.add_output(1, (1920, 1080));
    let id_a = f.add_client();
    let surface_a = map_window(&mut f, id_a, Some("attacker"));
    let parent_xdg = f.client(id_a).window(&surface_a).xdg_surface.clone();
    let seat_a = f.client(id_a).state.seats.keys().next().unwrap().clone();

    let id_b = f.add_client();
    let surface_b = map_window(&mut f, id_b, Some("trust-ui"));
    let trust_wl = f
        .niri()
        .layout
        .windows()
        .find_map(|m| {
            let s = m.1.toplevel().wl_surface();
            let app = crate::utils::with_toplevel_role(m.1.toplevel(), |r| r.app_id.clone());
            (app.as_deref() == Some("trust-ui")).then(|| s.clone())
        })
        .unwrap();

    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
        .begin_session(91, Some(&exe_id), "sudo".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl.clone());
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();
    f.roundtrip(id_a);
    f.roundtrip(id_b);
    let _ = f
        .client(id_a)
        .state
        .recent_keyboard_events(&surface_a)
        .count();
    let _ = f
        .client(id_b)
        .state
        .recent_keyboard_events(&surface_b)
        .count();

    // Attacker creates a popup and attempts xdg_popup.grab during Trust (R3-1).
    let (pop_surf, _pop_xdg, popup) = f.client(id_a).state.create_popup(&parent_xdg);
    popup.grab(&seat_a, 0);
    pop_surf.commit();
    f.double_roundtrip(id_a);

    assert!(f.niri().popup_grab.is_none());
    assert!(f.client(id_a).state.popup_done_count >= 1);
    assert_eq!(
        f.niri().seat.get_keyboard().unwrap().current_focus(),
        Some(trust_wl.clone())
    );

    // Click outside popup and send physical key press + release.
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::PointerButton {
        event: TestPointerButtonEvent {
            time: InputTime::from_micros(50),
            code: 0x110,
            state: ButtonState::Pressed,
        },
    });
    state.process_input_event(InputEvent::<TestInputBackend>::PointerButton {
        event: TestPointerButtonEvent {
            time: InputTime::from_micros(60),
            code: 0x110,
            state: ButtonState::Released,
        },
    });
    // Hold physical key 38 past repeat-delay so the v10 repeat bypass path fires (R3-1 / R4-5).
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(70),
            code: Keycode::new(38),
            state: KeyState::Pressed,
            count: 1,
        },
    });
    assert!(
        f.niri().key_repeat.is_repeating(),
        "key_repeat not armed; repeat_info={:?}",
        f.niri().seat.get_keyboard().unwrap().repeat_info()
    );
    for _ in 0..10 {
        std::thread::sleep(std::time::Duration::from_millis(6));
        f.state.server.dispatch();
        f.dispatch();
    }
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(130_000),
            code: Keycode::new(38),
            state: KeyState::Released,
            count: 2,
        },
    });
    f.roundtrip(id_a);
    f.roundtrip(id_b);

    assert_eq!(
        f.niri().seat.get_keyboard().unwrap().current_focus(),
        Some(trust_wl)
    );
    assert_eq!(
        f.client(id_a)
            .state
            .recent_keyboard_events(&surface_a)
            .count(),
        0
    );
    let b_events: Vec<_> = f
        .client(id_b)
        .state
        .recent_keyboard_events(&surface_b)
        .collect();
    assert!(b_events.iter().any(|e| matches!(
        e,
        KeyboardEvent::Key {
            key: 30,
            state: wl_keyboard::KeyState::Pressed
        }
    )));
    assert!(
        b_events.iter().any(|e| matches!(
            e,
            KeyboardEvent::Key {
                key: 30,
                state: wl_keyboard::KeyState::Repeated
            }
        )),
        "expected v10 Repeated key event on Trust surface, got {b_events:?}"
    );
}

#[test]
fn trusted_attention_clears_held_virtual_keys_repeat_and_modifiers_on_entry() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id_a = f.add_client();
    let surface_a = map_window(&mut f, id_a, Some("trust-ui"));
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

    let id_b = f.add_client();
    let vk = f.client(id_b).state.virtual_keyboard();
    let devnull = std::fs::File::open("/dev/null").unwrap();
    use std::os::fd::AsFd as _;
    vk.keymap(
        wl_keyboard::KeymapFormat::NoKeymap as u32,
        devnull.as_fd(),
        0,
    );
    // Hold Enter (evdev 28 / Keycode 36) and dirty modifiers before Trust begins (R3-2 / R3-7).
    vk.modifiers(1, 1, 2, 0);
    vk.key(1, 28, wl_keyboard::KeyState::Pressed as u32);
    f.roundtrip(id_b);
    assert!(f.niri().key_repeat.is_repeating());

    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
        .begin_session(92, Some(&exe_id), "approve".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl);
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();
    f.roundtrip(id_a);

    assert!(!f.niri().key_repeat.is_repeating());
    let mods = f.niri().seat.get_keyboard().unwrap().modifier_state();
    assert_eq!(mods.serialized.depressed, 0);
    assert_eq!(mods.serialized.latched, 0);
    assert_eq!(mods.serialized.locked, 0);
    assert!(
        f.client(id_a)
            .state
            .recent_keyboard_events(&surface_a)
            .all(|e| match e {
                KeyboardEvent::Enter { keys } => keys.is_empty(),
                _ => true,
            }),
        "held virtual key leaked into Trust Enter event"
    );

    // Physical Enter press must NOT be absorbed by the cleared virtual key.
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(200),
            code: Keycode::new(36),
            state: KeyState::Pressed,
            count: 1,
        },
    });
    f.roundtrip(id_a);
    assert!(f
        .client(id_a)
        .state
        .recent_keyboard_events(&surface_a)
        .any(|e| matches!(
            e,
            KeyboardEvent::Key {
                key: 28,
                state: wl_keyboard::KeyState::Pressed
            }
        )));

    // Zero modifier clear from virtual keyboard during Trust must be rejected (R3-7).
    vk.modifiers(0, 0, 0, 0);
    f.roundtrip(id_b);
    assert_eq!(f.niri().roadbed.trust.blocked_synthetic_inputs(), 1);
}

#[test]
fn trusted_attention_blocks_focus_follows_mouse_output_switch() {
    let cfg = Config::parse(
        Path::new("test.kdl"),
        r#"
input {
    focus-follows-mouse
}
"#,
    )
    .config
    .unwrap();
    let mut f = Fixture::with_config(cfg);
    f.add_output(1, (1920, 1080));
    f.add_output(2, (1920, 1080));
    let out1 = f.niri_output(1);
    let out2 = f.niri_output(2);
    let id = f.add_client();
    let _w = map_window(&mut f, id, Some("trust-ui"));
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

    f.niri_focus_output(1);
    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
        .begin_session(93, Some(&exe_id), "sudo".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl);
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();

    let new_focus = crate::niri::PointContents {
        output: Some(out2),
        ..Default::default()
    };
    f.niri()
        .handle_focus_follows_mouse(Point::from((100., 100.)), &new_focus);
    assert_eq!(f.niri().layout.active_output(), Some(&out1));
}

#[test]
fn trusted_attention_clears_stale_suppressed_keys_from_virtual_bind() {
    let cfg = Config::parse(
        Path::new("test.kdl"),
        r#"
binds {
    Super+Return { focus-column-left; }
}
"#,
    )
    .config
    .unwrap();
    let mut f = Fixture::with_config(cfg);
    f.add_output(1, (1920, 1080));
    let id_a = f.add_client();
    let surface_a = map_window(&mut f, id_a, Some("trust-ui"));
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

    let id_b = f.add_client();
    let vk = f.client(id_b).state.virtual_keyboard();
    let devnull = std::fs::File::open("/dev/null").unwrap();
    use std::os::fd::AsFd as _;
    vk.keymap(
        wl_keyboard::KeymapFormat::NoKeymap as u32,
        devnull.as_fd(),
        0,
    );
    // Hold Super_L (125) + Return (28) via virtual keyboard so Return enters suppressed_keys.
    vk.key(1, 125, wl_keyboard::KeyState::Pressed as u32);
    vk.key(2, 28, wl_keyboard::KeyState::Pressed as u32);
    f.roundtrip(id_b);
    assert!(f.niri().suppressed_keys.contains(&Keycode::new(36)));

    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
        .begin_session(94, Some(&exe_id), "sudo".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl);
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();
    f.roundtrip(id_a);
    let _ = f
        .client(id_a)
        .state
        .recent_keyboard_events(&surface_a)
        .count();

    assert!(!f.niri().suppressed_keys.contains(&Keycode::new(36)));

    // Tap physical Return: Trust must receive BOTH Pressed and Released (R4-1).
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(300),
            code: Keycode::new(36),
            state: KeyState::Pressed,
            count: 1,
        },
    });
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(310),
            code: Keycode::new(36),
            state: KeyState::Released,
            count: 2,
        },
    });
    f.roundtrip(id_a);
    let events: Vec<_> = f
        .client(id_a)
        .state
        .recent_keyboard_events(&surface_a)
        .collect();
    assert!(events.iter().any(|e| matches!(
        e,
        KeyboardEvent::Key {
            key: 28,
            state: wl_keyboard::KeyState::Pressed
        }
    )));
    assert!(
        events.iter().any(|e| matches!(
            e,
            KeyboardEvent::Key {
                key: 28,
                state: wl_keyboard::KeyState::Released
            }
        )),
        "physical Return release was swallowed after virtual bind suppression: {events:?}"
    );
}

#[test]
fn trusted_attention_preserves_physical_modifiers_and_layout_after_virtual_keyboard() {
    let cfg = Config::parse(
        Path::new("test.kdl"),
        r#"
input {
    keyboard {
        xkb {
            layout "us,de"
        }
    }
}
"#,
    )
    .config
    .unwrap();
    let mut f = Fixture::with_config(cfg);
    f.add_output(1, (1920, 1080));
    let id_a = f.add_client();
    let _surface_a = map_window(&mut f, id_a, Some("trust-ui"));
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

    // Part A: virtual keyboard sends (0,0,0,0) and is destroyed; user then sets layout 1,
    // Caps Lock, Num Lock, and holds physical Shift_L (evdev 42 / Keycode 50).
    let id_b = f.add_client();
    let vk = f.client(id_b).state.virtual_keyboard();
    let devnull = std::fs::File::open("/dev/null").unwrap();
    use std::os::fd::AsFd as _;
    vk.keymap(
        wl_keyboard::KeymapFormat::NoKeymap as u32,
        devnull.as_fd(),
        0,
    );
    vk.modifiers(0, 0, 0, 0);
    f.roundtrip(id_b);
    vk.destroy();
    f.roundtrip(id_b);

    let state = f.niri_state();
    let kb = state.niri.seat.get_keyboard().unwrap();
    let mut mods = kb.modifier_state();
    mods.caps_lock = true;
    mods.num_lock = true;
    kb.set_modifier_state(mods);
    kb.with_xkb_state(state, |mut ctx| {
        ctx.set_layout(smithay::input::keyboard::Layout(1));
    });
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(100),
            code: Keycode::new(50),
            state: KeyState::Pressed,
            count: 1,
        },
    });

    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
        .begin_session(95, Some(&exe_id), "sudo".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl.clone());
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();

    let state = f.niri_state();
    let kb = state.niri.seat.get_keyboard().unwrap();
    let layout = kb.with_xkb_state(state, |ctx| ctx.xkb().lock().unwrap().active_layout().0);
    let after_a = kb.modifier_state();
    assert_eq!(
        layout, 1,
        "layout wiped after destroyed (0,0,0,0) virtual kbd"
    );
    assert!(after_a.caps_lock);
    assert!(after_a.num_lock);
    assert!(after_a.shift);

    // Part B: end Trust; active virtual keyboard injects Ctrl (depressed=4), latched=1, group=0.
    assert!(f.niri().roadbed.trust.end_session(95));
    f.niri().roadbed.clear_trust_badge();
    let vk2 = f.client(id_b).state.virtual_keyboard();
    f.client(id_b).state.virtual_keyboard = None;
    let vk2 = {
        let c = f.client(id_b);
        let mgr = c.state.virtual_keyboard_manager.as_ref().unwrap();
        let seat = c.state.seats.keys().next().unwrap();
        let new_vk = mgr.create_virtual_keyboard(seat, &c.qh, ());
        drop(vk2);
        new_vk
    };
    vk2.keymap(
        wl_keyboard::KeymapFormat::NoKeymap as u32,
        devnull.as_fd(),
        0,
    );
    vk2.modifiers(4, 1, 0, 0);
    f.roundtrip(id_b);

    let session2 = f
        .niri()
        .roadbed
        .trust
        .begin_session(96, Some(&exe_id), "sudo".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session2.surface_id, trust_wl.clone());
    f.niri_state().enter_roadbed_trust_grab();

    let state = f.niri_state();
    let kb = state.niri.seat.get_keyboard().unwrap();
    let layout_b = kb.with_xkb_state(state, |ctx| ctx.xkb().lock().unwrap().active_layout().0);
    let after_b = kb.modifier_state();
    assert_eq!(layout_b, 1, "group should revert to user layout 1");
    assert!(after_b.shift, "physical Shift_L must remain depressed");
    assert!(!after_b.ctrl, "virtual Ctrl must be cleared");
    assert_eq!(after_b.serialized.latched, 0, "virtual latched must revert");
    assert!(after_b.caps_lock);
    assert!(after_b.num_lock);

    // Part C: custom-keymap virtual keyboard (wtype style) must not clobber user state after disconnect.
    assert!(f.niri().roadbed.trust.end_session(96));
    f.niri().roadbed.clear_trust_badge();
    let keymap_str = {
        let state = f.niri_state();
        let kb = state.niri.seat.get_keyboard().unwrap();
        let mut s = kb.with_xkb_state(state, |ctx| ctx.xkb().lock().unwrap().keymap_as_string());
        // Add a trailing comment so the KeymapFile id differs from the configured keymap.
        s.push_str("\n// custom wtype keymap\n");
        s
    };
    let mut km_file = std::fs::File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(std::env::temp_dir().join(format!("roadbed-custom-km-{}", std::process::id())))
        .unwrap();
    use std::io::Write as _;
    km_file.write_all(keymap_str.as_bytes()).unwrap();
    km_file.write_all(&[0]).unwrap();
    let km_len = (keymap_str.len() + 1) as u32;
    let vk3 = {
        let c = f.client(id_b);
        let mgr = c.state.virtual_keyboard_manager.as_ref().unwrap();
        let seat = c.state.seats.keys().next().unwrap();
        mgr.create_virtual_keyboard(seat, &c.qh, ())
    };
    vk3.keymap(
        wl_keyboard::KeymapFormat::XkbV1 as u32,
        km_file.as_fd(),
        km_len,
    );
    vk3.modifiers(0, 0, 0, 0);
    f.roundtrip(id_b);
    vk3.destroy();
    f.roundtrip(id_b);

    let session3 = f
        .niri()
        .roadbed
        .trust
        .begin_session(97, Some(&exe_id), "sudo".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session3.surface_id, trust_wl);
    f.niri_state().enter_roadbed_trust_grab();
    let state = f.niri_state();
    let kb = state.niri.seat.get_keyboard().unwrap();
    let layout_c = kb.with_xkb_state(state, |ctx| ctx.xkb().lock().unwrap().active_layout().0);
    assert_eq!(layout_c, 1);
    assert!(kb.modifier_state().num_lock);
    let _ = std::fs::remove_file(
        std::env::temp_dir().join(format!("roadbed-custom-km-{}", std::process::id())),
    );
}

#[test]
fn trusted_attention_releases_ime_forwarded_held_keys_on_entry() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id_a = f.add_client();
    let surface_a = map_window(&mut f, id_a, Some("trust-ui"));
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

    let id_b = f.add_client();
    let _grab = f.client(id_b).state.grab_input_method_keyboard();
    let vk = f.client(id_b).state.virtual_keyboard();
    let devnull = std::fs::File::open("/dev/null").unwrap();
    use std::os::fd::AsFd as _;
    vk.keymap(
        wl_keyboard::KeymapFormat::NoKeymap as u32,
        devnull.as_fd(),
        0,
    );
    // Hold Enter (evdev 28) via the IME forwarded path before Trust starts (R4-3).
    vk.key(1, 28, wl_keyboard::KeyState::Pressed as u32);
    f.roundtrip(id_b);

    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
        .begin_session(98, Some(&exe_id), "sudo".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl);
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();
    f.roundtrip(id_a);

    assert!(
        f.client(id_a)
            .state
            .recent_keyboard_events(&surface_a)
            .all(|e| match e {
                KeyboardEvent::Enter { keys } => keys.is_empty(),
                _ => true,
            }),
        "IME-forwarded held key leaked into Trust Enter event"
    );

    // IME releases during Trust, then Trust ends: key 28 must not remain stuck.
    vk.key(2, 28, wl_keyboard::KeyState::Released as u32);
    f.roundtrip(id_b);
    assert!(f.niri().roadbed.trust.end_session(98));
    f.niri().roadbed.clear_trust_badge();
    f.niri_state().update_keyboard_focus();
    f.roundtrip(id_a);
    assert!(f
        .client(id_a)
        .state
        .recent_keyboard_events(&surface_a)
        .all(|e| match e {
            KeyboardEvent::Enter { keys } => !keys.contains(&28),
            _ => true,
        }));

    // Post-grab release (N6): IME holds key 28, releases its grab, then releases key 28.
    vk.key(3, 28, wl_keyboard::KeyState::Pressed as u32);
    f.roundtrip(id_b);
    assert!(f
        .niri()
        .roadbed
        .ime_forwarded_keys
        .contains_key(&Keycode::new(36)));
    f.client(id_b)
        .state
        .input_method_grab
        .take()
        .unwrap()
        .release();
    f.roundtrip(id_b);
    f.roundtrip(id_a);
    let _ = f
        .client(id_a)
        .state
        .recent_keyboard_events(&surface_a)
        .count();
    vk.key(4, 28, wl_keyboard::KeyState::Released as u32);
    f.roundtrip(id_b);
    f.roundtrip(id_a);
    assert!(f.niri().roadbed.ime_forwarded_keys.is_empty());
    assert!(f
        .niri()
        .seat
        .get_keyboard()
        .unwrap()
        .pressed_keys()
        .is_empty());
    assert!(
        f.client(id_a)
            .state
            .recent_keyboard_events(&surface_a)
            .any(|e| matches!(
                e,
                KeyboardEvent::Key {
                    key: 28,
                    state: wl_keyboard::KeyState::Released
                }
            )),
        "focused surface must receive post-grab IME key release"
    );
}

#[test]
fn trusted_attention_prunes_stale_virtual_mods_and_preserves_altgr_in_second_layout() {
    let cfg = Config::parse(
        Path::new("test.kdl"),
        r#"
input {
    keyboard {
        xkb {
            layout "us,de"
        }
    }
}
"#,
    )
    .config
    .unwrap();
    let mut f = Fixture::with_config(cfg);
    f.add_output(1, (1920, 1080));
    let id_a = f.add_client();
    let _surface_a = map_window(&mut f, id_a, Some("trust-ui"));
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

    let id_b = f.add_client();
    let vk = f.client(id_b).state.virtual_keyboard();
    let devnull = std::fs::File::open("/dev/null").unwrap();
    use std::os::fd::AsFd as _;
    vk.keymap(
        wl_keyboard::KeymapFormat::NoKeymap as u32,
        devnull.as_fd(),
        0,
    );

    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
    f.niri()
        .roadbed
        .trust
        .set_allow_bins(vec![exe.display().to_string()]);
    f.niri()
        .roadbed
        .trust
        .set_require_root_owned_for_tests(false);

    // 1. Stale layout: start in de (1), virtual switches to us (0), user cycles de -> us.
    let state = f.niri_state();
    state
        .niri
        .seat
        .get_keyboard()
        .unwrap()
        .with_xkb_state(state, |mut ctx| {
            ctx.set_layout(smithay::input::keyboard::Layout(1));
        });
    vk.modifiers(0, 0, 0, 0);
    f.roundtrip(id_b);
    let state = f.niri_state();
    state.do_action(
        niri_config::Action::SwitchLayout(niri_ipc::LayoutSwitchTarget::Next),
        false,
        InputTime::from_micros(10),
    );
    state.do_action(
        niri_config::Action::SwitchLayout(niri_ipc::LayoutSwitchTarget::Next),
        false,
        InputTime::from_micros(20),
    );

    // 2. Stale Caps Lock: Caps Lock ON, virtual clears to 0, user physically toggles ON then OFF.
    let state = f.niri_state();
    let kb = state.niri.seat.get_keyboard().unwrap();
    let mut mods = kb.modifier_state();
    mods.caps_lock = true;
    kb.set_modifier_state(mods);
    vk.modifiers(0, 0, 0, 0);
    f.roundtrip(id_b);
    let state = f.niri_state();
    for (t, st) in [
        (30, KeyState::Pressed),
        (40, KeyState::Released),
        (50, KeyState::Pressed),
        (60, KeyState::Released),
    ] {
        state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(t),
                code: Keycode::new(66),
                state: st,
                count: 1,
            },
        });
    }

    let session = f
        .niri()
        .roadbed
        .trust
        .begin_session(101, Some(&exe_id), "sudo".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl.clone());
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();
    let state = f.niri_state();
    let kb = state.niri.seat.get_keyboard().unwrap();
    let layout = kb.with_xkb_state(state, |ctx| ctx.xkb().lock().unwrap().active_layout().0);
    assert_eq!(layout, 0, "stale virtual layout override must be pruned");
    assert!(
        !kb.modifier_state().caps_lock,
        "stale virtual caps-lock override must be pruned"
    );

    // 3. Keymap reload clears virtual_mods.
    assert!(f.niri().roadbed.trust.end_session(101));
    f.niri().roadbed.clear_trust_badge();
    vk.modifiers(0, 0, 0, 1);
    f.roundtrip(id_b);
    assert!(!f.niri().roadbed.virtual_mods.is_empty());
    f.niri_state()
        .set_xkb_config(smithay::input::keyboard::XkbConfig {
            layout: "us,de",
            ..Default::default()
        });
    assert!(f.niri().roadbed.virtual_mods.is_empty());

    // 4. AltGr held in second layout (de) stays Mod5 (128), not Alt (8), and clears on release.
    let state = f.niri_state();
    state
        .niri
        .seat
        .get_keyboard()
        .unwrap()
        .with_xkb_state(state, |mut ctx| {
            ctx.set_layout(smithay::input::keyboard::Layout(1));
        });
    vk.modifiers(4, 0, 0, 1);
    f.roundtrip(id_b);
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(100),
            code: Keycode::new(108),
            state: KeyState::Pressed,
            count: 1,
        },
    });
    let session2 = f
        .niri()
        .roadbed
        .trust
        .begin_session(102, Some(&exe_id), "sudo".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session2.surface_id, trust_wl);
    f.niri_state().enter_roadbed_trust_grab();
    let depressed = f
        .niri()
        .seat
        .get_keyboard()
        .unwrap()
        .modifier_state()
        .serialized
        .depressed;
    assert_eq!(depressed, 128, "AltGr in de layout must stay Mod5 (128)");
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
        event: TestKeyboardKeyEvent {
            time: InputTime::from_micros(120),
            code: Keycode::new(108),
            state: KeyState::Released,
            count: 2,
        },
    });
    assert_eq!(
        f.niri()
            .seat
            .get_keyboard()
            .unwrap()
            .modifier_state()
            .serialized
            .depressed,
        0,
        "releasing AltGr must leave depressed == 0"
    );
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
fn siding_skips_pacing_when_visible_and_unregisters_when_promoted() {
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

    let _main = map_window(&mut f, id, Some("kitty"));
    let _godot = map_window(&mut f, id, Some("godot"));
    assert!(!f.niri().is_viewing_roadbed_siding());
    let wid = f.niri().roadbed.siding.windows()[0].window_id;

    // Switch to workspace "10" (idx 1): viewing Siding must skip synthetic pacing (N4 / N5).
    f.niri().layout.switch_workspace_down(false);
    assert!(f.niri().is_viewing_roadbed_siding());
    let seq_before = f.niri().roadbed.siding.windows()[0].frame_seq;
    let _ = f.niri().send_roadbed_siding_frames();
    assert_eq!(f.niri().roadbed.siding.windows()[0].frame_seq, seq_before);

    // Promote via promote_roadbed_siding_window must move it off Siding and survive reconcile (R3-4).
    assert!(f.niri().promote_roadbed_siding_window(wid));
    f.niri().reconcile_roadbed_siding();
    let _ = f.niri().send_roadbed_siding_frames();
    assert!(f.niri().roadbed.siding.windows().is_empty());
    assert_eq!(
        f.niri().roadbed.siding.check_focus_request(wid, false),
        roadbed_siding::FocusDecision::Allow
    );
}

#[test]
fn siding_promote_works_across_outputs() {
    let cfg = Config::parse(
        Path::new("test.kdl"),
        r#"
workspace "1" {
    open-on-output "headless-1"
}
workspace "10" {
    open-on-output "headless-2"
}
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
    f.add_output(2, (1920, 1080));
    let out1 = f.niri_output(1);
    let id = f.add_client();

    let _godot = map_window(&mut f, id, Some("godot"));
    f.niri_focus_output(1);
    let wid = f.niri().roadbed.siding.windows()[0].window_id;

    assert!(f.niri().promote_roadbed_siding_window(wid));
    f.niri().reconcile_roadbed_siding();
    assert!(f.niri().roadbed.siding.windows().is_empty());
    let godot_out = f
        .niri()
        .find_window_by_id(crate::window::mapped::MappedId::specific(wid))
        .and_then(|win| {
            let tl = win.toplevel()?;
            f.niri()
                .layout
                .find_window_and_output(tl.wl_surface())
                .and_then(|(_, o)| o.cloned())
        });
    assert_eq!(godot_out, Some(out1));
}

struct ChildGuard(std::process::Child);

impl ChildGuard {
    fn pid(&self) -> i32 {
        self.0.id() as i32
    }
}

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_token_holder(token: &str) -> ChildGuard {
    let child = std::process::Command::new("/bin/sleep")
        .arg("10")
        .env("ROADBED_SIDING_TOKEN", token)
        .spawn()
        .expect("failed to spawn token holder");
    ChildGuard(child)
}

fn workspace_names_for_app_id(f: &mut Fixture, app_id: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (_, _, ws) in f.niri().layout.workspaces() {
        for mapped in ws.windows() {
            let win_app_id =
                crate::utils::with_toplevel_role(mapped.toplevel(), |r| r.app_id.clone());
            if win_app_id.as_deref() == Some(app_id) {
                if let Some(name) = ws.name() {
                    out.push(name.clone());
                }
            }
        }
    }
    out.sort();
    out
}

#[test]
fn siding_xwayland_token_routes_before_map_and_reports_real_pid() {
    let cfg = Config::parse(
        Path::new("test.kdl"),
        r#"
workspace "1"
workspace "10"
"#,
    )
    .config
    .unwrap();
    let mut f = Fixture::with_config(cfg);
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    let _main = map_window(&mut f, id, Some("kitty"));
    let tok = f
        .niri()
        .roadbed
        .siding
        .issue_token("saltspire".into(), Some(60), true, Some(30));
    let child = spawn_token_holder(&tok.value);
    f.niri()
        .roadbed
        .x11_siding
        .set_satellite_pid(std::process::id() as i32);
    f.niri().roadbed.x11_siding.upsert(
        1,
        vec!["Godot_Engine".into(), "Saltspire".into()],
        child.pid(),
    );

    let _salt = map_window(&mut f, id, Some("Saltspire"));
    assert_eq!(workspace_names_for_app_id(&mut f, "Saltspire"), vec!["10"]);
    assert!(!f.niri().is_viewing_roadbed_siding());
    let siding_windows = f.niri().roadbed.siding.windows();
    assert_eq!(siding_windows.len(), 1);
    assert_eq!(siding_windows[0].real_pid, child.pid());

    // A second window with the already-redeemed token stays on workspace "1".
    let _salt2 = map_window(&mut f, id, Some("Saltspire"));
    assert_eq!(
        workspace_names_for_app_id(&mut f, "Saltspire"),
        vec!["1", "10"]
    );
    assert_eq!(f.niri().roadbed.siding.windows().len(), 1);
}

#[test]
fn siding_xwayland_late_candidate_moves_pending_window_to_siding() {
    let cfg = Config::parse(
        Path::new("test.kdl"),
        r#"
workspace "1"
workspace "10"
"#,
    )
    .config
    .unwrap();
    let mut f = Fixture::with_config(cfg);
    f.add_output(1, (1920, 1080));
    let id = f.add_client();

    let _main = map_window(&mut f, id, Some("kitty"));
    let tok =
        f.niri()
            .roadbed
            .siding
            .issue_token("saltspire-late".into(), Some(60), true, Some(30));
    let child = spawn_token_holder(&tok.value);
    f.niri()
        .roadbed
        .x11_siding
        .set_satellite_pid(std::process::id() as i32);

    let _salt = map_window(&mut f, id, Some("Saltspire"));
    assert_eq!(workspace_names_for_app_id(&mut f, "Saltspire"), vec!["1"]);
    assert!(f.niri().roadbed.siding.windows().is_empty());

    f.niri()
        .handle_x11_siding_candidate(crate::utils::xwayland::siding_x11::X11SidingCandidate {
            classes: vec!["Godot_Engine".into(), "Saltspire".into()],
            pid: child.pid(),
            token: tok.value.clone(),
        });
    assert_eq!(workspace_names_for_app_id(&mut f, "Saltspire"), vec!["10"]);
    assert!(!f.niri().is_viewing_roadbed_siding());
    let siding_windows = f.niri().roadbed.siding.windows();
    assert_eq!(siding_windows.len(), 1);
    assert_eq!(siding_windows[0].real_pid, child.pid());
    assert!(!f.niri().roadbed.siding.has_pending_token(&tok.value));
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

#[test]
fn trusted_attention_other_virtual_keyboard_cannot_poison_key_during_ime_hold() {
    use std::os::fd::AsFd as _;

    for drop_grab in [false, true] {
        let mut f = Fixture::new();
        f.add_output(1, (1920, 1080));
        let id_a = f.add_client();
        let surface_a = map_window(&mut f, id_a, Some("trust-ui"));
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

        let id_b = f.add_client();
        let _grab = f.client(id_b).state.grab_input_method_keyboard();
        let devnull = std::fs::File::open("/dev/null").unwrap();
        let vk_b = f.client(id_b).state.virtual_keyboard();
        vk_b.keymap(
            wl_keyboard::KeymapFormat::NoKeymap as u32,
            devnull.as_fd(),
            0,
        );
        f.roundtrip(id_b);
        vk_b.key(1, 28, wl_keyboard::KeyState::Pressed as u32);
        f.roundtrip(id_b);
        if drop_grab {
            f.client(id_b)
                .state
                .input_method_grab
                .take()
                .unwrap()
                .release();
            f.roundtrip(id_b);
        }

        // Unrelated virtual keyboard taps the same evdev key (28 / Enter) and exits.
        let id_c = f.add_client();
        let vk_c = f.client(id_c).state.virtual_keyboard();
        vk_c.keymap(
            wl_keyboard::KeymapFormat::NoKeymap as u32,
            devnull.as_fd(),
            0,
        );
        f.roundtrip(id_c);
        vk_c.key(2, 28, wl_keyboard::KeyState::Pressed as u32);
        vk_c.key(3, 28, wl_keyboard::KeyState::Released as u32);
        f.roundtrip(id_c);
        assert!(
            f.niri()
                .seat
                .get_keyboard()
                .unwrap()
                .pressed_keys()
                .is_empty(),
            "drop_grab={drop_grab}: unrelated virtual keyboard left key stuck after tap"
        );
        vk_c.destroy();
        f.roundtrip(id_c);
        assert!(
            f.niri()
                .seat
                .get_keyboard()
                .unwrap()
                .pressed_keys()
                .is_empty(),
            "drop_grab={drop_grab}: unrelated virtual keyboard left key stuck after destroy"
        );

        vk_b.key(4, 28, wl_keyboard::KeyState::Released as u32);
        f.roundtrip(id_b);

        let exe = std::env::current_exe().unwrap();
        let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
            .begin_session(201, Some(&exe_id), "sudo".into())
            .unwrap();
        f.niri()
            .roadbed
            .attention_wl_surfaces
            .insert(session.surface_id, trust_wl);
        f.niri().roadbed.skip_missing_trust_handle = true;
        f.niri_state().enter_roadbed_trust_grab();
        f.roundtrip(id_a);
        let _ = f
            .client(id_a)
            .state
            .recent_keyboard_events(&surface_a)
            .count();

        // Physical 'a' (38) and Enter (36) must both arrive cleanly inside Trust.
        for code in [38u32, 36u32] {
            for (t, st) in [(100u64, KeyState::Pressed), (200u64, KeyState::Released)] {
                f.niri_state()
                    .process_input_event(InputEvent::<TestInputBackend>::Keyboard {
                        event: TestKeyboardKeyEvent {
                            time: InputTime::from_micros(t + u64::from(code)),
                            code: Keycode::new(code),
                            state: st,
                            count: 1,
                        },
                    });
            }
        }
        f.roundtrip(id_a);
        let events: Vec<_> = f
            .client(id_a)
            .state
            .recent_keyboard_events(&surface_a)
            .collect();
        assert!(
            events.iter().any(|e| matches!(
                e,
                KeyboardEvent::Key {
                    key: 28,
                    state: wl_keyboard::KeyState::Pressed
                }
            )),
            "drop_grab={drop_grab}: physical Enter press was absorbed in Trust: {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                KeyboardEvent::Key {
                    key: 28,
                    state: wl_keyboard::KeyState::Released
                }
            )),
            "drop_grab={drop_grab}: physical Enter release missing in Trust: {events:?}"
        );
    }
}

#[test]
fn trusted_attention_altgr_survives_virtual_layout_switch() {
    use std::os::fd::AsFd as _;

    for manual_switch_before_virtual in [false, true] {
        let cfg = Config::parse(
            Path::new("test.kdl"),
            r#"
input {
    keyboard {
        xkb {
            layout "us,de"
        }
    }
}
"#,
        )
        .config
        .unwrap();
        let mut f = Fixture::with_config(cfg);
        f.add_output(1, (1920, 1080));
        let id_a = f.add_client();
        let _surface_a = map_window(&mut f, id_a, Some("trust-ui"));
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

        let id_b = f.add_client();
        let vk = f.client(id_b).state.virtual_keyboard();
        let devnull = std::fs::File::open("/dev/null").unwrap();
        vk.keymap(
            wl_keyboard::KeymapFormat::NoKeymap as u32,
            devnull.as_fd(),
            0,
        );
        f.roundtrip(id_b);

        // Start in layout 1 (de) and press physical AltGr (keycode 108).
        let state = f.niri_state();
        state
            .niri
            .seat
            .get_keyboard()
            .unwrap()
            .with_xkb_state(state, |mut ctx| {
                ctx.set_layout(smithay::input::keyboard::Layout(1));
            });
        state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(10),
                code: Keycode::new(108),
                state: KeyState::Pressed,
                count: 1,
            },
        });
        if manual_switch_before_virtual {
            let state = f.niri_state();
            state
                .niri
                .seat
                .get_keyboard()
                .unwrap()
                .with_xkb_state(state, |mut ctx| {
                    ctx.set_layout(smithay::input::keyboard::Layout(0));
                });
        }

        // Virtual keyboard clears depressed mods and sets layout group to 0.
        vk.modifiers(0, 0, 0, 0);
        f.roundtrip(id_b);

        let exe = std::env::current_exe().unwrap();
        let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
            .begin_session(202, Some(&exe_id), "sudo".into())
            .unwrap();
        f.niri()
            .roadbed
            .attention_wl_surfaces
            .insert(session.surface_id, trust_wl);
        f.niri().roadbed.skip_missing_trust_handle = true;
        f.niri_state().enter_roadbed_trust_grab();

        let state = f.niri_state();
        let kb = state.niri.seat.get_keyboard().unwrap();
        let during = kb.modifier_state().serialized;
        let during_group =
            kb.with_xkb_state(state, |ctx| ctx.xkb().lock().unwrap().active_layout().0);
        assert_eq!(
            during.depressed, 128,
            "manual_switch={manual_switch_before_virtual}: AltGr must replay as Mod5 (128)"
        );
        if !manual_switch_before_virtual {
            assert_eq!(
                during_group, 1,
                "virtual layout switch must revert to group 1"
            );
        }

        state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(20),
                code: Keycode::new(108),
                state: KeyState::Released,
                count: 1,
            },
        });
        let kb = f.niri().seat.get_keyboard().unwrap();
        let after = kb.modifier_state().serialized;
        assert!(
            kb.pressed_keys().is_empty(),
            "manual_switch={manual_switch_before_virtual}: pressed_keys must be empty after release"
        );
        assert_eq!(
            after.depressed, 0,
            "manual_switch={manual_switch_before_virtual}: depressed mods must clear on release"
        );
    }
}

#[test]
fn trusted_attention_pre_grab_virtual_key_cannot_disable_physical_key() {
    use std::os::fd::AsFd as _;

    // (label, evdev_code, phys_code, send_duplicate_press_instead_of_release)
    let cases = [
        ("enter_release_destroy", 28u32, Some(36u32), false),
        ("enter_duplicate_press_destroy", 28u32, Some(36u32), true),
        ("shift_release_destroy", 42u32, None, false),
    ];

    for (label, evdev_code, phys_code, duplicate_press) in cases {
        let mut f = Fixture::new();
        f.add_output(1, (1920, 1080));
        let id_a = f.add_client();
        let surface_a = map_window(&mut f, id_a, Some("trust-ui"));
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

        let id_b = f.add_client();
        let vk = f.client(id_b).state.virtual_keyboard();
        let devnull = std::fs::File::open("/dev/null").unwrap();
        vk.keymap(
            wl_keyboard::KeymapFormat::NoKeymap as u32,
            devnull.as_fd(),
            0,
        );
        f.roundtrip(id_b);

        // Press BEFORE the IME grab so Smithay records it in key_sources.
        vk.key(1, evdev_code, wl_keyboard::KeyState::Pressed as u32);
        f.roundtrip(id_b);

        let _grab = f.client(id_b).state.grab_input_method_keyboard();
        f.roundtrip(id_b);

        if duplicate_press {
            vk.key(2, evdev_code, wl_keyboard::KeyState::Pressed as u32);
        } else {
            vk.key(2, evdev_code, wl_keyboard::KeyState::Released as u32);
        }
        f.roundtrip(id_b);

        if !duplicate_press {
            assert!(
                f.niri()
                    .seat
                    .get_keyboard()
                    .unwrap()
                    .pressed_keys()
                    .is_empty(),
                "{label}: pre-grab virtual hold stayed stuck after IME release"
            );
        }

        vk.destroy();
        f.roundtrip(id_b);
        assert!(
            f.niri()
                .seat
                .get_keyboard()
                .unwrap()
                .pressed_keys()
                .is_empty(),
            "{label}: pre-grab virtual hold survived DeviceRemoved"
        );

        let exe = std::env::current_exe().unwrap();
        let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
            .begin_session(301, Some(&exe_id), "sudo".into())
            .unwrap();
        f.niri()
            .roadbed
            .attention_wl_surfaces
            .insert(session.surface_id, trust_wl);
        f.niri().roadbed.skip_missing_trust_handle = true;
        f.niri_state().enter_roadbed_trust_grab();
        f.roundtrip(id_a);
        let _ = f
            .client(id_a)
            .state
            .recent_keyboard_events(&surface_a)
            .count();

        let kb = f.niri().seat.get_keyboard().unwrap();
        assert_eq!(
            kb.modifier_state().serialized.depressed,
            0,
            "{label}: Trust started with leaked depressed modifier"
        );

        if let Some(code) = phys_code {
            for (t, st) in [(100u64, KeyState::Pressed), (200u64, KeyState::Released)] {
                f.niri_state()
                    .process_input_event(InputEvent::<TestInputBackend>::Keyboard {
                        event: TestKeyboardKeyEvent {
                            time: InputTime::from_micros(t),
                            code: Keycode::new(code),
                            state: st,
                            count: 1,
                        },
                    });
            }
            f.roundtrip(id_a);
            let events: Vec<_> = f
                .client(id_a)
                .state
                .recent_keyboard_events(&surface_a)
                .collect();
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    KeyboardEvent::Key {
                        key,
                        state: wl_keyboard::KeyState::Pressed
                    } if *key == evdev_code
                )),
                "{label}: physical key press was absorbed in Trust: {events:?}"
            );
            assert!(
                events.iter().any(|e| matches!(
                    e,
                    KeyboardEvent::Key {
                        key,
                        state: wl_keyboard::KeyState::Released
                    } if *key == evdev_code
                )),
                "{label}: physical key release missing in Trust: {events:?}"
            );
        }
    }
}

#[test]
fn trusted_attention_physical_key_group_updates_after_absorbed_release() {
    use std::os::fd::AsFd as _;

    for overlap_repress in [false, true] {
        let cfg = Config::parse(
            Path::new("test.kdl"),
            r#"
input {
    keyboard {
        xkb {
            layout "us,de"
        }
    }
}
"#,
        )
        .config
        .unwrap();
        let mut f = Fixture::with_config(cfg);
        f.add_output(1, (1920, 1080));
        let id_a = f.add_client();
        let _surface_a = map_window(&mut f, id_a, Some("trust-ui"));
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

        let id_b = f.add_client();
        let vk = f.client(id_b).state.virtual_keyboard();
        let devnull = std::fs::File::open("/dev/null").unwrap();
        vk.keymap(
            wl_keyboard::KeymapFormat::NoKeymap as u32,
            devnull.as_fd(),
            0,
        );
        f.roundtrip(id_b);

        // Press physical AltGr (108, evdev 100) in us (group 0).
        let state = f.niri_state();
        state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(10),
                code: Keycode::new(108),
                state: KeyState::Pressed,
                count: 1,
            },
        });
        // Virtual keyboard holds the same key so physical release is absorbed.
        vk.key(1, 100, wl_keyboard::KeyState::Pressed as u32);
        f.roundtrip(id_b);
        let state = f.niri_state();
        state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(20),
                code: Keycode::new(108),
                state: KeyState::Released,
                count: 1,
            },
        });

        if !overlap_repress {
            vk.key(2, 100, wl_keyboard::KeyState::Released as u32);
            f.roundtrip(id_b);
        }

        // Switch to de (group 1) and press physical AltGr again.
        let state = f.niri_state();
        state
            .niri
            .seat
            .get_keyboard()
            .unwrap()
            .with_xkb_state(state, |mut ctx| {
                ctx.set_layout(smithay::input::keyboard::Layout(1));
            });
        state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(30),
                code: Keycode::new(108),
                state: KeyState::Pressed,
                count: 1,
            },
        });

        if overlap_repress {
            vk.key(2, 100, wl_keyboard::KeyState::Released as u32);
            f.roundtrip(id_b);
        }

        vk.modifiers(0, 0, 0, 0);
        f.roundtrip(id_b);

        let exe = std::env::current_exe().unwrap();
        let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
            .begin_session(302, Some(&exe_id), "sudo".into())
            .unwrap();
        f.niri()
            .roadbed
            .attention_wl_surfaces
            .insert(session.surface_id, trust_wl);
        f.niri().roadbed.skip_missing_trust_handle = true;
        f.niri_state().enter_roadbed_trust_grab();

        let state = f.niri_state();
        let kb = state.niri.seat.get_keyboard().unwrap();
        let during = kb.modifier_state().serialized;
        assert_eq!(
            during.depressed, 128,
            "overlap_repress={overlap_repress}: AltGr must replay as Mod5 (128), not stale group 0 Alt (8)"
        );

        state.process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(40),
                code: Keycode::new(108),
                state: KeyState::Released,
                count: 1,
            },
        });
        let kb = f.niri().seat.get_keyboard().unwrap();
        assert_eq!(
            kb.modifier_state().serialized.depressed,
            0,
            "overlap_repress={overlap_repress}: depressed mods must clear on release"
        );
    }
}

fn ipc_connect(f: &mut Fixture) -> std::os::unix::net::UnixStream {
    let (client, server) = std::os::unix::net::UnixStream::pair().unwrap();
    client.set_nonblocking(true).unwrap();
    f.niri_state().connect_test_ipc_client(server);
    client
}

fn ipc_send_request(stream: &mut std::os::unix::net::UnixStream, req: &niri_ipc::Request) {
    use std::io::Write as _;
    let mut line = serde_json::to_vec(req).unwrap();
    line.push(b'\n');
    stream.write_all(&line).unwrap();
}

fn ipc_try_read_line(
    stream: &mut std::os::unix::net::UnixStream,
    buf: &mut Vec<u8>,
) -> Option<String> {
    use std::io::Read as _;
    let mut tmp = [0u8; 4096];
    loop {
        if let Some(pos) = buf.iter().position(|&b| b == b'\n') {
            let line = buf.drain(..=pos).collect::<Vec<_>>();
            return Some(String::from_utf8(line).unwrap());
        }
        match stream.read(&mut tmp) {
            Ok(0) => return None,
            Ok(n) => buf.extend_from_slice(&tmp[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => return None,
            Err(err) => panic!("ipc read error: {err}"),
        }
    }
}

fn ipc_wait_line(
    f: &mut Fixture,
    stream: &mut std::os::unix::net::UnixStream,
    buf: &mut Vec<u8>,
) -> String {
    for _ in 0..200 {
        f.state.server.dispatch();
        f.dispatch();
        if let Some(line) = ipc_try_read_line(stream, buf) {
            return line;
        }
        std::thread::yield_now();
    }
    panic!("timed out waiting for IPC line");
}

fn ipc_call(f: &mut Fixture, req: niri_ipc::Request) -> niri_ipc::Response {
    let mut stream = ipc_connect(f);
    let mut buf = Vec::new();
    ipc_send_request(&mut stream, &req);
    let line = ipc_wait_line(f, &mut stream, &mut buf);
    let reply: niri_ipc::Reply = serde_json::from_str(&line).unwrap();
    reply.expect("IPC reply error")
}

fn start_trust_session(f: &mut Fixture, client_id: u64, trust_wl: ServerWlSurface) {
    let exe = std::env::current_exe().unwrap();
    let exe_id = ExeIdentity::from_path(&exe).unwrap();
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
        .begin_session(client_id, Some(&exe_id), "approve".into())
        .unwrap();
    f.niri()
        .roadbed
        .attention_wl_surfaces
        .insert(session.surface_id, trust_wl);
    f.niri().roadbed.skip_missing_trust_handle = true;
    f.niri_state().enter_roadbed_trust_grab();
}

#[test]
fn roadbed_ipc_info_reports_lock_activation_and_redacts_cursor() {
    let mut f = Fixture::new();
    f.add_output(1, (2560, 1440));
    let id = f.add_client();
    let _surface = map_window(&mut f, id, Some("trust-ui"));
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

    let pointer = f.niri().seat.get_pointer().unwrap();
    let state = f.niri_state();
    pointer.motion(
        state,
        None,
        &MotionEvent {
            location: Point::<f64, Logical>::from((640.5, 320.25)),
            serial: SERIAL_COUNTER.next_serial(),
            time: InputTime::from_micros(10),
        },
    );

    let niri_ipc::Response::RoadbedInfo(info) = ipc_call(&mut f, niri_ipc::Request::RoadbedInfo)
    else {
        panic!("expected RoadbedInfo");
    };
    assert!(!info.locked);
    assert!(info.honors_activation);
    assert!(!info.trust_active);
    assert_eq!((info.cursor_x, info.cursor_y), (640.5, 320.25));

    start_trust_session(&mut f, 401, trust_wl);
    let niri_ipc::Response::RoadbedInfo(trust_info) =
        ipc_call(&mut f, niri_ipc::Request::RoadbedInfo)
    else {
        panic!("expected RoadbedInfo");
    };
    assert!(trust_info.trust_active);
    assert!(!trust_info.locked);
    assert!(trust_info.honors_activation);
    assert_eq!((trust_info.cursor_x, trust_info.cursor_y), (0.0, 0.0));

    assert!(f.niri().roadbed.trust.end_session(401));
    f.niri().roadbed.clear_trust_badge();
    f.niri_state().update_keyboard_focus();

    let niri_ipc::Response::RoadbedInfo(after_trust) =
        ipc_call(&mut f, niri_ipc::Request::RoadbedInfo)
    else {
        panic!("expected RoadbedInfo");
    };
    assert!(!after_trust.trust_active);
    assert_eq!(
        (after_trust.cursor_x, after_trust.cursor_y),
        (640.5, 320.25)
    );

    let (lock, lock_surfaces) = f.client(id).state.lock_session();
    f.double_roundtrip(id);
    assert!(f.niri().is_locked());

    let niri_ipc::Response::RoadbedInfo(locked_info) =
        ipc_call(&mut f, niri_ipc::Request::RoadbedInfo)
    else {
        panic!("expected RoadbedInfo");
    };
    assert!(locked_info.locked);
    assert!(locked_info.honors_activation);
    assert_eq!((locked_info.cursor_x, locked_info.cursor_y), (0.0, 0.0));

    for (_wl, ls) in lock_surfaces {
        ls.destroy();
    }
    lock.unlock_and_destroy();
    f.roundtrip(id);
    assert!(!f.niri().is_locked());

    let niri_ipc::Response::RoadbedInfo(unlocked_info) =
        ipc_call(&mut f, niri_ipc::Request::RoadbedInfo)
    else {
        panic!("expected RoadbedInfo");
    };
    assert!(!unlocked_info.locked);
    assert_eq!(
        (unlocked_info.cursor_x, unlocked_info.cursor_y),
        (640.5, 320.25)
    );
}

#[test]
fn roadbed_ipc_layers_reports_global_coords_layer_and_pid_on_secondary_output() {
    use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_shell_v1::Layer as WlrLayer;
    use smithay::reexports::wayland_protocols_wlr::layer_shell::v1::client::zwlr_layer_surface_v1::Anchor;

    let mut f = Fixture::new();
    f.add_output(1, (2560, 1440));
    f.add_output(2, (2560, 1440));
    let id = f.add_client();
    f.roundtrip(id);
    let out1 = f.client(id).output("headless-1");
    let out2 = f.client(id).output("headless-2");

    let bar_surf = {
        let layer = f
            .client(id)
            .create_layer(Some(&out2), WlrLayer::Top, "bar-anchor");
        let surface = layer.surface.clone();
        layer.set_configure_props(crate::tests::client::LayerConfigureProps {
            anchor: Some(Anchor::Top | Anchor::Left),
            size: Some((320, 48)),
            margin: Some(crate::tests::client::LayerMargin {
                top: 40,
                left: 100,
                right: 0,
                bottom: 0,
            }),
            ..Default::default()
        });
        layer.commit();
        surface
    };
    let drawer_surf = {
        let layer = f
            .client(id)
            .create_layer(Some(&out1), WlrLayer::Overlay, "gantry-drawer");
        let surface = layer.surface.clone();
        layer.set_configure_props(crate::tests::client::LayerConfigureProps {
            anchor: Some(Anchor::Top | Anchor::Left),
            size: Some((200, 120)),
            ..Default::default()
        });
        layer.commit();
        surface
    };
    f.double_roundtrip(id);

    {
        let layer = f.client(id).layer(&bar_surf);
        layer.attach_new_buffer();
        layer.set_size(320, 48);
        layer.ack_last_and_commit();
    }
    {
        let layer = f.client(id).layer(&drawer_surf);
        layer.attach_new_buffer();
        layer.set_size(200, 120);
        layer.ack_last_and_commit();
    }
    f.double_roundtrip(id);

    let niri_ipc::Response::RoadbedLayers(layers) =
        ipc_call(&mut f, niri_ipc::Request::RoadbedLayers)
    else {
        panic!("expected RoadbedLayers");
    };
    let self_pid = Some(std::process::id() as i32);

    let bar = layers
        .iter()
        .find(|l| l.namespace == "bar-anchor")
        .expect("bar-anchor layer");
    assert_eq!(bar.output, "headless-2");
    assert_eq!(bar.layer, "top");
    assert_eq!(
        (bar.x, bar.y, bar.width, bar.height),
        (2660.0, 40.0, 320.0, 48.0)
    );
    assert_eq!(bar.pid, self_pid);

    let drawer = layers
        .iter()
        .find(|l| l.namespace == "gantry-drawer")
        .expect("gantry-drawer layer");
    assert_eq!(drawer.output, "headless-1");
    assert_eq!(drawer.layer, "overlay");
    assert_eq!(
        (drawer.x, drawer.y, drawer.width, drawer.height),
        (0.0, 0.0, 200.0, 120.0)
    );
    assert_eq!(drawer.pid, self_pid);
}

fn ipc_drain_pointer_press_lines(
    f: &mut Fixture,
    stream: &mut std::os::unix::net::UnixStream,
    buf: &mut Vec<u8>,
    dispatches: usize,
) -> Vec<String> {
    let mut presses = Vec::new();
    for _ in 0..dispatches {
        f.state.server.dispatch();
        f.dispatch();
        while let Some(line) = ipc_try_read_line(stream, buf) {
            let value: serde_json::Value = serde_json::from_str(&line).unwrap();
            if value.get("RoadbedPointerPress").is_some() {
                presses.push(line);
            }
        }
    }
    presses
}

#[test]
fn roadbed_ipc_pointer_press_emits_json_and_suppresses_during_trust_and_lock() {
    let mut f = Fixture::new();
    f.add_output(1, (2560, 1440));
    f.add_output(2, (2560, 1440));
    let id = f.add_client();
    let _surface = map_window(&mut f, id, Some("trust-ui"));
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

    let mut stream = ipc_connect(&mut f);
    let mut buf = Vec::new();
    ipc_send_request(&mut stream, &niri_ipc::Request::EventStream);
    let reply_line = ipc_wait_line(&mut f, &mut stream, &mut buf);
    let reply: niri_ipc::Reply = serde_json::from_str(&reply_line).unwrap();
    assert!(matches!(reply, Ok(niri_ipc::Response::Handled)));

    // Drain initial replicated state events.
    assert!(ipc_drain_pointer_press_lines(&mut f, &mut stream, &mut buf, 20).is_empty());

    let pointer = f.niri().seat.get_pointer().unwrap();
    let state = f.niri_state();
    pointer.motion(
        state,
        None,
        &MotionEvent {
            location: Point::<f64, Logical>::from((2700.0, 120.5)),
            serial: SERIAL_COUNTER.next_serial(),
            time: InputTime::from_micros(100),
        },
    );
    state.process_input_event(InputEvent::<TestInputBackend>::PointerButton {
        event: TestPointerButtonEvent {
            time: InputTime::from_micros(110),
            code: 272,
            state: ButtonState::Pressed,
        },
    });
    state.process_input_event(InputEvent::<TestInputBackend>::PointerButton {
        event: TestPointerButtonEvent {
            time: InputTime::from_micros(120),
            code: 272,
            state: ButtonState::Released,
        },
    });

    let presses = ipc_drain_pointer_press_lines(&mut f, &mut stream, &mut buf, 20);
    assert_eq!(
        presses.len(),
        1,
        "expected exactly one RoadbedPointerPress for press+release, got {presses:?}"
    );
    let value: serde_json::Value = serde_json::from_str(&presses[0]).unwrap();
    assert_eq!(
        value,
        serde_json::json!({
            "RoadbedPointerPress": {
                "x": 2700.0,
                "y": 120.5,
                "button": 272
            }
        })
    );
    let event: niri_ipc::Event = serde_json::from_str(&presses[0]).unwrap();
    assert!(matches!(
        event,
        niri_ipc::Event::RoadbedPointerPress {
            x: 2700.0,
            y: 120.5,
            button: 272
        }
    ));

    // Suppressed during Trusted Attention.
    start_trust_session(&mut f, 402, trust_wl);
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::PointerButton {
        event: TestPointerButtonEvent {
            time: InputTime::from_micros(130),
            code: 272,
            state: ButtonState::Pressed,
        },
    });
    state.process_input_event(InputEvent::<TestInputBackend>::PointerButton {
        event: TestPointerButtonEvent {
            time: InputTime::from_micros(140),
            code: 272,
            state: ButtonState::Released,
        },
    });
    let during_trust = ipc_drain_pointer_press_lines(&mut f, &mut stream, &mut buf, 20);
    assert!(
        during_trust.is_empty(),
        "RoadbedPointerPress leaked during Trust: {during_trust:?}"
    );
    assert!(f.niri().roadbed.trust.end_session(402));
    f.niri().roadbed.clear_trust_badge();
    f.niri_state().update_keyboard_focus();

    // Suppressed while session is locked.
    let (lock, lock_surfaces) = f.client(id).state.lock_session();
    f.double_roundtrip(id);
    assert!(f.niri().is_locked());
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::PointerButton {
        event: TestPointerButtonEvent {
            time: InputTime::from_micros(150),
            code: 272,
            state: ButtonState::Pressed,
        },
    });
    state.process_input_event(InputEvent::<TestInputBackend>::PointerButton {
        event: TestPointerButtonEvent {
            time: InputTime::from_micros(160),
            code: 272,
            state: ButtonState::Released,
        },
    });
    let during_lock = ipc_drain_pointer_press_lines(&mut f, &mut stream, &mut buf, 20);
    assert!(
        during_lock.is_empty(),
        "RoadbedPointerPress leaked during session lock: {during_lock:?}"
    );
    for (_wl, ls) in lock_surfaces {
        ls.destroy();
    }
    lock.unlock_and_destroy();
    f.roundtrip(id);
    assert!(!f.niri().is_locked());

    // Emits again after unlock.
    let state = f.niri_state();
    state.process_input_event(InputEvent::<TestInputBackend>::PointerButton {
        event: TestPointerButtonEvent {
            time: InputTime::from_micros(170),
            code: 273,
            state: ButtonState::Pressed,
        },
    });
    let after_unlock = ipc_drain_pointer_press_lines(&mut f, &mut stream, &mut buf, 20);
    assert_eq!(
        after_unlock.len(),
        1,
        "expected one RoadbedPointerPress after unlock, got {after_unlock:?}"
    );
    let event: niri_ipc::Event = serde_json::from_str(&after_unlock[0]).unwrap();
    assert!(matches!(
        event,
        niri_ipc::Event::RoadbedPointerPress {
            x: 2700.0,
            y: 120.5,
            button: 273
        }
    ));
}

#[test]
fn ime_release_clears_bind_repeat_and_preserves_other_key_repeat() {
    use std::os::fd::AsFd as _;
    use std::time::Duration;

    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id_a = f.add_client();
    let _surface_a = map_window(&mut f, id_a, Some("app"));

    let id_b = f.add_client();
    let vk = f.client(id_b).state.virtual_keyboard();
    let devnull = std::fs::File::open("/dev/null").unwrap();
    vk.keymap(
        wl_keyboard::KeymapFormat::NoKeymap as u32,
        devnull.as_fd(),
        0,
    );
    f.roundtrip(id_b);

    // Press virtual key B (evdev 31 / Keycode 39) before IME grab so it is tracked by source.
    vk.key(1, 31, wl_keyboard::KeyState::Pressed as u32);
    f.roundtrip(id_b);

    // Press physical key A (Keycode 38) so key_repeat is armed for key 38.
    f.niri_state()
        .process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(100),
                code: Keycode::new(38),
                state: KeyState::Pressed,
                count: 1,
            },
        });
    assert!(f.niri().key_repeat.is_repeating());

    // Arm a synthetic bind_repeat_timer to confirm N8-1 clears it on IME release.
    let token = f
        .niri()
        .event_loop
        .insert_source(
            calloop::timer::Timer::from_duration(Duration::from_secs(60)),
            |_, _, _| calloop::timer::TimeoutAction::Drop,
        )
        .unwrap();
    f.niri().bind_repeat_timer = Some(token);

    // Grab IME keyboard and release unrelated virtual key B through forward_input_method_key.
    let _grab = f.client(id_b).state.grab_input_method_keyboard();
    f.roundtrip(id_b);
    vk.key(2, 31, wl_keyboard::KeyState::Released as u32);
    f.roundtrip(id_b);

    assert!(
        f.niri().bind_repeat_timer.is_none(),
        "IME release must cancel bind_repeat_timer (N8-1)"
    );
    assert!(
        f.niri().key_repeat.is_repeating(),
        "releasing an unrelated key via IME must preserve key A's repeat (N8-3)"
    );

    // Release physical key A, confirm repeat stops.
    f.niri_state()
        .process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_micros(200),
                code: Keycode::new(38),
                state: KeyState::Released,
                count: 2,
            },
        });
    assert!(!f.niri().key_repeat.is_repeating());

    // Drop grab, press virtual key C (evdev 32 / Keycode 40) so it is the repeating key,
    // then grab IME and release virtual key C through forward_input_method_key.
    f.client(id_b)
        .state
        .input_method_grab
        .take()
        .unwrap()
        .release();
    f.roundtrip(id_b);
    vk.key(3, 32, wl_keyboard::KeyState::Pressed as u32);
    f.roundtrip(id_b);
    assert!(f.niri().key_repeat.is_repeating());

    let _grab = f.client(id_b).state.grab_input_method_keyboard();
    f.roundtrip(id_b);
    vk.key(4, 32, wl_keyboard::KeyState::Released as u32);
    f.roundtrip(id_b);
    assert!(
        !f.niri().key_repeat.is_repeating(),
        "releasing the matching repeating key via IME must stop key_repeat (N8-3)"
    );
}

#[test]
fn drm_syncobj_uninitialized_disable_and_empty_buffer_retention() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let output = f.niri_output(1);

    assert!(f.niri().drm_syncobj_state.is_none());
    f.niri().disable_drm_syncobj_state();
    assert!(f.niri().drm_syncobj_state.is_none());

    let empty_states = smithay::backend::renderer::element::RenderElementStates::default();
    assert!(f
        .niri()
        .rendered_composited_buffers(&output, &empty_states)
        .is_empty());
}
